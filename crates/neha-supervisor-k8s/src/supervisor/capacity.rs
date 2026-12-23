//! Hosted Worker capacity observation and admission.
//!
//! Capacity is observed from the existing Reflector cache with no extra
//! Kubernetes API calls: every non-terminal managed Worker Pod occupies one
//! active slot, and a Pending Pod Kubernetes could not schedule signals
//! cluster pressure. The admission queue itself is the shared pure state
//! machine in `neha::cluster::admission`; this module joins it to the
//! Kubernetes observation and owns the RAII in-flight marker around one start.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use neha::cluster::admission::{AdmitDecision, MAX_QUEUED_SINCE_AGE, WorkerKey};
use neha::cluster::{CapacityPressure, CapacitySnapshot, StartPriority};

use super::Supervisor;
use super::observed::{is_managed_worker_pod, pod_is_terminal, pod_is_unschedulable};

/// What one `POST /v1/workers/{computer}/start` request did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartWorkerOutcome {
    /// The Worker Pod is adopted or created.
    Started,
    /// No active slot is free; the Space waits and asks again.
    Queued {
        /// How long the Space should wait before asking again.
        retry_after: Duration,
        /// Why the Worker waits: `capacity_limit` or `cluster_capacity`.
        reason: String,
        /// The pressure at which the request was queued.
        pressure: CapacityPressure,
    },
}

impl Supervisor {
    /// Counts active managed Worker Pods and detects cluster unschedulability.
    ///
    /// An unsynced cache reports no active Pods and no unschedulable Pod so a
    /// partial reflector view is never mistaken for free capacity.
    fn capacity_observation(&self) -> (usize, bool) {
        let Some(pods) = self.cache.synced_pods() else {
            return (0, false);
        };
        let mut active = 0_usize;
        let mut unschedulable = false;
        for pod in pods.iter().filter(|pod| is_managed_worker_pod(pod)) {
            if !pod_is_terminal(pod) {
                active = active.saturating_add(1);
            }
            if pod_is_unschedulable(pod) {
                unschedulable = true;
            }
        }
        (active, unschedulable)
    }

    /// Returns the number of managed Worker Pods observed active.
    #[must_use]
    pub fn observed_active(&self) -> usize {
        self.capacity_observation().0
    }

    /// Returns whether any managed Worker Pod reports `Unschedulable`.
    #[must_use]
    pub fn cluster_unschedulable(&self) -> bool {
        self.capacity_observation().1
    }

    /// Returns the live Hosted Worker capacity view.
    #[must_use]
    pub fn capacity_snapshot(&self) -> CapacitySnapshot {
        let (observed_active, cluster_unschedulable) = self.capacity_observation();
        let now = Instant::now();
        let mut admission = self.admission.lock().expect("Supervisor admission queue");
        let snapshot = admission.snapshot(observed_active, cluster_unschedulable, now);
        let (interactive, unattended) = admission.queue_depths(now);
        drop(admission);
        neha_telemetry::metrics::install().supervisor_capacity(
            snapshot.active,
            snapshot.limit,
            interactive,
            unattended,
        );
        snapshot
    }

    /// Forgets queued, reserved, and in-flight admission state.
    pub(super) fn clear_admission(&self) {
        self.admission
            .lock()
            .expect("Supervisor admission queue")
            .clear();
    }

    /// Releases any queued, reserved, or stale in-flight state for a Worker.
    pub(super) fn release_worker_capacity(&self, space_id: Option<&str>, computer: &str) {
        let key = WorkerKey::new(space_id, computer);
        let (observed_active, _) = self.capacity_observation();
        let now = Instant::now();
        let mut admission = self.admission.lock().expect("Supervisor admission queue");
        admission.on_worker_stopped(&key, observed_active, now);
        admission.finish_in_flight(&key, observed_active, now);
    }

    /// Drops any waiting state for a Worker already observed active.
    pub(super) fn mark_worker_active(&self, space_id: Option<&str>, computer: &str) {
        let key = WorkerKey::new(space_id, computer);
        let (observed_active, _) = self.capacity_observation();
        let now = Instant::now();
        let mut admission = self.admission.lock().expect("Supervisor admission queue");
        let _ = admission.try_admit(
            key,
            true,
            StartPriority::Interactive,
            None,
            None,
            observed_active,
            now,
        );
    }

    /// Asks the admission queue whether one Worker may start now.
    pub(super) fn try_start_admission(
        &self,
        key: WorkerKey,
        already_active: bool,
        priority: StartPriority,
        fair_key: Option<&str>,
        queued_since: Option<Instant>,
    ) -> AdmitDecision {
        let (observed_active, _) = self.capacity_observation();
        let now = Instant::now();
        let mut admission = self.admission.lock().expect("Supervisor admission queue");
        let decision = admission.try_admit(
            key,
            already_active,
            priority,
            fair_key,
            queued_since,
            observed_active,
            now,
        );
        drop(admission);
        let metrics = neha_telemetry::metrics::install();
        match &decision {
            AdmitDecision::QueueFull { .. } => metrics.supervisor_queue_rejection(),
            AdmitDecision::Allow => {
                if let Some(since) = queued_since {
                    metrics
                        .supervisor_queue_wait(now.saturating_duration_since(since).as_secs_f64());
                }
            }
            AdmitDecision::Queued { .. } => {}
        }
        decision
    }
}

/// Releases the in-flight admission slot when a start finishes or returns early.
pub(super) struct InFlightGuard<'a> {
    supervisor: &'a Supervisor,
    key: WorkerKey,
}

impl<'a> InFlightGuard<'a> {
    pub(super) fn new(supervisor: &'a Supervisor, key: WorkerKey) -> Self {
        Self { supervisor, key }
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        let (observed_active, _) = self.supervisor.capacity_observation();
        let mut admission = self
            .supervisor
            .admission
            .lock()
            .expect("Supervisor admission queue");
        admission.finish_in_flight(&self.key, observed_active, Instant::now());
    }
}

/// Converts a client-supplied Unix millisecond queue time into an `Instant`.
///
/// Ages beyond the admission queue's accepted window are clamped before
/// subtraction, and an unrepresentable age falls back to `now`.
pub(super) fn queued_since_instant(queued_since_ms: Option<u64>) -> Option<Instant> {
    let queued_since_ms = queued_since_ms?;
    let now_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0);
    let age = Duration::from_millis(now_unix_ms.saturating_sub(queued_since_ms))
        .min(MAX_QUEUED_SINCE_AGE);
    let now = Instant::now();
    Some(now.checked_sub(age).unwrap_or(now))
}
