//! Request and result DTOs of the backend-neutral projection reads:
//! pagination, search, delivery, lane, push, metrics, and Run snapshots.

use std::collections::{BTreeMap, HashMap};

use neha::id::Id;
use neha::record::{Author, RunOrigin, RunStatus};
use neha::seq::Seq;
use neha::surface::PageView;
use neha::time::Timestamp;
use neha::usage::Usage;

use super::{count, id, seq, timestamp};
use crate::state::{ChatStatus, FileView, MessageView, RunView, TaskView, ThreadView};
use crate::store::{StoreError, StoredRunMetadata};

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

/// The latest failed Run of one `(chat, thread)` pair, used as the aging and
/// dismissal baseline of a failed Task request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FailedRunMark {
    /// When the failed Run finished.
    pub at: Timestamp,
    /// The record cursor of the Run's failure.
    pub seq: Seq,
}

/// One persisted read watermark row in `read_watermarks`.
///
/// `conversation: None, thread: None` holds the User's cold-start baseline.
/// `conversation: Some(c), thread: None` holds the Conversation-level (1:1 Chat
/// or Group main stream) watermark. `conversation: Some(c), thread: Some(t)`
/// holds an independent Thread-level watermark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadWatermark {
    pub conversation: Option<Id>,
    pub thread: Option<Id>,
    pub read_seq: Seq,
    pub manual_unread: bool,
    pub updated_at: Timestamp,
}

/// The latest visible Message authored by someone other than the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatestNonSelfMessage {
    pub seq: Seq,
    pub author: Author,
    pub at: Timestamp,
    pub text: String,
    pub file: bool,
    pub card: bool,
}

/// Direct-relevance signals on unread Group root Messages above a cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadRootSignal {
    pub has_mention: bool,
    pub has_acting: bool,
    pub latest_relevant: Option<LatestNonSelfMessage>,
}

/// Direct-relevance signals on unread Thread Messages above a cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadThreadSignal {
    pub latest_non_self: Option<LatestNonSelfMessage>,
    pub has_mention: bool,
    pub has_acting: bool,
}

/// Bounded set of Threads in readable Groups and Boards that a User participates
/// in (as root author, reply participant, or owner of a bound Task).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParticipatedThreadsResult {
    pub threads: BTreeMap<Id, Vec<Id>>,
    pub complete: bool,
}

/// One Thread row and the Run status projected beside it.
#[derive(Clone, Debug)]
pub struct ThreadSnapshot {
    /// The Thread's client-facing fields.
    pub thread: ThreadView,
    /// The status derived from the Thread's projected Runs.
    pub status: ChatStatus,
    /// The Thread's complete work progress, when it holds one.
    pub work_plan: Option<crate::state::WorkPlan>,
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
    /// The Thread within a Group or Board for a Main lane; `None` for 1:1
    /// Chats, legacy unthreaded Group Runs, and Subagent lanes.
    pub thread: Option<Id>,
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
    pub thread: Option<Id>,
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

/// The Bot's place in one Conversation/Thread lane for a Run the caller already holds.
#[derive(Clone, Copy, Debug)]
pub struct QueuePlaceQuery {
    pub bot: Id,
    /// The Conversation (Chat, Group, or Board) whose lane is queried.
    pub chat: Id,
    /// The Thread within a Group or Board, or `None` for a 1:1 Chat.
    pub thread: Option<Id>,
    /// The Run's enqueue cursor: only earlier active Runs in this lane hold a place.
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
    /// Whether the Run's Conversation/Thread has a running background process.
    pub background_running: bool,
    /// Whether the Run's Conversation/Thread has a pending deferred wake.
    pub deferred_pending: bool,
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

/// Prior terminal User Runs in one Conversation (and optional Thread), used for
/// stopped-Run isolation and conditional failed-Run handoffs without relaxing
/// [`RunListQuery`]'s mandatory `acting` boundary.
#[derive(Clone, Debug)]
pub struct ConversationUserRunsQuery {
    pub chat: Id,
    pub bot: Id,
    pub thread: Option<Id>,
    /// `Some(acting)` scopes to one User (1:1 Chats); `None` spans every
    /// participant in a shared Group or Board Thread.
    pub acting: Option<Id>,
    pub before_seq: Seq,
    pub limit: usize,
    /// Whether unattended handoff origins (`board_task`, `process_event`,
    /// `subagent_delivery`) also count as prior Runs. Existing callers keep
    /// `false` so only `User` Runs participate in stopped-Run isolation.
    pub include_handoff_origins: bool,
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
    /// The session a process call names: the `session` key of a complete
    /// `process_start` output, or the `session_id` argument of a follow-up
    /// process call.
    pub process_session: Option<String>,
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

/// The acting User and usage total needed to answer `run_usage` without
/// loading a Run's body.
#[derive(Clone, Debug)]
pub struct RunUsageRead {
    pub acting: Id,
    pub usage: Option<Usage>,
    pub usage_seq: Seq,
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
