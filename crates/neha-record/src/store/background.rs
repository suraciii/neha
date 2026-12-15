//! The durable background-process row shared with Record backends.

use std::str::FromStr;

use neha::id::Id;

use crate::store_error::StoreError;

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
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
}
