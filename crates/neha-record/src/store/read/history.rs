//! Conversation history snapshots, Automation occurrence reads, and
//! the test hook that pauses one history snapshot.

use std::collections::HashMap;
#[cfg(any(test, feature = "test-support"))]
use std::sync::{Arc, LazyLock, Mutex};

#[cfg(any(test, feature = "test-support"))]
use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::record::RunOrigin;
use neha::seq::Seq;
use neha::time::Timestamp;

use crate::state::{CompactionView, FileView, HistoryKey, MessageView, RunView, State};

/// Returns the highest User-Message sequence a queued Run may read from
/// conversation history, or `None` when the Run reads up to `cutoff`.
///
/// Unattended wake origins (`ProcessEvent`, `Automation`, `SubagentDelivery`)
/// must not hijack a User Message queued after them—which already has its own
/// attended `RunOrigin::User` Run waiting behind them—while still seeing prior
/// Bot replies up to `cutoff` (`run.started`).
#[must_use]
pub const fn user_message_cutoff_for_run(origin: RunOrigin, run_seq: Seq) -> Option<Seq> {
    match origin {
        RunOrigin::User | RunOrigin::BoardTask | RunOrigin::Subagent => None,
        RunOrigin::ProcessEvent | RunOrigin::Automation | RunOrigin::SubagentDelivery => {
            Some(run_seq)
        }
    }
}

/// The Conversation scope and cursors one prompt or recovery history read uses.
#[derive(Clone, Debug)]
pub struct HistoryRequest {
    pub run: Id,
    pub chat: Id,
    pub thread: Option<Id>,
    pub group: bool,
    pub bot: Id,
    pub acting: Id,
    pub after: Seq,
    pub cutoff: Seq,
    pub run_seq: Seq,
    pub subagent: Option<Id>,
    /// Consumed steer Messages may be newer than the Run's start cursor.
    pub message_ids: Vec<Id>,
    /// Consumed deliveries name child Runs outside the current Run's row.
    pub run_ids: Vec<Id>,
    /// Recovery may replay a Subagent list or stop over the whole Thread.
    pub include_subagent_catalog: bool,
}

/// The Thread and cursor window a Bot-reply check reads.
///
/// It answers whether any Bot wrote a Message in this Thread after `after` and
/// at or before `upto`. The check reads the append-only cursor log, so a
/// repeated Message ID still counts every time a Bot wrote it, even when a
/// later human write is the row `messages` keeps.
#[derive(Clone, Debug)]
pub struct BotReplyQuery {
    pub chat: Id,
    pub thread: Option<Id>,
    /// Only Bot writes after this cursor count.
    pub after: Seq,
    /// Only Bot writes at or before this cursor count.
    pub upto: Seq,
}

/// The Thread whose automatic-handoff budget one Bot send checks.
#[derive(Clone, Debug)]
pub struct HandoffBudgetRequest {
    pub chat: Id,
    pub thread: Option<Id>,
}

/// The Hot Run identity one projected Watcher baseline lookup compares against.
#[derive(Clone, Debug)]
pub struct AutomationBaselineRequest {
    pub work: Id,
    pub current_run: Id,
    pub command: Option<String>,
    pub interval: Option<u64>,
    pub generation: Option<u64>,
    pub manual: bool,
    pub scheduled_at: Timestamp,
    pub seq: Seq,
}

impl AutomationBaselineRequest {
    pub fn for_run(work: Id, run: &RunView) -> Option<Self> {
        Some(Self {
            work,
            current_run: run.id,
            command: run.automation_command.clone(),
            interval: run.automation_interval,
            generation: run.automation_generation,
            manual: run.automation_manual,
            scheduled_at: run.automation_scheduled_at?,
            seq: run.seq,
        })
    }

    pub fn comparable_identity(&self) -> Option<(&str, i64, i64)> {
        Some((
            self.command.as_deref()?,
            i64::try_from(self.interval?).ok()?,
            i64::try_from(self.generation?).ok()?,
        ))
    }
}

impl HistoryRequest {
    /// Captures the read scope from the active Run and its recorded replies.
    pub fn for_run(run: &RunView, state: &State) -> Self {
        // Scope SQL history to the Run's Thread on Boards and Groups alike.
        let group = crate::state::StateAccess::is_threaded_container(state, run.chat);
        let thread = state.run_thread_id(run);
        let replies = state.run_replies(run.id);
        let mut message_ids: Vec<Id> = replies
            .iter()
            .flat_map(|reply| reply.consumed_steers.iter().copied())
            .collect();
        for question in state.questions.values() {
            if question.run == run.id
                && let Some(answer) = question.answer
                && !message_ids.contains(&answer)
            {
                message_ids.push(answer);
            }
        }
        Self {
            run: run.id,
            chat: run.chat,
            thread,
            group,
            bot: run.bot,
            acting: run.acting,
            after: Seq::ZERO,
            cutoff: run.started.unwrap_or(run.seq),
            run_seq: run.seq,
            subagent: run.subagent,
            message_ids,
            run_ids: replies
                .iter()
                .flat_map(|reply| reply.consumed_deliveries.iter().copied())
                .collect(),
            include_subagent_catalog: run.subagent.is_none()
                && replies.iter().any(|reply| {
                    reply
                        .calls
                        .iter()
                        .any(|call| call.server.is_none() && neha::tool::is_subagent(&call.tool))
                }),
        }
    }

    /// Captures the read scope for a background compaction after a Run
    /// completed.
    ///
    /// The snapshot freezes at `completion_seq`, the last event the completed
    /// Run wrote, so it includes the Run's final reply and excludes every
    /// Message written after it. The Run row is read from the store by the
    /// request's `run` identifier instead of the live hot state, so a
    /// background task can load the snapshot after the Run left memory. No
    /// steers or deliveries are named: the compaction reads the Chat history
    /// those Messages already belong to.
    #[must_use]
    pub fn for_post_run_compaction(
        run: Id,
        chat: Id,
        thread: Option<Id>,
        group: bool,
        bot: Id,
        acting: Id,
        completion_seq: Seq,
    ) -> Self {
        Self {
            run,
            chat,
            thread,
            group,
            bot,
            acting,
            after: Seq::ZERO,
            cutoff: completion_seq,
            run_seq: completion_seq,
            subagent: None,
            message_ids: Vec::new(),
            run_ids: Vec::new(),
            include_subagent_catalog: false,
        }
    }
}

/// Every projected row one prompt or recovery plan reads, from one transaction.
#[derive(Clone, Debug)]
pub struct HistorySnapshot {
    pub run: Id,
    pub chat: Id,
    pub group: bool,
    pub bot: Id,
    pub acting: Id,
    pub cutoff: Seq,
    /// The snapshot's Messages come from `messages` (which carries
    /// `bot_id` and thread metadata in one row per Message).
    pub messages: Vec<MessageView>,
    pub files: HashMap<HistoryKey, FileView>,
    pub compactions: Vec<CompactionView>,
    pub runs: HashMap<Id, RunView>,
    /// The steer Messages this Run consumed, which carry their own app state
    /// into the request that consumed them.
    pub consumed_messages: Vec<Id>,
}

impl HistorySnapshot {
    pub fn run(&self, run: Id) -> Option<&RunView> {
        self.runs.get(&run)
    }

    pub fn message(&self, message: Id) -> Option<&MessageView> {
        self.messages.iter().find(|view| view.id == message)
    }

    /// Returns the User-Message sequence limit for this snapshot's Run, when
    /// newer queued User Messages must be left for their own attended Run.
    #[must_use]
    pub fn user_message_cutoff(&self) -> Option<Seq> {
        let run = self.run(self.run)?;
        user_message_cutoff_for_run(run.origin, run.seq)
    }

    /// Returns the File rows of every attachment this Message carries.
    #[must_use]
    pub fn file_views<'a>(&'a self, message: &MessageView) -> Vec<&'a FileView> {
        message
            .file_ids()
            .into_iter()
            .filter_map(|file| self.files.get(&(file, message.chat)))
            .collect()
    }

    /// Renders one Message with its File rows from this same snapshot.
    pub fn model_text(&self, message: &MessageView) -> String {
        crate::state::chats::format_message_for_model(message, self.file_views(message))
    }
}

impl HistorySnapshot {
    /// Builds the same bundle from a complete replay projection for synchronous
    /// unit-test fixtures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_state(request: HistoryRequest, state: &crate::state::ReplayState) -> Self {
        Self::from_state_with_compactions(request, state, Vec::new())
    }

    /// Builds the same bundle from a replay projection and cold Compact
    /// boundaries for synchronous unit-test fixtures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_state_with_compactions(
        request: HistoryRequest,
        state: &crate::state::ReplayState,
        compactions: Vec<CompactionView>,
    ) -> Self {
        let hot = state.hot();
        let cold = state.cold();
        let current_run = hot.runs.get(&request.run);
        let user_message_cutoff =
            current_run.and_then(|run| user_message_cutoff_for_run(run.origin, run.seq));
        let anchor_message = current_run.map(|run| run.message);
        let message_matches = |message: &MessageView| {
            let in_window = message.seq > request.after && message.seq <= request.cutoff;
            let allowed_user = user_message_cutoff.is_none_or(|limit| {
                message.seq <= limit || !matches!(message.author, neha::record::Author::User(_))
            });
            message.chat == request.chat
                && (!request.group || message.thread_id == request.thread)
                && ((in_window && allowed_user)
                    || anchor_message == Some(message.id)
                    || request.message_ids.contains(&message.id))
        };
        let mut messages: Vec<_> = cold
            .message_values()
            .into_iter()
            .filter(|message| message_matches(message))
            .cloned()
            .collect();
        messages.sort_by_key(|message| message.seq);
        let files = messages
            .iter()
            .flat_map(MessageView::file_ids)
            .filter_map(|file| cold.file_value(request.chat, file))
            .map(|file| ((file.id, file.chat), file.clone()))
            .collect();
        let compactions = compactions
            .into_iter()
            .filter(|view| {
                view.chat == request.chat
                    && view.bot == request.bot
                    && view.thread == request.thread
                    && view.up_to_seq < request.cutoff
            })
            .collect();
        let mut runs = HashMap::new();
        if let Some(run) = hot.runs.get(&request.run) {
            runs.insert(run.id, run.clone());
        }
        for id in &request.run_ids {
            if let Some(run) = hot.runs.get(id) {
                runs.insert(run.id, run.clone());
            }
        }
        for run in hot.runs.values() {
            let prior = request.subagent.is_some()
                && run.subagent == request.subagent
                && run.chat == request.chat
                && run.bot == request.bot
                && run.acting == request.acting
                && run.seq < request.run_seq;
            let catalog = request.include_subagent_catalog
                && run.subagent.is_some()
                && run.chat == request.chat
                && run.bot == request.bot
                && run.acting == request.acting
                && hot.run_thread_id(run) == request.thread;
            if prior || catalog {
                runs.insert(run.id, run.clone());
            }
        }
        Self {
            run: request.run,
            chat: request.chat,
            group: request.group,
            bot: request.bot,
            acting: request.acting,
            cutoff: request.cutoff,
            messages,
            files,
            compactions,
            runs,
            consumed_messages: request.message_ids,
        }
    }
}

/// Bounded projection inputs needed to rebuild [`crate::state::WakeupState`]
/// alongside an entities-hydrated Hot [`crate::state::State`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WakeupHydrationRequest {
    /// Active non-done Automation IDs paired with their `effective_next_due`
    /// anchor (`None` for paused recurring works whose firing history must stay
    /// unbounded so resume preserves future occurrences).
    pub works: Vec<(Id, Option<Timestamp>)>,
}

impl WakeupHydrationRequest {
    /// Computes the exact bounded projection reads needed to hydrate
    /// `WakeupState` from a Hot-only `State`.
    pub fn from_hot_state(state: &crate::state::State) -> Self {
        let mut works: Vec<(Id, Option<Timestamp>)> = state
            .automation
            .iter()
            .filter_map(|(id, work)| {
                (!work.done).then_some((*id, crate::state::wakeup::effective_next_due(work)))
            })
            .collect();
        works.sort_by_key(|(id, _)| *id);
        works.dedup_by_key(|(id, _)| *id);
        Self { works }
    }
}

/// Point-read steer Messages and their Conversation-scoped File rows.
#[derive(Clone, Debug, Default)]
pub struct SteerMessages {
    pub messages: HashMap<Id, MessageView>,
    pub files: HashMap<Id, FileView>,
}

impl SteerMessages {
    /// Returns the File rows of every attachment the Message carries.
    #[must_use]
    pub fn file_views<'a>(&'a self, message: &MessageView) -> Vec<&'a FileView> {
        message
            .file_ids()
            .into_iter()
            .filter_map(|file| self.files.get(&file))
            .collect()
    }

    /// Renders one steer Message with its File rows from this snapshot.
    pub fn model_text(&self, message: &MessageView) -> String {
        crate::state::chats::format_message_for_model(message, self.file_views(message))
    }
}

/// The projected firing and/or quiet check for one Automation occurrence.
#[derive(Clone, Debug, Default)]
pub struct AutomationOccurrence {
    /// The recorded firing row from `automation_firings`, if any.
    pub firing: Option<crate::state::AutomationFireView>,
    /// The earliest quiet check Run for `(work, scheduled_at)`, if any.
    pub check_run: Option<Id>,
}

/// A test-only pause after the Message query of one history snapshot.
#[cfg(any(test, feature = "test-support"))]
pub trait HistorySnapshotHook: Send + Sync {
    fn after_messages(&self) -> BoxFuture<'static, ()>;
}

#[cfg(any(test, feature = "test-support"))]
static HISTORY_SNAPSHOT_HOOKS: LazyLock<Mutex<HashMap<Id, Arc<dyn HistorySnapshotHook>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(any(test, feature = "test-support"))]
pub fn set_history_snapshot_hook_for_test(run: Id, hook: Arc<dyn HistorySnapshotHook>) {
    HISTORY_SNAPSHOT_HOOKS
        .lock()
        .expect("history snapshot hooks")
        .insert(run, hook);
}

#[cfg(any(test, feature = "test-support"))]
pub fn clear_history_snapshot_hook_for_test(run: Id) {
    HISTORY_SNAPSHOT_HOOKS
        .lock()
        .expect("history snapshot hooks")
        .remove(&run);
}

#[cfg(any(test, feature = "test-support"))]
pub async fn run_history_snapshot_hook(run: Id) {
    let hook = HISTORY_SNAPSHOT_HOOKS
        .lock()
        .expect("history snapshot hooks")
        .get(&run)
        .cloned();
    if let Some(hook) = hook {
        hook.after_messages().await;
    }
}

/// The writer kind one history search may name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryAuthor {
    /// A User.
    User,
    /// A Bot.
    Bot,
}

impl HistoryAuthor {
    /// The serialized `Author` tag this kind matches in the projection.
    pub const fn tag(self) -> &'static str {
        match self {
            Self::User => "\"kind\":\"user\"",
            Self::Bot => "\"kind\":\"bot\"",
        }
    }
}

/// One literal word search in one Conversation's history.
#[derive(Clone, Debug)]
pub struct HistorySearchRequest {
    pub chat: Id,
    /// The words every match must hold, folded the one search way.
    pub terms: Vec<String>,
    pub thread: Option<Id>,
    pub author: Option<HistoryAuthor>,
    pub since: Option<Timestamp>,
    pub until: Option<Timestamp>,
    pub before_seq: Option<Seq>,
    /// The Run's start cursor: no Message after it is read.
    pub max_seq: Seq,
    /// The candidate cap, including the extra row used to report `more`.
    pub limit: usize,
}

/// One contiguous window of one Conversation's history.
#[derive(Clone, Debug)]
pub struct HistoryWindowRequest {
    pub chat: Id,
    pub thread: Option<Id>,
    pub around_seq: Option<Seq>,
    pub after_seq: Option<Seq>,
    pub before_seq: Option<Seq>,
    /// The Run's start cursor: no Message after it is read.
    pub max_seq: Seq,
    pub limit: usize,
}
