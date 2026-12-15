//! Backend-neutral projection reads and their row-to-domain decoding.
//!
//! SQL backends return the authoritative projection rows. Commands apply the
//! current Hot ACL after this snapshot read and recheck resource presence before
//! answering, so a deletion that won the race fails closed.

use std::collections::{HashMap, HashSet};
#[cfg(any(test, feature = "test-support"))]
use std::sync::{Arc, LazyLock, Mutex};

#[cfg(any(test, feature = "test-support"))]
use futures_util::future::BoxFuture;
use neha::id::Id;
#[cfg(test)]
use neha::record::EventDraft;
use neha::record::{Author, Event, EventKind, RunOrigin, RunStatus, StandingOutcome};
use neha::seq::Seq;
use neha::surface::{PageSummary, PageView};
use neha::time::Timestamp;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::db::DbRow;
use crate::entities::{ActionDto, ENTITY_DTO_VERSION, EntityKindName, StepDto};
use crate::projection::{
    ActionRow, CompactionRow, FileRow, MessageRow, PageRow, RunRow, TaskRow, ThreadRow,
};
use crate::state::{
    ActionView, BotUsage, ChatStatus, CompactionView, FileView, HistoryKey, MessageView, RunView,
    StandingWorkFireView, State, StepView, TaskView, ThreadView,
};
use neha::usage::Usage;

use super::{StoreError, StoredRunMetadata, thinking_level_from_text};

/// A Bot's projected Library rows before the caller's Hot ACL is applied.
#[derive(Clone, Debug)]
pub struct PageLibraryRows {
    /// The Bot whose Library was read.
    pub bot: Id,
    /// The Pages, ordered by update time then identifier.
    pub pages: Vec<PageView>,
    /// The Files the Bot delivered, in record order.
    pub files: Vec<FileView>,
}

/// One Thread row and the Run status projected beside it.
#[derive(Clone, Debug)]
pub struct ThreadSnapshot {
    /// The Thread's client-facing fields.
    pub thread: ThreadView,
    /// The status derived from the Thread's projected Runs.
    pub status: ChatStatus,
}

/// The Conversation scope and cursors one prompt or recovery history read uses.
#[derive(Clone, Debug)]
pub(crate) struct HistoryRequest {
    pub(crate) run: Id,
    pub(crate) chat: Id,
    pub(crate) thread: Option<Id>,
    pub(crate) group: bool,
    pub(crate) bot: Id,
    pub(crate) acting: Id,
    pub(crate) after: Seq,
    pub(crate) cutoff: Seq,
    pub(crate) run_seq: Seq,
    pub(crate) subagent: Option<Id>,
    /// Consumed steer Messages may be newer than the Run's start cursor.
    pub(crate) message_ids: Vec<Id>,
    /// Consumed deliveries name child Runs outside the current Run's row.
    pub(crate) run_ids: Vec<Id>,
    /// Recovery may replay a Subagent list or stop over the whole Thread.
    pub(crate) include_subagent_catalog: bool,
}

/// The Thread and cursor window a Bot-reply check reads.
///
/// It answers whether any Bot wrote a Message in this Thread after `after` and
/// at or before `upto`. The check reads the append-only cursor log, so a
/// repeated Message ID still counts every time a Bot wrote it, even when a
/// later human write is the row `proj_messages` keeps.
#[derive(Clone, Debug)]
pub(crate) struct BotReplyQuery {
    pub(crate) chat: Id,
    pub(crate) thread: Option<Id>,
    /// Only Bot writes after this cursor count.
    pub(crate) after: Seq,
    /// Only Bot writes at or before this cursor count.
    pub(crate) upto: Seq,
}

/// The Thread whose automatic-handoff budget one Bot send checks.
#[derive(Clone, Debug)]
pub(crate) struct HandoffBudgetRequest {
    pub(crate) chat: Id,
    pub(crate) thread: Option<Id>,
}

/// The Hot Run identity one projected Watcher baseline lookup compares against.
#[derive(Clone, Debug)]
pub(crate) struct StandingBaselineRequest {
    pub(crate) work: Id,
    pub(crate) current_run: Id,
    pub(crate) command: Option<String>,
    pub(crate) interval: Option<u64>,
    pub(crate) generation: Option<u64>,
    pub(crate) manual: bool,
    pub(crate) scheduled_at: Timestamp,
    pub(crate) seq: Seq,
}

impl StandingBaselineRequest {
    pub(crate) fn for_run(work: Id, run: &RunView) -> Option<Self> {
        Some(Self {
            work,
            current_run: run.id,
            command: run.standing_command.clone(),
            interval: run.standing_interval,
            generation: run.standing_generation,
            manual: run.standing_manual,
            scheduled_at: run.standing_scheduled_at?,
            seq: run.seq,
        })
    }

    pub(crate) fn comparable_identity(&self) -> Option<(&str, i64, i64)> {
        Some((
            self.command.as_deref()?,
            i64::try_from(self.interval?).ok()?,
            i64::try_from(self.generation?).ok()?,
        ))
    }
}

impl HistoryRequest {
    /// Captures the read scope from the active Run and its recorded replies.
    pub(crate) fn for_run(run: &RunView, state: &State) -> Self {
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
}

/// Every projected row one prompt or recovery plan reads, from one transaction.
#[derive(Clone, Debug)]
pub(crate) struct HistorySnapshot {
    pub(crate) run: Id,
    pub(crate) chat: Id,
    pub(crate) group: bool,
    pub(crate) bot: Id,
    pub(crate) acting: Id,
    pub(crate) cutoff: Seq,
    /// The snapshot's Messages still come from the last-wins `proj_messages`
    /// rows. Only the bounded compaction and handoff readers read the
    /// append-only `proj_message_cursors` rows for a repeated ID's earlier
    /// cursors: a full prompt snapshot would have to carry every Message
    /// column once per cursor, so it keeps its single-row projection.
    pub(crate) messages: Vec<MessageView>,
    pub(crate) files: HashMap<HistoryKey, FileView>,
    pub(crate) compactions: Vec<CompactionView>,
    pub(crate) runs: HashMap<Id, RunView>,
    /// The steer Messages this Run consumed, which carry their own app state
    /// into the request that consumed them.
    pub(crate) consumed_messages: Vec<Id>,
}

impl HistorySnapshot {
    pub(crate) fn run(&self, run: Id) -> Option<&RunView> {
        self.runs.get(&run)
    }

    pub(crate) fn message(&self, message: Id) -> Option<&MessageView> {
        self.messages.iter().find(|view| view.id == message)
    }

    /// Renders one Message with the File row from this same snapshot.
    pub(crate) fn model_text(&self, message: &MessageView) -> String {
        let file = message
            .file
            .and_then(|file| self.files.get(&(file, message.chat)));
        message_model_text(message, file)
    }
}

/// Renders one Message as the Model reads it, with its File line when present.
pub(crate) fn message_model_text(message: &MessageView, file: Option<&FileView>) -> String {
    let Some(file) = file else {
        return message.text.clone();
    };
    let line = format!(
        "[File id={} name={:?} type={} size={}]",
        file.id, file.name, file.media_type, file.size
    );
    if message.text.trim().is_empty() {
        line
    } else {
        format!("{}\n\n{line}", message.text)
    }
}

impl HistorySnapshot {
    /// Builds the same bundle from Hot state for synchronous unit-test fixtures.
    #[cfg(test)]
    pub(crate) fn from_state(request: HistoryRequest, state: &State) -> Self {
        let message_matches = |message: &MessageView| {
            message.chat == request.chat
                && (!request.group || message.thread_id == request.thread)
                && (message.seq > request.after && message.seq <= request.cutoff
                    || request.message_ids.contains(&message.id))
        };
        let mut messages: Vec<_> = state
            .messages
            .iter()
            .filter(|message| message_matches(message))
            .cloned()
            .collect();
        messages.sort_by_key(|message| message.seq);
        let files = messages
            .iter()
            .filter_map(|message| message.file)
            .filter_map(|file| state.files.get_keyed(&(file, request.chat)))
            .map(|file| ((file.id, file.chat), file.clone()))
            .collect();
        let compactions = state
            .compactions
            .values()
            .filter(|view| {
                view.chat == request.chat
                    && view.bot == request.bot
                    && view.thread == request.thread
                    && view.up_to_seq < request.cutoff
            })
            .cloned()
            .collect();
        let mut runs = HashMap::new();
        if let Some(run) = state.runs.get(&request.run) {
            runs.insert(run.id, run.clone());
        }
        for id in &request.run_ids {
            if let Some(run) = state.runs.get(id) {
                runs.insert(run.id, run.clone());
            }
        }
        for run in state.runs.values() {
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
                && state.run_thread_id(run) == request.thread;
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
pub(crate) struct WakeupHydrationRequest {
    /// Active non-done Standing Work IDs whose firing history may affect
    /// `WakeupState`.
    pub(crate) work_ids: Vec<Id>,
}

impl WakeupHydrationRequest {
    /// Computes the exact bounded projection reads needed to hydrate
    /// `WakeupState` from a Hot-only `State`.
    pub(crate) fn from_hot_state(state: &crate::state::State) -> Self {
        let work_ids = state
            .standing_work
            .iter()
            .filter_map(|(id, work)| (!work.done).then_some(*id))
            .collect();
        Self {
            work_ids: sorted_unique_ids(work_ids),
        }
    }
}

pub(crate) use crate::state::wakeup::{WakeupHydration, WakeupQuietRun};
/// Point-read steer Messages and their Conversation-scoped File rows.
#[derive(Clone, Debug, Default)]
pub(crate) struct SteerMessages {
    pub(crate) messages: HashMap<Id, MessageView>,
    pub(crate) files: HashMap<Id, FileView>,
}

impl SteerMessages {
    /// Renders one steer Message with its File row from this snapshot.
    pub(crate) fn model_text(&self, message: &MessageView) -> String {
        let file = message.file.and_then(|file| self.files.get(&file));
        message_model_text(message, file)
    }
}

/// The projected firing and/or quiet check for one Standing Work occurrence.
#[derive(Clone, Debug, Default)]
pub(crate) struct StandingOccurrence {
    /// The recorded firing row from `proj_standing_firings`, if any.
    pub(crate) firing: Option<crate::state::StandingWorkFireView>,
    /// The earliest quiet check Run for `(work, scheduled_at)`, if any.
    pub(crate) check_run: Option<Id>,
}

impl super::StoreReader {
    /// Reports whether a Bot wrote in this Thread after the prior summary.
    pub(crate) async fn bot_replied_since(&self, query: BotReplyQuery) -> Result<bool, StoreError> {
        self.backend
            .projection_read(ReadRequest::BotReplied(query))
            .await?
            .bot_replied_since()
    }

    /// Counts the automatic handoffs since the Thread's latest human Message.
    pub(crate) async fn handoff_count(
        &self,
        request: HandoffBudgetRequest,
    ) -> Result<u64, StoreError> {
        self.backend
            .projection_read(ReadRequest::HandoffCount(request))
            .await?
            .handoff_count()
    }

    /// Reads one Standing Work's projected firings, newest first.
    ///
    /// `None` means at least one legacy row has no record sequence, so the
    /// caller must use Hot history rather than mix unknown and known ordering.
    pub(crate) async fn standing_history(
        &self,
        work: Id,
        limit: usize,
    ) -> Result<Option<Vec<StandingWorkFireView>>, StoreError> {
        self.backend
            .projection_read(ReadRequest::StandingHistory { work, limit })
            .await?
            .standing_history()
    }

    /// Reads every projected row one prompt or recovery history needs in a
    /// single repeatable-read transaction.
    pub(crate) async fn history_snapshot(
        &self,
        request: HistoryRequest,
    ) -> Result<HistorySnapshot, StoreError> {
        self.backend
            .projection_read(ReadRequest::HistorySnapshot(request))
            .await?
            .history_snapshot()
    }

    /// Searches one Conversation's history for Messages that hold every word.
    pub(crate) async fn search_conversation_history(
        &self,
        request: HistorySearchRequest,
    ) -> Result<Vec<MessageView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::SearchConversationHistory(request))
            .await?
            .messages()
    }

    /// Reads one contiguous window of one Conversation's history.
    pub(crate) async fn read_conversation_window(
        &self,
        request: HistoryWindowRequest,
    ) -> Result<Vec<MessageView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::ReadConversationWindow(request))
            .await?
            .messages()
    }

    /// Reads every Group Thread's activity at or before one cursor.
    pub(crate) async fn group_thread_activity(
        &self,
        request: ThreadActivityRequest,
    ) -> Result<Vec<ThreadActivity>, StoreError> {
        self.backend
            .projection_read(ReadRequest::GroupThreadActivity(request))
            .await?
            .thread_activity()
    }

    /// Reads the finished, unread Subagent Runs one runtime scope still owns.
    pub(crate) async fn pending_deliveries(
        &self,
        query: PendingDeliveryQuery,
    ) -> Result<Vec<RunView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::PendingDeliveries(query))
            .await?
            .pending_deliveries()
    }

    /// Reads one execution lane's earliest queued Run and working state.
    pub(crate) async fn lane_runs(&self, query: LaneRunQuery) -> Result<LaneRuns, StoreError> {
        self.backend
            .projection_read(ReadRequest::LaneRuns(query))
            .await?
            .lane_runs()
    }

    /// Reads the active Subagent Runs of one Bot from the partial Subagent index.
    pub(crate) async fn active_subagent_runs(
        &self,
        bot: Id,
    ) -> Result<Vec<ActiveSubagentRun>, StoreError> {
        self.backend
            .projection_read(ReadRequest::ActiveSubagentRuns { bot })
            .await?
            .active_subagent_runs()
    }

    /// Reads the Runs and cursors one finished Subagent's delivery decides with.
    pub(crate) async fn delivery_context(
        &self,
        query: DeliveryContextQuery,
    ) -> Result<DeliveryContext, StoreError> {
        self.backend
            .projection_read(ReadRequest::DeliveryContext(query))
            .await?
            .delivery_context()
    }

    /// Reads the place a queued Run holds in its Bot's queue.
    pub(crate) async fn queue_place(&self, query: QueuePlaceQuery) -> Result<u32, StoreError> {
        self.backend
            .projection_read(ReadRequest::QueuePlace(query))
            .await?
            .queue_place()
    }

    /// Reads the Board Task currently bound to `run`, if any.
    ///
    /// The commit reactor reads Hot state for the same answer, so only recovery
    /// tests still ask the projection; the read stays part of the projection
    /// contract both backends implement.
    #[allow(dead_code)]
    pub(crate) async fn active_task_for_run(&self, run: Id) -> Result<Option<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::ActiveTaskForRun { run })
            .await?
            .active_task_for_run()
    }

    /// Point-reads steer Messages and their Conversation-scoped File rows.
    pub(crate) async fn steer_messages(
        &self,
        chat: Id,
        message_ids: Vec<Id>,
    ) -> Result<SteerMessages, StoreError> {
        if message_ids.is_empty() {
            return Ok(SteerMessages::default());
        }
        self.backend
            .projection_read(ReadRequest::SteerMessages { chat, message_ids })
            .await?
            .steer_messages()
    }

    /// Reads active (`queued`, `running`, `waiting`) Standing Work Run IDs,
    /// optionally scoped to one Standing Work, in `seq ASC` order.
    pub(crate) async fn standing_active_runs(
        &self,
        work: Option<Id>,
    ) -> Result<Vec<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::StandingActiveRuns { work })
            .await?
            .standing_active_runs()
    }

    /// Point-reads the firing and/or quiet check Run for one Standing Work
    /// occurrence `(work, scheduled_at)`.
    pub(crate) async fn standing_occurrence(
        &self,
        work: Id,
        scheduled_at: Timestamp,
    ) -> Result<StandingOccurrence, StoreError> {
        self.backend
            .projection_read(ReadRequest::StandingOccurrence { work, scheduled_at })
            .await?
            .standing_occurrence()
    }

    /// Reads the handled (fired or quiet-checked) occurrence instants of one
    /// Standing Work in `[from, until]` (inclusive).
    pub(crate) async fn standing_handled_occurrences(
        &self,
        work: Id,
        from: Timestamp,
        until: Option<Timestamp>,
    ) -> Result<std::collections::BTreeSet<Timestamp>, StoreError> {
        self.backend
            .projection_read(ReadRequest::StandingHandledOccurrences { work, from, until })
            .await?
            .standing_handled_occurrences()
    }

    /// Reads terminal quiet check Runs whose `(work, scheduled_at)` has no
    /// firing row in `proj_standing_firings`, in `seq ASC` order.
    pub(crate) async fn standing_unfired_checks(&self) -> Result<Vec<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::StandingUnfiredChecks)
            .await?
            .standing_unfired_checks()
    }

    /// Reads the bounded projection rows needed to rebuild `WakeupState` from
    /// an entities-hydrated Hot `State`.
    pub(crate) async fn wakeup_hydration(
        &self,
        request: WakeupHydrationRequest,
    ) -> Result<WakeupHydration, StoreError> {
        self.backend
            .projection_read(ReadRequest::WakeupHydration(request))
            .await?
            .wakeup_hydration()
    }

    /// Reads one Group Thread by identifier, optionally constrained to `group`.
    pub(crate) async fn thread(
        &self,
        group: Option<Id>,
        thread: Id,
    ) -> Result<Option<ThreadView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::Thread { group, thread })
            .await?
            .thread()
    }

    /// Point-reads File views belonging to `chat` from `proj_file_scopes`.
    pub(crate) async fn files_in_scope(
        &self,
        chat: Id,
        file_ids: Vec<Id>,
    ) -> Result<HashMap<Id, FileView>, StoreError> {
        if file_ids.is_empty() {
            return Ok(HashMap::new());
        }
        self.backend
            .projection_read(ReadRequest::FilesInScope { chat, file_ids })
            .await?
            .files_in_scope()
    }

    /// Reads the latest compaction boundary for `(chat, thread, bot)`.
    pub(crate) async fn compaction(
        &self,
        chat: Id,
        thread: Option<Id>,
        bot: Id,
    ) -> Result<Option<CompactionView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::Compaction { chat, thread, bot })
            .await?
            .compaction()
    }

    /// Reads all Questions in a Conversation from `proj_questions`, oldest first.
    pub(crate) async fn questions_in(
        &self,
        chat: Id,
    ) -> Result<Vec<crate::state::QuestionView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::Questions { chat })
            .await?
            .questions()
    }

    /// Reads one Question by identifier from `proj_questions`.
    pub(crate) async fn question_by_id(
        &self,
        question: Id,
    ) -> Result<Option<crate::state::QuestionView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::Question { question })
            .await?
            .question()
    }

    /// Reads one Approval by identifier from `proj_approvals`.
    pub(crate) async fn approval_by_id(
        &self,
        approval: Id,
    ) -> Result<Option<crate::state::ApprovalView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::Approval { approval })
            .await?
            .approval()
    }

    /// Reads the Conversations where `bot` authored a Message/File or appeared
    /// on a handoff path, so Bot deletion tombstones do not scan Hot history.
    pub(crate) async fn bot_affected_groups(&self, bot: Id) -> Result<Vec<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::BotAffectedGroups { bot })
            .await?
            .bot_affected_groups()
    }

    /// Reads the Task identifiers a finishing Run owns and readies.
    #[allow(dead_code)]
    pub(crate) async fn completion_task_ids(
        &self,
        run: Id,
    ) -> Result<CompletionTaskIds, StoreError> {
        self.backend
            .projection_read(ReadRequest::CompletionTasks { run })
            .await?
            .completion_tasks()
    }

    /// Reads the pending Question identifiers of one Conversation.
    pub(crate) async fn pending_question_ids(&self, chat: Id) -> Result<Vec<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::PendingQuestionIds { chat })
            .await?
            .pending_question_ids()
    }

    /// Reads how many Runs of one Bot hold its queue or work.
    pub(crate) async fn active_run_count(&self, bot: Id) -> Result<u64, StoreError> {
        self.backend
            .projection_read(ReadRequest::ActiveRunCount { bot })
            .await?
            .active_run_count()
    }
}

/// A test-only pause after the Message query of one history snapshot.
#[cfg(any(test, feature = "test-support"))]
pub(crate) trait HistorySnapshotHook: Send + Sync {
    fn after_messages(&self) -> BoxFuture<'static, ()>;
}

#[cfg(any(test, feature = "test-support"))]
static HISTORY_SNAPSHOT_HOOKS: LazyLock<Mutex<HashMap<Id, Arc<dyn HistorySnapshotHook>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(test)]
pub(crate) fn set_history_snapshot_hook_for_test(run: Id, hook: Arc<dyn HistorySnapshotHook>) {
    HISTORY_SNAPSHOT_HOOKS
        .lock()
        .expect("history snapshot hooks")
        .insert(run, hook);
}

#[cfg(test)]
pub(crate) fn clear_history_snapshot_hook_for_test(run: Id) {
    HISTORY_SNAPSHOT_HOOKS
        .lock()
        .expect("history snapshot hooks")
        .remove(&run);
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) async fn run_history_snapshot_hook(run: Id) {
    let hook = HISTORY_SNAPSHOT_HOOKS
        .lock()
        .expect("history snapshot hooks")
        .get(&run)
        .cloned();
    if let Some(hook) = hook {
        hook.after_messages().await;
    }
}

/// One File search candidate and the first Message that carried it.
#[derive(Clone, Debug)]
pub struct FileSearchMatch {
    /// The matching File.
    pub file: FileView,
    /// The oldest carrier Message, when the File was attached to one.
    pub carrier: Option<MessageView>,
}

/// A bounded Message search over an already authorized set of Conversations.
#[derive(Clone, Debug)]
pub(crate) struct MessageSearch {
    pub(crate) query: String,
    pub(crate) chats: Vec<Id>,
    pub(crate) files_only: bool,
    pub(crate) since: Option<Timestamp>,
    pub(crate) until: Option<Timestamp>,
    /// The candidate cap, including the extra row used to report `more`.
    pub(crate) limit: usize,
}

/// A bounded File search over an already authorized set of Conversations.
#[derive(Clone, Debug)]
pub(crate) struct FileSearch {
    pub(crate) query: String,
    pub(crate) chats: Vec<Id>,
    pub(crate) since: Option<Timestamp>,
    pub(crate) until: Option<Timestamp>,
    /// The candidate cap, including the extra row used to report `more`.
    pub(crate) limit: usize,
}

/// The writer kind one history search may name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HistoryAuthor {
    /// A User.
    User,
    /// A Bot.
    Bot,
}

impl HistoryAuthor {
    /// The serialized `Author` tag this kind matches in the projection.
    pub(crate) const fn tag(self) -> &'static str {
        match self {
            Self::User => "\"kind\":\"user\"",
            Self::Bot => "\"kind\":\"bot\"",
        }
    }
}

/// One literal word search in one Conversation's history.
#[derive(Clone, Debug)]
pub(crate) struct HistorySearchRequest {
    pub(crate) chat: Id,
    /// The words every match must hold, folded the one search way.
    pub(crate) terms: Vec<String>,
    pub(crate) thread: Option<Id>,
    pub(crate) author: Option<HistoryAuthor>,
    pub(crate) since: Option<Timestamp>,
    pub(crate) until: Option<Timestamp>,
    pub(crate) before_seq: Option<Seq>,
    /// The Run's start cursor: no Message after it is read.
    pub(crate) max_seq: Seq,
    /// The candidate cap, including the extra row used to report `more`.
    pub(crate) limit: usize,
}

/// One contiguous window of one Conversation's history.
#[derive(Clone, Debug)]
pub(crate) struct HistoryWindowRequest {
    pub(crate) chat: Id,
    pub(crate) thread: Option<Id>,
    pub(crate) around_seq: Option<Seq>,
    pub(crate) after_seq: Option<Seq>,
    pub(crate) before_seq: Option<Seq>,
    /// The Run's start cursor: no Message after it is read.
    pub(crate) max_seq: Seq,
    pub(crate) limit: usize,
}

/// One Group Thread's activity at or before a cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ThreadActivity {
    pub(crate) thread: Id,
    /// The cursor of the Thread's last Message at or before the bound.
    pub(crate) last_seq: Seq,
    /// When that Message was recorded.
    pub(crate) last_at: Timestamp,
    /// How many Replies the Thread held at or before the bound.
    pub(crate) reply_count: u32,
}

impl ThreadActivity {
    /// Decodes one activity row both backends return.
    pub(crate) fn from_row(
        thread: String,
        last_seq: i64,
        at: i64,
        reply_count: i64,
    ) -> Result<Self, StoreError> {
        Ok(Self {
            thread: id(thread)?,
            last_seq: seq(last_seq)?,
            last_at: timestamp(at)?,
            reply_count: count(reply_count)?,
        })
    }
}

/// The Group whose Thread activity one Run's start cursor bounds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ThreadActivityRequest {
    pub(crate) group: Id,
    pub(crate) max_seq: Seq,
}

/// The Subagent deliveries one runtime caller still has to read.
///
/// A Run reads the finished Subagents of its own Conversation, Bot, and acting
/// User; the queue reconciles every finished Subagent of one Bot. The read is
/// scoped to a Bot, Conversation, and acting User, never to a Thread: the
/// projection captures a Run's Thread when it is queued, while the delivery
/// rule follows the anchor Message's current Thread. The caller rechecks that
/// on Hot after this read.
#[derive(Clone, Debug)]
pub(crate) struct PendingDeliveryQuery {
    pub(crate) bot: Id,
    pub(crate) chat: Option<Id>,
    pub(crate) acting: Option<Id>,
    /// Whether a stopped Subagent is a delivery.
    ///
    /// A main Run reads the stopped child like any other finished answer; the
    /// queue never records a delivery Run for one, because a stopped Subagent
    /// carries no result. Excluding it keeps a stopped child from claiming its
    /// scope ahead of a later succeeded or failed child.
    pub(crate) cancelled: bool,
}

/// The Board Tasks one finishing Run owns and readies.
///
/// The caller point-reads each identifier from Hot, which stays the authority
/// for the row's fields and rechecks its state before writing a transition.
#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub(crate) struct CompletionTaskIds {
    /// The Task whose `active_run_id` names the finishing Run.
    pub(crate) active: Option<Id>,
    /// The waiting Tasks the finishing Task readies.
    pub(crate) dependents: Vec<Id>,
}

/// The lane one pump pass reads.
///
/// A Main lane holds the Bot's own Runs; a Subagent lane holds the Runs of one
/// Subagent. The pump reads the lane's earliest queued Run and whether the
/// lane still works one, so a long-lived Space never scans every Hot Run.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LaneRunQuery {
    pub(crate) bot: Id,
    /// The Subagent whose lane this is; `None` is the Bot's Main lane.
    pub(crate) subagent: Option<Id>,
}

/// The projected Runs of one execution lane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LaneRuns {
    /// The lane's earliest queued Run ID, in the record's order.
    pub(crate) queued: Option<Id>,
    /// One Run currently running or waiting in this Subagent lane.
    ///
    /// A Subagent never works two turns at once, so its follow-up waits for
    /// this Run to end. The caller point-reads it from Hot to confirm its
    /// live state. A Main lane keeps working while its pump has no work.
    pub(crate) active_run: Option<Id>,
}

/// One active (`queued`, `running`, or `waiting`) Subagent Run of a Bot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ActiveSubagentRun {
    pub(crate) run: Id,
    pub(crate) subagent: Id,
}

/// The Thread scope one delivery decision reads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DeliveryContextQuery {
    pub(crate) bot: Id,
    pub(crate) chat: Id,
    pub(crate) acting: Id,
    /// The anchor Message's current Thread, absent for a private Chat line.
    pub(crate) thread: Option<Id>,
    /// The cursor one claim started at.
    ///
    /// A Board Task counts the automatic wake-ups of its current claim only,
    /// so a reopened or re-claimed Task never inherits the budget of a claim
    /// that settled before it. The count still starts over at the Thread's
    /// latest human cursor, whichever of the two is later. A Chat or Group
    /// delivery counts since that human cursor alone, and leaves this absent.
    pub(crate) since: Option<neha::seq::Seq>,
    /// Whether to count automatic deliveries since the Thread's budget cursor.
    /// A caller that only needs the active Runs skips the count.
    pub(crate) include_budget: bool,
    /// Whether only deliveries that continue a claim count.
    ///
    /// A Board Task spends its own budget: an ordinary delivery beside it
    /// records no predecessor and is not the Task's wake-up. A Chat or Group
    /// Thread counts only those ordinary deliveries, so neither side's wake-ups
    /// can starve the other at a limit.
    pub(crate) claim_deliveries_only: bool,
}

/// The Runs and cursors a finished Subagent's delivery decides with.
///
/// The projection narrows the active main Runs in `(bot, chat, acting)` via
/// `proj_runs_active_bot`; the caller point-reads each ID on Hot to check its
/// live status, origin, and anchor Message Thread. When requested, the cursor
/// log bounds automatic wake-ups since the Thread's latest human cursor.
#[derive(Clone, Debug, Default)]
pub(crate) struct DeliveryContext {
    /// Active (`queued` or `running`) main Runs of `(bot, chat, acting)`.
    pub(crate) active_runs: Vec<Id>,
    /// The automatic deliveries recorded after the Thread's latest human
    /// cursor, read from the append-only cursor log when `include_budget` was
    /// requested (zero otherwise).
    pub(crate) deliveries_since_user: u64,
}

/// The Bot's place in its queue for one Run the caller already holds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct QueuePlaceQuery {
    pub(crate) bot: Id,
    /// The Run's enqueue cursor: only earlier active Runs hold a place.
    pub(crate) before: Seq,
}

/// The projection rows one batch of push notifications needs.
#[derive(Clone, Debug, Default)]
pub(crate) struct PushNotificationRequest {
    /// Runs named by the batch or needed for a deep link.
    pub(crate) runs: Vec<Id>,
    /// Messages named directly by the batch.
    pub(crate) messages: Vec<Id>,
    /// Bots whose current names the notices preserve.
    pub(crate) bots: Vec<Id>,
}

/// The small Run row used to classify a finished or waiting notification.
#[derive(Clone, Debug)]
pub(crate) struct PushRun {
    pub(crate) id: Id,
    pub(crate) chat: Id,
    pub(crate) thread: Option<Id>,
    pub(crate) bot: Id,
    pub(crate) acting: Id,
    pub(crate) message: Id,
    /// The Message the source replies to, when the source is a Reply.
    pub(crate) source_reply_to: Option<Id>,
    pub(crate) origin: RunOrigin,
    pub(crate) quiet: bool,
    pub(crate) subagent: Option<Id>,
    /// The Run a delivery continues, when this Run is a Subagent delivery.
    ///
    /// Only a Board Task delivery names its binding claim Run; an ordinary
    /// Group or Chat delivery carries none.
    pub(crate) subagent_parent: Option<Id>,
    pub(crate) reply: Option<Id>,
}

/// The Message fields needed for audience and deep-link decisions.
#[derive(Clone, Debug)]
pub(crate) struct PushMessage {
    pub(crate) id: Id,
    pub(crate) chat: Id,
    pub(crate) thread: Option<Id>,
    pub(crate) author: Author,
    pub(crate) mentions: Vec<Id>,
    pub(crate) reply_to: Option<Id>,
}

/// One batch's authoritative notification inputs.
#[derive(Clone, Debug, Default)]
pub(crate) struct PushNotifications {
    pub(crate) runs: HashMap<Id, PushRun>,
    pub(crate) messages: HashMap<Id, PushMessage>,
    pub(crate) bot_names: HashMap<Id, String>,
}

/// The status counts and recent Run rows exported by diagnostics.
#[derive(Clone, Debug, Default)]
pub(crate) struct ProjectionMetrics {
    pub(crate) queued: u64,
    pub(crate) running: u64,
    pub(crate) waiting: u64,
    /// `proj_approvals.decided IS NULL`, matching Hot's count, which includes
    /// expired but still undecided approvals.
    pub(crate) approvals_pending: u64,
    pub(crate) recent_runs: Vec<ProjectionRecentRun>,
}

/// The active Run status counts exported by `/metrics`.
#[derive(Clone, Debug, Default)]
pub(crate) struct RunStatusCounts {
    pub(crate) queued: u64,
    pub(crate) running: u64,
    pub(crate) waiting: u64,
}

/// One recent Run without its message text or execution details.
#[derive(Clone, Debug)]
pub(crate) struct ProjectionRecentRun {
    pub(crate) id: Id,
    pub(crate) bot: Id,
    pub(crate) status: RunStatus,
    pub(crate) queued_seq: Seq,
    pub(crate) started_seq: Option<Seq>,
    pub(crate) usage: Option<Usage>,
}

#[derive(Clone, Debug)]
pub(crate) enum ReadRequest {
    Messages {
        chat: Id,
        thread: Option<Id>,
        after: Seq,
        limit: Option<usize>,
    },
    Threads {
        group: Id,
    },
    Files {
        chat: Id,
        after: Seq,
    },
    Tasks {
        groups: Vec<Id>,
        ready_only: bool,
    },
    Task {
        task: Id,
    },
    Message {
        message: Id,
    },
    Run {
        run: Id,
    },
    RunIdentity {
        run: Id,
    },
    Runs(RunReadRequest),
    Subagents(SubagentQuery),
    BotUsages {
        bot: Option<Id>,
        now: Timestamp,
    },
    File {
        file: Id,
    },
    ActionImage {
        run: Id,
        action: Id,
    },
    Page {
        page: Id,
    },
    PageLibrary {
        bot: Id,
    },
    PluginEvents {
        kinds: Vec<EventKind>,
        after: Seq,
        limit: Option<usize>,
    },
    SearchMessages(MessageSearch),
    SearchFiles(FileSearch),
    SearchConversationHistory(HistorySearchRequest),
    ReadConversationWindow(HistoryWindowRequest),
    GroupThreadActivity(ThreadActivityRequest),
    HistorySnapshot(HistoryRequest),
    BotReplied(BotReplyQuery),
    HandoffCount(HandoffBudgetRequest),
    StandingHistory {
        work: Id,
        limit: usize,
    },
    StandingBaseline(StandingBaselineRequest),
    PushNotifications(PushNotificationRequest),
    PendingDeliveries(PendingDeliveryQuery),
    LaneRuns(LaneRunQuery),
    ActiveSubagentRuns {
        bot: Id,
    },
    DeliveryContext(DeliveryContextQuery),
    QueuePlace(QueuePlaceQuery),
    ActiveTaskForRun {
        run: Id,
    },
    SteerMessages {
        chat: Id,
        message_ids: Vec<Id>,
    },
    StandingActiveRuns {
        work: Option<Id>,
    },
    StandingOccurrence {
        work: Id,
        scheduled_at: Timestamp,
    },
    StandingHandledOccurrences {
        work: Id,
        from: Timestamp,
        until: Option<Timestamp>,
    },
    StandingUnfiredChecks,
    WakeupHydration(WakeupHydrationRequest),
    Thread {
        group: Option<Id>,
        thread: Id,
    },
    FilesInScope {
        chat: Id,
        file_ids: Vec<Id>,
    },
    Compaction {
        chat: Id,
        thread: Option<Id>,
        bot: Id,
    },
    Questions {
        chat: Id,
    },
    Question {
        question: Id,
    },
    Approval {
        approval: Id,
    },
    BotAffectedGroups {
        bot: Id,
    },
    CompletionTasks {
        run: Id,
    },
    PendingQuestionIds {
        chat: Id,
    },
    ActiveRunCount {
        bot: Id,
    },
    RunStatusCounts,
    Metrics,
}

/// The body of one backend-neutral Run history read.
#[derive(Clone, Debug)]
pub(crate) enum RunReadRequest {
    /// One Run of any status, with its full action rows.
    One(Id),
    /// The terminal page and active markers for one authorized list scope.
    List(RunListQuery),
    /// The Subagent Runs one parent trace lists.
    Children(RunChildrenQuery),
    /// The named Runs needed to fill Message summaries.
    Ids(Vec<Id>),
}

#[derive(Debug)]
pub(crate) enum ReadResponse {
    Messages(Vec<MessageView>),
    Threads(Vec<ThreadSnapshot>),
    Files(Vec<FileView>),
    Tasks(Vec<TaskView>),
    Task(Box<Option<TaskView>>),
    Message(Box<Option<MessageView>>),
    Run(Box<Option<RunView>>),
    RunIdentity(Box<Option<RunIdentity>>),
    Runs(RunSnapshotBatch),
    Subagents(SubagentBatch),
    BotUsages(HashMap<Id, BotUsage>),
    File(Option<FileView>),
    ActionImage(Option<ActionImageSnapshot>),
    Page(Option<PageView>),
    PageLibrary(PageLibraryRows),
    PluginEvents(Vec<Event>),
    SearchMessages(Vec<MessageView>),
    SearchFiles(Vec<FileSearchMatch>),
    ThreadActivity(Vec<ThreadActivity>),
    HistorySnapshot(HistorySnapshot),
    BotReplied(bool),
    HandoffCount(u64),
    StandingHistory(Option<Vec<StandingWorkFireView>>),
    StandingBaseline(Option<neha::computer::ShellOutput>),
    PushNotifications(PushNotifications),
    PendingDeliveries(Vec<RunView>),
    LaneRuns(LaneRuns),
    ActiveSubagentRuns(Vec<ActiveSubagentRun>),
    DeliveryContext(DeliveryContext),
    QueuePlace(u32),
    ActiveTaskForRun(Option<Id>),
    SteerMessages(SteerMessages),
    StandingActiveRuns(Vec<Id>),
    StandingOccurrence(Box<StandingOccurrence>),
    StandingHandledOccurrences(std::collections::BTreeSet<Timestamp>),
    StandingUnfiredChecks(Vec<Id>),
    WakeupHydration(Box<WakeupHydration>),
    Thread(Box<Option<ThreadView>>),
    FilesInScope(HashMap<Id, FileView>),
    Compaction(Box<Option<CompactionView>>),
    Questions(Vec<crate::state::QuestionView>),
    Question(Box<Option<crate::state::QuestionView>>),
    Approval(Box<Option<crate::state::ApprovalView>>),
    BotAffectedGroups(Vec<Id>),
    CompletionTasks(CompletionTaskIds),
    PendingQuestionIds(Vec<Id>),
    ActiveRunCount(u64),
    RunStatusCounts(RunStatusCounts),
    Metrics(ProjectionMetrics),
}

impl ReadResponse {
    fn wrong_response(expected: &str) -> StoreError {
        StoreError::Corrupt(format!(
            "the projection reader returned the wrong row kind for {expected}"
        ))
    }

    pub(crate) fn messages(self) -> Result<Vec<MessageView>, StoreError> {
        match self {
            Self::Messages(rows) => Ok(rows),
            _ => Err(Self::wrong_response("messages")),
        }
    }

    pub(crate) fn threads(self) -> Result<Vec<ThreadSnapshot>, StoreError> {
        match self {
            Self::Threads(rows) => Ok(rows),
            _ => Err(Self::wrong_response("threads")),
        }
    }

    pub(crate) fn files(self) -> Result<Vec<FileView>, StoreError> {
        match self {
            Self::Files(rows) => Ok(rows),
            _ => Err(Self::wrong_response("files")),
        }
    }

    pub(crate) fn tasks(self) -> Result<Vec<TaskView>, StoreError> {
        match self {
            Self::Tasks(rows) => Ok(rows),
            _ => Err(Self::wrong_response("tasks")),
        }
    }

    pub(crate) fn task(self) -> Result<Option<TaskView>, StoreError> {
        match self {
            Self::Task(task) => Ok(*task),
            _ => Err(Self::wrong_response("task")),
        }
    }

    pub(crate) fn message(self) -> Result<Option<MessageView>, StoreError> {
        match self {
            Self::Message(message) => Ok(*message),
            _ => Err(Self::wrong_response("message")),
        }
    }

    pub(crate) fn run(self) -> Result<Option<RunView>, StoreError> {
        match self {
            Self::Run(run) => Ok(*run),
            _ => Err(Self::wrong_response("run")),
        }
    }

    pub(crate) fn run_identity(self) -> Result<Option<RunIdentity>, StoreError> {
        match self {
            Self::RunIdentity(run) => Ok(*run),
            _ => Err(Self::wrong_response("Run identity")),
        }
    }

    pub(crate) fn runs(self) -> Result<RunSnapshotBatch, StoreError> {
        match self {
            Self::Runs(runs) => Ok(runs),
            _ => Err(Self::wrong_response("Run history")),
        }
    }

    pub(crate) fn subagents(self) -> Result<SubagentBatch, StoreError> {
        match self {
            Self::Subagents(runs) => Ok(runs),
            _ => Err(Self::wrong_response("Subagent history")),
        }
    }

    pub(crate) fn bot_usages(self) -> Result<HashMap<Id, BotUsage>, StoreError> {
        match self {
            Self::BotUsages(usages) => Ok(usages),
            _ => Err(Self::wrong_response("bot usages")),
        }
    }

    pub(crate) fn file(self) -> Result<Option<FileView>, StoreError> {
        match self {
            Self::File(file) => Ok(file),
            _ => Err(Self::wrong_response("file")),
        }
    }

    pub(crate) fn action_image(self) -> Result<Option<ActionImageSnapshot>, StoreError> {
        match self {
            Self::ActionImage(image) => Ok(image),
            _ => Err(Self::wrong_response("action image")),
        }
    }

    pub(crate) fn page(self) -> Result<Option<PageView>, StoreError> {
        match self {
            Self::Page(page) => Ok(page),
            _ => Err(Self::wrong_response("page")),
        }
    }

    pub(crate) fn page_library(self) -> Result<PageLibraryRows, StoreError> {
        match self {
            Self::PageLibrary(library) => Ok(library),
            _ => Err(Self::wrong_response("page library")),
        }
    }

    pub(crate) fn plugin_events(self) -> Result<Vec<Event>, StoreError> {
        match self {
            Self::PluginEvents(events) => Ok(events),
            _ => Err(Self::wrong_response("plugin events")),
        }
    }

    pub(crate) fn search_messages(self) -> Result<Vec<MessageView>, StoreError> {
        match self {
            Self::SearchMessages(rows) => Ok(rows),
            _ => Err(Self::wrong_response("Message search")),
        }
    }

    pub(crate) fn search_files(self) -> Result<Vec<FileSearchMatch>, StoreError> {
        match self {
            Self::SearchFiles(rows) => Ok(rows),
            _ => Err(Self::wrong_response("File search")),
        }
    }

    pub(crate) fn thread_activity(self) -> Result<Vec<ThreadActivity>, StoreError> {
        match self {
            Self::ThreadActivity(rows) => Ok(rows),
            _ => Err(Self::wrong_response("Group Thread activity")),
        }
    }

    pub(crate) fn history_snapshot(self) -> Result<HistorySnapshot, StoreError> {
        match self {
            Self::HistorySnapshot(snapshot) => Ok(snapshot),
            _ => Err(Self::wrong_response("history snapshot")),
        }
    }

    pub(crate) fn bot_replied_since(self) -> Result<bool, StoreError> {
        match self {
            Self::BotReplied(replied) => Ok(replied),
            _ => Err(Self::wrong_response("Bot reply")),
        }
    }

    pub(crate) fn handoff_count(self) -> Result<u64, StoreError> {
        match self {
            Self::HandoffCount(count) => Ok(count),
            _ => Err(Self::wrong_response("handoff count")),
        }
    }

    pub(crate) fn standing_history(self) -> Result<Option<Vec<StandingWorkFireView>>, StoreError> {
        match self {
            Self::StandingHistory(history) => Ok(history),
            _ => Err(Self::wrong_response("Standing Work history")),
        }
    }

    pub(crate) fn standing_baseline(
        self,
    ) -> Result<Option<neha::computer::ShellOutput>, StoreError> {
        match self {
            Self::StandingBaseline(shell) => Ok(shell),
            _ => Err(Self::wrong_response("Standing Work baseline")),
        }
    }

    pub(crate) fn push_notifications(self) -> Result<PushNotifications, StoreError> {
        match self {
            Self::PushNotifications(rows) => Ok(rows),
            _ => Err(Self::wrong_response("push notifications")),
        }
    }

    pub(crate) fn pending_deliveries(self) -> Result<Vec<RunView>, StoreError> {
        match self {
            Self::PendingDeliveries(runs) => Ok(runs),
            _ => Err(Self::wrong_response("pending deliveries")),
        }
    }

    pub(crate) fn lane_runs(self) -> Result<LaneRuns, StoreError> {
        match self {
            Self::LaneRuns(lane) => Ok(lane),
            _ => Err(Self::wrong_response("lane Runs")),
        }
    }

    pub(crate) fn active_subagent_runs(self) -> Result<Vec<ActiveSubagentRun>, StoreError> {
        match self {
            Self::ActiveSubagentRuns(runs) => Ok(runs),
            _ => Err(Self::wrong_response("active Subagent Runs")),
        }
    }

    pub(crate) fn delivery_context(self) -> Result<DeliveryContext, StoreError> {
        match self {
            Self::DeliveryContext(context) => Ok(context),
            _ => Err(Self::wrong_response("delivery context")),
        }
    }

    pub(crate) fn queue_place(self) -> Result<u32, StoreError> {
        match self {
            Self::QueuePlace(place) => Ok(place),
            _ => Err(Self::wrong_response("queue place")),
        }
    }

    pub(crate) fn active_task_for_run(self) -> Result<Option<Id>, StoreError> {
        match self {
            Self::ActiveTaskForRun(task) => Ok(task),
            _ => Err(Self::wrong_response("active Task for Run")),
        }
    }

    pub(crate) fn steer_messages(self) -> Result<SteerMessages, StoreError> {
        match self {
            Self::SteerMessages(steers) => Ok(steers),
            _ => Err(Self::wrong_response("steer Messages")),
        }
    }

    pub(crate) fn standing_active_runs(self) -> Result<Vec<Id>, StoreError> {
        match self {
            Self::StandingActiveRuns(runs) => Ok(runs),
            _ => Err(Self::wrong_response("active Standing Work Runs")),
        }
    }

    pub(crate) fn standing_occurrence(self) -> Result<StandingOccurrence, StoreError> {
        match self {
            Self::StandingOccurrence(occurrence) => Ok(*occurrence),
            _ => Err(Self::wrong_response("Standing Work occurrence")),
        }
    }

    pub(crate) fn standing_handled_occurrences(
        self,
    ) -> Result<std::collections::BTreeSet<Timestamp>, StoreError> {
        match self {
            Self::StandingHandledOccurrences(instants) => Ok(instants),
            _ => Err(Self::wrong_response("handled Standing Work occurrences")),
        }
    }

    pub(crate) fn standing_unfired_checks(self) -> Result<Vec<Id>, StoreError> {
        match self {
            Self::StandingUnfiredChecks(runs) => Ok(runs),
            _ => Err(Self::wrong_response("unfired Standing Work checks")),
        }
    }

    pub(crate) fn wakeup_hydration(self) -> Result<WakeupHydration, StoreError> {
        match self {
            Self::WakeupHydration(hydration) => Ok(*hydration),
            _ => Err(Self::wrong_response("WakeupState hydration")),
        }
    }

    pub(crate) fn thread(self) -> Result<Option<ThreadView>, StoreError> {
        match self {
            Self::Thread(thread) => Ok(*thread),
            _ => Err(Self::wrong_response("Thread")),
        }
    }

    pub(crate) fn files_in_scope(self) -> Result<HashMap<Id, FileView>, StoreError> {
        match self {
            Self::FilesInScope(files) => Ok(files),
            _ => Err(Self::wrong_response("Files in scope")),
        }
    }

    pub(crate) fn compaction(self) -> Result<Option<CompactionView>, StoreError> {
        match self {
            Self::Compaction(compaction) => Ok(*compaction),
            _ => Err(Self::wrong_response("Compaction")),
        }
    }

    pub(crate) fn questions(self) -> Result<Vec<crate::state::QuestionView>, StoreError> {
        match self {
            Self::Questions(questions) => Ok(questions),
            _ => Err(Self::wrong_response("Questions")),
        }
    }

    pub(crate) fn question(self) -> Result<Option<crate::state::QuestionView>, StoreError> {
        match self {
            Self::Question(question) => Ok(*question),
            _ => Err(Self::wrong_response("Question")),
        }
    }

    pub(crate) fn approval(self) -> Result<Option<crate::state::ApprovalView>, StoreError> {
        match self {
            Self::Approval(approval) => Ok(*approval),
            _ => Err(Self::wrong_response("Approval")),
        }
    }

    pub(crate) fn bot_affected_groups(self) -> Result<Vec<Id>, StoreError> {
        match self {
            Self::BotAffectedGroups(groups) => Ok(groups),
            _ => Err(Self::wrong_response("Bot affected Groups")),
        }
    }

    pub(crate) fn completion_tasks(self) -> Result<CompletionTaskIds, StoreError> {
        match self {
            Self::CompletionTasks(tasks) => Ok(tasks),
            _ => Err(Self::wrong_response("completion Tasks")),
        }
    }

    pub(crate) fn pending_question_ids(self) -> Result<Vec<Id>, StoreError> {
        match self {
            Self::PendingQuestionIds(questions) => Ok(questions),
            _ => Err(Self::wrong_response("pending Questions")),
        }
    }

    pub(crate) fn active_run_count(self) -> Result<u64, StoreError> {
        match self {
            Self::ActiveRunCount(count) => Ok(count),
            _ => Err(Self::wrong_response("active Run count")),
        }
    }

    pub(crate) fn metrics(self) -> Result<ProjectionMetrics, StoreError> {
        match self {
            Self::Metrics(metrics) => Ok(metrics),
            _ => Err(Self::wrong_response("projection metrics")),
        }
    }

    pub(crate) fn run_status_counts(self) -> Result<RunStatusCounts, StoreError> {
        match self {
            Self::RunStatusCounts(counts) => Ok(counts),
            _ => Err(Self::wrong_response("Run status counts")),
        }
    }
}

pub(crate) const MESSAGE_COLUMNS: &str = "message_id, chat_id, thread_id, run_id, author, acting_id, text, text_folded, file_id, card_json, at, seq, reply_to_id, handoff_json, runs_json, mentions_json, all_bots, compacted, compacted_summary, automation_json";
pub(crate) const THREAD_COLUMNS: &str = "thread_id, group_id, author, preview, card_kind, file_id, created, created_seq, reply_count, latest_json, participants_json, last_activity, last_activity_seq, last_run_status";
pub(crate) const FILE_COLUMNS: &str =
    "file_id, chat_id, name, name_folded, media_type, sha256, size, author, acting_id, at, seq";
pub(crate) const TASK_COLUMNS: &str = "task_id, group_id, root_message_id, thread_id, owner_id, assignee_id, state, active_run_id, claimed_by_id, created, changed_seq, tags_json, needs_json";
pub(crate) const RUN_COLUMNS: &str = "run_id, chat_id, thread_id, bot_id, acting_id, command_id, message_id, origin, quiet, standing_work_id, standing_scheduled_at, standing_command, standing_interval, standing_generation, standing_manual, status, started_at, started_seq, seq, usage_seq, reply_id, error, approval_id, vault_request_id, question_id, cwd, cwd_writable, computer_id, access_json, usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, usage_reasoning, steps_json, actions_json, plan_json, waiting_json, subagent, subagent_title, subagent_parent, input, result, delivered, tainted";
pub(crate) const ACTION_COLUMNS: &str = "action_id, run_id, step, seq, tool, arguments_json, server_id, computer_id, skill_id, script, script_sha256, finished, status, output, shell_json, truncated, omitted_bytes, error, image_sha256";
pub(crate) const PAGE_COLUMNS: &str = "page_id, chat_id, owner_id, bot_id, title, access, read_only, current_version, media_type, size, sha256, created, updated, seq";
pub(crate) const PAGE_VERSION_COLUMNS: &str = "page_id, version, media_type, size, sha256, at, seq";
pub(crate) const QUESTION_COLUMNS: &str = "question_id, message_id, run_id, chat_id, bot_id, acting_id, step, call, input_json, decision_json, answer_id, expired, closed, expires_at, seq";
pub(crate) const MESSAGE_CURSOR_COLUMNS: &str = "chat_id, message_id, seq, at, thread_id, author, reply_to_id, handoff_json, text, file_id, card_json";

pub(crate) fn read_limit(limit: Option<usize>) -> Result<Option<i64>, StoreError> {
    limit
        .map(|limit| {
            i64::try_from(limit)
                .map_err(|_| StoreError::Corrupt("read limit is too large".to_owned()))
        })
        .transpose()
}

pub(crate) fn sorted_unique_ids(mut ids: Vec<Id>) -> Vec<Id> {
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Quotes one folded query as an FTS5 phrase. Doubling a quote is FTS5's
/// string-literal escape; the query never becomes FTS syntax.
pub(crate) fn sqlite_fts_query(query: &str) -> String {
    format!("\"{}\"", query.replace('"', "\"\""))
}

/// Makes one folded query a literal SQL LIKE substring. Both backends use the
/// same escape rule so `%`, `_`, and `\\` remain searchable characters.
pub(crate) fn search_like_pattern(query: &str) -> String {
    let mut pattern = String::with_capacity(query.len() + 2);
    pattern.push('%');
    for character in query.chars() {
        if matches!(character, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern.push('%');
    pattern
}

/// Orders an indexed kind scan without forcing PostgreSQL to walk the record's
/// sequence-primary-key index. The optional bound is applied after decoding.
pub(crate) fn ordered_events(mut events: Vec<Event>, limit: Option<usize>) -> Vec<Event> {
    events.sort_by_key(|event| event.seq);
    if let Some(limit) = limit {
        events.truncate(limit);
    }
    events
}

#[derive(Debug)]
pub(crate) struct RunUsageRow {
    pub(crate) bot_id: String,
    pub(crate) started_at: i64,
    pub(crate) uncached_input: i64,
    pub(crate) cache_read: i64,
    pub(crate) cache_write: i64,
    pub(crate) output: i64,
    pub(crate) reasoning: i64,
}

/// The Conversations whose current Hot ACL may authorize a Run page.
#[derive(Clone, Debug)]
pub(crate) struct RunListQuery {
    pub(crate) acting: Id,
    pub(crate) chats: Vec<Id>,
    pub(crate) bot: Option<Id>,
    pub(crate) chat: Option<Id>,
    pub(crate) thread: Option<Id>,
    pub(crate) before_seq: Option<Seq>,
    /// The maximum number of terminal rows to fetch. Active markers are not
    /// capped, so the caller can merge them into the same page.
    pub(crate) terminal_limit: usize,
}

/// The child Runs one trace header lists.
#[derive(Clone, Debug)]
pub(crate) struct RunChildrenQuery {
    pub(crate) parent: Id,
    pub(crate) acting: Id,
    pub(crate) chat: Id,
    pub(crate) limit: usize,
}

/// The scope of one Subagent history read.
#[derive(Clone, Debug, Default)]
pub(crate) struct SubagentQuery {
    pub(crate) chat: Option<Id>,
    pub(crate) bot: Option<Id>,
    pub(crate) acting: Option<Id>,
    pub(crate) subagent: Option<Id>,
    /// `None` does not filter by Thread; `Some(None)` selects the Chat-level
    /// anchor, and `Some(Some(thread))` selects one Group Thread.
    pub(crate) thread: Option<Option<Id>>,
    pub(crate) limit: Option<usize>,
    /// Select only active Runs and omit terminal result/error/step payloads.
    pub(crate) active_only: bool,
}

/// One projected Run and the auxiliary values its history view needs.
#[derive(Clone, Debug)]
pub(crate) struct RunSnapshot {
    pub(crate) run: RunView,
    pub(crate) metadata: Option<StoredRunMetadata>,
    pub(crate) has_reasoning: bool,
    /// Only the fields needed to count external calls in list and summary
    /// reads. Full actions are loaded only for a one-Run detail read.
    pub(crate) action_tools: Vec<RunActionTool>,
}

/// The small action projection used by list and Message summary reads.
#[derive(Clone, Debug)]
pub(crate) struct RunActionTool {
    pub(crate) tool: String,
    pub(crate) server: Option<Id>,
    /// The path a file tool reached, read with the call so a finished Run's
    /// folded line can name the File without a detail read.
    pub(crate) path: Option<String>,
    /// How the call ended.
    pub(crate) status: neha::record::ActionStatus,
    /// A bounded prefix of a `shell` call's command, when it is a shell call.
    pub(crate) command: Option<String>,
    /// The process exit code a `shell` call recorded, when it recorded one.
    pub(crate) exit_code: Option<i32>,
    /// The script name a `run_skill_script` call invoked, when it did.
    pub(crate) script: Option<String>,
    /// Only built-in management calls contribute these identities. Neither
    /// the tool output nor the instructions travel in a summary.
    pub(crate) created_bot: Option<Id>,
    pub(crate) instructions_bot: Option<Id>,
    /// A bounded prefix of the failure message, when the call recorded one.
    pub(crate) error: Option<String>,
}

/// One SQL snapshot of Run rows. `watermark` fences the Hot active overlay so
/// a list never mixes a newer Hot row with an older terminal page.
#[derive(Clone, Debug)]
pub(crate) struct RunSnapshotBatch {
    pub(crate) runs: Vec<RunSnapshot>,
    pub(crate) watermark: Seq,
}

/// The Run identity, cursor, and action digest one picture route needs.
#[derive(Clone, Debug)]
pub(crate) struct ActionImageSnapshot {
    pub(crate) run: Id,
    pub(crate) chat: Id,
    pub(crate) acting: Id,
    pub(crate) status: RunStatus,
    pub(crate) seq: Seq,
    pub(crate) digest: Option<String>,
}

/// The Run identity and status needed by gates without loading its body.
#[derive(Clone, Debug)]
pub(crate) struct RunIdentity {
    pub(crate) id: Id,
    pub(crate) chat: Id,
    pub(crate) thread: Option<Id>,
    pub(crate) bot: Id,
    pub(crate) acting: Id,
    pub(crate) subagent: Option<Id>,
    pub(crate) origin: RunOrigin,
    pub(crate) status: RunStatus,
    pub(crate) seq: Seq,
}

#[derive(Debug)]
pub(crate) struct RunIdentityRow {
    pub(crate) run_id: String,
    pub(crate) chat_id: String,
    pub(crate) thread_id: Option<String>,
    pub(crate) bot_id: String,
    pub(crate) acting_id: String,
    pub(crate) subagent: Option<String>,
    pub(crate) origin: String,
    pub(crate) status: String,
    pub(crate) seq: i64,
}

impl RunIdentityRow {
    pub(crate) fn into_identity(self) -> Result<RunIdentity, StoreError> {
        Ok(RunIdentity {
            id: id(self.run_id)?,
            chat: id(self.chat_id)?,
            thread: optional_id(self.thread_id)?,
            bot: id(self.bot_id)?,
            acting: id(self.acting_id)?,
            subagent: optional_id(self.subagent)?,
            origin: scalar(self.origin)?,
            status: scalar(self.status)?,
            seq: seq(self.seq)?,
        })
    }
}

/// The joined SQL row decoded before the route applies its Hot ACL.
#[derive(Debug)]
pub(crate) struct ActionImageRow {
    pub(crate) run_id: String,
    pub(crate) chat_id: String,
    pub(crate) acting_id: String,
    pub(crate) status: String,
    pub(crate) seq: i64,
    pub(crate) image_sha256: Option<String>,
}

impl ActionImageRow {
    pub(crate) fn into_snapshot(self) -> Result<ActionImageSnapshot, StoreError> {
        Ok(ActionImageSnapshot {
            run: id(self.run_id)?,
            chat: id(self.chat_id)?,
            acting: id(self.acting_id)?,
            status: scalar(self.status)?,
            seq: seq(self.seq)?,
            digest: self.image_sha256,
        })
    }
}

/// The Subagent fields list/show/stop need without loading Run bodies.
#[derive(Clone, Debug)]
pub(crate) struct SubagentRun {
    pub(crate) id: Id,
    pub(crate) subagent: Id,
    pub(crate) chat: Id,
    pub(crate) bot: Id,
    pub(crate) acting: Id,
    pub(crate) origin: RunOrigin,
    pub(crate) seq: Seq,
    pub(crate) started_at: Option<Timestamp>,
    pub(crate) status: RunStatus,
    pub(crate) title: Option<String>,
    pub(crate) result: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) steps: u32,
    pub(crate) plan: u32,
    pub(crate) tainted: Option<bool>,
}

/// One consistent Subagent history read.
#[derive(Clone, Debug)]
pub(crate) struct SubagentBatch {
    pub(crate) runs: Vec<SubagentRun>,
}

/// The joined Run row decoded without trusting malformed legacy JSON.
#[derive(Debug)]
pub(crate) struct RunReadRow {
    pub(crate) run: RunRow,
    pub(crate) finished_at: Option<i64>,
    pub(crate) model_name: Option<String>,
    pub(crate) thinking_level: Option<String>,
    pub(crate) reasoning_present: i64,
}

impl RunReadRow {
    pub(crate) fn into_snapshot(self) -> Result<RunSnapshot, StoreError> {
        let has_reasoning = boolean(self.reasoning_present)?;
        let metadata = self
            .model_name
            .map(|model_name| {
                Ok::<StoredRunMetadata, StoreError>(StoredRunMetadata {
                    run: id(self.run.run_id.clone())?,
                    model_name,
                    thinking_level: thinking_level_from_text(self.thinking_level)?,
                    has_reasoning,
                })
            })
            .transpose()?;
        let finished_at = optional_timestamp(self.finished_at)?;
        let mut run = self.run.into_view()?;
        run.finished_at = finished_at;
        Ok(RunSnapshot {
            run,
            metadata,
            has_reasoning,
            action_tools: Vec::new(),
        })
    }
}

/// The slim Subagent row returned by both SQL backends.
#[derive(Debug)]
pub(crate) struct SubagentReadRow {
    pub(crate) run_id: String,
    pub(crate) subagent: String,
    pub(crate) chat_id: String,
    pub(crate) bot_id: String,
    pub(crate) acting_id: String,
    pub(crate) origin: String,
    pub(crate) seq: i64,
    pub(crate) started_at: Option<i64>,
    pub(crate) status: String,
    pub(crate) subagent_title: Option<String>,
    pub(crate) result: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) step_count: i64,
    pub(crate) plan_count: i64,
    pub(crate) tainted: Option<i64>,
}

impl ActionImageRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            run_id: row.get_str("run_id")?,
            chat_id: row.get_str("chat_id")?,
            acting_id: row.get_str("acting_id")?,
            status: row.get_str("status")?,
            seq: row.get_i64("seq")?,
            image_sha256: row.get_opt_str("image_sha256")?,
        })
    }
}

impl RunIdentityRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            run_id: row.get_str("run_id")?,
            chat_id: row.get_str("chat_id")?,
            thread_id: row.get_opt_str("thread_id")?,
            bot_id: row.get_str("bot_id")?,
            acting_id: row.get_str("acting_id")?,
            subagent: row.get_opt_str("subagent")?,
            origin: row.get_str("origin")?,
            status: row.get_str("status")?,
            seq: row.get_i64("seq")?,
        })
    }
}

impl RunReadRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            run: RunRow::from_db_row(row)?,
            finished_at: row.get_opt_i64("finished_at")?,
            model_name: row.get_opt_str("model_name")?,
            thinking_level: row.get_opt_str("thinking_level")?,
            reasoning_present: row.get_int("reasoning_present")?,
        })
    }
}

impl SubagentReadRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            run_id: row.get_str("run_id")?,
            subagent: row.get_str("subagent")?,
            chat_id: row.get_str("chat_id")?,
            bot_id: row.get_str("bot_id")?,
            acting_id: row.get_str("acting_id")?,
            origin: row.get_str("origin")?,
            seq: row.get_i64("seq")?,
            started_at: row.get_opt_i64("started_at")?,
            status: row.get_str("status")?,
            subagent_title: row.get_opt_str("subagent_title")?,
            result: row.get_opt_str("result")?,
            error: row.get_opt_str("error")?,
            step_count: row.get_int("step_count")?,
            plan_count: row.get_int("plan_count")?,
            tainted: row.get_opt_int("tainted")?,
        })
    }

    pub(crate) fn into_run(self) -> Result<SubagentRun, StoreError> {
        Ok(SubagentRun {
            id: id(self.run_id)?,
            subagent: id(self.subagent)?,
            chat: id(self.chat_id)?,
            bot: id(self.bot_id)?,
            acting: id(self.acting_id)?,
            origin: scalar(self.origin)?,
            seq: seq(self.seq)?,
            started_at: optional_timestamp(self.started_at)?,
            status: scalar(self.status)?,
            title: self.subagent_title,
            result: self.result,
            error: self.error,
            steps: count(self.step_count)?,
            plan: count(self.plan_count)?,
            tainted: self.tainted.map(boolean).transpose()?,
        })
    }
}

pub(crate) const ACTIVE_RUN_STATUSES: &str = "'queued', 'running', 'waiting'";
pub(crate) const TERMINAL_RUN_STATUSES: &str = "'succeeded', 'failed', 'cancelled'";

impl MessageRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            message_id: row.get_str("message_id")?,
            chat_id: row.get_str("chat_id")?,
            thread_id: row.get_opt_str("thread_id")?,
            run_id: row.get_opt_str("run_id")?,
            author: row.get_str("author")?,
            acting_id: row.get_opt_str("acting_id")?,
            text: row.get_str("text")?,
            text_folded: row.get_str("text_folded")?,
            file_id: row.get_opt_str("file_id")?,
            card_json: row.get_opt_str("card_json")?,
            at: row.get_i64("at")?,
            seq: row.get_i64("seq")?,
            reply_to_id: row.get_opt_str("reply_to_id")?,
            handoff_json: row.get_opt_str("handoff_json")?,
            runs_json: row.get_str("runs_json")?,
            mentions_json: row.get_str("mentions_json")?,
            all_bots: row.get_int("all_bots")?,
            compacted: row.get_int("compacted")?,
            compacted_summary: row.get_opt_str("compacted_summary")?,
            automation_json: row.get_opt_str("automation_json")?,
        })
    }
}

impl ThreadRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            thread_id: row.get_str("thread_id")?,
            group_id: row.get_str("group_id")?,
            author: row.get_str("author")?,
            preview: row.get_str("preview")?,
            card_kind: row.get_opt_str("card_kind")?,
            file_id: row.get_opt_str("file_id")?,
            created: row.get_i64("created")?,
            created_seq: row.get_i64("created_seq")?,
            reply_count: row.get_int("reply_count")?,
            latest_json: row.get_opt_str("latest_json")?,
            participants_json: row.get_str("participants_json")?,
            last_activity: row.get_i64("last_activity")?,
            last_activity_seq: row.get_i64("last_activity_seq")?,
            last_run_status: row.get_str("last_run_status")?,
        })
    }
}

impl FileRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            file_id: row.get_str("file_id")?,
            chat_id: row.get_str("chat_id")?,
            name: row.get_str("name")?,
            name_folded: row.get_str("name_folded")?,
            media_type: row.get_str("media_type")?,
            sha256: row.get_str("sha256")?,
            size: row.get_i64("size")?,
            author: row.get_str("author")?,
            acting_id: row.get_opt_str("acting_id")?,
            at: row.get_i64("at")?,
            seq: row.get_i64("seq")?,
        })
    }
}

impl TaskRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            task_id: row.get_str("task_id")?,
            group_id: row.get_str("group_id")?,
            root_message_id: row.get_str("root_message_id")?,
            thread_id: row.get_str("thread_id")?,
            owner_id: row.get_str("owner_id")?,
            assignee_id: row.get_opt_str("assignee_id")?,
            state: row.get_str("state")?,
            active_run_id: row.get_opt_str("active_run_id")?,
            claimed_by_id: row.get_opt_str("claimed_by_id")?,
            created: row.get_i64("created")?,
            changed_seq: row.get_i64("changed_seq")?,
            tags_json: row.get_str("tags_json")?,
            needs_json: row.get_str("needs_json")?,
        })
    }
}

impl CompactionRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            chat_id: row.get_str("chat_id")?,
            thread_id: row.get_opt_str("thread_id")?,
            thread_key: row.get_str("thread_key")?,
            bot_id: row.get_str("bot_id")?,
            up_to_seq: row.get_i64("up_to_seq")?,
            summary: row.get_str("summary")?,
            seq: row.get_i64("seq")?,
        })
    }
}

impl RunRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            run_id: row.get_str("run_id")?,
            chat_id: row.get_str("chat_id")?,
            thread_id: row.get_opt_str("thread_id")?,
            bot_id: row.get_str("bot_id")?,
            acting_id: row.get_str("acting_id")?,
            command_id: row.get_str("command_id")?,
            message_id: row.get_str("message_id")?,
            origin: row.get_str("origin")?,
            quiet: row.get_int("quiet")?,
            standing_work_id: row.get_opt_str("standing_work_id")?,
            standing_scheduled_at: row.get_opt_i64("standing_scheduled_at")?,
            standing_command: row.get_opt_str("standing_command")?,
            standing_interval: row.get_opt_i64("standing_interval")?,
            standing_generation: row.get_opt_i64("standing_generation")?,
            standing_manual: row.get_int("standing_manual")?,
            status: row.get_str("status")?,
            started_at: row.get_opt_i64("started_at")?,
            started_seq: row.get_opt_i64("started_seq")?,
            seq: row.get_i64("seq")?,
            usage_seq: row.get_i64("usage_seq")?,
            reply_id: row.get_opt_str("reply_id")?,
            error: row.get_opt_str("error")?,
            approval_id: row.get_opt_str("approval_id")?,
            vault_request_id: row.get_opt_str("vault_request_id")?,
            question_id: row.get_opt_str("question_id")?,
            cwd: row.get_opt_str("cwd")?,
            cwd_writable: row.get_int("cwd_writable")?,
            computer_id: row.get_opt_str("computer_id")?,
            access_json: row.get_opt_str("access_json")?,
            usage_uncached_input: row.get_i64("usage_uncached_input")?,
            usage_cache_read: row.get_i64("usage_cache_read")?,
            usage_cache_write: row.get_i64("usage_cache_write")?,
            usage_output: row.get_i64("usage_output")?,
            usage_reasoning: row.get_i64("usage_reasoning")?,
            steps_json: row.get_str("steps_json")?,
            actions_json: row.get_str("actions_json")?,
            plan_json: row.get_str("plan_json")?,
            waiting_json: row.get_opt_str("waiting_json")?,
            subagent: row.get_opt_str("subagent")?,
            subagent_title: row.get_opt_str("subagent_title")?,
            subagent_parent: row.get_opt_str("subagent_parent")?,
            input: row.get_opt_str("input")?,
            result: row.get_opt_str("result")?,
            delivered: row.get_int("delivered")?,
            tainted: row.get_opt_int("tainted")?,
        })
    }
}

impl ActionRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            action_id: row.get_str("action_id")?,
            run_id: row.get_str("run_id")?,
            step: row.get_int("step")?,
            seq: row.get_i64("seq")?,
            tool: row.get_str("tool")?,
            arguments_json: row.get_str("arguments_json")?,
            server_id: row.get_opt_str("server_id")?,
            computer_id: row.get_opt_str("computer_id")?,
            skill_id: row.get_opt_str("skill_id")?,
            script: row.get_opt_str("script")?,
            script_sha256: row.get_opt_str("script_sha256")?,
            finished: row.get_int("finished")?,
            status: row.get_str("status")?,
            output: row.get_str("output")?,
            shell_json: row.get_opt_str("shell_json")?,
            truncated: row.get_int("truncated")?,
            omitted_bytes: row.get_i64("omitted_bytes")?,
            error: row.get_opt_str("error")?,
            image_sha256: row.get_opt_str("image_sha256")?,
        })
    }
}

impl PageRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            page_id: row.get_str("page_id")?,
            chat_id: row.get_str("chat_id")?,
            owner_id: row.get_str("owner_id")?,
            bot_id: row.get_str("bot_id")?,
            title: row.get_str("title")?,
            access: row.get_str("access")?,
            read_only: row.get_int("read_only")?,
            current_version: row.get_int("current_version")?,
            media_type: row.get_str("media_type")?,
            size: row.get_i64("size")?,
            sha256: row.get_str("sha256")?,
            created: row.get_i64("created")?,
            updated: row.get_i64("updated")?,
            seq: row.get_i64("seq")?,
        })
    }
}

impl RunUsageRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            bot_id: row.get_str("bot_id")?,
            started_at: row.get_i64("started_at")?,
            uncached_input: row.get_i64("uncached_input")?,
            cache_read: row.get_i64("cache_read")?,
            cache_write: row.get_i64("cache_write")?,
            output: row.get_i64("output")?,
            reasoning: row.get_i64("reasoning")?,
        })
    }
}

/// The Standing Work firing columns needed to rebuild its public history view.
#[derive(Debug)]
pub(crate) struct StandingHistoryRow {
    pub(crate) scheduled_at: i64,
    pub(crate) fired_at: i64,
    pub(crate) outcome_json: String,
    pub(crate) run_status: Option<String>,
    pub(crate) run_error: Option<String>,
}

impl StandingHistoryRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            scheduled_at: row.get_i64("scheduled_at")?,
            fired_at: row.get_i64("fired_at")?,
            outcome_json: row.get_str("outcome_json")?,
            run_status: row.get_opt_str("run_status")?,
            run_error: row.get_opt_str("run_error")?,
        })
    }
}

#[derive(Debug)]
pub(crate) struct PageVersionReadRow {
    pub(crate) page_id: String,
    pub(crate) version: i64,
    pub(crate) media_type: String,
    pub(crate) size: i64,
    pub(crate) sha256: String,
    pub(crate) at: i64,
    pub(crate) seq: i64,
}

impl PageVersionReadRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            page_id: row.get_str("page_id")?,
            version: row.get_int("version")?,
            media_type: row.get_str("media_type")?,
            size: row.get_i64("size")?,
            sha256: row.get_str("sha256")?,
            at: row.get_i64("at")?,
            seq: row.get_i64("seq")?,
        })
    }

    pub(crate) fn into_version(self) -> Result<(Id, crate::state::PageVersionView), StoreError> {
        Ok((
            id(self.page_id)?,
            crate::state::PageVersionView {
                version: count(self.version)?,
                media_type: self.media_type,
                size: u64::try_from(self.size)
                    .map_err(|_| corrupt("page version size is negative"))?,
                sha256: self.sha256,
                at: timestamp(self.at)?,
                seq: seq(self.seq)?,
            },
        ))
    }
}

#[derive(Debug)]
pub(crate) struct QuestionReadRow {
    pub(crate) question_id: String,
    pub(crate) message_id: Option<String>,
    pub(crate) run_id: String,
    pub(crate) chat_id: String,
    pub(crate) bot_id: String,
    pub(crate) acting_id: String,
    pub(crate) step: i64,
    pub(crate) call: String,
    pub(crate) input_json: String,
    pub(crate) decision_json: Option<String>,
    pub(crate) answer_id: Option<String>,
    pub(crate) expired: i64,
    pub(crate) closed: i64,
    pub(crate) expires_at: Option<i64>,
    pub(crate) seq: i64,
}

impl QuestionReadRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            question_id: row.get_str("question_id")?,
            message_id: row.get_opt_str("message_id")?,
            run_id: row.get_str("run_id")?,
            chat_id: row.get_str("chat_id")?,
            bot_id: row.get_str("bot_id")?,
            acting_id: row.get_str("acting_id")?,
            step: row.get_int("step")?,
            call: row.get_str("call")?,
            input_json: row.get_str("input_json")?,
            decision_json: row.get_opt_str("decision_json")?,
            answer_id: row.get_opt_str("answer_id")?,
            expired: row.get_int("expired")?,
            closed: row.get_int("closed")?,
            expires_at: row.get_opt_i64("expires_at")?,
            seq: row.get_i64("seq")?,
        })
    }

    pub(crate) fn into_view(self) -> Result<crate::state::QuestionView, StoreError> {
        Ok(crate::state::QuestionView {
            question: id(self.question_id)?,
            message: id(self
                .message_id
                .ok_or_else(|| corrupt("question row is missing message_id"))?)?,
            run: id(self.run_id)?,
            chat: id(self.chat_id)?,
            bot: id(self.bot_id)?,
            acting: id(self.acting_id)?,
            step: count(self.step)?,
            index: 0,
            call: self.call,
            input: json(&self.input_json)?,
            decision: optional_json(self.decision_json)?,
            answer: optional_id(self.answer_id)?,
            expired: boolean(self.expired)?,
            closed: boolean(self.closed)?,
            expires_at: self.expires_at.map(timestamp).transpose()?,
            seq: seq(self.seq)?,
        })
    }
}

#[derive(Debug)]
pub(crate) struct MessageCursorReadRow {
    pub(crate) chat_id: String,
    pub(crate) message_id: String,
    pub(crate) seq: i64,
    pub(crate) at: i64,
    pub(crate) thread_id: Option<String>,
    pub(crate) author: String,
    pub(crate) reply_to_id: Option<String>,
    pub(crate) handoff_json: Option<String>,
    pub(crate) text: String,
    pub(crate) file_id: Option<String>,
    pub(crate) card_json: Option<String>,
}

impl MessageCursorReadRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            chat_id: row.get_str("chat_id")?,
            message_id: row.get_str("message_id")?,
            seq: row.get_i64("seq")?,
            at: row.get_i64("at")?,
            thread_id: row.get_opt_str("thread_id")?,
            author: row.get_str("author")?,
            reply_to_id: row.get_opt_str("reply_to_id")?,
            handoff_json: row.get_opt_str("handoff_json")?,
            text: row.get_str("text")?,
            file_id: row.get_opt_str("file_id")?,
            card_json: row.get_opt_str("card_json")?,
        })
    }

    pub(crate) fn into_view(self) -> Result<MessageView, StoreError> {
        Ok(MessageView {
            id: id(self.message_id)?,
            chat: id(self.chat_id)?,
            author: json(&self.author)?,
            acting: None,
            text: self.text,
            file: optional_id(self.file_id)?,
            card: optional_json(self.card_json)?,
            app_context: Vec::new(),
            at: timestamp(self.at)?,
            seq: seq(self.seq)?,
            run: None,
            runs: Vec::new(),
            mentions: Vec::new(),
            all_bots: false,
            thread_id: optional_id(self.thread_id)?,
            reply_to: optional_id(self.reply_to_id)?,
            handoff: optional_json(self.handoff_json)?,
            compacted: Some(false),
            compacted_summary: None,
            run_summary: None,
            // A cursor row keeps only the fields a history window needs; a
            // Message compacted out of `proj_messages` has no attribution left.
            automation: None,
        })
    }
}

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

fn id(text: String) -> Result<Id, StoreError> {
    text.parse().map_err(|_| corrupt("id is not a UUID"))
}

pub(crate) fn optional_id(text: Option<String>) -> Result<Option<Id>, StoreError> {
    text.map(id).transpose()
}

fn timestamp(value: i64) -> Result<Timestamp, StoreError> {
    Timestamp::from_microseconds(value).ok_or_else(|| corrupt("timestamp is out of range"))
}

fn optional_timestamp(value: Option<i64>) -> Result<Option<Timestamp>, StoreError> {
    value.map(timestamp).transpose()
}

fn seq(value: i64) -> Result<Seq, StoreError> {
    Seq::from_i64(value).ok_or_else(|| corrupt("sequence is out of range"))
}

fn optional_seq(value: Option<i64>) -> Result<Option<Seq>, StoreError> {
    value.map(seq).transpose()
}

fn boolean(value: i64) -> Result<bool, StoreError> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(corrupt("projection boolean is not zero or one")),
    }
}

fn count(value: i64) -> Result<u32, StoreError> {
    u32::try_from(value).map_err(|_| corrupt("projection count is out of range"))
}

pub(crate) fn total(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| corrupt("projection count is negative"))
}

fn bytes(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| corrupt("projection byte count is negative"))
}

impl PushRun {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        let origin = row.get_str("origin")?;
        Ok(Self {
            id: id(row.get_str("run_id")?)?,
            chat: id(row.get_str("chat_id")?)?,
            thread: optional_id(row.get_opt_str("thread_id")?)?,
            bot: id(row.get_str("bot_id")?)?,
            acting: id(row.get_str("acting_id")?)?,
            message: id(row.get_str("message_id")?)?,
            source_reply_to: optional_id(row.get_opt_str("source_reply_to_id")?)?,
            origin: scalar(origin)?,
            quiet: boolean(row.get_int("quiet")?)?,
            subagent: optional_id(row.get_opt_str("subagent")?)?,
            subagent_parent: optional_id(row.get_opt_str("subagent_parent")?)?,
            reply: optional_id(row.get_opt_str("reply_id")?)?,
        })
    }
}

impl PushMessage {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        let author = row.get_str("author")?;
        let mentions = row.get_str("mentions_json")?;
        Ok(Self {
            id: id(row.get_str("message_id")?)?,
            chat: id(row.get_str("chat_id")?)?,
            thread: optional_id(row.get_opt_str("thread_id")?)?,
            author: json(&author)?,
            mentions: json(&mentions)?,
            reply_to: optional_id(row.get_opt_str("reply_to_id")?)?,
        })
    }
}

pub(crate) fn push_bot_name_from_row(row: &DbRow) -> Result<(Id, String), StoreError> {
    // Push needs only the display name. Validate the authoritative DTO version
    // and row identity without decoding or returning instructions and the rest
    // of the Bot configuration.
    let bot = id(row.get_str("entity_id")?)?;
    let dto_version = row.get_int("dto_version")?;
    if dto_version != i64::from(ENTITY_DTO_VERSION) {
        return Err(corrupt("a projected Bot has an unsupported DTO version"));
    }
    let entity = row.get_opt_str("entity")?;
    let identity = row.get_opt_str("identity")?;
    if entity.as_deref() != Some(EntityKindName::Bot.as_str())
        || identity.as_deref() != Some(bot.to_string().as_str())
    {
        return Err(corrupt("a projected Bot identity does not match its row"));
    }
    let name_type = row.get_opt_str("name_type")?;
    let name = row.get_opt_str("name")?;
    if name_type.as_deref() != Some("string") {
        return Err(corrupt("a projected Bot has no string name"));
    }
    let name = name.ok_or_else(|| corrupt("a projected Bot has no name"))?;
    Ok((bot, name))
}

impl ProjectionRecentRun {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, StoreError> {
        let status = row.get_str("status")?;
        let usage = Usage {
            uncached_input: bytes(row.get_i64("usage_uncached_input")?)?,
            cache_read: bytes(row.get_i64("usage_cache_read")?)?,
            cache_write: bytes(row.get_i64("usage_cache_write")?)?,
            output: bytes(row.get_i64("usage_output")?)?,
            reasoning: bytes(row.get_i64("usage_reasoning")?)?,
        };
        Ok(Self {
            id: id(row.get_str("run_id")?)?,
            bot: id(row.get_str("bot_id")?)?,
            status: scalar(status)?,
            queued_seq: seq(row.get_i64("seq")?)?,
            started_seq: optional_seq(row.get_opt_i64("started_seq")?)?,
            usage: Some(usage),
        })
    }
}

pub(crate) fn run_status_count_from_row(row: &DbRow) -> Result<(RunStatus, u64), StoreError> {
    let status = scalar(row.get_str("status")?)?;
    let count = u64::try_from(row.get_i64("count")?)
        .map_err(|_| corrupt("projected Run count is negative"))?;
    Ok((status, count))
}

fn json<T: DeserializeOwned>(text: &str) -> Result<T, StoreError> {
    serde_json::from_str(text)
        .map_err(|error| corrupt(format!("projection JSON is invalid: {error}")))
}

pub(crate) fn scalar<T: DeserializeOwned>(text: String) -> Result<T, StoreError> {
    serde_json::from_value(Value::String(text))
        .map_err(|error| corrupt(format!("projection scalar is invalid: {error}")))
}

fn optional_json<T: DeserializeOwned>(text: Option<String>) -> Result<Option<T>, StoreError> {
    text.map(|text| json(&text)).transpose()
}

/// One projected candidate, decoded without trusting malformed legacy JSON.
#[derive(Debug)]
pub(crate) enum StandingBaselineCandidate {
    /// The firing proves baseline ownership; the last Action may still omit a shell.
    Shell(Option<neha::computer::ShellOutput>),
    /// A malformed candidate makes the projection fall back to Hot state.
    Invalid,
}

/// Decodes the same Checked/Started proof that Hot `standing_check_is_baseline`
/// uses. A malformed outcome makes the projection fall back rather than guess.
pub(crate) fn standing_baseline_runs(
    outcomes: impl IntoIterator<Item = String>,
) -> Option<HashSet<Id>> {
    let mut runs = HashSet::new();
    for outcome in outcomes {
        let Ok(outcome) = serde_json::from_str::<StandingOutcome>(&outcome) else {
            return None;
        };
        match outcome {
            StandingOutcome::Checked { run } => {
                runs.insert(run);
            }
            StandingOutcome::Started {
                check: Some(check), ..
            } => {
                runs.insert(check);
            }
            StandingOutcome::Started { check: None, .. } | StandingOutcome::Skipped { .. } => {}
        }
    }
    Some(runs)
}

/// One coarse baseline candidate before Watcher identity is compared.
#[derive(Debug)]
pub(crate) struct StandingBaselineCandidateRow {
    pub(crate) run_id: String,
    pub(crate) actions_json: String,
    pub(crate) standing_command: Option<String>,
    pub(crate) standing_interval: Option<i64>,
    pub(crate) standing_generation: Option<i64>,
    pub(crate) standing_manual: Option<i64>,
}

impl StandingBaselineCandidateRow {
    pub(crate) fn from_db_row(row: &DbRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            run_id: row.get_str("run_id")?,
            actions_json: row.get_str("actions_json")?,
            standing_command: row.get_opt_str("standing_command")?,
            standing_interval: row.get_opt_i64("standing_interval")?,
            standing_generation: row.get_opt_i64("standing_generation")?,
            standing_manual: row.get_opt_int("standing_manual")?,
        })
    }
}

/// Selects a projected baseline without allowing an older complete row to hide
/// a newer legacy row whose Watcher identity cannot be compared.
pub(crate) fn standing_baseline_from_rows(
    rows: impl IntoIterator<Item = StandingBaselineCandidateRow>,
    outcomes: impl IntoIterator<Item = String>,
    request: &StandingBaselineRequest,
) -> Option<neha::computer::ShellOutput> {
    let (command, interval, generation) = request.comparable_identity()?;
    let manual = i64::from(request.manual);
    let rows = rows.into_iter().collect::<Vec<_>>();
    if rows.iter().any(|row| {
        row.standing_command.is_none()
            || row.standing_interval.is_none()
            || row.standing_generation.is_none()
            || row.standing_manual.is_none()
    }) {
        return None;
    }
    let baselines = standing_baseline_runs(outcomes)?;
    for row in rows {
        if row.standing_command.as_deref() != Some(command)
            || row.standing_interval != Some(interval)
            || row.standing_generation != Some(generation)
            || row.standing_manual != Some(manual)
        {
            continue;
        }
        let Ok(run) = row.run_id.parse::<Id>() else {
            return None;
        };
        if !baselines.contains(&run) {
            continue;
        }
        match standing_baseline_shell(row.run_id, row.actions_json) {
            StandingBaselineCandidate::Shell(shell) => {
                if shell.is_some() {
                    return shell;
                }
            }
            StandingBaselineCandidate::Invalid => return None,
        }
    }
    None
}

pub(crate) fn standing_baseline_shell(
    run_id: String,
    actions_json: String,
) -> StandingBaselineCandidate {
    if run_id.parse::<Id>().is_err() {
        return StandingBaselineCandidate::Invalid;
    }
    let Ok(actions) = serde_json::from_str::<Vec<ActionDto>>(&actions_json) else {
        return StandingBaselineCandidate::Invalid;
    };
    StandingBaselineCandidate::Shell(
        actions
            .last()
            .and_then(|action| action.shell.as_deref().cloned()),
    )
}

impl MessageRow {
    pub(crate) fn into_view(self) -> Result<MessageView, StoreError> {
        Ok(MessageView {
            id: id(self.message_id)?,
            chat: id(self.chat_id)?,
            author: json(&self.author)?,
            acting: optional_id(self.acting_id)?,
            text: self.text,
            file: optional_id(self.file_id)?,
            card: optional_json(self.card_json)?,
            at: timestamp(self.at)?,
            seq: seq(self.seq)?,
            run: optional_id(self.run_id)?,
            runs: json(&self.runs_json)?,
            mentions: json(&self.mentions_json)?,
            all_bots: boolean(self.all_bots)?,
            thread_id: optional_id(self.thread_id)?,
            reply_to: optional_id(self.reply_to_id)?,
            handoff: optional_json(self.handoff_json)?,
            compacted: Some(boolean(self.compacted)?),
            compacted_summary: self.compacted_summary,
            run_summary: None,
            automation: optional_json(self.automation_json)?,

            app_context: Vec::new(),
        })
    }
}

impl ThreadRow {
    pub(crate) fn into_snapshot(self) -> Result<ThreadSnapshot, StoreError> {
        let status = scalar(self.last_run_status)?;
        Ok(ThreadSnapshot {
            status,
            thread: ThreadView {
                id: id(self.thread_id)?,
                chat: id(self.group_id)?,
                author: json(&self.author)?,
                preview: self.preview,
                card: self.card_kind,
                file: optional_id(self.file_id)?,
                created: timestamp(self.created)?,
                created_seq: seq(self.created_seq)?,
                reply_count: count(self.reply_count)?,
                latest: optional_json(self.latest_json)?,
                participants: json(&self.participants_json)?,
                last_activity: timestamp(self.last_activity)?,
                last_activity_seq: seq(self.last_activity_seq)?,
            },
        })
    }
}

impl FileRow {
    pub(crate) fn into_view(self) -> Result<FileView, StoreError> {
        Ok(FileView {
            id: id(self.file_id)?,
            chat: id(self.chat_id)?,
            name: self.name,
            media_type: self.media_type,
            size: bytes(self.size)?,
            sha256: self.sha256,
            author: json(&self.author)?,
            acting: optional_id(self.acting_id)?,
            at: timestamp(self.at)?,
            seq: seq(self.seq)?,
        })
    }
}

impl TaskRow {
    pub(crate) fn into_view(self) -> Result<TaskView, StoreError> {
        Ok(TaskView {
            task: id(self.task_id)?,
            group: id(self.group_id)?,
            root_message: id(self.root_message_id)?,
            thread: id(self.thread_id)?,
            owner: id(self.owner_id)?,
            assignee: optional_id(self.assignee_id)?,
            tags: json(&self.tags_json)?,
            needs: json(&self.needs_json)?,
            state: scalar(self.state)?,
            active_run: optional_id(self.active_run_id)?,
            claimed_by: optional_id(self.claimed_by_id)?,
            created: timestamp(self.created)?,
            changed_seq: seq(self.changed_seq)?,
        })
    }
}

impl CompactionRow {
    pub(crate) fn into_view(self) -> Result<CompactionView, StoreError> {
        Ok(CompactionView {
            chat: id(self.chat_id)?,
            thread: optional_id(self.thread_id)?,
            bot: id(self.bot_id)?,
            up_to_seq: seq(self.up_to_seq)?,
            summary: self.summary,
            seq: seq(self.seq)?,
        })
    }
}

impl StandingHistoryRow {
    pub(crate) fn into_view(self) -> Result<StandingWorkFireView, StoreError> {
        Ok(StandingWorkFireView {
            scheduled_at: timestamp(self.scheduled_at)?,
            fired_at: timestamp(self.fired_at)?,
            outcome: json(&self.outcome_json)?,
            run_status: self.run_status.map(scalar).transpose()?,
            run_error: self.run_error,
        })
    }
}

impl RunRow {
    pub(crate) fn into_view(self) -> Result<RunView, StoreError> {
        let usage = Usage {
            uncached_input: bytes(self.usage_uncached_input)?,
            cache_read: bytes(self.usage_cache_read)?,
            cache_write: bytes(self.usage_cache_write)?,
            output: bytes(self.usage_output)?,
            reasoning: bytes(self.usage_reasoning)?,
        };
        Ok(RunView {
            cwd_configured: false,
            id: id(self.run_id)?,
            chat: id(self.chat_id)?,
            bot: id(self.bot_id)?,
            acting: id(self.acting_id)?,
            command: id(self.command_id)?,
            settles_command: false,
            allow_silent: false,
            origin: scalar(self.origin)?,
            standing_work: optional_id(self.standing_work_id)?,
            quiet: boolean(self.quiet)?,
            standing_command: self.standing_command,
            standing_interval: self.standing_interval.map(bytes).transpose()?,
            standing_generation: self.standing_generation.map(bytes).transpose()?,
            standing_scheduled_at: optional_timestamp(self.standing_scheduled_at)?,
            standing_manual: boolean(self.standing_manual)?,
            standing_instruction: None,
            session_time_zone: None,
            budget_deadline: None,
            message: id(self.message_id)?,
            thread_id: optional_id(self.thread_id)?,
            subagent: optional_id(self.subagent)?,
            subagent_title: self.subagent_title,
            subagent_parent: optional_id(self.subagent_parent)?,
            input: self.input,
            result: self.result,
            delivered: boolean(self.delivered)?,
            seq: seq(self.seq)?,
            started: optional_seq(self.started_seq)?,
            started_at: optional_timestamp(self.started_at)?,
            // RunRow has no physical end-time column. RunReadRow fills this
            // from the RunFinished event at usage_seq; RunShow skips the field.
            finished_at: None,
            status: scalar(self.status)?,
            reply: optional_id(self.reply_id)?,
            usage: Some(usage),
            usage_seq: seq(self.usage_seq)?,
            error: self.error,
            approval: optional_id(self.approval_id)?,
            vault_request: optional_id(self.vault_request_id)?,
            question: optional_id(self.question_id)?,
            cwd: self.cwd,
            cwd_writable: boolean(self.cwd_writable)?,
            once_grant: None,
            once_read_grant: None,
            computer: optional_id(self.computer_id)?,
            access: optional_json(self.access_json)?,
            tainted: self.tainted.map(boolean).transpose()?,
            steps: json::<Vec<StepDto>>(&self.steps_json)?
                .into_iter()
                .map(StepView::from)
                .collect(),
            actions: json::<Vec<ActionDto>>(&self.actions_json)?
                .into_iter()
                .map(ActionView::from)
                .collect(),
            plan: json(&self.plan_json)?,
            waiting: optional_json(self.waiting_json)?,
        })
    }
}

impl ActionRow {
    pub(crate) fn into_view(self) -> Result<ActionView, StoreError> {
        Ok(ActionView {
            id: id(self.action_id)?,
            step: u32::try_from(self.step)
                .map_err(|_| corrupt("projection action step is out of range"))?,
            tool: self.tool,
            arguments: json(&self.arguments_json)?,
            server: optional_id(self.server_id)?,
            computer: optional_id(self.computer_id)?,
            skill: optional_id(self.skill_id)?,
            script: self.script,
            script_sha256: self.script_sha256,
            finished: boolean(self.finished)?,
            status: scalar(self.status)?,
            output: self.output,
            shell: optional_json(self.shell_json)?,
            truncated: boolean(self.truncated)?,
            omitted_bytes: bytes(self.omitted_bytes)?,
            error: self.error,
            image: self.image_sha256,
        })
    }
}

impl PageRow {
    pub(crate) fn into_view(self) -> Result<PageView, StoreError> {
        Ok(PageView {
            id: id(self.page_id)?,
            chat: id(self.chat_id)?,
            owner: id(self.owner_id)?,
            bot: id(self.bot_id)?,
            title: self.title,
            access: json(&self.access)?,
            read_only: boolean(self.read_only)?,
            current_version: count(self.current_version)?,
            media_type: self.media_type,
            size: bytes(self.size)?,
            sha256: self.sha256,
            created: timestamp(self.created)?,
            updated: timestamp(self.updated)?,
            seq: seq(self.seq)?,
        })
    }
}

pub(crate) fn page_summary(page: PageView, account: Id) -> PageSummary {
    PageSummary {
        id: page.id,
        chat: page.chat,
        title: page.title,
        current_version: page.current_version,
        owner: page.owner,
        bot: page.bot,
        access: page.access,
        shared: page.owner != account,
        updated: page.updated,
    }
}

pub(crate) fn bot_usages(
    rows: Vec<RunUsageRow>,
    now: Timestamp,
) -> Result<HashMap<Id, BotUsage>, StoreError> {
    const DAY_MICROS: i64 = 24 * 60 * 60 * 1_000_000;
    let seven_days = now.as_microseconds().saturating_sub(7 * DAY_MICROS);
    let thirty_days = now.as_microseconds().saturating_sub(30 * DAY_MICROS);
    let mut usages: HashMap<Id, BotUsage> = HashMap::new();
    for row in rows {
        let bot = id(row.bot_id)?;
        let started = timestamp(row.started_at)?;
        let usage = Usage {
            uncached_input: bytes(row.uncached_input)?,
            cache_read: bytes(row.cache_read)?,
            cache_write: bytes(row.cache_write)?,
            output: bytes(row.output)?,
            reasoning: bytes(row.reasoning)?,
        };
        let aggregate = usages.entry(bot).or_default();
        aggregate.since = Some(aggregate.since.map_or(started, |since| since.min(started)));
        // `Usage` addition saturates. Folding rows in Rust avoids SQLite's
        // integer-overflow error and PostgreSQL NUMERIC-to-BIGINT overflow.
        aggregate.total += usage;
        let started = started.as_microseconds();
        if started <= now.as_microseconds() && started >= thirty_days {
            aggregate.last_30_days += usage;
            if started >= seven_days {
                aggregate.last_7_days += usage;
            }
        }
    }
    Ok(usages)
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct HistoryFixture {
    pub(crate) user: Id,
    pub(crate) computer: Id,
    pub(crate) bot: Id,
    pub(crate) chat: Id,
    pub(crate) message: Id,
    pub(crate) run: Id,
    pub(crate) command: Id,
    pub(crate) initial_message_seq: Seq,
    pub(crate) file: Id,
    pub(crate) update_message: Id,
    pub(crate) child: Id,
    pub(crate) subagent: Id,
}

#[cfg(test)]
pub(crate) fn history_fixture_events() -> (Vec<EventDraft>, HistoryFixture) {
    let fixture = HistoryFixture {
        user: Id::new(),
        computer: Id::new(),
        bot: Id::new(),
        chat: Id::new(),
        message: Id::new(),
        run: Id::new(),
        command: Id::new(),
        initial_message_seq: Seq::from_i64(5).unwrap(),
        file: Id::new(),
        update_message: Id::new(),
        child: Id::new(),
        subagent: Id::new(),
    };
    let draft = |kind, author, acting: Option<Id>, data| {
        let draft = EventDraft::new(kind, author, data);
        match acting {
            Some(acting) => draft.acting(acting),
            None => draft,
        }
    };
    let events = vec![
        draft(
            EventKind::UserJoined,
            Author::User(fixture.user),
            None,
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
        ),
        draft(
            EventKind::ComputerCreated,
            Author::User(fixture.user),
            None,
            serde_json::json!({
                "computer": fixture.computer,
                "owner": fixture.user,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
        ),
        draft(
            EventKind::BotCreated,
            Author::User(fixture.user),
            None,
            serde_json::json!({
                "bot": fixture.bot,
                "owner": fixture.user,
                "name": "Scout",
                "computer": fixture.computer,
                "chat": fixture.chat,
            }),
        ),
        draft(
            EventKind::ChatCreated,
            Author::User(fixture.user),
            None,
            serde_json::json!({"chat": fixture.chat, "owner": fixture.user, "bot": fixture.bot}),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(fixture.user),
            None,
            serde_json::json!({
                "message": fixture.message,
                "chat": fixture.chat,
                "text": "before",
            }),
        ),
        draft(
            EventKind::RunQueued,
            Author::Bot(fixture.bot),
            Some(fixture.user),
            serde_json::json!({
                "run": fixture.run,
                "chat": fixture.chat,
                "bot": fixture.bot,
                "command": fixture.command,
                "message": fixture.message,
            }),
        ),
        draft(
            EventKind::RunStarted,
            Author::Bot(fixture.bot),
            Some(fixture.user),
            serde_json::json!({
                "run": fixture.run,
                "chat": fixture.chat,
                "bot": fixture.bot,
                "command": fixture.command,
                "message": fixture.message,
            }),
        ),
    ];
    (events, fixture)
}

#[cfg(test)]
pub(crate) fn history_update_events(
    fixture: &HistoryFixture,
) -> (Vec<EventDraft>, Vec<EventDraft>) {
    let draft = |kind, author, acting: Option<Id>, data| {
        let draft = EventDraft::new(kind, author, data);
        match acting {
            Some(acting) => draft.acting(acting),
            None => draft,
        }
    };
    let content = vec![
        draft(
            EventKind::FileAdded,
            Author::User(fixture.user),
            None,
            serde_json::json!({
                "file": fixture.file,
                "chat": fixture.chat,
                "name": "after.txt",
                "media_type": "text/plain",
                "sha256": "a".repeat(64),
                "size": 5,
            }),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(fixture.user),
            None,
            serde_json::json!({
                "message": fixture.update_message,
                "chat": fixture.chat,
                "text": "after",
                "file": fixture.file,
            }),
        ),
    ];
    let subagent = vec![
        draft(
            EventKind::ChatCompacted,
            Author::Bot(fixture.bot),
            Some(fixture.user),
            serde_json::json!({
                "chat": fixture.chat,
                "bot": fixture.bot,
                "up_to_seq": fixture.initial_message_seq,
                "summary": "after summary",
            }),
        ),
        draft(
            EventKind::RunQueued,
            Author::Bot(fixture.bot),
            Some(fixture.user),
            serde_json::json!({
                "run": fixture.child,
                "chat": fixture.chat,
                "bot": fixture.bot,
                "command": fixture.child,
                "message": fixture.message,
                "settles_command": false,
                "origin": "subagent",
                "subagent": fixture.subagent,
                "subagent_title": "Research",
                "subagent_parent": fixture.run,
                "input": "Find X",
            }),
        ),
    ];
    (content, subagent)
}

#[cfg(test)]
pub(crate) mod standing_baseline_fixture {
    use super::*;
    use serde_json::json;

    #[derive(Clone, Debug)]
    pub(crate) struct Seed {
        pub(crate) run: Id,
        pub(crate) scheduled_at: i64,
        pub(crate) firing_scheduled_at: i64,
        pub(crate) seq: i64,
        pub(crate) command: Option<&'static str>,
        pub(crate) interval: Option<i64>,
        pub(crate) generation: Option<i64>,
        pub(crate) manual: i64,
        pub(crate) quiet: i64,
        pub(crate) status: &'static str,
        pub(crate) outcome_json: Option<String>,
        pub(crate) actions_json: String,
        pub(crate) legacy: bool,
    }

    impl Seed {
        fn new(
            run: Id,
            scheduled_at: i64,
            seq: i64,
            outcome: Option<StandingOutcome>,
            outputs: &[Option<&str>],
        ) -> Self {
            Self {
                run,
                scheduled_at,
                firing_scheduled_at: scheduled_at,
                seq,
                command: Some("check"),
                interval: Some(300),
                generation: Some(0),
                manual: 0,
                quiet: 1,
                status: "succeeded",
                outcome_json: outcome.map(|outcome| serde_json::to_string(&outcome).unwrap()),
                actions_json: json!(
                    outputs
                        .iter()
                        .map(|output| match output {
                            Some(stdout) => json!({"shell": {
                                "exit_code": 0,
                                "stdout_sha256": "a".repeat(64),
                                "stdout": stdout,
                                "stdout_truncated": false,
                                "stdout_complete": true,
                            }}),
                            None => json!({}),
                        })
                        .collect::<Vec<_>>()
                )
                .to_string(),
                legacy: false,
            }
        }
    }

    pub(crate) struct Fixture {
        pub(crate) work: Id,
        pub(crate) current_run: Id,
        pub(crate) seeds: Vec<Seed>,
    }

    impl Fixture {
        pub(crate) fn request(&self, seq: i64, manual: bool) -> StandingBaselineRequest {
            StandingBaselineRequest {
                work: self.work,
                current_run: self.current_run,
                command: Some("check".to_owned()),
                interval: Some(300),
                generation: Some(0),
                manual,
                scheduled_at: Timestamp::from_microseconds(1_000).unwrap(),
                seq: Seq::from_i64(seq).unwrap(),
            }
        }
    }

    pub(crate) fn contract_fixture() -> Fixture {
        let same_time = Id::new();
        let started = Id::new();
        let tie = Id::new();
        let older = Id::new();
        let manual = Id::new();
        let mut seeds = vec![
            Seed::new(
                same_time,
                1_000,
                99,
                Some(StandingOutcome::Checked { run: same_time }),
                &[Some("same-time")],
            ),
            Seed::new(
                started,
                950,
                40,
                Some(StandingOutcome::Started {
                    run: Id::new(),
                    check: Some(started),
                }),
                &[Some("first"), Some("last")],
            ),
            Seed::new(
                tie,
                950,
                30,
                Some(StandingOutcome::Checked { run: tie }),
                &[Some("tie-loser")],
            ),
            Seed::new(
                older,
                900,
                20,
                Some(StandingOutcome::Checked { run: older }),
                &[Some("older")],
            ),
            Seed::new(
                manual,
                980,
                50,
                Some(StandingOutcome::Checked { run: manual }),
                &[Some("manual")],
            ),
        ];
        seeds[4].manual = 1;
        seeds[2].firing_scheduled_at = 951;
        let mut decoys = Vec::new();
        for index in 0..7 {
            let run = Id::new();
            decoys.push(Seed::new(
                run,
                995,
                90,
                Some(StandingOutcome::Checked { run }),
                &[Some("decoy")],
            ));
            let seed = decoys.last_mut().expect("decoy");
            seed.firing_scheduled_at = 2_000 + index as i64;
            match index {
                0 => seed.command = Some("other"),
                1 => seed.interval = Some(301),
                2 => seed.generation = Some(1),
                3 => seed.manual = 1,
                4 => seed.quiet = 0,
                5 => seed.status = "running",
                6 => seed.scheduled_at = 1_100,
                _ => unreachable!(),
            }
        }
        let missing_firing = Id::new();
        decoys.push(Seed::new(missing_firing, 960, 80, None, &[Some("missing")]));
        decoys.push(Seed::new(
            Id::new(),
            970,
            70,
            Some(StandingOutcome::Started {
                run: Id::new(),
                check: None,
            }),
            &[Some("not-a-check")],
        ));
        seeds.extend(decoys);
        Fixture {
            work: Id::new(),
            current_run: Id::new(),
            seeds,
        }
    }

    pub(crate) fn legacy_fixture() -> Fixture {
        let run = Id::new();
        let mut seed = Seed::new(
            run,
            900,
            20,
            Some(StandingOutcome::Checked { run }),
            &[Some("legacy")],
        );
        seed.legacy = true;
        Fixture {
            work: Id::new(),
            current_run: Id::new(),
            seeds: vec![seed],
        }
    }

    pub(crate) fn mixed_legacy_fixture() -> Fixture {
        let older = Id::new();
        let newer = Id::new();
        let mut legacy = Seed::new(
            newer,
            990,
            90,
            Some(StandingOutcome::Checked { run: newer }),
            &[Some("newer-legacy")],
        );
        legacy.legacy = true;
        Fixture {
            work: Id::new(),
            current_run: Id::new(),
            seeds: vec![
                Seed::new(
                    older,
                    900,
                    20,
                    Some(StandingOutcome::Checked { run: older }),
                    &[Some("older-complete")],
                ),
                legacy,
            ],
        }
    }

    pub(crate) fn manual_fixture() -> Fixture {
        let run = Id::new();
        let mut seed = Seed::new(
            run,
            980,
            50,
            Some(StandingOutcome::Checked { run }),
            &[Some("manual")],
        );
        seed.manual = 1;
        Fixture {
            work: Id::new(),
            current_run: Id::new(),
            seeds: vec![seed],
        }
    }

    pub(crate) fn malformed_fixture(actions: bool) -> Fixture {
        let older = Id::new();
        let broken = Id::new();
        let mut seed = Seed::new(
            broken,
            990,
            90,
            Some(StandingOutcome::Checked { run: broken }),
            &[Some("broken")],
        );
        if actions {
            seed.actions_json = "{not json".to_owned();
        } else {
            seed.outcome_json = Some("{not json".to_owned());
        }
        Fixture {
            work: Id::new(),
            current_run: Id::new(),
            seeds: vec![
                seed,
                Seed::new(
                    older,
                    900,
                    20,
                    Some(StandingOutcome::Checked { run: older }),
                    &[Some("older")],
                ),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::StandingOutcome;

    use super::{push_bot_name_from_row, search_like_pattern, sqlite_fts_query};

    #[test]
    fn search_quotes_keep_literal_punctuation() {
        assert_eq!(sqlite_fts_query("budget"), "\"budget\"");
        assert_eq!(sqlite_fts_query("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(sqlite_fts_query("%_\\"), "\"%_\\\"");
        assert_eq!(search_like_pattern("%_\\"), "%\\%\\_\\\\%");
    }

    #[test]
    fn standing_baseline_requires_firing_proof_and_uses_the_last_action() {
        let run = Id::new();
        let started = StandingOutcome::Started {
            run: Id::new(),
            check: Some(run),
        };
        let actions = serde_json::json!([
            {"shell": {"exit_code": 0, "stdout_sha256": "a".repeat(64), "stdout": "first", "stdout_truncated": false, "stdout_complete": true}},
            {"shell": {"exit_code": 0, "stdout_sha256": "b".repeat(64), "stdout": "last", "stdout_truncated": false, "stdout_complete": true}},
        ])
        .to_string();
        let baselines = super::standing_baseline_runs([
            serde_json::to_string(&started).unwrap(),
            serde_json::to_string(&StandingOutcome::Checked { run }).unwrap(),
            serde_json::to_string(&StandingOutcome::Started {
                run: Id::new(),
                check: None,
            })
            .unwrap(),
        ])
        .unwrap();
        assert_eq!(baselines, [run].into_iter().collect());
        assert!(matches!(
            super::standing_baseline_shell(run.to_string(), actions),
            super::StandingBaselineCandidate::Shell(Some(shell)) if shell.stdout == "last"
        ));
        assert!(super::standing_baseline_runs(["{not json".to_owned()]).is_none());
    }

    #[tokio::test]
    async fn push_bot_names_require_the_current_dto_and_matching_identity() {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        let bot = Id::new();
        for (version, entity, identity, name_type, valid) in [
            (
                1_i64,
                Some("bot"),
                Some(bot.to_string()),
                Some("string"),
                true,
            ),
            (
                2_i64,
                Some("bot"),
                Some(bot.to_string()),
                Some("string"),
                false,
            ),
            (
                1_i64,
                Some("user"),
                Some(bot.to_string()),
                Some("string"),
                false,
            ),
            (
                1_i64,
                Some("bot"),
                Some(Id::new().to_string()),
                Some("string"),
                false,
            ),
            (
                1_i64,
                Some("bot"),
                Some(bot.to_string()),
                Some("number"),
                false,
            ),
        ] {
            let row = sqlx::query(
                "SELECT ? AS entity_id, ? AS dto_version, ? AS entity, \
                 ? AS identity, ? AS name, ? AS name_type",
            )
            .bind(bot.to_string())
            .bind(version)
            .bind(entity)
            .bind(identity)
            .bind(Some("Scout"))
            .bind(name_type)
            .fetch_one(&pool)
            .await
            .unwrap();
            let decoded = push_bot_name_from_row(&crate::db::DbRow::Sqlite(row));
            if valid {
                assert_eq!(decoded.unwrap(), (bot, "Scout".to_owned()));
            } else {
                assert!(decoded.is_err());
            }
        }
        pool.close().await;
    }
}
