//! Backend-neutral projection reads and their row-to-domain decoding.
//!
//! SQL backends return the authoritative projection rows. Commands apply the
//! current Hot ACL after this snapshot read and recheck resource presence before
//! answering, so a deletion that won the race fails closed.

use crate::state::{
    AutomationFireView, BotUsage, CompactionView, FileView, LastMessagePreview, MessageView,
    RunView, TaskView, ThreadView,
};
use crate::store::StoreError;
use neha::id::Id;
use neha::seq::Seq;
use neha::surface::PageView;
use neha::time::Timestamp;
use std::collections::{BTreeMap, BTreeSet, HashMap};

mod decode;
mod history;
mod queries;

pub use crate::state::wakeup::{PendingWaitExpiry, WakeupHydration, WakeupQuietRun};
pub use decode::{
    ActionImageRow, AutomationHistoryRow, PageVersionReadRow, QuestionReadRow, RunIdentityRow,
    RunReadRow, SubagentReadRow, automation_baseline_runs, boolean, bytes, corrupt, count,
    decode_work_plan, id, json, optional_id, optional_seq, optional_timestamp, page_summary,
    projected_usage, read_limit, scalar, search_like_pattern, seq, sorted_unique_ids,
    sqlite_fts_query, timestamp, total,
};
pub use history::{
    AutomationBaselineRequest, AutomationOccurrence, BotReplyQuery, HandoffBudgetRequest,
    HistoryAuthor, HistoryRequest, HistorySearchRequest, HistorySnapshot, HistoryWindowRequest,
    SteerMessages, WakeupHydrationRequest, user_message_cutoff_for_run,
};
#[cfg(any(test, feature = "test-support"))]
pub use history::{
    HistorySnapshotHook, clear_history_snapshot_hook_for_test, run_history_snapshot_hook,
    set_history_snapshot_hook_for_test,
};
pub use queries::{
    ActionImageSnapshot, ActiveMainRun, ActiveSubagentRun, BotTemplateLinkRow,
    ConversationUserRunsQuery, DEFAULT_HISTORY_LIST_ROWS, DeliveryContext, DeliveryContextQuery,
    DigestWatermark, FailedRunMark, FileSearch, FileSearchMatch, LaneRunQuery, LaneRuns,
    LatestNonSelfMessage, MAX_HISTORY_LIST_ROWS, MAX_PREVIEW_TEXT_BYTES, MessagePageQuery,
    MessagePageRows, MessageSearch, PageCursor, PageLibraryRows, PagePublicLinkRow, PageWindow,
    ParticipatedThreadsResult, PendingDeliveryQuery, ProjectionMetrics, ProjectionRecentRun,
    PushMessage, PushNotificationRequest, PushNotifications, PushRun, QueuePlaceQuery,
    READ_BATCH_ROWS, ReadWatermark, RunActionTool, RunChildrenQuery, RunIdentity, RunListQuery,
    RunSnapshot, RunSnapshotBatch, RunStatusCounts, RunUsageRead, SubagentBatch, SubagentQuery,
    SubagentRun, TaskAssignment, ThreadActivity, ThreadActivityRequest, ThreadSnapshot,
    UnreadRootSignal, UnreadThreadSignal, history_list_limit, truncate_preview_text,
};

/// Maximum ordinary (non-`manual_unread`) Thread watermarks returned by a
/// Space-wide `ReadWatermarks` read (`conversation = None`) so connect
/// snapshots stay bounded.
pub const ORDINARY_THREAD_WATERMARK_LIMIT: usize = 2_000;

/// Filter applied by [`ReadRequest::Tasks`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskListFilter {
    /// Return every Task in the requested Groups.
    All,
    /// Return only `ready` Tasks with no active Run bound.
    ReadyUnbound,
    /// Return only `claimed` or `in_progress` Tasks.
    InProgress,
    /// Return only `blocked` Tasks with no active Run bound.
    BlockedUnbound,
}

#[derive(Clone, Debug)]
pub enum ReadRequest {
    Messages {
        chat: Id,
        thread: Option<Id>,
        after: Seq,
        limit: Option<usize>,
    },
    /// Every summon-added and summon-dismissed event at or after
    /// `since_micros`, oldest first.
    SummonEvents {
        since_micros: i64,
    },
    /// Latest failed Run per `(chat_id, thread_id)` pair, for failed Task
    /// aging and dismissal baselines.
    LatestFailedRuns {
        pairs: Vec<(Id, Id)>,
    },
    MessagePage(MessagePageQuery),
    LastMessagePreviews {
        chats: Vec<Id>,
    },
    Threads {
        group: Id,
        archived: neha::surface::ArchiveFilter,
        before: Option<(Seq, Id)>,
        limit: Option<usize>,
    },
    ThreadsByIds {
        ids: Vec<Id>,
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
        filter: TaskListFilter,
        after_task: Option<Id>,
        limit: Option<usize>,
        archived: neha::surface::ArchiveFilter,
        /// When set, completed Tasks must have entered `completed` at or after this instant.
        completed_since: Option<neha::time::Timestamp>,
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
    /// Reads specific Messages by ID in one batched projection query.
    MessagesByIds {
        ids: Vec<Id>,
    },
    Run {
        run: Id,
    },
    /// The latest top-level Run of one Group or Board Thread, whatever its
    /// status, ordered by its record cursor.
    LatestThreadRun {
        chat: Id,
        thread: Id,
    },
    /// Whether another top-level Run in the same Group or Board Thread
    /// succeeded after `run` was queued (`seq`) or after its last recorded
    /// activity (`finished_at`).
    ThreadHasNewerSucceededRun {
        chat: Id,
        thread: Id,
        run: Id,
        seq: Seq,
        finished_at: Timestamp,
    },
    RunIdentity {
        run: Id,
    },
    /// Reads only the acting User and usage total of one Run.
    RunUsage {
        run: Id,
    },
    /// Returns the Schedule Automation a Run's `RunQueued` fact named for its
    /// inherited lineage, when any. `queued_seq` locates the queuing event for
    /// the pre-schema-77 PostgreSQL fallback.
    RunOriginAutomation {
        run: Id,
        queued_seq: Seq,
    },
    /// Distinct startup restart-recovery boots that closed at least one
    /// action at or after `since`, read from the `commands` receipts.
    RecentRestartRecoveryBootCount {
        since: Timestamp,
    },
    Runs(RunReadRequest),
    /// Follow-up input Message IDs (Question answers and steer Messages) that
    /// belonged to the named Runs within `(min_seq, max_seq]`.
    RunInputMessages {
        runs: Vec<Id>,
        min_seq: Seq,
        max_seq: Seq,
    },
    Subagents(SubagentQuery),
    BotUsages {
        bot: Option<Id>,
        now: Timestamp,
    },
    /// Folder reservations of one Computer, restricted to `folders` when it
    /// names any; an empty list reads every reservation the Computer holds.
    BotWorkspaceDirReservations {
        computer: Id,
        folders: Vec<String>,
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
    ReadWatermarks {
        user: Id,
        conversation: Option<Id>,
    },
    ReadWatermarksForThreads {
        user: Id,
        targets: Vec<(Id, Id)>,
    },
    LatestNonSelfMessages {
        user: Id,
        chats: Vec<Id>,
        roots_only: bool,
    },
    UnreadRootSignals {
        user: Id,
        groups: Vec<(Id, Seq)>,
    },
    RecentActiveThreads {
        groups: Vec<Id>,
        after_seq: Seq,
        limit_per_group: usize,
    },
    UnreadThreadSignals {
        user: Id,
        targets: Vec<(Id, Id, Seq)>,
    },
    ParticipatedThreads {
        user: Id,
        groups: Vec<Id>,
        limit: usize,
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
    SearchMessages(MessageSearch),
    SearchFiles(FileSearch),
    SearchConversationHistory(HistorySearchRequest),
    ReadConversationWindow(HistoryWindowRequest),
    GroupThreadActivity(ThreadActivityRequest),
    HistorySnapshot(HistoryRequest),
    BotReplied(BotReplyQuery),
    HandoffCount(HandoffBudgetRequest),
    AutomationHistory {
        work: Id,
        limit: usize,
    },
    AutomationBaseline(AutomationBaselineRequest),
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
        thread: Option<Id>,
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
    AutomationActiveRuns {
        work: Option<Id>,
    },
    AutomationOccurrence {
        work: Id,
        scheduled_at: Timestamp,
    },
    AutomationHandledOccurrences {
        work: Id,
        from: Timestamp,
        until: Option<Timestamp>,
    },
    AutomationUnfiredChecks,
    AutomationAdmissionsInWindow {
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
    QuestionsForRuns {
        runs: Vec<Id>,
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
    ArchivedTaskGroups {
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
    /// Recent memory texts explicitly deleted by a User (`Author::User`) in
    /// one `(bot, scope, scope_id, acting)` scope, newest first, so silent
    /// compaction flushes do not resurrect them.
    UserRemovedMemories {
        bot: Id,
        scope: neha::memory::MemoryScope,
        scope_id: Option<Id>,
        acting: Id,
        limit: usize,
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
    /// One Run of any status with only its most recent action rows, for
    /// bounded cross-Run trace reads.
    Trace { run: Id, action_limit: usize },
    /// Several Runs of any status, each with only its most recent action
    /// rows, for bounded cross-Run trace reads in one round trip. Each Run is
    /// projected from the summary columns only: `steps` and `plan` are empty.
    Traces { runs: Vec<Id>, action_limit: usize },
    /// The terminal page and active markers for one authorized list scope.
    List(RunListQuery),
    /// The Subagent Runs one parent trace lists.
    Children(RunChildrenQuery),
    /// The named Runs needed to fill Message summaries.
    Ids(Vec<Id>),
    /// Every Run anchored to one Message for one `(chat, bot, acting)` scope,
    /// regardless of origin or status (without loading action rows).
    AnchorMessage {
        chat: Id,
        bot: Id,
        acting: Id,
        message: Id,
    },
    /// Prior terminal User Runs in one Conversation/Thread for stopped-Run
    /// isolation and conditional failed-Run handoff.
    ConversationUserHistory(ConversationUserRunsQuery),
    /// Prior terminal Runs in one Conversation/Thread for bounded tool-trace
    /// replay, without the failed-Run handoff's action-tool summaries.
    ConversationUserHistoryForTrace(ConversationUserRunsQuery),
}

#[derive(Debug)]
pub enum ReadResponse {
    Messages(Vec<MessageView>),
    SummonEvents(Vec<neha::record::Event>),
    LatestFailedRuns(HashMap<(Id, Id), FailedRunMark>),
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
    RunUsage(Box<Option<RunUsageRead>>),
    RunOriginAutomation(Option<Id>),
    RestartRecoveryBootCount(u64),
    ThreadHasNewerSucceededRun(bool),
    Runs(RunSnapshotBatch),
    RunInputMessages(HashMap<Id, Vec<Id>>),
    Subagents(SubagentBatch),
    BotUsages(HashMap<Id, BotUsage>),
    BotWorkspaceDirReservations(HashMap<String, Option<Id>>),
    File(Option<FileView>),
    ActionImage(Option<ActionImageSnapshot>),
    Page(Option<PageView>),
    Pages(Vec<PageView>),
    PageWindow(PageWindow),
    PagePublicLink(Option<PagePublicLinkRow>),
    PagePublicLinks(Vec<PagePublicLinkRow>),
    BotTemplateLink(Option<BotTemplateLinkRow>),
    DigestWatermark(Option<DigestWatermark>),
    ReadWatermarks(Vec<ReadWatermark>),
    LatestNonSelfMessages(BTreeMap<Id, LatestNonSelfMessage>),
    UnreadRootSignals(BTreeMap<Id, UnreadRootSignal>),
    RecentActiveThreads(BTreeMap<Id, Vec<ThreadSnapshot>>),
    UnreadThreadSignals(BTreeMap<(Id, Id), UnreadThreadSignal>),
    ParticipatedThreads(ParticipatedThreadsResult),
    LibraryPins(Vec<neha::surface::LibraryPinKey>),
    PageLibrary(PageLibraryRows),
    SearchMessages(Vec<MessageView>),
    SearchFiles(Vec<FileSearchMatch>),
    ThreadActivity(Vec<ThreadActivity>),
    HistorySnapshot(HistorySnapshot),
    BotReplied(bool),
    HandoffCount(u64),
    AutomationHistory(Option<Vec<AutomationFireView>>),
    AutomationBaseline(Option<neha::computer::ShellOutput>),
    PushNotifications(PushNotifications),
    PendingDeliveries(Vec<RunView>),
    LaneRuns(LaneRuns),
    ActiveSubagentRuns(Vec<ActiveSubagentRun>),
    ActiveMainRuns(Vec<ActiveMainRun>),
    DeliveryContext(DeliveryContext),
    QueuePlace(u32),
    ActiveTaskForRun(Option<Id>),
    SteerMessages(SteerMessages),
    AutomationActiveRuns(Vec<Id>),
    AutomationOccurrence(Box<AutomationOccurrence>),
    AutomationHandledOccurrences(std::collections::BTreeSet<Timestamp>),
    AutomationUnfiredChecks(Vec<Id>),
    AutomationAdmissions(u64),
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
    ArchivedTaskGroups(BTreeSet<Id>),
    Approvals(Vec<crate::state::ApprovalView>),
    ApprovalsByRun(HashMap<Id, crate::state::ApprovalView>),
    Memories(Vec<crate::state::MemoryView>),
    RemovedMemoryTexts(Vec<String>),
    MemoryCount(u64),
    Memory(Box<Option<crate::state::MemoryView>>),
    OwnerMemoryCounts(HashMap<Id, u32>),
    VaultRequest(Box<Option<crate::state::VaultRequestView>>),
    VaultRequests(Vec<crate::state::VaultRequestView>),
    VaultUses(Vec<Id>),
    RunStatusCounts(RunStatusCounts),
    Metrics(ProjectionMetrics),
}

/// Generates the `ReadResponse` accessors. Each tuple names the accessor, the
/// variant it unwraps, the returned type, and the text `wrong_response`
/// reports for every other variant. A `boxed` variant dereferences the `Box`
/// its payload is stored in.
macro_rules! read_response_extractors {
    (direct: $(($fn_name:ident, $Variant:ident, $Ret:ty, $expected:literal)),* $(,)?) => {
        $(
            pub fn $fn_name(self) -> Result<$Ret, StoreError> {
                match self {
                    Self::$Variant(value) => Ok(value),
                    _ => Err(Self::wrong_response($expected)),
                }
            }
        )*
    };
    (boxed: $(($fn_name:ident, $Variant:ident, $Ret:ty, $expected:literal)),* $(,)?) => {
        $(
            pub fn $fn_name(self) -> Result<$Ret, StoreError> {
                match self {
                    Self::$Variant(value) => Ok(*value),
                    _ => Err(Self::wrong_response($expected)),
                }
            }
        )*
    };
}

impl ReadResponse {
    fn wrong_response(expected: &str) -> StoreError {
        StoreError::Corrupt(format!(
            "the projection reader returned the wrong row kind for {expected}"
        ))
    }

    read_response_extractors! {
        direct:
            (messages, Messages, Vec<MessageView>, "messages"),
            (summon_events, SummonEvents, Vec<neha::record::Event>, "summon events"),
            (latest_failed_runs, LatestFailedRuns, HashMap<(Id, Id), FailedRunMark>, "latest failed Runs"),
            (message_page, MessagePage, MessagePageRows, "message page"),
            (last_message_previews, LastMessagePreviews, BTreeMap<Id, LastMessagePreview>, "last message previews"),
            (pages, Pages, Vec<PageView>, "pages"),
            (page_window, PageWindow, PageWindow, "page window"),
            (page_public_link, PagePublicLink, Option<PagePublicLinkRow>, "page public link"),
            (page_public_links, PagePublicLinks, Vec<PagePublicLinkRow>, "page public links"),
            (bot_template_link, BotTemplateLink, Option<BotTemplateLinkRow>, "bot template link"),
            (library_pins, LibraryPins, Vec<neha::surface::LibraryPinKey>, "library pins"),
            (digest_watermark, DigestWatermark, Option<DigestWatermark>, "digest watermark"),
            (read_watermarks, ReadWatermarks, Vec<ReadWatermark>, "read watermarks"),
            (latest_non_self_messages, LatestNonSelfMessages, BTreeMap<Id, LatestNonSelfMessage>, "latest non-self messages"),
            (unread_root_signals, UnreadRootSignals, BTreeMap<Id, UnreadRootSignal>, "unread root signals"),
            (recent_active_threads, RecentActiveThreads, BTreeMap<Id, Vec<ThreadSnapshot>>, "recent active threads"),
            (unread_thread_signals, UnreadThreadSignals, BTreeMap<(Id, Id), UnreadThreadSignal>, "unread thread signals"),
            (participated_threads, ParticipatedThreads, ParticipatedThreadsResult, "participated threads"),
            (threads, Threads, Vec<ThreadSnapshot>, "threads"),
            (files, Files, Vec<FileView>, "files"),
            (tasks, Tasks, Vec<TaskView>, "tasks"),
            (task_assignments, TaskAssignments, Vec<TaskAssignment>, "task assignments"),
            (runs, Runs, RunSnapshotBatch, "Run history"),
            (run_input_messages, RunInputMessages, HashMap<Id, Vec<Id>>, "Run input Messages"),
            (run_origin_automation, RunOriginAutomation, Option<Id>, "Run origin Automation"),
            (restart_recovery_boot_count, RestartRecoveryBootCount, u64, "restart recovery boot count"),
            (thread_has_newer_succeeded_run, ThreadHasNewerSucceededRun, bool, "newer succeeded Run in thread"),
            (subagents, Subagents, SubagentBatch, "Subagent history"),
            (bot_usages, BotUsages, HashMap<Id, BotUsage>, "bot usages"),
            (bot_workspace_dir_reservations, BotWorkspaceDirReservations, HashMap<String, Option<Id>>, "Bot workspace folder reservations"),
            (file, File, Option<FileView>, "file"),
            (action_image, ActionImage, Option<ActionImageSnapshot>, "action image"),
            (page, Page, Option<PageView>, "page"),
            (page_library, PageLibrary, PageLibraryRows, "page library"),
            (search_messages, SearchMessages, Vec<MessageView>, "Message search"),
            (search_files, SearchFiles, Vec<FileSearchMatch>, "File search"),
            (thread_activity, ThreadActivity, Vec<ThreadActivity>, "Group Thread activity"),
            (history_snapshot, HistorySnapshot, HistorySnapshot, "history snapshot"),
            (bot_replied_since, BotReplied, bool, "Bot reply"),
            (handoff_count, HandoffCount, u64, "handoff count"),
            (automation_history, AutomationHistory, Option<Vec<AutomationFireView>>, "Automation history"),
            (automation_baseline, AutomationBaseline, Option<neha::computer::ShellOutput>, "Automation baseline"),
            (automation_admissions, AutomationAdmissions, u64, "Automation admissions"),
            (push_notifications, PushNotifications, PushNotifications, "push notifications"),
            (pending_deliveries, PendingDeliveries, Vec<RunView>, "pending deliveries"),
            (lane_runs, LaneRuns, LaneRuns, "lane Runs"),
            (active_subagent_runs, ActiveSubagentRuns, Vec<ActiveSubagentRun>, "active Subagent Runs"),
            (active_main_runs, ActiveMainRuns, Vec<ActiveMainRun>, "active Main Runs"),
            (delivery_context, DeliveryContext, DeliveryContext, "delivery context"),
            (queue_place, QueuePlace, u32, "queue place"),
            (active_task_for_run, ActiveTaskForRun, Option<Id>, "active Task for Run"),
            (steer_messages, SteerMessages, SteerMessages, "steer Messages"),
            (automation_active_runs, AutomationActiveRuns, Vec<Id>, "active Automation Runs"),
            (automation_handled_occurrences, AutomationHandledOccurrences, std::collections::BTreeSet<Timestamp>, "handled Automation occurrences"),
            (automation_unfired_checks, AutomationUnfiredChecks, Vec<Id>, "unfired Automation checks"),
            (files_in_scope, FilesInScope, HashMap<Id, FileView>, "Files in scope"),
            (questions, Questions, Vec<crate::state::QuestionView>, "Questions"),
            (bot_affected_groups, BotAffectedGroups, Vec<Id>, "Bot affected Groups"),
            (pending_question_ids, PendingQuestionIds, Vec<Id>, "pending Questions"),
            (active_run_count, ActiveRunCount, u64, "active Run count"),
            (metrics, Metrics, ProjectionMetrics, "projection metrics"),
            (run_status_counts, RunStatusCounts, RunStatusCounts, "Run status counts"),
            (task_state_counts, TaskStateCounts, HashMap<Id, HashMap<neha::record::TaskState, usize>>, "Task state counts"),
            (archived_task_groups, ArchivedTaskGroups, BTreeSet<Id>, "archived Task groups"),
            (approvals, Approvals, Vec<crate::state::ApprovalView>, "Approvals"),
            (approvals_by_run, ApprovalsByRun, HashMap<Id, crate::state::ApprovalView>, "latest Approvals by Run"),
            (memories, Memories, Vec<crate::state::MemoryView>, "Memories"),
            (removed_memory_texts, RemovedMemoryTexts, Vec<String>, "removed Memory texts"),
            (memory_count, MemoryCount, u64, "MemoryCount"),
            (owner_memory_counts, OwnerMemoryCounts, HashMap<Id, u32>, "Owner Memory counts"),
            (vault_requests, VaultRequests, Vec<crate::state::VaultRequestView>, "Vault requests"),
            (vault_uses, VaultUses, Vec<Id>, "Vault uses"),
    }

    read_response_extractors! {
        boxed:
            (task, Task, Option<TaskView>, "task"),
            (message, Message, Option<MessageView>, "message"),
            (run, Run, Option<RunView>, "run"),
            (run_identity, RunIdentity, Option<RunIdentity>, "Run identity"),
            (run_usage, RunUsage, Option<RunUsageRead>, "Run usage"),
            (automation_occurrence, AutomationOccurrence, AutomationOccurrence, "Automation occurrence"),
            (wakeup_hydration, WakeupHydration, WakeupHydration, "WakeupState hydration"),
            (thread, Thread, Option<ThreadView>, "Thread"),
            (compaction, Compaction, Option<CompactionView>, "Compaction"),
            (question, Question, Option<crate::state::QuestionView>, "Question"),
            (approval, Approval, Option<crate::state::ApprovalView>, "Approval"),
            (memory, Memory, Option<crate::state::MemoryView>, "Memory"),
            (vault_request, VaultRequest, Option<crate::state::VaultRequestView>, "Vault request"),
    }

    /// Returns the listed Tasks with their state timelines stripped.
    ///
    /// Only `task_show` carries the timeline; list reads keep the payload
    /// flat.
    pub fn tasks_without_history(self) -> Result<Vec<TaskView>, StoreError> {
        let mut tasks = self.tasks()?;
        for task in &mut tasks {
            task.state_history = None;
        }
        Ok(tasks)
    }
}
