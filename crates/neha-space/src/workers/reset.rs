//! Worker resets: local tracking and the settle-before-release lease.
//!
//! The tracked state lives on [`WorkerRuntime`]; these are the rules that
//! guard it. The background reconciliation that retries a lost Supervisor
//! answer stays in `workers.rs`, where it also settles the command row and
//! wakes Runs.

use std::sync::Arc;

use neha::cluster::ResetState;
use neha::id::Id;

use super::WorkerRuntime;

/// A reset outcome the Space can classify as safe or still unknown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResetError {
    /// The Supervisor gave a final answer; the local reset mark may be cleared.
    Definitive(String),
    /// The request may still be running; the local reset mark must remain.
    Unknown(String),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ResetStatus {
    pub(super) state: ResetState,
    pub(super) generation: u64,
}

#[derive(Debug)]
pub(super) enum ResetStatusError {
    /// The Supervisor has no Worker (and no Workspace) for this Computer.
    NotFound,
    Unavailable,
    Invalid,
}

#[derive(Clone, Debug)]
pub(super) struct ResetTracking {
    pub(super) op_id: Id,
    pub(super) computer: Id,
    /// The command whose answer this reset still owes.
    ///
    /// When recovery confirms the Supervisor completed, it settles this
    /// command's row with `result` before releasing the Computer, so a same-id
    /// retry replays the recorded answer instead of clearing the Workspace
    /// again after Runs resumed.
    pub(super) command: Id,
    /// The result the original command records once the reset is confirmed.
    pub(super) result: serde_json::Value,
    pub(super) before: u64,
    pub(super) target: Option<u64>,
    pub(super) started: tokio::time::Instant,
    pub(super) unreadable_since: Option<tokio::time::Instant>,
    pub(super) none_since: Option<tokio::time::Instant>,
    pub(super) saw_running: bool,
    pub(super) foreground: bool,
    /// Set once the Supervisor has confirmed this reset complete, so a retry
    /// of a failed `settle_command` still settles the row even if the
    /// Supervisor later restarts and loses its in-memory reset status.
    pub(super) confirmed_complete: bool,
}

#[derive(Debug)]
pub(super) enum ResetPostOutcome {
    Accepted(u64),
    Rejected(ResetError),
    /// The Supervisor has no Worker to reset.
    NotFound,
    Unknown,
}

#[derive(Debug)]
pub(super) enum ResetPoll {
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

/// Holds a confirmed Worker reset's tracking entry until the caller settles
/// its command row in the record.
///
/// Dropping the lease without calling [`Self::complete`] (on a failed
/// `settle_command` or a cancelled command task) hands the confirmed entry to
/// background recovery and wakes the manager so `reconcile_reset` retries
/// settlement and releases the Computer only once the row is durable.
pub struct WorkerResetLease<'a> {
    runtime: &'a WorkerRuntime,
    computer: Id,
    op_id: Id,
    completed: bool,
}

impl std::fmt::Debug for WorkerResetLease<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkerResetLease")
            .field("computer", &self.computer)
            .field("op_id", &self.op_id)
            .field("completed", &self.completed)
            .finish()
    }
}

impl WorkerResetLease<'_> {
    /// Forgets the reset tracking after the command row has been durably settled.
    pub fn complete(mut self) {
        self.completed = true;
        self.runtime.forget_reset(self.computer, self.op_id);
    }

    /// Hands the confirmed reset to background recovery and wakes the manager.
    pub fn handoff(mut self) {
        self.completed = true;
        self.runtime.handoff_reset(self.op_id);
        self.runtime.notify_demand();
    }
}

impl Drop for WorkerResetLease<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.runtime.handoff_reset(self.op_id);
            self.runtime.notify_demand();
        }
    }
}

impl WorkerRuntime {
    /// Clears a Worker's Workspace and waits until the Supervisor reports it
    /// complete. The Docker Supervisor answers synchronously; Kubernetes
    /// accepts the request and completes a cleanup Job in the background.
    ///
    /// On success, returns a [`WorkerResetLease`] keeping the tracking entry
    /// alive until the caller settles the command row in the record.
    pub async fn reset(
        &self,
        computer: Id,
        tracker_registered: Arc<std::sync::atomic::AtomicBool>,
        command: Id,
        result: serde_json::Value,
    ) -> Result<WorkerResetLease<'_>, ResetError> {
        let before = match self.client.reset_status(computer).await {
            Ok(status) => status.generation,
            // The Supervisor holds no Worker for this Computer. An empty
            // machine has nothing to clear, so the reset may complete without
            // a generation; the POST below confirms that before it settles.
            Err(ResetStatusError::NotFound) => 0,
            Err(_) => {
                return Err(ResetError::Definitive(
                    "cannot read the Supervisor reset generation; reset again".to_owned(),
                ));
            }
        };
        let op_id = Id::new();
        let mut tracking = ResetTracking {
            op_id,
            computer,
            command,
            result,
            before,
            target: None,
            started: tokio::time::Instant::now(),
            unreadable_since: None,
            none_since: None,
            saw_running: false,
            foreground: true,
            confirmed_complete: false,
        };
        {
            let mut resets = self.resets.lock().map_err(|_| {
                ResetError::Definitive("the reset registry is unavailable; reset again".to_owned())
            })?;
            resets.insert(op_id, tracking.clone());
        }
        // From here a cancelled caller owns recovery, not cleanup: the outer
        // guard must not release a mark whose Supervisor request may still run.
        tracker_registered.store(true, std::sync::atomic::Ordering::SeqCst);
        // A cancelled caller must not leave a foreground operation the manager
        // filters out: hand it to recovery when this future is dropped before
        // the result is known.
        struct HandoffOnCancel<'a> {
            runtime: &'a WorkerRuntime,
            op_id: Id,
            settled: bool,
        }
        impl Drop for HandoffOnCancel<'_> {
            fn drop(&mut self) {
                if !self.settled {
                    self.runtime.handoff_reset(self.op_id);
                    self.runtime.notify_demand();
                }
            }
        }
        let mut handoff = HandoffOnCancel {
            runtime: self,
            op_id,
            settled: false,
        };
        let result = match self.client.post_reset(computer, self.epoch()).await {
            ResetPostOutcome::Accepted(target) => {
                tracking.target = Some(target);
                self.set_reset_target(op_id, target);
                self.client.wait_for_reset(computer, &mut tracking).await
            }
            // The Supervisor confirmed it has no Worker and no Workspace: the
            // reset is already complete. Register the confirmed tracking
            // entry instead of polling a reset Job that does not exist, so a
            // failed or cancelled settlement still replays below.
            ResetPostOutcome::NotFound => Ok(()),
            ResetPostOutcome::Rejected(error) => Err(error),
            ResetPostOutcome::Unknown => Err(ResetError::Unknown(
                "the Supervisor reset request was not confirmed".to_owned(),
            )),
        };
        match result {
            Ok(()) => {
                tracking.confirmed_complete = true;
                self.save_reset_tracking(&tracking);
                handoff.settled = true;
                Ok(WorkerResetLease {
                    runtime: self,
                    computer,
                    op_id,
                    completed: false,
                })
            }
            Err(error) => {
                self.save_reset_tracking(&tracking);
                handoff.settled = true;
                if error.is_unknown() {
                    self.handoff_reset(op_id);
                    self.notify_demand();
                } else {
                    self.forget_reset(computer, op_id);
                }
                Err(error)
            }
        }
    }

    fn set_reset_target(&self, op_id: Id, target: u64) {
        if let Ok(mut resets) = self.resets.lock()
            && let Some(tracking) = resets.get_mut(&op_id)
        {
            tracking.target = Some(target);
        }
    }

    pub(super) fn save_reset_tracking(&self, tracking: &ResetTracking) {
        if let Ok(mut resets) = self.resets.lock()
            && let Some(current) = resets.get_mut(&tracking.op_id)
            && current.computer == tracking.computer
        {
            *current = tracking.clone();
        }
    }

    fn handoff_reset(&self, op_id: Id) {
        if let Ok(mut resets) = self.resets.lock()
            && let Some(tracking) = resets.get_mut(&op_id)
        {
            tracking.foreground = false;
        }
    }

    pub(super) fn forget_reset(&self, computer: Id, op_id: Id) {
        if let Ok(mut resets) = self.resets.lock()
            && resets
                .get(&op_id)
                .is_some_and(|tracking| tracking.op_id == op_id && tracking.computer == computer)
        {
            resets.remove(&op_id);
        }
    }

    pub(super) fn forget_resets(&self, computer: Id) {
        if let Ok(mut resets) = self.resets.lock() {
            resets.retain(|_, tracking| tracking.computer != computer);
        }
    }

    pub(super) fn is_current_reset(&self, computer: Id, op_id: Id) -> bool {
        self.resets.lock().ok().is_some_and(|resets| {
            resets
                .values()
                .filter(|tracking| tracking.computer == computer)
                .max_by_key(|tracking| tracking.started)
                .is_some_and(|tracking| tracking.op_id == op_id)
        })
    }

    pub(crate) fn tracked_reset_computers(&self) -> Vec<Id> {
        self.resets
            .lock()
            .ok()
            .map(|resets| {
                resets
                    .values()
                    .map(|tracking| tracking.computer)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    }
}
