//! Worker reset protocol DTOs and polling state.
//!
//! These are the wire-level reset states and tracking state shared with the
//! Space runtime, which owns the per-Computer reset registry and the
//! settle-before-release lease.

use neha::cluster::ResetState;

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
    pub before: u64,
    pub target: Option<u64>,
    pub started: std::time::Instant,
    pub unreadable_since: Option<std::time::Instant>,
    pub none_since: Option<std::time::Instant>,
    /// When a `not found` status started being continuously returned after
    /// `saw_running`. A reset the Supervisor no longer knows about fails after
    /// the short lost window instead of waiting for the whole running limit.
    pub not_found_since: Option<std::time::Instant>,
    pub saw_running: bool,
}

impl ResetTracking {
    /// Starts polling state for a Worker reset observed at `before`.
    #[must_use]
    pub fn new(before: u64) -> Self {
        Self::new_at(before, std::time::Instant::now())
    }

    /// Starts polling state for a Worker reset observed at `before` with an
    /// explicit monotonic start instant (for clock-injected callers and tests).
    #[must_use]
    pub fn new_at(before: u64, started: std::time::Instant) -> Self {
        Self {
            before,
            target: None,
            started,
            unreadable_since: None,
            none_since: None,
            not_found_since: None,
            saw_running: false,
        }
    }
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
