//! Worker reset protocol DTOs and polling state.
//!
//! These are the wire-level reset states and tracking state shared with the
//! Space runtime, which owns the per-Computer reset registry and the
//! settle-before-release lease.

use neha::cluster::ResetState;
use neha::id::Id;

/// A reset outcome the Space can classify as safe or still unknown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResetError {
    /// The Supervisor gave a final answer; the local reset mark may be cleared.
    Definitive(String),
    /// The request may still be running; the local reset mark must remain.
    Unknown(String),
}

#[derive(Clone, Copy, Debug)]
pub struct ResetStatus {
    pub state: ResetState,
    pub generation: u64,
}

#[derive(Debug)]
pub enum ResetStatusError {
    /// The Supervisor has no Worker (and no Workspace) for this Computer.
    NotFound,
    Unavailable,
    Invalid,
}

#[derive(Clone, Debug)]
pub struct ResetTracking {
    pub op_id: Id,
    pub computer: Id,
    /// The command whose answer this reset still owes.
    ///
    /// When recovery confirms the Supervisor completed, it settles this
    /// command's row with `result` before releasing the Computer, so a same-id
    /// retry replays the recorded answer instead of clearing the Workspace
    /// again after Runs resumed.
    pub command: Id,
    /// The result the original command records once the reset is confirmed.
    pub result: serde_json::Value,
    pub before: u64,
    pub target: Option<u64>,
    pub started: tokio::time::Instant,
    pub unreadable_since: Option<tokio::time::Instant>,
    pub none_since: Option<tokio::time::Instant>,
    /// When a `not found` status started being continuously returned after
    /// `saw_running`. A reset the Supervisor no longer knows about fails after
    /// the short lost window instead of waiting for the whole running limit.
    pub not_found_since: Option<tokio::time::Instant>,
    pub saw_running: bool,
    pub foreground: bool,
    /// Set once the Supervisor has confirmed this reset complete, so a retry
    /// of a failed `settle_command` still settles the row even if the
    /// Supervisor later restarts and loses its in-memory reset status.
    pub confirmed_complete: bool,
}

#[derive(Debug)]
pub enum ResetPostOutcome {
    Accepted(u64),
    Rejected(ResetError),
    /// The Supervisor has no Worker to reset.
    NotFound,
    Unknown,
}

#[derive(Debug)]
pub enum ResetPoll {
    Complete,
    Failed(ResetError),
    Released,
    Pending,
    Unavailable,
    Invalid(ResetError),
}

impl ResetError {
    /// Returns the actionable message for the caller.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Definitive(message) | Self::Unknown(message) => message,
        }
    }

    /// Whether the Supervisor's result is still unknown.
    #[must_use]
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown(_))
    }
}

impl std::fmt::Display for ResetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for ResetError {}
