use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neha::id::Id;
use neha_record::clock::Clock;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use crate::ports::{BotModelPort, PlaneHolder};
use neha_record::state::RunView;

use super::*;

/// Default pump retry delays for recoverable record failures (1s -> 15s cap).
pub const DEFAULT_RETRY_DELAYS: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
];

/// Default coalescing window when a Subagent finishes while sibling `Running`
/// or `Queued` Subagents are still active in the same Thread.
pub const DEFAULT_DELIVERY_BATCH_WINDOW: Duration = Duration::from_millis(1_500);

/// How long a recovered Run waits for its offline Local Computer to reconnect
/// after this Space starts.
pub const STARTUP_RECONNECT_GRACE: Duration = Duration::from_secs(10);

/// The largest stagger delay for the second and later recovered Run resumes.
pub const DEFAULT_RECOVERY_JITTER: Duration = Duration::from_secs(3);

/// Fast retry delays for test fixtures exercising recoverable record failures.
#[cfg(any(test, feature = "test-support"))]
pub const FAST_RETRY_DELAYS_FOR_TEST: [Duration; 4] = [
    Duration::from_millis(10),
    Duration::from_millis(20),
    Duration::from_millis(50),
    Duration::from_millis(150),
];

/// The capabilities one Run pump needs from its Space.
///
/// The queue owns clones of these handles, not the HTTP server that also holds
/// them. A pump therefore does not keep the command surface or sockets alive;
/// only the record, Model execution, and home-lock capabilities it uses remain.
#[derive(Clone)]
pub struct RunDeps {
    /// Every shared domain handle and port a Run pump uses.
    pub plane: Arc<PlaneHolder>,
    /// Keeps the home exclusive until the last pump ends.
    pub _home_lock: Arc<dyn std::any::Any + Send + Sync>,
    /// The Model adapter a Run and its Auto review call.
    pub model: Arc<dyn BotModelPort>,
    /// The per-action Computer deadline.
    pub tool_timeout: Duration,
}

impl RunDeps {
    pub fn is_closed(&self) -> bool {
        self.plane.is_closed()
    }
}

/// The Bot, Acting User, and Computer one Local first-use claim names.
pub(super) type FirstUseKey = (Id, Id, Id);
/// The claims in flight and the Run that owns each card.
pub(super) type FirstUseClaims = HashMap<FirstUseKey, (Id, u64, tokio::sync::watch::Sender<u64>)>;

/// Key for one Main-lane pump: `(bot, chat, thread_id)`.
pub(super) type MainLaneKey = (Id, Id, Option<Id>);

/// The pumps that work the runs of each Bot.
///
/// Main-lane pumps are keyed by `(bot, chat, thread)` so a Bot can work
/// different Chats and sibling Group/Board Threads concurrently (bounded by
/// `LimitsConfig::max_concurrent_runs_per_bot`) while keeping each 1:1 Chat
/// and each Thread serial. Subagent lanes remain keyed by `(bot, subagent)`.
/// Subagent delivery reconciliation is serialized per Bot through `deliveries`
/// instead of inside each Main pump loop.
pub struct RunQueue {
    /// The monotonic clock background backoff reads.
    pub(super) clock: Arc<dyn Clock>,
    pub(super) bots: Mutex<HashMap<MainLaneKey, Pump>>,
    /// Main lanes woken for each Bot in the current wake cycle. A cascade
    /// after a parked lane skips every lane here so two mutually unresumable
    /// parked lanes cannot wake each other forever; a fresh public
    /// `wake_queued_mains` pass clears it so later events retry normally.
    pub(super) parked_wake_attempts: Mutex<HashMap<Id, BTreeSet<MainWakeLane>>>,
    /// The pump of each active Subagent lane, by Bot and Subagent.
    pub(super) subagents: Mutex<HashMap<(Id, Id), Pump>>,
    /// Single per-Bot Subagent delivery reconciliation coordinator, so
    /// concurrent Main-lane pumps of the same Bot never reconcile deliveries
    /// twice or stall delivery.
    pub(super) deliveries: Mutex<HashMap<Id, DeliveryCoordinator>>,
    /// Monotonic identifier issued to every spawned pump worker task so exit
    /// cleanup and wake clearing only touch the worker's own slot.
    pub(super) next_worker_id: AtomicU64,
    /// Per-Bot admission locks, reclaimed automatically when idle.
    pub(super) admits: neha_record::locks::KeyedLocks,
    /// Per-Bot lifecycle gates, reclaimed automatically when idle.
    pub(super) gates: neha_record::locks::KeyedLocks,
    /// Short-lived projection lookups that spawn/wake active Subagent lanes.
    /// Tracked so `stop()`/`shutdown()` cancel and join them cleanly.
    pub(super) wake_tasks: Mutex<Vec<JoinHandle<()>>>,
    /// Space-level background pre-compaction state: per-lane single-flight,
    /// failure backoff, pending commits, and the concurrent permit.
    pub(super) bg_compactions: BackgroundCompactions,
    /// The Local Computer first-use claims in flight, by Bot, Acting User, and
    /// Computer. The owner is the Run that holds the card; a second Lane waits
    /// instead of showing a duplicate card.
    pub(super) first_use: Mutex<FirstUseClaims>,
    /// Issues one token per accepted claim; a dropped guard only removes its
    /// own token, never a later claimant's.
    pub(super) first_use_token: std::sync::atomic::AtomicU64,
    /// The cancellation channel of each in-flight Run, held by its pump and
    /// execution until the execution leaves the Run.
    pub(super) cancels: Mutex<HashMap<Id, CancelEntry>>,
    /// Tells every pump that the Space stops.
    pub(super) stop: watch::Sender<bool>,
    /// Set once the Pod begins handing this Space to another owner.
    ///
    /// A drain is not a close: the record and its in-flight work stay intact,
    /// but no pump starts a new Run, Step, Model attempt, or Action. The flag
    /// is never cleared; a new owner opens the same record elsewhere.
    pub(super) draining: AtomicBool,
    /// Publishes the drain transition, so a waiting claimant or subscriber
    /// can stop without polling.
    pub(super) drain: watch::Sender<bool>,
    /// Serializes a drain start with a pump taking new work: no Run execution
    /// begins after [`RunQueue::begin_drain`] returns.
    pub(super) drain_gate: Mutex<()>,
    /// The Run executions in flight.
    pub(super) active_work: Mutex<usize>,
    /// Wakes a drain waiter when the last execution ends.
    pub(super) drain_idle: Notify,
    /// Per-instance retry backoff schedule for recoverable store failures.
    pub(super) retry_delays: Mutex<[Duration; 4]>,
    /// Short coalescing window used when a Subagent finishes while sibling
    /// `Running`/`Queued` Subagents are still active in the same Thread.
    pub(super) delivery_batch_window: Mutex<Duration>,
    /// The monotonic deadline shared by this Space's startup reconnect grace.
    pub(super) startup_reconnect_deadline: Mutex<Instant>,
    /// Whether the first startup-recovered Run has taken its immediate slot.
    pub(super) startup_jitter_first_admitted: AtomicBool,
    /// Startup-recovered Runs that already drew a stagger slot, so a parked
    /// or re-entered Run never draws a second delay.
    pub(super) startup_jitter_seen: Mutex<HashSet<Id>>,
    /// The largest stagger delay for recovered Run resumes.
    pub(super) recovery_jitter: Mutex<Duration>,
    /// Instance-scoped Subagent child-pump iteration counter for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) child_iterations: AtomicU64,
    /// Instance-scoped delivery reconciliation start counter for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) reconcile_passes: AtomicU64,
    /// Instance-scoped delivery reconciliation completion counter for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) reconcile_finished: AtomicU64,
    /// Process-local Subagent warmup gates and provider rate-limit quotas.
    pub(super) dispatch: SubagentDispatch,
}

#[cfg(any(test, feature = "test-support"))]
impl Default for RunQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// Walks a pump's capped retry delays across repeated failures.
pub(super) struct RetryBackoff {
    clock: Arc<dyn Clock>,
    delays: [Duration; 4],
    attempt: usize,
}

impl RetryBackoff {
    pub(super) fn new(clock: Arc<dyn Clock>, delays: [Duration; 4]) -> Self {
        Self {
            clock,
            delays,
            attempt: 0,
        }
    }

    pub(super) fn reset(&mut self) {
        self.attempt = 0;
    }

    pub(super) fn next_delay(&mut self) -> Duration {
        let index = self.attempt.min(self.delays.len() - 1);
        self.attempt = self.attempt.saturating_add(1);
        self.delays[index]
    }

    /// Waits for the next attempt, returning `false` when the pump must stop.
    ///
    /// A stop ends the wait. A wake retries at once, because the wake may be
    /// the event that announced the healed record.
    pub(super) async fn wait(&mut self, stop: &mut watch::Receiver<bool>, wake: &Notify) -> bool {
        if *stop.borrow() {
            return false;
        }
        let delay = self.next_delay();
        let sleep = self.clock.sleep(delay);
        tokio::select! {
            biased;
            _ = stop.changed() => false,
            _ = wake.notified() => true,
            _ = sleep => true,
        }
    }
}

/// One execution lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    /// One 1:1 Chat (`thread == None`) or Group/Board Thread (`thread == Some(root)`) Main lane.
    Main(Id, Option<Id>),
    /// One Subagent's lane.
    Subagent(Id),
}

impl Lane {
    /// Whether this lane is a Conversation/Thread Main lane.
    pub(super) fn is_main(self) -> bool {
        matches!(self, Self::Main(_, _))
    }

    /// The Conversation this lane belongs to, when it is a Main lane.
    pub(super) fn chat(self) -> Option<Id> {
        match self {
            Self::Main(chat, _) => Some(chat),
            Self::Subagent(_) => None,
        }
    }

    /// The Thread this lane belongs to, when it is a threaded Main lane.
    pub(super) fn thread(self) -> Option<Id> {
        match self {
            Self::Main(_, thread) => thread,
            Self::Subagent(_) => None,
        }
    }

    /// Whether the Run works in this lane.
    pub(super) fn holds(self, run: &RunView) -> bool {
        match self {
            Self::Main(chat, thread) => {
                run.subagent.is_none() && run.chat == chat && run.thread_id == thread
            }
            Self::Subagent(subagent) => run.subagent == Some(subagent),
        }
    }

    /// The Subagent this lane belongs to, or `None` for a Main lane.
    pub(super) fn subagent(self) -> Option<Id> {
        match self {
            Self::Main(_, _) => None,
            Self::Subagent(subagent) => Some(subagent),
        }
    }

    /// Chooses the lane for one Run from its Conversation, optional Thread, and optional Subagent.
    pub(super) fn for_run(chat: Id, thread: Option<Id>, subagent: Option<Id>) -> Self {
        subagent.map_or(Self::Main(chat, thread), Self::Subagent)
    }
}

impl RunQueue {
    /// Builds an empty queue reading `clock` for background backoff.
    #[must_use]
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self::build(clock, DEFAULT_RETRY_DELAYS)
    }

    /// Returns the monotonic instant this queue's clock reads.
    pub(crate) fn monotonic_now(&self) -> Instant {
        self.clock.monotonic_now()
    }

    /// Replaces the recoverable-failure retry delays on this queue.
    #[must_use]
    pub fn with_retry_delays(mut self, retry_delays: [Duration; 4]) -> Self {
        self.retry_delays = Mutex::new(retry_delays);
        self
    }

    /// Builds an empty test queue on a fresh manual clock.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn new() -> Self {
        Self::with_clock(Arc::new(neha_record::clock::ManualClock::default()))
    }

    /// Builds an empty queue with explicit clock and retry delays.
    fn build(clock: Arc<dyn Clock>, retry_delays: [Duration; 4]) -> Self {
        let (stop, _) = watch::channel(false);
        let (drain, _) = watch::channel(false);
        let startup_reconnect_deadline = clock.monotonic_now() + STARTUP_RECONNECT_GRACE;

        Self {
            clock,
            bots: Mutex::new(HashMap::new()),
            parked_wake_attempts: Mutex::new(HashMap::new()),
            subagents: Mutex::new(HashMap::new()),
            deliveries: Mutex::new(HashMap::new()),
            next_worker_id: AtomicU64::new(0),
            admits: neha_record::locks::KeyedLocks::new(),
            gates: neha_record::locks::KeyedLocks::new(),
            wake_tasks: Mutex::new(Vec::new()),
            bg_compactions: BackgroundCompactions::new(),
            first_use: Mutex::new(HashMap::new()),
            first_use_token: std::sync::atomic::AtomicU64::new(0),
            cancels: Mutex::new(HashMap::new()),
            stop,
            draining: AtomicBool::new(false),
            drain,
            drain_gate: Mutex::new(()),
            active_work: Mutex::new(0),
            drain_idle: Notify::new(),
            retry_delays: Mutex::new(retry_delays),
            delivery_batch_window: Mutex::new(DEFAULT_DELIVERY_BATCH_WINDOW),
            startup_reconnect_deadline: Mutex::new(startup_reconnect_deadline),
            startup_jitter_first_admitted: AtomicBool::new(false),
            startup_jitter_seen: Mutex::new(HashSet::new()),
            recovery_jitter: Mutex::new(DEFAULT_RECOVERY_JITTER),
            #[cfg(any(test, feature = "test-support"))]
            child_iterations: AtomicU64::new(0),
            #[cfg(any(test, feature = "test-support"))]
            reconcile_passes: AtomicU64::new(0),
            #[cfg(any(test, feature = "test-support"))]
            reconcile_finished: AtomicU64::new(0),
            dispatch: SubagentDispatch::new(),
        }
    }

    pub(super) fn delivery_batch_window(&self) -> Duration {
        *self
            .delivery_batch_window
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Overrides the concurrent Subagent delivery batching window on this queue.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_delivery_batch_window_for_test(&self, window: Duration) {
        *self
            .delivery_batch_window
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = window;
    }

    pub(super) fn retry_backoff(&self) -> RetryBackoff {
        RetryBackoff::new(Arc::clone(&self.clock), self.retry_delays())
    }

    /// Refreshes the shared startup reconnect deadline to ten seconds from
    /// now, right before the Space opens its listener or wakes recovered Runs.
    pub fn arm_startup_reconnect_grace(&self) {
        *self
            .startup_reconnect_deadline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            self.clock.monotonic_now() + STARTUP_RECONNECT_GRACE;
    }

    /// Returns the monotonic deadline shared by this Space's startup
    /// reconnect grace.
    pub(super) fn startup_reconnect_deadline(&self) -> Instant {
        *self
            .startup_reconnect_deadline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Returns the stagger delay for one startup-recovered Run resume.
    ///
    /// Quiet Runs and a Run already given a slot start immediately. The first
    /// non-quiet recovered Run also starts immediately; each later distinct Run
    /// draws a random delay up to the configured maximum so a batch of
    /// recovered Runs does not reach the Provider at the same instant.
    pub(super) fn next_recovery_jitter(&self, run: &RunView) -> Duration {
        if run.quiet {
            return Duration::ZERO;
        }
        let max = *self
            .recovery_jitter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if max.is_zero() {
            return Duration::ZERO;
        }
        let mut seen = self
            .startup_jitter_seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !seen.insert(run.id) {
            return Duration::ZERO;
        }
        if !self
            .startup_jitter_first_admitted
            .swap(true, Ordering::SeqCst)
        {
            return Duration::ZERO;
        }
        let max_ms = u64::try_from(max.as_millis()).unwrap_or(u64::MAX);
        Duration::from_millis(rand::random_range(0..=max_ms))
    }

    /// Forgets one Run's startup stagger slot after its recovery wait ends.
    pub(super) fn forget_recovery_jitter(&self, run: Id) {
        self.startup_jitter_seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&run);
    }

    /// Overrides the recovered-resume stagger window on this queue instance.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_recovery_jitter_for_test(&self, jitter: Duration) {
        *self
            .recovery_jitter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = jitter;
    }

    pub(super) fn retry_delays(&self) -> [Duration; 4] {
        *self
            .retry_delays
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Overrides the recoverable-failure retry delays on this queue instance.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_retry_delays_for_test(&self, delays: [Duration; 4]) {
        *self
            .retry_delays
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = delays;
    }

    /// Resets this queue's child-pump iteration counter.
    #[cfg(any(test, feature = "test-support"))]
    pub fn reset_child_iterations_for_test(&self) {
        self.child_iterations.store(0, Ordering::SeqCst);
    }

    /// Returns this queue's child-pump iteration counter.
    #[cfg(any(test, feature = "test-support"))]
    pub fn child_iterations_for_test(&self) -> u64 {
        self.child_iterations.load(Ordering::SeqCst)
    }

    /// Resets this queue's delivery reconciliation counters.
    #[cfg(any(test, feature = "test-support"))]
    pub fn reset_reconcile_passes_for_test(&self) {
        self.reconcile_passes.store(0, Ordering::SeqCst);
        self.reconcile_finished.store(0, Ordering::SeqCst);
    }

    /// Returns how many delivery reconciliations this queue started and finished.
    #[cfg(any(test, feature = "test-support"))]
    pub fn reconcile_passes_for_test(&self) -> (u64, u64) {
        (
            self.reconcile_passes.load(Ordering::SeqCst),
            self.reconcile_finished.load(Ordering::SeqCst),
        )
    }
}
