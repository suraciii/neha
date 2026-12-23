//! Hosted Worker admission and fair queueing.
//!
//! A Supervisor owns one [`WorkerAdmissionQueue`]. It is the single authority
//! that decides whether a requested Hosted Worker may take an active slot, wait
//! in a priority queue, or be refused before the queue admits more demand. The
//! state machine is pure: every operation takes the caller's clock and the
//! observed active Worker count, so both Supervisors share the same rules and
//! tests can drive every edge without I/O or sleeping.
//!
//! The queue is bounded and fair by `fair_key`: within a priority, fair keys
//! rotate one Worker at a time. Interactive demand always outranks unattended
//! demand. A promoted Worker receives a short reservation that only its own
//! next request can claim; an unclaimed reservation expires so a vanished
//! Space cannot strand a slot.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use super::{CapacityPressure, CapacitySnapshot, StartPriority};

/// The longest a client-supplied `queued_since` may reach into the past.
pub const MAX_QUEUED_SINCE_AGE: Duration = Duration::from_secs(15 * 60);

/// Identifies one Worker on a Supervisor.
///
/// The Computer identifier alone is not unique across Spaces, so the Space
/// scope travels with it. A Local Supervisor uses no Space scope.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WorkerKey {
    space_id: Option<String>,
    computer: String,
}

impl WorkerKey {
    /// Builds the key for one Computer, optionally scoped to its Space.
    #[must_use]
    pub fn new(space_id: Option<&str>, computer: &str) -> Self {
        Self {
            space_id: space_id.map(str::to_owned),
            computer: computer.to_owned(),
        }
    }

    /// Returns the Computer identifier.
    #[must_use]
    pub fn computer(&self) -> &str {
        &self.computer
    }

    /// Returns the owning Space, when this Worker belongs to one.
    #[must_use]
    pub fn space_id(&self) -> Option<&str> {
        self.space_id.as_deref()
    }

    /// The fairness group a Worker without a client-supplied `fair_key` uses.
    fn own_fair_key(&self) -> String {
        match &self.space_id {
            Some(space_id) => format!("{space_id}/{}", self.computer),
            None => self.computer.clone(),
        }
    }
}

/// The admission limits and timers one Supervisor applies.
#[derive(Clone, Debug)]
pub struct AdmissionConfig {
    /// The maximum active Workers, or `None` for no hard limit.
    ///
    /// A `None` limit still admits and reports cluster-scheduling pressure.
    pub max_active: Option<usize>,
    /// The maximum Workers waiting in the queue.
    ///
    /// Defaults to twice the active limit, with a floor of 16. A `None`
    /// active limit has no queue because every request is admitted.
    pub max_queue: usize,
    /// How long a queued request stays without its Space asking again.
    pub heartbeat_ttl: Duration,
    /// How long a promoted request holds its slot for its Space to claim it.
    pub reservation_ttl: Duration,
    /// The safety timeout of an in-flight create or start that lost its guard.
    pub in_flight_ttl: Duration,
    /// How long a queued Space is asked to wait before asking again.
    pub retry_after: Duration,
    /// The active percentage at which pressure reads [`CapacityPressure::High`].
    pub high_watermark_pct: u8,
}

impl AdmissionConfig {
    /// Builds the default limits for one active Worker ceiling.
    #[must_use]
    pub fn new(max_active: Option<usize>) -> Self {
        Self {
            max_active,
            max_queue: default_queue_size(max_active),
            heartbeat_ttl: Duration::from_secs(15),
            reservation_ttl: Duration::from_secs(10),
            in_flight_ttl: Duration::from_secs(60),
            retry_after: Duration::from_secs(2),
            high_watermark_pct: 80,
        }
    }
}

impl Default for AdmissionConfig {
    fn default() -> Self {
        Self::new(None)
    }
}

/// The default queue size for one active limit.
#[must_use]
pub fn default_queue_size(max_active: Option<usize>) -> usize {
    match max_active {
        Some(limit) => limit.saturating_mul(2).max(16),
        None => 0,
    }
}

/// What one admission request decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdmitDecision {
    /// A slot is held for this Worker; the caller starts it now.
    Allow,
    /// No slot is free; the request waits and asks again after `retry_after`.
    Queued {
        /// How long the Space should wait before asking again.
        retry_after: Duration,
        /// The pressure at the time of the answer, always [`CapacityPressure::Full`].
        pressure: CapacityPressure,
    },
    /// The queue is full; the request is refused without being recorded.
    QueueFull {
        /// The pressure at the time of the answer, always [`CapacityPressure::Full`].
        pressure: CapacityPressure,
    },
}

/// One request waiting in the queue.
#[derive(Clone, Debug)]
struct QueueEntry {
    priority: StartPriority,
    fair_key: String,
    queued_at: Instant,
    last_seen: Instant,
}

/// One Worker waiting in a fairness bucket.
#[derive(Clone, Debug)]
struct QueuedKey {
    queued_at: Instant,
    key: WorkerKey,
}

/// A priority's queue: fair keys rotate, and each fair key's Workers keep
/// arrival order.
#[derive(Default)]
struct FairRing {
    ring: VecDeque<String>,
    buckets: HashMap<String, VecDeque<QueuedKey>>,
}

impl FairRing {
    fn push(&mut self, fair_key: String, key: WorkerKey, queued_at: Instant) {
        if !self.buckets.contains_key(&fair_key) {
            self.ring.push_back(fair_key.clone());
            self.buckets.insert(fair_key.clone(), VecDeque::new());
        }
        let bucket = self
            .buckets
            .get_mut(&fair_key)
            .expect("the fairness bucket was just ensured");
        let position = bucket.partition_point(|queued| queued.queued_at <= queued_at);
        bucket.insert(position, QueuedKey { queued_at, key });
    }

    fn remove(&mut self, fair_key: &str, key: &WorkerKey) {
        let Some(bucket) = self.buckets.get_mut(fair_key) else {
            return;
        };
        bucket.retain(|queued| &queued.key != key);
        if bucket.is_empty() {
            self.buckets.remove(fair_key);
            if let Some(position) = self.ring.iter().position(|existing| existing == fair_key) {
                self.ring.remove(position);
            }
        }
    }

    fn pop(&mut self) -> Option<(WorkerKey, Instant)> {
        let fair_key = self.ring.pop_front()?;
        let bucket = self.buckets.get_mut(&fair_key)?;
        let queued = bucket.pop_front()?;
        if bucket.is_empty() {
            self.buckets.remove(&fair_key);
        } else {
            self.ring.push_back(fair_key);
        }
        Some((queued.key, queued.queued_at))
    }

    fn len(&self) -> usize {
        self.buckets.values().map(VecDeque::len).sum()
    }
}

/// The Hosted Worker admission queue of one Supervisor.
pub struct WorkerAdmissionQueue {
    config: AdmissionConfig,
    /// Workers whose create or start is executing, with when that began.
    in_flight: HashMap<WorkerKey, Instant>,
    /// Promoted Workers waiting for their Space to claim the slot, with when
    /// the reservation expires.
    reserved: HashMap<WorkerKey, Instant>,
    /// Interactive demand's fair queue.
    p0: FairRing,
    /// Unattended demand's fair queue.
    p1: FairRing,
    /// Every queued Worker, indexed by its unique key.
    entries: HashMap<WorkerKey, QueueEntry>,
}

impl WorkerAdmissionQueue {
    /// Builds an empty queue with the given limits.
    #[must_use]
    pub fn new(config: AdmissionConfig) -> Self {
        Self {
            config,
            in_flight: HashMap::new(),
            reserved: HashMap::new(),
            p0: FairRing::default(),
            p1: FairRing::default(),
            entries: HashMap::new(),
        }
    }

    /// Returns the active Worker limit, when one is configured.
    #[must_use]
    pub fn max_active(&self) -> Option<usize> {
        self.config.max_active
    }

    /// Drops queued and reserved state whose timers ran out.
    ///
    /// An in-flight operation normally ends through [`Self::finish_in_flight`];
    /// the safety timeout only matters when its guard was lost.
    pub fn prune_expired(&mut self, now: Instant) {
        let expired: Vec<WorkerKey> = self
            .entries
            .iter()
            .filter(|(_, entry)| {
                entry
                    .last_seen
                    .checked_add(self.config.heartbeat_ttl)
                    .is_none_or(|deadline| deadline <= now)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in expired {
            self.remove_entry(&key);
        }
        self.reserved.retain(|_, expires_at| *expires_at > now);
        self.in_flight.retain(|_, started| {
            started
                .checked_add(self.config.in_flight_ttl)
                .is_none_or(|deadline| deadline > now)
        });
    }

    /// Promotes queued Workers into free reserved slots.
    ///
    /// Interactive demand is served before unattended demand, and fair keys
    /// rotate within each priority. An expired reservation is pruned first so
    /// a vanished Space cannot hold a slot.
    pub fn promote(&mut self, observed_active: usize, now: Instant) {
        let Some(limit) = self.config.max_active else {
            return;
        };
        loop {
            let occupied = observed_active
                .saturating_add(self.in_flight.len())
                .saturating_add(self.reserved.len());
            if occupied >= limit {
                break;
            }
            let Some((key, _queued_at)) = self.p0.pop().or_else(|| self.p1.pop()) else {
                break;
            };
            if self.entries.remove(&key).is_none() {
                continue;
            }
            let expires_at = now.checked_add(self.config.reservation_ttl).unwrap_or(now);
            self.reserved.insert(key, expires_at);
        }
    }

    /// Performs one queued or fresh start request.
    ///
    /// `already_active` means the Supervisor already observes the Worker up, so
    /// the request is an idempotent success. A queued Worker whose Space asks
    /// again refreshes its heartbeat; a queued Worker whose Space changed its
    /// priority moves between the priority rings while keeping its original
    /// queue time.
    ///
    /// Interactive demand is ordered ahead of unattended demand without
    /// starving already queued interactive Workers: an upgrade or a fresh
    /// interactive request enters the interactive ring before promotion, so
    /// existing interactive entries keep their fair turn while a free slot is
    /// never handed to an unattended waiter ahead of it.
    #[allow(clippy::too_many_arguments)]
    pub fn try_admit(
        &mut self,
        key: WorkerKey,
        already_active: bool,
        priority: StartPriority,
        fair_key: Option<&str>,
        queued_since: Option<Instant>,
        observed_active: usize,
        now: Instant,
    ) -> AdmitDecision {
        self.prune_expired(now);
        if already_active {
            self.remove_entry(&key);
            self.reserved.remove(&key);
            self.promote(observed_active, now);
            return AdmitDecision::Allow;
        }
        let Some(limit) = self.config.max_active else {
            self.in_flight.insert(key, now);
            return AdmitDecision::Allow;
        };
        if self.in_flight.contains_key(&key) {
            self.promote(observed_active, now);
            return AdmitDecision::Allow;
        }
        if self.entries.contains_key(&key) {
            // A poll for an already queued Worker refreshes its heartbeat and
            // applies a priority change in place, keeping the original queue
            // time, before this round's promotion decides who gets a slot.
            let (old_priority, fair_key, queued_at) = {
                let entry = self
                    .entries
                    .get_mut(&key)
                    .expect("the entry was just checked");
                entry.last_seen = now;
                (entry.priority, entry.fair_key.clone(), entry.queued_at)
            };
            if old_priority != priority {
                if let Some(entry) = self.entries.get_mut(&key) {
                    entry.priority = priority;
                }
                self.ring_mut(old_priority).remove(&fair_key, &key);
                self.ring_mut(priority)
                    .push(fair_key, key.clone(), queued_at);
            }
            self.promote(observed_active, now);
            if self.reserved.remove(&key).is_some() {
                self.in_flight.insert(key, now);
                return AdmitDecision::Allow;
            }
            return AdmitDecision::Queued {
                retry_after: self.config.retry_after,
                pressure: CapacityPressure::Full,
            };
        }
        if self.reserved.remove(&key).is_some() {
            self.in_flight.insert(key, now);
            self.promote(observed_active, now);
            return AdmitDecision::Allow;
        }
        let occupied = observed_active
            .saturating_add(self.in_flight.len())
            .saturating_add(self.reserved.len());
        if occupied < limit {
            if priority == StartPriority::Interactive && !self.entries.is_empty() {
                // A fresh interactive request competes in fair order with the
                // interactive waiters already queued, and outranks unattended
                // waiters, before anyone is promoted.
                //
                // It enters the ring before the queue-full check so it cannot
                // lose a free slot to a queued unattended entry. A full queue
                // therefore holds one entry too many for the moment between
                // this insert and the promotion below; `occupied < limit`
                // guarantees that promotion removes at least one entry, so
                // the queue is back within its limit before this call returns.
                let fair_key = self.fair_key_for(&key, fair_key);
                let queued_at = clamp_queued_since(now, queued_since);
                self.entries.insert(
                    key.clone(),
                    QueueEntry {
                        priority,
                        fair_key: fair_key.clone(),
                        queued_at,
                        last_seen: now,
                    },
                );
                self.ring_mut(priority)
                    .push(fair_key, key.clone(), queued_at);
                self.promote(observed_active, now);
                if self.reserved.remove(&key).is_some() {
                    self.in_flight.insert(key, now);
                    return AdmitDecision::Allow;
                }
                return AdmitDecision::Queued {
                    retry_after: self.config.retry_after,
                    pressure: CapacityPressure::Full,
                };
            }
            // No queued demand outranks this fresh request: promote what is
            // already waiting and admit the new Worker only if a slot remains.
            self.promote(observed_active, now);
            let occupied = observed_active
                .saturating_add(self.in_flight.len())
                .saturating_add(self.reserved.len());
            if occupied < limit && self.entries.is_empty() {
                self.in_flight.insert(key, now);
                return AdmitDecision::Allow;
            }
        }
        if self.entries.len() >= self.config.max_queue {
            return AdmitDecision::QueueFull {
                pressure: CapacityPressure::Full,
            };
        }
        let fair_key = self.fair_key_for(&key, fair_key);
        let queued_at = clamp_queued_since(now, queued_since);
        self.entries.insert(
            key.clone(),
            QueueEntry {
                priority,
                fair_key: fair_key.clone(),
                queued_at,
                last_seen: now,
            },
        );
        self.ring_mut(priority).push(fair_key, key, queued_at);
        AdmitDecision::Queued {
            retry_after: self.config.retry_after,
            pressure: CapacityPressure::Full,
        }
    }

    /// Returns the fairness group one request uses, or the Worker's own group.
    fn fair_key_for(&self, key: &WorkerKey, fair_key: Option<&str>) -> String {
        fair_key
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| key.own_fair_key())
    }

    /// Releases the in-flight slot of one finished create or start.
    pub fn finish_in_flight(&mut self, key: &WorkerKey, observed_active: usize, now: Instant) {
        self.prune_expired(now);
        self.in_flight.remove(key);
        self.promote(observed_active, now);
    }

    /// Drops a stopped or deleted Worker and promotes the next queued Worker.
    pub fn on_worker_stopped(&mut self, key: &WorkerKey, observed_active: usize, now: Instant) {
        self.prune_expired(now);
        self.remove_entry(key);
        self.reserved.remove(key);
        self.promote(observed_active, now);
    }

    /// Drops every queued, reserved, and in-flight state for one Worker without
    /// promoting waiters.
    ///
    /// A caller whose observed active count is unknown must clean its own
    /// Worker state without letting a partial or unsynced observation admit
    /// anyone else.
    pub fn forget_worker(&mut self, key: &WorkerKey) {
        self.remove_entry(key);
        self.reserved.remove(key);
        self.in_flight.remove(key);
    }

    /// Returns the current capacity view, with expired waiters pruned.
    ///
    /// `cluster_unschedulable` forces [`CapacityPressure::Full`] even when the
    /// configured limit has room.
    pub fn snapshot(
        &mut self,
        observed_active: usize,
        cluster_unschedulable: bool,
        now: Instant,
    ) -> CapacitySnapshot {
        self.prune_expired(now);
        CapacitySnapshot {
            active: observed_active,
            limit: self.config.max_active,
            queued: self.entries.len(),
            pressure: self.pressure(observed_active, cluster_unschedulable),
        }
    }

    /// Returns the number of waiters in each priority: interactive, unattended.
    pub fn queue_depths(&mut self, now: Instant) -> (usize, usize) {
        self.prune_expired(now);
        (self.p0.len(), self.p1.len())
    }

    /// Returns the number of Workers waiting in the queue.
    #[must_use]
    pub fn queue_len(&self) -> usize {
        self.entries.len()
    }

    /// Returns the number of Workers holding reserved slots.
    #[must_use]
    pub fn reserved_len(&self) -> usize {
        self.reserved.len()
    }

    /// Returns the number of Workers with a create or start in flight.
    #[must_use]
    pub fn in_flight_len(&self) -> usize {
        self.in_flight.len()
    }

    /// Returns whether one Worker has a create or start in flight.
    #[must_use]
    pub fn is_in_flight(&self, key: &WorkerKey) -> bool {
        self.in_flight.contains_key(key)
    }

    /// Forgets every queued, reserved, and in-flight Worker.
    ///
    /// A promoted Leader calls this after its cache resync: the old Leader's
    /// queue and reservations are meaningless on the new process, and each
    /// waiting Space rebuilds its entry with its next request.
    pub fn clear(&mut self) {
        self.in_flight.clear();
        self.reserved.clear();
        self.entries.clear();
        self.p0 = FairRing::default();
        self.p1 = FairRing::default();
    }

    fn pressure(&self, observed_active: usize, cluster_unschedulable: bool) -> CapacityPressure {
        let occupied = observed_active
            .saturating_add(self.in_flight.len())
            .saturating_add(self.reserved.len());
        let queued = !self.entries.is_empty();
        let full = queued
            || cluster_unschedulable
            || self
                .config
                .max_active
                .is_some_and(|limit| occupied >= limit);
        if full {
            return CapacityPressure::Full;
        }
        let high = self.config.max_active.is_some_and(|limit| {
            limit > 0
                && occupied.saturating_mul(100)
                    >= limit.saturating_mul(usize::from(self.config.high_watermark_pct.min(100)))
        });
        if high {
            CapacityPressure::High
        } else {
            CapacityPressure::Normal
        }
    }

    fn ring_mut(&mut self, priority: StartPriority) -> &mut FairRing {
        match priority {
            StartPriority::Interactive => &mut self.p0,
            StartPriority::Unattended => &mut self.p1,
        }
    }

    fn remove_entry(&mut self, key: &WorkerKey) {
        let Some(entry) = self.entries.remove(key) else {
            return;
        };
        self.ring_mut(entry.priority).remove(&entry.fair_key, key);
    }
}

/// Clamps a client-supplied queue time to the last fifteen minutes.
fn clamp_queued_since(now: Instant, queued_since: Option<Instant>) -> Instant {
    let Some(queued_since) = queued_since else {
        return now;
    };
    if queued_since >= now {
        return now;
    }
    match now.checked_sub(MAX_QUEUED_SINCE_AGE) {
        Some(earliest) if queued_since < earliest => earliest,
        _ => queued_since,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AdmissionConfig, AdmitDecision, MAX_QUEUED_SINCE_AGE, WorkerAdmissionQueue, WorkerKey,
    };
    use crate::cluster::{CapacityPressure, StartPriority};
    use std::time::{Duration, Instant};

    fn key(computer: &str) -> WorkerKey {
        WorkerKey::new(None, computer)
    }

    fn queue(max_active: Option<usize>, max_queue: usize) -> WorkerAdmissionQueue {
        let mut config = AdmissionConfig::new(max_active);
        config.max_queue = max_queue;
        WorkerAdmissionQueue::new(config)
    }

    fn interactive() -> StartPriority {
        StartPriority::Interactive
    }

    fn unattended() -> StartPriority {
        StartPriority::Unattended
    }

    #[test]
    fn no_limit_admits_every_worker_without_a_queue() {
        let now = Instant::now();
        let mut queue = queue(None, 0);
        for index in 0..32 {
            assert_eq!(
                queue.try_admit(
                    key(&format!("computer-{index}")),
                    false,
                    interactive(),
                    None,
                    None,
                    0,
                    now,
                ),
                AdmitDecision::Allow
            );
        }
        assert_eq!(queue.queue_len(), 0);
        assert_eq!(queue.in_flight_len(), 32);
        let snapshot = queue.snapshot(0, false, now);
        assert_eq!(snapshot.active, 0);
        assert_eq!(snapshot.limit, None);
        assert_eq!(snapshot.queued, 0);
        assert_eq!(snapshot.pressure, CapacityPressure::Normal);
    }

    #[test]
    fn a_full_slot_queues_then_a_reservation_claims_the_next_start() {
        let now = Instant::now();
        let mut queue = queue(Some(1), 4);
        let first = key("first");
        let second = key("second");
        assert_eq!(
            queue.try_admit(first.clone(), false, interactive(), None, None, 0, now),
            AdmitDecision::Allow
        );
        queue.finish_in_flight(&first, 1, now);
        assert_eq!(
            queue.try_admit(second.clone(), false, interactive(), None, None, 1, now,),
            AdmitDecision::Queued {
                retry_after: Duration::from_secs(2),
                pressure: CapacityPressure::Full,
            }
        );
        assert_eq!(queue.queue_len(), 1);

        // Stopping the active Worker promotes the queued one into a reserved
        // slot; the queued Space's next poll claims it atomically.
        queue.on_worker_stopped(&first, 0, now);
        assert_eq!(queue.queue_len(), 0);
        assert_eq!(queue.reserved_len(), 1);
        assert_eq!(
            queue.try_admit(second.clone(), false, interactive(), None, None, 0, now),
            AdmitDecision::Allow
        );
        assert_eq!(queue.reserved_len(), 0);
        assert_eq!(queue.in_flight_len(), 1);
        queue.finish_in_flight(&second, 1, now);
        assert_eq!(
            queue.try_admit(second, true, interactive(), None, None, 1, now),
            AdmitDecision::Allow
        );
    }

    #[test]
    fn interactive_demand_is_promoted_before_unattended_demand() {
        let now = Instant::now();
        let mut queue = queue(Some(1), 8);
        let active = key("active");
        queue.try_admit(active.clone(), false, interactive(), None, None, 0, now);
        queue.finish_in_flight(&active, 1, now);
        let unattended_worker = key("watcher");
        assert!(matches!(
            queue.try_admit(
                unattended_worker.clone(),
                false,
                unattended(),
                Some("a"),
                None,
                1,
                now,
            ),
            AdmitDecision::Queued { .. }
        ));
        let interactive_worker = key("user");
        assert!(matches!(
            queue.try_admit(
                interactive_worker.clone(),
                false,
                interactive(),
                Some("b"),
                None,
                1,
                now,
            ),
            AdmitDecision::Queued { .. }
        ));
        queue.on_worker_stopped(&active, 0, now);
        assert_eq!(
            queue.try_admit(
                interactive_worker,
                false,
                interactive(),
                Some("b"),
                None,
                0,
                now,
            ),
            AdmitDecision::Allow
        );
        // The unattended Worker still waits for the next free slot.
        assert!(matches!(
            queue.try_admit(
                unattended_worker,
                false,
                unattended(),
                Some("a"),
                None,
                1,
                now,
            ),
            AdmitDecision::Queued { .. }
        ));
    }

    #[test]
    fn a_queued_worker_can_upgrade_in_place_and_keeps_its_place() {
        let now = Instant::now();
        let mut queue = queue(Some(1), 8);
        let active = key("active");
        queue.try_admit(active.clone(), false, interactive(), None, None, 0, now);
        queue.finish_in_flight(&active, 1, now);
        let upgraded = key("upgraded");
        let later = key("later");
        queue.try_admit(
            upgraded.clone(),
            false,
            unattended(),
            Some("same"),
            None,
            1,
            now,
        );
        // Upgrading the queued request moves it to the interactive ring.
        assert!(matches!(
            queue.try_admit(
                upgraded.clone(),
                false,
                interactive(),
                Some("same"),
                None,
                1,
                now,
            ),
            AdmitDecision::Queued { .. }
        ));
        queue.try_admit(
            later.clone(),
            false,
            interactive(),
            Some("other"),
            None,
            1,
            now,
        );
        queue.on_worker_stopped(&active, 0, now);
        assert_eq!(
            queue.try_admit(upgraded, false, interactive(), Some("same"), None, 0, now),
            AdmitDecision::Allow
        );
        assert!(matches!(
            queue.try_admit(later, false, interactive(), Some("other"), None, 1, now),
            AdmitDecision::Queued { .. }
        ));
    }

    #[test]
    fn fair_keys_rotate_one_worker_at_a_time() {
        let now = Instant::now();
        let mut queue = queue(Some(2), 16);
        // Occupy both slots so the following submissions queue.
        let first = key("first");
        let second = key("second");
        queue.try_admit(
            first.clone(),
            false,
            interactive(),
            Some("owner"),
            None,
            0,
            now,
        );
        queue.finish_in_flight(&first, 1, now);
        assert_eq!(
            queue.try_admit(
                second.clone(),
                false,
                interactive(),
                Some("owner"),
                None,
                1,
                now
            ),
            AdmitDecision::Allow
        );
        queue.finish_in_flight(&second, 2, now);
        for index in 0..5 {
            assert!(matches!(
                queue.try_admit(
                    key(&format!("a{index}")),
                    false,
                    interactive(),
                    Some("a"),
                    None,
                    2,
                    now,
                ),
                AdmitDecision::Queued { .. }
            ));
        }
        assert!(matches!(
            queue.try_admit(key("b1"), false, interactive(), Some("b"), None, 2, now,),
            AdmitDecision::Queued { .. }
        ));

        // Free one slot at a time and claim whichever Worker was promoted; the
        // sequence must alternate owners while keeping each owner's order.
        let mut order = Vec::new();
        while order.len() < 6 {
            queue.on_worker_stopped(&key("none"), 1, now);
            let mut claimed = None;
            for index in 0..5 {
                let candidate = key(&format!("a{index}"));
                if queue.reserved.contains_key(&candidate) {
                    claimed = Some(candidate);
                    break;
                }
            }
            if claimed.is_none() && queue.reserved.contains_key(&key("b1")) {
                claimed = Some(key("b1"));
            }
            let claimed = claimed.expect("one reserved key");
            order.push(claimed.computer().to_owned());
            assert_eq!(
                queue.try_admit(claimed.clone(), false, interactive(), None, None, 1, now,),
                AdmitDecision::Allow
            );
            queue.finish_in_flight(&claimed, 2, now);
        }
        assert_eq!(
            order,
            vec!["a0", "b1", "a1", "a2", "a3", "a4"],
            "owners must alternate while keeping each owner's own order"
        );
    }

    #[test]
    fn duplicate_requests_are_idempotent_and_refresh_the_heartbeat() {
        let now = Instant::now();
        let mut config = AdmissionConfig::new(Some(1));
        config.max_queue = 4;
        config.heartbeat_ttl = Duration::from_secs(15);
        let mut queue = WorkerAdmissionQueue::new(config);
        let active = key("active");
        queue.try_admit(active.clone(), false, interactive(), None, None, 0, now);
        queue.finish_in_flight(&active, 1, now);
        let waiting = key("waiting");
        queue.try_admit(waiting.clone(), false, interactive(), None, None, 1, now);
        queue.try_admit(waiting.clone(), false, interactive(), None, None, 1, now);
        assert_eq!(queue.queue_len(), 1);
        let later = now + Duration::from_secs(10);
        queue.try_admit(waiting.clone(), false, interactive(), None, None, 1, later);
        let past_ttl = now + Duration::from_secs(24);
        queue.prune_expired(past_ttl);
        assert_eq!(
            queue.queue_len(),
            1,
            "the refreshed heartbeat is still live"
        );
        let past_refreshed = later + Duration::from_secs(16);
        queue.prune_expired(past_refreshed);
        assert_eq!(queue.queue_len(), 0);
    }

    #[test]
    fn expired_waiters_and_unclaimed_reservations_free_their_slots() {
        let now = Instant::now();
        let mut config = AdmissionConfig::new(Some(1));
        config.max_queue = 4;
        config.heartbeat_ttl = Duration::from_secs(15);
        config.reservation_ttl = Duration::from_secs(10);
        let mut queue = WorkerAdmissionQueue::new(config);
        let active = key("active");
        queue.try_admit(active.clone(), false, interactive(), None, None, 0, now);
        queue.finish_in_flight(&active, 1, now);
        let vanished = key("vanished");
        queue.try_admit(vanished.clone(), false, interactive(), None, None, 1, now);
        // Nobody asks again: the queued entry expires and no longer fills the queue.
        assert_eq!(
            queue
                .snapshot(1, false, now + Duration::from_secs(16))
                .queued,
            0
        );
        // A promoted reservation expires so another waiter can take the slot.
        let first = key("promoted");
        let second = key("second");
        queue.try_admit(first.clone(), false, interactive(), Some("a"), None, 1, now);
        queue.try_admit(
            second.clone(),
            false,
            interactive(),
            Some("b"),
            None,
            1,
            now,
        );
        queue.on_worker_stopped(&active, 0, now);
        assert_eq!(queue.reserved_len(), 1);
        let after_reservation = now + Duration::from_secs(11);
        queue.prune_expired(after_reservation);
        assert_eq!(queue.reserved_len(), 0);
        assert_eq!(queue.queue_len(), 1);
        // The second waiter was promoted once the first reservation expired.
        assert_eq!(
            queue.try_admit(
                second,
                false,
                interactive(),
                Some("b"),
                None,
                0,
                after_reservation,
            ),
            AdmitDecision::Allow
        );
    }

    #[test]
    fn a_full_queue_refuses_without_recording_the_request() {
        let now = Instant::now();
        let mut queue = queue(Some(1), 1);
        let active = key("active");
        queue.try_admit(active.clone(), false, interactive(), None, None, 0, now);
        queue.finish_in_flight(&active, 1, now);
        queue.try_admit(key("first"), false, interactive(), None, None, 1, now);
        assert_eq!(
            queue.try_admit(key("second"), false, interactive(), None, None, 1, now),
            AdmitDecision::QueueFull {
                pressure: CapacityPressure::Full,
            }
        );
        assert_eq!(queue.queue_len(), 1);
    }

    #[test]
    fn pressure_follows_the_limit_queue_and_cluster_state() {
        let now = Instant::now();
        let mut queue = queue(Some(10), 4);
        assert_eq!(
            queue.snapshot(7, false, now).pressure,
            CapacityPressure::Normal
        );
        assert_eq!(
            queue.snapshot(8, false, now).pressure,
            CapacityPressure::High
        );
        assert_eq!(
            queue.snapshot(10, false, now).pressure,
            CapacityPressure::Full
        );
        let snapshot = queue.snapshot(7, true, now);
        assert_eq!(snapshot.pressure, CapacityPressure::Full);
        // A queued Worker makes pressure Full even below the limit.
        queue.try_admit(key("queued"), false, interactive(), None, None, 10, now);
        assert_eq!(
            queue.snapshot(7, false, now).pressure,
            CapacityPressure::Full
        );
    }

    #[test]
    fn a_fresh_interactive_request_outranks_a_queued_unattended_worker() {
        let now = Instant::now();
        let mut queue = queue(Some(1), 4);
        let active = key("active");
        queue.try_admit(active.clone(), false, interactive(), None, None, 0, now);
        queue.finish_in_flight(&active, 1, now);
        let watcher = key("watcher");
        assert!(matches!(
            queue.try_admit(
                watcher.clone(),
                false,
                unattended(),
                Some("a"),
                None,
                1,
                now,
            ),
            AdmitDecision::Queued { .. }
        ));
        // The active Worker is observed gone before the unattended waiter is
        // promoted. A fresh interactive request must take the free slot rather
        // than wait behind the queued unattended one.
        let user = key("user");
        assert_eq!(
            queue.try_admit(user, false, interactive(), Some("b"), None, 0, now),
            AdmitDecision::Allow
        );
        assert_eq!(queue.in_flight_len(), 1);
        assert_eq!(queue.queue_len(), 1, "the unattended Worker still waits");
        assert!(matches!(
            queue.try_admit(watcher, false, unattended(), Some("a"), None, 1, now),
            AdmitDecision::Queued { .. }
        ));
    }

    #[test]
    fn a_new_interactive_request_yields_to_an_already_queued_interactive_worker() {
        let now = Instant::now();
        let mut queue = queue(Some(1), 4);
        let active = key("active");
        queue.try_admit(active.clone(), false, interactive(), None, None, 0, now);
        queue.finish_in_flight(&active, 1, now);
        let earlier = key("earlier");
        queue.try_admit(
            earlier.clone(),
            false,
            interactive(),
            Some("a"),
            None,
            1,
            now,
        );
        // The slot frees while an interactive Worker is already queued and a
        // fresh interactive request arrives. The queued Worker keeps its turn.
        let fresh = key("fresh");
        assert!(matches!(
            queue.try_admit(fresh.clone(), false, interactive(), Some("b"), None, 0, now,),
            AdmitDecision::Queued { .. }
        ));
        assert_eq!(queue.queue_len(), 1);
        assert_eq!(
            queue.try_admit(
                earlier.clone(),
                false,
                interactive(),
                Some("a"),
                None,
                0,
                now,
            ),
            AdmitDecision::Allow,
            "the earlier interactive Worker claims the reservation promotion made for it"
        );
        queue.finish_in_flight(&earlier, 1, now);
        queue.on_worker_stopped(&earlier, 0, now);
        assert_eq!(queue.reserved_len(), 1);
        assert_eq!(
            queue.try_admit(fresh, false, interactive(), Some("b"), None, 0, now),
            AdmitDecision::Allow
        );
    }

    #[test]
    fn reserved_slots_count_toward_pressure() {
        let now = Instant::now();
        let mut queue = queue(Some(1), 4);
        let active = key("active");
        let waiting = key("waiting");
        queue.try_admit(active.clone(), false, interactive(), None, None, 0, now);
        queue.finish_in_flight(&active, 1, now);
        queue.try_admit(waiting, false, interactive(), Some("a"), None, 1, now);
        queue.on_worker_stopped(&active, 0, now);
        assert_eq!(queue.reserved_len(), 1);
        let snapshot = queue.snapshot(0, false, now);
        assert_eq!(snapshot.queued, 0);
        assert_eq!(
            snapshot.pressure,
            CapacityPressure::Full,
            "the reserved slot occupies the only slot even with no observed active Worker"
        );
    }

    #[test]
    fn a_zero_limit_queues_everything() {
        let now = Instant::now();
        let mut queue = queue(Some(0), 2);
        assert_eq!(
            queue.try_admit(key("first"), false, interactive(), None, None, 0, now),
            AdmitDecision::Queued {
                retry_after: Duration::from_secs(2),
                pressure: CapacityPressure::Full,
            }
        );
        assert_eq!(
            queue.try_admit(key("second"), false, interactive(), None, None, 0, now),
            AdmitDecision::Queued {
                retry_after: Duration::from_secs(2),
                pressure: CapacityPressure::Full,
            }
        );
        assert_eq!(
            queue.try_admit(key("third"), false, interactive(), None, None, 0, now),
            AdmitDecision::QueueFull {
                pressure: CapacityPressure::Full,
            }
        );
    }

    #[test]
    fn client_queue_times_are_clamped_to_fifteen_minutes() {
        let now = Instant::now();
        let Some(earliest) = now.checked_sub(MAX_QUEUED_SINCE_AGE) else {
            return;
        };
        let Some(old_time) = now.checked_sub(Duration::from_secs(3600)) else {
            return;
        };
        let mut queue = queue(Some(1), 4);
        let active = key("active");
        queue.try_admit(active.clone(), false, interactive(), None, None, 0, now);
        queue.finish_in_flight(&active, 1, now);
        // A far-past time is clamped to the earliest accepted instant, and a
        // future time is clamped to now.
        let old = key("old");
        queue.try_admit(
            old.clone(),
            false,
            interactive(),
            Some("a"),
            Some(old_time),
            1,
            now,
        );
        let future = key("future");
        queue.try_admit(
            future.clone(),
            false,
            interactive(),
            Some("b"),
            Some(now + Duration::from_secs(60)),
            1,
            now,
        );
        let old_entry = queue.entries.get(&old).expect("old queued");
        let future_entry = queue.entries.get(&future).expect("future queued");
        assert_eq!(old_entry.queued_at, earliest);
        assert_eq!(future_entry.queued_at, now);
    }

    #[test]
    fn clearing_forgets_every_queue_and_reservation() {
        let now = Instant::now();
        let mut queue = queue(Some(1), 4);
        let active = key("active");
        queue.try_admit(active.clone(), false, interactive(), None, None, 0, now);
        queue.finish_in_flight(&active, 1, now);
        queue.try_admit(key("waiting"), false, interactive(), None, None, 1, now);
        queue.on_worker_stopped(&active, 0, now);
        assert_eq!(queue.reserved_len(), 1);
        queue.clear();
        assert_eq!(queue.queue_len(), 0);
        assert_eq!(queue.reserved_len(), 0);
        assert_eq!(queue.in_flight_len(), 0);
        assert_eq!(queue.snapshot(0, false, now).queued, 0);
    }

    mod proptest_invariants {
        use crate::cluster::StartPriority;
        use crate::cluster::admission::{AdmissionConfig, WorkerAdmissionQueue, WorkerKey};
        use proptest::prelude::*;
        use std::collections::HashSet;
        use std::time::{Duration, Instant};

        #[derive(Clone, Debug)]
        enum Step {
            Admit {
                worker: u8,
                active: bool,
                priority: bool,
                fair: u8,
                observed: u8,
                advance_ms: u16,
            },
            Finish {
                worker: u8,
                observed: u8,
                advance_ms: u16,
            },
            Stop {
                worker: u8,
                observed: u8,
                advance_ms: u16,
            },
            Snapshot {
                observed: u8,
                unschedulable: bool,
                advance_ms: u16,
            },
        }

        fn step() -> impl Strategy<Value = Step> {
            prop_oneof![
                3 => (
                    0u8..6,
                    any::<bool>(),
                    any::<bool>(),
                    0u8..3,
                    0u8..3,
                    0u16..80
                )
                    .prop_map(
                        |(worker, active, priority, fair, observed, advance_ms)| Step::Admit {
                            worker,
                            active,
                            priority,
                            fair,
                            observed,
                            advance_ms,
                        }
                    ),
                1 => (0u8..6, 0u8..3, 0u16..80).prop_map(
                    |(worker, observed, advance_ms)| Step::Finish {
                        worker,
                        observed,
                        advance_ms,
                    }
                ),
                1 => (0u8..6, 0u8..3, 0u16..80).prop_map(
                    |(worker, observed, advance_ms)| Step::Stop {
                        worker,
                        observed,
                        advance_ms,
                    }
                ),
                1 => (0u8..3, any::<bool>(), 0u16..80).prop_map(
                    |(observed, unschedulable, advance_ms)| Step::Snapshot {
                        observed,
                        unschedulable,
                        advance_ms,
                    }
                ),
            ]
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(128))]

            #[test]
            fn a_random_interleaving_keeps_the_admission_invariants(
                limit in 1usize..4,
                max_queue in 0usize..5,
                steps in proptest::collection::vec(step(), 1..60),
            ) {
                let mut config = AdmissionConfig::new(Some(limit));
                config.max_queue = max_queue;
                config.heartbeat_ttl = Duration::from_secs(15);
                config.reservation_ttl = Duration::from_secs(10);
                config.in_flight_ttl = Duration::from_secs(60);
                let mut queue = WorkerAdmissionQueue::new(config);
                let base = Instant::now();
                let mut now = base;
                for step in steps {
                    let room = limit.saturating_sub(
                        queue.in_flight_len().saturating_add(queue.reserved_len()),
                    );
                    let observed_active = match step {
                        Step::Admit {
                            worker,
                            active,
                            priority,
                            fair,
                            observed,
                            advance_ms,
                        } => {
                            now += Duration::from_millis(u64::from(advance_ms));
                            let observed_active = usize::from(observed).min(room);
                            let key = WorkerKey::new(None, &format!("worker-{worker}"));
                            let fair_key = (fair != 0).then(|| format!("fair-{fair}"));
                            queue.try_admit(
                                key,
                                active,
                                if priority {
                                    StartPriority::Interactive
                                } else {
                                    StartPriority::Unattended
                                },
                                fair_key.as_deref(),
                                None,
                                observed_active,
                                now,
                            );
                            observed_active
                        }
                        Step::Finish {
                            worker,
                            observed,
                            advance_ms,
                        } => {
                            now += Duration::from_millis(u64::from(advance_ms));
                            let observed_active = usize::from(observed).min(room);
                            let key = WorkerKey::new(None, &format!("worker-{worker}"));
                            queue.finish_in_flight(&key, observed_active, now);
                            observed_active
                        }
                        Step::Stop {
                            worker,
                            observed,
                            advance_ms,
                        } => {
                            now += Duration::from_millis(u64::from(advance_ms));
                            let observed_active = usize::from(observed).min(room);
                            let key = WorkerKey::new(None, &format!("worker-{worker}"));
                            queue.on_worker_stopped(&key, observed_active, now);
                            observed_active
                        }
                        Step::Snapshot {
                            observed,
                            unschedulable,
                            advance_ms,
                        } => {
                            now += Duration::from_millis(u64::from(advance_ms));
                            let observed_active = usize::from(observed).min(room);
                            let snapshot =
                                queue.snapshot(observed_active, unschedulable, now);
                            prop_assert_eq!(snapshot.queued, queue.queue_len());
                            prop_assert_eq!(snapshot.active, observed_active);
                            prop_assert_eq!(snapshot.limit, Some(limit));
                            if snapshot.queued > 0 || unschedulable || observed_active >= limit {
                                prop_assert_eq!(
                                    snapshot.pressure,
                                    crate::cluster::CapacityPressure::Full
                                );
                            }
                            observed_active
                        }
                    };
                    let occupied =
                        observed_active + queue.in_flight_len() + queue.reserved_len();
                    prop_assert!(
                        occupied <= limit,
                        "occupied {occupied} exceeded limit {limit} at {now:?}"
                    );
                    prop_assert!(queue.queue_len() <= max_queue);
                    let mut keys = HashSet::new();
                    prop_assert!(queue.entries.keys().all(|key| keys.insert(key.clone())));
                    prop_assert!(queue.reserved.keys().all(|key| keys.insert(key.clone())));
                    prop_assert!(queue.in_flight.keys().all(|key| keys.insert(key.clone())));
                    let queued: Vec<_> = queue.entries.keys().cloned().collect();
                    let ringed: Vec<_> = queue
                        .p0
                        .buckets
                        .values()
                        .chain(queue.p1.buckets.values())
                        .flat_map(|bucket| bucket.iter().map(|queued| queued.key.clone()))
                        .collect();
                    prop_assert_eq!(queued.len(), ringed.len());
                    prop_assert!(queued.iter().all(|key| ringed.contains(key)));
                }
            }
        }
    }
}
