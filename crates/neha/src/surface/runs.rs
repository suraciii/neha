use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::Id;
use crate::record::{ActionStatus, RunOrigin, RunStatus};
use crate::seq::Seq;
use crate::time::Timestamp;
use crate::usage::Usage;

use super::ThinkingLevel;

/// What the Computer was doing when it last reported one application window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum WindowPreviewState {
    /// The Bot looked at the application without acting on it.
    Observing,
    /// The Bot acted on the application.
    Acted,
}

/// One process-local application window preview.
///
/// The picture is deliberately absent: clients fetch its opaque identifier
/// through the authenticated window-preview route. A metadata-only update has
/// no identifier, so the client can still name the application without showing
/// a broken image.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct WindowPreviewView {
    /// The opaque picture identifier, when this update carries a picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub id: Option<Id>,
    /// The cleaned application display name.
    pub app_name: String,
    /// The cleaned window title, when the Computer reported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub window_title: Option<String>,
    /// Whether the Bot was observing or acting.
    pub state: WindowPreviewState,
    /// When this window last changed.
    pub updated_at: Timestamp,
}

/// The parameters of `run_list`.
///
/// A Run is listed only when the caller acts for it and still reads its
/// Conversation. At most one of `bot`, `chat`, and `thread` narrows the list;
/// naming none lists every Run the caller acts for.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunList {
    /// Only this Bot's Runs, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bot: Option<Id>,
    /// Only this Chat's or Group's Runs, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub chat: Option<Id>,
    /// Only this Thread's Runs, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// Only Runs whose cursor is older than this one, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub before_seq: Option<Seq>,
    /// How many Runs the page holds; 20 by default and at most 50.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
}

/// The answer to `run_list`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunListResult {
    /// The Runs, newest first.
    pub runs: Vec<RunListItem>,
    /// The cursor to pass as `before_seq` for the next page, when one exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_cursor: Option<Seq>,
    /// The named Bot's live main concurrency occupancy, when the list names
    /// one Bot and the caller may use it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub concurrency: Option<BotConcurrency>,
}

/// One Bot's live main Run concurrency occupancy, scoped to what the caller
/// may read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BotConcurrency {
    /// Main Runs executing now.
    pub active_main: u32,
    /// Main Runs waiting in their lanes' queues.
    pub queued_main: u32,
    /// The effective per-Bot main Run limit.
    pub effective_limit: u32,
}

/// The kind of human input a waiting Run stands on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum RunWaitingKind {
    /// Waiting on a tool or action Approval.
    Approval,
    /// Waiting on a Bot Question.
    Question,
    /// Waiting on a Vault Credential request.
    Credential,
    /// Waiting on screen control or a takeover request.
    Control,
}

/// The short action category a running Run is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum RunStepKind {
    /// Running a command or managing a process.
    Command,
    /// Reading a web page or searching the web.
    Browsing,
    /// Reading, writing, or editing a file.
    Editing,
    /// Thinking, waiting on the Model, or working without a named action.
    Thinking,
}

/// Why a queued or recovering Run has not started yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum RunQueueReason {
    /// Waiting for one of the Bot's main Run slots.
    Slot,
    /// Waiting behind an earlier active Run in the same Conversation lane.
    PriorTurn,
    /// Waiting to resume after the Space restarted.
    Recovering,
    /// Waiting for a Local Computer that is offline.
    ComputerOffline,
}

/// The parameters of `bot_active_runs`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BotActiveRuns {
    /// The Bot whose active work is read.
    pub bot: Id,
}

/// The answer to `bot_active_runs`: one Bot's live main work, scoped to what
/// the caller may read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BotActiveRunsResult {
    /// The Bot the answer describes.
    pub bot: Id,
    /// Main Runs executing now, including Runs in Conversations the caller
    /// cannot read.
    pub executing_main: u32,
    /// The effective per-Bot main Run limit.
    pub max_concurrent_runs_per_bot: u32,
    /// Readable main Runs waiting in a queue.
    pub queued_main: u32,
    /// Readable main Runs waiting for the acting User.
    pub waiting_main: u32,
    /// Executing main Runs in Conversations the caller cannot read.
    pub opaque_busy_count: u32,
    /// The readable active main Runs, grouped by status order.
    pub runs: Vec<RunListItem>,
}

/// One Run as a list or a details header reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunListItem {
    /// The Run.
    pub run: Id,
    /// The Chat or Group it works in.
    pub chat: Id,
    /// The Bot that works it.
    pub bot: Id,
    /// The Message that started it.
    pub message: Id,
    /// The Bot's reply Message, when it succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reply: Option<Id>,
    /// The Run's human-readable title: the Subagent title for a Subagent Run,
    /// or the Board Task, Thread root, Automation, or trigger-Message title
    /// for a main Run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    /// The Group or Board Thread the Run works in, when it belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread_id: Option<Id>,
    /// The Group or Board name the Run works in; absent for a 1:1 Chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub conversation_name: Option<String>,
    /// When the Run was queued, for active rows' elapsed time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub queued_at: Option<Timestamp>,
    /// The current step in plain words: a doing plan entry or the latest
    /// process action's short label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub current_step_label: Option<String>,
    /// The action category when no step label names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub current_step_kind: Option<RunStepKind>,
    /// The kind of human input a waiting Run stands on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub waiting_kind: Option<RunWaitingKind>,
    /// The identity of the waiting card: an Approval, Question, Credential
    /// request, or control request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub waiting_target: Option<Id>,
    /// Why a queued or recovering Run has not started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub queue_reason: Option<RunQueueReason>,
    /// The queued Run's place in its Bot's slot queue, when it waits for a
    /// slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub position: Option<u32>,
    /// Whether a queued Run is parked because the Bot is at its concurrency
    /// limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub busy_elsewhere: Option<bool>,
    /// Whether the caller may stop this Run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub can_stop: Option<bool>,
    /// Whether the caller may read this Run's process trace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub can_view_process: Option<bool>,
    /// The Computer a queued Run waits for, when it is offline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub computer_name: Option<String>,
    /// Where it came from.
    pub origin: RunOrigin,
    /// Its status.
    pub status: RunStatus,
    /// When it started, when it started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub started_at: Option<Timestamp>,
    /// When it ended, when it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub finished_at: Option<Timestamp>,
    /// How long it worked, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub duration_ms: Option<u64>,
    /// The Model it used, when the Space recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
    /// The thinking level it ran at, when the Space recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thinking: Option<ThinkingLevel>,
    /// How many external tool calls it made.
    pub action_count: u32,
    /// Whether the Provider returned reasoning for it.
    pub has_reasoning: bool,
    /// Whether its details have anything to read: a call or reasoning.
    pub has_details: bool,
    /// The tokens it used.
    pub total_tokens: u64,
    /// Recorded cost in micro-USD for this Run, when tracked in the usage ledger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cost_micro_usd: Option<u64>,
    /// Number of unpriced Model calls in this Run, when nonzero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unpriced_calls: Option<u64>,
    /// Which Provider scope served this Run, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub provider_scope: Option<crate::usage::ProviderScope>,
    /// Why it failed, when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

/// The parameters of `run_trace`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunTrace {
    /// The Run.
    pub run: Id,
    /// The step a page starts at, or ends at when reading backward.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub step_cursor: Option<u32>,
    /// The call of `step_cursor`'s Step that bounds the page, when the Step is
    /// too large for one page. A forward page starts at this call; a backward
    /// page lists the calls before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub action_cursor: Option<u32>,
    /// Which way the page reads from `step_cursor`; forward by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub direction: Option<TraceDirection>,
    /// How many steps the page holds; 20 by default and at most 30.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
    /// Whether the page includes the tools a reader does not act with.
    ///
    /// It is for the CLI's raw view; a client reads an external call's trace.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_internal: bool,
}

/// Which way `run_trace` reads steps from its cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum TraceDirection {
    /// Reads the steps at and after the cursor, oldest first.
    Forward,
    /// Reads the steps at and before the cursor, oldest first.
    Backward,
}

/// The answer to `run_trace`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunTraceResult {
    /// The Run's header.
    pub run: RunListItem,
    /// The Run's whole token usage, when it reported any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub usage: Option<Usage>,
    /// Its queue position, while it waits for the Bot to finish earlier work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub position: Option<u32>,
    /// Whether it is queued at place 1 because the Bot already executes
    /// `max_concurrent_runs_per_bot` Runs in other Conversations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub busy_elsewhere: Option<bool>,
    /// The approval it waits on, while that approval is undecided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub approval: Option<Id>,
    /// The Question it waits on, while that Question is undecided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub question: Option<Id>,
    /// The directory the Run works in, when it named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cwd: Option<String>,
    /// How many steps the whole Run has, not only the steps on this page.
    #[serde(default)]
    pub step_count: u32,
    /// The steps the page holds, oldest first.
    pub steps: Vec<TraceStep>,
    /// Whether steps older than the page exist.
    pub has_earlier: bool,
    /// Whether steps newer than the page exist.
    pub has_later: bool,
    /// The call to continue from when the page cut a Step.
    ///
    /// A forward page continues at this call; a backward page continues before
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_action_cursor: Option<u32>,
    /// The Subagent Runs this Run spawned, when it is a main Run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subagents: Vec<RunListItem>,
}

/// The `run_usage` answer: one Run's whole usage total and the event that last
/// changed it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunUsageResult {
    /// The run identifier.
    pub run: Id,
    /// The usage the Model reported, when it reported any.
    pub usage: Option<Usage>,
    /// The last event that changed the Run's usage total.
    pub usage_seq: Seq,
}

/// One step of a Run's trace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct TraceStep {
    /// The step number, starting at one.
    pub step: u32,
    /// How many of the Step's external calls this page omits.
    pub omitted_actions: u32,
    /// The usage the Model reported, when it reported any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub usage: Option<Usage>,
    /// The reasoning the Provider returned, when it returned any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reasoning: Option<TraceReasoning>,
    /// The web searches and page reads the Provider ran inside this step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub web_activities: Vec<crate::model::WebActivityRecord>,
    /// The external tool calls the step requested.
    pub actions: Vec<TraceAction>,
}

/// The reasoning one step carries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct TraceReasoning {
    /// Whether the Provider returned normalized text.
    pub provided: bool,
    /// Whether the Provider returned the reasoning redacted.
    pub redacted: bool,
    /// The first non-empty words, for the folded row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub preview: Option<String>,
    /// The text, when it fits the page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
    /// Whether `text` carries the whole stored text.
    pub inlined: bool,
    /// How many bytes the stored text holds.
    pub bytes: u64,
    /// How many bytes the Space dropped when it stored the text.
    pub omitted_bytes: u64,
}

/// One merged tool call of a step.
///
/// A call's start and its result are one entry; an unfinished call reports
/// `unknown` until its result arrives.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct TraceAction {
    /// The action.
    pub action: Id,
    /// The Computer the action ran on, when it is a Computer action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub computer: Option<Id>,
    /// The tool's name.
    pub tool: String,
    /// The MCP server that owns the tool, when one does. A client names an
    /// external tool by its own name and a built-in one in its own language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub server: Option<Id>,
    /// How it ended; unknown until it finishes.
    pub status: ActionStatus,
    /// Whether this action is still executing (no `ActionFinished` recorded yet
    /// while its Run is active). Omitted once the action or Run ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub in_progress: Option<bool>,
    /// The one-line summary of the call: a scrubbed intent phrase when the
    /// Model supplied one, otherwise a deterministic rule or the tool name.
    pub summary: String,
    /// A short deterministic result cue, such as a non-zero shell exit code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub result_hint: Option<String>,
    /// The call's input.
    pub arguments: TraceText,
    /// The call's result.
    pub output: TraceText,
    /// The failure, when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
    /// The process exit code a `shell` call returned, when it returned one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub exit_code: Option<i32>,
    /// Whether the stored output dropped bytes.
    pub truncated: bool,
    /// How many bytes the stored output dropped.
    pub omitted_bytes: u64,
    /// The SHA-256 of the picture the call made, when it made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image: Option<String>,
    /// Why the call was refused before it ran, when that refusal is a
    /// structured fact a client may act on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub refused_reason: Option<crate::record::ActionRefusalReason>,
    /// The Computer whose locked desktop caused the refusal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub refused_computer: Option<Id>,
}

/// One text field of a trace entry, inlined only when it fits the page.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct TraceText {
    /// The text, when it fits the page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
    /// Whether `text` carries the whole stored text.
    pub inlined: bool,
    /// How many bytes the stored text holds.
    pub bytes: u64,
}

/// The parameters of `run_item_detail`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunItemDetail {
    /// The Run.
    pub run: Id,
    /// The step or action to read.
    pub target: RunItemTarget,
}

/// One entry of a Run's trace to read in full.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunItemTarget {
    /// One step's reasoning.
    Step {
        /// The step number.
        step: u32,
    },
    /// One action's full input and result.
    Action {
        /// The action.
        action: Id,
    },
}

/// The answer to `run_item_detail`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunItemDetailResult {
    /// The Run.
    pub run: Id,
    /// The reasoning, when the target names a step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reasoning: Option<StepReasoningDetail>,
    /// The action, when the target names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub action: Option<ActionDetail>,
}

/// One step's full reasoning text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct StepReasoningDetail {
    /// The step number.
    pub step: u32,
    /// Whether the Provider returned normalized text.
    pub provided: bool,
    /// Whether the Provider returned the reasoning redacted.
    pub redacted: bool,
    /// The text, when the Provider returned any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
    /// How many bytes the Space dropped when it stored the text.
    pub omitted_bytes: u64,
}

/// One action's full input and result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ActionDetail {
    /// The action.
    pub action: Id,
    /// The tool's name.
    pub tool: String,
    /// The call's input.
    #[ts(type = "unknown")]
    pub arguments: serde_json::Value,
    /// The call's result.
    pub output: String,
    /// The failure, when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
    /// The process exit code a `shell` call returned, when it returned one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub exit_code: Option<i32>,
    /// Whether the stored output dropped bytes.
    pub truncated: bool,
    /// How many bytes the stored output dropped.
    pub omitted_bytes: u64,
    /// The SHA-256 of the picture the call made, when it made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image: Option<String>,
}

/// The detail one Bot reply holds, for the entry that opens it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunSummary {
    /// The Run.
    pub run: Id,
    /// How many external tool calls it made.
    pub action_count: u32,
    /// Whether the Provider returned reasoning for it.
    pub has_reasoning: bool,
    /// Whether its details have anything to read: a call or reasoning.
    pub has_details: bool,
    /// A bounded sample of the calls of a finished Run, oldest first, so the
    /// reply can list what it did without a trace read. An unfinished Run
    /// carries none, and a record from before this field carries none either.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<RunSummaryAction>,
    /// Every call of a finished Run, grouped by tool and path, so the folded
    /// line's counts describe all of them even when `actions` is a sample.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub action_counts: Vec<RunSummaryActionCount>,
    /// Bots this reply created for its reader. These are results, not a sample
    /// of external calls; their names and pictures come from the current roster.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_bots: Vec<RunCreatedBot>,
    /// How long a finished Run with visible calls took, in milliseconds, when
    /// both endpoints are recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub duration_ms: Option<u64>,
    /// How many visible calls of a finished Run failed or timed out, when any
    /// did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub failed_count: Option<u32>,
}

/// A successful creation can be followed by a separate instructions write.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunCreatedBot {
    /// The new Bot, never a name guessed from the Model's text.
    pub bot: Id,
    /// The Run tried to set working instructions but did not save them.
    pub instructions_failed: bool,
}

/// One tool-and-path group of the calls a finished Run made.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunSummaryActionCount {
    /// The tool identifier the Space recorded.
    pub tool: String,
    /// The MCP server that owns the tool, when one does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub server: Option<Id>,
    /// The path a file tool reached, when it named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path: Option<String>,
    /// How many calls the Run made to this tool and path.
    pub count: u32,
}

/// One external call a finished Run made, as the reply's folded line names it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunSummaryAction {
    /// The tool identifier the Space recorded.
    pub tool: String,
    /// The MCP server that owns the tool, when one does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub server: Option<Id>,
    /// The path a file tool reached, when it named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path: Option<String>,
    /// How the call ended, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub status: Option<ActionStatus>,
    /// A concise one-line summary of the call, from its scrubbed intent
    /// phrase or a deterministic rule; never raw JSON arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    /// A short deterministic result cue, such as a non-zero shell exit code
    /// or a built-in count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub result_hint: Option<String>,
    /// A concise one-line error message when the call failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

/// The answer to `run_context`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunContextResult {
    /// The Run.
    pub run: Id,
    /// The current context composition, when the Run has measured input usage
    /// and a deterministically resolvable Model limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub context: Option<RunContextBreakdown>,
}

/// The current context window composition of one Run.
///
/// The four parts are read-only estimates scaled onto the measured input
/// tokens of the last Step with usage, so they always sum to `used`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunContextBreakdown {
    /// The Step whose input usage measured the current context.
    pub step: u32,
    /// The measured input tokens of that Step.
    pub used: u64,
    /// The Model's context limit in tokens.
    pub limit: u32,
    /// Fixed instructions and tools, scaled to `used`.
    pub fixed: u64,
    /// Memory entries, scaled to `used`.
    pub memory: u64,
    /// Conversation and attachments, scaled to `used`.
    pub conversation: u64,
    /// Action results from earlier Steps, scaled to `used`.
    pub actions: u64,
}
