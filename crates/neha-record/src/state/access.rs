//! The storage-independent state surface the event reducer owns.
//!
//! [`State`] and [`OverlayState`] implement the same collection operations. The
//! collection specification below is authoritative: it generates both the
//! trait and the overlay storage so a new State field cannot be added to only
//! one implementation.

use neha::id::Id;
use neha::record::{GroupRole, NotificationScope, PlanState};
use neha::seq::Seq;
use std::collections::{BTreeSet, HashSet};

use super::automation::AutomationView;
use super::chats::ChatRuns;
use super::container::{ContainerKind, HasGrants};
use super::{
    BotView, ChatStatus, ChatView, ComputerView, GroupView, ModelView, PlanProgress, ProviderView,
    RunReply, RunUsage, RunView, State, Usage, UserView,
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

/// The cold-history keys a caller loaded into one batch snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ReadEntity {
    /// A Message in one Conversation. A repeated Message ID may name several
    /// cursor entries, so the point read is gated by the Conversation too.
    Message((Id, Id)),
    /// A File in one Conversation.
    File(super::HistoryKey),
    /// A Page and its versions.
    Page(Id),
    /// A Page's access-control facts.
    PageAcl(Id),
    /// A Task.
    Task(Id),
    /// A Run that left Hot state.
    TerminalRun(Id),
    /// A Question that left Hot state.
    Question(Id),
    /// An Automation's firing history.
    AutomationFirings(Id),
    /// A compaction boundary.
    Compaction((Id, Option<Id>, Id)),
    /// One Group Thread.
    GroupThread { group: Id, thread: Id },
    /// A Vault credential request.
    VaultRequest(Id),
    /// A Bot Memory entry.
    Memory(Id),
    /// An Approval card.
    Approval(Id),
}

/// The cold entities a caller has made available to point reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub struct ReadSet {
    all: bool,
    entities: HashSet<ReadEntity>,
}

#[allow(dead_code)]
impl ReadSet {
    /// Allows every point read. Tests use it to build a complete cold store.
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

    /// Allows one Page ACL point read without replacing the set.
    pub fn insert_page_acl(&mut self, page: Id) {
        self.entities.insert(ReadEntity::PageAcl(page));
    }

    /// Allows one Task point read without replacing the set.
    pub fn insert_task(&mut self, task: Id) {
        self.entities.insert(ReadEntity::Task(task));
    }

    /// Allows one terminal Run point read without replacing the set.
    pub fn insert_terminal_run(&mut self, run: Id) {
        self.entities.insert(ReadEntity::TerminalRun(run));
    }

    /// Allows one historical Question point read without replacing the set.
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

    /// Allows one Approval point read without replacing the set.
    pub fn insert_approval(&mut self, approval: Id) {
        self.entities.insert(ReadEntity::Approval(approval));
    }

    /// Allows one Automation firing-history point read without replacing the set.
    pub fn insert_automation_firings(&mut self, work: Id) {
        self.entities.insert(ReadEntity::AutomationFirings(work));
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

    /// Iterates the Automation firing-history point reads the set allows.
    pub fn automation_firings(&self) -> impl Iterator<Item = Id> + '_ {
        self.entities.iter().filter_map(|entity| match entity {
            ReadEntity::AutomationFirings(work) => Some(*work),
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
    /// The entity is historical and was not loaded into this batch snapshot.
    NotLoaded(EntityKey<K>),
}

impl<T, K: EntityKind> Lookup<T, K> {
    /// Returns the loaded value, treating an absent and an unloaded read alike.
    pub fn loaded(self) -> Option<T> {
        match self {
            Lookup::Loaded(value) => Some(value),
            Lookup::Absent | Lookup::NotLoaded(_) => None,
        }
    }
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

pub(super) fn unloaded<K: EntityKind>(key: EntityKey<K>) -> String {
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

    /// Returns the Owner of a Group or standalone Board.
    fn container_owner(&self, id: Id) -> Option<Id> {
        match self.container_kind(id)? {
            ContainerKind::Group => Some(self.group(&id)?.owner),
            ContainerKind::Board => Some(self.board(&id)?.owner),
            ContainerKind::Chat => None,
        }
    }

    /// Returns whether `container` carries the trust of a private 1:1 Chat.
    ///
    /// Delegates to [`super::is_solo_owner_container`], the one authority, so
    /// the reducer can read the same answer through an overlay as Hot state.
    fn is_solo_owner_container(&self, container: Id, acting: Id) -> bool {
        super::is_solo_owner_container(self, container, acting)
    }

    /// A Group or Board is shared when it names another User or Everyone.
    ///
    /// A Chat is never shared. A Group or Board holding only its Owner and
    /// Bots stays solo, so it keeps the Owner's private-chat trust.
    fn is_shared_container(&self, id: Id) -> bool {
        match self.container_kind(id) {
            Some(ContainerKind::Group) => self
                .group(&id)
                .is_some_and(|view| view.grants().is_shared()),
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

    /// The human name of a Conversation: a Group's or standalone Board's name.
    ///
    /// A 1:1 Chat has no name of its own; callers fall back to the Bot's name.
    fn conversation_name(&self, id: Id) -> Option<String> {
        self.group(&id)
            .map(|group| group.name.clone())
            .or_else(|| self.board(&id).map(|board| board.name.clone()))
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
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

    /// Both Groups and standalone Boards can be archived.
    fn container_archived(&self, id: Id) -> bool {
        match self.container_kind(id) {
            Some(ContainerKind::Group) => self.group(&id).is_some_and(|group| group.archived),
            Some(ContainerKind::Board) => self.board(&id).is_some_and(|board| board.archived),
            Some(ContainerKind::Chat) | None => false,
        }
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
                !self.container_archived(conversation)
                    && self
                        .group_role(conversation, account)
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

    /// Pauses Automation created or run by a removed Group principal.
    fn pause_group_work(&mut self, group: Id, principal: neha::record::GroupPrincipal) {
        self.update_automation_where(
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
        let legacy_plan = match active_run {
            Some(run) => self.run(&run).and_then(|run| {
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
        let plan = self
            .chat(&chat)
            .and_then(|chat| chat.work_plan_summary.as_ref())
            .and_then(super::WorkPlanSummary::progress)
            .or(legacy_plan);
        let waiting = match active_run {
            Some(run) => self.run(&run).and_then(|run| run.waiting.clone()),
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
                thread_id: run.thread_id,
                status: run.status,
                plan: (!run.plan.is_empty()).then(|| PlanProgress {
                    done: run
                        .plan
                        .iter()
                        .filter(|entry| entry.state == PlanState::Done)
                        .count(),
                    total: run.plan.len(),
                }),
                work_plan_summary: None,
                can_stop: None,
            })
            .collect();
        if let Some(view) = self.group_mut(&group) {
            view.status = status;
            view.active_runs = active_runs;
        }
    }

    /// Follows a Run in its Conversation projection.
    fn project_run_status(&mut self, run: Id, clears_failure: bool) -> Result<(), String> {
        let Some(view) = self.run(&run) else {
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
        match self.run_mut(&run) {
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
        self.remove_prior_trace_taint_resolved(&run);
        self.remove_handed_off_run(&run);
        self.remove_addressed_by_steer_run(&run);
        self.remove_run_app_context(&run);
        self.retain_run_steer_contexts(|(run_id, _), _| *run_id != run);
        // Every Run-scoped consent and denial record goes with its Run; the
        // manifest bump rebuilds older entities that still hold terminal rows.
        self.remove_screen_run(&run);
        self.retain_app_control_runs(|(run_id, _)| *run_id != run);
        self.retain_run_app_access(|(run_id, _, _)| *run_id != run);
        self.retain_run_app_foreground(|(run_id, _, _)| *run_id != run);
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

    /// Clears every transient/active-run side table for a set of discarded Runs.
    ///
    /// Shared by [`Self::discard_runs`] (live cold-read cascades) and the full
    /// replay `else` branches in `bots.rs` / `users.rs` so live commits and
    /// replay stay 100% consistent when an active Run is cascaded away.
    fn clear_discarded_run_state(&mut self, runs: &BTreeSet<Id>) {
        if runs.is_empty() {
            return;
        }
        let mut screenshot_actions = Vec::new();
        for run in runs {
            if let Some(view) = self.run(run) {
                screenshot_actions.extend(view.actions.iter().map(|action| action.id));
            }
        }
        for action in &screenshot_actions {
            self.remove_screenshot_generation(action);
        }
        for run in runs {
            self.remove_run_usage(run);
            self.remove_recovered_run(run);
            self.remove_startup_recovered_run(run);
            self.remove_final_recovered_run(run);
            self.remove_reply(run);
            self.remove_run_steer(run);
            self.remove_attended_run(run);
            self.remove_prior_trace_taint_resolved(run);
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
        self.retain_run_app_access(|(run_id, _, _)| !runs.contains(run_id));
        self.retain_run_app_foreground(|(run_id, _, _)| !runs.contains(run_id));
        self.retain_vault_answers(|(run_id, _, _), _| !runs.contains(run_id));
        self.retain_memory_answers(|(run_id, _, _), _| !runs.contains(run_id));
        self.retain_subagent_answers(|(run_id, _, _), _| !runs.contains(run_id));
        self.retain_vault_run_grants(|(run_id, _)| !runs.contains(run_id));
        self.retain_reply_seqs(|(run_id, _), _| !runs.contains(run_id));
    }

    /// Removes the Runs a cold-read snapshot typed for one cascade scope.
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
            $(remove_known $remove_known:ident;)?
            $(evict $evict:ident;)?
            $(retain $retain:ident;)?
            $(update $update:ident;)?
            $(update_where $update_where:ident;)?
        };)*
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
        $(entity_kind!($bkind, $bkey);)*
        $(entity_kind!($vkind, $vkey);)*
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
                $(fn $remove_known(&mut self, key: &$key);)?
                $(fn $evict(&mut self, key: &$key) -> Option<$value>;)?
                $(fn $entry(&mut self, key: $key) -> &mut $value where $value: Default;)?
                $(fn $retain(&mut self, keep: impl FnMut(&$key, &$value) -> bool);)?
                $(fn $update(&mut self, update: impl FnMut(&$key, &mut $value));)?
                $(fn $update_where(&mut self, filter: impl FnMut(&$key, &$value) -> bool, update: impl FnMut(&$key, &mut $value));)?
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

            fn resident_run(&self, run: &Id) -> Option<&RunView>;

            /// Reports whether one Run is absent from Hot state without this
            /// batch having removed it.
            fn run_absent_without_removal(&self, run: &Id) -> bool;
        }

        impl StateCollections for State {
            $(
                $(fn $get(&self, key: &$key) -> Option<&$value> { self.$field.get(key) })?
                $(fn $mut(&mut self, key: &$key) -> Option<&mut $value> { self.$field.get_mut(key) })?
                $(fn $iter(&self) -> impl Iterator<Item = &$value> { self.$field.values() })?
                $(fn $entries(&self) -> impl Iterator<Item = (&$key, &$value)> { self.$field.iter() })?
                $(fn $insert(&mut self, key: $key, value: $value) -> Option<$value> { self.$field.insert(key, value) })?
                $(fn $remove(&mut self, key: &$key) -> Option<$value> { self.$field.remove(key) })?
                $(fn $remove_known(&mut self, key: &$key) { let _ = self.$field.remove(key); })?
                $(fn $evict(&mut self, key: &$key) -> Option<$value> { self.$field.remove(key) })?
                $(fn $entry(&mut self, key: $key) -> &mut $value where $value: Default { self.$field.entry(key).or_default() })?
                $(fn $retain(&mut self, mut keep: impl FnMut(&$key, &$value) -> bool) { self.$field.retain(|key, value| keep(key, value)); })?
                $(fn $update(&mut self, mut update: impl FnMut(&$key, &mut $value)) { self.$field.iter_mut().for_each(|(key, value)| update(key, value)); })?
                $(fn $update_where(&mut self, mut filter: impl FnMut(&$key, &$value) -> bool, mut update: impl FnMut(&$key, &mut $value)) {
                    self.$field.iter_mut().filter(|(key, value)| filter(key, value)).for_each(|(key, value)| update(key, value));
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
            fn resident_run(&self, run: &Id) -> Option<&RunView> { self.runs.get(run) }
            fn run_absent_without_removal(&self, _run: &Id) -> bool { false }
        }

        /// The owned, coalesced changes produced by one validated event batch.
        /// Every State collection in the specification above has one field, so
        /// adding a reducer-touched collection cannot silently omit it from the
        /// delta. This covers durable state and reducer-derived in-memory state.
        ///
        /// Process-local runtime fields are deliberately not in
        /// this surface: they are runtime ephemeral state, not reducer output,
        /// and must never enter entities or projections. A compile-time
        /// exhaustive destructuring guard below fails to compile if a field is
        /// added to `State` without updating `define_state_access!`.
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
                /// Touched entries in `State::$bfield`, in key order.
                pub $bfield: super::overlay::BTreeMapDelta<$bkey, $bvalue>,
            )*
            $(
                /// Touched positions and appends in `State::$vfield`.
                pub $vfield: super::overlay::VecDelta<$vvalue>,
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
        }

        // Compile-time guard: every field of `State` has a matching field on
        // `StateDelta` (and vice versa), without parsing source files.
        #[allow(dead_code)]
        const fn _assert_state_delta_covers_every_state_field(state: &State, delta: &StateDelta) {
            let State {
                $($field: _,)*
                $($bfield: _,)*
                $($vfield: _,)*
                $($sfield: _,)*
                $($ofield: _,)*
                $($cfield: _,)*
            } = state;
            let StateDelta {
                $($field: _,)*
                $($bfield: _,)*
                $($vfield: _,)*
                $($sfield: _,)*
                $($ofield: _,)*
                $($cfield: _,)*
            } = delta;
        }

        impl StateDelta {
            /// Applies the validated touched changes to the committed State.
            ///
            /// Map values are moved in without cloning them; every other
            /// collection keeps its borrow-based application.
            pub fn into_apply(self, state: &mut State) {
                $(self.$field.into_apply(&mut state.$field);)*
                $(self.$bfield.apply_to(&mut state.$bfield);)*
                $(
                    if !self.$vfield.is_empty() {
                        self.$vfield.apply_to(&mut state.$vfield);
                    }
                )*
                $(self.$sfield.apply_to(&mut state.$sfield);)*
                $(
                    if !self.$ofield.is_empty() {
                        self.$ofield.apply_to(&mut state.$ofield);
                    }
                )*
                $(self.$cfield.apply_to(&mut state.$cfield);)*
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
                duplicates
            }
        }

        #[derive(Clone)]
        pub struct OverlayState<'a> {
            pub base: &'a State,
            current_seq: Seq,
            checkpoint: Option<Box<OverlayState<'a>>>,
            event_checkpoints: bool,
            $($field: super::overlay::OverlayMap<'a, $key, $value, $kind>,)*
            $($bfield: super::overlay::OverlayBTreeMap<'a, $bkey, $bvalue, $bkind>,)*
            $($vfield: super::overlay::OverlayVec<'a, $vvalue, $vkind>,)*
            $($sfield: super::overlay::OverlaySet<'a, $skey>,)*
            $($ofield: super::overlay::OverlayOrder<'a>,)*
            $($cfield: super::overlay::OverlayScalar<$ctype>,)*
        }

        impl<'a> OverlayState<'a> {
            #[allow(dead_code)]
            pub fn new(base: &'a State) -> Self {
                Self {
                    base,
                    $($field: super::overlay::OverlayMap::new(&base.$field),)*
                    $($bfield: super::overlay::OverlayBTreeMap::new(&base.$bfield),)*
                    $($vfield: super::overlay::OverlayVec::new(&base.$vfield, super::overlay::id_of::<$vkind>),)*
                    $($sfield: super::overlay::OverlaySet::new(&base.$sfield),)*
                    $($ofield: super::overlay::OverlayOrder::new(&base.$ofield),)*
                    $($cfield: super::overlay::OverlayScalar::default(),)*
                    current_seq: Seq::ZERO,
                    checkpoint: None,
                    event_checkpoints: true,
                }
            }

            /// Selects whether each event clones a checkpoint for
            /// [`StateAccess::rollback_event`]. Defaults to `true`; a caller
            /// that discards the whole overlay on rejection passes `false`.
            #[must_use]
            pub fn with_event_checkpoints(mut self, enabled: bool) -> Self {
                self.event_checkpoints = enabled;
                self
            }

            #[allow(dead_code)]
            pub(super) fn apply_to(&self, state: &mut State) {
                $(state.$field = self.$field.materialize(&self.base.$field);)*
                $(state.$bfield = self.$bfield.materialize(&self.base.$bfield);)*
                $(state.$vfield = self.$vfield.materialize(&self.base.$vfield);)*
                $(state.$sfield = self.$sfield.materialize(&self.base.$sfield);)*
                $(state.$ofield = self.$ofield.materialize(&self.base.$ofield);)*
                $(state.$cfield = self.$cfield.get(&self.base.$cfield);)*
            }

            /// Consumes the overlay and exports only touched after-images,
            /// tombstones, order changes, and scalars.
            pub fn into_delta(self) -> StateDelta {
                StateDelta {
                    $($field: self.$field.into_delta(),)*
                    $($bfield: self.$bfield.into_delta(),)*
                    $($vfield: self.$vfield.into_delta(),)*
                    $($sfield: self.$sfield.into_delta(),)*
                    $($ofield: self.$ofield.into_delta(),)*
                    $($cfield: self.$cfield.into_delta(),)*
                }
            }

        }

        #[cfg(any(test, feature = "test-support"))]
        impl super::overlay::MaterializeStateDelta for StateDelta {
            fn materialize(&self, base: &State) -> State {
                let mut state = base.clone();
                $(state.$field = self.$field.materialize(&base.$field);)*
                $(state.$bfield = self.$bfield.materialize(&base.$bfield);)*
                $(state.$vfield = self.$vfield.materialize(&base.$vfield);)*
                $(state.$sfield = self.$sfield.materialize(&base.$sfield);)*
                $(state.$ofield = self.$ofield.materialize(&base.$ofield);)*
                $(state.$cfield = self.$cfield.get(&base.$cfield);)*
                state
            }
        }

        impl StateCollections for OverlayState<'_> {
            $(
                $(fn $get(&self, key: &$key) -> Option<&$value> { self.$field.get(key) })?
                $(fn $mut(&mut self, key: &$key) -> Option<&mut $value> { self.$field.get_mut(key, self.current_seq) })?
                $(fn $iter(&self) -> impl Iterator<Item = &$value> { self.$field.values() })?
                $(fn $entries(&self) -> impl Iterator<Item = (&$key, &$value)> { self.$field.iter() })?
                $(fn $insert(&mut self, key: $key, value: $value) -> Option<$value> { self.$field.insert(key, value, self.current_seq) })?
                $(fn $remove(&mut self, key: &$key) -> Option<$value> { self.$field.remove(key, self.current_seq) })?
                $(fn $remove_known(&mut self, key: &$key) { self.$field.remove_known(key, self.current_seq); })?
                $(fn $evict(&mut self, key: &$key) -> Option<$value> { self.$field.evict(key, self.current_seq) })?
                $(fn $entry(&mut self, key: $key) -> &mut $value where $value: Default { self.$field.entry(key, self.current_seq) })?
                $(fn $retain(&mut self, keep: impl FnMut(&$key, &$value) -> bool) { self.$field.retain(keep, self.current_seq); })?
                $(fn $update(&mut self, update: impl FnMut(&$key, &mut $value)) { self.$field.update(update, self.current_seq); })?
                $(fn $update_where(&mut self, filter: impl FnMut(&$key, &$value) -> bool, update: impl FnMut(&$key, &mut $value)) { self.$field.update_where(filter, update, self.current_seq); })?
            )*
            $(
                $(fn $bget(&self, key: &$bkey) -> Option<&$bvalue> { self.$bfield.get(key) })?
                $(fn $bmut(&mut self, key: &$bkey) -> Option<&mut $bvalue> { self.$bfield.get_mut(key, self.current_seq) })?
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
                $(fn $vget(&self, key: &$vkey) -> Option<&$vvalue> { self.$vfield.get(key) })?
                $(fn $vmut(&mut self, key: &$vkey) -> Option<&mut $vvalue> { self.$vfield.get_mut(key, self.current_seq) })?
                $(fn $viter(&self) -> impl Iterator<Item = &$vvalue> { self.$vfield.iter() })?
                $(fn $vpush(&mut self, value: $vvalue) { self.$vfield.push(value, self.current_seq); })?
                $(fn $vremove(&mut self, key: &$vkey) -> Option<$vvalue> { self.$vfield.remove(key, self.current_seq) })?
                $(fn $vretain(&mut self, keep: impl FnMut(&$vvalue) -> bool) { self.$vfield.retain(keep, self.current_seq); })?
                $(fn $vupdate_where(&mut self, filter: impl FnMut(&$vvalue) -> bool, update: impl FnMut(&mut $vvalue)) { self.$vfield.update_where(filter, update, self.current_seq); })?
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
            fn resident_run(&self, run: &Id) -> Option<&RunView> {
                self.runs.get_resident(run)
            }
            fn run_absent_without_removal(&self, run: &Id) -> bool {
                self.runs.is_untouched_absent(run)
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
        insert insert_model; remove remove_model; retain retain_models;
        update update_models; update_where update_models_where;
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
    map approval_exceptions : ApprovalExceptions, (Id, String) => super::ApprovalExceptionView {
        get stored_approval_exception; mut stored_approval_exception_mut;
        insert insert_approval_exception; remove remove_approval_exception;
        retain retain_approval_exceptions;
    };
    map labs_overrides : LabsOverrides, (neha::flags::LabsScope, Option<Id>, String) => super::LabsOverrideRecord {
        get stored_labs_override;
        insert insert_labs_override; remove remove_labs_override;
        retain retain_labs_overrides;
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
    map automation : Automation, Id => AutomationView {
        get automation_item; mut automation_item_mut;
        iter automation; entries automation_entries;
        insert insert_automation; remove remove_automation;
        retain retain_automations; update_where update_automation_where;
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
    map runs : Runs, Id => RunView {
        get run; mut run_mut; iter runs; entries runs_entries;
        insert insert_run; remove remove_run; remove_known remove_run_known; evict evict_run;
        retain retain_runs;
    };
    map questions : Questions, Id => super::QuestionView {
        get question; mut question_mut; iter questions; entries question_entries;
        insert insert_question; evict evict_question; retain retain_questions;
        update_where update_questions_where;
    };
    btree user_web_search : UserWebSearch, Id => neha::surface::StoredWebSearchConfig {
        get user_web_search; insert insert_user_web_search; remove remove_user_web_search;
    };
    btree boards : Boards, Id => super::BoardView {
        get board; mut board_mut; iter boards; entries board_entries;
        insert insert_board; remove remove_board;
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
        update_where mcps_update_where;
    };
    vec plugins : Plugins, Id => super::PluginView {
        get plugin; mut plugin_mut; iter plugins;
        push push_plugin; remove remove_plugin; retain retain_plugins;
    };
    vec vault : VaultEntries, Id => super::VaultView {
        get vault_entry; mut vault_entry_mut; iter vault;
        push push_vault_entry; remove remove_vault_entry; retain retain_vault;
    };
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
    set run_app_access : RunAppAccess, (Id, Id, String) {
        insert insert_run_app_access; retain retain_run_app_access;
    };
    set run_app_foreground : RunAppForeground, (Id, Id, String) {
        insert insert_run_app_foreground; retain retain_run_app_foreground;
    };
    set local_runs : LocalRuns, Id {
        contains local_run_contains; insert insert_local_run; remove remove_local_run;
        retain retain_local_runs;
    };
    set recovered_runs : RecoveredRuns, Id { insert insert_recovered_run; remove remove_recovered_run; };
    set startup_recovered_runs : StartupRecoveredRuns, Id {
        contains startup_recovered_run_contains;
        insert insert_startup_recovered_run;
        remove remove_startup_recovered_run;
    };
    set final_recovered_runs : FinalRecoveredRuns, Id { remove remove_final_recovered_run; };
    set handoff_runs : HandoffRuns, Id { contains handoff_run_contains; insert insert_handoff_run; remove remove_handoff_run; };
    set handoff_observed : HandoffObserved, Id { contains handoff_observed_contains; insert insert_handoff_observed; remove remove_handoff_observed; };
    set observation_required : ObservationRequired, Id { contains observation_required_contains; insert insert_observation_required; remove remove_observation_required; };
    set attended_runs : AttendedRuns, Id { contains attended_run_contains; insert insert_attended_run; remove remove_attended_run; };
    set prior_trace_taint_resolved : PriorTraceTaintResolved, Id {
        contains prior_trace_taint_resolved_contains;
        insert insert_prior_trace_taint_resolved;
        remove remove_prior_trace_taint_resolved;
    };
    set handed_off_runs : HandedOffRuns, Id { contains handed_off_run_contains; insert insert_handed_off_run; remove remove_handed_off_run; };
    set addressed_by_steer_runs : AddressedBySteerRuns, Id { contains addressed_by_steer_run_contains; insert insert_addressed_by_steer_run; remove remove_addressed_by_steer_run; };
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
    scalar vault_redaction_epoch : u64 { set set_vault_redaction_epoch; };
    scalar automations_paused : bool { set set_automations_paused; };
    scalar allow_personal_providers_setting : Option<bool> { set set_allow_personal_providers_setting; };
    scalar space_web_search : Option<neha::surface::StoredWebSearchConfig> { set set_space_web_search; };
    scalar desktop_quotas : Option<(u32, u32)> { set set_desktop_quotas; };
    scalar space_limits : Option<neha::config::SpaceLimitsOverride> { set set_space_limits; };
    scalar roster_seq : Option<Seq> { set set_roster_seq; };

}

impl StateAccess for State {
    fn begin_event(&mut self, _seq: Seq) {}
    fn commit_event(&mut self) {}
    fn rollback_event(&mut self) {}
}

impl StateAccess for OverlayState<'_> {
    fn begin_event(&mut self, seq: Seq) {
        if self.event_checkpoints {
            #[cfg(test)]
            super::overlay::probes::record_checkpoint();
            self.checkpoint = Some(Box::new(self.clone()));
        }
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
