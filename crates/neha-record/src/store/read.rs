//! Backend-neutral projection reads and their row-to-domain decoding.
//!
//! SQL backends return the authoritative projection rows. Commands apply the
//! current Hot ACL after this snapshot read and recheck resource presence before
//! answering, so a deletion that won the race fails closed.

use std::collections::{BTreeMap, HashMap, HashSet};
#[cfg(any(test, feature = "test-support"))]
use std::sync::{Arc, LazyLock, Mutex};

#[cfg(any(test, feature = "test-support"))]
use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::record::{Author, Event, EventKind, RunOrigin, RunStatus, StandingOutcome};
use neha::seq::Seq;
use neha::surface::{PageSummary, PageView};
use neha::time::Timestamp;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::entities::StepDto;
use crate::projection::{
    ActionRow, CompactionRow, FileRow, MemoryRow, MessageRow, PageRow, RunRow, TaskRow, ThreadRow,
    VaultRequestRow,
};
use crate::state::{
    ActionView, BotUsage, ChatStatus, CompactionView, FileView, HistoryKey, LastMessagePreview,
    MemoryView, MessageView, RunView, StandingWorkFireView, State, StepView, TaskView, ThreadView,
    VaultRequestView,
};
use neha::usage::Usage;

use super::StoreReader;
use crate::store::{StoreError, StoredRunMetadata, thinking_level_from_text};

/// Maximum rows one keyset-paginated read fetches per SQL statement.
pub const READ_BATCH_ROWS: usize = 500;

/// Default newest rows one bounded Question or Vault-request listing returns.
pub const DEFAULT_HISTORY_LIST_ROWS: usize = 200;

/// Maximum newest rows one bounded Question or Vault-request listing returns.
pub const MAX_HISTORY_LIST_ROWS: usize = 500;

/// Resolves a bounded listing limit, defaulting to 200 and capping at 500.
#[must_use]
pub fn history_list_limit(limit: Option<usize>) -> usize {
    limit
        .unwrap_or(DEFAULT_HISTORY_LIST_ROWS)
        .min(MAX_HISTORY_LIST_ROWS)
}

/// One Task assigned to a Bot, projected to the two identifiers its cleanup
/// needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskAssignment {
    /// The Task.
    pub task: Id,
    /// The Group holding the Task.
    pub group: Id,
}

/// The keyset position of one Page in an `updated DESC, page_id DESC` scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageCursor {
    /// The last returned Page's update time.
    pub updated: Timestamp,
    /// The last returned Page's identifier.
    pub page: Id,
}

/// One bounded keyset window of Pages, newest updated first.
#[derive(Clone, Debug)]
pub struct PageWindow {
    /// The Pages in this window, ordered by `updated DESC, page_id DESC`.
    pub pages: Vec<PageView>,
    /// The cursor that resumes the scan after this window; `None` once the
    /// scan has returned every matching Page.
    pub next: Option<PageCursor>,
}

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

/// One Page's active public link as the projection holds it.
///
/// The record keeps only the digest of the token the link carries, so this row
/// never holds a usable link: the Space derives the URL from its configured
/// public-pages origin and the secret it sealed beside the digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PagePublicLinkRow {
    /// The Page the link reads.
    pub page: Id,
    /// The lowercase hex SHA-256 of the token the link carries.
    pub token_hash: String,
    /// When the owner enabled the link.
    pub enabled_at: Timestamp,
    /// The cursor of the enabling event.
    pub seq: Seq,
}

/// One Bot's public template link as the projection holds it, active or
/// tombstoned.
///
/// The record keeps only the digest of the token the link carries, so this
/// row never holds a usable link: the Space derives the URL from its
/// configured public-pages origin and the secret it sealed beside the digest.
/// A revoked link keeps its row with `token_hash` cleared and `revoked_at`
/// set, so a client can show its persistent revoked state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotTemplateLinkRow {
    /// The Bot the template link publishes.
    pub bot: Id,
    /// The lowercase hex SHA-256 of the token the active link carries;
    /// `None` on a tombstone.
    pub token_hash: Option<String>,
    /// When the owner first published the link.
    pub published_at: Timestamp,
    /// When the link last changed.
    pub updated_at: Timestamp,
    /// When the owner revoked the link; `None` while it is active.
    pub revoked_at: Option<Timestamp>,
    /// The cursor of the latest event that wrote the row.
    pub seq: Seq,
}

/// One User's Attention Digest watermark as the store keeps it beside the
/// record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DigestWatermark {
    /// The record cursor the User last marked seen.
    pub seq: Seq,
    /// When the User marked it seen.
    pub at: Timestamp,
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
pub struct StandingBaselineRequest {
    pub work: Id,
    pub current_run: Id,
    pub command: Option<String>,
    pub interval: Option<u64>,
    pub generation: Option<u64>,
    pub manual: bool,
    pub scheduled_at: Timestamp,
    pub seq: Seq,
}

impl StandingBaselineRequest {
    pub fn for_run(work: Id, run: &RunView) -> Option<Self> {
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
        let message_matches = |message: &MessageView| {
            message.chat == request.chat
                && (!request.group || message.thread_id == request.thread)
                && (message.seq > request.after && message.seq <= request.cutoff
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
    /// Active non-done Standing Work IDs paired with their `effective_next_due`
    /// anchor (`None` for paused recurring works whose firing history must stay
    /// unbounded so resume preserves future occurrences).
    pub works: Vec<(Id, Option<Timestamp>)>,
}

impl WakeupHydrationRequest {
    /// Computes the exact bounded projection reads needed to hydrate
    /// `WakeupState` from a Hot-only `State`.
    pub fn from_hot_state(state: &crate::state::State) -> Self {
        let mut works: Vec<(Id, Option<Timestamp>)> = state
            .standing_work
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

pub use crate::state::wakeup::{PendingWaitExpiry, WakeupHydration, WakeupQuietRun};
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

/// The projected firing and/or quiet check for one Standing Work occurrence.
#[derive(Clone, Debug, Default)]
pub struct StandingOccurrence {
    /// The recorded firing row from `standing_firings`, if any.
    pub firing: Option<crate::state::StandingWorkFireView>,
    /// The earliest quiet check Run for `(work, scheduled_at)`, if any.
    pub check_run: Option<Id>,
}

impl StoreReader {
    /// Reports whether a Bot wrote in this Thread after the prior summary.
    pub async fn bot_replied_since(&self, query: BotReplyQuery) -> Result<bool, StoreError> {
        self.backend
            .projection_read(ReadRequest::BotReplied(query))
            .await?
            .bot_replied_since()
    }

    /// Counts the automatic handoffs since the Thread's latest human Message.
    pub async fn handoff_count(&self, request: HandoffBudgetRequest) -> Result<u64, StoreError> {
        self.backend
            .projection_read(ReadRequest::HandoffCount(request))
            .await?
            .handoff_count()
    }

    /// Reads one Standing Work's projected firings, newest first.
    ///
    /// `None` means at least one legacy row has no record sequence, so the
    /// caller must use Hot history rather than mix unknown and known ordering.
    pub async fn standing_history(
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
    pub async fn history_snapshot(
        &self,
        request: HistoryRequest,
    ) -> Result<HistorySnapshot, StoreError> {
        self.backend
            .projection_read(ReadRequest::HistorySnapshot(request))
            .await?
            .history_snapshot()
    }

    /// Searches one Conversation's history for Messages that hold every word.
    pub async fn search_conversation_history(
        &self,
        request: HistorySearchRequest,
    ) -> Result<Vec<MessageView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::SearchConversationHistory(request))
            .await?
            .messages()
    }

    /// Reads one contiguous window of one Conversation's history.
    pub async fn read_conversation_window(
        &self,
        request: HistoryWindowRequest,
    ) -> Result<Vec<MessageView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::ReadConversationWindow(request))
            .await?
            .messages()
    }

    /// Reads every Group Thread's activity at or before one cursor.
    pub async fn group_thread_activity(
        &self,
        request: ThreadActivityRequest,
    ) -> Result<Vec<ThreadActivity>, StoreError> {
        self.backend
            .projection_read(ReadRequest::GroupThreadActivity(request))
            .await?
            .thread_activity()
    }

    /// Reads the finished, unread Subagent Runs one runtime scope still owns.
    pub async fn pending_deliveries(
        &self,
        query: PendingDeliveryQuery,
    ) -> Result<Vec<RunView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::PendingDeliveries(query))
            .await?
            .pending_deliveries()
    }

    /// Reads one execution lane's earliest queued Run and working state.
    pub async fn lane_runs(&self, query: LaneRunQuery) -> Result<LaneRuns, StoreError> {
        self.backend
            .projection_read(ReadRequest::LaneRuns(query))
            .await?
            .lane_runs()
    }

    /// Reads the active Subagent Runs of one Bot from the partial Subagent index.
    pub async fn active_subagent_runs(
        &self,
        bot: Id,
    ) -> Result<Vec<ActiveSubagentRun>, StoreError> {
        self.backend
            .projection_read(ReadRequest::ActiveSubagentRuns { bot })
            .await?
            .active_subagent_runs()
    }

    /// Reads the active (`queued` or `running`) Main-lane Runs of one Bot from
    /// the partial active-Bot index.
    pub async fn active_main_runs(&self, bot: Id) -> Result<Vec<ActiveMainRun>, StoreError> {
        self.backend
            .projection_read(ReadRequest::ActiveMainRuns { bot })
            .await?
            .active_main_runs()
    }

    /// Reads how many Main-lane Runs of one Bot hold a specific Conversation's
    /// queue or execution lane (`queued` or `running`).
    pub async fn active_lane_run_count(&self, bot: Id, chat: Id) -> Result<u64, StoreError> {
        self.backend
            .projection_read(ReadRequest::ActiveLaneRunCount { bot, chat })
            .await?
            .active_run_count()
    }

    /// Reads the Runs and cursors one finished Subagent's delivery decides with.
    pub async fn delivery_context(
        &self,
        query: DeliveryContextQuery,
    ) -> Result<DeliveryContext, StoreError> {
        self.backend
            .projection_read(ReadRequest::DeliveryContext(query))
            .await?
            .delivery_context()
    }

    /// Reads the place a queued Run holds in its Bot's queue.
    pub async fn queue_place(&self, query: QueuePlaceQuery) -> Result<u32, StoreError> {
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
    pub async fn active_task_for_run(&self, run: Id) -> Result<Option<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::ActiveTaskForRun { run })
            .await?
            .active_task_for_run()
    }

    /// Point-reads steer Messages and their Conversation-scoped File rows.
    pub async fn steer_messages(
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
    pub async fn standing_active_runs(&self, work: Option<Id>) -> Result<Vec<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::StandingActiveRuns { work })
            .await?
            .standing_active_runs()
    }

    /// Point-reads the firing and/or quiet check Run for one Standing Work
    /// occurrence `(work, scheduled_at)`.
    pub async fn standing_occurrence(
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
    pub async fn standing_handled_occurrences(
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
    /// firing row in `standing_firings`, in `seq ASC` order.
    pub async fn standing_unfired_checks(&self) -> Result<Vec<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::StandingUnfiredChecks)
            .await?
            .standing_unfired_checks()
    }

    /// Reads the bounded projection rows needed to rebuild `WakeupState` from
    /// an entities-hydrated Hot `State`.
    pub async fn wakeup_hydration(
        &self,
        request: WakeupHydrationRequest,
    ) -> Result<WakeupHydration, StoreError> {
        self.backend
            .projection_read(ReadRequest::WakeupHydration(request))
            .await?
            .wakeup_hydration()
    }

    /// Reads one Group Thread by identifier, optionally constrained to `group`.
    pub async fn thread(
        &self,
        group: Option<Id>,
        thread: Id,
    ) -> Result<Option<ThreadView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::Thread { group, thread })
            .await?
            .thread()
    }

    /// Point-reads File views belonging to `chat` from `file_scopes`.
    pub async fn files_in_scope(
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
    pub async fn compaction(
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

    /// Reads the newest bounded window of Questions in a Conversation, oldest
    /// first, plus every pending Question regardless of age.
    pub async fn questions_in(
        &self,
        chat: Id,
        limit: Option<usize>,
    ) -> Result<Vec<crate::state::QuestionView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::Questions { chat, limit })
            .await?
            .questions()
    }

    /// Reads one Question by identifier from `questions`.
    pub async fn question_by_id(
        &self,
        question: Id,
    ) -> Result<Option<crate::state::QuestionView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::Question { question })
            .await?
            .question()
    }

    /// Reads one Approval by identifier from `approvals`.
    pub async fn approval_by_id(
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
    pub async fn bot_affected_groups(&self, bot: Id) -> Result<Vec<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::BotAffectedGroups { bot })
            .await?
            .bot_affected_groups()
    }

    /// Reads the pending Question identifiers of one Conversation.
    pub async fn pending_question_ids(&self, chat: Id) -> Result<Vec<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::PendingQuestionIds { chat })
            .await?
            .pending_question_ids()
    }

    /// Reads how many Runs of one Bot hold its queue or work.
    pub async fn active_run_count(&self, bot: Id) -> Result<u64, StoreError> {
        self.backend
            .projection_read(ReadRequest::ActiveRunCount { bot })
            .await?
            .active_run_count()
    }

    /// Reads the Task whose work log is `(group, thread)`, if any.
    pub async fn task_for_thread(
        &self,
        group: Id,
        thread: Id,
    ) -> Result<Option<TaskView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::TaskForThread { group, thread })
            .await?
            .task()
    }

    /// Reads the full Task currently bound to `active_run_id == run`, if any.
    pub async fn task_for_active_run(&self, run: Id) -> Result<Option<TaskView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::TaskForActiveRun { run })
            .await?
            .task()
    }

    /// Batch-reads Tasks by primary key.
    pub async fn tasks_by_ids(&self, ids: &[Id]) -> Result<HashMap<Id, TaskView>, StoreError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = self
            .backend
            .projection_read(ReadRequest::TasksByIds {
                ids: sorted_unique_ids(ids.to_vec()),
            })
            .await?
            .tasks()?;
        Ok(rows.into_iter().map(|task| (task.task, task)).collect())
    }

    /// Batch-reads Tasks bound to any of `runs`.
    pub async fn tasks_for_active_runs(&self, runs: &[Id]) -> Result<Vec<TaskView>, StoreError> {
        if runs.is_empty() {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(ReadRequest::TasksForActiveRuns {
                runs: sorted_unique_ids(runs.to_vec()),
            })
            .await?
            .tasks()
    }

    /// Batch-reads Tasks owning any of `(group, thread)` pairs.
    pub async fn tasks_for_threads(&self, pairs: &[(Id, Id)]) -> Result<Vec<TaskView>, StoreError> {
        if pairs.is_empty() {
            return Ok(Vec::new());
        }
        let mut unique = pairs.to_vec();
        unique.sort_unstable();
        unique.dedup();
        self.backend
            .projection_read(ReadRequest::TasksForThreads { pairs: unique })
            .await?
            .tasks()
    }

    /// Reads bound (`claimed` or `blocked`) Tasks filtered optionally by Board
    /// (`group`) and/or claiming Bot (`claimed_by`).
    pub async fn bound_tasks(
        &self,
        group: Option<Id>,
        claimed_by: Option<Id>,
    ) -> Result<Vec<TaskView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::BoundTasks { group, claimed_by })
            .await?
            .tasks()
    }

    /// Reads the projected `(task, group)` identifiers of Tasks assigned to
    /// `bot` in keyset batches.
    pub async fn tasks_by_assignee(&self, bot: Id) -> Result<Vec<TaskAssignment>, StoreError> {
        self.backend
            .projection_read(ReadRequest::TasksByAssignee { bot })
            .await?
            .task_assignments()
    }

    /// Counts Tasks per state for each requested Board/Group ID.
    pub async fn task_state_counts_for_groups(
        &self,
        groups: &[Id],
    ) -> Result<HashMap<Id, HashMap<neha::record::TaskState, usize>>, StoreError> {
        if groups.is_empty() {
            return Ok(HashMap::new());
        }
        self.backend
            .projection_read(ReadRequest::TaskStateCounts {
                groups: sorted_unique_ids(groups.to_vec()),
            })
            .await?
            .task_state_counts()
    }

    /// Reads one keyset page of every completed or failed Task above a digest
    /// cursor, newest first.
    ///
    /// The caller still checks that the reader may read the Task's Board or
    /// Group; this query only narrows the projection to the two terminal
    /// states and rows newer than `floor`, so a shared Board's outcomes reach
    /// every reader who may still open it.
    pub async fn terminal_tasks_page(
        &self,
        groups: Vec<Id>,
        floor: Option<Seq>,
        after: Option<(Seq, Id)>,
        limit: usize,
    ) -> Result<Vec<TaskView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::OutcomeTasks {
                groups,
                floor,
                after,
                limit,
            })
            .await?
            .tasks()
    }

    /// Reads `Waiting` Tasks in `group` whose `needs` list references `completed_task`.
    pub async fn waiting_dependents(
        &self,
        group: Id,
        completed_task: Id,
    ) -> Result<Vec<TaskView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::WaitingDependents {
                group,
                completed_task,
            })
            .await?
            .tasks()
    }

    /// Reads pending (`decided IS NULL AND expired = 0`) Approvals, optionally
    /// scoped to one Conversation and/or restricted to rows with `expires_at`.
    pub async fn pending_approvals(
        &self,
        chat: Option<Id>,
        with_expiry_only: bool,
    ) -> Result<Vec<crate::state::ApprovalView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::PendingApprovals {
                chat,
                with_expiry_only,
            })
            .await?
            .approvals()
    }

    /// Reads every Approval belonging to `run`, ordered by `seq ASC`.
    pub async fn approvals_for_run(
        &self,
        run: Id,
    ) -> Result<Vec<crate::state::ApprovalView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::ApprovalsForRun { run })
            .await?
            .approvals()
    }

    /// Reads the Approval for `(run, action)`, if any.
    pub async fn approval_for_action(
        &self,
        run: Id,
        action: Id,
    ) -> Result<Option<crate::state::ApprovalView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::ApprovalForAction { run, action })
            .await?
            .approval()
    }

    /// Reads the latest Approval (`seq DESC`) per Run for every Run in `runs`.
    pub async fn latest_approvals_for_runs(
        &self,
        runs: &[Id],
    ) -> Result<HashMap<Id, crate::state::ApprovalView>, StoreError> {
        if runs.is_empty() {
            return Ok(HashMap::new());
        }
        self.backend
            .projection_read(ReadRequest::LatestApprovalsForRuns {
                runs: sorted_unique_ids(runs.to_vec()),
            })
            .await?
            .approvals_by_run()
    }

    /// Reads one bounded keyset window of Pages belonging to `chat`, ordered by
    /// `updated DESC, page_id DESC`.
    ///
    /// A caller that must apply a live ACL passes each window's `next` cursor
    /// back until it is absent, so a Page that is not readable cannot starve
    /// an older readable Page from the result.
    pub async fn pages_by_chat_page(
        &self,
        chat: Id,
        after: Option<PageCursor>,
        limit: usize,
    ) -> Result<PageWindow, StoreError> {
        self.backend
            .projection_read(ReadRequest::PagesByChat { chat, after, limit })
            .await?
            .page_window()
    }

    /// Reads one bounded keyset window of Pages owned by `owner`, ordered by
    /// `updated DESC, page_id DESC`.
    pub async fn pages_by_owner_page(
        &self,
        owner: Id,
        after: Option<PageCursor>,
        limit: usize,
    ) -> Result<PageWindow, StoreError> {
        self.backend
            .projection_read(ReadRequest::PagesByOwner {
                owner,
                after,
                limit,
            })
            .await?
            .page_window()
    }

    /// Reads one bounded keyset window of Pages written by `bot`, ordered by
    /// `updated DESC, page_id DESC`.
    pub async fn pages_by_bot_page(
        &self,
        bot: Id,
        after: Option<PageCursor>,
        limit: usize,
    ) -> Result<PageWindow, StoreError> {
        self.backend
            .projection_read(ReadRequest::PagesByBot { bot, after, limit })
            .await?
            .page_window()
    }

    /// Reads a Bot's Memory entries in `seq ASC` order (`active_only = true` filters
    /// to `superseded = 0`). The SQL read pages through every matching entry in
    /// bounded keyset batches and never truncates the result.
    pub async fn bot_memories(
        &self,
        bot: Id,
        active_only: bool,
    ) -> Result<Vec<crate::state::MemoryView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::BotMemories { bot, active_only })
            .await?
            .memories()
    }

    /// Reads the active Memory entries that match a kind and scope filter.
    ///
    /// A caller that is only allowed to see owner-scope Guidelines passes
    /// `Some(MemoryKind::Rule)` and `Some(MemoryScope::Owner)` so the store
    /// never returns a Note or another scope's text to the process at all.
    pub async fn bot_memories_where(
        &self,
        bot: Id,
        active_only: bool,
        kind: Option<neha::memory::MemoryKind>,
        scope: Option<neha::memory::MemoryScope>,
    ) -> Result<Vec<crate::state::MemoryView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::BotMemoriesWhere {
                bot,
                active_only,
                kind,
                scope,
            })
            .await?
            .memories()
    }

    /// Counts one Bot's active Memory entries of one kind without reading text.
    pub async fn bot_memory_count(
        &self,
        bot: Id,
        active_only: bool,
        kind: neha::memory::MemoryKind,
    ) -> Result<u64, StoreError> {
        self.backend
            .projection_read(ReadRequest::BotMemoryCount {
                bot,
                active_only,
                kind,
            })
            .await?
            .memory_count()
    }

    /// Counts each Bot's active Owner-scoped Memory entries for `owner`.
    ///
    /// One grouped read answers every Bot the User owns, so a Bot list never
    /// queries once per Bot.
    pub async fn owner_memory_counts(&self, owner: Id) -> Result<HashMap<Id, u32>, StoreError> {
        self.backend
            .projection_read(ReadRequest::OwnerMemoryCounts { owner })
            .await?
            .owner_memory_counts()
    }

    /// Point-reads one Memory entry by primary key.
    pub async fn memory(&self, memory: Id) -> Result<Option<crate::state::MemoryView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::Memory { memory })
            .await?
            .memory()
    }

    /// Point-reads one Vault credential request by primary key.
    pub async fn vault_request(
        &self,
        request: Id,
    ) -> Result<Option<crate::state::VaultRequestView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::VaultRequest { request })
            .await?
            .vault_request()
    }

    /// Reads the newest bounded window of Vault credential requests for
    /// `(acting, chat)` in `seq ASC` order, plus every pending request
    /// regardless of age.
    pub async fn vault_requests_in_chat(
        &self,
        acting: Id,
        chat: Id,
        limit: Option<usize>,
    ) -> Result<Vec<crate::state::VaultRequestView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::VaultRequestsInChat {
                acting,
                chat,
                limit,
            })
            .await?
            .vault_requests()
    }

    /// Reads pending Vault credential requests, optionally filtered by `acting`,
    /// `chat`, and/or `expires_at IS NOT NULL`, in `seq ASC` order.
    pub async fn pending_vault_requests(
        &self,
        acting: Option<Id>,
        chat: Option<Id>,
        with_expiry_only: bool,
    ) -> Result<Vec<crate::state::VaultRequestView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::PendingVaultRequests {
                acting,
                chat,
                with_expiry_only,
            })
            .await?
            .vault_requests()
    }

    /// Reads all Vault credential requests for any Run in `runs`, ordered by `seq ASC`.
    pub async fn vault_requests_for_runs(
        &self,
        runs: &[Id],
    ) -> Result<Vec<crate::state::VaultRequestView>, StoreError> {
        if runs.is_empty() {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(ReadRequest::VaultRequestsForRuns {
                runs: sorted_unique_ids(runs.to_vec()),
            })
            .await?
            .vault_requests()
    }

    /// Reads all Vault credential requests for one Run, ordered by `seq ASC`.
    pub async fn vault_requests_for_run(
        &self,
        run: Id,
    ) -> Result<Vec<crate::state::VaultRequestView>, StoreError> {
        self.vault_requests_for_runs(&[run]).await
    }

    /// Reads every Vault entry ID ever delivered to `computer` (`vault_uses`).
    ///
    /// The SQL read pages through every matching entry in bounded keyset
    /// batches and never truncates the result.
    pub async fn vault_uses_on_computer(&self, computer: Id) -> Result<Vec<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::VaultUsesOnComputer { computer })
            .await?
            .vault_uses()
    }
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
pub struct MessageSearch {
    pub query: String,
    pub chats: Vec<Id>,
    pub files_only: bool,
    pub since: Option<Timestamp>,
    pub until: Option<Timestamp>,
    /// Reads only Messages strictly older than this `(seq, id)` position.
    pub before: Option<(Seq, Id)>,
    /// The candidate cap, including the extra row used to report `more`.
    pub limit: usize,
}

/// A bounded File search over an already authorized set of Conversations.
#[derive(Clone, Debug)]
pub struct FileSearch {
    pub query: String,
    pub chats: Vec<Id>,
    pub since: Option<Timestamp>,
    pub until: Option<Timestamp>,
    /// Reads only Files strictly older than this `(seq, id)` position.
    pub before: Option<(Seq, Id)>,
    /// The candidate cap, including the extra row used to report `more`.
    pub limit: usize,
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

/// Maximum UTF-8 byte length kept for a Conversation list's last-Message preview.
pub const MAX_PREVIEW_TEXT_BYTES: usize = 512;

/// Bounds a last-Message preview's text to a safe UTF-8 byte ceiling so
/// conversation list responses stay well under `MAX_FRAME_BYTES`.
#[must_use]
pub fn truncate_preview_text(text: &str) -> String {
    if text.len() <= MAX_PREVIEW_TEXT_BYTES {
        return text.to_owned();
    }
    let mut end = MAX_PREVIEW_TEXT_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Paginated or single-Message query against `messages`.
#[derive(Clone, Debug)]
pub struct MessagePageQuery {
    pub chat: Id,
    pub thread: Option<Id>,
    pub roots_only: bool,
    pub after: Option<Seq>,
    pub before: Option<Seq>,
    pub message: Option<Id>,
    pub limit: usize,
}

/// One bounded page of Messages from SQL before Run summaries are filled.
#[derive(Clone, Debug)]
pub struct MessagePageRows {
    pub messages: Vec<MessageView>,
    pub has_more: bool,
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

/// One Group Thread's activity at or before a cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadActivity {
    pub thread: Id,
    /// The cursor of the Thread's last Message at or before the bound.
    pub last_seq: Seq,
    /// When that Message was recorded.
    pub last_at: Timestamp,
    /// How many Replies the Thread held at or before the bound.
    pub reply_count: u32,
}

impl ThreadActivity {
    /// Decodes one activity row both backends return.
    pub fn from_row(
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
pub struct ThreadActivityRequest {
    pub group: Id,
    pub max_seq: Seq,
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
pub struct PendingDeliveryQuery {
    pub bot: Id,
    pub chat: Option<Id>,
    pub acting: Option<Id>,
    /// Whether a stopped Subagent is a delivery.
    ///
    /// A main Run reads the stopped child like any other finished answer; the
    /// queue never records a delivery Run for one, because a stopped Subagent
    /// carries no result. Excluding it keeps a stopped child from claiming its
    /// scope ahead of a later succeeded or failed child.
    pub cancelled: bool,
}

/// The lane one pump pass reads.
///
/// A Main lane holds the Bot's own Runs; a Subagent lane holds the Runs of one
/// Subagent. The pump reads the lane's earliest queued Run and whether the
/// lane still works one, so a long-lived Space never scans every Hot Run.
#[derive(Clone, Copy, Debug)]
pub struct LaneRunQuery {
    pub bot: Id,
    /// The Conversation (Chat, Group, or Board) for a Main lane; `None` for
    /// Subagent lanes.
    pub chat: Option<Id>,
    /// The Subagent whose lane this is; `None` is a Main lane.
    pub subagent: Option<Id>,
}

/// The projected Runs of one execution lane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LaneRuns {
    /// The lane's earliest queued Run ID, in the record's order.
    pub queued: Option<Id>,
    /// One Run currently running or waiting in this Subagent lane.
    ///
    /// A Subagent never works two turns at once, so its follow-up waits for
    /// this Run to end. The caller point-reads it from Hot to confirm its
    /// live state. A Main lane keeps working while its pump has no work.
    pub active_run: Option<Id>,
}

/// One active (`queued`, `running`, or `waiting`) Subagent Run of a Bot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveSubagentRun {
    pub run: Id,
    pub subagent: Id,
}

/// One active (`queued` or `running`) Main-lane Run of a Bot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveMainRun {
    pub run: Id,
    pub chat: Id,
}

/// The Thread scope one delivery decision reads.
#[derive(Clone, Copy, Debug)]
pub struct DeliveryContextQuery {
    pub bot: Id,
    pub chat: Id,
    pub acting: Id,
    /// The anchor Message's current Thread, absent for a private Chat line.
    pub thread: Option<Id>,
    /// The cursor one claim started at.
    ///
    /// A Board Task counts the automatic wake-ups of its current claim only,
    /// so a reopened or re-claimed Task never inherits the budget of a claim
    /// that settled before it. The count still starts over at the Thread's
    /// latest human cursor, whichever of the two is later. A Chat or Group
    /// delivery counts since that human cursor alone, and leaves this absent.
    pub since: Option<neha::seq::Seq>,
    /// Whether to count automatic deliveries since the Thread's budget cursor.
    /// A caller that only needs the active Runs skips the count.
    pub include_budget: bool,
    /// Whether only deliveries that continue a claim count.
    ///
    /// A Board Task spends its own budget: an ordinary delivery beside it
    /// records no predecessor and is not the Task's wake-up. A Chat or Group
    /// Thread counts only those ordinary deliveries, so neither side's wake-ups
    /// can starve the other at a limit.
    pub claim_deliveries_only: bool,
}

/// The Runs and cursors a finished Subagent's delivery decides with.
///
/// The projection narrows the active main Runs in `(bot, chat, acting)` via
/// `runs_active_bot`; the caller point-reads each ID on Hot to check its
/// live status, origin, and anchor Message Thread. When requested, the cursor
/// log bounds automatic wake-ups since the Thread's latest human cursor.
#[derive(Clone, Debug, Default)]
pub struct DeliveryContext {
    /// Active (`queued` or `running`) main Runs of `(bot, chat, acting)`.
    pub active_runs: Vec<Id>,
    /// The automatic deliveries recorded after the Thread's latest human
    /// cursor, read from the append-only cursor log when `include_budget` was
    /// requested (zero otherwise).
    pub deliveries_since_user: u64,
}

/// The Bot's place in one Conversation's queue for a Run the caller already holds.
#[derive(Clone, Copy, Debug)]
pub struct QueuePlaceQuery {
    pub bot: Id,
    /// The Conversation (Chat, Group, or Board) whose lane is queried.
    pub chat: Id,
    /// The Run's enqueue cursor: only earlier active Runs in this Conversation hold a place.
    pub before: Seq,
}

/// The projection rows one batch of push notifications needs.
#[derive(Clone, Debug, Default)]
pub struct PushNotificationRequest {
    /// Runs named by the batch or needed for a deep link.
    pub runs: Vec<Id>,
    /// Messages named directly by the batch.
    pub messages: Vec<Id>,
    /// Bots whose current names the notices preserve.
    pub bots: Vec<Id>,
    /// Tasks named by `TaskStateChanged` events in the batch.
    pub tasks: Vec<Id>,
    /// `(group, thread)` pairs checked to tell Task runs from ordinary Thread runs.
    pub task_threads: Vec<(Id, Id)>,
}

/// The small Run row used to classify a finished or waiting notification.
#[derive(Clone, Debug)]
pub struct PushRun {
    pub id: Id,
    pub chat: Id,
    pub thread: Option<Id>,
    pub bot: Id,
    pub acting: Id,
    pub message: Id,
    /// The Message the source replies to, when the source is a Reply.
    pub source_reply_to: Option<Id>,
    pub origin: RunOrigin,
    pub quiet: bool,
    pub subagent: Option<Id>,
    /// The Run a delivery continues, when this Run is a Subagent delivery.
    ///
    /// Only a Board Task delivery names its binding claim Run; an ordinary
    /// Group or Chat delivery carries none.
    pub subagent_parent: Option<Id>,
    pub reply: Option<Id>,
    /// Whether this Run successfully presented at least one declarative `view` Card.
    pub presented_view_card: bool,
}

/// The Message fields needed for audience and deep-link decisions.
#[derive(Clone, Debug)]
pub struct PushMessage {
    pub id: Id,
    pub chat: Id,
    pub thread: Option<Id>,
    pub author: Author,
    pub mentions: Vec<Id>,
    pub reply_to: Option<Id>,
}

/// One batch's authoritative notification inputs.
#[derive(Clone, Debug, Default)]
pub struct PushNotifications {
    pub runs: HashMap<Id, PushRun>,
    pub messages: HashMap<Id, PushMessage>,
    pub bot_names: HashMap<Id, String>,
    pub tasks: HashMap<Id, TaskView>,
    pub task_threads: std::collections::HashSet<(Id, Id)>,
}

/// The status counts and recent Run rows exported by diagnostics.
#[derive(Clone, Debug, Default)]
pub struct ProjectionMetrics {
    pub queued: u64,
    pub running: u64,
    pub waiting: u64,
    /// `approvals.decided IS NULL`, matching Hot's count, which includes
    /// expired but still undecided approvals.
    pub approvals_pending: u64,
    pub recent_runs: Vec<ProjectionRecentRun>,
}

/// The active Run status counts exported by `/metrics`.
#[derive(Clone, Debug, Default)]
pub struct RunStatusCounts {
    pub queued: u64,
    pub running: u64,
    pub waiting: u64,
}

/// One recent Run without its message text or execution details.
#[derive(Clone, Debug)]
pub struct ProjectionRecentRun {
    pub id: Id,
    pub bot: Id,
    pub status: RunStatus,
    pub queued_seq: Seq,
    pub started_seq: Option<Seq>,
    pub usage: Option<Usage>,
}

#[derive(Clone, Debug)]
pub enum ReadRequest {
    Messages {
        chat: Id,
        thread: Option<Id>,
        after: Seq,
        limit: Option<usize>,
    },
    MessagePage(MessagePageQuery),
    LastMessagePreviews {
        chats: Vec<Id>,
    },
    Threads {
        group: Id,
    },
    FilesPage {
        chat: Id,
        before: Option<Seq>,
        limit: usize,
    },
    FileBySha256 {
        chat: Id,
        sha256: String,
        name: String,
        media_type: String,
    },
    Tasks {
        groups: Vec<Id>,
        ready_only: bool,
        after_task: Option<Id>,
        limit: Option<usize>,
    },
    OutcomeTasks {
        /// The readable containers to search; an empty list reads nothing.
        groups: Vec<Id>,
        floor: Option<Seq>,
        /// The last `(changed_seq, task)` of the previous page.
        after: Option<(Seq, Id)>,
        limit: usize,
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
    FilesByIds {
        ids: Vec<Id>,
        limit: Option<usize>,
    },
    PagesByIds {
        ids: Vec<Id>,
        limit: Option<usize>,
    },
    PagePublicLink {
        page: Id,
    },
    PagePublicLinks,
    BotTemplateLink {
        bot: Id,
    },
    DigestWatermark {
        user: Id,
    },
    LibraryPins {
        user: Id,
        scope: Id,
    },
    SearchPages {
        needle_folded: String,
        chat: Option<Id>,
        bot: Option<Id>,
        since: Option<Timestamp>,
        until: Option<Timestamp>,
        /// The last Page of the previous search page, as `(updated, id)`;
        /// the read returns only matches strictly after it in
        /// `updated DESC, page_id ASC`.
        after: Option<(Timestamp, Id)>,
        limit: usize,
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
    ActiveMainRuns {
        bot: Id,
    },
    ActiveLaneRunCount {
        bot: Id,
        chat: Id,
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
    StandingAdmissionsInWindow {
        since: Timestamp,
        until: Timestamp,
        excluded: Option<Id>,
    },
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
        /// Newest rows to read; `None` defaults to 200 and caps at 500.
        limit: Option<usize>,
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
    PendingQuestionIds {
        chat: Id,
    },
    ActiveRunCount {
        bot: Id,
    },
    TaskForThread {
        group: Id,
        thread: Id,
    },
    TaskForActiveRun {
        run: Id,
    },
    TasksByIds {
        ids: Vec<Id>,
    },
    TasksForActiveRuns {
        runs: Vec<Id>,
    },
    TasksForThreads {
        pairs: Vec<(Id, Id)>,
    },
    BoundTasks {
        group: Option<Id>,
        claimed_by: Option<Id>,
    },
    TasksByAssignee {
        bot: Id,
    },
    TaskStateCounts {
        groups: Vec<Id>,
    },
    WaitingDependents {
        group: Id,
        completed_task: Id,
    },
    PendingApprovals {
        chat: Option<Id>,
        with_expiry_only: bool,
    },
    ApprovalsForRun {
        run: Id,
    },
    ApprovalForAction {
        run: Id,
        action: Id,
    },
    LatestApprovalsForRuns {
        runs: Vec<Id>,
    },
    PagesByChat {
        chat: Id,
        after: Option<PageCursor>,
        limit: usize,
    },
    PagesByOwner {
        owner: Id,
        after: Option<PageCursor>,
        limit: usize,
    },
    PagesByBot {
        bot: Id,
        after: Option<PageCursor>,
        limit: usize,
    },
    BotMemories {
        bot: Id,
        active_only: bool,
    },
    BotMemoriesWhere {
        bot: Id,
        active_only: bool,
        kind: Option<neha::memory::MemoryKind>,
        scope: Option<neha::memory::MemoryScope>,
    },
    BotMemoryCount {
        bot: Id,
        active_only: bool,
        kind: neha::memory::MemoryKind,
    },
    OwnerMemoryCounts {
        owner: Id,
    },
    Memory {
        memory: Id,
    },
    VaultRequest {
        request: Id,
    },
    VaultRequestsInChat {
        acting: Id,
        chat: Id,
        /// Newest rows to read; `None` defaults to 200 and caps at 500.
        limit: Option<usize>,
    },
    PendingVaultRequests {
        acting: Option<Id>,
        chat: Option<Id>,
        with_expiry_only: bool,
    },
    VaultRequestsForRuns {
        runs: Vec<Id>,
    },
    VaultUsesOnComputer {
        computer: Id,
    },
    RunStatusCounts,
    Metrics,
}

/// The body of one backend-neutral Run history read.
#[derive(Clone, Debug)]
pub enum RunReadRequest {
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
pub enum ReadResponse {
    Messages(Vec<MessageView>),
    MessagePage(MessagePageRows),
    LastMessagePreviews(BTreeMap<Id, LastMessagePreview>),
    Threads(Vec<ThreadSnapshot>),
    Files(Vec<FileView>),
    Tasks(Vec<TaskView>),
    TaskAssignments(Vec<TaskAssignment>),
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
    Pages(Vec<PageView>),
    PageWindow(PageWindow),
    PagePublicLink(Option<PagePublicLinkRow>),
    PagePublicLinks(Vec<PagePublicLinkRow>),
    BotTemplateLink(Option<BotTemplateLinkRow>),
    DigestWatermark(Option<DigestWatermark>),
    LibraryPins(Vec<neha::surface::LibraryPinKey>),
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
    ActiveMainRuns(Vec<ActiveMainRun>),
    DeliveryContext(DeliveryContext),
    QueuePlace(u32),
    ActiveTaskForRun(Option<Id>),
    SteerMessages(SteerMessages),
    StandingActiveRuns(Vec<Id>),
    StandingOccurrence(Box<StandingOccurrence>),
    StandingHandledOccurrences(std::collections::BTreeSet<Timestamp>),
    StandingUnfiredChecks(Vec<Id>),
    StandingAdmissions(u64),
    WakeupHydration(Box<WakeupHydration>),
    Thread(Box<Option<ThreadView>>),
    FilesInScope(HashMap<Id, FileView>),
    Compaction(Box<Option<CompactionView>>),
    Questions(Vec<crate::state::QuestionView>),
    Question(Box<Option<crate::state::QuestionView>>),
    Approval(Box<Option<crate::state::ApprovalView>>),
    BotAffectedGroups(Vec<Id>),
    PendingQuestionIds(Vec<Id>),
    ActiveRunCount(u64),
    TaskStateCounts(HashMap<Id, HashMap<neha::record::TaskState, usize>>),
    Approvals(Vec<crate::state::ApprovalView>),
    ApprovalsByRun(HashMap<Id, crate::state::ApprovalView>),
    Memories(Vec<crate::state::MemoryView>),
    MemoryCount(u64),
    Memory(Box<Option<crate::state::MemoryView>>),
    OwnerMemoryCounts(HashMap<Id, u32>),
    VaultRequest(Box<Option<crate::state::VaultRequestView>>),
    VaultRequests(Vec<crate::state::VaultRequestView>),
    VaultUses(Vec<Id>),
    RunStatusCounts(RunStatusCounts),
    Metrics(ProjectionMetrics),
}

impl ReadResponse {
    fn wrong_response(expected: &str) -> StoreError {
        StoreError::Corrupt(format!(
            "the projection reader returned the wrong row kind for {expected}"
        ))
    }

    pub fn messages(self) -> Result<Vec<MessageView>, StoreError> {
        match self {
            Self::Messages(rows) => Ok(rows),
            _ => Err(Self::wrong_response("messages")),
        }
    }

    pub fn message_page(self) -> Result<MessagePageRows, StoreError> {
        match self {
            Self::MessagePage(page) => Ok(page),
            _ => Err(Self::wrong_response("message page")),
        }
    }

    pub fn last_message_previews(self) -> Result<BTreeMap<Id, LastMessagePreview>, StoreError> {
        match self {
            Self::LastMessagePreviews(previews) => Ok(previews),
            _ => Err(Self::wrong_response("last message previews")),
        }
    }

    pub fn pages(self) -> Result<Vec<PageView>, StoreError> {
        match self {
            Self::Pages(pages) => Ok(pages),
            _ => Err(Self::wrong_response("pages")),
        }
    }

    pub fn page_window(self) -> Result<PageWindow, StoreError> {
        match self {
            Self::PageWindow(window) => Ok(window),
            _ => Err(Self::wrong_response("page window")),
        }
    }

    pub fn page_public_link(self) -> Result<Option<PagePublicLinkRow>, StoreError> {
        match self {
            Self::PagePublicLink(link) => Ok(link),
            _ => Err(Self::wrong_response("page public link")),
        }
    }

    pub fn page_public_links(self) -> Result<Vec<PagePublicLinkRow>, StoreError> {
        match self {
            Self::PagePublicLinks(links) => Ok(links),
            _ => Err(Self::wrong_response("page public links")),
        }
    }

    pub fn bot_template_link(self) -> Result<Option<BotTemplateLinkRow>, StoreError> {
        match self {
            Self::BotTemplateLink(link) => Ok(link),
            _ => Err(Self::wrong_response("bot template link")),
        }
    }

    pub fn library_pins(self) -> Result<Vec<neha::surface::LibraryPinKey>, StoreError> {
        match self {
            Self::LibraryPins(pins) => Ok(pins),
            _ => Err(Self::wrong_response("library pins")),
        }
    }

    pub fn digest_watermark(self) -> Result<Option<DigestWatermark>, StoreError> {
        match self {
            Self::DigestWatermark(watermark) => Ok(watermark),
            _ => Err(Self::wrong_response("digest watermark")),
        }
    }

    pub fn threads(self) -> Result<Vec<ThreadSnapshot>, StoreError> {
        match self {
            Self::Threads(rows) => Ok(rows),
            _ => Err(Self::wrong_response("threads")),
        }
    }

    pub fn files(self) -> Result<Vec<FileView>, StoreError> {
        match self {
            Self::Files(rows) => Ok(rows),
            _ => Err(Self::wrong_response("files")),
        }
    }

    pub fn tasks(self) -> Result<Vec<TaskView>, StoreError> {
        match self {
            Self::Tasks(rows) => Ok(rows),
            _ => Err(Self::wrong_response("tasks")),
        }
    }

    pub fn task_assignments(self) -> Result<Vec<TaskAssignment>, StoreError> {
        match self {
            Self::TaskAssignments(rows) => Ok(rows),
            _ => Err(Self::wrong_response("task assignments")),
        }
    }

    pub fn task(self) -> Result<Option<TaskView>, StoreError> {
        match self {
            Self::Task(task) => Ok(*task),
            _ => Err(Self::wrong_response("task")),
        }
    }

    pub fn message(self) -> Result<Option<MessageView>, StoreError> {
        match self {
            Self::Message(message) => Ok(*message),
            _ => Err(Self::wrong_response("message")),
        }
    }

    pub fn run(self) -> Result<Option<RunView>, StoreError> {
        match self {
            Self::Run(run) => Ok(*run),
            _ => Err(Self::wrong_response("run")),
        }
    }

    pub fn run_identity(self) -> Result<Option<RunIdentity>, StoreError> {
        match self {
            Self::RunIdentity(run) => Ok(*run),
            _ => Err(Self::wrong_response("Run identity")),
        }
    }

    pub fn runs(self) -> Result<RunSnapshotBatch, StoreError> {
        match self {
            Self::Runs(runs) => Ok(runs),
            _ => Err(Self::wrong_response("Run history")),
        }
    }

    pub fn subagents(self) -> Result<SubagentBatch, StoreError> {
        match self {
            Self::Subagents(runs) => Ok(runs),
            _ => Err(Self::wrong_response("Subagent history")),
        }
    }

    pub fn bot_usages(self) -> Result<HashMap<Id, BotUsage>, StoreError> {
        match self {
            Self::BotUsages(usages) => Ok(usages),
            _ => Err(Self::wrong_response("bot usages")),
        }
    }

    pub fn file(self) -> Result<Option<FileView>, StoreError> {
        match self {
            Self::File(file) => Ok(file),
            _ => Err(Self::wrong_response("file")),
        }
    }

    pub fn action_image(self) -> Result<Option<ActionImageSnapshot>, StoreError> {
        match self {
            Self::ActionImage(image) => Ok(image),
            _ => Err(Self::wrong_response("action image")),
        }
    }

    pub fn page(self) -> Result<Option<PageView>, StoreError> {
        match self {
            Self::Page(page) => Ok(page),
            _ => Err(Self::wrong_response("page")),
        }
    }

    pub fn page_library(self) -> Result<PageLibraryRows, StoreError> {
        match self {
            Self::PageLibrary(library) => Ok(library),
            _ => Err(Self::wrong_response("page library")),
        }
    }

    pub fn plugin_events(self) -> Result<Vec<Event>, StoreError> {
        match self {
            Self::PluginEvents(events) => Ok(events),
            _ => Err(Self::wrong_response("plugin events")),
        }
    }

    pub fn search_messages(self) -> Result<Vec<MessageView>, StoreError> {
        match self {
            Self::SearchMessages(rows) => Ok(rows),
            _ => Err(Self::wrong_response("Message search")),
        }
    }

    pub fn search_files(self) -> Result<Vec<FileSearchMatch>, StoreError> {
        match self {
            Self::SearchFiles(rows) => Ok(rows),
            _ => Err(Self::wrong_response("File search")),
        }
    }

    pub fn thread_activity(self) -> Result<Vec<ThreadActivity>, StoreError> {
        match self {
            Self::ThreadActivity(rows) => Ok(rows),
            _ => Err(Self::wrong_response("Group Thread activity")),
        }
    }

    pub fn history_snapshot(self) -> Result<HistorySnapshot, StoreError> {
        match self {
            Self::HistorySnapshot(snapshot) => Ok(snapshot),
            _ => Err(Self::wrong_response("history snapshot")),
        }
    }

    pub fn bot_replied_since(self) -> Result<bool, StoreError> {
        match self {
            Self::BotReplied(replied) => Ok(replied),
            _ => Err(Self::wrong_response("Bot reply")),
        }
    }

    pub fn handoff_count(self) -> Result<u64, StoreError> {
        match self {
            Self::HandoffCount(count) => Ok(count),
            _ => Err(Self::wrong_response("handoff count")),
        }
    }

    pub fn standing_history(self) -> Result<Option<Vec<StandingWorkFireView>>, StoreError> {
        match self {
            Self::StandingHistory(history) => Ok(history),
            _ => Err(Self::wrong_response("Standing Work history")),
        }
    }

    pub fn standing_baseline(self) -> Result<Option<neha::computer::ShellOutput>, StoreError> {
        match self {
            Self::StandingBaseline(shell) => Ok(shell),
            _ => Err(Self::wrong_response("Standing Work baseline")),
        }
    }

    pub fn standing_admissions(self) -> Result<u64, StoreError> {
        match self {
            Self::StandingAdmissions(count) => Ok(count),
            _ => Err(Self::wrong_response("Standing Work admissions")),
        }
    }

    pub fn push_notifications(self) -> Result<PushNotifications, StoreError> {
        match self {
            Self::PushNotifications(rows) => Ok(rows),
            _ => Err(Self::wrong_response("push notifications")),
        }
    }

    pub fn pending_deliveries(self) -> Result<Vec<RunView>, StoreError> {
        match self {
            Self::PendingDeliveries(runs) => Ok(runs),
            _ => Err(Self::wrong_response("pending deliveries")),
        }
    }

    pub fn lane_runs(self) -> Result<LaneRuns, StoreError> {
        match self {
            Self::LaneRuns(lane) => Ok(lane),
            _ => Err(Self::wrong_response("lane Runs")),
        }
    }

    pub fn active_subagent_runs(self) -> Result<Vec<ActiveSubagentRun>, StoreError> {
        match self {
            Self::ActiveSubagentRuns(runs) => Ok(runs),
            _ => Err(Self::wrong_response("active Subagent Runs")),
        }
    }

    pub fn active_main_runs(self) -> Result<Vec<ActiveMainRun>, StoreError> {
        match self {
            Self::ActiveMainRuns(runs) => Ok(runs),
            _ => Err(Self::wrong_response("active Main Runs")),
        }
    }

    pub fn delivery_context(self) -> Result<DeliveryContext, StoreError> {
        match self {
            Self::DeliveryContext(context) => Ok(context),
            _ => Err(Self::wrong_response("delivery context")),
        }
    }

    pub fn queue_place(self) -> Result<u32, StoreError> {
        match self {
            Self::QueuePlace(place) => Ok(place),
            _ => Err(Self::wrong_response("queue place")),
        }
    }

    pub fn active_task_for_run(self) -> Result<Option<Id>, StoreError> {
        match self {
            Self::ActiveTaskForRun(task) => Ok(task),
            _ => Err(Self::wrong_response("active Task for Run")),
        }
    }

    pub fn steer_messages(self) -> Result<SteerMessages, StoreError> {
        match self {
            Self::SteerMessages(steers) => Ok(steers),
            _ => Err(Self::wrong_response("steer Messages")),
        }
    }

    pub fn standing_active_runs(self) -> Result<Vec<Id>, StoreError> {
        match self {
            Self::StandingActiveRuns(runs) => Ok(runs),
            _ => Err(Self::wrong_response("active Standing Work Runs")),
        }
    }

    pub fn standing_occurrence(self) -> Result<StandingOccurrence, StoreError> {
        match self {
            Self::StandingOccurrence(occurrence) => Ok(*occurrence),
            _ => Err(Self::wrong_response("Standing Work occurrence")),
        }
    }

    pub fn standing_handled_occurrences(
        self,
    ) -> Result<std::collections::BTreeSet<Timestamp>, StoreError> {
        match self {
            Self::StandingHandledOccurrences(instants) => Ok(instants),
            _ => Err(Self::wrong_response("handled Standing Work occurrences")),
        }
    }

    pub fn standing_unfired_checks(self) -> Result<Vec<Id>, StoreError> {
        match self {
            Self::StandingUnfiredChecks(runs) => Ok(runs),
            _ => Err(Self::wrong_response("unfired Standing Work checks")),
        }
    }

    pub fn wakeup_hydration(self) -> Result<WakeupHydration, StoreError> {
        match self {
            Self::WakeupHydration(hydration) => Ok(*hydration),
            _ => Err(Self::wrong_response("WakeupState hydration")),
        }
    }

    pub fn thread(self) -> Result<Option<ThreadView>, StoreError> {
        match self {
            Self::Thread(thread) => Ok(*thread),
            _ => Err(Self::wrong_response("Thread")),
        }
    }

    pub fn files_in_scope(self) -> Result<HashMap<Id, FileView>, StoreError> {
        match self {
            Self::FilesInScope(files) => Ok(files),
            _ => Err(Self::wrong_response("Files in scope")),
        }
    }

    pub fn compaction(self) -> Result<Option<CompactionView>, StoreError> {
        match self {
            Self::Compaction(compaction) => Ok(*compaction),
            _ => Err(Self::wrong_response("Compaction")),
        }
    }

    pub fn questions(self) -> Result<Vec<crate::state::QuestionView>, StoreError> {
        match self {
            Self::Questions(questions) => Ok(questions),
            _ => Err(Self::wrong_response("Questions")),
        }
    }

    pub fn question(self) -> Result<Option<crate::state::QuestionView>, StoreError> {
        match self {
            Self::Question(question) => Ok(*question),
            _ => Err(Self::wrong_response("Question")),
        }
    }

    pub fn approval(self) -> Result<Option<crate::state::ApprovalView>, StoreError> {
        match self {
            Self::Approval(approval) => Ok(*approval),
            _ => Err(Self::wrong_response("Approval")),
        }
    }

    pub fn bot_affected_groups(self) -> Result<Vec<Id>, StoreError> {
        match self {
            Self::BotAffectedGroups(groups) => Ok(groups),
            _ => Err(Self::wrong_response("Bot affected Groups")),
        }
    }

    pub fn pending_question_ids(self) -> Result<Vec<Id>, StoreError> {
        match self {
            Self::PendingQuestionIds(questions) => Ok(questions),
            _ => Err(Self::wrong_response("pending Questions")),
        }
    }

    pub fn active_run_count(self) -> Result<u64, StoreError> {
        match self {
            Self::ActiveRunCount(count) => Ok(count),
            _ => Err(Self::wrong_response("active Run count")),
        }
    }

    pub fn metrics(self) -> Result<ProjectionMetrics, StoreError> {
        match self {
            Self::Metrics(metrics) => Ok(metrics),
            _ => Err(Self::wrong_response("projection metrics")),
        }
    }

    pub fn run_status_counts(self) -> Result<RunStatusCounts, StoreError> {
        match self {
            Self::RunStatusCounts(counts) => Ok(counts),
            _ => Err(Self::wrong_response("Run status counts")),
        }
    }

    pub fn task_state_counts(
        self,
    ) -> Result<HashMap<Id, HashMap<neha::record::TaskState, usize>>, StoreError> {
        match self {
            Self::TaskStateCounts(counts) => Ok(counts),
            _ => Err(Self::wrong_response("Task state counts")),
        }
    }

    pub fn approvals(self) -> Result<Vec<crate::state::ApprovalView>, StoreError> {
        match self {
            Self::Approvals(approvals) => Ok(approvals),
            _ => Err(Self::wrong_response("Approvals")),
        }
    }

    pub fn approvals_by_run(self) -> Result<HashMap<Id, crate::state::ApprovalView>, StoreError> {
        match self {
            Self::ApprovalsByRun(approvals) => Ok(approvals),
            _ => Err(Self::wrong_response("latest Approvals by Run")),
        }
    }

    pub fn memories(self) -> Result<Vec<crate::state::MemoryView>, StoreError> {
        match self {
            Self::Memories(memories) => Ok(memories),
            _ => Err(Self::wrong_response("Memories")),
        }
    }

    pub fn memory_count(self) -> Result<u64, StoreError> {
        match self {
            Self::MemoryCount(count) => Ok(count),
            _ => Err(Self::wrong_response("MemoryCount")),
        }
    }

    pub fn memory(self) -> Result<Option<crate::state::MemoryView>, StoreError> {
        match self {
            Self::Memory(memory) => Ok(*memory),
            _ => Err(Self::wrong_response("Memory")),
        }
    }

    pub fn owner_memory_counts(self) -> Result<HashMap<Id, u32>, StoreError> {
        match self {
            Self::OwnerMemoryCounts(counts) => Ok(counts),
            _ => Err(Self::wrong_response("Owner Memory counts")),
        }
    }

    pub fn vault_request(self) -> Result<Option<crate::state::VaultRequestView>, StoreError> {
        match self {
            Self::VaultRequest(request) => Ok(*request),
            _ => Err(Self::wrong_response("Vault request")),
        }
    }

    pub fn vault_requests(self) -> Result<Vec<crate::state::VaultRequestView>, StoreError> {
        match self {
            Self::VaultRequests(requests) => Ok(requests),
            _ => Err(Self::wrong_response("Vault requests")),
        }
    }

    pub fn vault_uses(self) -> Result<Vec<Id>, StoreError> {
        match self {
            Self::VaultUses(entries) => Ok(entries),
            _ => Err(Self::wrong_response("Vault uses")),
        }
    }
}

pub fn read_limit(limit: Option<usize>) -> Result<Option<i64>, StoreError> {
    limit
        .map(|limit| {
            i64::try_from(limit)
                .map_err(|_| StoreError::Corrupt("read limit is too large".to_owned()))
        })
        .transpose()
}

pub fn sorted_unique_ids(mut ids: Vec<Id>) -> Vec<Id> {
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Quotes one folded query as an FTS5 phrase. Doubling a quote is FTS5's
/// string-literal escape; the query never becomes FTS syntax.
pub fn sqlite_fts_query(query: &str) -> String {
    format!("\"{}\"", query.replace('"', "\"\""))
}

/// Makes one folded query a literal SQL LIKE substring. Both backends use the
/// same escape rule so `%`, `_`, and `\\` remain searchable characters.
pub fn search_like_pattern(query: &str) -> String {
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
pub fn ordered_events(mut events: Vec<Event>, limit: Option<usize>) -> Vec<Event> {
    events.sort_by_key(|event| event.seq);
    if let Some(limit) = limit {
        events.truncate(limit);
    }
    events
}

/// The Conversations whose current Hot ACL may authorize a Run page.
#[derive(Clone, Debug)]
pub struct RunListQuery {
    pub acting: Id,
    pub chats: Vec<Id>,
    pub bot: Option<Id>,
    pub chat: Option<Id>,
    pub thread: Option<Id>,
    pub before_seq: Option<Seq>,
    /// The maximum number of terminal rows to fetch. Active markers are not
    /// capped, so the caller can merge them into the same page.
    pub terminal_limit: usize,
}

/// The child Runs one trace header lists.
#[derive(Clone, Debug)]
pub struct RunChildrenQuery {
    pub parent: Id,
    pub acting: Id,
    pub chat: Id,
    pub limit: usize,
}

/// The scope of one Subagent history read.
#[derive(Clone, Debug, Default)]
pub struct SubagentQuery {
    pub chat: Option<Id>,
    pub bot: Option<Id>,
    pub acting: Option<Id>,
    pub subagent: Option<Id>,
    /// `None` does not filter by Thread; `Some(None)` selects the Chat-level
    /// anchor, and `Some(Some(thread))` selects one Group Thread.
    pub thread: Option<Option<Id>>,
    pub limit: Option<usize>,
    /// Select only active Runs and omit terminal result/error/step payloads.
    pub active_only: bool,
}

/// One projected Run and the auxiliary values its history view needs.
#[derive(Clone, Debug)]
pub struct RunSnapshot {
    pub run: RunView,
    pub metadata: Option<StoredRunMetadata>,
    pub has_reasoning: bool,
    /// Only the fields needed to count external calls in list and summary
    /// reads. Full actions are loaded only for a one-Run detail read.
    pub action_tools: Vec<RunActionTool>,
}

/// The small action projection used by list and Message summary reads.
#[derive(Clone, Debug)]
pub struct RunActionTool {
    pub tool: String,
    pub server: Option<Id>,
    /// The path a file tool reached, read with the call so a finished Run's
    /// folded line can name the File without a detail read.
    pub path: Option<String>,
    /// How the call ended.
    pub status: neha::record::ActionStatus,
    /// The cleaned model intent the call carried, when it is a broad built-in
    /// tool that accepts one or a `process_start` with a label.
    pub intent: Option<String>,
    /// The first four `screen_act` action kinds joined by `|`.
    pub screen_kinds: Option<String>,
    /// The URL a `browser_navigate` call opens, projected for list summaries.
    pub browser_url: Option<String>,
    /// The query a `browser_snapshot` call filters by.
    pub browser_query: Option<String>,
    /// The first four `browser_act` action kinds joined by `|`.
    pub browser_kinds: Option<String>,
    /// The most descriptive non-sensitive scalar argument an MCP call carried.
    pub mcp_arg: Option<String>,
    /// The skill name a `run_skill_script` or `skill` call named.
    pub skill_arg: Option<String>,
    /// The source and destination paths a `transfer_file` call named.
    pub from_path: Option<String>,
    pub to_path: Option<String>,
    /// A bounded prefix of a `shell` call's command, when it is a shell call.
    pub command: Option<String>,
    /// The process exit code a `shell` call recorded, when it recorded one.
    pub exit_code: Option<i32>,
    /// The script name a `run_skill_script` call invoked, when it did.
    pub script: Option<String>,
    /// A complete listing result, loaded only for the listing tools so count
    /// hints match the live view.
    pub listing_output: Option<String>,
    /// Only built-in management calls contribute these identities. Neither
    /// the tool output nor the instructions travel in a summary.
    pub created_bot: Option<Id>,
    pub instructions_bot: Option<Id>,
    /// A bounded prefix of the failure message, when the call recorded one.
    pub error: Option<String>,
}

/// One SQL snapshot of Run rows. `watermark` fences the Hot active overlay so
/// a list never mixes a newer Hot row with an older terminal page.
#[derive(Clone, Debug)]
pub struct RunSnapshotBatch {
    pub runs: Vec<RunSnapshot>,
    pub watermark: Seq,
}

/// The Run identity, cursor, and action digest one picture route needs.
#[derive(Clone, Debug)]
pub struct ActionImageSnapshot {
    pub run: Id,
    pub chat: Id,
    pub acting: Id,
    pub status: RunStatus,
    pub seq: Seq,
    pub digest: Option<String>,
}

/// The Run identity and status needed by gates without loading its body.
#[derive(Clone, Debug)]
pub struct RunIdentity {
    pub id: Id,
    pub chat: Id,
    pub thread: Option<Id>,
    pub bot: Id,
    pub acting: Id,
    pub subagent: Option<Id>,
    pub origin: RunOrigin,
    pub status: RunStatus,
    pub seq: Seq,
}

#[derive(Debug)]
pub struct RunIdentityRow {
    pub run_id: String,
    pub chat_id: String,
    pub thread_id: Option<String>,
    pub bot_id: String,
    pub acting_id: String,
    pub subagent: Option<String>,
    pub origin: String,
    pub status: String,
    pub seq: i64,
}

impl RunIdentityRow {
    pub fn into_identity(self) -> Result<RunIdentity, StoreError> {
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
pub struct ActionImageRow {
    pub run_id: String,
    pub chat_id: String,
    pub acting_id: String,
    pub status: String,
    pub seq: i64,
    pub image_sha256: Option<String>,
}

impl ActionImageRow {
    pub fn into_snapshot(self) -> Result<ActionImageSnapshot, StoreError> {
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
pub struct SubagentRun {
    pub id: Id,
    pub subagent: Id,
    pub chat: Id,
    pub bot: Id,
    pub acting: Id,
    pub origin: RunOrigin,
    pub seq: Seq,
    pub started_at: Option<Timestamp>,
    pub status: RunStatus,
    pub title: Option<String>,
    pub result: Option<String>,
    pub error: Option<String>,
    pub steps: u32,
    pub plan: u32,
    pub tainted: Option<bool>,
    /// Whether the child read content outside its Computer; a row written
    /// before the field existed keeps `None`, which fails closed to external.
    pub external_taint: Option<bool>,
}

/// One consistent Subagent history read.
#[derive(Clone, Debug)]
pub struct SubagentBatch {
    pub runs: Vec<SubagentRun>,
}

/// The joined Run row decoded without trusting malformed legacy JSON.
#[derive(Debug)]
pub struct RunReadRow {
    pub run: RunRow,
    pub finished_at: Option<i64>,
    pub model_name: Option<String>,
    pub thinking_level: Option<String>,
    pub reasoning_present: i64,
}

impl RunReadRow {
    pub fn into_snapshot(self) -> Result<RunSnapshot, StoreError> {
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
pub struct SubagentReadRow {
    pub run_id: String,
    pub subagent: String,
    pub chat_id: String,
    pub bot_id: String,
    pub acting_id: String,
    pub origin: String,
    pub seq: i64,
    pub started_at: Option<i64>,
    pub status: String,
    pub subagent_title: Option<String>,
    pub result: Option<String>,
    pub error: Option<String>,
    pub step_count: i64,
    pub plan_count: i64,
    /// The raw projection code; decode with `state::taint::decode_projection`.
    pub taint_code: Option<i64>,
}

pub fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

pub fn id(text: String) -> Result<Id, StoreError> {
    text.parse().map_err(|_| corrupt("id is not a UUID"))
}

pub fn optional_id(text: Option<String>) -> Result<Option<Id>, StoreError> {
    text.map(id).transpose()
}

pub fn timestamp(value: i64) -> Result<Timestamp, StoreError> {
    Timestamp::from_microseconds(value).ok_or_else(|| corrupt("timestamp is out of range"))
}

pub fn optional_timestamp(value: Option<i64>) -> Result<Option<Timestamp>, StoreError> {
    value.map(timestamp).transpose()
}

pub fn seq(value: i64) -> Result<Seq, StoreError> {
    Seq::from_i64(value).ok_or_else(|| corrupt("sequence is out of range"))
}

pub fn optional_seq(value: Option<i64>) -> Result<Option<Seq>, StoreError> {
    value.map(seq).transpose()
}

pub fn boolean(value: i64) -> Result<bool, StoreError> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(corrupt("projection boolean is not zero or one")),
    }
}

pub fn count(value: i64) -> Result<u32, StoreError> {
    u32::try_from(value).map_err(|_| corrupt("projection count is out of range"))
}

pub fn total(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| corrupt("projection count is negative"))
}

pub fn bytes(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| corrupt("projection byte count is negative"))
}

pub fn json<T: DeserializeOwned>(text: &str) -> Result<T, StoreError> {
    serde_json::from_str(text)
        .map_err(|error| corrupt(format!("projection JSON is invalid: {error}")))
}

pub fn scalar<T: DeserializeOwned>(text: String) -> Result<T, StoreError> {
    serde_json::from_value(Value::String(text))
        .map_err(|error| corrupt(format!("projection scalar is invalid: {error}")))
}

fn optional_json<T: DeserializeOwned>(text: Option<String>) -> Result<Option<T>, StoreError> {
    text.map(|text| json(&text)).transpose()
}

/// Decodes the same Checked/Started proof that Hot `standing_check_is_baseline`
/// uses. A malformed outcome makes the projection fall back rather than guess.
pub fn standing_baseline_runs(outcomes: impl IntoIterator<Item = String>) -> Option<HashSet<Id>> {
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

impl MessageRow {
    pub fn into_view(self) -> Result<MessageView, StoreError> {
        let file = optional_id(self.file_id)?;
        let files =
            optional_json::<Vec<Id>>(self.files_json.filter(|json| !json.trim().is_empty()))?
                .unwrap_or_default();
        let files = neha::record::canonical_message_files(file, &files);
        Ok(MessageView {
            id: id(self.message_id)?,
            chat: id(self.chat_id)?,
            author: json(&self.author)?,
            acting: optional_id(self.acting_id)?,
            text: self.text,
            file: files.first().copied(),
            files,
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
    pub fn into_snapshot(self) -> Result<ThreadSnapshot, StoreError> {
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
    pub fn into_view(self) -> Result<FileView, StoreError> {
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
    pub fn into_view(self) -> Result<TaskView, StoreError> {
        Ok(TaskView {
            task: id(self.task_id)?,
            group: id(self.group_id)?,
            root_message: id(self.root_message_id)?,
            thread: id(self.thread_id)?,
            owner: id(self.owner_id)?,
            assignee: optional_id(self.assignee_id)?,
            tags: json(&self.tags_json)?,
            needs: json(&self.needs_json)?,
            origin_message: None,
            external_taint: None,
            state: scalar(self.state)?,
            active_run: optional_id(self.active_run_id)?,
            claimed_by: optional_id(self.claimed_by_id)?,
            created: timestamp(self.created)?,
            changed_seq: seq(self.changed_seq)?,
        })
    }
}

impl CompactionRow {
    pub fn into_view(self) -> Result<CompactionView, StoreError> {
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
    pub fn into_view(self) -> Result<StandingWorkFireView, StoreError> {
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
    pub fn into_view(self) -> Result<RunView, StoreError> {
        let usage = Usage {
            uncached_input: bytes(self.usage_uncached_input)?,
            cache_read: bytes(self.usage_cache_read)?,
            cache_write: bytes(self.usage_cache_write)?,
            output: bytes(self.usage_output)?,
            reasoning: bytes(self.usage_reasoning)?,
        };
        let (tainted, external_taint) = crate::state::taint::decode_projection(self.taint_code);
        // The projection keeps no column for the failure class. The fixed
        // sentence the Run's end wrote names it, by the same rule a replay
        // applies to an end that carries none.
        let error_code = self
            .error
            .as_deref()
            .and_then(crate::state::runs::legacy_error_code)
            .map(str::to_owned);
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
            origin_attended: false,
            origin_standing_work: None,
            standing_work: optional_id(self.standing_work_id)?,
            quiet: boolean(self.quiet)?,
            standing_command: self.standing_command,
            standing_interval: self.standing_interval.map(bytes).transpose()?,
            standing_generation: self.standing_generation.map(bytes).transpose()?,
            standing_scheduled_at: optional_timestamp(self.standing_scheduled_at)?,
            standing_manual: boolean(self.standing_manual)?,
            standing_instruction: None,
            session_time_zone: None,
            locale: None,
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
            finished_at: optional_timestamp(self.finished_at)?,
            status: scalar(self.status)?,
            reply: optional_id(self.reply_id)?,
            usage: Some(usage),
            usage_seq: seq(self.usage_seq)?,
            error: self.error,
            error_code,
            approval: optional_id(self.approval_id)?,
            vault_request: optional_id(self.vault_request_id)?,
            question: optional_id(self.question_id)?,
            cwd: self.cwd,
            cwd_writable: boolean(self.cwd_writable)?,
            once_grant: None,
            once_read_grant: None,
            computer: optional_id(self.computer_id)?,
            access: optional_json(self.access_json)?,
            tainted,
            external_taint,
            steps: json::<Vec<StepDto>>(&self.steps_json)?
                .into_iter()
                .map(StepView::from)
                .collect(),
            actions: Vec::new(),
            plan: json(&self.plan_json)?,
            waiting: optional_json(self.waiting_json)?,
        })
    }
}

impl ActionRow {
    pub fn into_view(self) -> Result<ActionView, StoreError> {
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
    pub fn into_view(self) -> Result<PageView, StoreError> {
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
            public_link: None,
        })
    }
}

impl PagePublicLinkRow {
    /// Decodes one `page_public_links` projection row.
    pub fn from_parts(
        page_id: String,
        token_hash: String,
        enabled_at: i64,
        seq_value: i64,
    ) -> Result<Self, StoreError> {
        Ok(Self {
            page: id(page_id)?,
            token_hash,
            enabled_at: timestamp(enabled_at)?,
            seq: seq(seq_value)?,
        })
    }
}

impl BotTemplateLinkRow {
    /// Decodes one `bot_template_links` projection row.
    pub fn from_parts(
        bot_id: String,
        token_hash: Option<String>,
        published_at: i64,
        updated_at: i64,
        revoked_at: Option<i64>,
        seq_value: i64,
    ) -> Result<Self, StoreError> {
        Ok(Self {
            bot: id(bot_id)?,
            token_hash,
            published_at: timestamp(published_at)?,
            updated_at: timestamp(updated_at)?,
            revoked_at: revoked_at.map(timestamp).transpose()?,
            seq: seq(seq_value)?,
        })
    }
}

impl MemoryRow {
    pub fn into_view(self) -> Result<MemoryView, StoreError> {
        Ok(MemoryView {
            memory: id(self.memory_id)?,
            bot: id(self.bot_id)?,
            kind: scalar(self.kind)?,
            scope: scalar(self.scope)?,
            scope_id: optional_id(self.scope_id)?,
            author: id(self.author_id)?,
            author_bot: boolean(self.author_bot)?,
            acting: id(self.acting_id)?,
            source: id(self.source_id)?,
            source_kind: scalar(self.source_kind)?,
            text: self.text,
            at: timestamp(self.at)?,
            seq: seq(self.seq)?,
            superseded: boolean(self.superseded)?,
            superseded_by: optional_id(self.superseded_by)?,
        })
    }
}

impl VaultRequestRow {
    pub fn into_view(self) -> Result<VaultRequestView, StoreError> {
        Ok(VaultRequestView {
            request: id(self.request_id)?,
            run: id(self.run_id)?,
            chat: id(self.chat_id)?,
            bot: id(self.bot_id)?,
            acting: id(self.acting_id)?,
            step: count(self.step)?,
            index: count(self.call_index)?,
            call: self.call_id,
            kind: scalar(self.kind)?,
            name: self.name,
            label: self.label,
            purpose: self.purpose,
            replace: optional_id(self.replace_id)?,
            template: self.template.map(scalar).transpose()?,
            schema: optional_json(self.schema_json)?,
            defaults: optional_json(self.defaults_json)?,
            ephemeral_only: boolean(self.ephemeral_only)?,
            granted_entry: optional_id(self.granted_entry_id)?,
            granted_persistent: boolean(self.granted_persistent)?,
            saved: boolean(self.saved)?,
            declined: boolean(self.declined)?,
            expired: boolean(self.expired)?,
            answered: boolean(self.answered)?,
            expires_at: optional_timestamp(self.expires_at)?,
            seq: seq(self.seq)?,
        })
    }
}

pub fn page_summary(page: PageView, account: Id) -> PageSummary {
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

/// The Standing Work firing columns needed to rebuild its public history view.
#[derive(Debug)]
pub struct StandingHistoryRow {
    pub scheduled_at: i64,
    pub fired_at: i64,
    pub outcome_json: String,
    pub run_status: Option<String>,
    pub run_error: Option<String>,
}

#[derive(Debug)]
pub struct PageVersionReadRow {
    pub page_id: String,
    pub version: i64,
    pub media_type: String,
    pub size: i64,
    pub sha256: String,
    pub at: i64,
    pub seq: i64,
}

#[derive(Debug)]
pub struct QuestionReadRow {
    pub question_id: String,
    pub message_id: Option<String>,
    pub run_id: String,
    pub chat_id: String,
    pub bot_id: String,
    pub acting_id: String,
    pub step: i64,
    pub call_index: i64,
    pub call: String,
    pub input_json: String,
    pub decision_json: Option<String>,
    pub answer_id: Option<String>,
    pub expired: i64,
    pub closed: i64,
    pub expires_at: Option<i64>,
    pub seq: i64,
}

impl SubagentReadRow {
    pub fn into_run(self) -> Result<SubagentRun, StoreError> {
        let (tainted, external_taint) = crate::state::taint::decode_projection(self.taint_code);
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
            tainted,
            external_taint,
        })
    }
}

impl PageVersionReadRow {
    pub fn into_version(self) -> Result<(Id, crate::state::PageVersionView), StoreError> {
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

impl QuestionReadRow {
    pub fn into_view(self) -> Result<crate::state::QuestionView, StoreError> {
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
            index: count(self.call_index)?,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// One projection row of a Run that failed with `error`.
    fn failed_run_row(error: &str) -> RunRow {
        RunRow {
            run_id: Id::new().to_string(),
            chat_id: Id::new().to_string(),
            thread_id: None,
            bot_id: Id::new().to_string(),
            acting_id: Id::new().to_string(),
            command_id: Id::new().to_string(),
            message_id: Id::new().to_string(),
            origin: "user".to_owned(),
            quiet: 0,
            standing_work_id: None,
            standing_scheduled_at: None,
            standing_command: None,
            standing_interval: None,
            standing_generation: None,
            standing_manual: 0,
            status: "failed".to_owned(),
            started_at: Some(1),
            started_seq: Some(2),
            seq: 3,
            usage_seq: 3,
            reply_id: None,
            error: Some(error.to_owned()),
            approval_id: None,
            vault_request_id: None,
            question_id: None,
            cwd: None,
            cwd_writable: 0,
            computer_id: None,
            access_json: None,
            usage_uncached_input: 0,
            usage_cache_read: 0,
            usage_cache_write: 0,
            usage_output: 0,
            usage_reasoning: 0,
            steps_json: "[]".to_owned(),
            plan_json: "[]".to_owned(),
            waiting_json: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            result: None,
            delivered: 0,
            taint_code: None,
            finished_at: Some(4),
        }
    }

    #[test]
    fn a_cold_run_read_names_a_legacy_failure_by_its_sentence() {
        // The projection keeps no column for the class, so an older record
        // and one written now both read their class from the sentence the
        // Space wrote; a failure outside the vocabulary keeps none.
        for (error, code) in [
            (
                "I could not answer: the Provider filtered the reply",
                Some("filtered"),
            ),
            ("The Model returned an empty reply.", Some("empty_reply")),
            (
                "I could not answer: the Provider could not be reached (timeout): timed out",
                Some("provider_unavailable"),
            ),
            (
                "I could not answer: the Deployment's hosted Model service is temporarily \
                 unavailable; ask your Deployment Operator to check upstream status",
                Some("provider_unavailable"),
            ),
            ("I could not finish the run: x", None),
        ] {
            let run = failed_run_row(error).into_view().expect("a valid row");
            assert_eq!(run.status, RunStatus::Failed);
            assert_eq!(run.error.as_deref(), Some(error));
            assert_eq!(run.error_code.as_deref(), code, "{error}");
        }
    }
}
