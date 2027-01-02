//! Run lifecycle event data, wire shapes, and validation.

use ts_rs::TS;

use serde::{Deserialize, Serialize};

use crate::id::Id;
use crate::model::WebActivityRecord;
use crate::record::EventDataError;
use crate::time::Timestamp;
use crate::usage::Usage;

/// Where a run is: waiting, working, or how it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// The run waits for its Bot to finish the work before it.
    Queued,
    /// The run is still working.
    Running,
    /// The run waits for the acting User: to allow or deny an action, to answer
    /// a Question or credential request, to hold the screen, or to answer a
    /// takeover request.
    Waiting,
    /// The run produced a reply.
    Succeeded,
    /// The run failed.
    Failed,
    /// The acting User stopped the run, so it did no more work.
    Cancelled,
}

impl RunStatus {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// Whether the run still holds its Bot: it waits in the queue, works, or
    /// waits for a person.
    #[must_use]
    pub fn is_active(&self) -> bool {
        match self {
            Self::Queued | Self::Running | Self::Waiting => true,
            Self::Succeeded | Self::Failed | Self::Cancelled => false,
        }
    }

    /// Whether the run has ended, so it does no more work.
    #[must_use]
    pub fn is_terminal(&self) -> bool {
        match self {
            Self::Queued | Self::Running | Self::Waiting => false,
            Self::Succeeded | Self::Failed | Self::Cancelled => true,
        }
    }
}

/// Why a Run was stopped before it answered or failed.
///
/// A User Stop is a deliberate end of a Run by a User. Other cancellations
/// (queue yield, a Task or archive cascade, a deleted Bot) are not User Stops
/// and leave the cause absent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum RunStopCause {
    /// A User ended the Run by stopping it.
    UserStop,
}

/// Where a run came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum RunOrigin {
    /// A User's Message or an ordinary Bot handoff started it.
    #[default]
    User,
    /// Automation scheduled or manually requested it.
    #[serde(alias = "standing_work")]
    Automation,
    /// A Board scheduled it for a Task.
    BoardTask,
    /// A Bot spawned it as a Subagent's own Run.
    Subagent,
    /// The Space started it to deliver finished Subagent work to the parent.
    SubagentDelivery,
    /// A persistent background process on the Bot's own Computer woke it.
    ///
    /// The Run is unattended and carries external taint: its input is a
    /// terminal snapshot or process output, which may be text the Bot read
    /// from a machine rather than a User's instruction. It exists only for a
    /// background process the Space still owns, and it can neither wake a
    /// granted Computer nor be projected to a client that does not declare
    /// the `process_events` capability.
    ProcessEvent,
}

impl RunOrigin {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Automation => "automation",
            Self::BoardTask => "board_task",
            Self::Subagent => "subagent",
            Self::SubagentDelivery => "subagent_delivery",
            Self::ProcessEvent => "process_event",
        }
    }
}

/// The data of `neha.run.queued`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunQueued {
    /// The run.
    pub run: Id,
    /// The Chat it works in.
    pub chat: Id,
    /// The Bot that works it.
    pub bot: Id,
    /// The command that queued it.
    pub command: Id,
    /// The Message that started it.
    pub message: Id,
    /// Whether this Run's completion settles the command that queued it.
    #[serde(default = "default_true")]
    pub settles_command: bool,
    /// Whether an empty final reply is a silent success.
    #[serde(default)]
    pub allow_silent: bool,
    /// The run's source. Older records came from a User or Bot handoff.
    #[serde(default)]
    pub origin: RunOrigin,
    /// The Automation that owns this run, when it has one.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "standing_work"
    )]
    pub automation: Option<Id>,
    /// The Schedule Automation a derived Subagent or Delivery came from,
    /// when one did.
    ///
    /// A Subagent inherits it from its parent at queue time; an ordinary
    /// `SubagentDelivery` carries it so the owner's Schedule keeps its trust
    /// after the starting Run leaves Hot state. Older records carry none.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "origin_standing_work"
    )]
    #[ts(optional)]
    pub origin_automation: Option<Id>,
    /// Whether this is a quiet Watcher check: no Message, Working state, or push.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// The exact Watcher command captured when a quiet check was queued.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "standing_command"
    )]
    pub automation_command: Option<String>,
    /// The Watcher interval captured with that command.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "standing_interval"
    )]
    pub automation_interval: Option<u64>,
    /// The Automation configuration generation that dispatched the check.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "standing_generation"
    )]
    pub automation_generation: Option<u64>,
    /// The original Automation occurrence this run serves.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "standing_scheduled_at"
    )]
    pub automation_scheduled_at: Option<Timestamp>,
    /// Whether this run was requested by Run now rather than a due occurrence.
    #[serde(
        default,
        skip_serializing_if = "std::ops::Not::not",
        alias = "standing_manual"
    )]
    pub automation_manual: bool,
    /// The Space-assembled Automation context, kept for replay.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "standing_instruction"
    )]
    pub automation_instruction: Option<String>,
    /// The creating session's IANA time zone, when the run came from a User.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_time_zone: Option<String>,
    /// The Subagent this Run works for, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<Id>,
    /// The title the parent Bot gave the Subagent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_title: Option<String>,
    /// The Run this Run continues.
    ///
    /// A Subagent Run names the Run that spawned it. A `SubagentDelivery` Run
    /// that a Board Task's finished child wakes names the binding Run it
    /// continues, which is how a Task's claim chain is read back from the
    /// record. Every other Run, including a Chat or Group delivery, has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_parent: Option<Id>,
    /// The text this Run's Model reads as its request. A Subagent Run carries
    /// it here because no User Message names the delegated work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    /// The UI locale the User reads, when the send that queued the Run named
    /// one.
    ///
    /// Only a supported locale is recorded; the Space normalizes the Client's
    /// tag. Older records and Runs without a UI sender have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    /// Whether this Run starts already tainted by external content.
    ///
    /// A Board Task created in a Run that read outside the Space's own
    /// machines passes its taint to the Run claiming it, so review and the
    /// taint scans see it from enqueue on. Older records and ordinary Runs
    /// carry none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub external_taint: Option<bool>,
}

/// The default for record fields written before command snapshots existed.
const fn default_true() -> bool {
    true
}

/// The data of `neha.run.started`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunStarted {
    /// The run.
    pub run: Id,
    /// The Chat.
    pub chat: Id,
    /// The Bot.
    pub bot: Id,
    /// The command that started it.
    pub command: Id,
    /// The Message that started it.
    pub message: Id,
    /// The wall-clock deadline chosen for this run's origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_deadline: Option<Timestamp>,
    /// The Subagent this Run works for, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<Id>,
}

/// How a Bot's action ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ActionStatus {
    /// The action did what it was asked.
    Succeeded,
    /// The action returned an error.
    Failed,
    /// The action ran past its time limit and was killed.
    TimedOut,
    /// The action's result never returned.
    Unknown,
}

impl ActionStatus {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::TimedOut => "timed_out",
            Self::Unknown => "unknown",
        }
    }
}

/// One tool call a step did not run, and the text the Model read in place of
/// its result.
///
/// A run that resumes after a User held its screen does not run the Computer
/// calls the reply made before the handoff: the screen changed under them, so
/// the Bot observes it again before it acts. The step still completes, and
/// this record keeps what the Model was told, so a replay reads the same
/// conversation without inventing an action that never ran.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SkippedCall {
    /// The identifier the call's tool result answers under.
    pub call: String,
    /// What the Model reads in place of the result.
    pub text: String,
    /// The call's position among the step's calls, from zero.
    ///
    /// A replay reads a skip at its position, so two Model-supplied calls that
    /// share an identifier stay distinguishable. A record written before skips
    /// named positions has none, and a replay falls back to the identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
}

impl SkippedCall {
    /// Returns whether this skip answers the call at one position.
    ///
    /// The position is the record's own ordinal, never a call identifier the
    /// Model chose: duplicate identifiers must not let one skip stand in for
    /// another call. A record written before skips named positions matches by
    /// identifier.
    #[must_use]
    pub fn answers(&self, index: u32, call: &str) -> bool {
        match self.index {
            Some(position) => position == index,
            None => self.call == call,
        }
    }
}

/// The data of `neha.run.step`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunStep {
    /// The run.
    pub run: Id,
    /// The step number, starting at one.
    pub step: u32,
    /// The usage the Model reported.
    #[serde(default)]
    pub usage: Option<Usage>,
    /// How many tool calls the step requested.
    pub tool_calls: u32,
    /// The calls the step did not run; see [`SkippedCall`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedCall>,
    /// The web searches and page reads the Provider ran inside this step.
    ///
    /// The same records ride the step's [`RunReply`], so a reader sees the
    /// web activity before the step's actions run, and this copy keeps it
    /// after a finished Run releases its reply history.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub web_activities: Vec<WebActivityRecord>,
}

impl RunStep {
    /// Checks the parts of a step that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        validate_skips(&self.skipped)?;

        Ok(())
    }
}

/// Checks the calls one step recorded as skipped before this point.
fn validate_skips(skipped: &[SkippedCall]) -> Result<(), EventDataError> {
    for skipped in skipped {
        if skipped.call.trim().is_empty() {
            return Err(EventDataError::Data(
                "a skipped call names its call".to_owned(),
            ));
        }
        if skipped.text.trim().is_empty() {
            return Err(EventDataError::Data(
                "a skipped call says what the Model reads".to_owned(),
            ));
        }
    }

    Ok(())
}

/// The data of `neha.action.started`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ActionStarted {
    /// The run.
    pub run: Id,
    /// The step.
    pub step: u32,
    /// The action.
    pub action: Id,
    /// The tool's name.
    pub tool: String,
    /// The tool's arguments. A refused call keeps them malformed, so the value
    /// is not always an object.
    #[serde(default)]
    #[ts(type = "unknown")]
    pub arguments: serde_json::Value,
    /// The MCP server the action called, when its tool belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// The Computer the action runs on, when it is a Computer action.
    ///
    /// A record written before a Run could reach more than one Computer has
    /// none, and replay puts the action on the Run's Computer. An MCP call and
    /// a record operation run on no Computer and stay absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<Id>,
    /// The skill the action runs, when it is a `run_skill_script` action.
    ///
    /// This is the identity the Space dispatched, resolved before the action
    /// started: it is absent for a call that never runs, and a record written
    /// before it existed has none either.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<Id>,
    /// The script's file name within that skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// The digest of the script's bytes the action ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_sha256: Option<String>,
    /// The calls of the step already recorded as skipped before this action
    /// started.
    ///
    /// A step that skips a call before it runs a later call records the skips
    /// here, so a restart between the later call and the step's completion
    /// still reads every call's result at its position. The list is everything
    /// skipped so far; the step's own record replaces it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedCall>,
    /// The observation the reply that asked this action was decided from: the
    /// handoff generation of the run's last picture when its Model request
    /// began.
    ///
    /// It is carried here so a restart replays the same staleness refusal. A
    /// screenshot the reply itself took does not move it, and a record written
    /// before the field existed has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<u64>,
}

impl ActionStarted {
    /// Checks the parts of a start that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        validate_skips(&self.skipped)
    }
}

/// The structured result of a shell command.
///
/// The display text remains bounded, while `stdout_sha256` covers every byte
/// the process printed. Automation compares the exit code and this digest,
/// so stderr and display truncation cannot change its fingerprint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
pub struct ShellOutput {
    /// The process exit code; absent when the process did not return normally.
    pub exit_code: Option<i32>,
    /// SHA-256 of the complete stdout after the Space redacts secrets.
    pub stdout_sha256: String,
    /// The stdout sent to the Space; the record keeps its bounded, redacted display.
    pub stdout: String,
    /// Whether the stdout display omitted bytes.
    pub stdout_truncated: bool,
    /// Whether the Computer delivered the complete stdout stream for redaction.
    #[serde(default)]
    pub stdout_complete: bool,
}

/// Why a tool call was refused before it ran, when the refusal is a fact a
/// client can act on rather than free text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ActionRefusalReason {
    /// The target Windows Computer's interactive desktop is locked.
    DesktopLocked,
}

/// The data of `neha.action.finished`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ActionFinished {
    /// The run.
    pub run: Id,
    /// The step.
    pub step: u32,
    /// The action.
    pub action: Id,
    /// The tool's name: the server's original name when it belongs to one.
    pub tool: String,
    /// The MCP server the action called, when its tool belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// How it ended.
    pub status: ActionStatus,
    /// The text the Model reads.
    pub output: String,
    /// Whether the output dropped bytes.
    #[serde(default)]
    pub truncated: bool,
    /// How many bytes the output dropped.
    #[serde(default)]
    pub omitted_bytes: u64,
    /// Structured shell output, when the action was a normally returned shell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<Box<ShellOutput>>,
    /// The failure, when it failed.
    #[serde(default)]
    pub error: Option<String>,
    /// The SHA-256 of the picture the action made, when it made one.
    ///
    /// The picture's bytes live in the Space's Blob store under this digest.
    /// A record written before an action could make a picture has none.
    #[serde(default)]
    pub image: Option<String>,
    /// Whether the run still owes a fresh screenshot after this action.
    ///
    /// The Space sets this when dispatch refuses a screen input whose screen
    /// changed hands: asking the Model again is not a look at the screen, so
    /// every later screen input of the run waits until a successful built-in
    /// screenshot and a new decision bind it. A record written before the
    /// field existed never owes one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub observation_required: bool,
    /// Why the action was refused before it ran, when that refusal is a
    /// structured fact a client may act on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused_reason: Option<ActionRefusalReason>,
    /// The Computer whose locked desktop caused the refusal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused_computer: Option<Id>,
}

/// The data of `neha.run.context`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunContext {
    /// The run.
    pub run: Id,
    /// The directory it works in: the directory the User named or the folder
    /// configuration pinned when the run started.
    pub working_dir: String,
    /// Whether the User named that directory for this run, which makes it a
    /// write root for this run alone.
    ///
    /// Absent in a record written before the marker existed: such a run cannot
    /// be restored, because starting it here would widen the old record into a
    /// write root the record never authorized.
    #[serde(default)]
    pub writable: bool,
    /// Whether the Bot's or Local Computer's configuration chose
    /// `working_dir` for this run.
    ///
    /// A configured folder is pinned when the Run starts and is not a write
    /// root of its own. Absent in a record written before the marker existed:
    /// such a directory is treated as one the User named, or as no directory
    /// recorded. Recorded only by `RunContext` version 2 and later.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub configured: bool,
}

impl RunContext {
    /// Checks the directory source and write-root marker agree.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.configured && self.writable {
            return Err(EventDataError::Data(
                "a configured run directory cannot be a named write root".to_owned(),
            ));
        }

        Ok(())
    }
}

/// The data of `neha.run.access`.
///
/// The Space writes it with `neha.run.started`: the access the Bot's owner had
/// granted when the run began is the access every action of that run carries,
/// and a later change to the Bot applies to the next run.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunAccess {
    /// The run.
    pub run: Id,
    /// Whether full access was on when the run started.
    pub full_access: bool,
    /// The folders the owner had granted for writing when the run started.
    pub grants: Vec<String>,
    /// The folders the owner had granted for reading only when the run
    /// started.
    ///
    /// A record written before read-only grants existed replays with none, so
    /// an older run never claims a read reach it did not have.
    #[serde(default)]
    pub read_grants: Vec<String>,
    /// Whether the run's directory was recorded as a write root for it.
    ///
    /// Absent in a record written before the marker existed: a run with a
    /// directory and no marker cannot be restored. A run with no directory
    /// never needs it.
    #[serde(default)]
    pub cwd_writable: bool,
    /// The access each Computer of this Run carries.
    ///
    /// The Home Computer's entry mirrors the top-level fields. A record
    /// written before a Bot could use a second Computer has none, and its
    /// actions read the top-level fields for the Run's one Computer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub computers: Vec<RunComputerAccess>,
}

/// One Computer's file access inside a Run.
///
/// Unknown fields are rejected on decode except the retired `cli_bridges`
/// field, so historical `neha.run.access` records and hot-entity snapshots
/// replay cleanly while preserving strict record validation.
#[derive(serde::Serialize, Clone, Debug, PartialEq, TS)]
#[ts(export_to = "record.ts")]
pub struct RunComputerAccess {
    /// The Computer this access applies to.
    pub computer: Id,
    /// Whether full access was on when the run started.
    pub full_access: bool,
    /// The folders the owner had granted for writing when the run started.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<String>,
    /// The folders the owner had granted for reading only when the run
    /// started.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_grants: Vec<String>,
    /// Whether the run's directory was recorded as a write root for it.
    #[serde(default)]
    pub cwd_writable: bool,
}

impl<'de> Deserialize<'de> for RunComputerAccess {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            computer: Id,
            full_access: bool,
            #[serde(default)]
            grants: Vec<String>,
            #[serde(default)]
            read_grants: Vec<String>,
            #[serde(default)]
            cwd_writable: bool,
            #[serde(default, rename = "cli_bridges")]
            _legacy_cli_bridges: Option<serde::de::IgnoredAny>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            computer: wire.computer,
            full_access: wire.full_access,
            grants: wire.grants,
            read_grants: wire.read_grants,
            cwd_writable: wire.cwd_writable,
        })
    }
}

/// The data of `neha.run.finished`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunFinished {
    /// The run.
    pub run: Id,
    /// How it ended.
    pub status: RunStatus,
    /// The Bot's reply Message.
    #[serde(default)]
    pub reply: Option<Id>,
    /// The usage the Model reported.
    #[serde(default)]
    pub usage: Option<Usage>,
    /// The failure.
    #[serde(default)]
    pub error: Option<String>,
    /// The stable class of the failure, for clients to explain and suggest
    /// a next step in the reader's language.
    ///
    /// A record written before the field existed carries none; the client
    /// then reads the failure text alone. A successful Run carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// Why the Run was stopped, when a User stopped it.
    ///
    /// `None` for every other end and for a record written before the field
    /// existed. A reader must not infer a User Stop from `status: cancelled`
    /// alone: queue yields, claim cascades, and deletions also cancel Runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_cause: Option<RunStopCause>,
    /// Whether the Run read text it did not write (the aggregate level).
    ///
    /// `true` covers both its own Computer's shell, file, screen, and Computer
    /// MCP reads and content from outside the Space's own machines. It is the
    /// level durable Space writes and Subagent inheritance respect;
    /// [`Self::external_taint`] drives Auto review and the Standard Automation
    /// and routine Space management gates. `false` is a Run that read only the
    /// Conversation itself, and a missing value is a record written before the
    /// field existed. A reader treats a missing value as tainted, so an old
    /// end can never launder a Run.
    #[serde(default)]
    pub tainted: Option<bool>,
    /// Whether the Run read content from outside the Space's own machines.
    ///
    /// `true` means a Space MCP answer, an open-web read, a Library Page, an
    /// `externalRead` script, an SSH Computer, a Watcher or ProcessEvent
    /// input, or a Subagent that read one reached the Run. Hosted and Local
    /// Computers in the same Space never count as external to each other. A
    /// missing value is a record written before the field existed: a reader
    /// treats it as external, so an old end can never launder a Run on the
    /// external axis either. Every new end records this value explicitly.
    #[serde(default)]
    pub external_taint: Option<bool>,
    /// Whether Subagents this Run spawned were still active or awaiting
    /// delivery when it ended.
    ///
    /// A Board Task Run that ends normally with this set leaves its Task
    /// `claimed` and bound: the child deliveries settle the Task instead of the
    /// parent's end. A record written before the field existed defaults to
    /// `false`, so a historical Run keeps the settlement behavior it had.
    #[serde(default)]
    pub subagents_pending: bool,
}

/// One tool call the Model asked for in one step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RecordedCall {
    /// The tool-call identifier the provider expects in the result.
    pub call: String,
    /// The tool's name: the server's original name when it belongs to one.
    pub tool: String,
    /// The MCP server the call names, when its tool belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// The name the Model used for this call, when the record names the tool
    /// by its server and original name.
    ///
    /// The loop's history and a replay read the name the Model saw, so a
    /// record whose server no longer offers the tool still resumes with the
    /// same conversation. An older record has none, and the Space forms the
    /// name it would have offered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    /// The arguments the tool runs with; a refused call keeps them malformed.
    #[ts(type = "unknown")]
    pub arguments: serde_json::Value,
    /// Why the loop refused the call before anything ran; `None` when it can run.
    #[serde(default)]
    pub refused: Option<String>,
}

/// The data of `neha.run.reply`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunReply {
    /// The run.
    pub run: Id,
    /// The step number, starting at one.
    pub step: u32,
    /// The steered Messages this reply consumed, in the order the Model read
    /// them.
    ///
    /// A reply recorded before steers existed has none. The projection and the
    /// recovery replay use the list as the exact input this reply was decided
    /// from, so a Message that raced the request stays for the next step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consumed_steers: Vec<Id>,
    /// What the Model said, when it said anything.
    #[serde(default)]
    pub content: Option<String>,
    /// The calls the step asked to run.
    pub calls: Vec<RecordedCall>,
    /// The usage the Model reported for the reply.
    #[serde(default)]
    pub usage: Option<Usage>,
    /// The observation the Model decided from: the handoff generation of the
    /// run's last picture when this reply's request began.
    ///
    /// Every screen-input action of the reply is judged against it, so a
    /// screenshot the same reply takes does not count as the look the decision
    /// was made from. Absent when the run had no picture, and in a record
    /// written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<u64>,
    /// The finished Subagent Runs this reply read as delivery data.
    ///
    /// A reply recorded before Subagents existed has none. The projection uses
    /// the list to keep a finished Subagent from being delivered twice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consumed_deliveries: Vec<Id>,
    /// The web searches and page reads the Provider ran inside this reply.
    ///
    /// A non-empty list taints the Run at both levels the moment the reply is
    /// recorded, before any of the reply's actions asks approval.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub web_activities: Vec<WebActivityRecord>,
}

/// The data of `neha.run.steered`.
///
/// The Message joins the Run the record names, which was the Bot's one
/// working Run for the Conversation and Acting User. The Run reads it at its
/// next step.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunSteered {
    /// The working Run the Message joined.
    pub run: Id,
    /// The Message that steered it.
    pub message: Id,
}

/// The largest number of entries one plan holds.
pub const MAX_PLAN_ENTRIES: usize = 32;

/// The largest title one plan entry holds, in UTF-8 bytes.
pub const MAX_PLAN_TITLE_BYTES: usize = 200;

/// The largest number of Unicode characters one plan entry's note holds.
pub const MAX_PLAN_NOTE_CHARS: usize = 240;

/// The exact answer one Subagent tool call returned.
///
/// The parent Run's reply history is pruned when it finishes, so recovery reads
/// this record instead of inferring the answer from today's projection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SubagentAnswered {
    /// The parent Run.
    pub run: Id,
    /// The step number, starting at one.
    pub step: u32,
    /// The call identifier.
    pub call: String,
    /// The tool result text the Model read.
    pub answer: String,
}

/// The state of one plan entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum PlanState {
    /// The line has not started.
    Pending,
    /// The line is being worked on.
    Doing,
    /// The line is finished.
    Done,
}

impl PlanState {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Doing => "doing",
            Self::Done => "done",
        }
    }
}

/// One entry of a plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
pub struct PlanEntry {
    /// The line's title, as the Bot wrote it.
    pub title: String,
    /// Its state.
    pub state: PlanState,
    /// An optional one-line result evidence or current clue for this step.
    ///
    /// A record written before the field existed carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

impl PlanEntry {
    /// Checks the parts of one entry that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.title.trim().is_empty() {
            return Err(EventDataError::Data(
                "a plan entry needs a title".to_owned(),
            ));
        }
        if self.title.len() > MAX_PLAN_TITLE_BYTES {
            return Err(EventDataError::Data(format!(
                "a plan entry's title is larger than {MAX_PLAN_TITLE_BYTES} bytes"
            )));
        }
        if let Some(note) = &self.note {
            if note.trim().is_empty() {
                return Err(EventDataError::Data(
                    "a plan entry's note cannot be blank".to_owned(),
                ));
            }
            if note.chars().count() > MAX_PLAN_NOTE_CHARS {
                return Err(EventDataError::Data(format!(
                    "a plan entry's note is larger than {MAX_PLAN_NOTE_CHARS} characters"
                )));
            }
            if note.chars().any(char::is_control) {
                return Err(EventDataError::Data(
                    "a plan entry's note must be one line without control characters".to_owned(),
                ));
            }
        }

        Ok(())
    }
}

/// The data of `neha.run.planned`.
///
/// A Bot replaced the whole plan of one run. The entries are the list as the
/// call wrote it, so each event replays the list instead of a change to it,
/// and the projection keeps the newest event of a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunPlanned {
    /// The run.
    pub run: Id,
    /// The step the call belongs to.
    pub step: u32,
    /// The call's identifier, the one its tool result answers under.
    pub call: String,
    /// The whole list; an empty list clears the plan.
    pub entries: Vec<PlanEntry>,
}

impl RunPlanned {
    /// Checks the parts of one plan write that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.call.trim().is_empty() {
            return Err(EventDataError::Data(
                "a plan write names its call".to_owned(),
            ));
        }
        if self.entries.len() > MAX_PLAN_ENTRIES {
            return Err(EventDataError::Data(format!(
                "a plan holds at most {MAX_PLAN_ENTRIES} entries"
            )));
        }
        for entry in &self.entries {
            entry.validate()?;
        }

        Ok(())
    }
}

/// The data of `neha.work_plan.updated`.
///
/// A Bot or a User replaced the whole work progress of one work surface
/// `(chat, thread?)`. A Bot writes while its main Run works and names that
/// Run, its step, and the recorded `plan` call; a User clearing stale progress
/// names no Run. The entries are the whole list as written, so each event
/// replays the list instead of a change to it; an empty list clears it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PlanUpdated {
    /// The 1:1 Chat or Group/Board container that holds the work surface.
    pub chat: Id,
    /// The Group or Board Thread, when the surface is a Thread.
    ///
    /// `None` is the 1:1 Chat work surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// The main Run that wrote the plan, when a Bot wrote it.
    ///
    /// `None` is a User clearing stale progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run: Option<Id>,
    /// The step the call belongs to, only when a Run wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub step: Option<u32>,
    /// The call's identifier, the one its tool result answers under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub call: Option<String>,
    /// The whole list; an empty list clears the progress.
    pub entries: Vec<PlanEntry>,
}

impl PlanUpdated {
    /// Checks the parts of one plan write that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        match (&self.run, self.step, &self.call) {
            (Some(_), Some(_), Some(call)) if !call.trim().is_empty() => {}
            (Some(_), _, _) => {
                return Err(EventDataError::Data(
                    "a Bot plan write names its run, step, and call".to_owned(),
                ));
            }
            (None, None, None) => {
                if !self.entries.is_empty() {
                    return Err(EventDataError::Data(
                        "a User plan clear holds no entries".to_owned(),
                    ));
                }
            }
            (None, _, _) => {
                return Err(EventDataError::Data(
                    "a User plan clear names no run, step, or call".to_owned(),
                ));
            }
        }
        if self.entries.len() > MAX_PLAN_ENTRIES {
            return Err(EventDataError::Data(format!(
                "a plan holds at most {MAX_PLAN_ENTRIES} entries"
            )));
        }
        for entry in &self.entries {
            entry.validate()?;
        }

        Ok(())
    }
}

/// How a screen's control changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ScreenControlAction {
    /// A User took the keyboard and mouse.
    Claimed,
    /// A User gave them back.
    Released,
    /// The User did not come back inside the grace, so the screen returned to
    /// its Bots.
    Expired,
    /// The Bot moved to another Computer, which ended the control of the
    /// screen it left.
    Moved,
}

/// The data of `neha.computer.control`.
///
/// The record keeps who held a screen and why they stopped: the Space is the
/// authority while the screen is watched, and this event is what a reader
/// replays to know who was there. It records no key or click.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ScreenControl {
    /// The screen session the viewer held, as the Space named it.
    pub session: String,
    /// The Bot whose screen it was.
    pub bot: Id,
    /// The Computer whose screen it was.
    ///
    /// A record written before a Bot could use more than one Computer has
    /// none; replay puts the control on the Run's Computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<Id>,
    /// The User whose keyboard and mouse it was.
    pub controller: Id,
    /// How the control changed.
    pub action: ScreenControlAction,
}

/// Why a run stood aside.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum RunWaitReason {
    /// A User holds the screen's keyboard and mouse.
    Control,
    /// The Bot asked the User to take control.
    #[serde(alias = "takeover")]
    ControlRequest,
}

/// What the acting User answered a takeover request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ControlAnswer {
    /// The User takes the screen; the run waits for it to be given back.
    TakeControl,
    /// The User cannot take over; the run continues without them.
    NotNow,
}

/// The largest takeover request text, in UTF-8 bytes.
pub const MAX_CONTROL_REQUEST_TEXT_BYTES: usize = 1000;

/// The data of `neha.run.waiting`.
///
/// A run stands aside between two actions: its screen is held by a User, or
/// it asked the User to take control. The event names the run's current wait,
/// and an answer records what the User said about it. No action is recorded by
/// this event, so a resumed run continues from the record's last action.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunWaiting {
    /// The run that stands aside.
    pub run: Id,
    /// The Computer whose screen the Run stands aside for.
    ///
    /// A record written before a Bot could use more than one Computer has
    /// none; replay puts the wait on the Run's Computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<Id>,
    /// Why it stands aside.
    pub reason: RunWaitReason,
    /// For a takeover request: what the User should do, in one sentence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// What the acting User answered, when they answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<ControlAnswer>,
    /// For a takeover request: its identity, which an answer names.
    ///
    /// A request keeps one identity until it is answered. A record written
    /// before requests had one has none, and its wait is answered by the run
    /// alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<Id>,
    /// The calls of the step already recorded as skipped before this wait.
    ///
    /// A step that waits after skipping a call records the skips here, so the
    /// resume reads every call's result at its position.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedCall>,
    /// The observation the waiting reply was decided from: the handoff
    /// generation of the run's last picture when its Model request began.
    ///
    /// The wait is where a run parks that reply, so its resume rechecks the
    /// screen against the same binding. A wait a User's answer records, and a
    /// record written before the field existed, carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<u64>,
}

impl RunWaiting {
    /// Checks the parts of a wait that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        match self.reason {
            RunWaitReason::Control => {
                if self.text.is_some() {
                    return Err(EventDataError::Data(
                        "a wait for control carries no request text".to_owned(),
                    ));
                }
                if self.answer == Some(ControlAnswer::NotNow) {
                    return Err(EventDataError::Data(
                        "only a control request is answered Not now".to_owned(),
                    ));
                }
            }
            RunWaitReason::ControlRequest => {
                let Some(text) = &self.text else {
                    return Err(EventDataError::Data(
                        "a control request says what the User should do".to_owned(),
                    ));
                };
                if text.trim().is_empty() {
                    return Err(EventDataError::Data(
                        "a control request needs what the User should do".to_owned(),
                    ));
                }
                if text.len() > MAX_CONTROL_REQUEST_TEXT_BYTES {
                    return Err(EventDataError::Data(format!(
                        "a control request is larger than {MAX_CONTROL_REQUEST_TEXT_BYTES} bytes"
                    )));
                }
            }
        }
        validate_skips(&self.skipped)
    }
}

/// Why a run that stood aside resumed its work.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum RunResumeReason {
    /// A User gave a screen back, or the Space restarted with no one holding it.
    Control,
    /// The acting User answered the control request Not now.
    #[serde(alias = "takeover_declined")]
    ControlRequestDeclined,
    /// The User who accepted a control request gave that screen back.
    #[serde(alias = "takeover_accepted")]
    ControlRequestAccepted,
}

/// The largest sentence a resumed run reads on its first request.
pub const MAX_RESUME_INSTRUCTION_BYTES: usize = 2000;

/// The data of `neha.run.resumed`.
///
/// A run that stood aside is marked ready to continue, and the event keeps the
/// sentence its first request reads: the User is done with the screen and it
/// looks again, or the User could not take over. A record without the event
/// keeps the wait, so a restart knows which runs still wait for a User.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunResumed {
    /// The run.
    pub run: Id,
    /// Why the wait ended.
    pub reason: RunResumeReason,
    /// The sentence the run's first request reads.
    pub instruction: String,
}

impl RunResumed {
    /// Checks the parts of a resume that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.instruction.trim().is_empty() {
            return Err(EventDataError::Data(
                "a resumed run reads one sentence".to_owned(),
            ));
        }
        if self.instruction.len() > MAX_RESUME_INSTRUCTION_BYTES {
            return Err(EventDataError::Data(format!(
                "a resume sentence is larger than {MAX_RESUME_INSTRUCTION_BYTES} bytes"
            )));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{RunStatus, ShellOutput};

    #[test]
    fn every_run_status_names_its_wire_value() {
        for status in [
            RunStatus::Queued,
            RunStatus::Running,
            RunStatus::Waiting,
            RunStatus::Succeeded,
            RunStatus::Failed,
            RunStatus::Cancelled,
        ] {
            assert_eq!(
                serde_json::to_value(status).expect("a Run status serializes"),
                serde_json::json!(status.as_str())
            );
        }
    }

    #[test]
    fn shell_output_ignores_fields_a_later_release_adds() {
        // The Computer channel embeds this payload; a Space one release ahead
        // may widen it without forcing an older CLI to fail the frame.
        let output: ShellOutput = serde_json::from_value(serde_json::json!({
            "exit_code": 0,
            "stdout_sha256": "sha",
            "stdout": "hello",
            "stdout_truncated": false,
            "stdout_complete": true,
            "future_field": "value",
        }))
        .expect("a later release's ShellOutput field is ignored");
        assert_eq!(output.exit_code, Some(0));
        assert_eq!(output.stdout, "hello");
        assert!(output.stdout_complete);
    }
}
