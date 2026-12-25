//! Hosted Compute session metering for worker-backed Hosted Computers.
//!
//! A live Worker control-channel session becomes one in-memory `ActiveSession`.
//! Every [`DEFAULT_SETTLE_INTERVAL`], on disconnect, and on a graceful process
//! stop the meter bills the elapsed whole seconds at the currently effective
//! policy rate, writes one immutable `compute_usage_records` row, and pushes an
//! idempotent debit to the Control Plane. Segment totals keep a constant-rate
//! segment's cumulative charge exactly equal to one calculation over the whole
//! segment, whatever the slice count.
//!
//! The meter never stops a Worker. [`ComputeMeter::settle_due`] returns the
//! Computers whose settlement found an exhausted or paused policy so the
//! Worker runtime can mark them draining.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use neha::id::Id;
use neha::time::Timestamp;
use neha::usage::{ComputePolicy, calculate_compute_cost_micro_usd};

use crate::seam::{ComputeUsageDebit, DelegatedModels, HostedComputePricing};
use neha_record::billing::{
    ComputeBillingScope, ComputeCheckContext, ComputeRefusal, ComputeUsageRecordRow,
    SubjectResolver, check_compute_allowed, reconcile_unsynced_compute_usage,
};
use neha_record::state::SharedState;
#[cfg(test)]
use neha_record_sql::store::Store;

/// How long one Hosted Compute session runs before its next ledger slice.
pub use neha_supervisor_client::DEFAULT_COMPUTE_SETTLE_INTERVAL as DEFAULT_SETTLE_INTERVAL;

/// Bounded pause before the single shutdown retry when a pending billing flush
/// hits a transient policy or store failure.
const SHUTDOWN_FLUSH_RETRY_DELAY: Duration = Duration::from_millis(25);

/// The monotonic time source a [`ComputeMeter`] bills elapsed time from.
///
/// Billing elapsed time must never follow the wall clock: an NTP step during
/// a session would otherwise charge or erase its seconds. Record timestamps
/// stay UTC and are read from [`Timestamp::now`] when a row is written.
pub(crate) trait MeterClock: Send + Sync {
    /// Returns the current monotonic instant.
    fn now(&self) -> Instant;
}

/// The production clock: the operating system's monotonic clock.
#[derive(Debug, Default)]
struct SystemClock;

impl MeterClock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// One live Worker control-channel session being billed.
#[derive(Clone, Debug)]
struct ActiveSession {
    owner: Id,
    computer_name: String,
    is_default: bool,
    session_id: String,
    /// When the session opened in UTC, for clients that display
    /// [`ComputeMeter::awake_since`].
    opened_at: Timestamp,
    /// The monotonic end of the last settled slice; sub-second time stays
    /// unbilled.
    boundary: Instant,
    /// When the last settlement attempt ran, so idle ticks read no policy.
    settled: Instant,
    slice_index: u64,
    /// The rate the current billing segment runs at.
    segment_rate: u64,
    /// Whether `segment_rate` came from an authoritative policy read. A
    /// session opened during a Control Plane outage starts unknown and the
    /// first successful read reprices its whole unbilled span.
    rate_known: bool,
    segment_billed_seconds: u64,
    segment_billed_cost: u64,
}

/// The charge one settlement slice adds to a rate segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SliceCharge {
    rate_micro_usd_per_hour: u64,
    cost_micro_usd: u64,
    segment_billed_seconds: u64,
    segment_billed_cost: u64,
}

/// Charges `delta_seconds` to a rate segment, starting a new segment when the
/// operator changed the rate since the previous slice.
///
/// The cumulative cost inside one segment is the exact half-up total for all
/// its seconds, so many slices add up to the same micro-USD as one slice.
fn charge_slice(
    segment_rate: u64,
    segment_billed_seconds: u64,
    segment_billed_cost: u64,
    current_rate: u64,
    delta_seconds: u64,
) -> SliceCharge {
    let (segment_rate, previous_seconds, previous_cost) = if current_rate == segment_rate {
        (segment_rate, segment_billed_seconds, segment_billed_cost)
    } else {
        (current_rate, 0, 0)
    };
    let billed_seconds = previous_seconds.saturating_add(delta_seconds);
    let billed_cost = calculate_compute_cost_micro_usd(billed_seconds, segment_rate);
    SliceCharge {
        rate_micro_usd_per_hour: segment_rate,
        cost_micro_usd: billed_cost.saturating_sub(previous_cost),
        segment_billed_seconds: billed_seconds,
        segment_billed_cost: billed_cost,
    }
}

/// Meters worker-backed Hosted Computer sessions for one Space.
pub struct ComputeMeter {
    store: Arc<dyn neha_record_sql::store::RecordBackend>,
    state: SharedState,
    space_id: Option<Id>,
    delegated: Option<Arc<dyn DelegatedModels>>,
    subjects: Option<Arc<dyn SubjectResolver>>,
    /// The Control Plane seam that owns this deployment's Hosted Compute rate
    /// and pause state. A Hosting process answers for a single-Space and a
    /// multi-Space deployment from the same configuration row.
    pricing: Option<Arc<dyn HostedComputePricing>>,
    /// Direct weak reference to this Space's Worker manager, woken when
    /// admission-time debit replays may exhaust credit for running Computers.
    worker_runtime: OnceLock<Weak<crate::workers::WorkerRuntime>>,
    fixed_policy: ComputePolicy,
    /// The last policy read from the Control Plane, retained across a failed
    /// read so a transient error never turns a paid slice into a Free one.
    last_policy: Mutex<Option<ComputePolicy>>,
    settle_interval_micros: AtomicU64,
    /// Bills elapsed time from a monotonic clock, never the wall clock.
    clock: Arc<dyn MeterClock>,
    sessions: Mutex<HashMap<Id, ActiveSession>>,
    /// Serializes connection replacement for one Computer, so two
    /// simultaneous reconnects cannot both read and replace the same session.
    connections: Mutex<HashMap<Id, Weak<tokio::sync::Mutex<()>>>>,
    /// Final slices whose rate was unknown at disconnect. They are written
    /// once the Control Plane answers, so an outage never silently drops a long
    /// session.
    pending_final: Mutex<Vec<PendingFinalSlice>>,
    /// False once the Space starts shutting down: a handler that resumes
    /// after `wait_for_accepted_sockets` timed out must not open a new billable
    /// session after the final flush.
    accepting: AtomicBool,
    /// Settled slices whose local ledger write failed while their session was
    /// being closed. They are replayed by the next tick so a store outage never
    /// drops billed time.
    pending_local: Mutex<Vec<ComputeUsageRecordRow>>,
    /// Whether this process may have Compute rows the Control Plane has not
    /// seen. It starts true so the first tick replays a restart's leftovers,
    /// and every deferred debit sets it again.
    unsynced_dirty: AtomicBool,
    /// Serializes settlement so two ticks cannot bill the same elapsed time.
    settlement: tokio::sync::Mutex<()>,
}

/// One final slice awaiting an authoritative rate.
#[derive(Clone, Debug)]
struct PendingFinalSlice {
    computer: Id,
    session_id: String,
    slice_index: u64,
    created_at: i64,
    month_key: String,
    day_key: String,
    owner: Id,
    computer_name: String,
    is_default: bool,
    duration_seconds: u64,
    billing_scope: ComputeBillingScope,
}

/// The identity and admission result of one newly opened Compute session.
#[derive(Clone, Debug)]
pub struct ConnectedSession {
    /// The session this connection opened; pass it back on disconnect so a
    /// replaced channel can never settle or remove the newer session.
    pub session_id: String,
    /// The refusal found at the first admission check, if any.
    pub refusal: Option<ComputeRefusal>,
}

/// The most unverified final slices one Space keeps in memory.
const MAX_PENDING_FINAL_SLICES: usize = 64;

/// The most settled local rows one Space keeps retrying after a store outage.
const MAX_PENDING_LOCAL_ROWS: usize = 64;

impl ComputeMeter {
    /// Builds a meter with the production 60-second slice interval.
    #[must_use]
    pub fn new(
        store: Arc<dyn neha_record_sql::store::RecordBackend>,
        state: SharedState,
        space_id: Option<Id>,
        delegated: Option<Arc<dyn DelegatedModels>>,
        pricing: Option<Arc<dyn HostedComputePricing>>,
        fixed_policy: ComputePolicy,
    ) -> Arc<Self> {
        Self::new_with_settle_interval(
            store,
            state,
            space_id,
            delegated,
            pricing,
            fixed_policy,
            DEFAULT_SETTLE_INTERVAL,
        )
    }

    /// Builds a meter with an explicit slice interval (tests inject a short one).
    #[must_use]
    pub fn new_with_settle_interval(
        store: Arc<dyn neha_record_sql::store::RecordBackend>,
        state: SharedState,
        space_id: Option<Id>,
        delegated: Option<Arc<dyn DelegatedModels>>,
        pricing: Option<Arc<dyn HostedComputePricing>>,
        fixed_policy: ComputePolicy,
        settle_interval: Duration,
    ) -> Arc<Self> {
        Self::with_clock(
            store,
            state,
            space_id,
            delegated,
            pricing,
            fixed_policy,
            settle_interval,
            Arc::new(SystemClock),
        )
    }

    /// Builds a meter on an explicit clock; tests advance it to keep elapsed
    /// time deterministic.
    #[allow(clippy::too_many_arguments)]
    fn with_clock(
        store: Arc<dyn neha_record_sql::store::RecordBackend>,
        state: SharedState,
        space_id: Option<Id>,
        delegated: Option<Arc<dyn DelegatedModels>>,
        pricing: Option<Arc<dyn HostedComputePricing>>,
        fixed_policy: ComputePolicy,
        settle_interval: Duration,
        clock: Arc<dyn MeterClock>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            state,
            space_id,
            delegated,
            subjects: None,
            pricing,
            worker_runtime: OnceLock::new(),
            fixed_policy,
            last_policy: Mutex::new(None),
            settle_interval_micros: AtomicU64::new(
                u64::try_from(settle_interval.as_micros()).unwrap_or(u64::MAX),
            ),
            clock,
            sessions: Mutex::new(HashMap::new()),
            connections: Mutex::new(HashMap::new()),
            pending_final: Mutex::new(Vec::new()),
            accepting: AtomicBool::new(true),
            pending_local: Mutex::new(Vec::new()),
            unsynced_dirty: AtomicBool::new(true),
            settlement: tokio::sync::Mutex::new(()),
        })
    }

    /// Attaches a `SubjectResolver` so Hosted Compute admission checks and
    /// debits target the Computer Owner's Control Plane Account.
    #[must_use]
    pub fn with_subject_resolver(
        mut self: Arc<Self>,
        subjects: Arc<dyn SubjectResolver>,
    ) -> Arc<Self> {
        if let Some(inner) = Arc::get_mut(&mut self) {
            inner.subjects = Some(subjects);
        }
        self
    }

    /// Attaches this Space's Worker manager so admission-time debit replays
    /// wake running Hosted Computers directly.
    #[must_use]
    pub fn with_worker_runtime(
        self: Arc<Self>,
        worker_runtime: Weak<crate::workers::WorkerRuntime>,
    ) -> Arc<Self> {
        let _ = self.worker_runtime.set(worker_runtime);
        self
    }

    /// Returns this Space's live Worker manager, when attached and still alive.
    pub(crate) fn worker_runtime(&self) -> Option<Arc<crate::workers::WorkerRuntime>> {
        self.worker_runtime.get().and_then(Weak::upgrade)
    }

    /// Returns the per-Computer connection replacement lock.
    async fn lock_connection(&self, computer: Id) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut connections = self
                .connections
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // A deleted Computer leaves only a dead entry behind; prune those
            // so a long-lived process does not grow one per Computer ever
            // connected.
            connections.retain(|_, lock| lock.strong_count() > 0);
            match connections.get(&computer).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock = Arc::new(tokio::sync::Mutex::new(()));
                    connections.insert(computer, Arc::downgrade(&lock));
                    lock
                }
            }
        };
        lock.lock_owned().await
    }

    fn settle_interval(&self) -> Duration {
        Duration::from_micros(self.settle_interval_micros.load(Ordering::Relaxed))
    }

    /// Returns the current monotonic instant.
    fn now(&self) -> Instant {
        self.clock.now()
    }

    /// Reads the Space's effective policy, failing when the Control Plane
    /// cannot answer. Settlement uses this and retries instead of billing at
    /// a guessed rate.
    async fn policy_result(&self) -> Result<ComputePolicy, String> {
        if self.pricing.is_none() && self.delegated.is_none() {
            return Ok(self.fixed_policy);
        }
        let Some(space_id) = self.space_id else {
            return Err("a delegated Hosted Compute seam has no Space id".to_owned());
        };
        // A Hosting process owns one authoritative configuration row for every
        // Hosted deployment, so the pricing seam answers first. It is the only
        // source that also works for a single-Space deployment, whose
        // DelegatedModels seam is absent because it has no credit balance.
        let policy = if let Some(pricing) = &self.pricing {
            pricing
                .compute_policy(space_id)
                .await
                .map_err(|error| error.to_string())?
        } else if let Some(delegated) = &self.delegated {
            delegated
                .compute_policy(space_id)
                .await
                .map_err(|error| error.to_string())?
        } else {
            unreachable!("the check above returned when both seams were absent");
        };
        *self
            .last_policy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(policy);
        Ok(policy)
    }

    /// The last policy this process observed, if any.
    fn cached_policy(&self) -> Option<ComputePolicy> {
        *self
            .last_policy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The Space's effective Hosted Compute policy for display and admission.
    ///
    /// A failed read falls back to the last successful policy, then to the
    /// fixed policy. Settlement never uses this fallback.
    pub async fn policy(&self) -> ComputePolicy {
        match self.policy_result().await {
            Ok(policy) => policy,
            Err(error) => {
                tracing::warn!(
                    target: "neha::compute",
                    event = "compute.policy_read_failed",
                    error = %error,
                    "cannot read the Hosted Compute policy; using the last known policy"
                );
                self.cached_policy().unwrap_or(self.fixed_policy)
            }
        }
    }

    /// Admits one Hosted Computer action through the one billing authority.
    pub async fn check_allowed(&self, owner: Id, acting: Id) -> Result<(), ComputeRefusal> {
        let worker = self.worker_runtime();
        check_compute_allowed(ComputeCheckContext {
            store: self.store.as_ref(),
            delegated_models: self.delegated.as_ref(),
            space_id: self.space_id,
            subject_resolver: self.subjects.as_deref(),
            pricing: self.pricing.as_deref(),
            worker_runtime: worker
                .as_deref()
                .map(|worker| worker as &dyn neha_record::billing::BillingNotifier),
            owner,
            acting_user: acting,
            now: Timestamp::now(),
            fixed_policy: self.fixed_policy,
        })
        .await
    }

    /// Stops admitting new Compute sessions before a graceful shutdown.
    ///
    /// The Space closes its links and waits for accepted handlers, but that
    /// wait is bounded. This fence makes a late handshake a no-op even when
    /// its socket handler outlives the wait, so the final flush cannot miss a
    /// session opened after it.
    pub fn stop_accepting(&self) {
        // The same lock that guards the session map also guards the final
        // accepting check before insertion. A handler that already passed the
        // early check but is waiting on the Control Plane either inserts
        // before this fence (so the final flush can see it) or observes the
        // closed fence when it inserts.
        let _sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.accepting.store(false, Ordering::SeqCst);
    }

    /// Opens a billing session for one connected worker-backed Hosted Computer
    /// and admits it at once.
    ///
    /// The current policy rate becomes the first segment's rate. When the
    /// Control Plane cannot answer, the last known policy (or the fixed one)
    /// seeds the segment, and the first successful settlement starts a new
    /// segment at the authoritative rate. The returned refusal, if any, makes
    /// a Worker that reconnects while paused or out of credit stop now instead
    /// of running until the next settlement.
    ///
    /// `still_current` says whether the channel that is connecting is still
    /// the Computer's current link. A reconnect can replace an older channel
    /// before the older one finishes its handshake; that stale channel must
    /// leave the surviving session alone, so this returns `None` without
    /// touching it.
    pub async fn on_connected(
        &self,
        computer: Id,
        owner: Id,
        computer_name: String,
        is_default: bool,
        still_current: impl Fn() -> bool + Send,
    ) -> Option<ConnectedSession> {
        // The channel is already live when the socket calls this; capture the
        // monotonic connection time before any policy await so a slow Control
        // Plane never leaves the first seconds unbilled, and the UTC opening
        // time clients display.
        let connected_at = self.now();
        let opened_at = Timestamp::now();
        if !self.accepting.load(Ordering::SeqCst) {
            return None;
        }
        // One reconnect owns one Computer at a time: a second connection must
        // wait, not race the first one's replacement.
        let _connection = self.lock_connection(computer).await;
        if !self.accepting.load(Ordering::SeqCst) || !still_current() {
            // The channel that reached here was replaced while it waited for
            // the connection lock. Settling or replacing the session now would
            // close the live channel's billing, so this handshake is a no-op.
            return None;
        }
        // Settle the replaced channel at once, before a slow policy read: the
        // old session must not stay eligible for another slice while this
        // channel is already live. Its span ends at this connection's time, so
        // the two sessions never overlap.
        let previous_id = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&computer)
            .map(|session| session.session_id.clone());
        if let Some(previous_id) = previous_id {
            self.settle_previous(computer, &previous_id, connected_at)
                .await;
        }
        let (computer_name, is_default) = match self.state.read() {
            Ok(state) => match state.computers.get(&computer) {
                Some(view) => (view.name.clone(), view.space),
                None => (computer_name, is_default),
            },
            Err(_) => (computer_name, is_default),
        };
        let (policy, rate_known) = match self.policy_result().await {
            Ok(policy) => (policy, true),
            Err(error) => {
                tracing::warn!(
                    target: "neha::compute",
                    event = "compute.policy_read_failed",
                    %computer,
                    error = %error,
                    "opening a Hosted Compute session at the last known rate"
                );
                let cached = self.cached_policy();
                (cached.unwrap_or(self.fixed_policy), cached.is_some())
            }
        };
        let session_id = Id::new().to_string();
        let session = ActiveSession {
            owner,
            computer_name,
            is_default,
            session_id: session_id.clone(),
            opened_at,
            boundary: connected_at,
            settled: connected_at,
            slice_index: 0,
            segment_rate: policy.rate_micro_usd_per_hour,
            rate_known,
            segment_billed_seconds: 0,
            segment_billed_cost: 0,
        };
        {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !self.accepting.load(Ordering::SeqCst) {
                // Shutdown closed admissions while this handler waited on the
                // policy read. Do not open a session after the final flush.
                return None;
            }
            // The session this connection replaced was settled and removed
            // above while this handler held the connection lock, so this
            // insert replaces nothing.
            let _ = sessions.insert(computer, session);
        }
        // The Computer is now owned by this session. Admission can wait on the
        // Control Plane without blocking the next reconnect; a newer channel
        // replaces this one and the socket ignores a stale refusal.
        drop(_connection);
        let refusal = self
            .check_allowed(owner, owner)
            .await
            .err()
            .map(ComputeRefusal::privacy_safe);
        Some(ConnectedSession {
            session_id,
            refusal,
        })
    }

    /// Settles the final slice and closes the session when its channel drops.
    ///
    /// Returns the refusal discovered at settlement, so the Worker runtime can
    /// explain why the Computer will not reconnect.
    pub async fn on_disconnected(
        &self,
        computer: Id,
        session_id: Option<&str>,
    ) -> Option<ComputeRefusal> {
        // Capture the disconnect time before waiting for the settlement lock:
        // time spent behind another settlement is not this channel's runtime.
        let now = self.now();
        let _connection = self.lock_connection(computer).await;
        let _settlement = self.settlement.lock().await;
        let current_id = {
            let sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sessions.get(&computer)?.session_id.clone()
        };
        if session_id.is_some_and(|expected| expected != current_id) {
            // The channel that dropped was already replaced. Its session was
            // settled by the reconnect, and the current session belongs to the
            // new link.
            return None;
        }
        let refusal = self
            .settle_session(computer, true, now, Some(&current_id))
            .await;
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if sessions
            .get(&computer)
            .is_some_and(|session| session.session_id == current_id)
        {
            sessions.remove(&computer);
        }
        refusal
    }

    /// Settles the session a reconnect replaced, while the caller holds the
    /// Computer's connection lock.
    async fn settle_previous(&self, computer: Id, session_id: &str, now: Instant) {
        let _settlement = self.settlement.lock().await;
        let _ = self
            .settle_session(computer, true, now, Some(session_id))
            .await;
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if sessions
            .get(&computer)
            .is_some_and(|session| session.session_id == session_id)
        {
            sessions.remove(&computer);
        }
    }

    /// Settles every session whose slice interval elapsed.
    ///
    /// The returned refusals live only for the computers a settlement just
    /// billed; the runtime marks each one draining and stops its Worker.
    pub async fn settle_due(&self) -> Vec<(Id, ComputeRefusal)> {
        // The tick's instant is fixed before any wait: a slow pending flush
        // must not extend an old channel's slice past a replacement.
        let now = self.now();
        // A deferred debit from a restart or a Control Plane outage is retried
        // here, before the settlement lock is taken: the replay can talk to
        // the Control Plane and must not hold up a disconnect's settlement.
        // Idle ticks read no state, so a healthy Space pays nothing.
        if self.unsynced_dirty.load(Ordering::SeqCst) {
            self.reconcile_unsynced().await;
        }
        let _settlement = self.settlement.lock().await;
        self.flush_pending_final().await;
        self.flush_pending_local().await;
        let due: Vec<Id> = {
            let sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sessions
                .iter()
                .filter(|(_, session)| {
                    now.saturating_duration_since(session.settled) >= self.settle_interval()
                })
                .map(|(computer, _)| *computer)
                .collect()
        };
        let mut refusals = Vec::new();
        for computer in due {
            if let Some(refusal) = self.settle_session(computer, false, now, None).await {
                refusals.push((computer, refusal));
            }
        }
        refusals
    }

    /// Settles every open session and replays deferred Control Plane debits.
    ///
    /// Called on the graceful start of a Space stop: sessions are not durable,
    /// so the final slices must reach the local ledger while the store is open.
    ///
    /// The pass snapshots each session's identity before settling it. A channel
    /// that finishes its handshake while this flush is in flight opens a new
    /// session this pass has not billed; removing it by Computer alone would
    /// silently drop that billed time, so a session leaves only while its
    /// identifier still matches the snapshot this flush settled.
    pub async fn flush_all(&self) {
        let now = self.now();
        let _settlement = self.settlement.lock().await;
        let snapshot: Vec<(Id, String)> = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(computer, session)| (*computer, session.session_id.clone()))
            .collect();
        for (computer, session_id) in &snapshot {
            self.settle_session(*computer, true, now, Some(session_id.as_str()))
                .await;
        }
        self.flush_pending_final().await;
        self.flush_pending_local().await;
        let (retry_final, retry_local) = self.pending_queue_non_empty();
        if retry_final || retry_local {
            tokio::time::sleep(SHUTDOWN_FLUSH_RETRY_DELAY).await;
            if retry_final {
                self.flush_pending_final().await;
            }
            if retry_local {
                self.flush_pending_local().await;
            }
        }
        let (
            pending_final_slices,
            pending_final_seconds,
            pending_local_slices,
            pending_local_seconds,
        ) = self.pending_queue_summary();
        let dropped_slices = pending_final_slices + pending_local_slices;
        if dropped_slices > 0 {
            let unbilled_seconds = pending_final_seconds.saturating_add(pending_local_seconds);
            tracing::error!(
                target: "neha::compute",
                event = "compute.shutdown_slices_dropped",
                dropped_slices,
                unbilled_seconds,
                pending_final_slices,
                pending_final_seconds,
                pending_local_slices,
                pending_local_seconds,
                "dropping unwritten Hosted Compute billing slices at shutdown after retry"
            );
        }
        {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (computer, session_id) in &snapshot {
                if sessions
                    .get(computer)
                    .is_some_and(|session| &session.session_id == session_id)
                {
                    sessions.remove(computer);
                }
            }
        }
        drop(_settlement);
        self.reconcile_unsynced().await;
    }

    /// Returns when the Computer's current billing session opened.
    #[must_use]
    pub fn awake_since(&self, computer: Id) -> Option<Timestamp> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&computer)
            .map(|session| session.opened_at)
    }

    /// Replays Hosted Compute rows whose Control Plane debit was deferred.
    pub async fn reconcile_unsynced(&self) {
        if self.delegated.is_none() || self.space_id.is_none() {
            self.unsynced_dirty.store(false, Ordering::SeqCst);
            return;
        }
        // Claim the dirty mark before reading: a disconnect that defers a new
        // debit while this replay runs sets it again, so the next tick retries
        // instead of trusting this pass's clean read.
        self.unsynced_dirty.swap(false, Ordering::SeqCst);
        let (Some(delegated), Some(space_id)) = (&self.delegated, self.space_id) else {
            return;
        };
        reconcile_unsynced_compute_usage(
            self.store.as_ref(),
            delegated,
            space_id,
            self.subjects.as_deref(),
        )
        .await;
        // The replay marks each row synced; re-read to learn whether every one
        // landed, or the read itself failed, instead of assuming this attempt
        // succeeded.
        match self.store.unsynced_compute_usage().await {
            Ok(rows) if rows.is_empty() => {}
            Ok(_) | Err(_) => self.unsynced_dirty.store(true, Ordering::SeqCst),
        }
    }

    /// Settles one session and returns the refusal its settlement found.
    ///
    /// The caller holds [`Self::settlement`], so reading a settlement boundary
    /// and advancing it cannot interleave with another settlement.
    async fn settle_session(
        &self,
        computer: Id,
        force: bool,
        now: Instant,
        expected_session: Option<&str>,
    ) -> Option<ComputeRefusal> {
        let snapshot = {
            let sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let session = sessions.get(&computer)?;
            if expected_session.is_some_and(|expected| expected != session.session_id) {
                return None;
            }
            session.clone()
        };
        if !force && now.saturating_duration_since(snapshot.settled) < self.settle_interval() {
            return None;
        }
        let delta_seconds = now.saturating_duration_since(snapshot.boundary).as_secs();
        let policy = match self.policy_result().await {
            Ok(policy) => policy,
            Err(error) => {
                if !force {
                    // Never write a slice at a guessed rate: the immutable row
                    // cannot be corrected later. Keep the boundary and retry.
                    tracing::warn!(
                        target: "neha::compute",
                        event = "compute.policy_unavailable",
                        %computer,
                        error = %error,
                        "deferring the Hosted Compute slice because the policy could not be read"
                    );
                    return None;
                }
                // A disconnect must still settle its last seconds. Use the
                // last known rate when one exists; an unknown session must not
                // write a permanent row at a guessed (often Free) rate.
                let known_rate = self
                    .cached_policy()
                    .map(|policy| policy.rate_micro_usd_per_hour)
                    .or(if snapshot.rate_known {
                        Some(snapshot.segment_rate)
                    } else {
                        None
                    });
                let Some(known_rate) = known_rate else {
                    if delta_seconds > 0 {
                        self.queue_pending_final(
                            &snapshot,
                            delta_seconds,
                            Timestamp::now(),
                            computer,
                        );
                    }
                    tracing::warn!(
                        target: "neha::compute",
                        event = "compute.final_slice_deferred",
                        %computer,
                        session_id = %snapshot.session_id,
                        duration_seconds = delta_seconds,
                        error = %error,
                        "deferring the final Hosted Compute slice until its rate is known"
                    );
                    return None;
                };
                tracing::warn!(
                    target: "neha::compute",
                    event = "compute.policy_unavailable_final",
                    %computer,
                    error = %error,
                    "settling the final Hosted Compute slice at the last known rate"
                );
                ComputePolicy {
                    rate_micro_usd_per_hour: known_rate,
                    paused: false,
                }
            }
        };
        if delta_seconds == 0 {
            self.commit_settlement(&computer, &snapshot, now, None);
            return None;
        }
        // The row's UTC timestamp is recorded when the slice is written; the
        // elapsed seconds above came from the monotonic clock.
        let billed_at = Timestamp::now();
        let charge = charge_slice(
            snapshot.segment_rate,
            snapshot.segment_billed_seconds,
            snapshot.segment_billed_cost,
            policy.rate_micro_usd_per_hour,
            delta_seconds,
        );
        let billing_scope = if self.delegated.is_some() {
            ComputeBillingScope::Deployment
        } else {
            ComputeBillingScope::Space
        };
        let row = ComputeUsageRecordRow {
            id: Id::new(),
            idempotency_key: format!(
                "compute:{}:{}:{}",
                self.space_key(),
                snapshot.session_id,
                snapshot.slice_index
            ),
            created_at: billed_at.as_microseconds(),
            month_key: billed_at.utc_month_key(),
            day_key: billed_at.date(),
            owner_user_id: snapshot.owner,
            computer_id: computer,
            computer_name: snapshot.computer_name.clone(),
            is_default: snapshot.is_default,
            session_id: snapshot.session_id.clone(),
            slice_index: snapshot.slice_index,
            duration_seconds: delta_seconds,
            billing_scope,
            rate_micro_usd_per_hour: charge.rate_micro_usd_per_hour,
            cost_micro_usd: charge.cost_micro_usd,
            deployment_synced: billing_scope == ComputeBillingScope::Space,
        };
        if let Err(error) = self.store.record_compute_usage(row.clone()).await {
            tracing::warn!(
                target: "neha::compute",
                event = "compute.settlement_write_failed",
                %computer,
                error = %error,
                force,
                "cannot write a Hosted Compute settlement row; the next tick retries the same span"
            );
            if force {
                // The session is about to be removed, so this slice can no
                // longer be retried from a boundary. Keep the finished row and
                // replay it on the next tick instead of losing billed time.
                self.queue_pending_local(row);
            }
            // The slice will be retried, but eligibility may still have
            // changed: a suspended Space must drain even while its local
            // ledger write is failing.
            return self.eligibility_refusal(snapshot.owner).await;
        }
        if billing_scope == ComputeBillingScope::Deployment {
            self.push_debit(&row).await;
        }
        self.commit_settlement(&computer, &snapshot, now, Some((delta_seconds, &charge)));
        self.eligibility_refusal(snapshot.owner).await
    }

    /// Checks eligibility for a settlement that has no caller.
    ///
    /// A store outage is not a reason to stop a paid Worker, and the refusal
    /// must never carry the owner's amounts because the Worker runtime relays
    /// it to whoever triggered the running action.
    async fn eligibility_refusal(&self, owner: Id) -> Option<ComputeRefusal> {
        match self.check_allowed(owner, owner).await {
            Ok(()) | Err(ComputeRefusal::StoreUnavailable) => None,
            Err(refusal) => Some(refusal.privacy_safe()),
        }
    }

    /// Advances a session's billing boundary after its slice was persisted.
    fn commit_settlement(
        &self,
        computer: &Id,
        snapshot: &ActiveSession,
        settled_at: Instant,
        charge: Option<(u64, &SliceCharge)>,
    ) {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(session) = sessions.get_mut(computer) else {
            return;
        };
        if session.session_id != snapshot.session_id {
            return;
        }
        session.settled = settled_at;
        if let Some((delta_seconds, charge)) = charge {
            session.boundary = snapshot.boundary + Duration::from_secs(delta_seconds);
            session.slice_index = snapshot.slice_index.saturating_add(1);
            session.segment_rate = charge.rate_micro_usd_per_hour;
            session.rate_known = true;
            session.segment_billed_seconds = charge.segment_billed_seconds;
            session.segment_billed_cost = charge.segment_billed_cost;
        }
    }

    /// Pushes one Deployment slice to the Control Plane and marks it synced.
    async fn push_debit(&self, row: &ComputeUsageRecordRow) {
        let (Some(delegated), Some(space_id)) = (&self.delegated, self.space_id) else {
            return;
        };
        let subject = match &self.subjects {
            Some(resolver) => match resolver.subject_for_user(row.owner_user_id).await {
                Ok(subject) => subject,
                Err(error) => {
                    self.unsynced_dirty.store(true, Ordering::SeqCst);
                    tracing::warn!(
                        target: "neha::compute",
                        event = "compute.subject_lookup_failed",
                        computer = %row.computer_id,
                        owner_id = %row.owner_user_id,
                        error = %error,
                        "deferred Hosted Compute credit debit because delegated subject lookup failed; reconciliation retries"
                    );
                    return;
                }
            },
            None => None,
        };
        let debit = ComputeUsageDebit {
            idempotency_key: row.idempotency_key.clone(),
            space_id,
            subject,
            computer_id: row.computer_id,
            session_id: row.session_id.clone(),
            slice_index: row.slice_index,
            duration_seconds: row.duration_seconds,
            rate_micro_usd_per_hour: row.rate_micro_usd_per_hour,
            cost_micro_usd: row.cost_micro_usd,
            created_at: row.created_at,
            month_key: row.month_key.clone(),
            day_key: row.day_key.clone(),
        };
        match delegated.record_compute_debit(debit).await {
            Ok(_) => {
                if let Err(error) = self.store.mark_compute_usage_synced(row.id).await {
                    self.unsynced_dirty.store(true, Ordering::SeqCst);
                    tracing::warn!(
                        target: "neha::compute",
                        event = "compute.settlement_mark_failed",
                        computer = %row.computer_id,
                        error = %error,
                        "cannot mark a Hosted Compute row synced; reconciliation retries"
                    );
                }
            }
            Err(error) => {
                self.unsynced_dirty.store(true, Ordering::SeqCst);
                tracing::warn!(
                    target: "neha::compute",
                    event = "compute.debit_deferred",
                    computer = %row.computer_id,
                    error = %error,
                    "deferred the Hosted Compute credit debit; reconciliation retries"
                );
            }
        }
    }

    /// Keeps one final slice whose rate was unknown when its channel ended.
    fn queue_pending_final(
        &self,
        snapshot: &ActiveSession,
        duration_seconds: u64,
        billed_at: Timestamp,
        computer: Id,
    ) {
        let entry = PendingFinalSlice {
            computer,
            session_id: snapshot.session_id.clone(),
            slice_index: snapshot.slice_index,
            created_at: billed_at.as_microseconds(),
            month_key: billed_at.utc_month_key(),
            day_key: billed_at.date(),
            owner: snapshot.owner,
            computer_name: snapshot.computer_name.clone(),
            is_default: snapshot.is_default,
            duration_seconds,
            billing_scope: if self.delegated.is_some() {
                ComputeBillingScope::Deployment
            } else {
                ComputeBillingScope::Space
            },
        };
        let mut pending = self
            .pending_final
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.len() >= MAX_PENDING_FINAL_SLICES {
            let dropped = pending.remove(0);
            tracing::warn!(
                target: "neha::compute",
                event = "compute.pending_final_dropped",
                computer = %dropped.computer,
                session_id = %dropped.session_id,
                duration_seconds = dropped.duration_seconds,
                "dropping the oldest unverified Hosted Compute slice at the cap"
            );
        }
        pending.push(entry);
    }

    /// Writes the final slices collected during a Control Plane outage once
    /// the rate is readable again.
    async fn flush_pending_final(&self) {
        let pending = {
            let mut pending = self
                .pending_final
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if pending.is_empty() {
                return;
            }
            std::mem::take(&mut *pending)
        };
        let Ok(policy) = self.policy_result().await else {
            // Still offline: put every slice back and retry on the next tick.
            let mut queue = self
                .pending_final
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            queue.extend(pending);
            return;
        };
        for entry in pending {
            let row = ComputeUsageRecordRow {
                id: Id::new(),
                idempotency_key: format!(
                    "compute:{}:{}:{}",
                    self.space_key(),
                    entry.session_id,
                    entry.slice_index
                ),
                created_at: entry.created_at,
                month_key: entry.month_key.clone(),
                day_key: entry.day_key.clone(),
                owner_user_id: entry.owner,
                computer_id: entry.computer,
                computer_name: entry.computer_name.clone(),
                is_default: entry.is_default,
                session_id: entry.session_id.clone(),
                slice_index: entry.slice_index,
                duration_seconds: entry.duration_seconds,
                billing_scope: entry.billing_scope,
                rate_micro_usd_per_hour: policy.rate_micro_usd_per_hour,
                cost_micro_usd: calculate_compute_cost_micro_usd(
                    entry.duration_seconds,
                    policy.rate_micro_usd_per_hour,
                ),
                deployment_synced: entry.billing_scope == ComputeBillingScope::Space,
            };
            if let Err(error) = self.store.record_compute_usage(row.clone()).await {
                tracing::warn!(
                    target: "neha::compute",
                    event = "compute.pending_final_write_failed",
                    computer = %row.computer_id,
                    error = %error,
                    "cannot write a deferred final Hosted Compute slice; keeping it for the next tick"
                );
                self.pending_final
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(entry);
                continue;
            }
            if row.billing_scope == ComputeBillingScope::Deployment {
                self.push_debit(&row).await;
            }
        }
    }

    /// Keeps one settled row whose local ledger write failed while its session
    /// was closing.
    fn queue_pending_local(&self, row: ComputeUsageRecordRow) {
        let mut pending = self
            .pending_local
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.len() >= MAX_PENDING_LOCAL_ROWS {
            let dropped = pending.remove(0);
            tracing::warn!(
                target: "neha::compute",
                event = "compute.pending_local_dropped",
                computer = %dropped.computer_id,
                session_id = %dropped.session_id,
                slice_index = dropped.slice_index,
                duration_seconds = dropped.duration_seconds,
                "dropping the oldest unwritten Hosted Compute settlement at the cap"
            );
        }
        pending.push(row);
    }

    /// Writes the settled rows a store outage deferred, then pushes their
    /// Control Plane debits. The idempotency key makes a replay that already
    /// landed harmless.
    async fn flush_pending_local(&self) {
        let pending = {
            let mut pending = self
                .pending_local
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if pending.is_empty() {
                return;
            }
            std::mem::take(&mut *pending)
        };
        for row in pending {
            if let Err(error) = self.store.record_compute_usage(row.clone()).await {
                tracing::warn!(
                    target: "neha::compute",
                    event = "compute.pending_local_write_failed",
                    computer = %row.computer_id,
                    error = %error,
                    "cannot write a deferred Hosted Compute settlement; keeping it for the next tick"
                );
                self.pending_local
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(row);
                continue;
            }
            if row.billing_scope == ComputeBillingScope::Deployment {
                self.push_debit(&row).await;
            }
        }
    }

    /// Returns whether either pending shutdown queue still holds unwritten slices.
    fn pending_queue_non_empty(&self) -> (bool, bool) {
        let has_final = !self
            .pending_final
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty();
        let has_local = !self
            .pending_local
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty();
        (has_final, has_local)
    }

    /// Summarizes remaining unwritten slices and total unbilled seconds per queue.
    fn pending_queue_summary(&self) -> (usize, u64, usize, u64) {
        let (final_slices, final_seconds) = {
            let pending = self
                .pending_final
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let seconds = pending.iter().fold(0_u64, |acc, entry| {
                acc.saturating_add(entry.duration_seconds)
            });
            (pending.len(), seconds)
        };
        let (local_slices, local_seconds) = {
            let pending = self
                .pending_local
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let seconds = pending
                .iter()
                .fold(0_u64, |acc, row| acc.saturating_add(row.duration_seconds));
            (pending.len(), seconds)
        };
        (final_slices, final_seconds, local_slices, local_seconds)
    }

    /// The identifier the idempotency key names; Space-scoped billing uses `space`.
    fn space_key(&self) -> String {
        if self.delegated.is_none() {
            return "space".to_owned();
        }
        self.space_id
            .map_or_else(|| "space".to_owned(), |space_id| space_id.to_string())
    }

    /// Re-checks every running Hosted Computer after another resource spent
    /// the shared credit or Member limit.
    ///
    /// The Model ledger calls this through the Worker manager when a debit
    /// lands, so a Computer stops on the same event that spent the last
    /// credit instead of waiting for its next 60-second slice. The refusals are
    /// privacy-safe: the manager relays them to shared-Bot callers.
    pub async fn check_all_running(
        &self,
        owners: Option<&std::collections::HashSet<Id>>,
    ) -> Vec<(Id, ComputeRefusal)> {
        let sessions: Vec<(Id, Id)> = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(_, session)| owners.is_none_or(|owners| owners.contains(&session.owner)))
            .map(|(computer, session)| (*computer, session.owner))
            .collect();
        let mut refusals = Vec::new();
        for (computer, owner) in sessions {
            match self.check_allowed(owner, owner).await {
                Ok(()) | Err(ComputeRefusal::StoreUnavailable) => {}
                Err(refusal) => refusals.push((computer, refusal.privacy_safe())),
            }
        }
        refusals
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use neha::surface::AccountCreditSummary;

    use super::*;
    use crate::home::Home;
    use crate::seam::{
        BoxFuture, DeploymentModelCatalog, DeploymentModelRuntime, DeploymentUsageDebit,
    };
    use neha_record::billing::{ComputeBillingScope, StoredQuotaPolicy, build_credit_summary};
    use neha_record::state::State;

    #[test]
    fn slice_segment_charges_match_one_exact_calculation() {
        // Seven 13-second slices at $0.10/hr must charge exactly as 91 seconds.
        let rate = 100_000;
        let mut seconds = 0;
        let mut cost = 0;
        for _ in 0..7 {
            let charge = charge_slice(rate, seconds, cost, rate, 13);
            seconds = charge.segment_billed_seconds;
            cost = charge.segment_billed_cost;
        }
        assert_eq!(seconds, 91);
        assert_eq!(cost, calculate_compute_cost_micro_usd(91, 100_000));
        assert_eq!(cost, 2_528);

        // A mid-segment reprice starts a fresh segment from the boundary.
        let before = cost;
        let repriced = charge_slice(100_000, seconds, cost, 250_000, 20);
        assert_eq!(repriced.rate_micro_usd_per_hour, 250_000);
        assert_eq!(
            repriced.cost_micro_usd,
            calculate_compute_cost_micro_usd(20, 250_000)
        );
        assert_eq!(
            before + repriced.cost_micro_usd,
            calculate_compute_cost_micro_usd(91, 100_000)
                + calculate_compute_cost_micro_usd(20, 250_000)
        );

        // Free records duration without a charge.
        let free = charge_slice(0, 0, 0, 0, 3600);
        assert_eq!(free.segment_billed_seconds, 3600);
        assert_eq!(free.cost_micro_usd, 0);
    }

    struct StubDelegated {
        space_id: Id,
        rate: u64,
        paused: bool,
        policy_ok: AtomicBool,
        /// Optional countdown of transient `compute_policy` failures before succeeding.
        fail_policy_calls: std::sync::atomic::AtomicUsize,
        exhausted: AtomicBool,
        suspended: AtomicBool,
        debit_ok: AtomicBool,
        debits: Mutex<Vec<ComputeUsageDebit>>,
        /// When armed, the next policy read announces that it started and then
        /// waits for its release notify, so a test can interleave a connection
        /// with a settlement that already took its snapshot.
        policy_gate: Mutex<Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
    }

    impl DelegatedModels for StubDelegated {
        fn catalog(
            &self,
            _space_id: Id,
            _subject: Option<String>,
        ) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>> {
            Box::pin(async { Ok(DeploymentModelCatalog::default()) })
        }

        fn resolve_runtime(
            &self,
            _space_id: Id,
            _model_id: Id,
        ) -> BoxFuture<'_, Result<Option<DeploymentModelRuntime>, String>> {
            Box::pin(async { Ok(None) })
        }

        fn account_credit(
            &self,
            _space_id: Id,
            _subject: Option<String>,
        ) -> BoxFuture<'_, Result<Option<AccountCreditSummary>, String>> {
            let exhausted = self.exhausted.load(Ordering::SeqCst);
            let suspended = self.suspended.load(Ordering::SeqCst);
            Box::pin(async move {
                Ok(Some(if exhausted {
                    build_credit_summary(1_000, 1_000, suspended, false)
                } else {
                    build_credit_summary(1_000_000_000, 0, suspended, false)
                }))
            })
        }

        fn record_debit(&self, _debit: DeploymentUsageDebit) -> BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }

        fn compute_policy(&self, _space_id: Id) -> BoxFuture<'_, Result<ComputePolicy, String>> {
            let remaining = self.fail_policy_calls.load(Ordering::SeqCst);
            if remaining > 0
                && self
                    .fail_policy_calls
                    .compare_exchange(remaining, remaining - 1, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            {
                return Box::pin(async { Err("transient host db outage".to_owned()) });
            }
            if !self.policy_ok.load(Ordering::SeqCst) {
                return Box::pin(async { Err("host db unreachable".to_owned()) });
            }
            let gate = self
                .policy_gate
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            let policy = ComputePolicy {
                rate_micro_usd_per_hour: self.rate,
                paused: self.paused,
            };
            Box::pin(async move {
                if let Some((entered, release)) = gate {
                    entered.notify_one();
                    release.notified().await;
                }
                Ok(policy)
            })
        }

        fn record_compute_debit(
            &self,
            debit: ComputeUsageDebit,
        ) -> BoxFuture<'_, Result<AccountCreditSummary, String>> {
            let ok = self.debit_ok.load(Ordering::SeqCst);
            self.debits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(debit);
            Box::pin(async move {
                if ok {
                    Ok(build_credit_summary(1_000_000_000, 1_000, false, false))
                } else {
                    Err("host db unreachable".to_owned())
                }
            })
        }
    }

    /// A monotonic test clock: advancing it is the only way elapsed time moves.
    struct TestClock {
        base: Instant,
        offset_micros: AtomicU64,
    }

    impl TestClock {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                base: Instant::now(),
                offset_micros: AtomicU64::new(0),
            })
        }

        fn advance(&self, duration: Duration) {
            let micros = u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
            self.offset_micros.fetch_add(micros, Ordering::SeqCst);
        }
    }

    impl MeterClock for TestClock {
        fn now(&self) -> Instant {
            self.base + Duration::from_micros(self.offset_micros.load(Ordering::SeqCst))
        }
    }

    async fn fixture() -> (
        tempfile::TempDir,
        Store,
        SharedState,
        Arc<StubDelegated>,
        Arc<TestClock>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path().join("space")).unwrap();
        let store = Store::open(&home).await.unwrap();
        let state = SharedState::from_state(State::default());
        let space_id = Id::new();
        let delegated = Arc::new(StubDelegated {
            space_id,
            rate: 60_000,
            paused: false,
            policy_ok: AtomicBool::new(true),
            fail_policy_calls: std::sync::atomic::AtomicUsize::new(0),
            exhausted: AtomicBool::new(false),
            suspended: AtomicBool::new(false),
            debit_ok: AtomicBool::new(true),
            debits: Mutex::new(Vec::new()),
            policy_gate: Mutex::new(None),
        });
        (dir, store, state, delegated, TestClock::new())
    }

    fn advance(clock: &TestClock, seconds: u64) {
        clock.advance(Duration::from_secs(seconds));
    }

    #[tokio::test]
    async fn settlement_is_idempotent_and_reconciles_a_deferred_debit() {
        let (_dir, store, state, delegated, clock) = fixture().await;
        let space_id = delegated.space_id;
        *delegated.debits.lock().unwrap() = Vec::new();
        delegated.debit_ok.store(false, Ordering::SeqCst);
        let meter: Arc<dyn DelegatedModels> = delegated.clone();
        let meter = ComputeMeter::with_clock(
            store.backend(),
            state,
            Some(space_id),
            Some(meter),
            None,
            ComputePolicy::free(),
            Duration::ZERO,
            Arc::clone(&clock) as Arc<dyn MeterClock>,
        );
        let owner = Id::new();
        let computer = Id::new();
        let _ = meter
            .on_connected(computer, owner, "Default Computer".to_owned(), true, || {
                true
            })
            .await;
        assert!(meter.awake_since(computer).is_some());
        advance(&clock, 90);

        assert!(meter.settle_due().await.is_empty());
        let rows = store.compute_usage_records(None, None).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].duration_seconds, 90);
        assert_eq!(rows[0].cost_micro_usd, 1_500); // 90s at $0.06/hr
        assert_eq!(rows[0].billing_scope, ComputeBillingScope::Deployment);
        assert!(!rows[0].deployment_synced);
        // Settlement's admission check also retries the unsynced row; every
        // attempt carries the same idempotency key.
        let first_key = rows[0].idempotency_key.clone();
        {
            let debits = delegated.debits.lock().unwrap();
            assert!(!debits.is_empty());
            assert!(
                debits
                    .iter()
                    .all(|debit| debit.idempotency_key == first_key)
            );
        }

        // A due tick with no whole second elapsed bills nothing, so repeated
        // ticks cannot double-debit.
        clock.advance(Duration::from_micros(500_000));
        assert!(meter.settle_due().await.is_empty());
        assert_eq!(
            store.compute_usage_records(None, None).await.unwrap().len(),
            1
        );

        // The deferred debit replays under the same idempotency key.
        let unsynced = store.unsynced_compute_usage().await.unwrap();
        assert_eq!(
            unsynced.iter().map(|row| row.cost_micro_usd).sum::<u64>(),
            1_500
        );
        delegated.debit_ok.store(true, Ordering::SeqCst);
        meter.reconcile_unsynced().await;
        assert!(store.unsynced_compute_usage().await.unwrap().is_empty());
        let debits = delegated.debits.lock().unwrap();
        assert!(debits.len() >= 2);
        assert!(
            debits
                .iter()
                .all(|debit| debit.idempotency_key == first_key)
        );
        assert!(debits.iter().all(|debit| debit.duration_seconds == 90));
    }

    #[tokio::test]
    async fn disconnect_settles_the_final_slice_and_closes_the_session() {
        let (_dir, store, state, delegated, clock) = fixture().await;
        let space_id = delegated.space_id;
        let meter: Arc<dyn DelegatedModels> = delegated.clone();
        let meter = ComputeMeter::with_clock(
            store.backend(),
            state,
            Some(space_id),
            Some(meter),
            None,
            ComputePolicy::free(),
            Duration::from_secs(3_600),
            Arc::clone(&clock) as Arc<dyn MeterClock>,
        );
        let owner = Id::new();
        let computer = Id::new();
        let _ = meter
            .on_connected(computer, owner, "Default Computer".to_owned(), true, || {
                true
            })
            .await;
        advance(&clock, 30);
        // The slice interval has not elapsed, so only the disconnect settles.
        assert!(meter.settle_due().await.is_empty());
        assert_eq!(meter.on_disconnected(computer, None).await, None);
        let rows = store
            .compute_usage_records(None, Some(owner))
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].duration_seconds, 30);
        assert_eq!(rows[0].owner_user_id, owner);
        assert_eq!(rows[0].cost_micro_usd, 500);
        assert!(meter.awake_since(computer).is_none());
        assert!(meter.on_disconnected(computer, None).await.is_none());
    }

    #[tokio::test]
    async fn a_flush_keeps_a_session_that_connects_while_it_is_settling() {
        let (_dir, store, state, delegated, clock) = fixture().await;
        let space_id = delegated.space_id;
        let meter = ComputeMeter::with_clock(
            store.backend(),
            state,
            Some(space_id),
            Some(Arc::clone(&delegated) as Arc<dyn DelegatedModels>),
            None,
            ComputePolicy::free(),
            Duration::ZERO,
            Arc::clone(&clock) as Arc<dyn MeterClock>,
        );
        let owner = Id::new();
        let early = Id::new();
        let late = Id::new();
        let _ = meter
            .on_connected(early, owner, "Default Computer".to_owned(), true, || true)
            .await;
        advance(&clock, 30);

        // Hold the flush inside the first settlement's policy read: its
        // snapshot is already taken, so a connection that finishes its
        // handshake now is exactly the session an unconditional clear would
        // silently drop.
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        *delegated
            .policy_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((Arc::clone(&entered), Arc::clone(&release)));
        let flushing = tokio::spawn({
            let meter = Arc::clone(&meter);
            async move { meter.flush_all().await }
        });
        entered.notified().await;
        let _ = meter
            .on_connected(late, owner, "Late Computer".to_owned(), false, || true)
            .await;
        assert!(meter.awake_since(late).is_some());
        release.notify_one();
        flushing.await.unwrap();

        assert!(
            meter.awake_since(early).is_none(),
            "the flushed session was settled and closed"
        );
        assert!(
            meter.awake_since(late).is_some(),
            "a session opened during the flush must not be cleared"
        );
        let rows = store
            .compute_usage_records(None, Some(owner))
            .await
            .unwrap();
        assert!(
            rows.iter()
                .any(|row| row.computer_id == early && row.duration_seconds == 30),
            "the session present at the snapshot is settled"
        );
        assert!(
            !rows.iter().any(|row| row.computer_id == late),
            "the flush does not invent a slice for a session it never snapshotted"
        );

        // The surviving session is still billed by the next flush.
        advance(&clock, 20);
        meter.flush_all().await;
        assert!(meter.awake_since(late).is_none());
        let rows = store
            .compute_usage_records(None, Some(owner))
            .await
            .unwrap();
        assert!(
            rows.iter()
                .any(|row| row.computer_id == late && row.duration_seconds == 20),
            "a later flush settles the session that arrived mid-flight"
        );
    }

    #[tokio::test]
    async fn admission_uses_merged_member_spend_and_owner_privacy() {
        let (_dir, store, state, _delegated, _clock) = fixture().await;
        // Single-Space Hosted Deployment (no multi-Space Account credit):
        // Hosted Compute counts toward the Computer owner's Space monthly limit.
        let meter = ComputeMeter::new(
            store.backend(),
            state,
            None,
            None,
            None,
            ComputePolicy {
                rate_micro_usd_per_hour: 60_000,
                paused: false,
            },
        );
        let owner = Id::new();
        let other = Id::new();
        let computer = Id::new();
        store
            .set_quota_policy(&StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(1_500),
                ..StoredQuotaPolicy::default()
            })
            .await
            .unwrap();
        let now = Timestamp::now();
        store
            .record_compute_usage(ComputeUsageRecordRow {
                id: Id::new(),
                idempotency_key: "compute:space:test:0".to_owned(),
                created_at: now.as_microseconds(),
                month_key: now.utc_month_key(),
                day_key: now.date(),
                owner_user_id: owner,
                computer_id: computer,
                computer_name: "Default Computer".to_owned(),
                is_default: true,
                session_id: "session".to_owned(),
                slice_index: 0,
                duration_seconds: 90,
                billing_scope: ComputeBillingScope::Space,
                rate_micro_usd_per_hour: 60_000,
                cost_micro_usd: 1_500,
                deployment_synced: true,
            })
            .await
            .unwrap();

        let recipient = meter.check_allowed(owner, other).await.unwrap_err();
        assert!(matches!(
            recipient,
            ComputeRefusal::OwnerLimitExceeded {
                for_owner: false,
                ..
            }
        ));
        assert!(recipient.message().contains("ask the Computer's owner"));
        let own = meter.check_allowed(owner, owner).await.unwrap_err();
        assert!(matches!(
            own,
            ComputeRefusal::OwnerLimitExceeded {
                for_owner: true,
                ..
            }
        ));
        assert!(own.message().contains("$0.0015"));
    }

    #[tokio::test]
    async fn a_failed_policy_read_defers_its_slice_instead_of_billing_free() {
        let (_dir, store, state, delegated, clock) = fixture().await;
        let space_id = delegated.space_id;
        let meter: Arc<dyn DelegatedModels> = delegated.clone();
        let meter = ComputeMeter::with_clock(
            store.backend(),
            state,
            Some(space_id),
            Some(meter),
            None,
            ComputePolicy::free(),
            Duration::ZERO,
            Arc::clone(&clock) as Arc<dyn MeterClock>,
        );
        let owner = Id::new();
        let computer = Id::new();
        let _ = meter
            .on_connected(computer, owner, "Default Computer".to_owned(), true, || {
                true
            })
            .await;
        advance(&clock, 90);

        delegated.policy_ok.store(false, Ordering::SeqCst);
        assert!(meter.settle_due().await.is_empty());
        assert!(
            store
                .compute_usage_records(None, None)
                .await
                .unwrap()
                .is_empty(),
            "an unknown rate must never become an immutable Free row"
        );

        delegated.policy_ok.store(true, Ordering::SeqCst);
        assert!(meter.settle_due().await.is_empty());
        let rows = store.compute_usage_records(None, None).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].duration_seconds, 90);
        assert_eq!(rows[0].rate_micro_usd_per_hour, 60_000);
        assert_eq!(rows[0].cost_micro_usd, 1_500);
    }

    #[tokio::test]
    async fn a_paused_connection_is_refused_before_its_first_slice() {
        let (_dir, store, state, delegated, _clock) = fixture().await;
        let space_id = delegated.space_id;
        let meter: Arc<dyn DelegatedModels> = delegated.clone();
        let meter = ComputeMeter::new(
            store.backend(),
            state.clone(),
            Some(space_id),
            Some(meter),
            None,
            ComputePolicy::free(),
        );
        let refused = meter
            .on_connected(
                Id::new(),
                Id::new(),
                "Default Computer".to_owned(),
                true,
                || true,
            )
            .await;
        assert!(
            refused.is_some_and(|connected| connected.refusal.is_none()),
            "a Free policy admits the first connection"
        );

        // A pause that arrives between connections is seen at the handshake.
        let computer = Id::new();
        let paused = Arc::new(StubDelegated {
            space_id,
            rate: 60_000,
            paused: true,
            policy_ok: AtomicBool::new(true),
            fail_policy_calls: std::sync::atomic::AtomicUsize::new(0),
            exhausted: AtomicBool::new(false),
            suspended: AtomicBool::new(false),
            debit_ok: AtomicBool::new(true),
            debits: Mutex::new(Vec::new()),
            policy_gate: Mutex::new(None),
        });
        let paused_meter = ComputeMeter::new(
            store.backend(),
            state,
            Some(space_id),
            Some(paused),
            None,
            ComputePolicy::free(),
        );
        assert!(matches!(
            paused_meter
                .on_connected(
                    computer,
                    Id::new(),
                    "Default Computer".to_owned(),
                    true,
                    || true
                )
                .await
                .and_then(|connected| connected.refusal),
            Some(ComputeRefusal::Paused)
        ));
    }

    #[tokio::test]
    async fn check_all_running_finds_a_computer_whose_credit_just_ran_out() {
        let (_dir, store, state, delegated, _clock) = fixture().await;
        let space_id = delegated.space_id;
        let meter: Arc<dyn DelegatedModels> = delegated.clone();
        let meter = ComputeMeter::new(
            store.backend(),
            state,
            Some(space_id),
            Some(meter),
            None,
            ComputePolicy::free(),
        );
        let owner = Id::new();
        let computer = Id::new();
        let _ = meter
            .on_connected(computer, owner, "Default Computer".to_owned(), true, || {
                true
            })
            .await;
        assert!(meter.check_all_running(None).await.is_empty());

        delegated.exhausted.store(true, Ordering::SeqCst);
        let refusals = meter.check_all_running(None).await;
        assert_eq!(refusals.len(), 1);
        assert_eq!(refusals[0].0, computer);
        assert!(matches!(
            refusals[0].1,
            ComputeRefusal::AccountCreditExhausted { .. }
        ));
        assert!(refusals[0].1.message().contains("credits are exhausted"));
    }

    #[tokio::test]
    async fn an_initial_policy_outage_never_writes_a_final_free_row() {
        let (_dir, store, state, delegated, clock) = fixture().await;
        let space_id = delegated.space_id;
        let meter: Arc<dyn DelegatedModels> = delegated.clone();
        let meter = ComputeMeter::with_clock(
            store.backend(),
            state,
            Some(space_id),
            Some(meter),
            None,
            ComputePolicy::free(),
            Duration::from_secs(3_600),
            Arc::clone(&clock) as Arc<dyn MeterClock>,
        );
        delegated.policy_ok.store(false, Ordering::SeqCst);
        let computer = Id::new();
        let _ = meter
            .on_connected(
                computer,
                Id::new(),
                "Default Computer".to_owned(),
                true,
                || true,
            )
            .await;
        advance(&clock, 30);

        assert!(meter.on_disconnected(computer, None).await.is_none());
        assert!(
            store
                .compute_usage_records(None, None)
                .await
                .unwrap()
                .is_empty(),
            "a session whose rate was never known must not record a guessed Free slice"
        );

        // The deferred final slice lands at the authoritative rate once the
        // Control Plane answers; it is not silently dropped.
        delegated.policy_ok.store(true, Ordering::SeqCst);
        assert!(meter.settle_due().await.is_empty());
        let rows = store.compute_usage_records(None, None).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].duration_seconds, 30);
        assert_eq!(rows[0].rate_micro_usd_per_hour, 60_000);
        assert_eq!(rows[0].cost_micro_usd, 500);
    }

    #[tokio::test]
    async fn a_free_worker_still_drains_when_the_space_is_suspended() {
        let (_dir, store, state, _delegated, clock) = fixture().await;
        let space_id = Id::new();
        let free = Arc::new(StubDelegated {
            space_id,
            rate: 0,
            paused: false,
            policy_ok: AtomicBool::new(true),
            fail_policy_calls: std::sync::atomic::AtomicUsize::new(0),
            exhausted: AtomicBool::new(false),
            suspended: AtomicBool::new(false),
            debit_ok: AtomicBool::new(true),
            debits: Mutex::new(Vec::new()),
            policy_gate: Mutex::new(None),
        });
        let meter: Arc<dyn DelegatedModels> = free.clone();
        let meter = ComputeMeter::with_clock(
            store.backend(),
            state,
            Some(space_id),
            Some(meter),
            None,
            ComputePolicy::free(),
            Duration::ZERO,
            Arc::clone(&clock) as Arc<dyn MeterClock>,
        );
        let computer = Id::new();
        let _ = meter
            .on_connected(
                computer,
                Id::new(),
                "Default Computer".to_owned(),
                true,
                || true,
            )
            .await;
        free.suspended.store(true, Ordering::SeqCst);
        advance(&clock, 60);
        let refusals = meter.settle_due().await;
        assert_eq!(refusals.len(), 1);
        assert_eq!(refusals[0].0, computer);
        assert!(matches!(
            refusals[0].1,
            ComputeRefusal::AccountSuspended { .. }
        ));
    }

    #[tokio::test]
    async fn a_replaced_channel_cannot_settle_the_new_session() {
        let (_dir, store, state, delegated, clock) = fixture().await;
        let space_id = delegated.space_id;
        let meter: Arc<dyn DelegatedModels> = delegated.clone();
        let meter = ComputeMeter::with_clock(
            store.backend(),
            state,
            Some(space_id),
            Some(meter),
            None,
            ComputePolicy::free(),
            Duration::from_secs(3_600),
            Arc::clone(&clock) as Arc<dyn MeterClock>,
        );
        let owner = Id::new();
        let computer = Id::new();
        let first = meter
            .on_connected(computer, owner, "Default Computer".to_owned(), true, || {
                true
            })
            .await
            .expect("the first channel is current");
        advance(&clock, 30);

        // A second channel replaces the first; the replacement settles the
        // first session's tail and takes ownership of the Computer.
        let second = meter
            .on_connected(computer, owner, "Default Computer".to_owned(), true, || {
                true
            })
            .await
            .expect("the second channel is current");
        assert!(meter.awake_since(computer).is_some());
        // The stale handler for the replaced channel must become a no-op.
        assert!(
            meter
                .on_disconnected(computer, Some(&first.session_id))
                .await
                .is_none()
        );
        assert!(meter.awake_since(computer).is_some());
        let rows = store.compute_usage_records(None, None).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].duration_seconds, 30);

        assert!(
            meter
                .on_disconnected(computer, Some(&second.session_id))
                .await
                .is_none()
        );
        assert!(meter.awake_since(computer).is_none());
    }

    /// A Control Plane pricing seam that answers with a fixed rate.
    struct StubPricing {
        rate: u64,
        paused: bool,
    }

    impl HostedComputePricing for StubPricing {
        fn compute_policy(&self, _space_id: Id) -> BoxFuture<'_, Result<ComputePolicy, String>> {
            let policy = ComputePolicy {
                rate_micro_usd_per_hour: self.rate,
                paused: self.paused,
            };
            Box::pin(async move { Ok(policy) })
        }
    }

    #[tokio::test]
    async fn the_pricing_seam_outranks_the_delegated_policy() {
        let (_dir, store, state, delegated, clock) = fixture().await;
        let space_id = delegated.space_id;
        // The DelegatedModels stub would answer $0.06/hr; the Control Plane
        // row says $0.12/hr and must win for both kinds of Hosted deployment.
        let meter = ComputeMeter::with_clock(
            store.backend(),
            state,
            Some(space_id),
            Some(delegated.clone() as Arc<dyn DelegatedModels>),
            Some(Arc::new(StubPricing {
                rate: 120_000,
                paused: false,
            })),
            ComputePolicy::free(),
            Duration::ZERO,
            Arc::clone(&clock) as Arc<dyn MeterClock>,
        );
        let computer = Id::new();
        meter
            .on_connected(
                computer,
                Id::new(),
                "Default Computer".to_owned(),
                true,
                || true,
            )
            .await
            .expect("the only channel is current");
        advance(&clock, 60);
        assert!(meter.settle_due().await.is_empty());

        let rows = store.compute_usage_records(None, None).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].rate_micro_usd_per_hour, 120_000);
        assert_eq!(rows[0].cost_micro_usd, 2_000);
    }

    #[tokio::test]
    async fn a_stale_channel_does_not_close_the_surviving_session() {
        let (_dir, store, state, delegated, clock) = fixture().await;
        let space_id = delegated.space_id;
        let meter = ComputeMeter::with_clock(
            store.backend(),
            state,
            Some(space_id),
            Some(delegated.clone() as Arc<dyn DelegatedModels>),
            None,
            ComputePolicy::free(),
            Duration::ZERO,
            Arc::clone(&clock) as Arc<dyn MeterClock>,
        );
        let owner = Id::new();
        let computer = Id::new();
        meter
            .on_connected(computer, owner, "Default Computer".to_owned(), true, || {
                true
            })
            .await
            .expect("the first channel is current");
        advance(&clock, 30);

        // The older channel reaches handshaking after it was replaced: it must
        // be a no-op, not a replay that settles and removes the live session.
        assert!(
            meter
                .on_connected(computer, owner, "Default Computer".to_owned(), true, || {
                    false
                })
                .await
                .is_none()
        );
        assert!(meter.awake_since(computer).is_some());
        assert!(
            store
                .compute_usage_records(None, None)
                .await
                .unwrap()
                .is_empty(),
            "a stale handshake must not settle the live session"
        );

        advance(&clock, 30);
        assert!(meter.on_disconnected(computer, None).await.is_none());
        let rows = store.compute_usage_records(None, None).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].duration_seconds, 60);
    }

    #[tokio::test]
    async fn settle_due_replays_a_deferred_debit_on_the_next_tick() {
        let (_dir, store, state, delegated, clock) = fixture().await;
        let space_id = delegated.space_id;
        delegated.debit_ok.store(false, Ordering::SeqCst);
        let meter = ComputeMeter::with_clock(
            store.backend(),
            state,
            Some(space_id),
            Some(delegated.clone() as Arc<dyn DelegatedModels>),
            None,
            ComputePolicy::free(),
            Duration::ZERO,
            Arc::clone(&clock) as Arc<dyn MeterClock>,
        );
        let computer = Id::new();
        meter
            .on_connected(
                computer,
                Id::new(),
                "Default Computer".to_owned(),
                true,
                || true,
            )
            .await
            .expect("the only channel is current");
        advance(&clock, 90);

        // The first tick writes the slice but defers its debit.
        assert!(meter.settle_due().await.is_empty());
        let unsynced = store.unsynced_compute_usage().await.unwrap();
        assert_eq!(
            unsynced.iter().map(|row| row.cost_micro_usd).sum::<u64>(),
            1_500
        );
        assert!(meter.unsynced_dirty.load(Ordering::SeqCst));

        // Without a due slice, a dirty tick still replays the row: a $0 slice
        // would otherwise never be retried while the Worker stays idle.
        delegated.debit_ok.store(true, Ordering::SeqCst);
        assert!(meter.settle_due().await.is_empty());
        assert!(store.unsynced_compute_usage().await.unwrap().is_empty());
        assert!(!meter.unsynced_dirty.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_settled_row_deferred_by_a_store_outage_is_written_on_the_next_tick() {
        let (_dir, store, state, delegated, _clock) = fixture().await;
        let space_id = delegated.space_id;
        let meter = ComputeMeter::new_with_settle_interval(
            store.backend(),
            state,
            Some(space_id),
            Some(delegated.clone() as Arc<dyn DelegatedModels>),
            None,
            ComputePolicy::free(),
            Duration::from_secs(3_600),
        );
        let now = Timestamp::now();
        // The session ended at disconnect, so a retry cannot come from a
        // boundary: only the in-memory row keeps the billed time.
        let row = ComputeUsageRecordRow {
            id: Id::new(),
            idempotency_key: "compute:space:deferred:0".to_owned(),
            created_at: now.as_microseconds(),
            month_key: now.utc_month_key(),
            day_key: now.date(),
            owner_user_id: Id::new(),
            computer_id: Id::new(),
            computer_name: "Default Computer".to_owned(),
            is_default: true,
            session_id: "deferred".to_owned(),
            slice_index: 0,
            duration_seconds: 45,
            billing_scope: ComputeBillingScope::Deployment,
            rate_micro_usd_per_hour: 60_000,
            cost_micro_usd: 750,
            deployment_synced: false,
        };
        meter.queue_pending_local(row);
        assert!(
            store
                .compute_usage_records(None, None)
                .await
                .unwrap()
                .is_empty()
        );

        assert!(meter.settle_due().await.is_empty());
        let rows = store.compute_usage_records(None, None).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].duration_seconds, 45);
        assert_eq!(rows[0].cost_micro_usd, 750);
    }

    #[tokio::test]
    async fn flush_all_settles_every_open_session_before_the_store_closes() {
        let (_dir, store, state, delegated, clock) = fixture().await;
        let space_id = delegated.space_id;
        let meter = ComputeMeter::with_clock(
            store.backend(),
            state,
            Some(space_id),
            Some(delegated.clone() as Arc<dyn DelegatedModels>),
            None,
            ComputePolicy::free(),
            Duration::from_secs(3_600),
            Arc::clone(&clock) as Arc<dyn MeterClock>,
        );
        let first = Id::new();
        let second = Id::new();
        for computer in [first, second] {
            meter
                .on_connected(
                    computer,
                    Id::new(),
                    "Default Computer".to_owned(),
                    true,
                    || true,
                )
                .await
                .expect("the only channel is current");
        }
        advance(&clock, 30);

        meter.flush_all().await;
        assert!(meter.awake_since(first).is_none());
        assert!(meter.awake_since(second).is_none());
        let rows = store.compute_usage_records(None, None).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.duration_seconds == 30));
        assert!(rows.iter().all(|row| row.cost_micro_usd == 500));
    }

    #[tokio::test]
    async fn a_shutdown_fence_refuses_a_late_handshake() {
        let (_dir, store, state, delegated, _clock) = fixture().await;
        let space_id = delegated.space_id;
        let meter = ComputeMeter::new_with_settle_interval(
            store.backend(),
            state,
            Some(space_id),
            Some(delegated as Arc<dyn DelegatedModels>),
            None,
            ComputePolicy::free(),
            Duration::from_secs(3_600),
        );
        let computer = Id::new();
        meter
            .on_connected(
                computer,
                Id::new(),
                "Default Computer".to_owned(),
                true,
                || true,
            )
            .await
            .expect("the first channel is current");
        meter.stop_accepting();
        assert!(
            meter
                .on_connected(
                    Id::new(),
                    Id::new(),
                    "Late Computer".to_owned(),
                    true,
                    || true,
                )
                .await
                .is_none(),
            "a handler that outlives the shutdown wait must not open a new session"
        );
        // The existing session remains for the final flush; only new sessions
        // are refused.
        assert!(meter.awake_since(computer).is_some());
    }

    #[tokio::test]
    async fn a_handshake_waiting_on_policy_loses_the_race_with_shutdown() {
        let (_dir, store, state, delegated, _clock) = fixture().await;
        let space_id = delegated.space_id;
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        *delegated
            .policy_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((Arc::clone(&entered), Arc::clone(&release)));
        let meter = ComputeMeter::new_with_settle_interval(
            store.backend(),
            state,
            Some(space_id),
            Some(delegated as Arc<dyn DelegatedModels>),
            None,
            ComputePolicy::free(),
            Duration::from_secs(3_600),
        );
        let computer = Id::new();
        let handshake = {
            let meter = Arc::clone(&meter);
            tokio::spawn(async move {
                meter
                    .on_connected(
                        computer,
                        Id::new(),
                        "Late Computer".to_owned(),
                        true,
                        || true,
                    )
                    .await
            })
        };
        entered.notified().await;
        meter.stop_accepting();
        release.notify_one();
        assert!(
            handshake.await.unwrap().is_none(),
            "a handshake already waiting on the policy must observe the fence"
        );
        assert!(meter.awake_since(computer).is_none());
    }

    #[tokio::test]
    async fn flush_all_retries_transient_failure_and_logs_error_when_slices_drop() {
        use tracing::Subscriber;
        use tracing::field::{Field, Visit};
        use tracing::instrument::WithSubscriber as _;
        use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

        #[derive(Clone, Default)]
        struct CapturedEvents(Arc<Mutex<Vec<Vec<String>>>>);
        struct FieldCollector(Vec<String>);
        impl Visit for FieldCollector {
            fn record_str(&mut self, field: &Field, value: &str) {
                self.0.push(format!("{}={value}", field.name()));
            }
            fn record_u64(&mut self, field: &Field, value: u64) {
                self.0.push(format!("{}={value}", field.name()));
            }
            fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
                self.0.push(format!("{}={value:?}", field.name()));
            }
        }
        impl<S: Subscriber> Layer<S> for CapturedEvents {
            fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
                let mut record =
                    FieldCollector(vec![format!("level={}", event.metadata().level())]);
                event.record(&mut record);
                self.0.lock().unwrap().push(record.0);
            }
        }

        // 1. Transient failure: fails on_connected policy read (rate_known=false),
        //    settle_session, and the first flush_pending_final, then succeeds on the
        //    single bounded retry in flush_all without emitting drop telemetry.
        let (_dir, store, state, delegated, clock) = fixture().await;
        let space_id = delegated.space_id;
        delegated.fail_policy_calls.store(3, Ordering::SeqCst);
        let meter = ComputeMeter::with_clock(
            store.backend(),
            state,
            Some(space_id),
            Some(delegated.clone() as Arc<dyn DelegatedModels>),
            None,
            ComputePolicy::free(),
            Duration::from_secs(3_600),
            Arc::clone(&clock) as Arc<dyn MeterClock>,
        );
        let recovered = Id::new();
        meter
            .on_connected(
                recovered,
                Id::new(),
                "Recovered Computer".to_owned(),
                true,
                || true,
            )
            .await
            .expect("session opens during transient outage");
        advance(&clock, 60);

        let transient_events = CapturedEvents::default();
        let subscriber = tracing_subscriber::registry().with(transient_events.clone());
        meter.flush_all().with_subscriber(subscriber).await;

        let rows = store.compute_usage_records(None, None).await.unwrap();
        assert_eq!(rows.len(), 1, "single retry persists the transient slice");
        assert_eq!(rows[0].duration_seconds, 60);
        assert_eq!(rows[0].cost_micro_usd, 1_000);
        assert!(
            !transient_events
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|fields| fields
                    .iter()
                    .any(|f| f == "event=compute.shutdown_slices_dropped")),
            "recovered retry must not log dropped shutdown slices"
        );

        // 2. Persistent failure: two sessions remain unwritten after retry and
        //    emit structured ERROR telemetry reporting count and unbilled seconds.
        let (_dir2, store2, state2, delegated2, clock2) = fixture().await;
        let space_id2 = delegated2.space_id;
        delegated2.policy_ok.store(false, Ordering::SeqCst);
        let meter2 = ComputeMeter::with_clock(
            store2.backend(),
            state2,
            Some(space_id2),
            Some(delegated2 as Arc<dyn DelegatedModels>),
            None,
            ComputePolicy::free(),
            Duration::from_secs(3_600),
            Arc::clone(&clock2) as Arc<dyn MeterClock>,
        );
        let first = Id::new();
        let second = Id::new();
        meter2
            .on_connected(first, Id::new(), "First".to_owned(), true, || true)
            .await
            .expect("first session opens");
        advance(&clock2, 30);
        meter2
            .on_connected(second, Id::new(), "Second".to_owned(), false, || true)
            .await
            .expect("second session opens");
        advance(&clock2, 45);

        let drop_events = CapturedEvents::default();
        let subscriber2 = tracing_subscriber::registry().with(drop_events.clone());
        meter2.flush_all().with_subscriber(subscriber2).await;

        assert!(
            store2
                .compute_usage_records(None, None)
                .await
                .unwrap()
                .is_empty()
        );
        let events = drop_events.0.lock().unwrap();
        assert!(
            events.iter().any(|fields| {
                fields.iter().any(|f| f == "level=ERROR")
                    && fields
                        .iter()
                        .any(|f| f == "event=compute.shutdown_slices_dropped")
                    && fields.iter().any(|f| f == "dropped_slices=2")
                    && fields.iter().any(|f| f == "unbilled_seconds=120")
                    && fields.iter().any(|f| f == "pending_final_slices=2")
                    && fields.iter().any(|f| f == "pending_final_seconds=120")
            }),
            "shutdown must log structured ERROR drop telemetry with exact counts: {events:?}"
        );
    }
}

#[cfg(test)]
mod proptests {
    use neha::usage::calculate_compute_cost_micro_usd;
    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;

    use super::charge_slice;

    fn config() -> ProptestConfig {
        ProptestConfig {
            cases: 128,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0x4e65_6861_003b),
            ..ProptestConfig::default()
        }
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn charge_slice_matches_whole_segment_across_arbitrary_rate_changes(
            segments in prop::collection::vec(
                (0_u64..=50_000_000, prop::collection::vec(0_u64..=7_200, 1..=8)),
                1..=6,
            ),
        ) {
            let mut seg_rate = segments[0].0;
            let mut seg_seconds = 0_u64;
            let mut seg_cost = 0_u64;

            // Merge consecutive segments that accidentally picked the same rate so
            // our expected reference matches `charge_slice`'s segment boundary rule.
            let mut merged: Vec<(u64, Vec<u64>)> = Vec::new();
            for (rate, slices) in segments {
                if let Some(last) = merged.last_mut().filter(|(r, _)| *r == rate) {
                    last.1.extend(slices);
                } else {
                    merged.push((rate, slices));
                }
            }

            let mut total_charged = 0_u64;
            let mut expected_total = 0_u64;
            for (rate, slices) in merged {
                let mut seg_charged = 0_u64;
                let mut expected_seconds = 0_u64;
                for delta in slices {
                    let charge = charge_slice(seg_rate, seg_seconds, seg_cost, rate, delta);
                    prop_assert_eq!(charge.rate_micro_usd_per_hour, rate);
                    seg_rate = charge.rate_micro_usd_per_hour;
                    seg_seconds = charge.segment_billed_seconds;
                    seg_cost = charge.segment_billed_cost;
                    seg_charged = seg_charged.saturating_add(charge.cost_micro_usd);
                    expected_seconds = expected_seconds.saturating_add(delta);
                }
                let expected_seg = calculate_compute_cost_micro_usd(expected_seconds, rate);
                prop_assert_eq!(seg_charged, expected_seg);
                prop_assert_eq!(seg_seconds, expected_seconds);
                prop_assert_eq!(seg_cost, expected_seg);
                total_charged = total_charged.saturating_add(seg_charged);
                expected_total = expected_total.saturating_add(expected_seg);
            }
            prop_assert_eq!(total_charged, expected_total);
        }
    }
}
