//! Hosted Worker capacity observation and admission.
//!
//! Capacity is observed from the existing Reflector cache with no extra
//! Kubernetes API calls: every non-terminal managed Worker Pod occupies one
//! active slot, and a Pending Pod Kubernetes could not schedule signals
//! cluster pressure. The admission queue itself is the shared pure state
//! machine in `neha::cluster::admission`; this module joins it to the
//! Kubernetes observation and owns the RAII in-flight marker around one start.
//!
//! A watch cache is eventually consistent, so a Pod this process just created
//! is counted from a short-lived pending record until the Pod reflector sees
//! it. The active set is the deduplicated union of the reflector's active Pod
//! keys and the pending keys. The Pod reflector alone decides whether the
//! observation is usable: an unsynced Pod cache fails closed with a retryable
//! `503` for a start and `Full` pressure for the capacity view, so a partial
//! view is never mistaken for free capacity.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kube::Resource as _;
use neha::cluster::admission::{
    AdmitDecision, MAX_QUEUED_SINCE_AGE, WorkerAdmissionQueue, WorkerKey,
};
use neha::cluster::{CapacityPressure, CapacitySnapshot, StartPriority};

use crate::error::Error;

use super::Supervisor;
use super::observed::{
    canonical_worker, is_managed_worker_pod, pod_is_terminal, pod_is_unschedulable,
};

/// How long a Worker Pod created or adopted by this process is counted active
/// without the Pod reflector having observed it.
///
/// Long enough to cover a watch reconnect or a slow relist, short enough that
/// a Pod deleted outside the Supervisor cannot hold a slot indefinitely if the
/// reflector never reports it.
pub(super) const PENDING_OBSERVATION_TTL: Duration = Duration::from_secs(30);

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
    /// `None` means the Pod reflector has not synced yet: a partial or absent
    /// view must never be mistaken for free capacity. A just-created Pod the
    /// watch has not delivered yet is counted from `pending_observed`; the
    /// active set is the union of the reflector's active Pod keys and the
    /// pending keys, deduplicated by Worker key so a Pod both sides know is
    /// counted once.
    fn capacity_observation(&self) -> Option<(usize, bool)> {
        let mut pending = self
            .pending_observed
            .lock()
            .expect("Supervisor pending observation");
        self.observation_locked(&mut pending, Instant::now())
    }

    /// Observes the active Worker set with the pending map already locked.
    ///
    /// The pending map is pruned of expired records and of Workers the
    /// reflector has seen (an active Pod counts from the Pod set; a terminal
    /// Pod must stop counting through its pending record).
    fn observation_locked(
        &self,
        pending: &mut HashMap<WorkerKey, Instant>,
        now: Instant,
    ) -> Option<(usize, bool)> {
        let pods = self.cache.synced_pods()?;
        let mut active_keys: HashSet<WorkerKey> = HashSet::new();
        let mut seen_keys: Vec<WorkerKey> = Vec::new();
        let mut unschedulable = false;
        for pod in &pods {
            if !is_managed_worker_pod(pod) {
                continue;
            }
            let Ok((computer, space_id)) = canonical_worker(pod.meta()) else {
                continue;
            };
            let key = WorkerKey::new(space_id.as_deref(), &computer);
            if !pod_is_terminal(pod) {
                active_keys.insert(key.clone());
            }
            seen_keys.push(key);
            if pod_is_unschedulable(pod) {
                unschedulable = true;
            }
        }
        merge_pending_observations(&mut active_keys, pending, &seen_keys, now);
        let active = active_keys.len();
        self.last_known_active.store(active, Ordering::Release);
        self.last_known_unschedulable
            .store(unschedulable, Ordering::Release);
        Some((active, unschedulable))
    }

    /// Runs `prepare` and `apply` under the pending-observation lock and the
    /// admission lock, in their one canonical order.
    ///
    /// The active set is observed after `prepare` while `pending` is already
    /// locked, so a pending record or a finished start cannot slip between the
    /// observation and the admission decision it drives. `apply` runs with
    /// both locks held, so the admission queue's count matches the observed
    /// set it describes.
    fn with_capacity_state<S, T>(
        &self,
        prepare: impl FnOnce(&mut HashMap<WorkerKey, Instant>, Instant) -> S,
        apply: impl FnOnce(&mut WorkerAdmissionQueue, S, Option<(usize, bool)>, Instant) -> T,
    ) -> T {
        let now = Instant::now();
        let mut pending = self
            .pending_observed
            .lock()
            .expect("Supervisor pending observation");
        let prepared = prepare(&mut pending, now);
        let observation = self.observation_locked(&mut pending, now);
        let mut admission = self.admission.lock().expect("Supervisor admission queue");
        let result = apply(&mut admission, prepared, observation, now);
        drop(admission);
        drop(pending);
        result
    }

    /// Returns the number of managed Worker Pods observed active.
    ///
    /// While the Pod cache is unsynced this is the last known safe
    /// observation (zero before the first), never a panic or an invented count.
    #[must_use]
    pub fn observed_active(&self) -> usize {
        match self.capacity_observation() {
            Some((active, _)) => active,
            None => self.last_known_active.load(Ordering::Acquire),
        }
    }

    /// Returns whether any managed Worker Pod reports `Unschedulable`.
    #[must_use]
    pub fn cluster_unschedulable(&self) -> bool {
        match self.capacity_observation() {
            Some((_, unschedulable)) => unschedulable,
            None => self.last_known_unschedulable.load(Ordering::Acquire),
        }
    }

    /// Returns the live Hosted Worker capacity view.
    ///
    /// While the Pod cache is unsynced the pressure reads
    /// [`CapacityPressure::Full`]: the view never presents an unsynced cache as
    /// free capacity. The active count keeps the last known safe observation
    /// and the queue depth comes from admission state as usual.
    #[must_use]
    pub fn capacity_snapshot(&self) -> CapacitySnapshot {
        let (snapshot, interactive, unattended) = self.with_capacity_state(
            |_, _| (),
            |admission, (), observation, now| {
                let unknown = observation.is_none();
                let (observed_active, cluster_unschedulable) = match observation {
                    Some((active, unschedulable)) => (active, unschedulable),
                    None => (
                        self.last_known_active.load(Ordering::Acquire),
                        self.last_known_unschedulable.load(Ordering::Acquire),
                    ),
                };
                let mut snapshot = admission.snapshot(observed_active, cluster_unschedulable, now);
                if unknown {
                    snapshot.pressure = CapacityPressure::Full;
                }
                let (interactive, unattended) = admission.queue_depths(now);
                (snapshot, interactive, unattended)
            },
        );
        neha_telemetry::metrics::install().supervisor_capacity(
            snapshot.active,
            snapshot.limit,
            interactive,
            unattended,
        );
        snapshot
    }

    /// Forgets queued, reserved, in-flight, and pending observation state.
    pub(super) fn clear_admission(&self) {
        self.with_capacity_state(
            |pending, _| pending.clear(),
            |admission, (), _, _| admission.clear(),
        );
    }

    /// Records a Worker Pod that this process just created or adopted.
    ///
    /// The key is recorded before the in-flight slot is released, and the
    /// release runs in the same critical section after the new key is counted
    /// as pending. A queued Worker therefore cannot be promoted from an
    /// observation that misses the new Pod, and the starting Worker occupies
    /// exactly one slot instead of both a pending and an in-flight one.
    pub(super) fn record_pending_active(&self, key: WorkerKey) {
        self.with_capacity_state(
            |pending, now| {
                pending.insert(key.clone(), now);
            },
            |admission, (), observation, now| match observation {
                Some((observed_active, _)) => {
                    admission.finish_in_flight(&key, observed_active, now);
                }
                None => admission.forget_worker(&key),
            },
        );
    }

    /// Releases any queued, reserved, or stale in-flight state for a Worker.
    ///
    /// An unsynced Pod cache still cleans this Worker's state, but without
    /// promoting waiters from an observation it cannot trust.
    pub(super) fn release_worker_capacity(&self, space_id: Option<&str>, computer: &str) {
        let key = WorkerKey::new(space_id, computer);
        self.with_capacity_state(
            |pending, _| {
                pending.remove(&key);
            },
            |admission, (), observation, now| match observation {
                Some((observed_active, _)) => {
                    admission.on_worker_stopped(&key, observed_active, now);
                    admission.finish_in_flight(&key, observed_active, now);
                }
                None => admission.forget_worker(&key),
            },
        );
    }

    /// Drops any waiting state for a Worker already observed active.
    pub(super) fn mark_worker_active(&self, space_id: Option<&str>, computer: &str) {
        let key = WorkerKey::new(space_id, computer);
        self.with_capacity_state(
            |pending, now| {
                pending.insert(key.clone(), now);
            },
            |admission, (), observation, now| match observation {
                Some((observed_active, _)) => {
                    let _ = admission.try_admit(
                        key.clone(),
                        true,
                        StartPriority::Interactive,
                        None,
                        None,
                        observed_active,
                        now,
                    );
                }
                None => admission.forget_worker(&key),
            },
        );
    }

    /// Releases capacity state for every Worker of one deleted Space with one
    /// capacity observation and one admission pass.
    ///
    /// `computers` names the Workers the delete listed; pending records for
    /// the Space are included too, so a Pod created just before the delete
    /// cannot strand a slot or a queue entry.
    pub(super) fn release_space_capacity(&self, space_id: &str, computers: &[String]) {
        self.with_capacity_state(
            |pending, _| {
                let mut keys: Vec<WorkerKey> = computers
                    .iter()
                    .map(|computer| WorkerKey::new(Some(space_id), computer))
                    .collect();
                for key in pending.keys() {
                    if key.space_id() == Some(space_id) && !keys.contains(key) {
                        keys.push(key.clone());
                    }
                }
                pending.retain(|key, _| key.space_id() != Some(space_id));
                keys
            },
            |admission, keys, observation, now| match observation {
                Some((observed_active, _)) => {
                    for key in &keys {
                        admission.on_worker_stopped(key, observed_active, now);
                        admission.finish_in_flight(key, observed_active, now);
                    }
                }
                None => {
                    for key in &keys {
                        admission.forget_worker(key);
                    }
                }
            },
        );
    }

    /// Asks the admission queue whether one Worker may start now.
    ///
    /// An unsynced Pod cache fails closed with a retryable `503` naming
    /// unknown capacity: the queue is not consulted with a zero active count
    /// and cannot promote a waiter from a partial view.
    pub(super) fn try_start_admission(
        &self,
        key: WorkerKey,
        already_active: bool,
        priority: StartPriority,
        fair_key: Option<&str>,
        queued_since: Option<Instant>,
    ) -> Result<AdmitDecision, Error> {
        let observed = self.with_capacity_state(
            |_, _| (),
            |admission, (), observation, now| {
                let (observed_active, _) = observation?;
                Some((
                    admission.try_admit(
                        key,
                        already_active,
                        priority,
                        fair_key,
                        queued_since,
                        observed_active,
                        now,
                    ),
                    now,
                ))
            },
        );
        let Some((decision, now)) = observed else {
            return Err(Error::CapacityUnknown);
        };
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
        Ok(decision)
    }
}

/// Merges the reflector's active Pod keys and the short-lived pending
/// observations into one deduplicated active set.
///
/// Pending records expire after [`PENDING_OBSERVATION_TTL`] and are dropped for
/// every Worker whose Pod the reflector already reported: an active Pod counts
/// through the Pod set, and a terminal Pod must stop counting through its
/// pending record. The union is a set, so a Worker present on both sides is
/// counted once.
fn merge_pending_observations(
    active_keys: &mut HashSet<WorkerKey>,
    pending: &mut HashMap<WorkerKey, Instant>,
    seen_keys: &[WorkerKey],
    now: Instant,
) {
    pending.retain(|_, recorded| {
        recorded
            .checked_add(PENDING_OBSERVATION_TTL)
            .is_none_or(|deadline| deadline > now)
    });
    for key in seen_keys {
        pending.remove(key);
    }
    for key in pending.keys() {
        active_keys.insert(key.clone());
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
        self.supervisor.with_capacity_state(
            |_, _| (),
            |admission, (), observation, now| match observation {
                Some((observed_active, _)) => {
                    admission.finish_in_flight(&self.key, observed_active, now);
                }
                None => admission.forget_worker(&self.key),
            },
        );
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

#[cfg(test)]
mod tests {
    use super::{PENDING_OBSERVATION_TTL, WorkerKey, merge_pending_observations};
    use std::collections::{HashMap, HashSet};
    use std::time::{Duration, Instant};

    fn key(computer: &str) -> WorkerKey {
        WorkerKey::new(None, computer)
    }

    #[test]
    fn a_pod_the_reflector_sees_is_never_counted_twice() {
        let now = Instant::now();
        let worker = key("worker");
        let mut active: HashSet<WorkerKey> = HashSet::from([worker.clone()]);
        let mut pending = HashMap::from([(worker.clone(), now)]);
        merge_pending_observations(
            &mut active,
            &mut pending,
            std::slice::from_ref(&worker),
            now,
        );
        assert_eq!(
            active.len(),
            1,
            "the reflector Pod and pending record count once"
        );
        assert!(
            pending.is_empty(),
            "the reflector already accounts for this Worker"
        );
    }

    #[test]
    fn a_terminal_pod_removes_the_pending_record_without_counting() {
        let now = Instant::now();
        let worker = key("worker");
        let mut active: HashSet<WorkerKey> = HashSet::new();
        let mut pending = HashMap::from([(worker.clone(), now)]);
        // The reflector saw the Worker's Pod as terminal: it is in `seen_keys`
        // but contributes no active key.
        merge_pending_observations(&mut active, &mut pending, &[worker], now);
        assert!(active.is_empty());
        assert!(pending.is_empty());
    }

    #[test]
    fn pending_observations_join_the_active_set_and_expire_after_their_ttl() {
        let now = Instant::now();
        let running = key("running");
        let pending_worker = key("pending");
        let mut active: HashSet<WorkerKey> = HashSet::from([running.clone()]);
        let mut pending = HashMap::from([(pending_worker.clone(), now)]);
        merge_pending_observations(
            &mut active,
            &mut pending,
            &[],
            now + PENDING_OBSERVATION_TTL - Duration::from_millis(1),
        );
        assert_eq!(active.len(), 2, "a fresh pending Pod occupies a slot");
        assert_eq!(pending.len(), 1);

        let expired = HashMap::from([(pending_worker.clone(), now)]);
        let mut active: HashSet<WorkerKey> = HashSet::from([running]);
        let mut pending = expired;
        merge_pending_observations(
            &mut active,
            &mut pending,
            &[],
            now + PENDING_OBSERVATION_TTL,
        );
        assert_eq!(active.len(), 1, "an expired pending Pod releases its slot");
        assert!(pending.is_empty());
    }
}
