//! The storage-independent state surface the event reducer owns.
//!
//! [`State`] and [`OverlayState`] implement the same collection operations. The
//! collection specification below is authoritative: it generates both the
//! trait and the overlay storage so a new State field cannot be added to only
//! one implementation.

use neha::id::Id;
use neha::record::{GroupRole, NotificationScope, PlanState};
use neha::seq::Seq;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::RunScope;
use super::VaultRequestView;
use super::chats::ChatRuns;
use super::container::{ContainerKind, HasGrants};
use super::standing::{StandingWorkFireView, StandingWorkView};
use super::{
    BotView, ChatStatus, ChatView, CompactionView, ComputerView, FileView, GroupView, MessageView,
    ModelView, PageAcl, PageRecord, PlanProgress, ProviderView, RunReply, RunUsage, RunView, State,
    ThreadView, Usage, UserView,
};
use neha::time::Timestamp;

/// A typed entity key that a reducer expected to have loaded.
#[derive(Debug)]
pub struct EntityKey<K: EntityKind> {
    /// The key within that collection.
    pub key: K::Key,
}

/// A collection that can participate in a reducer read set.
pub trait EntityKind: Copy + std::fmt::Debug {
    /// The collection's native key type.
    type Key: std::fmt::Debug;
    /// A stable name used in internal invariant errors.
    const NAME: &'static str;
    /// Whether a point read may require an explicit read-set entry.
    const HISTORY: bool = false;

    /// Converts a native key into the type-erased, but still typed, read-set key.
    fn read_key(_key: &Self::Key) -> Option<ReadEntity> {
        None
    }
}

/// The historical keys a caller can preload into an overlay.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ReadEntity {
    /// A Message in one Conversation. A repeated Message ID may name several
    /// cursor entries, so the point read is gated by the Conversation too.
    Message((Id, Id)),
    /// A File in one Conversation.
    File(super::history::HistoryKey),
    /// A Page and its versions.
    Page(Id),
    /// A Run and its retained history.
    Run(Id),
    /// A Standing Work's firing history.
    StandingFirings(Id),
    /// A compaction boundary.
    Compaction((Id, Option<Id>, Id)),
    /// One Group Thread.
    GroupThread { group: Id, thread: Id },
    /// A Vault credential request.
    VaultRequest(Id),
    /// A Question card.
    Question(Id),
    /// A Bot Memory entry.
    Memory(Id),
}

/// The entities a caller has made available to point reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub struct ReadSet {
    all: bool,
    entities: HashSet<ReadEntity>,
}

#[allow(dead_code)]
impl ReadSet {
    /// Allows every point read. Tests use it to build an overlay over a
    /// complete State.
    pub fn all() -> Self {
        Self {
            all: true,
            entities: HashSet::new(),
        }
    }

    /// Adds one historical entity to the read set.
    pub fn with(mut self, entity: ReadEntity) -> Self {
        self.entities.insert(entity);
        self
    }

    /// Allows one Message point read in a Conversation.
    pub fn with_message(mut self, message: Id, chat: Id) -> Self {
        self.entities.insert(ReadEntity::Message((message, chat)));
        self
    }

    /// Allows one File point read in a Conversation.
    pub fn with_file(mut self, file: Id, chat: Id) -> Self {
        self.entities.insert(ReadEntity::File((file, chat)));
        self
    }

    /// Allows one File point read without replacing the set.
    pub fn insert_file(&mut self, file: Id, chat: Id) {
        self.entities.insert(ReadEntity::File((file, chat)));
    }

    /// Allows one Message point read without replacing the set.
    pub fn insert_message(&mut self, message: Id, chat: Id) {
        self.entities.insert(ReadEntity::Message((message, chat)));
    }

    /// Allows one Page point read without replacing the set.
    pub fn insert_page(&mut self, page: Id) {
        self.entities.insert(ReadEntity::Page(page));
    }

    /// Allows one Run point read without replacing the set.
    pub fn insert_run(&mut self, run: Id) {
        self.entities.insert(ReadEntity::Run(run));
    }

    /// Allows one Question point read without replacing the set.
    pub fn insert_question(&mut self, question: Id) {
        self.entities.insert(ReadEntity::Question(question));
    }

    /// Allows one Vault request point read without replacing the set.
    pub fn insert_vault_request(&mut self, request: Id) {
        self.entities.insert(ReadEntity::VaultRequest(request));
    }

    /// Allows one Memory point read without replacing the set.
    pub fn insert_memory(&mut self, memory: Id) {
        self.entities.insert(ReadEntity::Memory(memory));
    }

    /// Allows one Standing Work firing-history point read without replacing the set.
    pub fn insert_standing_firings(&mut self, work: Id) {
        self.entities.insert(ReadEntity::StandingFirings(work));
    }

    /// Allows one Compaction point read without replacing the set.
    pub fn insert_compaction(&mut self, chat: Id, thread: Option<Id>, bot: Id) {
        self.entities
            .insert(ReadEntity::Compaction((chat, thread, bot)));
    }

    /// Allows one Group Thread point read without replacing the set.
    pub fn insert_group_thread(&mut self, group: Id, thread: Id) {
        self.entities
            .insert(ReadEntity::GroupThread { group, thread });
    }

    /// Iterates the File point reads the set allows.
    pub fn files(&self) -> impl Iterator<Item = (Id, Id)> + '_ {
        self.entities.iter().filter_map(|entity| match entity {
            ReadEntity::File((file, chat)) => Some((*file, *chat)),
            _ => None,
        })
    }

    /// Iterates the Message point reads the set allows.
    pub fn messages(&self) -> impl Iterator<Item = (Id, Id)> + '_ {
        self.entities.iter().filter_map(|entity| match entity {
            ReadEntity::Message((message, chat)) => Some((*message, *chat)),
            _ => None,
        })
    }

    /// Iterates the Page point reads the set allows.
    pub fn pages(&self) -> impl Iterator<Item = Id> + '_ {
        self.entities.iter().filter_map(|entity| match entity {
            ReadEntity::Page(page) => Some(*page),
            _ => None,
        })
    }

    /// Iterates the Run point reads the set allows.
    pub fn runs(&self) -> impl Iterator<Item = Id> + '_ {
        self.entities.iter().filter_map(|entity| match entity {
            ReadEntity::Run(run) => Some(*run),
            _ => None,
        })
    }

    /// Iterates the Question point reads the set allows.
    pub fn questions(&self) -> impl Iterator<Item = Id> + '_ {
        self.entities.iter().filter_map(|entity| match entity {
            ReadEntity::Question(question) => Some(*question),
            _ => None,
        })
    }

    /// Iterates the Standing Work firing-history point reads the set allows.
    pub fn standing_firings(&self) -> impl Iterator<Item = Id> + '_ {
        self.entities.iter().filter_map(|entity| match entity {
            ReadEntity::StandingFirings(work) => Some(*work),
            _ => None,
        })
    }

    /// Iterates the Compaction point reads the set allows.
    pub fn compactions(&self) -> impl Iterator<Item = (Id, Option<Id>, Id)> + '_ {
        self.entities.iter().filter_map(|entity| match entity {
            ReadEntity::Compaction(key) => Some(*key),
            _ => None,
        })
    }

    /// Iterates the Group Thread point reads the set allows.
    pub fn group_threads(&self) -> impl Iterator<Item = (Id, Id)> + '_ {
        self.entities.iter().filter_map(|entity| match entity {
            ReadEntity::GroupThread { group, thread } => Some((*group, *thread)),
            _ => None,
        })
    }

    /// Reports whether one File point read is allowed, for tests that inspect
    /// a derived request.
    #[cfg(any(test, feature = "test-support"))]
    pub fn allows_file(&self, file: Id, chat: Id) -> bool {
        self.all || self.entities.contains(&ReadEntity::File((file, chat)))
    }

    /// Allows one Run point read.
    pub fn with_run(mut self, run: Id) -> Self {
        self.entities.insert(ReadEntity::Run(run));
        self
    }

    /// Allows one Page point read.
    pub fn with_page(mut self, page: Id) -> Self {
        self.entities.insert(ReadEntity::Page(page));
        self
    }

    pub fn contains<K: EntityKind>(&self, key: &K::Key) -> bool {
        if !K::HISTORY || self.all {
            return true;
        }
        K::read_key(key).is_some_and(|key| self.entities.contains(&key))
    }
}

/// A point read that distinguishes a missing entity from an unloaded one.
#[derive(Debug)]
pub enum Lookup<T, K: EntityKind> {
    /// The entity is present.
    Loaded(T),
    /// The entity is absent.
    Absent,
    /// The entity is historical and was not preloaded.
    NotLoaded(EntityKey<K>),
}

/// Requires a loaded entity, preserving the reducer's existing absent error.
pub fn required<T, K: EntityKind>(lookup: Lookup<T, K>, missing: &str) -> Result<T, String> {
    match lookup {
        Lookup::Loaded(value) => Ok(value),
        Lookup::Absent => Err(missing.to_owned()),
        Lookup::NotLoaded(key) => Err(unloaded(key)),
    }
}

/// Converts a point read to an optional value without turning `NotLoaded` into
/// `Absent`.
pub fn optional<T, K: EntityKind>(lookup: Lookup<T, K>) -> Result<Option<T>, String> {
    match lookup {
        Lookup::Loaded(value) => Ok(Some(value)),
        Lookup::Absent => Ok(None),
        Lookup::NotLoaded(key) => Err(unloaded(key)),
    }
}

/// Tests presence without turning `NotLoaded` into `Absent`.
pub fn present<T, K: EntityKind>(lookup: Lookup<T, K>) -> Result<bool, String> {
    optional(lookup).map(|value| value.is_some())
}

fn unloaded<K: EntityKind>(key: EntityKey<K>) -> String {
    format!("reducer read set omitted {} {:?}", K::NAME, key.key)
}

/// The only state surface the event reducer uses.
pub trait StateAccess: StateCollections {
    /// Starts an event transaction at `seq`. Direct State application keeps
    /// its legacy behavior; OverlayState records the sequence on every touch
    /// and checkpoints its delta so a rejected event cannot leave a partial
    /// update.
    fn begin_event(&mut self, seq: Seq);

    /// Commits an event transaction.
    fn commit_event(&mut self);

    /// Rolls back an event transaction.
    fn rollback_event(&mut self);

    /// Returns whether an account may use a Bot.
    fn can_use_bot(&self, bot: Id, account: Id) -> Option<&BotView> {
        self.bot(&bot)
            .filter(|bot| bot.access.allows(bot.owner, account))
    }

    /// Legacy attached Boards are not Conversation containers.
    fn container_kind(&self, id: Id) -> Option<ContainerKind> {
        if self.chat(&id).is_some() {
            return Some(ContainerKind::Chat);
        }
        if self.group(&id).is_some() {
            return Some(ContainerKind::Group);
        }
        self.board(&id)
            .filter(|board| board.standalone)
            .map(|_| ContainerKind::Board)
    }

    /// Groups and standalone Boards have Threads.
    fn is_threaded_container(&self, id: Id) -> bool {
        matches!(
            self.container_kind(id),
            Some(ContainerKind::Group | ContainerKind::Board)
        )
    }

    /// Returns whether `container` carries the trust of a private 1:1 Chat.
    ///
    /// Delegates to [`super::is_solo_owner_container`], the one authority, so
    /// the reducer can read the same answer through an overlay as Hot state.
    fn is_solo_owner_container(&self, container: Id, acting: Id) -> bool {
        super::is_solo_owner_container(self, container, acting)
    }

    /// A Group is always shared. A Board can remain private to its Owner.
    fn is_shared_container(&self, id: Id) -> bool {
        match self.container_kind(id) {
            Some(ContainerKind::Group) => true,
            Some(ContainerKind::Board) => self
                .board(&id)
                .is_some_and(|view| view.grants().is_shared()),
            Some(ContainerKind::Chat) | None => false,
        }
    }

    /// A Chat belongs only to its owner. Groups and Boards use Grants.
    fn container_role(&self, id: Id, account: Id) -> Option<GroupRole> {
        match self.container_kind(id)? {
            ContainerKind::Chat => (self.chat(&id)?.owner == account).then_some(GroupRole::Manage),
            ContainerKind::Group => self.group(&id)?.grants().user_role(account),
            ContainerKind::Board => self.board(&id)?.grants().user_role(account),
        }
    }

    /// A Chat's Bot is fixed, not a Grantee.
    fn bot_container_role(&self, id: Id, bot: Id) -> Option<GroupRole> {
        match self.container_kind(id)? {
            ContainerKind::Chat => None,
            ContainerKind::Group => self.group(&id)?.grants().bot_role(bot),
            ContainerKind::Board => self.board(&id)?.grants().bot_role(bot),
        }
    }

    /// Reading a container's history needs no active Bot or writable Board.
    fn reads_container(&self, id: Id, account: Id) -> bool {
        self.container_role(id, account)
            .is_some_and(|role| role.includes(GroupRole::Read))
    }

    /// Board Canvas tools act under a writer's authority, independently of
    /// whether the Bot is a Task claimant. Recheck this rule during replay.
    ///
    /// A Bot edits the Canvas only while it holds a Board Grant, and its acting
    /// User must be able to post to the Board. A User edits it with `Post` or
    /// `Manage`.
    fn can_save_board_canvas(
        &self,
        id: Id,
        author: neha::record::Author,
        acting: Option<Id>,
    ) -> bool {
        use neha::record::Author;
        let actor = match (author, acting) {
            (Author::User(user), None) => user,
            (Author::Bot(bot), Some(user)) if self.bot_container_role(id, bot).is_some() => user,
            _ => return false,
        };
        self.user(&actor).is_some()
            && self.board(&id).is_some_and(|board| {
                board.standalone && !board.archived && board.grants().can_post(actor)
            })
    }

    /// Whether `actor` may remove a File owned by `file_author` from a
    /// standalone Board's Library. Archived and legacy Boards refuse removal.
    fn can_delete_board_file(&self, id: Id, file_author: neha::record::Author, actor: Id) -> bool {
        if self.user(&actor).is_none() {
            return false;
        }
        let Some(board) = self
            .board(&id)
            .filter(|board| board.standalone && !board.archived)
        else {
            return false;
        };
        let grants = board.grants();
        grants.can_manage(actor)
            || (grants.can_post(actor) && file_author == neha::record::Author::User(actor))
    }

    /// Only standalone Boards can be archived.
    fn container_archived(&self, id: Id) -> bool {
        self.container_kind(id) == Some(ContainerKind::Board)
            && self.board(&id).is_some_and(|board| board.archived)
    }

    /// Returns the role a User holds in a Group, never in a Chat or Board.
    fn group_role(&self, group: Id, account: Id) -> Option<GroupRole> {
        self.group(&group)?;
        self.container_role(group, account)
    }

    /// Returns whether a User may act for a Bot in a Conversation.
    fn can_act_in_conversation(&self, conversation: Id, bot: Id, account: Id) -> bool {
        match self.container_kind(conversation) {
            Some(ContainerKind::Chat) => self.chat(&conversation).is_some_and(|chat| {
                chat.owner == account && chat.bot == bot && self.can_use_bot(bot, account).is_some()
            }),
            Some(ContainerKind::Group) => {
                self.group_role(conversation, account)
                    .is_some_and(|role| role.includes(GroupRole::Post))
                    && self.bot_role(conversation, bot).is_some()
            }
            Some(ContainerKind::Board) => {
                !self.container_archived(conversation)
                    && self.board(&conversation).is_some_and(|board| {
                        let grants = board.grants();
                        grants.can_post(account) && grants.bot_role(bot).is_some()
                    })
            }
            None => false,
        }
    }

    /// Returns the role a Bot holds in a Group, never in a Chat or Board.
    fn bot_role(&self, group: Id, bot: Id) -> Option<GroupRole> {
        self.group(&group)?;
        self.bot_container_role(group, bot)
    }

    /// Returns whether a User may answer a management Approval.
    fn may_answer_space_management(&self, bot: Id, acting: Id, user: Id) -> bool {
        user == acting || self.bot(&bot).is_some_and(|view| view.owner == user)
    }

    /// Returns one User's Vault entry under a name.
    fn vault_entry_named(&self, owner: Id, name: &str) -> Option<&super::VaultView> {
        self.vault().find(|entry| {
            entry.owner == owner && entry.name == name && entry.ephemeral_run.is_none()
        })
    }

    /// Returns a File in a Conversation without hiding an unloaded point read.
    fn file_of(&self, chat: Id, file: Id) -> Lookup<&FileView, super::access::Files> {
        match self.file(&(file, chat)) {
            Lookup::Loaded(view) if view.chat == chat => Lookup::Loaded(view),
            Lookup::Loaded(_) => Lookup::Absent,
            missing => missing,
        }
    }

    /// Returns whether a Memory entry's Conversation is gone.
    fn memory_orphaned(&self, entry: &super::MemoryView) -> bool {
        match entry.scope {
            neha::memory::MemoryScope::Owner => false,
            neha::memory::MemoryScope::User => {
                entry.scope_id.is_none_or(|chat| self.chat(&chat).is_none())
            }
            neha::memory::MemoryScope::Group => entry
                .scope_id
                .is_none_or(|group| self.group(&group).is_none()),
            neha::memory::MemoryScope::Board => entry
                .scope_id
                .is_none_or(|id| self.container_kind(id) != Some(ContainerKind::Board)),
        }
    }

    /// Returns whether the Bot's memory tool may clear an entry for one User.
    fn may_remove_memory(&self, entry: &super::MemoryView, acting: Id) -> bool {
        let Some(bot) = self.bot(&entry.bot) else {
            return false;
        };
        if acting == bot.owner {
            return true;
        }
        match entry.kind {
            neha::memory::MemoryKind::Rule => entry.author == acting,
            neha::memory::MemoryKind::Note => {
                entry.author_bot
                    && (entry.acting == acting
                        || (entry.scope == neha::memory::MemoryScope::Board
                            && entry.scope_id.is_some_and(|board| {
                                self.can_act_in_conversation(board, entry.bot, acting)
                            }))
                        || (entry.scope == neha::memory::MemoryScope::Group
                            && entry.scope_id.is_some_and(|group| {
                                self.group_role(group, acting)
                                    .is_some_and(|role| role.includes(GroupRole::Post))
                            })))
            }
        }
    }

    /// Pauses Standing Work created or run by a removed Group principal.
    fn pause_group_work(&mut self, group: Id, principal: neha::record::GroupPrincipal) {
        self.update_standing_work_where(
            |_, work| {
                work.conversation == group
                    && match principal {
                        neha::record::GroupPrincipal::User { id } => work.creator == id,
                        neha::record::GroupPrincipal::Bot { id } => work.bot == id,
                        neha::record::GroupPrincipal::Everyone => false,
                    }
            },
            |_, work| {
                work.paused = true;
                work.next_due = None;
            },
        );
    }

    /// Returns the active Runs of a Chat in record order.
    fn chat_active_runs(&self, chat: Id) -> Vec<&RunView> {
        let mut runs: Vec<&RunView> = self
            .runs()
            .filter(|run| run.chat == chat && run.subagent.is_none() && run.status.is_active())
            .collect();
        runs.sort_by_key(|run| run.seq);
        runs
    }

    /// Projects the Chat view from its run index.
    fn project_chat_view(&mut self, chat: Id) -> Result<(), String> {
        let (status, active_run) = match self.chat_runs_index(&chat) {
            Some(runs) => {
                if let Some((_, run)) = runs.waiting.first() {
                    (ChatStatus::Waiting, Some(*run))
                } else if let Some((_, run)) = runs.working.first() {
                    (ChatStatus::Working, Some(*run))
                } else if runs.failed {
                    (ChatStatus::Failed, None)
                } else {
                    (ChatStatus::Idle, None)
                }
            }
            None => (ChatStatus::Idle, None),
        };
        let plan = match active_run {
            Some(run) => optional(self.run(&run))?.and_then(|run| {
                let total = run.plan.len();
                (total > 0).then(|| PlanProgress {
                    done: run
                        .plan
                        .iter()
                        .filter(|entry| entry.state == PlanState::Done)
                        .count(),
                    total,
                })
            }),
            None => None,
        };
        let waiting = match active_run {
            Some(run) => optional(self.run(&run))?.and_then(|run| run.waiting.clone()),
            None => None,
        };
        let Some(view) = self.chat_mut(&chat) else {
            return Ok(());
        };
        view.status = status;
        view.active_run = active_run;
        view.plan = plan;
        view.waiting = waiting;
        Ok(())
    }

    /// Projects the Group view from its run index.
    fn project_group_view(&mut self, group: Id) {
        let status = match self.chat_runs_index(&group) {
            Some(runs) if runs.waiting.first().is_some() => ChatStatus::Waiting,
            Some(runs) if runs.working.first().is_some() => ChatStatus::Working,
            Some(runs) if runs.failed => ChatStatus::Idle,
            _ => ChatStatus::Idle,
        };
        let active_runs = self
            .chat_active_runs(group)
            .into_iter()
            .map(|run| super::GroupRunSummary {
                run: run.id,
                bot: run.bot,
                status: run.status,
                plan: (!run.plan.is_empty()).then(|| PlanProgress {
                    done: run
                        .plan
                        .iter()
                        .filter(|entry| entry.state == PlanState::Done)
                        .count(),
                    total: run.plan.len(),
                }),
            })
            .collect();
        if let Some(view) = self.group_mut(&group) {
            view.status = status;
            view.active_runs = active_runs;
        }
    }

    /// Follows a Run in its Conversation projection.
    fn project_run_status(&mut self, run: Id, clears_failure: bool) -> Result<(), String> {
        let Some(view) = optional(self.run(&run))? else {
            return Ok(());
        };
        if view.quiet {
            return Ok(());
        }
        // A Subagent Run works beside the Conversation, not in it: its status
        // never sets the Chat's Working state or its Stop target.
        if view.subagent.is_some() {
            return Ok(());
        }
        let (chat, seq, status) = (view.chat, view.seq, view.status);
        // A Board needs the same active Run index to guard archive and deletion.
        let Some(kind) = self.container_kind(chat) else {
            return Ok(());
        };
        let runs = self.chat_runs_entry(chat);
        if clears_failure {
            runs.failed = false;
        }
        runs.follow(run, seq, status);
        match kind {
            ContainerKind::Chat => self.project_chat_view(chat)?,
            ContainerKind::Group => self.project_group_view(chat),
            ContainerKind::Board => {}
        }
        Ok(())
    }

    /// Follows a Run that just began.
    fn begin_run(&mut self, run: Id) -> Result<(), String> {
        self.project_run_status(run, true)
    }

    /// Follows a Run whose status changed.
    fn follow_run(&mut self, run: Id) -> Result<(), String> {
        self.project_run_status(run, false)
    }

    /// Returns the deduplicated usage of one Run.
    fn run_usage(&self, run: Id) -> Usage {
        self.run_usage_ledger(&run)
            .map_or_else(Usage::default, |usage| usage.total)
    }

    /// Records one billed Model reply.
    fn record_run_reply_usage(&mut self, run: Id, step: u32, usage: Option<Usage>) -> bool {
        let Some(usage) = usage else {
            return false;
        };
        let recorded = self.run_usage_ledger_entry(run);
        recorded.total += usage;
        recorded.replies.insert(step);
        true
    }

    /// Records a legacy RunStep with no billed reply of its own.
    fn record_run_step_usage(&mut self, run: Id, step: u32, usage: Option<Usage>) -> bool {
        let Some(usage) = usage else {
            return false;
        };
        let recorded = self.run_usage_ledger_entry(run);
        if recorded.replies.contains(&step) || !recorded.steps.insert(step) {
            return false;
        }
        recorded.total += usage;
        true
    }

    /// Returns the authoritative total a terminal event should report.
    fn finished_usage(&self, run: Id, terminal: Option<Usage>) -> Usage {
        let Some(terminal) = terminal else {
            return self.run_usage(run);
        };
        let recorded = self.run_usage(run);
        recorded + super::unrecorded_usage(terminal, recorded)
    }

    /// Adds terminal usage for calls with no reply or step event.
    fn record_run_finished_usage(&mut self, run: Id, usage: Option<Usage>) -> bool {
        let total = self.finished_usage(run, usage);
        let changed = total != self.run_usage(run);
        self.run_usage_ledger_entry(run).total = total;
        changed
    }

    /// Refreshes the Run view's usage from the deduplicated ledger.
    fn refresh_run_usage(&mut self, run: Id, seq: neha::seq::Seq) -> Result<(), String> {
        let usage = self.run_usage(run);
        match optional(self.run_mut(&run))? {
            Some(view) => {
                view.usage = Some(usage);
                view.usage_seq = seq;
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Releases recovery-only inputs retained for a finished Run.
    fn release_finished_replay_state(&mut self, run: Id) {
        self.remove_reply(&run);
        self.remove_run_steer(&run);
        self.remove_attended_run(&run);
        self.remove_handed_off_run(&run);
        self.remove_addressed_by_steer_run(&run);
        self.remove_run_app_context(&run);
        self.retain_run_steer_contexts(|(run_id, _), _| *run_id != run);
        // Every Run-scoped consent and denial record goes with its Run; the
        // manifest bump rebuilds older entities that still hold terminal rows.
        self.remove_screen_run(&run);
        self.retain_app_control_runs(|(run_id, _)| *run_id != run);
        self.remove_local_run(&run);
        self.remove_run_denied_calls(&run);
        self.retain_vault_answers(|(run_id, _, _), _| *run_id != run);
        self.retain_memory_answers(|(run_id, _, _), _| *run_id != run);
        self.retain_subagent_answers(|(run_id, _, _), _| *run_id != run);
    }

    /// Returns the canonical screen key for a Computer and Bot.
    fn screen_key(&self, computer: Id, bot: Id) -> (Id, Option<Id>) {
        let shared = self
            .computer(&computer)
            .is_some_and(|view| view.kind == "local");
        (computer, (!shared).then_some(bot))
    }

    /// Returns how many control transitions one screen has had.
    fn screen_generation(&self, computer: Id, bot: Id) -> u64 {
        self.screen_generation_entry(&self.screen_key(computer, bot))
            .copied()
            .unwrap_or(0)
    }

    /// The Runs one preload snapshot typed for each cascade scope.
    ///
    /// `None` means the caller reduced over the complete Run history and must
    /// reach a cascade through [`StateCollections::runs`] instead. `Some` means
    /// the reducer may not scan the Run map: the projection read named exactly
    /// the Runs the batch's cascade events remove.
    fn preloaded_run_ids(&self) -> Option<&BTreeMap<RunScope, BTreeSet<Id>>> {
        None
    }

    /// The still-active Runs of each preloaded Bot scope's own Bot.
    ///
    /// A Bot deletion reads these to refuse a cascade that would remove a live
    /// Run, without scanning the resident Run history or trusting a Chat index
    /// whose active set a complete State does not carry. Only the Bot's own
    /// Runs appear: a foreign Bot's active Run in a removed private Chat goes
    /// with the Chat, as it always has.
    fn preloaded_active_run_ids(&self) -> Option<&BTreeMap<RunScope, BTreeSet<Id>>> {
        None
    }

    /// Clears every transient/active-run side table for a set of discarded Runs.
    ///
    /// Shared by [`Self::discard_runs`] (live preloaded cascades) and the full
    /// replay `else` branches in `bots.rs` / `users.rs` so live commits and
    /// replay stay 100% consistent when an active Run is cascaded away.
    fn clear_discarded_run_state(&mut self, runs: &BTreeSet<Id>) {
        if runs.is_empty() {
            return;
        }
        let mut screenshot_actions = Vec::new();
        for run in runs {
            if let Lookup::Loaded(view) = self.run(run) {
                screenshot_actions.extend(view.actions.iter().map(|action| action.id));
            }
        }
        for action in &screenshot_actions {
            self.remove_screenshot_generation(action);
        }
        for run in runs {
            self.remove_run_usage(run);
            self.remove_recovered_run(run);
            self.remove_final_recovered_run(run);
            self.remove_reply(run);
            self.remove_run_steer(run);
            self.remove_attended_run(run);
            self.remove_handed_off_run(run);
            self.remove_addressed_by_steer_run(run);
            self.remove_run_app_context(run);
            self.remove_screen_run(run);
            self.remove_local_run(run);
            self.remove_run_denied_calls(run);
            self.remove_run_decision(run);
            self.remove_resume_note(run);
            self.remove_handoff_run(run);
            self.remove_handoff_since(run);
            self.remove_handoff_observed(run);
            self.remove_observation_required(run);
            self.remove_wait_skip(run);
            self.remove_run_observation(run);
        }
        self.retain_plan_writes(|(run_id, _, _), _| !runs.contains(run_id));
        self.retain_run_steer_contexts(|(run_id, _), _| !runs.contains(run_id));
        self.retain_app_control_runs(|(run_id, _)| !runs.contains(run_id));
        self.retain_vault_answers(|(run_id, _, _), _| !runs.contains(run_id));
        self.retain_memory_answers(|(run_id, _, _), _| !runs.contains(run_id));
        self.retain_subagent_answers(|(run_id, _, _), _| !runs.contains(run_id));
        self.retain_vault_run_grants(|(run_id, _)| !runs.contains(run_id));
        self.retain_reply_seqs(|(run_id, _), _| !runs.contains(run_id));
    }

    /// Removes the Runs a preload snapshot typed for one cascade scope.
    ///
    /// The Base State may not carry a Run the projection still holds, so the
    /// tombstone is recorded even for an absent key: the committed State must
    /// never keep a Run the projection deleted.
    fn discard_runs(&mut self, runs: &BTreeSet<Id>) {
        self.clear_discarded_run_state(runs);
        for run in runs {
            self.remove_run_known(run);
        }
    }
}

macro_rules! entity_kind {
    ($name:ident, $key:ty) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[allow(dead_code)]
        pub struct $name;
        impl EntityKind for $name {
            type Key = $key;
            const NAME: &'static str = stringify!($name);
        }
    };
    ($name:ident, $key:ty, $read:expr) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[allow(dead_code)]
        pub struct $name;
        impl EntityKind for $name {
            type Key = $key;
            const NAME: &'static str = stringify!($name);
            const HISTORY: bool = true;
            fn read_key(key: &Self::Key) -> Option<ReadEntity> {
                Some(($read)(key))
            }
        }
    };
}

macro_rules! define_state_access {
    (
        $(map $field:ident : $kind:ident, $key:ty => $value:ty {
            $(get $get:ident;)?
            $(mut $mut:ident;)?
            $(iter $iter:ident;)?
            $(entries $entries:ident;)?
            $(insert $insert:ident;)?
            $(entry $entry:ident;)?
            $(remove $remove:ident;)?
            $(retain $retain:ident;)?
            $(update $update:ident;)?
            $(update_where $update_where:ident;)?
        };)*
        $(hmap $hfield:ident : $hkind:ident, $hkey:ty => $hvalue:ty {
            $(get $hget:ident;)?
            $(mut $hmut:ident;)?
            $(iter $hiter:ident;)?
            $(entries $hentries:ident;)?
            $(insert $hinsert:ident;)?
            $(entry $hentry:ident;)?
            $(remove $hremove:ident;)?
            $(remove_known $hremove_known:ident;)?
            $(retain $hretain:ident;)?
            $(update $hupdate:ident;)?
            $(update_where $hupdate_where:ident;)?
        } $hread:expr;)*
        $(btree $bfield:ident : $bkind:ident, $bkey:ty => $bvalue:ty {
            $(get $bget:ident;)?
            $(mut $bmut:ident;)?
            $(iter $biter:ident;)?
            $(entries $bentries:ident;)?
            $(insert $binsert:ident;)?
            $(entry $bentry:ident;)?
            $(remove $bremove:ident;)?
            $(retain $bretain:ident;)?
            $(update $bupdate:ident;)?
            $(update_where $bupdate_where:ident;)?
        };)*
        $(vec $vfield:ident : $vkind:ident, $vkey:ty => $vvalue:ty {
            $(get $vget:ident;)?
            $(mut $vmut:ident;)?
            $(iter $viter:ident;)?
            $(push $vpush:ident;)?
            $(remove $vremove:ident;)?
            $(retain $vretain:ident;)?
            $(update_where $vupdate_where:ident;)?
        };)*
        $(hvec $hvfield:ident : $hvkind:ident, $hvkey:ty => $hvvalue:ty {
            $(get $hvget:ident;)?
            $(mut $hvmut:ident;)?
            $(iter $hviter:ident;)?
            $(push $hvpush:ident;)?
            $(remove $hvremove:ident;)?
            $(retain $hvretain:ident;)?
            $(update_where $hvupdate_where:ident;)?
        } $hvread:expr;)*
        $(history $histfield:ident : $histkind:ident, $histkey:ty => $histvalue:ty {
            $(get $histget:ident;)?
            $(first $histfirst:ident;)?
            $(at $histat:ident;)?
            push $histpush:ident;
            $(remove $histremove:ident;)?
            remove_scopes $histremove_scopes:ident;
        } $histread:expr;)*
        $(set $sfield:ident : $skind:ident, $skey:ty {
            $(contains $scontains:ident;)?
            $(iter $siter:ident;)?
            $(insert $sinsert:ident;)?
            $(remove $sremove:ident;)?
            $(retain $sretain:ident;)?
        };)*
        $(order $ofield:ident {
            push $opush:ident;
            retain $oretain:ident;
        };)*
        $(scalar $cfield:ident : $ctype:ty {
            set $cset:ident;
        };)*
    ) => {
        $(entity_kind!($kind, $key);)*
        $(entity_kind!($hkind, $hkey, $hread);)*
        $(entity_kind!($bkind, $bkey);)*
        $(entity_kind!($vkind, $vkey);)*
        $(entity_kind!($hvkind, $hvkey, $hvread);)*
        $(entity_kind!($histkind, $histkey, $histread);)*
        $(entity_kind!($skind, $skey);)*

        #[allow(dead_code)]
        pub trait StateCollections: Sized {
            $(
                $(fn $get(&self, key: &$key) -> Option<&$value>;)?
                $(fn $mut(&mut self, key: &$key) -> Option<&mut $value>;)?
                $(fn $iter(&self) -> impl Iterator<Item = &$value>;)?
                $(fn $entries(&self) -> impl Iterator<Item = (&$key, &$value)>;)?
                $(fn $insert(&mut self, key: $key, value: $value) -> Option<$value>;)?
                $(fn $remove(&mut self, key: &$key) -> Option<$value>;)?
                $(fn $entry(&mut self, key: $key) -> &mut $value where $value: Default;)?
                $(fn $retain(&mut self, keep: impl FnMut(&$key, &$value) -> bool);)?
                $(fn $update(&mut self, update: impl FnMut(&$key, &mut $value));)?
                $(fn $update_where(&mut self, filter: impl FnMut(&$key, &$value) -> bool, update: impl FnMut(&$key, &mut $value));)?
            )*
            $(
                $(fn $hget(&self, key: &$hkey) -> Lookup<&$hvalue, $hkind>;)?
                $(fn $hmut(&mut self, key: &$hkey) -> Lookup<&mut $hvalue, $hkind>;)?
                $(fn $hiter(&self) -> impl Iterator<Item = &$hvalue>;)?
                $(fn $hentries(&self) -> impl Iterator<Item = (&$hkey, &$hvalue)>;)?
                $(fn $hinsert(&mut self, key: $hkey, value: $hvalue) -> Option<$hvalue>;)?
                $(fn $hremove(&mut self, key: &$hkey) -> Option<$hvalue>;)?
                $(fn $hremove_known(&mut self, key: &$hkey);)?
                $(fn $hentry(&mut self, key: $hkey) -> Lookup<&mut $hvalue, $hkind> where $hvalue: Default;)?
                $(fn $hretain(&mut self, keep: impl FnMut(&$hkey, &$hvalue) -> bool);)?
                $(fn $hupdate(&mut self, update: impl FnMut(&$hkey, &mut $hvalue));)?
                $(fn $hupdate_where(&mut self, filter: impl FnMut(&$hkey, &$hvalue) -> bool, update: impl FnMut(&$hkey, &mut $hvalue));)?
            )*
            $(
                $(fn $bget(&self, key: &$bkey) -> Option<&$bvalue>;)?
                $(fn $bmut(&mut self, key: &$bkey) -> Option<&mut $bvalue>;)?
                $(fn $biter(&self) -> impl Iterator<Item = &$bvalue>;)?
                $(fn $bentries(&self) -> impl Iterator<Item = (&$bkey, &$bvalue)>;)?
                $(fn $binsert(&mut self, key: $bkey, value: $bvalue) -> Option<$bvalue>;)?
                $(fn $bremove(&mut self, key: &$bkey) -> Option<$bvalue>;)?
                $(fn $bentry(&mut self, key: $bkey) -> &mut $bvalue where $bvalue: Default;)?
                $(fn $bretain(&mut self, keep: impl FnMut(&$bkey, &$bvalue) -> bool);)?
                $(fn $bupdate(&mut self, update: impl FnMut(&$bkey, &mut $bvalue));)?
                $(fn $bupdate_where(&mut self, filter: impl FnMut(&$bkey, &$bvalue) -> bool, update: impl FnMut(&$bkey, &mut $bvalue));)?
            )*
            $(
                $(fn $vget(&self, key: &$vkey) -> Option<&$vvalue>;)?
                $(fn $vmut(&mut self, key: &$vkey) -> Option<&mut $vvalue>;)?
                $(fn $viter(&self) -> impl Iterator<Item = &$vvalue>;)?
                $(fn $vpush(&mut self, value: $vvalue);)?
                $(fn $vremove(&mut self, key: &$vkey) -> Option<$vvalue>;)?
                $(fn $vretain(&mut self, keep: impl FnMut(&$vvalue) -> bool);)?
                $(fn $vupdate_where(&mut self, filter: impl FnMut(&$vvalue) -> bool, update: impl FnMut(&mut $vvalue));)?
            )*
            $(
                $(fn $hvget(&self, key: &$hvkey) -> Lookup<&$hvvalue, $hvkind>;)?
                $(fn $hvmut(&mut self, key: &$hvkey) -> Lookup<&mut $hvvalue, $hvkind>;)?
                $(fn $hviter(&self) -> impl Iterator<Item = &$hvvalue>;)?
                $(fn $hvpush(&mut self, value: $hvvalue);)?
                $(fn $hvremove(&mut self, key: &$hvkey) -> Option<$hvvalue>;)?
                $(fn $hvretain(&mut self, keep: impl FnMut(&$hvvalue) -> bool);)?
                $(fn $hvupdate_where(&mut self, filter: impl FnMut(&$hvvalue) -> bool, update: impl FnMut(&mut $hvvalue));)?
            )*
            $(
                $(fn $histget(&self, key: &$histkey) -> Lookup<&$histvalue, $histkind>;)?
                $(fn $histfirst(&self, id: Id, chat: Id) -> Lookup<&$histvalue, $histkind>;)?
                $(fn $histat(&self, chat: Id, seq: Seq) -> Result<Option<&$histvalue>, super::history::HistoryError>;)?
                fn $histpush(&mut self, value: $histvalue);
                $(fn $histremove(&mut self, key: &$histkey, seq: Seq) -> bool;)?
                fn $histremove_scopes(&mut self, scopes: &HashSet<Id>, seq: Seq) -> Result<(), super::history::HistoryError>;
            )*
            $(
                $(fn $scontains(&self, key: &$skey) -> bool;)?
                $(fn $siter(&self) -> impl Iterator<Item = &$skey>;)?
                $(fn $sinsert(&mut self, key: $skey);)?
                $(fn $sremove(&mut self, key: &$skey) -> bool;)?
                $(fn $sretain(&mut self, keep: impl FnMut(&$skey) -> bool);)?
            )*
            $(
                fn $opush(&mut self, id: Id);
                fn $oretain(&mut self, keep: impl FnMut(&Id) -> bool);
            )*
            $(
                fn $cfield(&self) -> $ctype;
                fn $cset(&mut self, value: $ctype);
            )*

            fn group_thread(&self, group: Id, thread: Id) -> Lookup<&ThreadView, super::overlay::GroupThreads>;
            fn group_thread_mut(&mut self, group: Id, thread: Id) -> Lookup<&mut ThreadView, super::overlay::GroupThreads>;
            fn insert_group_thread(&mut self, group: Id, thread: Id, value: ThreadView);
            fn create_group_threads(&mut self, group: Id);
            fn remove_group_threads(&mut self, group: Id) -> bool;
            fn resident_run(&self, run: &Id) -> Option<&RunView>;
        }

        impl StateCollections for State {
            $(
                $(fn $get(&self, key: &$key) -> Option<&$value> { self.$field.get(key) })?
                $(fn $mut(&mut self, key: &$key) -> Option<&mut $value> { self.$field.get_mut(key) })?
                $(fn $iter(&self) -> impl Iterator<Item = &$value> { self.$field.values() })?
                $(fn $entries(&self) -> impl Iterator<Item = (&$key, &$value)> { self.$field.iter() })?
                $(fn $insert(&mut self, key: $key, value: $value) -> Option<$value> { self.$field.insert(key, value) })?
                $(fn $remove(&mut self, key: &$key) -> Option<$value> { self.$field.remove(key) })?
                $(fn $entry(&mut self, key: $key) -> &mut $value where $value: Default { self.$field.entry(key).or_default() })?
                $(fn $retain(&mut self, mut keep: impl FnMut(&$key, &$value) -> bool) { self.$field.retain(|key, value| keep(key, value)); })?
                $(fn $update(&mut self, mut update: impl FnMut(&$key, &mut $value)) { self.$field.iter_mut().for_each(|(key, value)| update(key, value)); })?
                $(fn $update_where(&mut self, mut filter: impl FnMut(&$key, &$value) -> bool, mut update: impl FnMut(&$key, &mut $value)) {
                    self.$field.iter_mut().filter(|(key, value)| filter(key, value)).for_each(|(key, value)| update(key, value));
                })?
            )*
            $(
                $(fn $hget(&self, key: &$hkey) -> Lookup<&$hvalue, $hkind> { self.$hfield.get(key).map_or(Lookup::Absent, Lookup::Loaded) })?
                $(fn $hmut(&mut self, key: &$hkey) -> Lookup<&mut $hvalue, $hkind> { self.$hfield.get_mut(key).map_or(Lookup::Absent, Lookup::Loaded) })?
                $(fn $hiter(&self) -> impl Iterator<Item = &$hvalue> { self.$hfield.values() })?
                $(fn $hentries(&self) -> impl Iterator<Item = (&$hkey, &$hvalue)> { self.$hfield.iter() })?
                $(fn $hinsert(&mut self, key: $hkey, value: $hvalue) -> Option<$hvalue> { self.$hfield.insert(key, value) })?
                $(fn $hremove(&mut self, key: &$hkey) -> Option<$hvalue> { self.$hfield.remove(key) })?
                $(fn $hremove_known(&mut self, key: &$hkey) { let _ = self.$hfield.remove(key); })?
                $(fn $hentry(&mut self, key: $hkey) -> Lookup<&mut $hvalue, $hkind> where $hvalue: Default {
                    match self.$hfield.entry(key) {
                        std::collections::hash_map::Entry::Occupied(entry) => Lookup::Loaded(entry.into_mut()),
                        std::collections::hash_map::Entry::Vacant(entry) => Lookup::Loaded(entry.insert(<$hvalue>::default())),
                    }
                })?
                $(fn $hretain(&mut self, mut keep: impl FnMut(&$hkey, &$hvalue) -> bool) { self.$hfield.retain(|key, value| keep(key, value)); })?
                $(fn $hupdate(&mut self, mut update: impl FnMut(&$hkey, &mut $hvalue)) { self.$hfield.iter_mut().for_each(|(key, value)| update(key, value)); })?
                $(fn $hupdate_where(&mut self, mut filter: impl FnMut(&$hkey, &$hvalue) -> bool, mut update: impl FnMut(&$hkey, &mut $hvalue)) {
                    self.$hfield.iter_mut().filter(|(key, value)| filter(key, value)).for_each(|(key, value)| update(key, value));
                })?
            )*
            $(
                $(fn $bget(&self, key: &$bkey) -> Option<&$bvalue> { self.$bfield.get(key) })?
                $(fn $bmut(&mut self, key: &$bkey) -> Option<&mut $bvalue> { self.$bfield.get_mut(key) })?
                $(fn $biter(&self) -> impl Iterator<Item = &$bvalue> { self.$bfield.values() })?
                $(fn $bentries(&self) -> impl Iterator<Item = (&$bkey, &$bvalue)> { self.$bfield.iter() })?
                $(fn $binsert(&mut self, key: $bkey, value: $bvalue) -> Option<$bvalue> { self.$bfield.insert(key, value) })?
                $(fn $bremove(&mut self, key: &$bkey) -> Option<$bvalue> { self.$bfield.remove(key) })?
                $(fn $bentry(&mut self, key: $bkey) -> &mut $bvalue where $bvalue: Default { self.$bfield.entry(key).or_default() })?
                $(fn $bretain(&mut self, mut keep: impl FnMut(&$bkey, &$bvalue) -> bool) { self.$bfield.retain(|key, value| keep(key, value)); })?
                $(fn $bupdate(&mut self, mut update: impl FnMut(&$bkey, &mut $bvalue)) { self.$bfield.iter_mut().for_each(|(key, value)| update(key, value)); })?
                $(fn $bupdate_where(&mut self, filter: impl FnMut(&$bkey, &$bvalue) -> bool, mut update: impl FnMut(&$bkey, &mut $bvalue)) {
                    self.$bfield.iter_mut().filter(|(key, value)| filter(key, value)).for_each(|(key, value)| update(key, value));
                })?
            )*
            $(
                $(fn $vget(&self, key: &$vkey) -> Option<&$vvalue> { self.$vfield.iter().find(|value| super::overlay::id_of::<$vkind>(*value) == *key) })?
                $(fn $vmut(&mut self, key: &$vkey) -> Option<&mut $vvalue> { self.$vfield.iter_mut().find(|value| super::overlay::id_of::<$vkind>(*value) == *key) })?
                $(fn $viter(&self) -> impl Iterator<Item = &$vvalue> { self.$vfield.iter() })?
                $(fn $vpush(&mut self, value: $vvalue) { self.$vfield.push(value); })?
                $(fn $vremove(&mut self, key: &$vkey) -> Option<$vvalue> {
                    let position = self.$vfield.iter().position(|value| super::overlay::id_of::<$vkind>(value) == *key)?;
                    Some(self.$vfield.remove(position))
                })?
                $(fn $vretain(&mut self, mut keep: impl FnMut(&$vvalue) -> bool) { self.$vfield.retain(|value| keep(value)); })?
                $(fn $vupdate_where(&mut self, mut filter: impl FnMut(&$vvalue) -> bool, mut update: impl FnMut(&mut $vvalue)) {
                    self.$vfield.iter_mut().filter(|value| filter(value)).for_each(|value| update(value));
                })?
            )*
            $(
                $(fn $hvget(&self, key: &$hvkey) -> Lookup<&$hvvalue, $hvkind> { self.$hvfield.iter().find(|value| super::overlay::id_of::<$hvkind>(*value) == *key).map_or(Lookup::Absent, Lookup::Loaded) })?
                $(fn $hvmut(&mut self, key: &$hvkey) -> Lookup<&mut $hvvalue, $hvkind> { self.$hvfield.iter_mut().find(|value| super::overlay::id_of::<$hvkind>(*value) == *key).map_or(Lookup::Absent, Lookup::Loaded) })?
                $(fn $hviter(&self) -> impl Iterator<Item = &$hvvalue> { self.$hvfield.iter() })?
                $(fn $hvpush(&mut self, value: $hvvalue) { self.$hvfield.push(value); })?
                $(fn $hvremove(&mut self, key: &$hvkey) -> Option<$hvvalue> {
                    let position = self.$hvfield.iter().position(|value| super::overlay::id_of::<$hvkind>(value) == *key)?;
                    Some(self.$hvfield.remove(position))
                })?
                $(fn $hvretain(&mut self, mut keep: impl FnMut(&$hvvalue) -> bool) { self.$hvfield.retain(|value| keep(value)); })?
                $(fn $hvupdate_where(&mut self, filter: impl FnMut(&$hvvalue) -> bool, mut update: impl FnMut(&mut $hvvalue)) {
                    self.$hvfield.iter_mut().filter(|value| filter(value)).for_each(|value| update(value));
                })?
            )*
            $(
                $(fn $histget(&self, key: &$histkey) -> Lookup<&$histvalue, $histkind> { self.$histfield.get_keyed(key).map_or(Lookup::Absent, Lookup::Loaded) })?
                $(fn $histfirst(&self, id: Id, chat: Id) -> Lookup<&$histvalue, $histkind> { self.$histfield.get_first(id, chat).map_or(Lookup::Absent, Lookup::Loaded) })?
                $(fn $histat(&self, chat: Id, seq: Seq) -> Result<Option<&$histvalue>, super::history::HistoryError> { self.$histfield.get_at(chat, seq) })?
                fn $histpush(&mut self, value: $histvalue) { self.$histfield.push(value) }
                $(fn $histremove(&mut self, key: &$histkey, _seq: Seq) -> bool { self.$histfield.remove(key).is_some() })?
                fn $histremove_scopes(&mut self, scopes: &HashSet<Id>, _seq: Seq) -> Result<(), super::history::HistoryError> { self.$histfield.remove_scopes(scopes).map(|_| ()) }
            )*
            $(
                $(fn $scontains(&self, key: &$skey) -> bool { self.$sfield.contains(key) })?
                $(fn $siter(&self) -> impl Iterator<Item = &$skey> { self.$sfield.iter() })?
                $(fn $sinsert(&mut self, key: $skey) { self.$sfield.insert(key); })?
                $(fn $sremove(&mut self, key: &$skey) -> bool { self.$sfield.remove(key) })?
                $(fn $sretain(&mut self, mut keep: impl FnMut(&$skey) -> bool) { self.$sfield.retain(|key| keep(key)); })?
            )*
            $(
                fn $opush(&mut self, id: Id) { self.$ofield.push(id); }
                fn $oretain(&mut self, mut keep: impl FnMut(&Id) -> bool) { self.$ofield.retain(|id| keep(id)); }
            )*
            $(
                // Most scalars are Copy, but a set-valued scalar still
                // returns an owned snapshot of the committed value.
                #[allow(clippy::clone_on_copy)]
                fn $cfield(&self) -> $ctype { self.$cfield.clone() }
                fn $cset(&mut self, value: $ctype) { self.$cfield = value; }
            )*
            fn group_thread(&self, group: Id, thread: Id) -> Lookup<&ThreadView, super::overlay::GroupThreads> {
                self.group_threads.get(&group).and_then(|threads| threads.get(&thread)).map_or(Lookup::Absent, Lookup::Loaded)
            }
            fn group_thread_mut(&mut self, group: Id, thread: Id) -> Lookup<&mut ThreadView, super::overlay::GroupThreads> {
                self.group_threads.get_mut(&group).and_then(|threads| threads.get_mut(&thread)).map_or(Lookup::Absent, Lookup::Loaded)
            }
            fn insert_group_thread(&mut self, group: Id, thread: Id, value: ThreadView) {
                self.group_threads.entry(group).or_default().insert(thread, value);
            }
            fn create_group_threads(&mut self, group: Id) {
                self.group_threads.insert(group, HashMap::new());
            }
            fn remove_group_threads(&mut self, group: Id) -> bool { self.group_threads.remove(&group).is_some() }
            fn resident_run(&self, run: &Id) -> Option<&RunView> { self.runs.get(run) }
        }

        /// The owned, coalesced changes produced by one validated event batch.
        /// Every State collection in the specification above has one field, so
        /// adding a reducer-touched collection cannot silently omit it from the
        /// delta. This covers durable state and reducer-derived in-memory state.
        ///
        /// Process-local runtime fields are deliberately not in
        /// this surface: they are runtime ephemeral state, not reducer output,
        /// and must never enter entities or projections. The source guard in
        /// `state/tests/delta.rs` fails when this exclusion list changes.
        ///
        /// Positional duplicate IDs are retained. `duplicate_ids` diagnoses
        /// them without rejecting the batch; the entity and projection
        /// materializers own primary-key fail-fast behavior.
        #[derive(Clone, Debug, Default, PartialEq)]
        pub struct StateDelta {
            $(
                /// Touched entries in `State::$field`.
                pub $field: super::overlay::MapDelta<$key, $value>,
            )*
            $(
                /// Touched entries in `State::$hfield`.
                pub $hfield: super::overlay::MapDelta<$hkey, $hvalue>,
            )*
            $(
                /// Touched entries in `State::$bfield`, in key order.
                pub $bfield: super::overlay::BTreeMapDelta<$bkey, $bvalue>,
            )*
            $(
                /// Touched positions and appends in `State::$vfield`.
                pub $vfield: super::overlay::VecDelta<$vvalue>,
            )*
            $(
                /// Touched positions and appends in `State::$hvfield`.
                pub $hvfield: super::overlay::VecDelta<$hvvalue>,
            )*
            $(
                /// Touched identifiers in `State::$histfield`.
                pub $histfield: super::history::HistoryDelta<$histvalue>,
            )*
            $(
                /// Touched membership in `State::$sfield`.
                pub $sfield: super::overlay::SetDelta<$skey>,
            )*
            $(
                /// Appends and removals in `State::$ofield`.
                pub $ofield: super::overlay::OrderDelta,
            )*
            $(
                /// The final value of `State::$cfield` when touched.
                pub $cfield: super::overlay::ScalarDelta<$ctype>,
            )*
            /// Touched Group Threads and group structure.
            pub group_threads: super::overlay::GroupThreadsDelta,
        }

        impl StateDelta {
            /// Applies the validated touched changes to the committed State.
            /// No reducer runs here and no complete collection is cloned.
            pub fn apply_to(&self, state: &mut State) {
                $(self.$field.apply_to(&mut state.$field);)*
                $(self.$hfield.apply_to(&mut state.$hfield);)*
                $(self.$bfield.apply_to(&mut state.$bfield);)*
                $(
                    if !self.$vfield.is_empty() {
                        self.$vfield.apply_to(&mut state.$vfield);
                    }
                )*
                $(
                    if !self.$hvfield.is_empty() {
                        self.$hvfield.apply_to(&mut state.$hvfield);
                    }
                )*
                $(self.$histfield.apply_to(&mut state.$histfield);)*
                $(self.$sfield.apply_to(&mut state.$sfield);)*
                $(
                    if !self.$ofield.is_empty() {
                        self.$ofield.apply_to(&mut state.$ofield);
                    }
                )*
                $(self.$cfield.apply_to(&mut state.$cfield);)*
                self.group_threads.apply_to(&mut state.group_threads);
            }

            /// Reports duplicate positional entity IDs without changing the
            /// delta. Entity/projection materializers decide whether a primary
            /// key can represent them; reducer acceptance is unchanged here.
            #[allow(dead_code)]
            pub fn duplicate_ids(&self) -> Vec<(&'static str, Id)> {
                let mut duplicates = Vec::new();
                $(
                    duplicates.extend(
                        self.$vfield
                            .duplicate_ids(super::overlay::id_of::<$vkind>)
                            .into_iter()
                            .map(|id| (stringify!($vfield), id)),
                    );
                )*
                $(
                    duplicates.extend(
                        self.$hvfield
                            .duplicate_ids(super::overlay::id_of::<$hvkind>)
                            .into_iter()
                            .map(|id| (stringify!($hvfield), id)),
                    );
                )*
                duplicates
            }
        }

        #[derive(Clone)]
        pub struct OverlayState<'a> {
            pub base: &'a State,
            pub read_set: ReadSet,
            /// The Runs one preload snapshot typed for each cascade scope.
            ///
            /// A batch reduced over a partially loaded Run history may not
            /// scan [`State::runs`] to find the Runs its cascades remove.
            preloaded_run_ids: Option<&'a BTreeMap<RunScope, BTreeSet<Id>>>,
            /// The still-active Runs of each preloaded cascade scope.
            preloaded_active_run_ids: Option<&'a BTreeMap<RunScope, BTreeSet<Id>>>,
            current_seq: Seq,
            checkpoint: Option<Box<OverlayState<'a>>>,
            $($field: super::overlay::OverlayMap<'a, $key, $value, $kind>,)*
            $($hfield: super::overlay::OverlayMap<'a, $hkey, $hvalue, $hkind>,)*
            $($bfield: super::overlay::OverlayBTreeMap<'a, $bkey, $bvalue, $bkind>,)*
            $($vfield: super::overlay::OverlayVec<'a, $vvalue, $vkind>,)*
            $($hvfield: super::overlay::OverlayVec<'a, $hvvalue, $hvkind>,)*
            $($histfield: super::history::HistoryOverlay<'a, $histvalue, $histkind>,)*
            $($sfield: super::overlay::OverlaySet<'a, $skey>,)*
            $($ofield: super::overlay::OverlayOrder<'a>,)*
            $($cfield: super::overlay::OverlayScalar<$ctype>,)*
            group_threads: super::overlay::OverlayNestedMap<'a, ThreadView, super::overlay::GroupThreads>,
        }

        impl<'a> OverlayState<'a> {
            #[allow(dead_code)]
            pub fn new(base: &'a State, read_set: ReadSet) -> Self {
                Self {
                    base,
                    $($field: super::overlay::OverlayMap::new(&base.$field),)*
                    $($hfield: super::overlay::OverlayMap::new(&base.$hfield),)*
                    $($bfield: super::overlay::OverlayBTreeMap::new(&base.$bfield),)*
                    $($vfield: super::overlay::OverlayVec::new(&base.$vfield, super::overlay::id_of::<$vkind>),)*
                    $($hvfield: super::overlay::OverlayVec::new(&base.$hvfield, super::overlay::id_of::<$hvkind>),)*
                    $($histfield: super::history::HistoryOverlay::new(&base.$histfield),)*
                    $($sfield: super::overlay::OverlaySet::new(&base.$sfield),)*
                    $($ofield: super::overlay::OverlayOrder::new(&base.$ofield),)*
                    $($cfield: super::overlay::OverlayScalar::default(),)*
                    group_threads: super::overlay::OverlayNestedMap::new(&base.group_threads),
                    read_set,
                    preloaded_run_ids: None,
                    preloaded_active_run_ids: None,
                    current_seq: Seq::ZERO,
                    checkpoint: None,
                }
            }

            #[allow(dead_code)]
            pub(super) fn apply_to(&self, state: &mut State) {
                $(state.$field = self.$field.materialize(&self.base.$field);)*
                $(state.$hfield = self.$hfield.materialize(&self.base.$hfield);)*
                $(state.$bfield = self.$bfield.materialize(&self.base.$bfield);)*
                $(state.$vfield = self.$vfield.materialize(&self.base.$vfield);)*
                $(state.$hvfield = self.$hvfield.materialize(&self.base.$hvfield);)*
                $(state.$histfield = self.$histfield.materialize();)*
                $(state.$sfield = self.$sfield.materialize(&self.base.$sfield);)*
                $(state.$ofield = self.$ofield.materialize(&self.base.$ofield);)*
                $(state.$cfield = self.$cfield.get(&self.base.$cfield);)*
                state.group_threads = self.group_threads.materialize(&self.base.group_threads);
            }

            /// Consumes the overlay and exports only touched after-images,
            /// tombstones, order changes, and scalars.
            pub fn into_delta(self) -> StateDelta {
                StateDelta {
                    $($field: self.$field.into_delta(),)*
                    $($hfield: self.$hfield.into_delta(),)*
                    $($bfield: self.$bfield.into_delta(),)*
                    $($vfield: self.$vfield.into_delta(),)*
                    $($hvfield: self.$hvfield.into_delta(),)*
                    $($histfield: self.$histfield.into_delta(),)*
                    $($sfield: self.$sfield.into_delta(),)*
                    $($ofield: self.$ofield.into_delta(),)*
                    $($cfield: self.$cfield.into_delta(),)*
                    group_threads: self.group_threads.into_delta(),
                }
            }

            #[cfg(any(test, feature = "test-support"))]
            pub fn message_change_count(&self) -> usize {
                self.messages.changed_len()
            }

            #[cfg(any(test, feature = "test-support"))]
            pub fn checkpoint_message_change_count(&self) -> usize {
                self.checkpoint
                    .as_ref()
                    .map_or(0, |checkpoint| checkpoint.messages.changed_len())
            }
        }

        #[cfg(any(test, feature = "test-support"))]
        impl super::overlay::MaterializeStateDelta for StateDelta {
            fn materialize(&self, base: &State) -> State {
                let mut state = base.clone();
                $(state.$field = self.$field.materialize(&base.$field);)*
                $(state.$hfield = self.$hfield.materialize(&base.$hfield);)*
                $(state.$bfield = self.$bfield.materialize(&base.$bfield);)*
                $(state.$vfield = self.$vfield.materialize(&base.$vfield);)*
                $(state.$hvfield = self.$hvfield.materialize(&base.$hvfield);)*
                $(state.$histfield = self.$histfield.materialize(&base.$histfield);)*
                $(state.$sfield = self.$sfield.materialize(&base.$sfield);)*
                $(state.$ofield = self.$ofield.materialize(&base.$ofield);)*
                $(state.$cfield = self.$cfield.get(&base.$cfield);)*
                state.group_threads = self.group_threads.materialize(&base.group_threads);
                state
            }
        }

        impl StateCollections for OverlayState<'_> {
            $(
                $(fn $get(&self, key: &$key) -> Option<&$value> { self.$field.get_optional(key, &self.read_set) })?
                $(fn $mut(&mut self, key: &$key) -> Option<&mut $value> { self.$field.get_mut_optional(key, &self.read_set, self.current_seq) })?
                $(fn $iter(&self) -> impl Iterator<Item = &$value> { self.$field.values() })?
                $(fn $entries(&self) -> impl Iterator<Item = (&$key, &$value)> { self.$field.iter() })?
                $(fn $insert(&mut self, key: $key, value: $value) -> Option<$value> { self.$field.insert(key, value, self.current_seq) })?
                $(fn $remove(&mut self, key: &$key) -> Option<$value> { self.$field.remove(key, self.current_seq) })?
                $(fn $entry(&mut self, key: $key) -> &mut $value where $value: Default { self.$field.entry(key, self.current_seq) })?
                $(fn $retain(&mut self, keep: impl FnMut(&$key, &$value) -> bool) { self.$field.retain(keep, self.current_seq); })?
                $(fn $update(&mut self, update: impl FnMut(&$key, &mut $value)) { self.$field.update(update, self.current_seq); })?
                $(fn $update_where(&mut self, filter: impl FnMut(&$key, &$value) -> bool, update: impl FnMut(&$key, &mut $value)) { self.$field.update_where(filter, update, self.current_seq); })?
            )*
            $(
                $(fn $hget(&self, key: &$hkey) -> Lookup<&$hvalue, $hkind> { self.$hfield.get(key, &self.read_set) })?
                $(fn $hmut(&mut self, key: &$hkey) -> Lookup<&mut $hvalue, $hkind> { self.$hfield.get_mut(key, &self.read_set, self.current_seq) })?
                $(fn $hiter(&self) -> impl Iterator<Item = &$hvalue> { self.$hfield.values() })?
                $(fn $hentries(&self) -> impl Iterator<Item = (&$hkey, &$hvalue)> { self.$hfield.iter() })?
                $(fn $hinsert(&mut self, key: $hkey, value: $hvalue) -> Option<$hvalue> { self.$hfield.insert(key, value, self.current_seq) })?
                $(fn $hremove(&mut self, key: &$hkey) -> Option<$hvalue> { self.$hfield.remove(key, self.current_seq) })?
                $(fn $hremove_known(&mut self, key: &$hkey) { self.$hfield.remove_known(key, self.current_seq); })?
                $(fn $hentry(&mut self, key: $hkey) -> Lookup<&mut $hvalue, $hkind> where $hvalue: Default {
                    self.$hfield.entry_loaded(key, &self.read_set, self.current_seq)
                })?
                $(fn $hretain(&mut self, keep: impl FnMut(&$hkey, &$hvalue) -> bool) { self.$hfield.retain(keep, self.current_seq); })?
                $(fn $hupdate(&mut self, update: impl FnMut(&$hkey, &mut $hvalue)) { self.$hfield.update(update, self.current_seq); })?
                $(fn $hupdate_where(&mut self, filter: impl FnMut(&$hkey, &$hvalue) -> bool, update: impl FnMut(&$hkey, &mut $hvalue)) { self.$hfield.update_where(filter, update, self.current_seq); })?
            )*
            $(
                $(fn $bget(&self, key: &$bkey) -> Option<&$bvalue> { self.$bfield.get(key, &self.read_set) })?
                $(fn $bmut(&mut self, key: &$bkey) -> Option<&mut $bvalue> { self.$bfield.get_mut(key, &self.read_set, self.current_seq) })?
                $(fn $biter(&self) -> impl Iterator<Item = &$bvalue> { self.$bfield.values() })?
                $(fn $bentries(&self) -> impl Iterator<Item = (&$bkey, &$bvalue)> { self.$bfield.iter() })?
                $(fn $binsert(&mut self, key: $bkey, value: $bvalue) -> Option<$bvalue> { self.$bfield.insert(key, value, self.current_seq) })?
                $(fn $bremove(&mut self, key: &$bkey) -> Option<$bvalue> { self.$bfield.remove(key, self.current_seq) })?
                $(fn $bentry(&mut self, key: $bkey) -> &mut $bvalue where $bvalue: Default { self.$bfield.entry(key, self.current_seq) })?
                $(fn $bretain(&mut self, keep: impl FnMut(&$bkey, &$bvalue) -> bool) { self.$bfield.retain(keep, self.current_seq); })?
                $(fn $bupdate(&mut self, update: impl FnMut(&$bkey, &mut $bvalue)) { self.$bfield.update(update, self.current_seq); })?
                $(fn $bupdate_where(&mut self, filter: impl FnMut(&$bkey, &$bvalue) -> bool, update: impl FnMut(&$bkey, &mut $bvalue)) { self.$bfield.update_where(filter, update, self.current_seq); })?
            )*
            $(
                $(fn $vget(&self, key: &$vkey) -> Option<&$vvalue> { self.$vfield.get_optional(key, &self.read_set) })?
                $(fn $vmut(&mut self, key: &$vkey) -> Option<&mut $vvalue> { self.$vfield.get_mut_optional(key, &self.read_set, self.current_seq) })?
                $(fn $viter(&self) -> impl Iterator<Item = &$vvalue> { self.$vfield.iter() })?
                $(fn $vpush(&mut self, value: $vvalue) { self.$vfield.push(value, self.current_seq); })?
                $(fn $vremove(&mut self, key: &$vkey) -> Option<$vvalue> { self.$vfield.remove(key, self.current_seq) })?
                $(fn $vretain(&mut self, keep: impl FnMut(&$vvalue) -> bool) { self.$vfield.retain(keep, self.current_seq); })?
                $(fn $vupdate_where(&mut self, filter: impl FnMut(&$vvalue) -> bool, update: impl FnMut(&mut $vvalue)) { self.$vfield.update_where(filter, update, self.current_seq); })?
            )*
            $(
                $(fn $hvget(&self, key: &$hvkey) -> Lookup<&$hvvalue, $hvkind> { self.$hvfield.get(key, &self.read_set) })?
                $(fn $hvmut(&mut self, key: &$hvkey) -> Lookup<&mut $hvvalue, $hvkind> { self.$hvfield.get_mut(key, &self.read_set, self.current_seq) })?
                $(fn $hviter(&self) -> impl Iterator<Item = &$hvvalue> { self.$hvfield.iter() })?
                $(fn $hvpush(&mut self, value: $hvvalue) { self.$hvfield.push(value, self.current_seq); })?
                $(fn $hvremove(&mut self, key: &$hvkey) -> Option<$hvvalue> { self.$hvfield.remove(key, self.current_seq) })?
                $(fn $hvretain(&mut self, keep: impl FnMut(&$hvvalue) -> bool) { self.$hvfield.retain(keep, self.current_seq); })?
                $(fn $hvupdate_where(&mut self, filter: impl FnMut(&$hvvalue) -> bool, update: impl FnMut(&mut $hvvalue)) { self.$hvfield.update_where(filter, update, self.current_seq); })?
            )*
            $(
                $(fn $histget(&self, key: &$histkey) -> Lookup<&$histvalue, $histkind> { self.$histfield.get(key, &self.read_set) })?
                $(fn $histfirst(&self, id: Id, chat: Id) -> Lookup<&$histvalue, $histkind> { self.$histfield.get_first(id, chat, &self.read_set) })?
                $(fn $histat(&self, chat: Id, seq: Seq) -> Result<Option<&$histvalue>, super::history::HistoryError> { self.$histfield.get_at(chat, seq) })?
                fn $histpush(&mut self, value: $histvalue) { self.$histfield.push(value) }
                $(fn $histremove(&mut self, key: &$histkey, seq: Seq) -> bool { self.$histfield.remove_key(key, seq) })?
                fn $histremove_scopes(&mut self, scopes: &HashSet<Id>, seq: Seq) -> Result<(), super::history::HistoryError> { self.$histfield.remove_scopes(scopes, seq) }
            )*
            $(
                $(fn $scontains(&self, key: &$skey) -> bool { self.$sfield.contains(key) })?
                $(fn $siter(&self) -> impl Iterator<Item = &$skey> { self.$sfield.iter() })?
                $(fn $sinsert(&mut self, key: $skey) { self.$sfield.insert(key, self.current_seq); })?
                $(fn $sremove(&mut self, key: &$skey) -> bool { self.$sfield.remove(key, self.current_seq) })?
                $(fn $sretain(&mut self, keep: impl FnMut(&$skey) -> bool) { self.$sfield.retain(keep, self.current_seq); })?
            )*
            $(
                fn $opush(&mut self, id: Id) { self.$ofield.push(id, self.current_seq); }
                fn $oretain(&mut self, keep: impl FnMut(&Id) -> bool) { self.$ofield.retain(keep, self.current_seq); }
            )*
            $(
                fn $cfield(&self) -> $ctype { self.$cfield.get(&self.base.$cfield) }
                fn $cset(&mut self, value: $ctype) { self.$cfield.set(value, self.current_seq); }
            )*
            fn group_thread(&self, group: Id, thread: Id) -> Lookup<&ThreadView, super::overlay::GroupThreads> {
                self.group_threads.get(&(group, thread), &self.read_set)
            }
            fn group_thread_mut(&mut self, group: Id, thread: Id) -> Lookup<&mut ThreadView, super::overlay::GroupThreads> {
                self.group_threads.get_mut(&(group, thread), &self.read_set, self.current_seq)
            }
            fn insert_group_thread(&mut self, group: Id, thread: Id, value: ThreadView) {
                self.group_threads.insert(group, thread, value, self.current_seq);
            }
            fn create_group_threads(&mut self, group: Id) {
                self.group_threads.replace_group(group, HashMap::new(), self.current_seq);
            }
            fn remove_group_threads(&mut self, group: Id) -> bool {
                self.group_threads.remove_group(group, self.current_seq).is_some()
            }
            fn resident_run(&self, run: &Id) -> Option<&RunView> {
                self.runs.get_resident(run)
            }
        }
    };
}

define_state_access! {
    map users : Users, Id => UserView {
        get user; mut user_mut; iter users; entries users_entries;
        insert insert_user; remove remove_user; retain retain_users;
    };
    map providers : Providers, Id => ProviderView {
        get provider; insert insert_provider; remove remove_provider;
    };
    map models : Models, Id => ModelView {
        get model; iter models; entries models_entries;
        insert insert_model; remove remove_model; retain retain_models; update update_models;
    };
    map bots : Bots, Id => BotView {
        get bot; mut bot_mut; iter bots; entries bots_entries;
        insert insert_bot; remove remove_bot; retain retain_bots; update_where update_bots_where;
    };
    map computers : Computers, Id => ComputerView {
        get computer; mut computer_mut; iter computers; entries computers_entries;
        insert insert_computer; remove remove_computer; retain retain_computers;
    };
    map chats : Chats, Id => ChatView {
        get chat; mut chat_mut; iter chats; entries chats_entries;
        insert insert_chat; remove remove_chat; retain retain_chats;
    };
    map groups : Groups, Id => GroupView {
        get group; mut group_mut; iter groups; entries groups_entries;
        insert insert_group; remove remove_group; update_where update_groups_where;
    };
    map notification_mutes : NotificationMutes, (Id, NotificationScope) => bool {
        insert insert_notification_mute; remove remove_notification_mute;
        retain retain_notification_mutes;
    };
    map in_flight_modes : InFlightModes, Id => neha::record::InFlightMode {
        insert insert_in_flight_mode; remove remove_in_flight_mode;
    };
    map approval_modes : ApprovalModes, Id => neha::record::ApprovalMode {
        insert insert_approval_mode; remove remove_approval_mode;
    };
    map primary_bots : PrimaryBots, Id => Id {
        insert insert_primary_bot; remove remove_primary_bot; retain retain_primary_bots;
    };
    map chat_runs : ChatRunsIndex, Id => ChatRuns {
        get chat_runs_index; insert insert_chat_runs; entry chat_runs_entry; remove remove_chat_runs;
    };
    map run_usage : RunUsageIndex, Id => RunUsage {
        get run_usage_ledger; entry run_usage_ledger_entry; remove remove_run_usage;
    };
    map run_app_contexts : RunAppContexts, Id => (Seq, Vec<neha::record::AppContextEntry>) {
        get run_app_context; insert insert_run_app_context; remove remove_run_app_context;
    };
    map run_steer_contexts : RunSteerContexts, (Id, Id) => (Seq, Vec<neha::record::AppContextEntry>) {
        get run_steer_context; insert insert_run_steer_context; retain retain_run_steer_contexts;
    };
    map run_activity : RunActivity, Id => Timestamp {
        get run_activity; insert insert_run_activity; remove remove_run_activity;
    };
    map run_steers : RunSteers, Id => Vec<Id> {
        get run_steer; entry run_steer_entry; remove remove_run_steer;
    };
    map subagent_answers : SubagentAnswers, (Id, u32, String) => String {
        get subagent_answer; insert insert_subagent_answer; retain retain_subagent_answers;
    };
    map standing_work : StandingWork, Id => StandingWorkView {
        get standing_work_item; mut standing_work_item_mut;
        iter standing_work; entries standing_work_entries;
        insert insert_standing_work; remove remove_standing_work;
        retain retain_standing_work; update_where update_standing_work_where;
    };
    map vault_answers : VaultAnswers, (Id, u32, String) => String {
        insert insert_vault_answer; retain retain_vault_answers;
    };
    map vault_last_uses : VaultLastUses, Id => (Timestamp, Id) {
        insert insert_vault_last_use; remove remove_vault_last_use;
    };
    map memory_answers : MemoryAnswers, (Id, u32, String) => String {
        insert insert_memory_answer; retain retain_memory_answers;
    };
    map plan_writes : PlanWrites, (Id, u32, String) => Vec<neha::record::PlanEntry> {
        get plan_write; insert insert_plan_write; retain retain_plan_writes;
    };
    map replies : Replies, Id => Vec<RunReply> {
        get reply; entry reply_entry; remove remove_reply;
    };
    map handoff_since : HandoffSince, Id => neha::seq::Seq {
        insert insert_handoff_since; remove remove_handoff_since;
    };
    map reply_seqs : ReplySeqs, (Id, u32) => neha::seq::Seq {
        insert insert_reply_seq; retain retain_reply_seqs;
    };
    map wait_skips : WaitSkips, Id => Vec<neha::record::SkippedCall> {
        insert insert_wait_skip; entry wait_skip_entry; remove remove_wait_skip;
    };
    map run_denied_calls : RunDeniedCalls, Id => Vec<super::DeniedCallKey> {
        entry run_denied_call_entry; remove remove_run_denied_calls;
    };
    map screen_generations : ScreenGenerations, (Id, Option<Id>) => u64 {
        get screen_generation_entry; entry screen_generation_entry_or_default;
        retain retain_screen_generations;
    };
    map run_observations : RunObservations, Id => u64 {
        get run_observation; insert insert_run_observation; remove remove_run_observation;
    };
    map run_decisions : RunDecisions, Id => Option<u64> {
        get run_decision; insert insert_run_decision; remove remove_run_decision;
    };
    map screenshot_generations : ScreenshotGenerations, Id => u64 {
        insert insert_screenshot_generation; remove remove_screenshot_generation;
    };
    map screen_moved_from : ScreenMovedFrom, Id => Id {
        get screen_moved_from; insert insert_screen_moved_from; remove remove_screen_moved_from;
    };
    map resume_notes : ResumeNotes, Id => String {
        insert insert_resume_note; remove remove_resume_note;
    };
    map page_acls : PageAcls, Id => PageAcl {
        get page_acl; entries page_acl_entries;
        insert insert_page_acl; remove remove_page_acl;
    };
    hmap pages : Pages, Id => PageRecord {
        get page; mut page_mut; iter pages; entries pages_entries;
        insert insert_page; remove remove_page; remove_known remove_page_known;
        retain retain_pages;
    } |key: &Id| ReadEntity::Page(*key);
    hmap runs : Runs, Id => RunView {
        get run; mut run_mut; iter runs; entries runs_entries;
        insert insert_run; remove remove_run; remove_known remove_run_known; retain retain_runs;
    } |key: &Id| ReadEntity::Run(*key);
    hmap vault_requests : VaultRequests, Id => VaultRequestView {
        get vault_request; mut vault_request_mut; iter vault_requests; entries vault_request_entries;
        insert insert_vault_request; retain retain_vault_requests;
    } |key: &Id| ReadEntity::VaultRequest(*key);
    hmap questions : Questions, Id => super::QuestionView {
        get question; mut question_mut; iter questions; entries question_entries;
        insert insert_question; retain retain_questions; update_where update_questions_where;
    } |key: &Id| ReadEntity::Question(*key);
    hmap standing_firings : StandingFirings, Id => Vec<StandingWorkFireView> {
        get standing_firing; mut standing_firing_mut; entry standing_firing_entry;
    } |key: &Id| ReadEntity::StandingFirings(*key);
    hmap compactions : Compactions, (Id, Option<Id>, Id) => CompactionView {
        get compaction; insert insert_compaction; retain retain_compactions;
    } |key: &(Id, Option<Id>, Id)| ReadEntity::Compaction(*key);
    hmap memories : Memories, Id => super::MemoryView {
        get memory; mut memory_mut; iter memories; entries memory_entries;
        insert insert_memory; remove remove_memory; retain retain_memories;
    } |key: &Id| ReadEntity::Memory(*key);
    btree tasks : Tasks, Id => super::TaskView {
        get task; mut task_mut; iter tasks; entries task_entries; insert insert_task;
        retain retain_tasks;
    };
    btree boards : Boards, Id => super::BoardView {
        get board; mut board_mut; iter boards; entries board_entries;
        insert insert_board; remove remove_board;
    };
    vec approvals : Approvals, Id => super::ApprovalView {
        get approval; mut approval_mut; iter approvals;
        push push_approval; remove remove_approval; retain retain_approvals;
    };
    vec rules : Rules, Id => super::RuleView {
        get rule; iter rules; push push_rule; remove remove_rule; retain retain_rules;
    };
    vec skills : Skills, Id => super::SkillView {
        get skill; mut skill_mut; iter skills;
        push push_skill; remove remove_skill; retain retain_skills;
    };
    vec mcps : Mcps, Id => super::McpServerView {
        get mcp; mut mcp_mut; iter mcps;
        push push_mcp; remove remove_mcp; retain retain_mcps;
    };
    vec plugins : Plugins, Id => super::PluginView {
        get plugin; mut plugin_mut; iter plugins;
        push push_plugin; remove remove_plugin; retain retain_plugins;
    };
    vec vault : VaultEntries, Id => super::VaultView {
        get vault_entry; mut vault_entry_mut; iter vault;
        push push_vault_entry; remove remove_vault_entry; retain retain_vault;
    };
    history messages : Messages, (Id, Id) => MessageView {
        first message; at message_at; push push_message;
        remove_scopes remove_messages_in_chats;
    } |key: &(Id, Id)| ReadEntity::Message(*key);
    history files : Files, (Id, Id) => FileView {
        get file; push push_file; remove remove_file; remove_scopes remove_files_in_chats;
    } |key: &(Id, Id)| ReadEntity::File(*key);
    set primary_bot_initialized : PrimaryBotInitialized, Id {
        contains primary_bot_initialized_contains; insert insert_primary_bot_initialized;
        remove remove_primary_bot_initialized;
    };
    set first_use_allowed : FirstUseAllowed, (Id, Id, Id) {
        insert insert_first_use_allowed; retain retain_first_use_allowed;
    };
    set owner_computer_allowed : OwnerComputerAllowed, (Id, Id) {
        contains owner_computer_allowed_contains; insert insert_owner_computer_allowed;
        retain retain_owner_computer_allowed;
    };
    set computer_grants : ComputerGrants, (Id, Id) {
        contains contains_computer_grant; iter computer_grants_iter;
        insert insert_computer_grant;
        remove remove_computer_grant; retain retain_computer_grants;
    };
    set script_runs : ScriptRuns, (Id, Id, Id, String) {
        insert insert_script_run; retain retain_script_runs;
    };
    set screen_runs : ScreenRuns, Id {
        insert insert_screen_run; remove remove_screen_run; retain retain_screen_runs;
    };
    set app_control_runs : AppControlRuns, (Id, Id) {
        insert insert_app_control_run; retain retain_app_control_runs;
    };
    set local_runs : LocalRuns, Id {
        contains local_run_contains; insert insert_local_run; remove remove_local_run;
        retain retain_local_runs;
    };
    set recovered_runs : RecoveredRuns, Id { insert insert_recovered_run; remove remove_recovered_run; };
    set final_recovered_runs : FinalRecoveredRuns, Id { remove remove_final_recovered_run; };
    set handoff_runs : HandoffRuns, Id { contains handoff_run_contains; insert insert_handoff_run; remove remove_handoff_run; };
    set handoff_observed : HandoffObserved, Id { contains handoff_observed_contains; insert insert_handoff_observed; remove remove_handoff_observed; };
    set observation_required : ObservationRequired, Id { contains observation_required_contains; insert insert_observation_required; remove remove_observation_required; };
    set attended_runs : AttendedRuns, Id { contains attended_run_contains; insert insert_attended_run; remove remove_attended_run; };
    set handed_off_runs : HandedOffRuns, Id { contains handed_off_run_contains; insert insert_handed_off_run; remove remove_handed_off_run; };
    set addressed_by_steer_runs : AddressedBySteerRuns, Id { contains addressed_by_steer_run_contains; insert insert_addressed_by_steer_run; remove remove_addressed_by_steer_run; };
    set vault_uses : VaultUses, (Id, Id) { insert insert_vault_use; };
    set vault_run_grants : VaultRunGrants, (Id, Id) {
        contains vault_run_grant; insert insert_vault_run_grant;
        retain retain_vault_run_grants;
    };
    order user_order { push push_user_order; retain retain_user_order; };
    order computer_order { push push_computer_order; retain retain_computer_order; };
    order group_order { push push_group_order; retain retain_group_order; };
    scalar default_thinking : Option<neha::surface::ThinkingLevel> { set set_default_thinking; };
    scalar review_model : Option<Id> { set set_review_model; };
    scalar welcome_bot_setting : Option<bool> { set set_welcome_bot_setting; };
    scalar standing_work_paused : bool { set set_standing_work_paused; };
    scalar allow_personal_providers_setting : Option<bool> { set set_allow_personal_providers_setting; };
    scalar desktop_quotas : Option<(u32, u32)> { set set_desktop_quotas; };
    scalar used_bot_workspace_dirs : BTreeSet<String> { set set_used_bot_workspace_dirs; };
    scalar roster_seq : Option<Seq> { set set_roster_seq; };

}

impl StateAccess for State {
    fn begin_event(&mut self, _seq: Seq) {}
    fn commit_event(&mut self) {}
    fn rollback_event(&mut self) {}
}

impl StateAccess for OverlayState<'_> {
    fn preloaded_run_ids(&self) -> Option<&BTreeMap<RunScope, BTreeSet<Id>>> {
        self.preloaded_run_ids
    }

    fn preloaded_active_run_ids(&self) -> Option<&BTreeMap<RunScope, BTreeSet<Id>>> {
        self.preloaded_active_run_ids
    }

    fn begin_event(&mut self, seq: Seq) {
        self.checkpoint = Some(Box::new(self.clone()));
        self.current_seq = seq;
    }

    fn commit_event(&mut self) {
        self.checkpoint = None;
    }

    fn rollback_event(&mut self) {
        if let Some(previous) = self.checkpoint.take() {
            *self = *previous;
        }
    }
}

impl<'a> OverlayState<'a> {
    /// Reads File history from a preloaded partial collection instead of the
    /// base State, so a batch can reduce over a State that does not carry every
    /// historical File.
    pub fn use_preloaded_files(&mut self, files: &'a super::HistoryCollection<FileView>) {
        self.files = super::history::HistoryOverlay::new(files);
    }

    /// Reads Message history from a preloaded partial collection instead of the
    /// base State.
    pub fn use_preloaded_messages(&mut self, messages: &'a super::HistoryCollection<MessageView>) {
        self.messages = super::history::HistoryOverlay::new(messages);
    }

    /// Makes preloaded Pages readable alongside Hot base state.
    pub fn use_preloaded_pages(&mut self, pages: &'a HashMap<Id, PageRecord>) {
        self.pages.use_preloaded(pages);
    }

    /// Makes preloaded Page ACLs readable and iterable (for `UserRemoved` ACL sync).
    pub fn use_preloaded_page_acls(&mut self, page_acls: &'a HashMap<Id, PageAcl>) {
        self.page_acls.use_preloaded_iterable(page_acls);
    }

    /// Makes preloaded Tasks readable and iterable alongside Hot base state.
    pub fn use_preloaded_tasks(&mut self, tasks: &'a BTreeMap<Id, super::TaskView>) {
        self.tasks.use_preloaded(tasks);
    }

    /// Makes preloaded Approvals readable and iterable alongside Hot base state.
    pub fn use_preloaded_approvals(&mut self, approvals: &'a HashMap<Id, super::ApprovalView>) {
        self.approvals.use_preloaded(approvals);
    }

    /// Makes preloaded Memories readable alongside Hot base state.
    pub fn use_preloaded_memories(&mut self, memories: &'a HashMap<Id, super::MemoryView>) {
        self.memories.use_preloaded(memories);
    }

    /// Makes preloaded Vault requests readable and iterable alongside Hot base state.
    pub fn use_preloaded_vault_requests(
        &mut self,
        vault_requests: &'a HashMap<Id, VaultRequestView>,
    ) {
        self.vault_requests.use_preloaded_iterable(vault_requests);
    }

    /// Makes preloaded terminal Runs readable alongside Hot active Runs.
    pub fn use_preloaded_runs(&mut self, runs: &'a HashMap<Id, RunView>) {
        self.runs.use_preloaded(runs);
    }

    /// Makes preloaded historical Questions readable alongside Hot Questions.
    pub fn use_preloaded_questions(&mut self, questions: &'a HashMap<Id, super::QuestionView>) {
        self.questions.use_preloaded(questions);
    }

    /// Makes preloaded Standing Work firing histories readable.
    pub fn use_preloaded_standing_firings(
        &mut self,
        standing_firings: &'a HashMap<Id, Vec<StandingWorkFireView>>,
    ) {
        self.standing_firings.use_preloaded(standing_firings);
    }

    /// Makes preloaded Compaction boundaries readable.
    pub fn use_preloaded_compactions(
        &mut self,
        compactions: &'a HashMap<(Id, Option<Id>, Id), CompactionView>,
    ) {
        self.compactions.use_preloaded(compactions);
    }

    /// Makes preloaded Group Threads readable.
    pub fn use_preloaded_group_threads(
        &mut self,
        group_threads: &'a HashMap<(Id, Id), ThreadView>,
    ) {
        self.group_threads.use_preloaded(group_threads);
    }

    /// Restricts a batch's cascade reads to the Runs one projection snapshot
    /// typed for its events, so the reducer never scans the Run history.
    pub fn use_preloaded_run_ids(&mut self, run_ids: &'a BTreeMap<RunScope, BTreeSet<Id>>) {
        self.preloaded_run_ids = Some(run_ids);
    }

    /// Makes the still-active Runs of each cascade scope readable to the
    /// activity guard without a resident Run history.
    pub fn use_preloaded_active_run_ids(
        &mut self,
        active_run_ids: &'a BTreeMap<RunScope, BTreeSet<Id>>,
    ) {
        self.preloaded_active_run_ids = Some(active_run_ids);
    }
}
