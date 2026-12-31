//! Subagent dispatch gating: leader warmup and provider rate-limit backoff.
//!
//! Two process-local rules sit between a queued Subagent Run and its start:
//!
//! * Siblings dispatched in the same parent step and resolved to the same
//!   Provider and Model start one Leader first. The other siblings wait for
//!   the Leader's first streaming content delta (text, thinking, or tool
//!   call), an 8s timeout, or the Leader's settlement, then launch one at a
//!   time on a 600ms cadence.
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

/// One running Subagent's owning Bot and Provider, for Space-wide quota
/// accounting and Bot retirement cleanup.
struct ActiveSubagentProvider {
    bot: Id,
    provider: String,
}

#[derive(Default)]
struct DispatchState {
    batches: HashMap<SubagentBatchKey, BatchState>,
    batches_by_run: HashMap<Id, SubagentBatchKey>,
    leader_runs: HashMap<Id, (SubagentBatchKey, ModelKey)>,
    active_providers: HashMap<Id, ActiveSubagentProvider>,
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
        bot: Id,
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
                bot,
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
        bot: Id,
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
            .is_some_and(|active| active.bot == bot && active.provider == provider)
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
        // A Provider quota is a throttle only while a 429 has shrunk it below
        // the configured per-Bot limit. With no restriction the pump's
        // existing per-Bot `max_concurrent_subagents` gate is authoritative;
        // do not create a quota entry for a Provider that never rate-limited.
        let cap = configured_cap.max(1);
        let mut restricted_quota = None;
        let mut recovered = false;
        if let Some(entry) = state.provider_quotas.get_mut(&provider_key) {
            if entry.restricted.is_some() {
                let quota = entry.effective_quota(cap, now);
                if entry.restricted.is_none() {
                    recovered = true;
                } else {
                    restricted_quota = Some(quota);
                }
            } else {
                recovered = true;
            }
        }
        if recovered {
            state.provider_quotas.remove(&provider_key);
        }
        if let Some(quota) = restricted_quota {
            let active = state
                .active_providers
                .values()
                .filter(|active| active.provider == provider_key)
                .count();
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
        state.active_providers.insert(
            run,
            ActiveSubagentProvider {
                bot,
                provider: provider_key,
            },
        );
        state.generation = state.generation.wrapping_add(1);
        (DispatchAttempt::Proceed, notify)
    }

    /// Waits until the dispatch state changes, the Run is cancelled, the
    /// deadline arrives, or the Space stops or begins draining. Returns `false`
    /// when the Space is stopping or draining.
    pub(super) async fn wait_subagent_dispatch(
        &self,
        stop: &mut watch::Receiver<bool>,
        cancel: &mut RunCancel,
        generation: u64,
        until: Option<Instant>,
    ) -> bool {
        let mut drain = self.drain.subscribe();
        loop {
            if *stop.borrow() || *drain.borrow() {
                return false;
            }
            if cancel.is_cancelled() {
                return true;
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
                        changed = drain.changed() => {
                            if changed.is_err() || *drain.borrow() {
                                return false;
                            }
                        }
                        () = cancel.cancelled() => return true,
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
                        changed = drain.changed() => {
                            if changed.is_err() || *drain.borrow() {
                                return false;
                            }
                        }
                        () = cancel.cancelled() => return true,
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
    /// settles, waits, fails, or is cancelled.
    pub fn note_subagent_settled(&self, run: Id) {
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
        if state.active_providers.remove(&run).is_some() {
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

    /// Releases dispatch state for a Run that was admitted but never started
    /// (`begin_work` refused, `AtLimit`, or a retryable start failure).
    ///
    /// The Run stays `Queued`, so its batch registration must survive: the
    /// next wake must still group it with its siblings. A Leader whose gate
    /// never opened gives up its lane so the next candidate, or this Run on
    /// retry, competes for Leader again.
    pub fn release_unstarted_subagent_dispatch(&self, run: Id) {
        let mut state = self
            .dispatch
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut changed = false;
        if let Some((batch_key, model_key)) = state.leader_runs.remove(&run) {
            let mut remove_lane = false;
            if let Some(batch) = state.batches.get(&batch_key)
                && let Some(lane) = batch.lanes.get(&model_key)
                && lane.leader == run
                && !lane.gate_open
            {
                remove_lane = true;
            }
            if remove_lane {
                let mut remove_batch = false;
                if let Some(batch) = state.batches.get_mut(&batch_key) {
                    batch.lanes.remove(&model_key);
                    remove_batch = batch.lanes.is_empty();
                }
                if remove_batch {
                    state.batches.remove(&batch_key);
                }
            }
            changed = true;
        }
        if state.active_providers.remove(&run).is_some() {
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

    /// Removes all dispatch state owned by a retired Bot and wakes surviving
    /// Bots waiting on any shared Provider quota.
    pub(super) fn retire_bot_dispatch(&self, bot: Id) {
        let mut state = self
            .dispatch
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut changed = false;
        let batches_before = state.batches.len();
        state.batches.retain(|key, _| key.bot != bot);
        changed |= state.batches.len() != batches_before;
        let by_run_before = state.batches_by_run.len();
        state.batches_by_run.retain(|_, key| key.bot != bot);
        changed |= state.batches_by_run.len() != by_run_before;
        let leaders_before = state.leader_runs.len();
        state.leader_runs.retain(|_, (key, _)| key.bot != bot);
        changed |= state.leader_runs.len() != leaders_before;
        let active_before = state.active_providers.len();
        state.active_providers.retain(|_, active| active.bot != bot);
        changed |= state.active_providers.len() != active_before;
        if changed {
            state.generation = state.generation.wrapping_add(1);
        }
        drop(state);
        if changed {
            self.dispatch.notify.notify_waiters();
        }
    }

    /// Counts a running Subagent against its Provider's dispatch quota.
    pub(crate) fn track_subagent_provider(&self, bot: Id, run: Id, provider: &str) {
        let mut state = self
            .dispatch
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state
            .active_providers
            .get(&run)
            .is_some_and(|active| active.bot == bot && active.provider == provider)
        {
            return;
        }
        state.active_providers.insert(
            run,
            ActiveSubagentProvider {
                bot,
                provider: provider.to_owned(),
            },
        );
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
        let mut changed = false;
        let mut remove_entry = false;
        {
            let entry = state
                .provider_quotas
                .entry(provider.to_owned())
                .or_default();
            let current = entry.effective_quota(cap, now);
            let can_shrink = entry.last_shrink_at.is_none_or(|at| {
                now.saturating_duration_since(at) >= PROVIDER_RATE_LIMIT_SHRINK_INTERVAL
            });
            entry.last_rate_limit_at = Some(now);
            if can_shrink {
                let next = (current / 2).max(1).min(cap);
                entry.last_shrink_at = Some(now);
                let restricted = (next < cap).then_some(next);
                if entry.restricted != restricted {
                    entry.restricted = restricted;
                    changed = true;
                }
            }
            if entry.restricted.is_none() {
                remove_entry = true;
            }
        }
        if remove_entry {
            state.provider_quotas.remove(provider);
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

    /// Returns the active restricted quota for a Provider, if one is in force.
    #[cfg(any(test, feature = "test-support"))]
    pub fn subagent_provider_quota_for_test(
        &self,
        provider: &str,
        configured_cap: usize,
    ) -> Option<usize> {
        let now = self.clock.monotonic_now();
        let cap = configured_cap.max(1);
        let mut state = self
            .dispatch
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut recovered = false;
        let quota = if let Some(entry) = state.provider_quotas.get_mut(provider) {
            if entry.restricted.is_some() {
                let quota = entry.effective_quota(cap, now);
                if entry.restricted.is_none() {
                    recovered = true;
                }
                Some(quota)
            } else {
                recovered = true;
                None
            }
        } else {
            None
        };
        if recovered {
            state.provider_quotas.remove(provider);
        }
        quota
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
            bot,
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
            bot,
            leader,
            "provider-a",
            "model-a",
            4
        )));
        let waiting = queue.try_begin_subagent_dispatch(bot, first, "provider-a", "model-a", 4);
        assert!(
            wait_until(waiting).is_some(),
            "a follower waits for the gate"
        );
        assert!(matches!(
            queue.try_begin_subagent_dispatch(bot, second, "provider-a", "model-a", 4),
            DispatchAttempt::Wait { .. }
        ));

        queue.note_subagent_first_delta(leader);
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(bot, first, "provider-a", "model-a", 4)),
            "the first follower launches as soon as the gate opens"
        );
        assert!(matches!(
            queue.try_begin_subagent_dispatch(bot, second, "provider-a", "model-a", 4),
            DispatchAttempt::Wait { .. }
        ));
        clock.advance(DEFAULT_SUBAGENT_LAUNCH_INTERVAL - Duration::from_millis(1));
        assert!(
            matches!(
                queue.try_begin_subagent_dispatch(bot, second, "provider-a", "model-a", 4),
                DispatchAttempt::Wait { .. }
            ),
            "the next sibling waits out the 600ms cadence"
        );
        clock.advance(Duration::from_millis(1));
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            bot,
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
            bot,
            leader,
            "provider-a",
            "model-a",
            4
        )));
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(
                bot,
                other_model,
                "provider-a",
                "model-b",
                4
            )),
            "a different Model starts as its own Leader"
        );
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(
                bot,
                other_step,
                "provider-a",
                "model-a",
                4
            )),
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
            bot,
            leader,
            "provider-a",
            "model-a",
            4
        )));
        let wait = queue.try_begin_subagent_dispatch(bot, follower, "provider-a", "model-a", 4);
        let deadline = wait_until(wait).expect("the follower waits for the timeout");
        assert_eq!(
            deadline.saturating_duration_since(clock.monotonic_now()),
            DEFAULT_SUBAGENT_WARMUP_TIMEOUT
        );
        clock.advance(DEFAULT_SUBAGENT_WARMUP_TIMEOUT - Duration::from_millis(1));
        assert!(matches!(
            queue.try_begin_subagent_dispatch(bot, follower, "provider-a", "model-a", 4),
            DispatchAttempt::Wait { .. }
        ));
        clock.advance(Duration::from_millis(1));
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            bot,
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
            bot,
            leader,
            "provider-a",
            "model-a",
            4
        )));
        assert!(matches!(
            queue.try_begin_subagent_dispatch(bot, follower, "provider-a", "model-a", 4),
            DispatchAttempt::Wait { .. }
        ));
        queue.note_subagent_settled(leader);
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(
                bot,
                follower,
                "provider-a",
                "model-a",
                4
            )),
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
            bot,
            leader,
            "provider-a",
            "model-a",
            4
        )));
        let DispatchAttempt::Wait { generation, until } =
            queue.try_begin_subagent_dispatch(bot, follower, "provider-a", "model-a", 4)
        else {
            panic!("the follower must wait");
        };
        let queue = Arc::new(queue);
        let waiting_queue = Arc::clone(&queue);
        let mut stop = queue.stop_changes();
        let task = tokio::spawn(async move {
            let (_hold, mut cancel) = waiting_queue.hold_cancel(follower);
            waiting_queue
                .wait_subagent_dispatch(&mut stop, &mut cancel, generation, until)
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
            bot,
            leader,
            "provider-a",
            "model-a",
            4
        )));
        let DispatchAttempt::Wait { generation, until } =
            queue.try_begin_subagent_dispatch(bot, follower, "provider-a", "model-a", 4)
        else {
            panic!("the follower must wait");
        };
        let queue = Arc::new(queue);
        let waiting_queue = Arc::clone(&queue);
        let mut stop = queue.stop_changes();
        let task = tokio::spawn(async move {
            let (_hold, mut cancel) = waiting_queue.hold_cancel(follower);
            waiting_queue
                .wait_subagent_dispatch(&mut stop, &mut cancel, generation, until)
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
            bot,
            leader,
            "provider-a",
            "model-a",
            4
        )));
        let DispatchAttempt::Wait { generation, until } =
            queue.try_begin_subagent_dispatch(bot, follower, "provider-a", "model-a", 4)
        else {
            panic!("the follower must wait");
        };
        let queue = Arc::new(queue);
        let waiting_queue = Arc::clone(&queue);
        let mut stop = queue.stop_changes();
        let task = tokio::spawn(async move {
            let (_hold, mut cancel) = waiting_queue.hold_cancel(follower);
            waiting_queue
                .wait_subagent_dispatch(&mut stop, &mut cancel, generation, until)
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
        let bot = Id::new();
        let runs: Vec<Id> = (0..5).map(|_| Id::new()).collect();
        queue.note_provider_rate_limit("provider-a", 4);
        for run in &runs[..2] {
            assert!(
                is_proceed(queue.try_begin_subagent_dispatch(
                    bot,
                    *run,
                    "provider-a",
                    "model-a",
                    4
                )),
                "in-flight work already admitted before the 429 keeps its slot"
            );
        }
        let blocked = queue.try_begin_subagent_dispatch(bot, runs[2], "provider-a", "model-a", 4);
        assert!(
            matches!(blocked, DispatchAttempt::Wait { .. }),
            "a new dispatch waits for the halved quota of 2"
        );
        queue.note_subagent_settled(runs[0]);
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(bot, runs[2], "provider-a", "model-a", 4)),
            "releasing one slot admits the queued dispatch"
        );
        clock.advance(PROVIDER_RATE_LIMIT_RECOVERY_DELAY);
        assert_eq!(provider_quota(&queue, "provider-a", 4), 3);
    }

    #[test]
    fn an_unrestricted_provider_lets_two_bots_run_until_a_429_shrinks_the_quota() {
        let (clock, queue) = queue_with_clock();
        let (bot_a, bot_b) = (Id::new(), Id::new());
        let mut runs = Vec::new();
        for index in 0..8 {
            let run = Id::new();
            let bot = if index < 4 { bot_a } else { bot_b };
            // One unique parent per Run keeps every Run its own Leader, so
            // only the Provider quota can gate them.
            queue.note_subagent_batch(run, Id::new(), bot, 1);
            runs.push((bot, run));
        }
        for (bot, run) in &runs {
            assert!(
                is_proceed(queue.try_begin_subagent_dispatch(
                    *bot,
                    *run,
                    "provider-a",
                    "model-a",
                    4
                )),
                "without a 429 both Bots run up to their own per-Bot limit"
            );
        }
        {
            let state = queue
                .dispatch
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert!(
                state.provider_quotas.is_empty(),
                "no quota entry is created for a Provider that never returned 429"
            );
        }

        queue.note_provider_rate_limit("provider-a", 4);
        assert_eq!(provider_quota(&queue, "provider-a", 4), 2);
        let queued = Id::new();
        assert!(
            matches!(
                queue.try_begin_subagent_dispatch(bot_b, queued, "provider-a", "model-a", 4),
                DispatchAttempt::Wait { .. }
            ),
            "after a 429 the (space, provider) quota shrinks to cap / 2"
        );
        for (_, run) in &runs[..7] {
            queue.note_subagent_settled(*run);
        }
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(
                bot_b,
                queued,
                "provider-a",
                "model-a",
                4
            )),
            "a released slot admits the queued dispatch under the shrunk quota"
        );

        clock.advance(
            PROVIDER_RATE_LIMIT_RECOVERY_DELAY + PROVIDER_RATE_LIMIT_RECOVERY_STEP_INTERVAL * 2,
        );
        let recovered = Id::new();
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            bot_b,
            recovered,
            "provider-a",
            "model-a",
            4
        )));
        {
            let state = queue
                .dispatch
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert!(
                !state.provider_quotas.contains_key("provider-a"),
                "a fully recovered Provider leaves no quota entry behind"
            );
        }
    }

    #[test]
    fn a_waiting_subagent_releases_its_provider_slot_under_a_shrunk_quota() {
        let (_clock, queue) = queue_with_clock();
        let bot = Id::new();
        queue.note_provider_rate_limit("provider-a", 2);
        let (first, second) = (Id::new(), Id::new());
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            bot,
            first,
            "provider-a",
            "model-a",
            2
        )));
        assert!(
            matches!(
                queue.try_begin_subagent_dispatch(bot, second, "provider-a", "model-a", 2),
                DispatchAttempt::Wait { .. }
            ),
            "the shrunk quota of 1 holds the second Run while the first is active"
        );
        // A Waiting Run settles its execution without ending; it must release
        // its Provider slot so another Run can use the slot.
        queue.note_subagent_settled(first);
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(bot, second, "provider-a", "model-a", 2)),
            "a waiting Run no longer occupies the shrunk Provider slot"
        );
    }

    #[test]
    fn releasing_an_unstarted_leader_keeps_its_batch_and_lets_the_next_candidate_lead() {
        let (_clock, queue) = queue_with_clock();
        let (parent, bot) = (Id::new(), Id::new());
        let (leader, follower) = (Id::new(), Id::new());
        queue.note_subagent_batch(leader, parent, bot, 1);
        queue.note_subagent_batch(follower, parent, bot, 1);
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            bot,
            leader,
            "provider-a",
            "model-a",
            4
        )));
        assert!(matches!(
            queue.try_begin_subagent_dispatch(bot, follower, "provider-a", "model-a", 4),
            DispatchAttempt::Wait { .. }
        ));

        queue.release_unstarted_subagent_dispatch(leader);
        {
            let state = queue
                .dispatch
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert!(!state.active_providers.contains_key(&leader));
            let batch = SubagentBatchKey {
                parent,
                bot,
                step: 1,
            };
            assert_eq!(state.batches_by_run.get(&leader).copied(), Some(batch));
            assert_eq!(state.batches_by_run.get(&follower).copied(), Some(batch));
        }
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(
                bot,
                follower,
                "provider-a",
                "model-a",
                4
            )),
            "the next sibling becomes the new Leader after the unstarted Leader releases"
        );
        assert!(
            matches!(
                queue.try_begin_subagent_dispatch(bot, leader, "provider-a", "model-a", 4),
                DispatchAttempt::Wait { .. }
            ),
            "the released Leader retries as a follower of the new Leader"
        );
    }

    #[test]
    fn releasing_an_unstarted_solo_leader_lets_it_retry_as_leader() {
        let (_clock, queue) = queue_with_clock();
        let (parent, bot) = (Id::new(), Id::new());
        let run = Id::new();
        queue.note_subagent_batch(run, parent, bot, 1);
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            bot,
            run,
            "provider-a",
            "model-a",
            4
        )));
        queue.release_unstarted_subagent_dispatch(run);
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            bot,
            run,
            "provider-a",
            "model-a",
            4
        )));
    }

    #[test]
    fn active_run_guard_drop_settles_subagent_dispatch_and_unstarted_guard_releases_reservation() {
        let (_clock, queue) = queue_with_clock();
        let (parent, bot, subagent) = (Id::new(), Id::new(), Id::new());
        let (leader, follower) = (Id::new(), Id::new());
        queue.note_subagent_batch(leader, parent, bot, 1);
        queue.note_subagent_batch(follower, parent, bot, 1);
        queue.note_provider_rate_limit("provider-a", 2);

        // Dropping an armed UnstartedSubagentDispatch releases the slot and
        // Leader lane while keeping batch membership intact.
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            bot,
            leader,
            "provider-a",
            "model-a",
            2
        )));
        {
            let _unstarted = UnstartedSubagentDispatch::new(&queue, leader, true);
        }
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(bot, leader, "provider-a", "model-a", 2)),
            "dropping UnstartedSubagentDispatch releases the Provider slot"
        );
        {
            let mut disarmed = UnstartedSubagentDispatch::new(&queue, leader, true);
            disarmed.disarm();
        }
        assert!(
            matches!(
                queue.try_begin_subagent_dispatch(bot, follower, "provider-a", "model-a", 2),
                DispatchAttempt::Wait { .. }
            ),
            "a disarmed UnstartedSubagentDispatch preserves the started Leader's slot"
        );

        // Dropping ActiveRunGuard on a Subagent lane settles its dispatch state
        // so both its Provider slot and Leader gate release immediately.
        {
            let _active = queue.set_active_guarded(bot, Lane::Subagent(subagent), leader);
        }
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(
                bot,
                follower,
                "provider-a",
                "model-a",
                2
            )),
            "dropping ActiveRunGuard settles the Subagent's dispatch slot and opens its Leader gate"
        );
    }

    #[test]
    fn unarmed_active_run_guard_leaves_unstarted_dispatch_cleanup_to_unstarted_guard() {
        let (_clock, queue) = queue_with_clock();
        let (parent, bot, chat, subagent) = (Id::new(), Id::new(), Id::new(), Id::new());
        let (leader, follower) = (Id::new(), Id::new());
        queue.note_subagent_batch(leader, parent, bot, 1);
        queue.note_subagent_batch(follower, parent, bot, 1);
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            bot,
            leader,
            "provider-a",
            "model-a",
            4
        )));

        // Simulate `start_run` failing or aborting before `RunStarted` commits:
        // the unarmed `ActiveRunGuard` drops first without settling dispatch,
        // and then `UnstartedSubagentDispatch` drops to release the unstarted
        // Leader while preserving `batches_by_run` and removing the unopened lane.
        {
            let _unstarted = UnstartedSubagentDispatch::new(&queue, leader, true);
            {
                let _active = queue.set_active_run_guarded(bot, chat, None, leader, Some(subagent));
            }
            let state = queue
                .dispatch
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert!(
                state.active_providers.contains_key(&leader),
                "unarmed ActiveRunGuard drop must not settle dispatch before RunStarted commits"
            );
            assert!(state.leader_runs.contains_key(&leader));
        }

        {
            let state = queue
                .dispatch
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert!(!state.active_providers.contains_key(&leader));
            assert!(
                state.batches_by_run.contains_key(&leader),
                "unstarted release keeps the queued Leader in its batch for retry"
            );
            assert!(
                state.batches.is_empty(),
                "unopened Leader lane is removed instead of opening the warmup gate"
            );
        }

        // The sibling now becomes the new Leader (its gate starts closed, so the
        // retried original Leader waits behind it instead of bursting through).
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            bot,
            follower,
            "provider-a",
            "model-a",
            4
        )));
        assert!(
            matches!(
                queue.try_begin_subagent_dispatch(bot, leader, "provider-a", "model-a", 4),
                DispatchAttempt::Wait { .. }
            ),
            "the next sibling takes over as Leader with a closed warmup gate"
        );

        // Once armed after `RunStarted` commits, dropping `ActiveRunGuard`
        // settles dispatch via `note_subagent_settled` and opens the gate.
        {
            let mut active =
                queue.set_active_run_guarded(bot, chat, None, follower, Some(subagent));
            active.arm_subagent_settle();
        }
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(bot, leader, "provider-a", "model-a", 4)),
            "dropping an armed ActiveRunGuard settles dispatch and opens the Leader gate"
        );
    }

    #[tokio::test]
    async fn retire_bot_dispatch_clears_retired_bot_and_wakes_surviving_bot_under_rate_limit() {
        let (_clock, queue) = queue_with_clock();
        let (retired_bot, surviving_bot) = (Id::new(), Id::new());
        let (retired_run, surviving_run) = (Id::new(), Id::new());
        queue.note_subagent_batch(retired_run, Id::new(), retired_bot, 1);
        queue.note_provider_rate_limit("provider-a", 2);
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            retired_bot,
            retired_run,
            "provider-a",
            "model-a",
            2
        )));
        let DispatchAttempt::Wait { generation, until } = queue.try_begin_subagent_dispatch(
            surviving_bot,
            surviving_run,
            "provider-a",
            "model-a",
            2,
        ) else {
            panic!("surviving Bot must wait under shrunk quota of 1");
        };

        let queue = Arc::new(queue);
        let waiting_queue = Arc::clone(&queue);
        let mut stop = queue.stop_changes();
        let waiter = tokio::spawn(async move {
            let (_hold, mut cancel) = waiting_queue.hold_cancel(surviving_run);
            waiting_queue
                .wait_subagent_dispatch(&mut stop, &mut cancel, generation, until)
                .await
        });
        tokio::task::yield_now().await;

        queue.retire_bot_dispatch(retired_bot);
        let woke = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("retiring the holding Bot wakes the surviving Bot")
            .expect("waiter task succeeds");
        assert!(woke);
        assert!(
            is_proceed(queue.try_begin_subagent_dispatch(
                surviving_bot,
                surviving_run,
                "provider-a",
                "model-a",
                2
            )),
            "the surviving Bot acquires the freed Provider slot immediately"
        );
        let state = queue
            .dispatch
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(!state.active_providers.contains_key(&retired_run));
        assert!(!state.batches_by_run.contains_key(&retired_run));
        assert!(!state.leader_runs.contains_key(&retired_run));
    }

    #[tokio::test]
    async fn wait_subagent_dispatch_exits_on_begin_drain() {
        let (_clock, queue) = queue_with_clock();
        let (parent, bot) = (Id::new(), Id::new());
        let (leader, follower) = (Id::new(), Id::new());
        queue.note_subagent_batch(leader, parent, bot, 1);
        queue.note_subagent_batch(follower, parent, bot, 1);
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            bot,
            leader,
            "provider-a",
            "model-a",
            4
        )));
        let DispatchAttempt::Wait { generation, until } =
            queue.try_begin_subagent_dispatch(bot, follower, "provider-a", "model-a", 4)
        else {
            panic!("the follower must wait");
        };
        let queue = Arc::new(queue);
        let waiting_queue = Arc::clone(&queue);
        let mut stop = queue.stop_changes();
        let task = tokio::spawn(async move {
            let (_hold, mut cancel) = waiting_queue.hold_cancel(follower);
            waiting_queue
                .wait_subagent_dispatch(&mut stop, &mut cancel, generation, until)
                .await
        });
        tokio::task::yield_now().await;
        queue.begin_drain();
        let should_continue = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("begin_drain wakes the waiting follower")
            .expect("waiter does not panic");
        assert!(
            !should_continue,
            "wait_subagent_dispatch must return false when the Pod begins draining"
        );
    }

    #[tokio::test]
    async fn post_restart_waiting_subagent_wakes_immediately_on_cancel_run() {
        let (_clock, queue) = queue_with_clock();
        let bot = Id::new();
        let active_run = Id::new();
        // `queued_after_restart` is intentionally absent from `batches_by_run`,
        // matching a Subagent recovered after a process restart or handoff.
        let queued_after_restart = Id::new();
        queue.note_provider_rate_limit("provider-a", 2);
        assert!(is_proceed(queue.try_begin_subagent_dispatch(
            bot,
            active_run,
            "provider-a",
            "model-a",
            2
        )));
        let DispatchAttempt::Wait { generation, until } = queue.try_begin_subagent_dispatch(
            bot,
            queued_after_restart,
            "provider-a",
            "model-a",
            2,
        ) else {
            panic!("the post-restart Subagent must wait under the shrunk quota");
        };
        let queue = Arc::new(queue);
        let waiting_queue = Arc::clone(&queue);
        let mut stop = queue.stop_changes();
        let (_hold, mut cancel) = queue.hold_cancel(queued_after_restart);
        let task = tokio::spawn(async move {
            waiting_queue
                .wait_subagent_dispatch(&mut stop, &mut cancel, generation, until)
                .await
        });
        tokio::task::yield_now().await;
        queue.cancel_run(queued_after_restart);
        let woke = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("cancel_run wakes a post-restart waiting Subagent immediately")
            .expect("waiter does not panic");
        assert!(woke);
    }
}
