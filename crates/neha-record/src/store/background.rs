//! The durable background-process row shared with Record backends.

use std::str::FromStr;

use neha::coding_conversation::{CodingAgentKind, is_safe_session_id};
use neha::id::Id;

use crate::store_error::StoreError;

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

/// Returns the stable spelling of one stored coding-agent name, when the
/// value names an agent this build recognizes.
///
/// The column is free text at rest, so a value an older or newer build wrote
/// is normalized to the spelling this build knows instead of being trusted.
#[must_use]
pub fn safe_agent_tool(value: Option<&str>) -> Option<&'static str> {
    value
        .and_then(CodingAgentKind::parse)
        .map(CodingAgentKind::as_str)
}

/// Returns one stored coding-agent session id when it is safe to copy.
///
/// A session id is pasted into a shell to resume an agent, so a value that
/// fails [`is_safe_session_id`] is dropped at the record boundary.
#[must_use]
pub fn safe_agent_session_id(value: Option<&str>) -> Option<&str> {
    value.filter(|value| is_safe_session_id(value))
}

/// Whether a recorded process is still running or has already exited.
///
/// The tombstone row stays after the exit so a reconnect can still report the
/// final exit code and a cascade cleanup can still find it by owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackgroundProcessStatus {
    /// The Computer still holds the session.
    Running,
    /// The Computer reported the session's end.
    Exited,
}

impl BackgroundProcessStatus {
    /// Stable lowercase database and wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Exited => "exited",
        }
    }
}

impl FromStr for BackgroundProcessStatus {
    type Err = StoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "running" => Ok(Self::Running),
            "exited" => Ok(Self::Exited),
            other => Err(corrupt(format!(
                "background process status {other} is not running or exited"
            ))),
        }
    }
}

/// One durable background process, decoded from either backend.
///
/// Time fields are Unix milliseconds. `owner_key` is computed by the Space from
/// the Conversation, Thread, and acting User; the model cannot choose it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BackgroundProcessRow {
    /// The Computer that holds the session.
    pub computer_id: Id,
    /// The Computer-issued session identifier.
    pub session_id: String,
    /// The Bot that started the process.
    pub bot_id: Id,
    /// The Conversation the process belongs to.
    pub chat_id: Id,
    /// The Group Thread the process belongs to, when its Conversation is a Group.
    pub thread_id: Option<Id>,
    /// The Message whose Run started the process.
    pub origin_message_id: Id,
    /// The Run that called `process_start`, when recorded (schema v75+).
    ///
    /// Process wakes trace trust along this Run's causal lineage and prior
    /// wakes of this same session rather than every unrelated Run ever
    /// anchored to `origin_message_id`.
    pub origin_run_id: Option<Id>,
    /// Monotonic flag set whenever an externally tainted Run writes into this
    /// background process (`process_write`), preventing taint laundering across
    /// the process boundary when a later wake fires (schema v75+).
    pub externally_tainted: bool,
    /// The User whose access authorized the start.
    pub acting_user_id: Id,
    /// The deterministic ownership key the Space computed.
    pub owner_key: String,
    /// A short label shown in listings, with control characters stripped.
    pub label: String,
    /// The command line with secrets scrubbed before it was written.
    pub command_summary: String,
    /// The working directory the process runs in.
    pub cwd: String,
    /// Whether the session is a pseudo-terminal.
    pub pty: bool,
    /// Whether the Space is woken when the process exits.
    pub notify_on_exit: bool,
    /// The generation of the armed one-shot silence watch, when one is armed.
    pub watch_id: Option<u64>,
    /// How long the session must stay quiet before the watch fires.
    pub watch_idle_secs: Option<u32>,
    /// The longest the armed watch may stay armed.
    pub watch_max_secs: Option<u32>,
    /// Automatic wakes this process has already caused.
    pub consecutive_auto_wakes: u32,
    /// Whether the process is running or has exited.
    pub status: BackgroundProcessStatus,
    /// The exit code, when the Computer reported one.
    pub exit_code: Option<i32>,
    /// When the process was started.
    pub created_at: i64,
    /// When this row last changed.
    pub updated_at: i64,
    /// When the process was first observed to have exited.
    pub exited_at: Option<i64>,
    /// The Hosted Computer lifetime deadline, when the process has one.
    pub expires_at: Option<i64>,
    /// The coding agent the command line drives, when one was recognized.
    pub agent_tool: Option<String>,
    /// The agent's safe business session id, when one is known.
    pub agent_session_id: Option<String>,
    /// The scrubbed natural-language conversation captured at exit, as JSON.
    pub conversation_snapshot: Option<String>,
}

/// One durable background process without its `conversation_snapshot` JSON
/// payload, paired with a boolean indicating whether a snapshot is stored.
///
/// Used by list and sweep paths so durable conversation snapshots stay out of
/// memory and off the wire until a reader actually opens one conversation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BackgroundProcessSummary {
    /// The process metadata (`conversation_snapshot` is always `None`).
    pub row: BackgroundProcessRow,
    /// Whether a scrubbed `conversation_snapshot` is stored for this row.
    pub has_conversation_snapshot: bool,
}

/// One bounded window of the background-process list.
///
/// The list answers every running row plus the newest `ended_limit` ended rows
/// that match the filter and the caller's visibility predicate. `before` walks
/// older ended rows, so a history consumer (the coding-conversation directory)
/// pages instead of asking for the whole table.
#[derive(Clone, Debug)]
pub struct BackgroundProcessListQuery {
    /// Only rows in this Conversation, when named.
    pub chat: Option<Id>,
    /// Only rows in this Thread, when named.
    pub thread: Option<Id>,
    /// Only rows on this Computer, when named.
    pub computer: Option<Id>,
    /// The caller whose own rows are visible.
    pub acting_user: Id,
    /// The Computers whose owner also sees other Users' resource rows.
    pub resource_computers: Vec<Id>,
    /// Only the row with this session id, when named.
    pub session: Option<String>,
    /// Keyset cursor for older ended rows: `(created_at, session_id)`.
    pub before: Option<(i64, String)>,
    /// How many ended rows to return.
    pub ended_limit: usize,
}

/// One bounded window of the background-process list: the rows and whether
/// older ended rows exist beyond them.
#[derive(Clone, Debug, Default)]
pub struct BackgroundProcessListWindow {
    /// Every running row plus the newest ended rows inside the window.
    pub summaries: Vec<BackgroundProcessSummary>,
    /// Whether older ended rows exist beyond this window.
    pub has_more_ended: bool,
}
