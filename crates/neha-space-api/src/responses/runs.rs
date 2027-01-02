use crate::state::MessageView;
use neha::id::Id;
use neha::record::{PlanEntry, RunOrigin, RunStatus};
use neha::seq::Seq;
use neha::surface::WindowPreviewView;
use neha::time::Timestamp;
use neha::usage::Usage;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One action of a Run as `run_show` answers it.
///
/// A bounded answer keeps only the action's summary, so its arguments and
/// omitted byte count may be absent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct RunShowAction {
    /// The action identifier.
    pub id: Id,
    /// The step that asked for it.
    pub step: u32,
    /// The tool's name.
    pub tool: String,
    /// The tool's arguments, as the record holds them. A bounded answer may
    /// shorten a large value, and its compact fallback omits the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    #[ts(type = "unknown")]
    pub arguments: Option<serde_json::Value>,
    /// The MCP server that owns the tool, when one does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub server: Option<Id>,
    /// The Computer the action ran on, when the record names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub computer: Option<Id>,
    /// The skill a `run_skill_script` action ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub skill: Option<Id>,
    /// The script's file name within that skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub script: Option<String>,
    /// The digest of the script's bytes the action ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub script_sha256: Option<String>,
    /// How it ended.
    pub status: neha::record::ActionStatus,
    /// The one-line summary the Space derived for the action, when it has
    /// one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    /// A short deterministic result cue, such as a non-zero shell exit code
    /// or a built-in count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub result_hint: Option<String>,
    /// The text the Model reads; bounded answers may cut it.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub output: Option<String>,
    /// Whether the output dropped bytes.
    pub truncated: bool,
    /// How many bytes the output dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub omitted_bytes: Option<u64>,
    /// The failure, when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub error: Option<String>,
    /// The SHA-256 of the picture the action made, when it made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub image: Option<String>,
    /// Why the action was refused before it ran, when that refusal is a
    /// structured fact a client may act on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub refused_reason: Option<neha::record::ActionRefusalReason>,
    /// The Computer whose locked desktop caused the refusal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub refused_computer: Option<Id>,
}

/// The `run_show` answer: the projection's Run, bounded to one frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct RunShowResult {
    /// The run identifier.
    pub id: Id,
    /// The Conversation it works in.
    pub chat: Id,
    /// The Bot that works it.
    pub bot: Id,
    /// The User the Bot acts for.
    pub acting: Id,
    /// The command that started it.
    pub command: Id,
    /// Where the run came from.
    pub origin: RunOrigin,
    /// Whether this is a quiet Watcher check.
    pub quiet: bool,
    /// The Quoted Message that started it.
    pub message: Id,
    /// The Group Thread of that Message, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread_id: Option<Id>,
    /// The Subagent this Run works for, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subagent: Option<Id>,
    /// The title the parent Bot gave the Subagent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subagent_title: Option<String>,
    /// The delegated input this Run's Model reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub input: Option<String>,
    /// The last answer a Subagent Run produced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub result: Option<String>,
    /// Whether a main Run has read this Subagent Run's result.
    pub delivered: bool,
    /// The cursor of the event that queued it.
    pub seq: Seq,
    /// The event time of the Run's `RunStarted` event; absent while queued.
    ///
    /// A Run resumed after a wait keeps its original start time: the record
    /// carries no resume timestamp or accumulated active time. A client that
    /// reopens a running Run uses it as the start clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub started_at: Option<Timestamp>,
    /// Its status.
    pub status: RunStatus,
    /// The Bot's reply Message, when it succeeded.
    pub reply: Option<Id>,
    /// The usage the Model reported.
    pub usage: Option<Usage>,
    /// The last event that changed the Run's usage total.
    pub usage_seq: Seq,
    /// The failure, when it failed.
    pub error: Option<String>,
    /// The stable class of the failure, when it is known.
    ///
    /// It is the slug `RunFinished::error_code` recorded. A record written
    /// before the field existed carries none, unless its failure text is one
    /// of the fixed sentences an older version wrote: a cold read recognizes
    /// those and fills the class in. A successful Run carries none, and a
    /// client that reads none explains the failure text alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error_code: Option<String>,
    /// The approval the Run waits on, while it is undecided.
    pub approval: Option<Id>,
    /// The Credential request the Run waits on, while it is pending.
    pub vault_request: Option<Id>,
    /// The Question the Run waits on, while it is undecided.
    pub question: Option<Id>,
    /// The directory the Run works in, when it named one.
    pub cwd: Option<String>,
    /// The write folder allowed for the next action, when one is set.
    pub once_grant: Option<String>,
    /// The steps the Run recorded, in order.
    pub steps: Vec<crate::state::StepView>,
    /// The actions the Run recorded, in order.
    pub actions: Vec<RunShowAction>,
    /// The plan the Run holds now, oldest entry first.
    pub plan: Vec<PlanEntry>,
    /// Why the Run stands aside, when it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub waiting: Option<crate::state::RunWaitView>,
    /// The Run's place in its Conversation's queue; only a queued Run has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub position: Option<u32>,
    /// Whether this Run is queued at place 1 because the Bot already executes
    /// `max_concurrent_runs_per_bot` Runs in other Conversations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub busy_elsewhere: Option<bool>,
    /// The Run's process-local application window previews, when any exist.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub window_previews: Vec<WindowPreviewView>,
    /// Whether the answer was bounded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub truncated: Option<bool>,
}

/// The Run a stop ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct RunStopResult {
    /// The Run.
    pub run: Id,
    /// Its end.
    pub status: RunStopStatus,
}

/// How a stopped Run ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum RunStopStatus {
    /// The Run was cancelled.
    Cancelled,
}

impl RunStopStatus {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
        }
    }
}

/// One page of Messages returned by `chat_read` and `conversation_read`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct MessagePage {
    /// Messages in chronological ascending `seq` order.
    pub messages: Vec<MessageView>,
    /// Whether additional Messages exist beyond this page in the requested direction.
    pub has_more: bool,
    /// Cursor to pass as `before_seq` to fetch the next older page (present in
    /// tail/backward mode when `has_more` is true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub older_cursor: Option<Seq>,
}

/// One Subagent as `subagent_list` answers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SubagentListItem {
    /// The Subagent.
    pub subagent: Id,
    /// The title its parent gave it.
    pub title: String,
    /// Its status.
    pub status: RunStatus,
    /// How many Runs belong to it.
    pub runs: usize,
    /// Whether the caller may stop it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub can_stop: Option<bool>,
}

/// The Subagents in one Conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SubagentListResult {
    /// The Subagents, newest first.
    pub subagents: Vec<SubagentListItem>,
}

/// One Subagent as `subagent_show` answers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SubagentShowResult {
    /// The Subagent.
    pub subagent: Id,
    /// The title its parent gave it.
    pub title: String,
    /// Its status.
    pub status: RunStatus,
    /// The User it acts for.
    pub acting: Id,
    /// The Conversation it works in.
    pub chat: Id,
    /// The latest Run.
    pub run: Id,
    /// When that Run started, when it has.
    ///
    /// Every answer names the field, and `--json` keeps the explicit `null`
    /// the wire carries for a Run that has not started.
    #[serde(default)]
    pub started_at: Option<Timestamp>,
    /// The failure, when it failed. Only its Acting User reads it.
    pub error: Option<String>,
    /// How many steps the latest Run recorded.
    pub steps: u32,
    /// How many plan entries the latest Run holds.
    pub plan: u32,
    /// Whether the caller may stop it.
    pub can_stop: bool,
    /// The last answer it produced. Only its Acting User reads it.
    pub output: Option<String>,
}

/// What a Subagent stop ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SubagentStopResult {
    /// The Subagent.
    pub subagent: Id,
    /// Its status now.
    pub status: RunStatus,
    /// The Runs the stop ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub runs: Option<Vec<Id>>,
}
