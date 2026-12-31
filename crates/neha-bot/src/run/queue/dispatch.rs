//! Subagent dispatch gating: leader warmup and provider rate-limit backoff.
//!
//! Two process-local rules sit between a queued Subagent Run and its start:
//!
//! * Siblings dispatched in the same parent step and resolved to the same
//!   Provider and Model start one Leader first. The other siblings wait for
//!   the Leader's first streaming delta, an 8s timeout, or the Leader's
//!   settlement, then launch one at a time on a 600ms cadence.
//! * A Provider 429 shrinks that `(space, provider)` dispatch quota by half
//!   (at least 1, at most once per 2s) and recovers one slot every 30s after
//!   3 minutes without a 429. The state belongs to this Space's `RunQueue`,
//!   so another Space keeps its own quota.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use neha::id::Id;
use tokio::sync::{Notify, watch};

use super::*;

/// The cadence between same-batch Subagent launches after the gate opens.
pub const DEFAULT_SUBAGENT_LAUNCH_INTERVAL: Duration = Duration::from_millis(600);

/// How long a Leader may take to stream its first delta before siblings launch.
pub const DEFAULT_SUBAGENT_WARMUP_TIMEOUT: Duration = Duration::from_secs(8);

/// At most one quota shrink per this interval, to avoid jitter on a 429 burst.
pub const PROVIDER_RATE_LIMIT_SHRINK_INTERVAL: Duration = Duration::from_secs(2);

/// How long a Provider must stay free of 429s before its quota starts recovering.
pub const PROVIDER_RATE_LIMIT_RECOVERY_DELAY: Duration = Duration::from_secs(3 * 60);

/// The ladder step for Provider quota recovery after the quiet period.
pub const PROVIDER_RATE_LIMIT_RECOVERY_STEP_INTERVAL: Duration = Duration::from_secs(30);

/// The deterministic identity of one parent step's Subagent batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct SubagentBatchKey {
    parent: Id,
    bot: Id,
    step: u32,
}

/// The Provider and Model a queued Subagent resolves to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ModelKey {
    provider: String,
    model: String,
}

/// One warmup gate for a batch's same-Provider, same-Model siblings.
struct WarmupLane {
    leader: Id,
    gate_open: bool,
    deadline: Instant,
    next_launch_at: Option<Instant>,
}

#[derive(Default)]
struct BatchState {
    lanes: HashMap<ModelKey, WarmupLane>,
}

#[derive(Default)]
struct ProviderQuotaState {
    restricted: Option<usize>,
    last_shrink_at: Option<Instant>,
    last_rate_limit_at: Option<Instant>,
}

impl ProviderQuotaState {
    /// Returns the quota now, applying any recovery ladder step reached.
    fn effective_quota(&mut self, configured_cap: usize, now: Instant) -> usize {
        let cap = configured_cap.max(1);
        let Some(base) = self.restricted else {
            return cap;
        };
        let since = self
            .last_rate_limit_at
            .map_or(Duration::ZERO, |at| now.saturating_duration_since(at));
        let steps = if since < PROVIDER_RATE_LIMIT_RECOVERY_DELAY {
            0
        } else {
            let extra = since - PROVIDER_RATE_LIMIT_RECOVERY_DELAY;
            1 + (extra.as_nanos() / PROVIDER_RATE_LIMIT_RECOVERY_STEP_INTERVAL.as_nanos()) as usize
        };
        let quota = base.saturating_add(steps).min(cap);
        if quota >= cap {
            self.restricted = None;
        }
        quota
    }

    /// The next instant at which recovery raises the quota, if any.
    fn next_quota_change_at(&self, configured_cap: usize, now: Instant) -> Option<Instant> {
        let restricted = self.restricted?;
        let cap = configured_cap.max(1);
        if restricted >= cap {
            return None;
        }
        let last = self.last_rate_limit_at?;
        let recovery_start = last + PROVIDER_RATE_LIMIT_RECOVERY_DELAY;
        if now < recovery_start {
            return Some(recovery_start);
        }
        let since = now.saturating_duration_since(last);
        let extra = since.saturating_sub(PROVIDER_RATE_LIMIT_RECOVERY_DELAY);
        let steps =
            1 + (extra.as_nanos() / PROVIDER_RATE_LIMIT_RECOVERY_STEP_INTERVAL.as_nanos()) as usize;
        if restricted.saturating_add(steps) >= cap {
            return None;
        }
        Some(
            last + PROVIDER_RATE_LIMIT_RECOVERY_DELAY
                + PROVIDER_RATE_LIMIT_RECOVERY_STEP_INTERVAL
                    .saturating_mul(u32::try_from(steps).unwrap_or(u32::MAX)),
        )
    }
}

#[derive(Default)]
struct DispatchState {
    batches: HashMap<SubagentBatchKey, BatchState>,
    batches_by_run: HashMap<Id, SubagentBatchKey>,
    leader_runs: HashMap<Id, (SubagentBatchKey, ModelKey)>,
    active_providers: HashMap<Id, String>,
    provider_quotas: HashMap<String, ProviderQuotaState>,
    generation: u64,
}

/// The outcome of trying to admit one queued Subagent Run.
pub(crate) enum DispatchAttempt {
    /// The Run may start now.
    Proceed,
    /// The Run stays queued until `until` or a state change after `generation`.
    Wait {
        generation: u64,
        until: Option<Instant>,
    },
}

/// Process-local Subagent dispatch gates for one Space.
pub(crate) struct SubagentDispatch {
    state: Mutex<DispatchState>,
    notify: Notify,
    launch_interval: Mutex<Duration>,
    warmup_timeout: Mutex<Duration>,
}

impl SubagentDispatch {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(DispatchState::default()),
            notify: Notify::new(),
            launch_interval: Mutex::new(DEFAULT_SUBAGENT_LAUNCH_INTERVAL),
            warmup_timeout: Mutex::new(DEFAULT_SUBAGENT_WARMUP_TIMEOUT),
        }
    }
}

impl Default for SubagentDispatch {
    fn default() -> Self {
        Self::new()
    }
}

impl RunQueue {
    /// Remembers that one queued Subagent belongs to a parent step's batch.
    pub fn note_subagent_batch(&self, run: Id, parent: Id, bot: Id, step: u32) {
        let key = SubagentBatchKey { parent, bot, step };
        let mut state = self
            .dispatch
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.batches_by_run.insert(run, key);
        state.generation = state.generation.wrapping_add(1);
        drop(state);
        self.dispatch.notify.notify_waiters();
    }

    /// Drops a batch registration that never reached the record.
    pub fn forget_subagent_batch(&self, run: Id) {
        let mut state = self
            .dispatch
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(key) = state.batches_by_run.remove(&run) else {
            return;
        };
        if !state.batches_by_run.values().any(|mapped| *mapped == key) {
            state.batches.remove(&key);
        }
        state.generation = state.generation.wrapping_add(1);
        drop(state);
        self.dispatch.notify.notify_waiters();
    }

    /// Tries to admit one queued Subagent Run, or says when to retry.
    pub(super) fn try_begin_subagent_dispatch(
        &self,
        run: Id,
        provider: &str,
        model: &str,
        configured_cap: usize,
    ) -> DispatchAttempt {
        let now = self.clock.monotonic_now();
        let launch_interval = *self
            .dispatch
            .launch_interval
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let warmup_timeout = *self
            .dispatch
            .warmup_timeout
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (attempt, notify) = {
            let mut state = self
                .dispatch
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Self::try_begin_locked(
                &mut state,
                run,
                provider,
                model,
                configured_cap,
                now,
                launch_interval,
                warmup_timeout,
            )
        };
        if notify {
            self.dispatch.notify.notify_waiters();
        }
        attempt
    }

    #[allow(clippy::too_many_arguments)]
    fn try_begin_locked(
        state: &mut DispatchState,
        run: Id,
        provider: &str,
        model: &str,
        configured_cap: usize,
        now: Instant,
        launch_interval: Duration,
        warmup_timeout: Duration,
    ) -> (DispatchAttempt, bool) {
        if state
            .active_providers
            .get(&run)
            .is_some_and(|active| active == provider)
        {
            return (DispatchAttempt::Proceed, false);
        }
        let provider_key = provider.to_owned();
        let model_key = ModelKey {
            provider: provider_key.clone(),
            model: model.to_owned(),
        };
        let batch_key = state.batches_by_run.get(&run).copied();
        let mut notify = false;
        if let Some(batch_key) = batch_key {
            let mut open_gate = false;
            if let Some(batch) = state.batches.get(&batch_key)
                && let Some(lane) = batch.lanes.get(&model_key)
                && !lane.gate_open
                && now >= lane.deadline
            {
                open_gate = true;
            }
            if open_gate {
                if let Some(batch) = state.batches.get_mut(&batch_key)
                    && let Some(lane) = batch.lanes.get_mut(&model_key)
                {
                    lane.gate_open = true;
                    lane.next_launch_at = Some(now);
                }
                state.generation = state.generation.wrapping_add(1);
                notify = true;
            }
            if let Some(batch) = state.batches.get(&batch_key)
                && let Some(lane) = batch.lanes.get(&model_key)
                && lane.leader != run
            {
                if !lane.gate_open {
                    return (
                        DispatchAttempt::Wait {
                            generation: state.generation,
                            until: Some(lane.deadline),
                        },
                        notify,
                    );
                }
                if let Some(next) = lane.next_launch_at
                    && now < next
                {
                    return (
                        DispatchAttempt::Wait {
                            generation: state.generation,
                            until: Some(next),
                        },
                        notify,
                    );
                }
            }
        }
        let cap = configured_cap.max(1);
        let active = state
            .active_providers
            .values()
            .filter(|active| *active == &provider_key)
            .count();
        let quota = state
            .provider_quotas
            .entry(provider_key.clone())
            .or_default()
            .effective_quota(cap, now);
        if active >= quota {
            let until = state
                .provider_quotas
                .get(&provider_key)
                .and_then(|quota| quota.next_quota_change_at(cap, now));
            return (
                DispatchAttempt::Wait {
                    generation: state.generation,
                    until,
                },
                notify,
            );
        }
        let mut created_leader = false;
        if let Some(batch_key) = batch_key {
            let batch = state.batches.entry(batch_key).or_default();
            match batch.lanes.get_mut(&model_key) {
                None => {
                    batch.lanes.insert(
                        model_key.clone(),
                        WarmupLane {
                            leader: run,
                            gate_open: false,
                            deadline: now + warmup_timeout,
                            next_launch_at: None,
                        },
                    );
                    created_leader = true;
                }
                Some(lane) if lane.leader == run => {}
                Some(lane) => {
                    lane.next_launch_at = Some(now + launch_interval);
                }
            }
        }
        if created_leader && let Some(batch_key) = batch_key {
            state.leader_runs.insert(run, (batch_key, model_key));
        }
        state.active_providers.insert(run, provider_key);
        state.generation = state.generation.wrapping_add(1);
        (DispatchAttempt::Proceed, notify)
    }

    /// Waits until the dispatch state changes, the deadline arrives, or the
    /// Space stops. Returns `false` when the Space is stopping.
    pub(super) async fn wait_subagent_dispatch(
        &self,
        stop: &mut watch::Receiver<bool>,
        generation: u64,
        until: Option<Instant>,
    ) -> bool {
        loop {
            if *stop.borrow() {
                return false;
            }
            let notified = self.dispatch.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.dispatch_generation() != generation {
                return true;
            }
            match until {
                Some(at) => {
                    let sleep = self.clock.sleep_until_monotonic(at);
                    tokio::select! {
                        biased;
                        changed = stop.changed() => {
                            if changed.is_err() || *stop.borrow() {
                                return false;
                            }
                        }
                        _ = notified => return true,
                        _ = sleep => return true,
                    }
                }
                None => {
                    tokio::select! {
                        biased;
                        changed = stop.changed() => {
                            if changed.is_err() || *stop.borrow() {
                                return false;
                            }
                        }
                        _ = notified => return true,
                    }
                }
            }
        }
    }

    fn dispatch_generation(&self) -> u64 {
        self.dispatch
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .generation
    }

    /// Opens the batch gate when a Leader streams its first visible delta.
    pub fn note_subagent_first_delta(&self, run: Id) {
        let now = self.clock.monotonic_now();
        let mut state = self
            .dispatch
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((batch_key, model_key)) = state.leader_runs.get(&run).cloned() else {
            return;
        };
        let mut changed = false;
        if let Some(batch) = state.batches.get_mut(&batch_key)
            && let Some(lane) = batch.lanes.get_mut(&model_key)
            && lane.leader == run
            && !lane.gate_open
        {
            lane.gate_open = true;
            lane.next_launch_at = Some(now);
            changed = true;
        }
        if changed {
            state.generation = state.generation.wrapping_add(1);
        }
        drop(state);
        if changed {
            self.dispatch.notify.notify_waiters();
        }
    }

    /// Releases a Subagent's dispatch slot and opens its Leader gate when it
    /// settles, fails, or is cancelled.
    pub fn note_subagent_settled(&self, run: Id) {
        self.settle_subagent_dispatch(run, true);
    }

    /// Opens a paused Subagent's Leader gate while keeping its Provider slot
    /// counted: a Run waiting on a User answer is still in flight.
    pub fn note_subagent_paused(&self, run: Id) {
        self.settle_subagent_dispatch(run, false);
    }

    fn settle_subagent_dispatch(&self, run: Id, release_provider: bool) {
        let now = self.clock.monotonic_now();
        let mut state = self
            .dispatch
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut changed = false;
        if let Some((batch_key, model_key)) = state.leader_runs.remove(&run) {
            if let Some(batch) = state.batches.get_mut(&batch_key)
                && let Some(lane) = batch.lanes.get_mut(&model_key)
                && lane.leader == run
                && !lane.gate_open
            {
                lane.gate_open = true;
                lane.next_launch_at = Some(now);
            }
            changed = true;
        }
        if release_provider && state.active_providers.remove(&run).is_some() {
            changed = true;
        }
        if let Some(batch_key) = state.batches_by_run.remove(&run) {
            changed = true;
            if !state
                .batches_by_run
                .values()
                .any(|mapped| *mapped == batch_key)
            {
                state.batches.remove(&batch_key);
            }
        }
        if changed {
            state.generation = state.generation.wrapping_add(1);
        }
        drop(state);
        if changed {
            self.dispatch.notify.notify_waiters();
        }
    }

    /// Counts a running Subagent against its Provider's dispatch quota.
    pub(crate) fn track_subagent_provider(&self, run: Id, provider: &str) {
        let mut state = self
            .dispatch
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state
            .active_providers
            .get(&run)
            .is_some_and(|active| active == provider)
        {
            return;
        }
        state.active_providers.insert(run, provider.to_owned());
        state.generation = state.generation.wrapping_add(1);
    }

    /// Shrinks one Provider's dispatch quota after a 429 (at most once per 2s).
    pub fn note_provider_rate_limit(&self, provider: &str, configured_cap: usize) {
        let now = self.clock.monotonic_now();
        let cap = configured_cap.max(1);
        let mut state = self
            .dispatch
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = state
            .provider_quotas
            .entry(provider.to_owned())
            .or_default();
        let current = entry.effective_quota(cap, now);
        let can_shrink = entry.last_shrink_at.is_none_or(|at| {
            now.saturating_duration_since(at) >= PROVIDER_RATE_LIMIT_SHRINK_INTERVAL
        });
        entry.last_rate_limit_at = Some(now);
        let mut changed = false;
        if can_shrink {
            let next = (current / 2).max(1).min(cap);
            entry.last_shrink_at = Some(now);
            let restricted = (next < cap).then_some(next);
            if entry.restricted != restricted {
                entry.restricted = restricted;
                changed = true;
            }
        }
        if changed {
            state.generation = state.generation.wrapping_add(1);
        }
        drop(state);
        if changed {
            self.dispatch.notify.notify_waiters();
        }
    }

    /// Overrides the Subagent launch cadence on this queue.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_subagent_launch_interval_for_test(&self, interval: Duration) {
        *self
            .dispatch
            .launch_interval
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = interval;
    }

    /// Overrides the Leader warmup timeout on this queue.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_subagent_warmup_timeout_for_test(&self, timeout: Duration) {
        *self
            .dispatch
            .warmup_timeout
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = timeout;
    }

    /// Sets one Provider's restricted quota directly for a throttle test.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_subagent_provider_quota_for_test(&self, provider: &str, quota: usize) {
        let now = self.clock.monotonic_now();
        let mut state = self
            .dispatch
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = state
            .provider_quotas
            .entry(provider.to_owned())
            .or_default();
        entry.restricted = Some(quota.max(1));
        entry.last_rate_limit_at = Some(now);
        entry.last_shrink_at = Some(now);
        state.generation = state.generation.wrapping_add(1);
        drop(state);
        self.dispatch.notify.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::clock::Clock;
    use neha_record::clock::ManualClock;
    use std::sync::Arc;

    fn queue_with_clock() -> (Arc<ManualClock>, RunQueue) {
        let clock = Arc::new(ManualClock::default());
        let queue = RunQueue::with_clock(clock.clone());
        (clock, queue)
    }

    fn is_proceed(attempt: DispatchAttempt) -> bool {
        matches!(attempt, DispatchAttempt::Proceed)
    }

    fn wait_until(attempt: DispatchAttempt) -> Option<Instant> {
        match attempt {
            DispatchAttempt::Proceed => None,
            DispatchAttempt::Wait { until, .. } => until,
        }
    }

    fn provider_quota(queue: &RunQueue, provider: &str, cap: usize) -> usize {
        let now = queue.clock.monotonic_now();
        let mut state = queue
            .dispatch
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .provider_quotas
            .entry(provider.to_owned())
            .or_default()
            .effective_quota(cap, now)
    }

    #[test]
    fn a_single_subagent_launches_without_waiting() {
        let (_clock, queue) = queue_with_clock();
        let parent = Id::new();
        let bot = Id::new();
        let run = Id::new();
        queue.note_subagent_batch(run, parent, bot, 1);
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            run,
            "provider-a",
            "model-a",
            4
        )));
    }

    #[test]
    fn same_batch_followers_wait_for_the_leader_delta_and_launch_on_the_cadence() {
        let (clock, queue) = queue_with_clock();
        let (parent, bot) = (Id::new(), Id::new());
        let (leader, first, second) = (Id::new(), Id::new(), Id::new());
        for run in [leader, first, second] {
            queue.note_subagent_batch(run, parent, bot, 1);
        }
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            leader,
            "provider-a",
            "model-a",
            4
        )));
        let waiting = queue.try_begin_subagent_dispatch(first, "provider-a", "model-a", 4);
        assert!(
            wait_until(waiting).is_some(),
            "a follower waits for the gate"
        );
        assert!(matches!(
            queue.try_begin_subagent_dispatch(second, "provider-a", "model-a", 4),
            DispatchAttempt::Wait { .. }
        ));

        queue.note_subagent_first_delta(leader);
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(first, "provider-a", "model-a", 4)),
            "the first follower launches as soon as the gate opens"
        );
        assert!(matches!(
            queue.try_begin_subagent_dispatch(second, "provider-a", "model-a", 4),
            DispatchAttempt::Wait { .. }
        ));
        clock.advance(DEFAULT_SUBAGENT_LAUNCH_INTERVAL - Duration::from_millis(1));
        assert!(
            matches!(
                queue.try_begin_subagent_dispatch(second, "provider-a", "model-a", 4),
                DispatchAttempt::Wait { .. }
            ),
            "the next sibling waits out the 600ms cadence"
        );
        clock.advance(Duration::from_millis(1));
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            second,
            "provider-a",
            "model-a",
            4
        )));
    }

    #[test]
    fn different_model_or_batch_subagents_do_not_wait_for_the_leader() {
        let (_clock, queue) = queue_with_clock();
        let (parent, bot) = (Id::new(), Id::new());
        let (leader, other_model, other_step) = (Id::new(), Id::new(), Id::new());
        queue.note_subagent_batch(leader, parent, bot, 1);
        queue.note_subagent_batch(other_model, parent, bot, 1);
        queue.note_subagent_batch(other_step, parent, bot, 2);
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            leader,
            "provider-a",
            "model-a",
            4
        )));
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(other_model, "provider-a", "model-b", 4)),
            "a different Model starts as its own Leader"
        );
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(other_step, "provider-a", "model-a", 4)),
            "a different step starts as its own Leader"
        );
    }

    #[test]
    fn a_leader_without_a_first_delta_opens_the_gate_after_eight_seconds() {
        let (clock, queue) = queue_with_clock();
        let (parent, bot) = (Id::new(), Id::new());
        let (leader, follower) = (Id::new(), Id::new());
        queue.note_subagent_batch(leader, parent, bot, 1);
        queue.note_subagent_batch(follower, parent, bot, 1);
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            leader,
            "provider-a",
            "model-a",
            4
        )));
        let wait = queue.try_begin_subagent_dispatch(follower, "provider-a", "model-a", 4);
        let deadline = wait_until(wait).expect("the follower waits for the timeout");
        assert_eq!(
            deadline.saturating_duration_since(clock.monotonic_now()),
            DEFAULT_SUBAGENT_WARMUP_TIMEOUT
        );
        clock.advance(DEFAULT_SUBAGENT_WARMUP_TIMEOUT - Duration::from_millis(1));
        assert!(matches!(
            queue.try_begin_subagent_dispatch(follower, "provider-a", "model-a", 4),
            DispatchAttempt::Wait { .. }
        ));
        clock.advance(Duration::from_millis(1));
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            follower,
            "provider-a",
            "model-a",
            4
        )));
    }

    #[test]
    fn leader_failure_or_cancellation_opens_the_gate_immediately() {
        let (_clock, queue) = queue_with_clock();
        let (parent, bot) = (Id::new(), Id::new());
        let (leader, follower) = (Id::new(), Id::new());
        queue.note_subagent_batch(leader, parent, bot, 1);
        queue.note_subagent_batch(follower, parent, bot, 1);
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            leader,
            "provider-a",
            "model-a",
            4
        )));
        assert!(matches!(
            queue.try_begin_subagent_dispatch(follower, "provider-a", "model-a", 4),
            DispatchAttempt::Wait { .. }
        ));
        queue.note_subagent_settled(leader);
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(follower, "provider-a", "model-a", 4)),
            "a settled Leader releases the follower without waiting for the 8s timeout"
        );
    }

    #[tokio::test]
    async fn a_waiting_follower_wakes_on_the_leader_delta() {
        let (_clock, queue) = queue_with_clock();
        let (parent, bot) = (Id::new(), Id::new());
        let (leader, follower) = (Id::new(), Id::new());
        queue.note_subagent_batch(leader, parent, bot, 1);
        queue.note_subagent_batch(follower, parent, bot, 1);
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            leader,
            "provider-a",
            "model-a",
            4
        )));
        let DispatchAttempt::Wait { generation, until } =
            queue.try_begin_subagent_dispatch(follower, "provider-a", "model-a", 4)
        else {
            panic!("the follower must wait");
        };
        let queue = Arc::new(queue);
        let waiting_queue = Arc::clone(&queue);
        let mut stop = queue.stop_changes();
        let task = tokio::spawn(async move {
            waiting_queue
                .wait_subagent_dispatch(&mut stop, generation, until)
                .await
        });
        tokio::task::yield_now().await;
        queue.note_subagent_first_delta(leader);
        let released = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("the delta wakes the waiting follower")
            .expect("the waiter does not panic");
        assert!(released);
    }

    #[tokio::test]
    async fn a_waiting_follower_stops_with_the_space() {
        let (_clock, queue) = queue_with_clock();
        let (parent, bot) = (Id::new(), Id::new());
        let (leader, follower) = (Id::new(), Id::new());
        queue.note_subagent_batch(leader, parent, bot, 1);
        queue.note_subagent_batch(follower, parent, bot, 1);
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            leader,
            "provider-a",
            "model-a",
            4
        )));
        let DispatchAttempt::Wait { generation, until } =
            queue.try_begin_subagent_dispatch(follower, "provider-a", "model-a", 4)
        else {
            panic!("the follower must wait");
        };
        let queue = Arc::new(queue);
        let waiting_queue = Arc::clone(&queue);
        let mut stop = queue.stop_changes();
        let task = tokio::spawn(async move {
            waiting_queue
                .wait_subagent_dispatch(&mut stop, generation, until)
                .await
        });
        queue.stop();
        let released = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("stopping the Space wakes the waiting follower")
            .expect("the waiter does not panic");
        assert!(
            !released,
            "a stopped Space ends the wait instead of dispatching"
        );
    }

    #[tokio::test]
    async fn a_waiting_follower_wakes_on_the_warmup_timeout() {
        let (clock, queue) = queue_with_clock();
        let (parent, bot) = (Id::new(), Id::new());
        let (leader, follower) = (Id::new(), Id::new());
        queue.note_subagent_batch(leader, parent, bot, 1);
        queue.note_subagent_batch(follower, parent, bot, 1);
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            leader,
            "provider-a",
            "model-a",
            4
        )));
        let DispatchAttempt::Wait { generation, until } =
            queue.try_begin_subagent_dispatch(follower, "provider-a", "model-a", 4)
        else {
            panic!("the follower must wait");
        };
        let queue = Arc::new(queue);
        let waiting_queue = Arc::clone(&queue);
        let mut stop = queue.stop_changes();
        let task = tokio::spawn(async move {
            waiting_queue
                .wait_subagent_dispatch(&mut stop, generation, until)
                .await
        });
        clock.advance(DEFAULT_SUBAGENT_WARMUP_TIMEOUT);
        let released = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("the timeout wakes the waiting follower")
            .expect("the waiter does not panic");
        assert!(released);
    }

    #[test]
    fn a_rate_limit_halves_the_provider_quota_at_most_once_per_two_seconds() {
        let (clock, queue) = queue_with_clock();
        queue.note_provider_rate_limit("provider-a", 8);
        assert_eq!(provider_quota(&queue, "provider-a", 8), 4);
        clock.advance(Duration::from_secs(1));
        queue.note_provider_rate_limit("provider-a", 8);
        assert_eq!(
            provider_quota(&queue, "provider-a", 8),
            4,
            "a second 429 inside 2s does not shrink again"
        );
        clock.advance(Duration::from_secs(1));
        queue.note_provider_rate_limit("provider-a", 8);
        assert_eq!(provider_quota(&queue, "provider-a", 8), 2);
        queue.note_provider_rate_limit("provider-a", 8);
        assert_eq!(
            provider_quota(&queue, "provider-a", 8),
            2,
            "the anti-jitter window also covers a 429 right after a shrink"
        );
    }

    #[test]
    fn a_provider_quota_recovers_one_step_every_thirty_seconds_after_three_minutes() {
        let (clock, queue) = queue_with_clock();
        queue.note_provider_rate_limit("provider-a", 8);
        clock.advance(PROVIDER_RATE_LIMIT_SHRINK_INTERVAL);
        queue.note_provider_rate_limit("provider-a", 8);
        assert_eq!(provider_quota(&queue, "provider-a", 8), 2);
        clock.advance(PROVIDER_RATE_LIMIT_RECOVERY_DELAY - Duration::from_secs(1));
        assert_eq!(provider_quota(&queue, "provider-a", 8), 2);
        clock.advance(Duration::from_secs(1));
        assert_eq!(provider_quota(&queue, "provider-a", 8), 3);
        clock.advance(PROVIDER_RATE_LIMIT_RECOVERY_STEP_INTERVAL - Duration::from_secs(1));
        assert_eq!(provider_quota(&queue, "provider-a", 8), 3);
        clock.advance(Duration::from_secs(1));
        assert_eq!(provider_quota(&queue, "provider-a", 8), 4);
        clock.advance(PROVIDER_RATE_LIMIT_RECOVERY_STEP_INTERVAL * 4);
        assert_eq!(provider_quota(&queue, "provider-a", 8), 8);
    }

    #[test]
    fn provider_quota_shrink_is_isolated_by_space_and_provider() {
        let (_clock_a, queue_a) = queue_with_clock();
        let (_clock_b, queue_b) = queue_with_clock();
        queue_a.note_provider_rate_limit("provider-a", 8);
        assert_eq!(provider_quota(&queue_a, "provider-a", 8), 4);
        assert_eq!(
            provider_quota(&queue_a, "provider-b", 8),
            8,
            "another Provider in the same Space keeps its quota"
        );
        assert_eq!(
            provider_quota(&queue_b, "provider-a", 8),
            8,
            "another Space keeps its own quota"
        );
    }

    #[test]
    fn the_shrunk_quota_throttles_dispatch_without_touching_in_flight_runs() {
        let (clock, queue) = queue_with_clock();
        let runs: Vec<Id> = (0..5).map(|_| Id::new()).collect();
        queue.note_provider_rate_limit("provider-a", 4);
        for run in &runs[..2] {
            assert!(
                is_proceed(queue.try_begin_subagent_dispatch(*run, "provider-a", "model-a", 4)),
                "in-flight work already admitted before the 429 keeps its slot"
            );
        }
        let blocked = queue.try_begin_subagent_dispatch(runs[2], "provider-a", "model-a", 4);
        assert!(
            matches!(blocked, DispatchAttempt::Wait { .. }),
            "a new dispatch waits for the halved quota of 2"
        );
        queue.note_subagent_settled(runs[0]);
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(runs[2], "provider-a", "model-a", 4)),
            "releasing one slot admits the queued dispatch"
        );
        clock.advance(PROVIDER_RATE_LIMIT_RECOVERY_DELAY);
        assert_eq!(provider_quota(&queue, "provider-a", 4), 3);
    }
}
