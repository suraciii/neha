//! The authoritative event audience: who may receive one recorded event, and
//! the minimal per-viewer shape they receive.
//!
//! Two consumers ask this module the same question from different places.
//! [`candidate_accounts`] tells the live fanout which connections may queue an
//! event; it is a deliberate superset because the record, not the queue, is the
//! authority. [`project_for_viewer`] tells a subscription what one account
//! finally receives after the projection and redaction rules.
//! Both read the one kind table in [`of`], and both resolve a resource that Hot
//! State no longer holds through the same [`AudienceContext`]:
//!
//! - [`AudienceContext::Live`] uses routing captured before a commit evicted a
//!   terminal Run or decided Approval.
//! - [`AudienceContext::CatchUp`] uses the SQL routing rows behind the
//!   two-phase Hot-presence fence.
//! - [`AudienceContext::FullState`] is the complete-State oracle a full
//!   rebuild produces; nothing was evicted, so State alone answers.
//!
//! Live delivery, a catch-up page, and a FullState rebuild therefore resolve
//! the same event for the same viewer the same way.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use neha::id::Id;
use neha::record::{
    Author, BotAccess, Event, EventKind, GroupMemberRef, GroupPrincipal, PageAccess,
};
use neha::vault::VaultTemplate;
use serde_json::Value;

use crate::commit::CommitRoutingMeta;
use crate::state::{
    ApprovalView, HasGrants, MessageView, PageAcl, QuestionView, ReplayState, RunView, State,
    TaskView, VaultRequestView,
};
use crate::store::{Routing, RoutingIds};

/// Where Hot State no longer has the facts an event names.
///
/// A Live context is handed the routing the commit captured before it applied
/// the event and evicted terminal control rows. A CatchUp context is handed
/// SQL routing plus the Hot presence observed around that read, so a resource
/// deleted inside the read window cannot be resurrected. A FullState context
/// is the test/rebuild oracle whose State is complete.
#[derive(Clone, Copy)]
pub enum AudienceContext<'a> {
    /// A live commit: routing was captured before commit eviction.
    Live {
        /// The Hot State after the commit applied and evicted.
        state: &'a State,
        /// Pre-eviction routing for Runs, Approvals, Questions, and Vault
        /// requests the commit touched. Absent when the commit evicted none.
        routing: Option<&'a CommitRoutingMeta>,
    },
    /// Catch-up from the record: SQL routing plus its Hot-presence fence.
    CatchUp {
        /// The Hot State at the page read.
        state: &'a State,
        /// SQL routing plus the Hot presence observed around that read.
        authority: Option<&'a RoutingAuthority>,
    },
    /// A complete State: nothing was evicted, so State alone answers.
    #[cfg_attr(not(test), allow(dead_code))]
    FullState(&'a dyn AudienceState),
}

/// The Hot and cold surfaces a complete-audience oracle can read.
pub trait AudienceState {
    /// Returns the Hot control state.
    fn hot_state(&self) -> &State;
    /// Returns a cold Approval card, when the oracle has one loaded.
    fn cold_approval(&self, _approval: Id) -> Option<&ApprovalView> {
        None
    }
    /// Returns a cold Vault request, when the oracle has one loaded.
    fn cold_vault_request(&self, _request: Id) -> Option<&VaultRequestView> {
        None
    }
    /// Returns a cold Message, when the oracle has one loaded.
    fn cold_message(&self, _message: Id, _chat: Id) -> Option<&MessageView> {
        None
    }
    /// Returns a cold Task, when the oracle has one loaded.
    fn cold_task(&self, _task: Id) -> Option<&TaskView> {
        None
    }
    /// Returns a cold Page ACL, when the oracle has one loaded.
    fn cold_page_acl(&self, _page: Id) -> Option<&PageAcl> {
        None
    }
    /// Returns a cold terminal Run, when the oracle has one loaded.
    fn cold_run(&self, _run: Id) -> Option<&RunView> {
        None
    }
    /// Returns a cold historical Question, when the oracle has one loaded.
    fn cold_question(&self, _question: Id) -> Option<&QuestionView> {
        None
    }
}

impl AudienceState for State {
    fn hot_state(&self) -> &State {
        self
    }
}

impl AudienceState for ReplayState {
    fn hot_state(&self) -> &State {
        self.hot()
    }

    fn cold_approval(&self, approval: Id) -> Option<&ApprovalView> {
        self.cold().approval_value(&approval)
    }

    fn cold_vault_request(&self, request: Id) -> Option<&VaultRequestView> {
        self.cold().vault_request_value(&request)
    }

    fn cold_message(&self, message: Id, chat: Id) -> Option<&MessageView> {
        self.message(message, chat)
    }

    fn cold_task(&self, task: Id) -> Option<&TaskView> {
        self.cold().task_value(&task)
    }

    fn cold_page_acl(&self, page: Id) -> Option<&PageAcl> {
        self.cold().page_acl_value(&page)
    }

    fn cold_run(&self, run: Id) -> Option<&RunView> {
        self.cold().terminal_run_value(&run)
    }

    fn cold_question(&self, question: Id) -> Option<&QuestionView> {
        self.cold().question_value(&question)
    }
}

/// The Hot resources one page observed while reading its routing rows.
#[derive(Default)]
pub struct HotPresence {
    runs: HashSet<Id>,
}

impl HotPresence {
    /// Records which requested resources Hot State held at one observation.
    pub fn observe(state: &State, ids: &RoutingIds) -> Self {
        Self {
            runs: ids
                .runs
                .iter()
                .filter(|run| state.runs.contains_key(run))
                .copied()
                .collect(),
        }
    }
}

/// Routing rows plus the Hot presence observed at their linearization point.
pub struct RoutingAuthority {
    /// The SQL routing rows for one record page.
    pub routing: Routing,
    /// Which requested resources Hot State held after the routing read.
    pub hot: HotPresence,
}

impl RoutingAuthority {
    /// Drops the routes of resources deleted inside the read window.
    ///
    /// A resource present before SQL but absent afterwards was deleted between
    /// the two observations, so its old route must not resurrect it. A resource
    /// absent at both observations is historical/evicted state and keeps its
    /// route.
    pub fn retain_live(&mut self, before: &HotPresence) {
        self.routing
            .runs
            .retain(|run, _| !before.runs.contains(run) || self.hot.runs.contains(run));
    }
}

/// The resource identifiers one record page needs to route its events.
pub fn routing_ids(events: &[Event]) -> RoutingIds {
    let mut runs = HashSet::new();
    let mut approvals = HashSet::new();
    let mut tasks = HashSet::new();
    let mut pages = HashSet::new();
    let mut vault_requests = HashSet::new();
    let mut messages = HashSet::new();
    for event in events {
        for (key, ids) in [
            ("run", &mut runs),
            ("approval", &mut approvals),
            ("task", &mut tasks),
            ("page", &mut pages),
            ("request", &mut vault_requests),
        ] {
            if let Some(id) = event_id(event, key) {
                ids.insert(id);
            }
        }
        if event.kind == EventKind::MessageAdded
            && let Some(message) = event_id(event, "message")
        {
            messages.insert(message);
        }
    }
    let sorted = |ids: HashSet<Id>| {
        let mut ids = ids.into_iter().collect::<Vec<_>>();
        ids.sort();
        ids
    };
    RoutingIds {
        runs: sorted(runs),
        approvals: sorted(approvals),
        tasks: sorted(tasks),
        pages: sorted(pages),
        vault_requests: sorted(vault_requests),
        messages: sorted(messages),
    }
}

/// The resolved delivery audience of one event for the live queue.
///
/// `Everyone` is the Space-wide audience (the fanout stops filtering);
/// `Accounts` is a deliberate superset of the accounts the final projection may
/// show it to; `Nobody` queues no event payload at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Audience {
    /// Every account in the Space.
    Everyone,
    /// The listed accounts may receive it.
    Accounts(HashSet<Id>),
    /// No account may receive it.
    Nobody,
}

/// One event kind's audience rule armed with the payload facts it names.
///
/// [`of`] is the only table that maps a kind to a rule; the candidate and
/// viewer paths below both match this small enum instead of keeping their own
/// per-kind lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Every account reads it.
    Everyone,
    /// Accounts that administer the Space read it.
    Admins,
    /// No account reads it.
    Nobody,
    /// The author and the acting User read it, through the shared gates.
    Own,
    /// Accounts that may use the named Bot read it.
    BotUsers,
    /// A shared Bot's picture or description change reaches its Users; any
    /// other update stays Own.
    BotSharedUpdate,
    /// Readers of the named Group read it.
    GroupReaders,
    /// Group creation, joins, and leaves follow their own membership rule.
    GroupMembership,
    /// A deletion reaches the members it records, or everyone when public.
    GroupDeletion,
    /// A grant reaches its principal and the Group's readers.
    GroupGrant,
    /// Readers of the Group that holds the named Task read it.
    TaskReaders,
    /// Readers of the named Board read it.
    BoardReaders,
    /// Board lifecycle and Grant changes can invalidate a reader's access.
    BoardAccess,
    /// A Message or File follows its Conversation's stream.
    ConversationStream,
    /// An Approval follows its Conversation, redacted for non-actors.
    ApprovalStream,
    /// A Question or its terminal outcome reaches its Conversation's readers.
    QuestionReaders,
    /// A work progress update reaches every reader of its Conversation.
    ConversationReaders,
    /// A Run's own stream: the Acting User, while the Conversation is readable.
    RunStream,
    /// Page content follows the Page's own ACL.
    PageContent,
    /// A share change reaches both sides of the change.
    PageSharing,
    /// A deletion reaches the audience the Page had.
    PageDeletion,
    /// A transfer reaches both owners and the Page's audience.
    PageTransfer,
    /// A Provider is Space-wide without an owner, and its owner's with one.
    Provider,
    /// A Space MCP server is every member's; a personal one its owner's.
    /// Clearing a retired Space-shared credential is an Admin-only notice.
    McpScope,
    /// A Space skill is every member's; a Bot's is subject to Bot access.
    Skill,
    /// A Bot-scoped memory or rule is hidden once the reader loses the Bot.
    BotRestricted,
    /// A Space-scoped Labs toggle reaches every member; a User-scoped one only
    /// reaches its author.
    Labs,
}

/// The authoritative audience rule for every event kind.
///
/// Exhaustive over [`EventKind::ALL`] by construction: adding a kind without a
/// row is a compile error, and there is no wildcard arm.
#[must_use]
pub fn of(kind: EventKind) -> Kind {
    match kind {
        // Space-wide facts every member can already read.
        EventKind::UserJoined
        | EventKind::UserRemoved
        | EventKind::UserUpdated
        | EventKind::UserTransferred
        | EventKind::SpaceUpdated
        | EventKind::SpaceQuotasUpdated
        | EventKind::SpaceLimitsUpdated
        | EventKind::SpaceReviewModel
        | EventKind::BotAccessChanged
        | EventKind::BotDeleted
        | EventKind::PluginRemoved => Kind::Everyone,
        // The pending invitation and package metadata belong to Admins only.
        EventKind::InvitationChanged
        | EventKind::PluginInstalled
        | EventKind::PluginUpdated
        | EventKind::PluginEnabled
        | EventKind::PluginDisabled
        | EventKind::PluginReported => Kind::Admins,
        // The file access a Run pinned is the Computer's, not a User's, event.
        EventKind::RunAccess => Kind::Nobody,
        EventKind::BotMoved | EventKind::BotRenamed => Kind::BotUsers,
        EventKind::BotUpdated => Kind::BotSharedUpdate,
        EventKind::ProviderAdded
        | EventKind::ProviderUpdated
        | EventKind::ProviderModelsUpdated
        | EventKind::ProviderKeyReplaced
        | EventKind::ProviderRemoved => Kind::Provider,
        EventKind::GroupCreated | EventKind::GroupMemberAdded | EventKind::GroupMemberRemoved => {
            Kind::GroupMembership
        }
        EventKind::GroupBotSubscriptionSet
        | EventKind::GroupBoardSet
        | EventKind::GroupCanvasSaved
        | EventKind::GroupArchived
        | EventKind::GroupUpdated => Kind::GroupReaders,
        EventKind::GroupDeleted => Kind::GroupDeletion,
        EventKind::GroupGrantSet | EventKind::GroupGrantRevoked => Kind::GroupGrant,
        EventKind::TaskCreated | EventKind::TaskUpdated | EventKind::TaskStateChanged => {
            Kind::TaskReaders
        }
        EventKind::BoardUpdated => Kind::BoardReaders,
        EventKind::BoardCreated
        | EventKind::BoardGrantSet
        | EventKind::BoardGrantRevoked
        | EventKind::BoardArchived
        | EventKind::BoardCanvasSaved
        | EventKind::BoardDeleted => Kind::BoardAccess,
        // The compacted span belongs to its Conversation: every Chat or Group
        // Thread reader receives it.
        EventKind::MessageAdded
        | EventKind::FileAdded
        | EventKind::FileDeleted
        | EventKind::ChatCompacted
        | EventKind::SummonAdded
        | EventKind::SummonDismissed
        | EventKind::ThreadArchived => Kind::ConversationStream,
        EventKind::PageCreated
        | EventKind::PageSaved
        | EventKind::PageRenamed
        | EventKind::PageArchived => Kind::PageContent,
        // A public link is the owner's alone: the event carries only the token
        // digest, and the owner is the one account that may copy the link.
        EventKind::PageAccessChanged
        | EventKind::PagePublicLinkEnabled
        | EventKind::PagePublicLinkRevoked => Kind::PageSharing,
        EventKind::PageDeleted => Kind::PageDeletion,
        EventKind::PageTransferred => Kind::PageTransfer,
        EventKind::RunQueued
        | EventKind::RunStarted
        | EventKind::RunContext
        | EventKind::RunFinished
        | EventKind::RunStep
        | EventKind::ActionStarted
        | EventKind::ActionFinished
        | EventKind::RunReply
        | EventKind::RunSteered
        | EventKind::SubagentAnswered
        | EventKind::RunPlanned
        | EventKind::RunWaiting
        | EventKind::RunResumed => Kind::RunStream,
        EventKind::ApprovalRequested | EventKind::ApprovalDecided | EventKind::ApprovalExpired => {
            Kind::ApprovalStream
        }
        EventKind::QuestionRequested | EventKind::QuestionDecided | EventKind::QuestionExpired => {
            Kind::QuestionReaders
        }
        EventKind::PlanUpdated => Kind::ConversationReaders,
        EventKind::MemoryAdded | EventKind::MemoryAnswered | EventKind::RuleAdded => {
            Kind::BotRestricted
        }
        EventKind::SkillAdded | EventKind::SkillUpdated | EventKind::SkillRemoved => Kind::Skill,
        EventKind::McpServerAdded
        | EventKind::McpServerUpdated
        | EventKind::McpServerRemoved
        | EventKind::McpServerAuthRequired
        | EventKind::McpOAuthClientSet
        | EventKind::McpOAuthClientCleared => Kind::McpScope,
        // Everything else belongs to its author and the User a Bot acts for,
        // after the shared Conversation and Run gates.
        EventKind::BotCreated
        | EventKind::BotTemplateLinkPublished
        | EventKind::BotTemplateLinkRevoked
        | EventKind::ComputerCreated
        | EventKind::ComputerUpdated
        | EventKind::ComputerRenamed
        | EventKind::ComputerDeleted
        | EventKind::ComputerGrantAdded
        | EventKind::ComputerGrantRemoved
        | EventKind::LocalExecutionPolicySet
        | EventKind::ComputerAppGrantSet
        | EventKind::ComputerAppGrantRevoked
        | EventKind::ComputerAppForegroundPolicySet
        | EventKind::ChatCreated
        | EventKind::GroupStateChanged
        | EventKind::RuleRemoved
        | EventKind::BotSkillEnabled
        | EventKind::BotSkillDisabled
        | EventKind::BotMcpEnabled
        | EventKind::BotMcpDisabled
        | EventKind::MemoryRemoved
        | EventKind::VaultRequested
        | EventKind::VaultSaved
        | EventKind::VaultAnswered
        | EventKind::VaultDeclined
        | EventKind::CredentialExpired
        | EventKind::VaultRemoved
        | EventKind::VaultUsed
        | EventKind::VaultUpdated
        | EventKind::VaultRequestGranted
        | EventKind::ScreenControl
        | EventKind::AutomationAdded
        | EventKind::AutomationUpdated
        | EventKind::AutomationRemoved
        | EventKind::AutomationFired
        | EventKind::AutomationFingerprint
        | EventKind::AutomationAutoPaused
        | EventKind::AutomationStopped
        | EventKind::NotificationMuted
        | EventKind::UserInFlightMode
        | EventKind::UserApprovalMode
        | EventKind::UserWebSearchSet
        | EventKind::UserPrimaryBotSet
        | EventKind::ApprovalExceptionAdded
        | EventKind::ApprovalExceptionRemoved
        | EventKind::ApprovalExceptionToggled => Kind::Own,
        EventKind::LabsFlagSet => Kind::Labs,
    }
}

/// Whether one event can change who reads the events after it on a page.
///
/// A catch-up page keeps one [`Visibility`] snapshot and rebuilds it before an
/// event that can change the answer for later events. The transport only asks
/// this function; the classification stays here with the audience rules it
/// belongs to.
#[must_use]
pub fn changes_audience(kind: EventKind) -> bool {
    // A public link changes who may read the Page through the public origin,
    // never who reads the Space's own event stream.
    if matches!(
        kind,
        EventKind::PagePublicLinkEnabled | EventKind::PagePublicLinkRevoked
    ) {
        return false;
    }
    matches!(
        of(kind),
        Kind::GroupMembership
            | Kind::GroupDeletion
            | Kind::GroupGrant
            | Kind::BoardAccess
            | Kind::PageSharing
            | Kind::PageDeletion
            | Kind::PageTransfer
    ) || matches!(
        kind,
        EventKind::BotAccessChanged
            | EventKind::BotDeleted
            | EventKind::PageArchived
            | EventKind::UserRemoved
    )
}

/// What the projection lets one account read right now.
///
/// The filter is rebuilt when a page starts, never held across a send: a
/// record page is filtered from a snapshot, and an event that changed the
/// snapshot reaches the next page.
#[derive(Clone, Default)]
pub struct Visibility {
    /// Whether the account administers the Space.
    pub administers: bool,
    /// The Bots the account may use.
    pub usable_bots: HashSet<Id>,
    /// The Bots the account owns.
    pub owned_bots: HashSet<Id>,
    /// The Chats the account owns and may still open.
    pub readable_chats: HashSet<Id>,
    /// The Groups the account currently belongs to.
    pub readable_groups: HashSet<Id>,
    /// The Groups the account may write in.
    pub posting_groups: HashSet<Id>,
    /// Every Group the projection knows.
    pub known_groups: HashSet<Id>,
    /// The (Group, Bot) pairs where the Bot still holds a Group grant.
    pub group_bots: HashSet<(Id, Id)>,
    /// The Runs the account acts for.
    pub readable_runs: HashSet<Id>,
    /// The Conversation that holds each Approval.
    pub approval_conversations: HashMap<Id, Id>,
    /// The routing facts of each Approval named by a record page, so terminal
    /// projections resolve the same direct responder as `approval_list`.
    pub approval_facts: HashMap<Id, ApprovalAudienceFacts>,
    /// The Conversation that holds each Run.
    pub run_conversations: HashMap<Id, Id>,
    /// The Subagent title of each Run that has one.
    pub run_subagent_titles: HashMap<Id, String>,
    /// The Review card context of each live Run, so live Group audience
    /// `ApprovalRequested` events match `State::approval_audience`.
    pub run_review_contexts: HashMap<Id, crate::state::ApprovalReviewContext>,
    /// The Thread that holds each Run, derived from its anchor Message.
    pub run_threads: HashMap<Id, Option<Id>>,
    /// The authoritative Thread identifier of each Group or Board Message in
    /// this page, so live and catch-up `MessageAdded` events carry their Thread
    /// without relying on client-side Run guesses.
    pub message_threads: HashMap<Id, Id>,
    /// The Run each Approval belongs to.
    pub approval_runs: HashMap<Id, Id>,
    /// The owner of each Local Computer an event names; a known non-Local
    /// Computer is recorded as `None` so an unknown/deleted Computer can fail
    /// closed without hiding a Hosted or SSH Computer's directory.
    pub local_computer_owners: ComputerLocalOwners,
    /// The owner of the Local Computer each Run runs on; `None` when the Run's
    /// recorded Home Computer is not Local. Absent when neither the Run nor
    /// its recorded Computer names a known machine.
    pub run_local_owners: HashMap<Id, Option<Id>>,
    /// The owner of each Bot named by the events.
    pub bot_owners: HashMap<Id, Id>,
    /// The Space Users named as acting Users by the events.
    pub known_users: HashSet<Id>,
    /// The (Conversation, User) pairs where the User holds `Post` in a
    /// writable Group or Board.
    pub container_post_users: HashSet<(Id, Id)>,
    /// Writable Groups or Boards whose `everyone` role includes `Post`.
    pub public_post_containers: HashSet<Id>,
    /// The (Conversation, User) pairs where the User may read a Group or Board.
    pub container_read_users: HashSet<(Id, Id)>,
    /// Groups or Boards whose `everyone` role includes `Read`.
    pub public_read_containers: HashSet<Id>,
    /// The Pages the account may read.
    pub readable_pages: HashSet<Id>,
    /// The source Chat, Group, or Board of each Page a page event names.
    ///
    /// A Page shared with a Group or Board follows that container's audience;
    /// an access change must reach the readers of both the old and the new
    /// source container.
    pub page_sources: HashMap<Id, Id>,
    /// The Group that holds each Task.
    pub task_groups: HashMap<Id, Id>,
    /// Boards the account may see, including legacy attached Boards.
    pub readable_boards: HashSet<Id>,
    /// Only standalone Boards have Conversation and Task streams.
    pub known_boards: HashSet<Id>,
    pub posting_boards: HashSet<Id>,
    pub board_bots: HashSet<(Id, Id)>,
    /// Whether `readable_chats` and `readable_runs` are the projection's answer
    /// rather than a test hook's role-only filter.
    pub readable_chats_known: bool,
}

/// Local owners of the Computers a projection's events name.
///
/// The map type keeps the subscription oracle's `(Id, Id)` construction (all
/// Local Computers it lists) while projections can record a known non-Local
/// Computer with no Local owner.
#[derive(Clone, Debug, Default)]
pub struct ComputerLocalOwners(HashMap<Id, Option<Id>>);

impl ComputerLocalOwners {
    fn insert_known(&mut self, computer: Id, owner: Option<Id>) {
        self.0.insert(computer, owner);
    }

    fn get(&self, computer: &Id) -> Option<Option<Id>> {
        self.0.get(computer).copied()
    }
}

impl FromIterator<(Id, Id)> for ComputerLocalOwners {
    fn from_iter<I: IntoIterator<Item = (Id, Id)>>(iter: I) -> Self {
        Self(
            iter.into_iter()
                .map(|(computer, owner)| (computer, Some(owner)))
                .collect(),
        )
    }
}

/// The routing facts resolved for one Run.
struct RunFacts {
    chat: Id,
    acting: Id,
    title: Option<String>,
    thread: Option<Id>,
    /// The Run's recorded Home Computer. Kept by routing even when the Run
    /// leaves Hot State and its Bot later moves to another Computer.
    computer: Option<Id>,
}

/// The routing facts resolved for one Approval.
struct ApprovalFacts {
    chat: Id,
    run: Id,
    acting: Option<Id>,
    computer: Option<Id>,
    transfer_from: Option<Id>,
    management: bool,
    bot: Option<Id>,
}

/// The Approval facts one projection snapshot needs to judge its audience.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApprovalAudienceFacts {
    pub computer: Id,
    pub transfer_from: Option<Id>,
    pub management: bool,
    pub bot: Id,
    pub acting: Id,
}

/// The routing facts resolved for one Question or Vault request.
struct RequestFacts {
    chat: Id,
    acting: Id,
}

struct ApprovalPage {
    conversations: HashMap<Id, Id>,
    runs: HashMap<Id, Id>,
    facts: HashMap<Id, ApprovalAudienceFacts>,
}

impl AudienceContext<'_> {
    fn state(&self) -> &State {
        match self {
            Self::Live { state, .. } | Self::CatchUp { state, .. } => state,
            Self::FullState(state) => state.hot_state(),
        }
    }

    /// Returns a cold Approval card when this context is a complete oracle.
    fn cold_approval(&self, approval: Id) -> Option<&ApprovalView> {
        match self {
            Self::FullState(state) => state.cold_approval(approval),
            Self::Live { .. } | Self::CatchUp { .. } => None,
        }
    }

    /// Returns a cold Message when this context is a complete oracle.
    fn cold_message(&self, message: Id, chat: Id) -> Option<&MessageView> {
        match self {
            Self::FullState(state) => state.cold_message(message, chat),
            Self::Live { .. } | Self::CatchUp { .. } => None,
        }
    }

    /// Resolves one Message's authoritative Group or Board Thread identifier.
    fn message_thread(&self, message: Id, chat: Id) -> Option<Id> {
        match self {
            Self::FullState(state) => state
                .cold_message(message, chat)
                .and_then(|view| view.thread_id),
            Self::Live { routing, .. } => routing
                .and_then(|meta| meta.message_threads.get(&message))
                .copied(),
            Self::CatchUp { authority, .. } => authority
                .and_then(|authority| authority.routing.message_threads.get(&message))
                .copied(),
        }
    }

    /// Returns a cold terminal Run when this context is a complete oracle.
    fn cold_run(&self, run: Id) -> Option<&RunView> {
        match self {
            Self::FullState(state) => state.cold_run(run),
            Self::Live { .. } | Self::CatchUp { .. } => None,
        }
    }

    /// Returns a cold historical Question when this context is a complete oracle.
    fn cold_question(&self, question: Id) -> Option<&QuestionView> {
        match self {
            Self::FullState(state) => state.cold_question(question),
            Self::Live { .. } | Self::CatchUp { .. } => None,
        }
    }

    /// Resolves one Run's placement and Subagent facts.
    ///
    /// Hot State wins when it still holds the Run. Otherwise Live uses the
    /// routing captured before eviction and CatchUp uses SQL routing only when
    /// the Hot-presence fence proves the Run was not deleted inside the read
    /// window. A route's Thread is preferred because SQL keeps it even when the
    /// anchor Message left Hot history.
    fn run(&self, run: Id) -> Option<RunFacts> {
        let state = self.state();
        let route = match self {
            Self::Live { routing, .. } => {
                routing
                    .and_then(|meta| meta.runs.get(&run))
                    .map(|route| RunFacts {
                        chat: route.chat,
                        acting: route.acting,
                        title: route.subagent_title.clone(),
                        thread: route.thread_id,
                        computer: route.computer,
                    })
            }
            Self::CatchUp { authority, .. } => authority
                .and_then(|authority| authority.routing.runs.get(&run))
                .map(|route| RunFacts {
                    chat: route.chat,
                    acting: route.acting,
                    title: route.subagent_title.clone(),
                    thread: route.thread_id,
                    computer: route.computer,
                }),
            Self::FullState(_) => None,
        };
        if let Some(view) = state.runs.get(&run).or_else(|| self.cold_run(run)) {
            return Some(RunFacts {
                chat: view.chat,
                acting: view.acting,
                title: view.subagent_title.clone(),
                thread: route
                    .as_ref()
                    .and_then(|route| route.thread)
                    .or_else(|| state.run_thread_id(view))
                    .or_else(|| {
                        self.cold_message(view.message, view.chat)
                            .and_then(|message| message.thread_id)
                    }),
                computer: view
                    .computer
                    .or_else(|| route.as_ref().and_then(|route| route.computer)),
            });
        }
        if let Self::CatchUp {
            authority: Some(authority),
            ..
        } = self
            && authority.hot.runs.contains(&run)
        {
            return None;
        }
        route
    }

    /// Resolves one Approval's Conversation and Run.
    fn approval(&self, approval: Id) -> Option<ApprovalFacts> {
        if let Some(view) = self.cold_approval(approval) {
            return Some(ApprovalFacts {
                chat: view.chat,
                run: view.run,
                acting: Some(view.acting),
                computer: Some(view.computer),
                transfer_from: (view.tool == "transfer_file")
                    .then_some(view.transfer_from)
                    .flatten(),
                management: view.reason == neha::record::ApprovalReason::SpaceManagement,
                bot: Some(view.bot),
            });
        }
        match self {
            Self::Live { routing, .. } => routing.and_then(|meta| {
                meta.approvals.get(&approval).map(|route| ApprovalFacts {
                    chat: route.chat,
                    run: route.run,
                    acting: Some(route.acting),
                    computer: Some(route.computer),
                    transfer_from: route.transfer_from,
                    management: route.management,
                    bot: Some(route.bot),
                })
            }),
            Self::CatchUp {
                authority: Some(authority),
                ..
            } => authority
                .routing
                .approvals
                .get(&approval)
                .map(|route| ApprovalFacts {
                    chat: route.chat,
                    run: route.run,
                    acting: Some(route.acting),
                    computer: Some(route.computer),
                    transfer_from: route.transfer_from,
                    management: route.management,
                    bot: Some(route.bot),
                }),
            Self::CatchUp { .. } | Self::FullState(_) => None,
        }
    }

    /// Resolves one Question's Conversation and acting User for the candidate
    /// audience. Catch-up pages do not request Question routes, and exact
    /// terminal visibility reads the Run route instead.
    fn question(&self, question: Id) -> Option<RequestFacts> {
        let state = self.state();
        if let Some(view) = state
            .questions
            .get(&question)
            .or_else(|| self.cold_question(question))
        {
            return Some(RequestFacts {
                chat: view.chat,
                acting: view.acting,
            });
        }
        match self {
            Self::Live { routing, .. } => routing.and_then(|meta| {
                meta.questions.get(&question).map(|route| RequestFacts {
                    chat: route.chat,
                    acting: route.acting,
                })
            }),
            Self::CatchUp { .. } | Self::FullState(_) => None,
        }
    }

    /// Resolves one Vault request's Conversation and acting User for the
    /// candidate audience.
    fn vault_request(&self, request: Id) -> Option<RequestFacts> {
        match self {
            Self::Live { routing, .. } => routing.and_then(|meta| {
                meta.vault_requests.get(&request).map(|route| RequestFacts {
                    chat: route.chat,
                    acting: route.acting,
                })
            }),
            Self::CatchUp {
                authority: Some(authority),
                ..
            } => authority
                .routing
                .vault_requests
                .get(&request)
                .map(|route| RequestFacts {
                    chat: route.chat,
                    acting: route.acting,
                }),
            Self::CatchUp { .. } => None,
            Self::FullState(state) => state.cold_vault_request(request).map(|view| RequestFacts {
                chat: view.chat,
                acting: view.acting,
            }),
        }
    }

    /// Resolves the Group that holds one Task.
    fn task(&self, task: Id) -> Option<Id> {
        if let Self::FullState(state) = self
            && let Some(view) = state.cold_task(task)
        {
            return Some(view.group);
        }
        match self {
            Self::Live { routing, .. } => {
                routing.and_then(|meta| meta.tasks.get(&task).map(|route| route.group))
            }
            Self::CatchUp {
                authority: Some(authority),
                ..
            } => authority.routing.tasks.get(&task).map(|route| route.group),
            Self::CatchUp { .. } | Self::FullState(_) => None,
        }
    }

    /// Resolves one Page's ACL facts from Hot state, pre-eviction commit
    /// routing, or catch-up SQL routing.
    fn page(&self, page: Id) -> Option<PageFacts<'_>> {
        if let Self::FullState(state) = self
            && let Some(acl) = state.cold_page_acl(page)
        {
            return Some(PageFacts {
                owner: acl.owner,
                access: &acl.access,
                source_chat: acl.source_chat,
            });
        }
        match self {
            Self::Live { routing, .. } => routing.and_then(|meta| {
                meta.pages.get(&page).map(|route| PageFacts {
                    owner: route.owner,
                    access: &route.access,
                    source_chat: route.source_chat,
                })
            }),
            Self::CatchUp {
                authority: Some(authority),
                ..
            } => authority.routing.pages.get(&page).map(|route| PageFacts {
                owner: route.owner,
                access: &route.access,
                source_chat: route.chat,
            }),
            Self::CatchUp { .. } | Self::FullState(_) => None,
        }
    }
}

struct PageFacts<'a> {
    owner: Id,
    access: &'a PageAccess,
    source_chat: Id,
}

impl Visibility {
    /// Builds the entries every rule for one event or one record page can read.
    ///
    /// The entries are a snapshot of this context: Hot State is authoritative,
    /// and routing fills only resources Hot no longer holds. The Board lookup
    /// scans attached Groups because Hot keeps no Board-to-Group index.
    pub fn for_events(context: &AudienceContext<'_>, account: Id, events: &[Event]) -> Self {
        let state = context.state();
        let approval_page = approval_page(context, events);
        let mut view = Self {
            administers: state
                .users
                .get(&account)
                .is_some_and(|user| user.role.administers()),
            readable_chats_known: true,
            ..Self::default()
        };
        let mut conversations = HashSet::new();
        let mut runs = HashSet::new();
        let mut tasks = HashSet::new();
        let mut pages = HashSet::new();
        let mut bots = HashSet::new();
        let mut boards = HashSet::new();
        for event in events {
            for acting in [event.acting, event_id(event, "acting")]
                .into_iter()
                .flatten()
            {
                if state.users.contains_key(&acting) {
                    view.known_users.insert(acting);
                }
            }
            for key in ["chat", "source_chat", "group"] {
                if let Some(conversation) = event_id(event, key) {
                    conversations.insert(conversation);
                }
            }
            if event.kind == EventKind::MessageAdded
                && let Some(items) = event
                    .data
                    .get("card")
                    .filter(|card| card.get("kind").and_then(Value::as_str) == Some("task_list"))
                    .and_then(|card| card.get("input"))
                    .and_then(|input| input.get("items"))
                    .and_then(Value::as_array)
            {
                for group in items
                    .iter()
                    .filter_map(|item| item.get("group").and_then(Value::as_str))
                    .filter_map(|group| group.parse::<Id>().ok())
                {
                    conversations.insert(group);
                }
            }
            if let Some(groups) = event.data.get("groups").and_then(Value::as_array) {
                for group in groups.iter().filter_map(Value::as_str) {
                    if let Ok(group) = group.parse() {
                        conversations.insert(group);
                    }
                }
            }
            for (key, ids) in [
                ("run", &mut runs),
                ("task", &mut tasks),
                ("page", &mut pages),
                ("bot", &mut bots),
            ] {
                if let Some(id) = event_id(event, key) {
                    ids.insert(id);
                }
            }
            if let Author::Bot(bot) = event.author {
                bots.insert(bot);
            }
            if let Some(computer) = event_id(event, "computer")
                && let Some(value) = state.computers.get(&computer)
            {
                view.local_computer_owners
                    .insert_known(computer, (value.kind == "local").then_some(value.owner));
            }
            if event.data.get("tool").and_then(Value::as_str) == Some("transfer_file")
                && let Some(computer) = event_id(event, "transfer_from")
                && let Some(value) = state.computers.get(&computer)
            {
                view.local_computer_owners
                    .insert_known(computer, (value.kind == "local").then_some(value.owner));
            }
            if let Some(board) = event_id(event, "board") {
                boards.insert(board);
            }
            if event.kind == EventKind::MessageAdded
                && let Some(message) = event_id(event, "message")
                && let Some(chat) = event_id(event, "chat")
                && let Some(thread_id) = context.message_thread(message, chat)
            {
                view.message_threads.insert(message, thread_id);
            }
        }

        for (approval, conversation) in &approval_page.conversations {
            view.approval_conversations.insert(*approval, *conversation);
            conversations.insert(*conversation);
            if let Some(run) = approval_page.runs.get(approval) {
                view.approval_runs.insert(*approval, *run);
                runs.insert(*run);
            }
        }
        for (approval, facts) in &approval_page.facts {
            view.approval_facts.insert(*approval, *facts);
            if state.users.contains_key(&facts.acting) {
                view.known_users.insert(facts.acting);
            }
            bots.insert(facts.bot);
            for computer in [Some(facts.computer), facts.transfer_from]
                .into_iter()
                .flatten()
            {
                if let Some(value) = state.computers.get(&computer) {
                    view.local_computer_owners
                        .insert_known(computer, (value.kind == "local").then_some(value.owner));
                }
            }
        }

        for run in runs {
            let Some(facts) = context.run(run) else {
                continue;
            };
            // Resolve the Run's recorded Home Computer, not its Bot's current
            // one: a Bot moved to a Hosted Computer must not expose the
            // directory a Run worked in on its old Local Computer.
            if let Some(computer) = facts.computer
                && let Some(value) = state.computers.get(&computer)
            {
                let owner = (value.kind == "local").then_some(value.owner);
                view.run_local_owners.insert(run, owner);
                view.local_computer_owners.insert_known(value.id, owner);
            }
            view.run_conversations.insert(run, facts.chat);
            view.run_threads.insert(run, facts.thread);
            conversations.insert(facts.chat);
            if let Some(title) = facts.title {
                view.run_subagent_titles.insert(run, title);
            }
            if let Some(live_run) = state.runs.get(&run) {
                let external = live_run.external_taint == Some(true)
                    || crate::state::taint::run_external_tainted_hot(state, run);
                if let Some(review_context) =
                    crate::state::approvals::review_context_for_run_with_taint(
                        live_run.origin,
                        external,
                    )
                {
                    view.run_review_contexts.insert(run, review_context);
                }
            }
            if facts.acting == account && state.reads_conversation(facts.chat, account) {
                view.readable_runs.insert(run);
            }
        }

        for task in tasks {
            let Some(group) = context.task(task) else {
                continue;
            };
            view.task_groups.insert(task, group);
            conversations.insert(group);
        }

        for page in pages {
            if let Some(facts) = context.page(page) {
                if state.can_read_page(facts.access, facts.owner, facts.source_chat, account) {
                    view.readable_pages.insert(page);
                }
                view.page_sources.insert(page, facts.source_chat);
                // An access change must reach the readers of the source
                // container too: they are the ones that lose the Page.
                conversations.insert(facts.source_chat);
            }
        }

        let bot_ids: Vec<Id> = bots.iter().copied().collect();
        for bot in bots {
            if let Some(bot) = state.bots.get(&bot) {
                view.bot_owners.insert(bot.id, bot.owner);
                if bot.access.allows(bot.owner, account) {
                    view.usable_bots.insert(bot.id);
                }
                if bot.owner == account {
                    view.owned_bots.insert(bot.id);
                }
            }
        }

        for board in boards {
            if let Some(board) = state.boards.get(&board)
                && state.board_readable(board, account, view.administers)
            {
                view.readable_boards.insert(board.board);
            }
        }

        for conversation in conversations {
            if let Some(chat) = state.chats.get(&conversation) {
                if state.reads_chat(conversation, account).is_some() {
                    view.readable_chats.insert(chat.id);
                }
            } else if let Some(board) = state
                .boards
                .get(&conversation)
                .filter(|board| board.standalone)
            {
                view.known_boards.insert(conversation);
                let grants = board.grants();
                if grants.can_read(account) {
                    view.readable_boards.insert(conversation);
                }
                if !board.archived && grants.can_post(account) {
                    view.posting_boards.insert(conversation);
                }
                for member in &board.members {
                    if let GroupMemberRef::User { id } = member.member {
                        if member.role.includes(neha::record::GroupRole::Read) {
                            view.container_read_users.insert((conversation, id));
                        }
                        if !board.archived && member.role.includes(neha::record::GroupRole::Post) {
                            view.container_post_users.insert((conversation, id));
                        }
                    }
                }
                view.container_read_users
                    .insert((conversation, board.owner));
                if !board.archived {
                    view.container_post_users
                        .insert((conversation, board.owner));
                }
                if let Some(everyone) = board.everyone {
                    if everyone.includes(neha::record::GroupRole::Read) {
                        view.public_read_containers.insert(conversation);
                    }
                    if !board.archived && everyone.includes(neha::record::GroupRole::Post) {
                        view.public_post_containers.insert(conversation);
                    }
                }
                for bot in &bot_ids {
                    if grants.bot_role(*bot).is_some() {
                        view.board_bots.insert((conversation, *bot));
                    }
                }
            } else if let Some(group) = state.groups.get(&conversation) {
                view.known_groups.insert(conversation);
                if state.user_in_group(conversation, account) {
                    view.readable_groups.insert(conversation);
                }
                if !group.archived
                    && state
                        .group_role(conversation, account)
                        .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
                {
                    view.posting_groups.insert(conversation);
                }
                for member in &group.members {
                    if let GroupMemberRef::User { id } = member.member {
                        if member.role.includes(neha::record::GroupRole::Read) {
                            view.container_read_users.insert((conversation, id));
                        }
                        if !group.archived && member.role.includes(neha::record::GroupRole::Post) {
                            view.container_post_users.insert((conversation, id));
                        }
                    }
                }
                view.container_read_users
                    .insert((conversation, group.owner));
                if !group.archived {
                    view.container_post_users
                        .insert((conversation, group.owner));
                }
                if let Some(everyone) = group.everyone {
                    if everyone.includes(neha::record::GroupRole::Read) {
                        view.public_read_containers.insert(conversation);
                    }
                    if !group.archived && everyone.includes(neha::record::GroupRole::Post) {
                        view.public_post_containers.insert(conversation);
                    }
                }
                for bot in &bot_ids {
                    if state.bot_role(conversation, *bot).is_some() {
                        view.group_bots.insert((conversation, *bot));
                    }
                }
            }
        }
        view
    }
}

/// Resolves every Approval a record page names in one pass.
///
/// A page may name up to 256 distinct Approvals. A complete oracle reads the
/// cold snapshot, and the routing lookup fills the Approvals a live commit or
/// catch-up page does not hold.
fn approval_page(context: &AudienceContext<'_>, events: &[Event]) -> ApprovalPage {
    let requested = routing_ids(events)
        .approvals
        .into_iter()
        .collect::<HashSet<_>>();
    let mut page = ApprovalPage {
        conversations: HashMap::new(),
        runs: HashMap::new(),
        facts: HashMap::new(),
    };
    if requested.is_empty() {
        return page;
    }
    for approval in &requested {
        let Some(facts) = context.approval(*approval) else {
            continue;
        };
        page.conversations.insert(*approval, facts.chat);
        page.runs.insert(*approval, facts.run);
        if let (Some(computer), Some(bot), Some(acting)) = (facts.computer, facts.bot, facts.acting)
        {
            page.facts.insert(
                *approval,
                ApprovalAudienceFacts {
                    computer,
                    transfer_from: facts.transfer_from,
                    management: facts.management,
                    bot,
                    acting,
                },
            );
        }
    }
    page
}

/// Whether an event is the Admin-only notice that a retired Space-shared
/// credential was cleared.
///
/// `mcp_disconnect` with `clear_legacy_space` records an `McpServerUpdated`
/// with no configuration change (`url`, `command`, and `headers` absent) and
/// `credential: false` under `scope: "space"`. The retired credential is
/// Admin-only, so the notice follows it: every Admin sees it, no member does.
/// A Bot credential update carries `bot` and is not this notice: its clear
/// reaches the Bot's owner and shared readers like any other Space credential
/// change.
fn clears_legacy_space_credential(event: &Event) -> bool {
    event.kind == EventKind::McpServerUpdated
        && event.data.get("scope").and_then(Value::as_str) == Some("space")
        && event.data.get("credential").and_then(Value::as_bool) == Some(false)
        && event.data.get("bot").is_none_or(Value::is_null)
        && ["url", "command", "headers"]
            .iter()
            .all(|key| event.data.get(*key).is_none_or(Value::is_null))
}

/// Returns the accounts whose live queue may admit an event.
///
/// The set is deliberately a superset: the subscription consumer still applies
/// the final visibility and projection rules when it dequeues the event. A
/// resource the routing cannot resolve widens the candidate audience to the
/// whole Space rather than risk dropping an event that a race makes visible.
pub fn candidate_accounts(event: &Event, context: &AudienceContext<'_>) -> Audience {
    let state = context.state();
    match of(event.kind) {
        Kind::Everyone => return Audience::Everyone,
        Kind::Admins => return Audience::Accounts(administrators(state)),
        Kind::Nobody => return Audience::Nobody,
        Kind::GroupDeletion => return member_deletion_candidates(event),
        Kind::BoardAccess if event.kind == EventKind::BoardDeleted => {
            return if has_board_members(event) {
                member_deletion_candidates(event)
            } else {
                legacy_board_deletion_candidates(state, event)
            };
        }
        Kind::GroupGrant | Kind::BoardAccess => {
            if event.data.get("principal").and_then(|principal| {
                serde_json::from_value::<GroupPrincipal>(principal.clone()).ok()
            }) == Some(GroupPrincipal::Everyone)
            {
                return Audience::Everyone;
            }
        }
        Kind::PageDeletion => return page_deletion_candidates(context, event),
        Kind::Provider if event.data.get("owner").is_none_or(Value::is_null) => {
            return Audience::Everyone;
        }
        Kind::McpScope if event.data.get("scope").and_then(Value::as_str) == Some("space") => {
            if clears_legacy_space_credential(event) {
                return Audience::Accounts(administrators(state));
            }
            // A Bot credential update names its Bot, so its audience follows
            // that Bot's sharing instead of broadcasting the Bot to the Space.
            if event.kind != EventKind::McpServerUpdated || event_bot(event).is_none() {
                return Audience::Everyone;
            }
        }
        Kind::Skill if event.data.get("library").and_then(Value::as_str) == Some("space") => {
            return Audience::Everyone;
        }
        _ => {}
    }
    parties(event, context)
}

/// The superset audience built from every party one event names.
fn parties(event: &Event, context: &AudienceContext<'_>) -> Audience {
    let state = context.state();
    let mut accounts = HashSet::new();
    let mut everyone = false;
    if let Author::User(author) = event.author {
        accounts.insert(author);
    }
    if let Some(acting) = event.acting {
        accounts.insert(acting);
    }
    for key in [
        "owner",
        "user",
        "acting",
        "from",
        "to",
        "creator",
        "archived_by",
        "deleted_by",
        "added_by",
        "removed_by",
        "by",
    ] {
        add_id(event.data.get(key), &mut accounts);
    }
    if let Some(users) = event.data.get("users").and_then(Value::as_array) {
        for user in users {
            add_id(Some(user), &mut accounts);
        }
    }
    add_principal(event.data.get("member"), state, &mut accounts);
    add_principal(event.data.get("principal"), state, &mut accounts);

    if let Some(bot) = data_id(event, "bot")
        && !add_bot_audience(state, bot, &mut accounts, &mut everyone)
    {
        everyone = true;
    }
    for key in ["chat", "source_chat", "group"] {
        if let Some(conversation) = data_id(event, key)
            && !add_conversation_audience(state, conversation, &mut accounts, &mut everyone)
        {
            everyone = true;
        }
    }
    if let Some(groups) = event.data.get("groups").and_then(Value::as_array) {
        for group in groups.iter().filter_map(Value::as_str) {
            if let Ok(group) = group.parse()
                && !add_group_audience(state, group, &mut accounts, &mut everyone)
            {
                everyone = true;
            }
        }
    }
    if let Some(run) = data_id(event, "run")
        && !add_run_audience(context, run, &mut accounts, &mut everyone)
    {
        everyone = true;
    }
    if let Some(approval) = data_id(event, "approval")
        && !add_approval_audience(context, approval, &mut accounts, &mut everyone)
    {
        everyone = true;
    }
    if let Some(question) = data_id(event, "question")
        && !add_question_audience(context, question, &mut accounts, &mut everyone)
    {
        everyone = true;
    }
    if let Some(request) = data_id(event, "request")
        && !add_request_audience(context, request, &mut accounts, &mut everyone)
    {
        everyone = true;
    }
    if let Some(page) = data_id(event, "page") {
        if !add_page_audience(context, page, &mut accounts, &mut everyone) {
            everyone = true;
        }
        if event.kind == EventKind::PageAccessChanged {
            add_page_access_audience(
                context,
                event,
                event.data.get("previous"),
                None,
                &mut accounts,
                &mut everyone,
            );
            add_page_access_audience(
                context,
                event,
                event.data.get("access"),
                None,
                &mut accounts,
                &mut everyone,
            );
        } else if event.kind == EventKind::PageTransferred {
            add_page_access_audience(
                context,
                event,
                event.data.get("access"),
                None,
                &mut accounts,
                &mut everyone,
            );
        }
    }
    if let Some(task) = data_id(event, "task")
        && !add_task_audience(context, task, &mut accounts, &mut everyone)
    {
        everyone = true;
    }
    if let Some(board) = data_id(event, "board") {
        if matches!(
            event.kind,
            EventKind::BoardCreated | EventKind::BoardUpdated
        ) && state
            .boards
            .get(&board)
            .is_some_and(|board| !board.standalone)
        {
            accounts.extend(administrators(state));
        }
        if !add_board_audience(state, board, &mut accounts, &mut everyone) {
            everyone = true;
        }
    }

    if everyone {
        Audience::Everyone
    } else {
        Audience::Accounts(accounts)
    }
}

// A standalone Board's snapshot always includes its Owner. Attached Boards
// have no such members, even when newer writers include the empty array.
fn has_board_members(event: &Event) -> bool {
    event
        .data
        .get("members")
        .and_then(Value::as_array)
        .is_some_and(|members| !members.is_empty())
}

fn member_deletion_candidates(event: &Event) -> Audience {
    let mut accounts = HashSet::new();
    if let Author::User(author) = event.author {
        accounts.insert(author);
    }
    if let Some(acting) = event.acting {
        accounts.insert(acting);
    }
    if event
        .data
        .get("was_public")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Audience::Everyone;
    }
    if let Some(members) = event.data.get("members").and_then(Value::as_array) {
        for member in members.iter().filter_map(Value::as_str) {
            if let Ok(member) = member.parse() {
                accounts.insert(member);
            }
        }
    }
    Audience::Accounts(accounts)
}

fn legacy_board_deletion_candidates(state: &State, event: &Event) -> Audience {
    let mut accounts = HashSet::new();
    if let Author::User(author) = event.author {
        accounts.insert(author);
    }
    if let Some(acting) = event.acting {
        accounts.insert(acting);
    }
    accounts.extend(administrators(state));
    let mut everyone = false;
    add_id(event.data.get("owner"), &mut accounts);
    if let Some(groups) = event.data.get("groups").and_then(Value::as_array) {
        for group in groups.iter().filter_map(Value::as_str) {
            if let Ok(group) = group.parse()
                && !add_group_audience(state, group, &mut accounts, &mut everyone)
            {
                everyone = true;
            }
        }
    }
    if everyone {
        Audience::Everyone
    } else {
        Audience::Accounts(accounts)
    }
}

fn page_deletion_candidates(context: &AudienceContext<'_>, event: &Event) -> Audience {
    let mut accounts = HashSet::new();
    let mut everyone = false;
    if let Author::User(author) = event.author {
        accounts.insert(author);
    }
    if let Some(acting) = event.acting {
        accounts.insert(acting);
    }
    add_page_access_audience(
        context,
        event,
        event.data.get("access"),
        event.data.get("source_chat"),
        &mut accounts,
        &mut everyone,
    );
    if everyone {
        Audience::Everyone
    } else {
        Audience::Accounts(accounts)
    }
}

fn administrators(state: &State) -> HashSet<Id> {
    state
        .users
        .values()
        .filter(|user| user.role.administers())
        .map(|user| user.id)
        .collect()
}

fn data_id(event: &Event, key: &str) -> Option<Id> {
    event_id(event, key)
}

fn event_id(event: &Event, key: &str) -> Option<Id> {
    event
        .data
        .get(key)
        .and_then(Value::as_str)
        .and_then(|id| id.parse().ok())
}

/// Returns the Bot an event is about, when it names one.
fn event_bot(event: &Event) -> Option<Id> {
    event_id(event, "bot")
}

/// Returns whether a shared Bot update carries a field every User of the Bot
/// may read: its picture or its description.
///
/// The owner's instructions, grants, Model, and management capability are not
/// shared; an update that changes only those stays with its owner.
fn shares_bot_update(event: &Event) -> bool {
    event.data.get("picture").is_some()
        || event.data.get("description").is_some()
        || event.data.get("clear_description").and_then(Value::as_bool) == Some(true)
}

fn add_id(value: Option<&Value>, accounts: &mut HashSet<Id>) {
    if let Some(id) = value.and_then(Value::as_str).and_then(|id| id.parse().ok()) {
        accounts.insert(id);
    }
}

fn add_principal(value: Option<&Value>, state: &State, accounts: &mut HashSet<Id>) {
    let Some(value) = value else {
        return;
    };
    if let Ok(principal) = serde_json::from_value::<GroupPrincipal>(value.clone()) {
        match principal {
            GroupPrincipal::User { id } => {
                accounts.insert(id);
            }
            GroupPrincipal::Bot { id } => {
                if let Some(owner) = state.bots.get(&id).map(|bot| bot.owner) {
                    accounts.insert(owner);
                }
            }
            GroupPrincipal::Everyone => {}
        }
    }
    if let Ok(member) = serde_json::from_value::<GroupMemberRef>(value.clone()) {
        match member {
            GroupMemberRef::User { id } => {
                accounts.insert(id);
            }
            GroupMemberRef::Bot { id } => {
                if let Some(owner) = state.bots.get(&id).map(|bot| bot.owner) {
                    accounts.insert(owner);
                }
            }
        }
    }
}

fn add_bot_audience(
    state: &State,
    bot: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let Some(bot) = state.bots.get(&bot) else {
        return false;
    };
    accounts.insert(bot.owner);
    match &bot.access {
        BotAccess::OwnerOnly => {}
        BotAccess::Everyone => *everyone = true,
        BotAccess::Named { users } => accounts.extend(users),
    }
    true
}

fn add_group_audience(
    state: &State,
    group: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let Some(group) = state.groups.get(&group) else {
        return false;
    };
    accounts.insert(group.owner);
    if group.everyone.is_some() {
        *everyone = true;
    }
    for member in &group.members {
        match member.member {
            GroupMemberRef::User { id } => {
                accounts.insert(id);
            }
            GroupMemberRef::Bot { id } => {
                if let Some(owner) = state.bots.get(&id).map(|bot| bot.owner) {
                    accounts.insert(owner);
                }
            }
        }
    }
    true
}

fn add_conversation_audience(
    state: &State,
    conversation: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    if let Some(chat) = state.chats.get(&conversation) {
        accounts.insert(chat.owner);
        return add_bot_audience(state, chat.bot, accounts, everyone);
    }
    if state
        .boards
        .get(&conversation)
        .is_some_and(|board| board.standalone)
    {
        return add_board_audience(state, conversation, accounts, everyone);
    }
    add_group_audience(state, conversation, accounts, everyone)
}

fn add_run_audience(
    context: &AudienceContext<'_>,
    run: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let Some(facts) = context.run(run) else {
        return false;
    };
    accounts.insert(facts.acting);
    add_conversation_audience(context.state(), facts.chat, accounts, everyone)
}

fn add_approval_audience(
    context: &AudienceContext<'_>,
    approval: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let Some(facts) = context.approval(approval) else {
        return false;
    };
    if let Some(acting) = facts.acting {
        accounts.insert(acting);
    }
    add_conversation_audience(context.state(), facts.chat, accounts, everyone)
}

fn add_question_audience(
    context: &AudienceContext<'_>,
    question: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let Some(facts) = context.question(question) else {
        return false;
    };
    accounts.insert(facts.acting);
    add_conversation_audience(context.state(), facts.chat, accounts, everyone)
}

fn add_request_audience(
    context: &AudienceContext<'_>,
    request: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let Some(facts) = context.vault_request(request) else {
        return false;
    };
    accounts.insert(facts.acting);
    add_conversation_audience(context.state(), facts.chat, accounts, everyone)
}

fn add_page_audience(
    context: &AudienceContext<'_>,
    page: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let Some(page) = context.page(page) else {
        return false;
    };
    add_page_access(
        context.state(),
        page.owner,
        Some(page.source_chat),
        page.access,
        accounts,
        everyone,
    );
    true
}

fn add_page_access_audience(
    context: &AudienceContext<'_>,
    event: &Event,
    access: Option<&Value>,
    source_chat: Option<&Value>,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) {
    let Some(access) =
        access.and_then(|value| serde_json::from_value::<PageAccess>(value.clone()).ok())
    else {
        return;
    };
    let owner = match event.author {
        Author::User(owner) => owner,
        Author::Bot(_) => return,
    };
    let source_chat = source_chat
        .and_then(Value::as_str)
        .and_then(|id| id.parse().ok())
        .or_else(|| {
            event_id(event, "page").and_then(|page| context.page(page).map(|p| p.source_chat))
        });
    add_page_access(
        context.state(),
        owner,
        source_chat,
        &access,
        accounts,
        everyone,
    );
}

fn add_page_access(
    state: &State,
    owner: Id,
    source_chat: Option<Id>,
    access: &PageAccess,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) {
    accounts.insert(owner);
    match access {
        PageAccess::OwnerOnly => {}
        PageAccess::People { users } => accounts.extend(users),
        PageAccess::Space => *everyone = true,
        PageAccess::Group => {
            if let Some(group) = source_chat {
                add_group_audience(state, group, accounts, everyone);
            }
        }
        PageAccess::Board => {
            if let Some(board) = source_chat {
                add_board_audience(state, board, accounts, everyone);
            }
        }
    }
}

/// Whether one Page access reaches one viewer through the containers it names.
fn page_access_visible(
    access: &PageAccess,
    owner: Id,
    account: Id,
    source: Option<Id>,
    view: &Visibility,
) -> bool {
    if owner == account {
        return true;
    }
    match access {
        PageAccess::Group => source.is_some_and(|group| view.readable_groups.contains(&group)),
        PageAccess::Board => source.is_some_and(|board| {
            view.known_boards.contains(&board) && view.readable_boards.contains(&board)
        }),
        access => access.allows(owner, account),
    }
}

fn add_task_audience(
    context: &AudienceContext<'_>,
    task: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let Some(group) = context.task(task) else {
        return false;
    };
    add_conversation_audience(context.state(), group, accounts, everyone)
}

fn add_board_audience(
    state: &State,
    board: Id,
    accounts: &mut HashSet<Id>,
    everyone: &mut bool,
) -> bool {
    let Some(board) = state.boards.get(&board) else {
        return false;
    };
    accounts.insert(board.owner);
    if board.standalone {
        *everyone |= board.everyone.is_some();
        for grant in &board.members {
            if let GroupMemberRef::User { id } = grant.member {
                accounts.insert(id);
            }
        }
        return true;
    }
    for group in state
        .groups
        .values()
        .filter(|group| group.board_id == Some(board.board))
    {
        add_group_audience(state, group.id, accounts, everyone);
    }
    true
}

fn member_deletion_visible(account: Id, event: &Event) -> bool {
    event.data.get("was_public").and_then(Value::as_bool) == Some(true)
        || event
            .data
            .get("members")
            .and_then(Value::as_array)
            .is_some_and(|members| {
                members
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|member| member.parse::<Id>().ok() == Some(account))
            })
}

impl Visibility {
    fn knows_threaded(&self, id: Id) -> bool {
        self.known_groups.contains(&id) || self.known_boards.contains(&id)
    }

    fn reads_threaded(&self, id: Id) -> bool {
        self.readable_groups.contains(&id)
            || (self.known_boards.contains(&id) && self.readable_boards.contains(&id))
    }
}

/// Returns whether one account may see an event, given what the projection
/// lets it read now.
pub fn visible_to(account: Id, event: &Event, view: &Visibility) -> bool {
    match of(event.kind) {
        Kind::Everyone => true,
        Kind::Admins => view.administers,
        Kind::Nobody => false,
        Kind::GroupDeletion => member_deletion_visible(account, event),
        Kind::GroupGrant => {
            let Some(group) = event_id(event, "group") else {
                return false;
            };
            let principal = event.data.get("principal").and_then(|principal| {
                serde_json::from_value::<GroupPrincipal>(principal.clone()).ok()
            });
            match principal {
                Some(GroupPrincipal::Everyone) => true,
                Some(GroupPrincipal::User { id }) if id == account => true,
                _ => view.readable_groups.contains(&group),
            }
        }
        Kind::GroupMembership => {
            let Some(group) = event_id(event, "group") else {
                return false;
            };
            if event.kind == EventKind::GroupCreated {
                return matches!(event.author, Author::User(id) if id == account);
            }
            let member = event
                .data
                .get("member")
                .and_then(|member| serde_json::from_value::<GroupMemberRef>(member.clone()).ok());
            view.readable_groups.contains(&group)
                || matches!(member, Some(GroupMemberRef::User { id }) if id == account)
        }
        Kind::GroupReaders => {
            event_id(event, "group").is_some_and(|group| view.readable_groups.contains(&group))
        }
        Kind::TaskReaders => event_id(event, "task")
            .and_then(|task| view.task_groups.get(&task))
            .is_some_and(|group| view.reads_threaded(*group)),
        Kind::BoardAccess if event.kind == EventKind::BoardDeleted => {
            if has_board_members(event) {
                return member_deletion_visible(account, event);
            }
            let Some(owner) = event.data.get("owner").and_then(Value::as_str) else {
                return view.administers
                    || matches!(event.author, Author::User(author) if author == account);
            };
            if owner == account.to_string() || view.administers {
                return true;
            }
            event
                .data
                .get("groups")
                .and_then(Value::as_array)
                .is_some_and(|groups| {
                    groups.iter().any(|group| {
                        group
                            .as_str()
                            .and_then(|group| group.parse::<Id>().ok())
                            .is_some_and(|group| view.readable_groups.contains(&group))
                    })
                })
        }
        Kind::BoardReaders | Kind::BoardAccess => {
            let Some(board) = event_id(event, "board") else {
                return false;
            };
            if matches!(
                event.kind,
                EventKind::BoardGrantSet | EventKind::BoardGrantRevoked
            ) && let Some(principal) = event.data.get("principal").and_then(|principal| {
                serde_json::from_value::<GroupPrincipal>(principal.clone()).ok()
            }) && (principal == GroupPrincipal::Everyone
                || principal == (GroupPrincipal::User { id: account }))
            {
                return true;
            }
            view.readable_boards.contains(&board)
        }
        Kind::ConversationStream => {
            if view.readable_chats_known
                && let Some(conversation) = conversation_of_event(event, view)
            {
                if view.knows_threaded(conversation) {
                    return view.reads_threaded(conversation);
                }
                if !view.readable_chats.contains(&conversation) {
                    return false;
                }
            }
            // The Conversation's own stream passed, but a Message that names a
            // Run still needs that Run's stream: a catch-up page must not
            // reveal a Run's work through a readable Chat.
            gates(account, event, view)
        }
        Kind::QuestionReaders => conversation_of_event(event, view).is_some_and(|conversation| {
            if view.knows_threaded(conversation) {
                view.reads_threaded(conversation)
            } else {
                view.readable_chats.contains(&conversation)
            }
        }),
        Kind::ConversationReaders => {
            conversation_of_event(event, view).is_some_and(|conversation| {
                if view.knows_threaded(conversation) {
                    view.reads_threaded(conversation)
                } else {
                    view.readable_chats.contains(&conversation)
                }
            })
        }
        Kind::ApprovalStream => {
            if let Some(conversation) = conversation_of_event(event, view)
                && view.knows_threaded(conversation)
            {
                return view.reads_threaded(conversation);
            }
            gates(account, event, view)
        }
        Kind::RunStream => gates(account, event, view),
        Kind::PageContent => {
            event_id(event, "page").is_some_and(|page| view.readable_pages.contains(&page))
        }
        Kind::PageSharing => {
            let Author::User(owner) = event.author else {
                return false;
            };
            let previous = event
                .data
                .get("previous")
                .cloned()
                .and_then(|value| serde_json::from_value::<PageAccess>(value).ok());
            let access = event
                .data
                .get("access")
                .cloned()
                .and_then(|value| serde_json::from_value::<PageAccess>(value).ok());
            let source =
                event_id(event, "page").and_then(|page| view.page_sources.get(&page).copied());
            owner == account
                || previous.is_some_and(|access| {
                    page_access_visible(&access, owner, account, source, view)
                })
                || access.is_some_and(|access| {
                    page_access_visible(&access, owner, account, source, view)
                })
        }
        Kind::PageDeletion => {
            let Author::User(owner) = event.author else {
                return false;
            };
            let access = event
                .data
                .get("access")
                .cloned()
                .and_then(|value| serde_json::from_value::<PageAccess>(value).ok());
            let group = event
                .data
                .get("source_chat")
                .and_then(Value::as_str)
                .and_then(|group| group.parse::<Id>().ok());
            if (matches!(access, Some(PageAccess::Group))
                && group.is_some_and(|group| view.readable_groups.contains(&group)))
                || (matches!(access, Some(PageAccess::Board))
                    && group.is_some_and(|id| {
                        view.known_boards.contains(&id) && view.readable_boards.contains(&id)
                    }))
            {
                return true;
            }
            owner == account || access.is_some_and(|access| access.allows(owner, account))
        }
        Kind::PageTransfer => {
            let from = event_id(event, "from");
            let to = event_id(event, "to");
            let access = event
                .data
                .get("access")
                .cloned()
                .and_then(|value| serde_json::from_value::<PageAccess>(value).ok());
            to == Some(account)
                || from == Some(account)
                || from
                    .is_some_and(|from| access.is_some_and(|access| access.allows(from, account)))
        }
        Kind::BotUsers => {
            own(account, event)
                || event_bot(event).is_some_and(|bot| view.usable_bots.contains(&bot))
        }
        Kind::BotSharedUpdate => {
            own(account, event)
                || (shares_bot_update(event)
                    && event_bot(event).is_some_and(|bot| view.usable_bots.contains(&bot)))
        }
        Kind::Provider => event.data.get("owner").is_none_or(Value::is_null) || own(account, event),
        Kind::McpScope => {
            if event.kind == EventKind::McpServerUpdated
                && let Some(bot) = event_bot(event)
            {
                return own(account, event) || view.usable_bots.contains(&bot);
            }
            if event.data.get("scope").and_then(Value::as_str) == Some("space") {
                return !clears_legacy_space_credential(event) || view.administers;
            }
            gates(account, event, view)
        }
        Kind::Skill => {
            if matches!(event.kind, EventKind::SkillAdded | EventKind::SkillUpdated)
                && !bot_restriction_holds(event, view)
            {
                return false;
            }
            if event.data.get("library").and_then(Value::as_str) == Some("space") {
                return true;
            }
            gates(account, event, view)
        }
        Kind::BotRestricted => bot_restriction_holds(event, view) && gates(account, event, view),
        Kind::Labs => {
            if event.data.get("scope").and_then(Value::as_str) == Some("space") {
                return true;
            }
            gates(account, event, view)
        }
        Kind::Own => gates(account, event, view),
    }
}

/// A Bot-scoped memory or rule stops reaching a User who may no longer use the
/// Bot, even when they wrote it while they could.
fn bot_restriction_holds(event: &Event, view: &Visibility) -> bool {
    event_bot(event).is_none_or(|bot| view.usable_bots.contains(&bot))
}

/// The shared gates every rule falls through to: the Conversation's stream and
/// the Run's stream, then the author and acting User.
fn gates(account: Id, event: &Event, view: &Visibility) -> bool {
    if view.readable_chats_known
        && let Some(conversation) = conversation_of_event(event, view)
    {
        if view.knows_threaded(conversation) {
            if !view.reads_threaded(conversation) {
                return false;
            }
        } else if !view.readable_chats.contains(&conversation) {
            return false;
        }
    }
    if view.readable_chats_known
        && !matches!(
            event.kind,
            EventKind::QuestionRequested | EventKind::QuestionDecided | EventKind::QuestionExpired
        )
        && let Some(run) = event_id(event, "run")
        && !view.readable_runs.contains(&run)
    {
        return false;
    }
    own(account, event)
}

fn own(account: Id, event: &Event) -> bool {
    matches!(event.author, Author::User(author) if author == account)
        || event.acting == Some(account)
}

fn conversation_of_event(event: &Event, view: &Visibility) -> Option<Id> {
    event_id(event, "chat")
        .or_else(|| {
            event_id(event, "approval")
                .and_then(|approval| view.approval_conversations.get(&approval).copied())
        })
        .or_else(|| {
            event_id(event, "run").and_then(|run| view.run_conversations.get(&run).copied())
        })
}

/// Resolves the schema of a built-in Vault template onto a `VaultRequested`
/// event, so every client renders the form from one shape.
///
/// The recorded event keeps the template alone; the projection fills the
/// resolved schema when the event carries none.
pub fn project_event(mut event: Event) -> Event {
    project_event_in_place(&mut event);
    event
}

/// Fills one event's derived Vault schema in place, returning whether it changed.
fn project_event_in_place(event: &mut Event) -> bool {
    if event.kind != EventKind::VaultRequested {
        return false;
    }
    let Some(data) = event.data.as_object_mut() else {
        return false;
    };
    if data.get("schema").is_some_and(|schema| !schema.is_null()) {
        return false;
    }
    let resolved = data
        .get("template")
        .and_then(Value::as_str)
        .and_then(|template| VaultTemplate::from_str(template).ok())
        .and_then(VaultTemplate::schema);
    if let Some(schema) = resolved
        && let Ok(value) = serde_json::to_value(schema)
    {
        data.insert("schema".to_owned(), value);
        return true;
    }
    false
}

/// Returns whether an Approval event's owner-local fields must be hidden from
/// `account` under this visibility snapshot.
fn hides_approval_event(event: &Event, view: &Visibility, account: Id) -> bool {
    let computer =
        event_id(event, "computer").and_then(|computer| view.local_computer_owners.get(&computer));
    let bot = event_id(event, "bot").or(match event.author {
        Author::Bot(bot) => Some(bot),
        _ => None,
    });
    crate::approval_text::hides_card_path(
        computer,
        bot.is_some_and(|bot| view.owned_bots.contains(&bot)),
        account,
    )
}

/// Recomputes one Approval event's summary without the working directory.
fn hidden_event_summary(data: &Value) -> Value {
    let style = data
        .get("path_style")
        .and_then(|value| serde_json::from_value::<neha::folder::PathStyle>(value.clone()).ok())
        .unwrap_or_default();
    let tool = data.get("tool").and_then(Value::as_str).unwrap_or_default();
    let arguments = data.get("arguments").cloned().unwrap_or(Value::Null);
    Value::String(crate::approval_text::hidden_approval_summary(
        tool, &arguments, style,
    ))
}

/// Whether a Run's local working directory must be hidden from `account`.
fn hides_run_context(event: &Event, view: &Visibility, account: Id) -> bool {
    match event_id(event, "run").and_then(|run| view.run_local_owners.get(&run).copied()) {
        Some(Some(owner)) => owner != account,
        Some(None) => false,
        // The recorded Home Computer is unknown (an older record or a machine
        // that left the record): fail closed for everyone but the Bot's own
        // owner rather than fall back to the Bot's current machine.
        None => match event.author {
            Author::Bot(bot) => !view.owned_bots.contains(&bot),
            _ => true,
        },
    }
}

/// What one viewer receives for a broadcast Event.
#[derive(Clone, Debug, PartialEq)]
pub enum ProjectedEvent {
    /// The broadcast Event is already exactly what this viewer receives.
    ///
    /// Its serialized frame is viewer-independent, so a live fanout may share
    /// one serialized copy between every viewer whose projection is
    /// `Unmodified`.
    Unmodified,
    /// The viewer receives this independently projected Event.
    ///
    /// The event carries viewer-specific redaction or redaction-derived data
    /// (Run aggregation, shared Bot fields, local paths, Group Approvals,
    /// Board audience), so its frame is serialized for this viewer alone and
    /// never shared with another viewer.
    Custom(Event),
}

/// The projection one viewer receives, or `None` when the event is not theirs.
///
/// A Group reader who cannot read a Run's own stream receives the aggregate
/// `GroupStateChanged` instead of the Run, a shared Bot User receives only a
/// picture or description change, a deleted Board drops the audience it
/// carried, and a Group Approval is redacted for everyone but the Acting User.
/// An event none of those rules change is [`ProjectedEvent::Unmodified`], so
/// its serialized live frame may be shared between viewers.
/// Whether one persisted `task_list` item names a container this viewer can read.
fn task_list_item_readable(item: &Value, view: &Visibility) -> bool {
    item.get("group")
        .and_then(Value::as_str)
        .and_then(|group| group.parse::<Id>().ok())
        .is_some_and(|group| view.reads_threaded(group))
}

/// Whether a live `task_list` MessageAdded event contains any item the viewer
/// cannot read and therefore needs a viewer-specific projection.
fn task_list_needs_projection(event: &Event, view: &Visibility) -> bool {
    if event.kind != EventKind::MessageAdded {
        return false;
    }
    let Some(card) = event.data.get("card") else {
        return false;
    };
    if card.get("kind").and_then(Value::as_str) != Some("task_list") {
        return false;
    }
    let Some(items) = card
        .get("input")
        .and_then(|input| input.get("items"))
        .and_then(Value::as_array)
    else {
        return false;
    };
    items
        .iter()
        .any(|item| !task_list_item_readable(item, view))
}

pub fn project_for_viewer(account: Id, event: &Event, view: &Visibility) -> Option<ProjectedEvent> {
    if matches!(
        event.kind,
        EventKind::RunQueued
            | EventKind::RunStarted
            | EventKind::RunFinished
            | EventKind::RunWaiting
            | EventKind::RunResumed
    ) && let Some(run) = event_id(event, "run")
        && let Some(group) = view.run_conversations.get(&run).copied()
        && view.readable_groups.contains(&group)
        && !view.readable_runs.contains(&run)
    {
        let mut projected = event.clone();
        projected.kind = EventKind::GroupStateChanged;
        projected.data = serde_json::json!({"group": group});
        projected.acting = None;
        return Some(ProjectedEvent::Custom(projected));
    }
    if !visible_to(account, event, view) {
        return None;
    }
    // A shared Reader learns that a Bot's picture or description changed, but
    // none of the private settings that may share the same update. The owner
    // keeps the full event.
    let shared_bot_update = event.kind == EventKind::BotUpdated
        && event_bot(event).is_some_and(|bot| !view.owned_bots.contains(&bot));
    let run_context_hides =
        event.kind == EventKind::RunContext && hides_run_context(event, view, account);
    let approval_hides =
        event.kind == EventKind::ApprovalRequested && hides_approval_event(event, view, account);
    let board_deleted = event.kind == EventKind::BoardDeleted;
    let bot_deleted = event.kind == EventKind::BotDeleted
        && event.data.get("groups").is_some_and(Value::is_array);
    let threaded_approval = matches!(
        event.kind,
        EventKind::ApprovalRequested | EventKind::ApprovalDecided | EventKind::ApprovalExpired
    )
    .then(|| conversation_of_event(event, view))
    .flatten()
    .filter(|conversation| view.knows_threaded(*conversation));
    let approval_projection = threaded_approval
        .map(|conversation| approval_projection(event, view, account, conversation));
    // A threaded Approval reaches every reader as the bounded audience shape,
    // except the direct responder whose full card is the one they answer. The
    // acting User is not always that responder (another User's Local Computer
    // or a lost Group role), and terminal events carry no answerable card.
    let group_approval = approval_projection
        .as_ref()
        .is_some_and(|projection| match event.kind {
            EventKind::ApprovalRequested => !(projection.direct && projection.can_answer),
            EventKind::ApprovalDecided => event.acting != Some(account),
            EventKind::ApprovalExpired => {
                if projection.facts_known {
                    !projection.direct
                } else {
                    event.acting != Some(account)
                }
            }
            _ => false,
        });
    let question_projection = event.kind == EventKind::QuestionRequested;
    let vault_projection = event.kind == EventKind::VaultRequested;
    let task_list_projection = task_list_needs_projection(event, view);
    let message_thread = if event.kind == EventKind::MessageAdded
        && event.data.get("thread_id").is_none_or(Value::is_null)
    {
        event_id(event, "message").and_then(|message| view.message_threads.get(&message).copied())
    } else {
        None
    };
    // Only a branch that can change the event clones it. An untouched event is
    // `Unmodified`, so the live fanout can share its serialized frame.
    if !(shared_bot_update
        || run_context_hides
        || approval_hides
        || board_deleted
        || bot_deleted
        || group_approval
        || question_projection
        || vault_projection
        || task_list_projection
        || message_thread.is_some())
    {
        return Some(ProjectedEvent::Unmodified);
    }

    let mut projected = event.clone();
    let mut modified = false;
    if let Some(thread_id) = message_thread
        && let Some(data) = projected.data.as_object_mut()
    {
        data.insert("thread_id".to_owned(), serde_json::json!(thread_id));
        modified = true;
    }
    if vault_projection {
        modified |= project_event_in_place(&mut projected);
    }
    if task_list_projection {
        let mut pruned = false;
        let mut emptied = false;
        if let Some(input) = projected
            .data
            .get_mut("card")
            .and_then(|card| card.get_mut("input"))
            .and_then(Value::as_object_mut)
        {
            if let Some(items) = input.get_mut("items").and_then(Value::as_array_mut) {
                // Remove unreadable cross-group items before the live frame
                // leaves the server; the persisted snapshot stays untouched.
                let before = items.len();
                items.retain(|item| task_list_item_readable(item, view));
                pruned = items.len() < before;
                emptied = items.is_empty();
            }
            if pruned {
                // A pruned list no longer has the original total; keeping it
                // would leak private cross-group counts and show a misleading
                // truncation footer.
                input.remove("total_count");
            }
        }
        if emptied {
            let has_text = projected
                .data
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.trim().is_empty());
            let has_files = projected
                .data
                .get("file")
                .is_some_and(|file| !file.is_null())
                || projected
                    .data
                    .get("files")
                    .and_then(Value::as_array)
                    .is_some_and(|files| !files.is_empty());
            if !has_text && !has_files {
                // A bare list Card whose every item was pruned carries no
                // readable content; drop the live frame instead of sending an
                // empty card that clients would show as a broken placeholder.
                return None;
            }
            if let Some(data) = projected.data.as_object_mut() {
                data.remove("card");
            }
        }
        modified = true;
    }
    if run_context_hides && let Some(data) = projected.data.as_object_mut() {
        // A Run's working directory on a Local Computer belongs to the
        // machine's owner. Another User acting for a shared Bot receives the
        // event without the host path.
        let mut removed = data.remove("working_dir").is_some();
        removed |= data.remove("cwd").is_some();
        modified |= removed;
    }
    if shared_bot_update && let Some(data) = projected.data.as_object_mut() {
        data.retain(|key, _| {
            matches!(
                key.as_str(),
                "bot" | "picture" | "description" | "clear_description"
            )
        });
        // After the private-field cuts, a reader with nothing new to apply
        // would only refresh for an empty `{bot}` payload.
        if data.len() <= 1 {
            return None;
        }
        modified = true;
    }
    if approval_hides {
        // Another User's Local Computer directory is never part of the card
        // an account receives, whether they act for the Run or only read the
        // shared thread. A recorded Computer the projection cannot resolve
        // (for example a deleted Local Computer) fails closed for everyone
        // but the Bot's owner, exactly like RunContext. The derived summary
        // drops the hidden directory too.
        let summary = hidden_event_summary(&projected.data);
        if let Some(data) = projected.data.as_object_mut() {
            data.insert("cwd".to_owned(), Value::Null);
            data.insert("summary".to_owned(), summary);
            // A lasting scope or legacy folder grant may carry the same
            // private Local directory: clear them with the cwd.
            for key in [
                "lasting_scope",
                "lasting_scope_display",
                "grant_folder",
                "read_grant_folder",
            ] {
                data.insert(key.to_owned(), Value::Null);
            }
        }
        modified = true;
    }
    if board_deleted && let Some(data) = projected.data.as_object_mut() {
        // The audience travels in the record so the server can filter the
        // event after the projection removed the Board; it is not client data.
        data.remove("owner");
        data.remove("groups");
        data.remove("members");
        data.remove("was_public");
        modified = true;
    }
    if bot_deleted
        && let Some(groups) = projected
            .data
            .get_mut("groups")
            .and_then(Value::as_array_mut)
    {
        groups.retain(|group| {
            group
                .as_str()
                .and_then(|group| group.parse::<Id>().ok())
                .is_some_and(|group| view.reads_threaded(group))
        });
        modified = true;
    }
    if question_projection && let Some(conversation) = conversation_of_event(&projected, view) {
        let acting = event_id(&projected, "acting");
        let bot = event_id(&projected, "bot").or(match projected.author {
            Author::Bot(bot) => Some(bot),
            _ => None,
        });
        let bot_granted = bot.is_some_and(|bot| {
            view.group_bots.contains(&(conversation, bot))
                || view.board_bots.contains(&(conversation, bot))
        });
        let threaded = view.knows_threaded(conversation);
        let can_answer = if threaded {
            (view.posting_groups.contains(&conversation)
                || view.posting_boards.contains(&conversation))
                && bot_granted
        } else {
            acting == Some(account)
                && view.readable_chats.contains(&conversation)
                && bot.is_some_and(|bot| view.usable_bots.contains(&bot))
        };
        let acting_can = if threaded {
            acting.is_some_and(|acting| {
                view.known_users.contains(&acting)
                    && (view.container_post_users.contains(&(conversation, acting))
                        || view.public_post_containers.contains(&conversation))
                    && bot_granted
            })
        } else {
            can_answer
        };
        let direct = can_answer && (acting == Some(account) || !acting_can);
        if let Some(data) = projected.data.as_object_mut() {
            data.insert("direct".to_owned(), serde_json::json!(direct));
            data.insert("can_answer".to_owned(), serde_json::json!(can_answer));
            if let Some(acting) = acting {
                data.insert("waiting_on".to_owned(), serde_json::json!(acting));
            }
        }
        modified = true;
    }
    if group_approval && let Some(projection) = approval_projection.as_ref() {
        let data = approval_audience_data(
            projected.kind,
            &projected.data,
            ApprovalAudienceMeta {
                conversation: projection.conversation,
                can_answer: projection.can_answer,
                waiting_on: projection.waiting_on,
                direct: projection.direct,
                owner_only: projection.owner_only,
                subagent_title: projection.subagent_title.as_deref(),
                thread: projection.thread,
                review_context: projection.review_context,
                hide_path: projection.hide_path,
            },
        );
        projected.data = data;
        modified = true;
    }
    if !modified {
        return Some(ProjectedEvent::Unmodified);
    }
    Some(ProjectedEvent::Custom(projected))
}

struct ApprovalProjection {
    conversation: Id,
    can_answer: bool,
    waiting_on: Id,
    direct: bool,
    owner_only: bool,
    subagent_title: Option<String>,
    thread: Option<Id>,
    review_context: Option<crate::state::ApprovalReviewContext>,
    hide_path: bool,
    facts_known: bool,
}

/// Computes the bounded audience of one threaded Approval event from the
/// projection snapshot. `State::approval_audience` reads the same facts from
/// Hot state, so live, catch-up, and list projections agree.
fn approval_projection(
    event: &Event,
    view: &Visibility,
    account: Id,
    conversation: Id,
) -> ApprovalProjection {
    let id = |field: &str| {
        event
            .data
            .get(field)
            .and_then(Value::as_str)
            .and_then(|id| id.parse::<Id>().ok())
    };
    let approval = event_id(event, "approval");
    let expired_facts = (event.kind == EventKind::ApprovalExpired)
        .then(|| approval.and_then(|approval| view.approval_facts.get(&approval).copied()))
        .flatten();
    let facts_known = event.kind != EventKind::ApprovalExpired || expired_facts.is_some();
    let (computer, transfer_from, management, bot, acting) = match expired_facts {
        Some(facts) => (
            Some(facts.computer),
            facts.transfer_from,
            facts.management,
            Some(facts.bot),
            Some(facts.acting),
        ),
        None => {
            let management =
                event.data.get("reason").and_then(Value::as_str) == Some("space_management");
            let tool = event
                .data
                .get("tool")
                .and_then(Value::as_str)
                .unwrap_or_default();
            (
                id("computer"),
                (tool == "transfer_file")
                    .then_some(id("transfer_from"))
                    .flatten(),
                management,
                id("bot"),
                id("acting"),
            )
        }
    };
    let local_owners: Vec<Id> = computer
        .into_iter()
        .chain(transfer_from)
        .filter_map(|computer| {
            view.local_computer_owners
                .get(&computer)
                .and_then(|owner| owner)
        })
        .collect();
    let bot_owner = bot.and_then(|bot| view.bot_owners.get(&bot).copied());
    let local_owner_matches = local_owners.iter().all(|owner| *owner == account);
    let hide_path = hides_approval_event(event, view, account);
    // The Group's own rule, built from the projection's snapshot exactly as
    // `State::approval_refusal` builds it from Hot state. A Bot removed from
    // the Group closes the answer here too.
    let can_answer = match (acting, bot) {
        (Some(acting), Some(bot)) => {
            local_owner_matches
                && crate::state::GroupApprovalFacts {
                    management,
                    acting,
                    bot,
                    member_post: view.posting_groups.contains(&conversation)
                        || view.posting_boards.contains(&conversation),
                    bot_in_group: view.group_bots.contains(&(conversation, bot))
                        || view.board_bots.contains(&(conversation, bot)),
                    owns_bot: view.owned_bots.contains(&bot),
                    local_computer_owner: local_owners.first().copied(),
                }
                .refusal(account)
                .is_none()
        }
        _ => false,
    };
    let acting_authorized = management
        && acting.is_some_and(|acting| {
            view.known_users.contains(&acting)
                && (view.container_read_users.contains(&(conversation, acting))
                    || view.public_read_containers.contains(&conversation))
        });
    let waiting_on = if let Some(owner) = local_owners.first() {
        *owner
    } else if management {
        if acting_authorized {
            acting.unwrap_or(account)
        } else {
            bot_owner.or(acting).unwrap_or(account)
        }
    } else {
        acting.unwrap_or(account)
    };
    let direct = if can_answer {
        if !local_owners.is_empty() {
            local_owners.iter().all(|owner| *owner == account)
        } else if management {
            (account == acting.unwrap_or(account) && acting_authorized)
                || bot_owner == Some(account)
        } else {
            let acting_can = acting.is_some_and(|acting| {
                let can_post = view.known_users.contains(&acting)
                    && (view.container_post_users.contains(&(conversation, acting))
                        || view.public_post_containers.contains(&conversation));
                let bot_granted = bot.is_some_and(|bot| {
                    view.group_bots.contains(&(conversation, bot))
                        || view.board_bots.contains(&(conversation, bot))
                });
                can_post && bot_granted
            });
            account == acting.unwrap_or(account) || !acting_can
        }
    } else {
        false
    };
    let run = event_id(event, "run")
        .or_else(|| approval.and_then(|approval| view.approval_runs.get(&approval).copied()));
    let subagent_title = run.and_then(|run| view.run_subagent_titles.get(&run).cloned());
    let thread = run.and_then(|run| view.run_threads.get(&run).copied().flatten());
    let reason = event.data.get("reason").and_then(Value::as_str);
    let rule_absent = event.data.get("rule").is_none_or(Value::is_null);
    let projects_review_context = event.kind == EventKind::ApprovalRequested
        && (reason == Some("review") || (reason == Some("rule") && rule_absent));
    let review_context = projects_review_context
        .then(|| run.and_then(|run| view.run_review_contexts.get(&run).copied()))
        .flatten()
        .filter(|context| {
            reason == Some("review")
                || !matches!(
                    context,
                    crate::state::ApprovalReviewContext::ExternalContent
                )
        });
    ApprovalProjection {
        conversation,
        can_answer,
        waiting_on,
        direct,
        owner_only: !local_owners.is_empty(),
        subagent_title,
        thread,
        review_context,
        hide_path,
        facts_known,
    }
}

struct ApprovalAudienceMeta<'a> {
    conversation: Id,
    can_answer: bool,
    waiting_on: Id,
    direct: bool,
    owner_only: bool,
    subagent_title: Option<&'a str>,
    thread: Option<Id>,
    review_context: Option<crate::state::ApprovalReviewContext>,
    hide_path: bool,
}

/// The Approval shape a Group reader other than the Acting User receives.
fn approval_audience_data(kind: EventKind, data: &Value, meta: ApprovalAudienceMeta<'_>) -> Value {
    let ApprovalAudienceMeta {
        conversation,
        can_answer,
        waiting_on,
        direct,
        owner_only,
        subagent_title,
        thread,
        review_context,
        hide_path,
    } = meta;
    let field = |key: &str| data.get(key).cloned().unwrap_or(Value::Null);
    match kind {
        EventKind::ApprovalRequested => {
            let mut value = serde_json::json!({
                "approval": field("approval"),
                "conversation": conversation,
                "bot": field("bot"),
                "computer": field("computer"),
                // The Subagent whose Run asks, so a member who cannot read the
                // acting User's private Card still names the source.
                "subagent_title": subagent_title,
                "thread": thread,
                "action": field("action"),
                "tool": field("tool"),
                "server": field("server"),
                "arguments": field("arguments"),
                "summary": if hide_path { hidden_event_summary(data) } else { field("summary") },
                "reason": field("reason"),
                // A Group reader applies the same forced-open rule as the
                // Acting User's card, so the flag travels with the reason.
                "ambiguous": field("ambiguous"),
                "review_reason": field("review_reason"),
                "review_unavailable": data
                    .get("review_unavailable")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                "review_failed": data
                    .get("review_failed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                "http_fill_origin": field("http_fill_origin"),
                "cautions": field("cautions"),
                "lasting_scope": if hide_path { Value::Null } else { field("lasting_scope") },
                "cwd": if hide_path { Value::Null } else { field("cwd") },
                "path_style": field("path_style"),
                "waiting_on": waiting_on,
                "decided": Value::Null,
                "expires_at": field("expires_at"),
                "expired": data.get("expired").cloned().unwrap_or(Value::Bool(false)),
                "can_answer": can_answer,
            });
            if direct {
                value["direct"] = serde_json::json!(true);
            }
            if owner_only {
                value["owner_only"] = serde_json::json!(true);
            }
            if let Some(context) = review_context {
                value["review_context"] = serde_json::json!(context);
            }
            if let Some(draft) = data.get("outgoing_draft") {
                value["outgoing_draft"] = draft.clone();
            }
            value
        }
        EventKind::ApprovalDecided => {
            let mut value = serde_json::json!({
                "approval": field("approval"),
                "conversation": conversation,
                "subagent_title": subagent_title,
                "thread": thread,
                "decided": field("allow"),
                "can_answer": false,
            });
            if let Some(context) = review_context {
                value["review_context"] = serde_json::json!(context);
            }
            if let Some(draft) = data.get("outgoing_draft") {
                value["outgoing_draft"] = draft.clone();
            }
            value
        }
        EventKind::ApprovalExpired => serde_json::json!({
            "approval": field("approval"),
            "conversation": conversation,
            "subagent_title": subagent_title,
            "thread": thread,
            "expired": true,
            "can_answer": false,
        }),
        _ => data.clone(),
    }
}

#[cfg(test)]
mod tests;
