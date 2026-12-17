//! Worker resets: the settle-before-release lease and Space-local tracking.
//!
//! The Supervisor reset protocol DTOs and polling state machine live in
//! `neha-supervisor-client`; this module keeps the [`WorkerRuntime`] tracking
//! registry and the [`WorkerResetLease`] that settles a confirmed reset's
//! command row before releasing the Computer.

use std::sync::Arc;

use neha::id::Id;
use neha_supervisor_client::{ResetError, ResetPostOutcome, ResetStatusError, ResetTracking};

use super::WorkerRuntime;

/// Space-side state for one in-flight Worker reset, wrapping the protocol
/// polling state from [`ResetTracking`].
#[derive(Clone, Debug)]
pub(super) struct TrackedReset {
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
    pub(super) poll: ResetTracking,
    pub(super) foreground: bool,
    /// Set once the Supervisor has confirmed this reset complete, so a retry
    /// of a failed `settle_command` still settles the row even if the
    /// Supervisor later restarts and loses its in-memory reset status.
    pub(super) confirmed_complete: bool,
}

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
        let mut tracking = TrackedReset {
            op_id,
            computer,
            command,
            result,
            poll: ResetTracking::new(before),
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
                tracking.poll.target = Some(target);
                self.set_reset_target(op_id, target);
                self.client
                    .wait_for_reset(computer, &mut tracking.poll)
                    .await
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
            tracking.poll.target = Some(target);
        }
    }

    pub(super) fn save_reset_tracking(&self, tracking: &TrackedReset) {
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
                .max_by_key(|tracking| tracking.poll.started)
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
