//! The queue of runs, one pump per Bot.
//!
//! The record is the queue: a run enters it as `neha.run.queued`, and a Bot's
//! pump starts the waiting run with the smallest cursor. A pump wakes when a
//! run is admitted, when the Space starts, and when a Computer connects or
//! leaves, then drains everything its Bot has waiting before it sleeps again.
//! Losing a wake-up or replacing a pump therefore never strands a run: the next
//! wake, and the next start of the Space, read the backlog from the record.
//!
//! Only a reset, Local Automation whose machine is offline, or a Local
//! resume that would verify an approved Computer Action or unfinished
//! `write_file` holds the queue. An offline Home no longer blocks a textual
//! Run; the first Computer tool answers with the lazy-bind refusal.
//!
//! One pump works the runs of one Bot at a time. A run it cannot prepare, or
//! one it cannot finish, is recorded by the pump itself; a recoverable store
//! failure backs off and retries while the Space stays open, and the next
//! start of the Space recovers anything a closing Space left behind.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neha::id::Id;
use neha::record::{Author, Compacted, EventDraft, EventKind, RunOrigin, RunQueued};
use neha::seq::Seq;
use neha_record::clock::Clock;
use tokio::sync::{Notify, watch};

use tokio::task::JoinHandle;
use tracing::Instrument as _;

use super::journal::PreparedCompaction;
use super::lifecycle::{
    StartRunOutcome, fail_denied_run, fail_queued_run, resume_pending_with_billing, start_run,
};

use crate::error::BotError;
use crate::ports::{BotDeliveryDecision, BotHost, BotLinksPort, BotModelPort, PlaneHolder};
use neha::diagnostics::scrub_error;
use neha_record::state::{RunStatus, RunView};
use neha_record::store::AppendRequest;
use neha_record::store::read::{
    DeliveryContext, DeliveryContextQuery, LaneRunQuery, LaneRuns, PendingDeliveryQuery,
};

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
type FirstUseKey = (Id, Id, Id);
/// The claims in flight and the Run that owns each card.
type FirstUseClaims = HashMap<FirstUseKey, (Id, u64, tokio::sync::watch::Sender<u64>)>;

/// One held Local first-use claim. Dropping it releases the claim, so every
/// error return between the claim and the card append wakes the next Lane.
pub struct FirstUseClaim<'a> {
    runs: &'a RunQueue,
    key: FirstUseKey,
    token: u64,
    held: bool,
}

impl FirstUseClaim<'_> {
    /// Keeps the claim after the card was recorded; its decision releases it.
    pub fn keep(mut self) {
        self.held = false;
    }
}

impl Drop for FirstUseClaim<'_> {
    fn drop(&mut self) {
        if self.held {
            self.runs.release_first_use_if_owned(self.key, self.token);
        }
    }
}

/// Key for one Main-lane pump: `(bot, chat, thread_id)`.
type MainLaneKey = (Id, Id, Option<Id>);

/// The most background pre-compactions one Space runs at once.
const MAX_CONCURRENT_BG_COMPACTIONS: usize = 2;

/// Backoff steps after a failed background pre-compaction: 60s, 300s, 900s.
const BG_COMPACTION_BACKOFF: [Duration; 3] = [
    Duration::from_secs(60),
    Duration::from_secs(300),
    Duration::from_secs(900),
];

/// How one background pre-compaction task settled its lane.
enum BackgroundLaneOutcome {
    /// The lane produced and committed (or staged) a summary.
    Success,
    /// The lane's summary failed or was rejected; `Some(seq)` names the cut
    /// that failed so the same cut is not retried until new history exists.
    Failure(Option<Seq>),
    /// Nothing was attempted (below the soft line, no cut, stop, or drain).
    Skipped,
}

/// One lane's background pre-compaction bookkeeping.
#[derive(Default)]
struct BackgroundLaneState {
    /// Whether a background task for this lane is running right now.
    in_flight: bool,
    /// Consecutive summary failures, indexing the backoff schedule.
    ///
    /// A skipped attempt (below the soft line, no cut, stop, or drain) neither
    /// increments nor clears this: the lane has not succeeded since the last
    /// failure, so the next real summary failure keeps escalating the backoff.
    consecutive_failures: u32,
    /// The last cut a background summary failed on.
    last_failed_up_to_seq: Option<Seq>,
    /// When this lane may attempt another background summary.
    next_attempt_at: Option<Instant>,
    /// A finished summary waiting for the foreground Run on this lane to end.
    pending_commit: Option<PreparedCompaction>,
}

/// How long after a failure backoff expires an otherwise-idle lane entry stays
/// cached before pruning, bounding memory across deleted or quiet Chats while
/// preserving recent same-cut suppression.
const BG_COMPACTION_STALE_TTL: Duration = Duration::from_secs(3_600);

impl BackgroundLaneState {
    fn is_idle(&self) -> bool {
        !self.in_flight
            && self.pending_commit.is_none()
            && self.consecutive_failures == 0
            && self.last_failed_up_to_seq.is_none()
            && self.next_attempt_at.is_none()
    }

    fn is_expired(&self, now: Instant) -> bool {
        !self.in_flight
            && self.pending_commit.is_none()
            && self
                .next_attempt_at
                .is_some_and(|at| now >= at + BG_COMPACTION_STALE_TTL)
    }
}

/// Space-level background pre-compaction state, held on the [`RunQueue`]
/// instance (no process-global statics).
struct BackgroundCompactions {
    lanes: Mutex<HashMap<MainLaneKey, BackgroundLaneState>>,
    permit: Arc<tokio::sync::Semaphore>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl BackgroundCompactions {
    fn new() -> Self {
        Self {
            lanes: Mutex::new(HashMap::new()),
            permit: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_BG_COMPACTIONS)),
            tasks: Mutex::new(Vec::new()),
        }
    }
}

/// A held background pre-compaction slot for one lane.
///
/// Dropping it without a settlement (a panic inside the task) still releases
/// the lane and the Space permit, so one failed task never blocks the lane.
pub(crate) struct BackgroundCompactionGuard {
    runs: Arc<RunQueue>,
    lane: MainLaneKey,
    _permit: tokio::sync::OwnedSemaphorePermit,
    settled: bool,
}

impl BackgroundCompactionGuard {
    /// Records a summary that was committed or staged for later commit.
    pub(crate) fn succeed(mut self) {
        self.settled = true;
        self.runs
            .settle_background_lane(self.lane, BackgroundLaneOutcome::Success);
    }

    /// Records a failed or rejected summary at `up_to_seq` and backs off.
    pub(crate) fn fail(mut self, up_to_seq: Option<Seq>) {
        self.settled = true;
        self.runs
            .settle_background_lane(self.lane, BackgroundLaneOutcome::Failure(up_to_seq));
    }

    /// Records a clean exit that attempted no summary.
    pub(crate) fn skip(mut self) {
        self.settled = true;
        self.runs
            .settle_background_lane(self.lane, BackgroundLaneOutcome::Skipped);
    }
}

impl Drop for BackgroundCompactionGuard {
    fn drop(&mut self) {
        if !self.settled {
            self.runs
                .settle_background_lane(self.lane, BackgroundLaneOutcome::Failure(None));
        }
    }
}

/// Returns whether both the acting Account and the Bot's owner are still
/// active delegated Members who may run or commit background compaction.
///
/// Returns `Ok(false)` when the Bot is missing or either Account is no longer
/// active; returns `Err` only on a transient lock or authority error.
pub(crate) async fn compaction_accounts_active(
    state: neha_record::state::StateRef<'_>,
    host: &dyn BotHost,
    bot: Id,
    acting: Id,
) -> Result<bool, BotError> {
    let owner = {
        let guard = state.read().map_err(|_| BotError::internal("state lock"))?;
        let Some(bot_view) = guard.bots.get(&bot) else {
            return Ok(false);
        };
        bot_view.owner
    };
    if !host.delegated_member_active(acting).await? {
        return Ok(false);
    }
    if owner != acting && !host.delegated_member_active(owner).await? {
        return Ok(false);
    }
    Ok(true)
}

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
    clock: Arc<dyn Clock>,
    bots: Mutex<HashMap<MainLaneKey, Pump>>,
    /// The pump of each active Subagent lane, by Bot and Subagent.
    subagents: Mutex<HashMap<(Id, Id), Pump>>,
    /// Single per-Bot Subagent delivery reconciliation coordinator, so
    /// concurrent Main-lane pumps of the same Bot never reconcile deliveries
    /// twice or stall delivery.
    deliveries: Mutex<HashMap<Id, DeliveryCoordinator>>,
    /// Monotonic identifier issued to every spawned pump worker task so exit
    /// cleanup and wake clearing only touch the worker's own slot.
    next_worker_id: AtomicU64,
    /// Per-Bot admission locks, reclaimed automatically when idle.
    admits: neha_record::locks::KeyedLocks,
    /// Per-Bot lifecycle gates, reclaimed automatically when idle.
    gates: neha_record::locks::KeyedLocks,
    /// Short-lived projection lookups that spawn/wake active Subagent lanes.
    /// Tracked so `stop()`/`shutdown()` cancel and join them cleanly.
    wake_tasks: Mutex<Vec<JoinHandle<()>>>,
    /// Space-level background pre-compaction state: per-lane single-flight,
    /// failure backoff, pending commits, and the concurrent permit.
    bg_compactions: BackgroundCompactions,
    /// The Local Computer first-use claims in flight, by Bot, Acting User, and
    /// Computer. The owner is the Run that holds the card; a second Lane waits
    /// instead of showing a duplicate card.
    first_use: Mutex<FirstUseClaims>,
    /// Issues one token per accepted claim; a dropped guard only removes its
    /// own token, never a later claimant's.
    first_use_token: std::sync::atomic::AtomicU64,
    /// The cancellation channel of each in-flight Run, held by its pump and
    /// execution until the execution leaves the Run.
    cancels: Mutex<HashMap<Id, CancelEntry>>,
    /// Tells every pump that the Space stops.
    stop: watch::Sender<bool>,
    /// Set once the Pod begins handing this Space to another owner.
    ///
    /// A drain is not a close: the record and its in-flight work stay intact,
    /// but no pump starts a new Run, Step, Model attempt, or Action. The flag
    /// is never cleared; a new owner opens the same record elsewhere.
    draining: AtomicBool,
    /// Publishes the drain transition, so a waiting claimant or subscriber
    /// can stop without polling.
    drain: watch::Sender<bool>,
    /// Serializes a drain start with a pump taking new work: no Run execution
    /// begins after [`RunQueue::begin_drain`] returns.
    drain_gate: Mutex<()>,
    /// The Run executions in flight.
    active_work: Mutex<usize>,
    /// Wakes a drain waiter when the last execution ends.
    drain_idle: Notify,
    /// Per-instance retry backoff schedule for recoverable store failures.
    retry_delays: Mutex<[Duration; 4]>,
    /// Short coalescing window used when a Subagent finishes while sibling
    /// `Running`/`Queued` Subagents are still active in the same Thread.
    delivery_batch_window: Mutex<Duration>,
    /// Instance-scoped Subagent child-pump iteration counter for tests.
    #[cfg(any(test, feature = "test-support"))]
    child_iterations: AtomicU64,
    /// Instance-scoped delivery reconciliation start counter for tests.
    #[cfg(any(test, feature = "test-support"))]
    reconcile_passes: AtomicU64,
    /// Instance-scoped delivery reconciliation completion counter for tests.
    #[cfg(any(test, feature = "test-support"))]
    reconcile_finished: AtomicU64,
}

#[cfg(any(test, feature = "test-support"))]
impl Default for RunQueue {
    fn default() -> Self {
        Self::new()
    }
}

struct DeliveryCoordinator {
    /// Whether another reconciliation wake arrived while the current worker
    /// was running.
    rerun: bool,
    worker: Option<JoinHandle<()>>,
}

struct Pump {
    /// Wakes the pump when the record may hold a run for its lane.
    wake: Arc<Notify>,
    /// Whether a wake arrived for the currently installed worker and has not
    /// yet been observed by that worker's lane read.
    wake_pending: bool,
    /// The Run this pump is executing, if any.
    ///
    /// A send reads it under the Bot's gate. Only one Run executes per
    /// `(bot, chat)` Main lane at a time, so the marker is the unique steer
    /// target for that Conversation; a Run whose approval was allowed while
    /// another Run works is `Running` without holding it.
    active_run: Option<Id>,
    worker: Option<(u64, JoinHandle<()>)>,
}

impl Pump {
    fn new() -> Self {
        Self {
            wake: Arc::new(Notify::new()),
            wake_pending: false,
            active_run: None,
            worker: None,
        }
    }
}

/// One in-flight Run execution, counted by [`RunQueue::wait_for_drain`].
///
/// The guard is taken immediately before a Run starts or resumes and dropped
/// when its pump work returns, so a timed-out drain leaves the abort fallback
/// to [`RunQueue::shutdown`].
struct DrainWork<'a> {
    runs: &'a RunQueue,
}

impl Drop for DrainWork<'_> {
    fn drop(&mut self) {
        self.runs.end_work();
    }
}

/// Releases the drain gate and waits before retrying a failed start.
///
/// A failed start holds no Run, so the gate is released before the backoff
/// sleep; otherwise a graceful stop or drain waits out the retry delay as if a
/// Run were still executing.
async fn wait_for_start_retry(
    backoff: &mut RetryBackoff,
    stop: &mut watch::Receiver<bool>,
    wake: &Notify,
    drain_work: DrainWork<'_>,
) -> bool {
    drop(drain_work);
    backoff.wait(stop, wake).await
}

/// Holds one Bot lane's active-Run marker until its pump leaves the Run.
///
/// Dropping the guard clears the marker only while it still names this Run,
/// so a pump that panics or a later Run never inherits a finished Run's
/// marker.
pub struct ActiveRunGuard<'a> {
    runs: &'a RunQueue,
    bot: Id,
    lane: Lane,
    run: Id,
}

impl Drop for ActiveRunGuard<'_> {
    fn drop(&mut self) {
        self.runs.clear_active(self.bot, self.lane, self.run);
    }
}

/// One in-flight Run's cancellation channel and the number of its holders.
struct CancelEntry {
    sender: watch::Sender<bool>,
    holders: usize,
}

/// Keeps one in-flight Run's cancellation channel alive until its execution
/// ends.
///
/// Dropping the last holder removes the channel. A stop that lands before the
/// channel exists finds no entry and writes its end first; the Run's own
/// active check then sees the terminal record and never starts its work.
pub struct CancelHold<'a> {
    runs: &'a RunQueue,
    run: Id,
}

impl Drop for CancelHold<'_> {
    fn drop(&mut self) {
        self.runs.release_cancel(self.run);
    }
}

/// The cancellation signal one in-flight Run observes.
///
/// The queue's stop path signals it after the Run's end is recorded, so an
/// in-flight Model attempt, retry wait, or Action wait can abort instead of
/// holding the Bot's lane.
#[derive(Clone)]
pub struct RunCancel {
    state: watch::Receiver<bool>,
}

impl RunCancel {
    /// Whether the Run's end was recorded and its cancellation signalled.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        *self.state.borrow()
    }

    /// Returns the cancellation channel's receiver, for an event-driven waiter.
    ///
    /// A waiter selects on [`watch::Receiver::changed`] and then asks
    /// [`Self::is_cancelled`]; the receiver is a cheap clone that observes
    /// every later change of this Run's cancellation channel.
    #[must_use]
    pub fn watch(&self) -> watch::Receiver<bool> {
        self.state.clone()
    }

    /// Resolves when the Run is cancelled, or when its channel closes.
    pub async fn cancelled(&mut self) {
        if self.is_cancelled() {
            return;
        }
        loop {
            if self.state.changed().await.is_err() {
                return;
            }
            if self.is_cancelled() {
                return;
            }
        }
    }
}

/// Clears a pump's worker slot when its task exits or unwinds from a panic,
/// respawning a replacement worker if a wake arrived while this worker was
/// exiting or if a panic interrupted a lane with queued work behind it.
///
/// Declared at the top of `work_inner` BEFORE any `ActiveRunGuard` so Rust
/// drops `ActiveRunGuard` first (clearing `active_run`) and `PumpExitGuard`
/// second during unwind.
struct PumpExitGuard {
    deps: RunDeps,
    bot: Id,
    lane: Lane,
    worker_id: u64,
    stop: watch::Receiver<bool>,
    started_run: bool,
}

impl Drop for PumpExitGuard {
    fn drop(&mut self) {
        // Never `.expect()` on a mutex inside `Drop`: double-panicking during
        // unwind aborts the process.
        let (cleared_self, wake_pending) = match self.lane {
            Lane::Main(chat, thread) => {
                let Ok(mut bots) = self.deps.plane.runs.bots.lock() else {
                    return;
                };
                if let Some(pump) = bots.get_mut(&(self.bot, chat, thread))
                    && pump
                        .worker
                        .as_ref()
                        .is_some_and(|(id, _)| *id == self.worker_id)
                {
                    pump.worker = None;
                    (true, std::mem::take(&mut pump.wake_pending))
                } else {
                    (false, false)
                }
            }
            Lane::Subagent(subagent) => {
                let Ok(mut subagents) = self.deps.plane.runs.subagents.lock() else {
                    return;
                };
                if let Some(pump) = subagents.get_mut(&(self.bot, subagent))
                    && pump
                        .worker
                        .as_ref()
                        .is_some_and(|(id, _)| *id == self.worker_id)
                {
                    pump.worker = None;
                    (true, std::mem::take(&mut pump.wake_pending))
                } else {
                    (false, false)
                }
            }
        };
        if !cleared_self {
            return;
        }
        // If a panic aborted the pump after a Run had already transitioned to
        // `Running`, another Run queued before `clear_wake_pending` may still
        // be waiting in `state.runs` even though `wake_pending` is false.
        let has_queued_after_panic = self.started_run
            && std::thread::panicking()
            && self.deps.plane.state.read().is_ok_and(|state| {
                state.runs.values().any(|run| {
                    run.bot == self.bot && self.lane.holds(run) && run.status == RunStatus::Queued
                })
            });
        let should_respawn = wake_pending || has_queued_after_panic;
        if !*self.stop.borrow()
            && !self.deps.is_closed()
            && !self.deps.plane.runs.draining()
            && tokio::runtime::Handle::try_current().is_ok()
        {
            if should_respawn {
                match self.lane {
                    Lane::Main(chat, thread) => self
                        .deps
                        .plane
                        .runs
                        .wake_main(&self.deps, self.bot, chat, thread),
                    Lane::Subagent(subagent) => {
                        self.deps
                            .plane
                            .runs
                            .enqueue_subagent_deps(&self.deps, self.bot, subagent);
                    }
                }
            }
            // If a panicking Main lane freed a per-Bot concurrency slot while
            // another Conversation or Thread lane was parked at the cap, wake
            // other queued Mains so they do not wait for the expiry sweep.
            if std::thread::panicking()
                && let Lane::Main(chat, thread) = self.lane
            {
                self.deps
                    .plane
                    .runs
                    .wake_queued_mains(&self.deps, self.bot, Some((chat, thread)));
            }
        }
    }
}

/// Outcome of checking whether an idle Subagent lane may retire.
enum SubagentRetire {
    /// The lane removed its entry (or was replaced) and the worker must exit.
    Retired,
    /// The lane still has active/queued work it cannot start now and may park.
    Park,
    /// A wake arrived concurrently; continue the inner loop immediately.
    Continue,
}

/// Walks a pump's capped retry delays across repeated failures.
struct RetryBackoff {
    delays: [Duration; 4],
    attempt: usize,
}

impl RetryBackoff {
    fn new(delays: [Duration; 4]) -> Self {
        Self { delays, attempt: 0 }
    }

    fn reset(&mut self) {
        self.attempt = 0;
    }

    fn next_delay(&mut self) -> Duration {
        let index = self.attempt.min(self.delays.len() - 1);
        self.attempt = self.attempt.saturating_add(1);
        self.delays[index]
    }

    /// Waits for the next attempt, returning `false` when the pump must stop.
    ///
    /// A stop ends the wait. A wake retries at once, because the wake may be
    /// the event that announced the healed record.
    async fn wait(&mut self, stop: &mut watch::Receiver<bool>, wake: &Notify) -> bool {
        if *stop.borrow() {
            return false;
        }
        let delay = self.next_delay();
        tokio::select! {
            biased;
            _ = stop.changed() => false,
            _ = wake.notified() => true,
            _ = tokio::time::sleep(delay) => true,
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
    fn is_main(self) -> bool {
        matches!(self, Self::Main(_, _))
    }

    /// The Conversation this lane belongs to, when it is a Main lane.
    fn chat(self) -> Option<Id> {
        match self {
            Self::Main(chat, _) => Some(chat),
            Self::Subagent(_) => None,
        }
    }

    /// The Thread this lane belongs to, when it is a threaded Main lane.
    fn thread(self) -> Option<Id> {
        match self {
            Self::Main(_, thread) => thread,
            Self::Subagent(_) => None,
        }
    }

    /// Whether the Run works in this lane.
    fn holds(self, run: &RunView) -> bool {
        match self {
            Self::Main(chat, thread) => {
                run.subagent.is_none() && run.chat == chat && run.thread_id == thread
            }
            Self::Subagent(subagent) => run.subagent == Some(subagent),
        }
    }

    /// The Subagent this lane belongs to, or `None` for a Main lane.
    fn subagent(self) -> Option<Id> {
        match self {
            Self::Main(_, _) => None,
            Self::Subagent(subagent) => Some(subagent),
        }
    }

    /// Chooses the lane for one Run from its Conversation, optional Thread, and optional Subagent.
    fn for_run(chat: Id, thread: Option<Id>, subagent: Option<Id>) -> Self {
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

        Self {
            clock,
            bots: Mutex::new(HashMap::new()),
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
            #[cfg(any(test, feature = "test-support"))]
            child_iterations: AtomicU64::new(0),
            #[cfg(any(test, feature = "test-support"))]
            reconcile_passes: AtomicU64::new(0),
            #[cfg(any(test, feature = "test-support"))]
            reconcile_finished: AtomicU64::new(0),
        }
    }

    fn delivery_batch_window(&self) -> Duration {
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

    fn retry_delays(&self) -> [Duration; 4] {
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

    fn next_worker_id(&self) -> u64 {
        self.next_worker_id.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn clear_wake_pending(&self, bot: Id, lane: Lane, worker_id: u64) {
        match lane {
            Lane::Main(chat, thread) => {
                if let Ok(mut bots) = self.bots.lock()
                    && let Some(pump) = bots.get_mut(&(bot, chat, thread))
                    && pump.worker.as_ref().is_some_and(|(id, _)| *id == worker_id)
                {
                    pump.wake_pending = false;
                }
            }
            Lane::Subagent(subagent) => {
                if let Ok(mut subagents) = self.subagents.lock()
                    && let Some(pump) = subagents.get_mut(&(bot, subagent))
                    && pump.worker.as_ref().is_some_and(|(id, _)| *id == worker_id)
                {
                    pump.wake_pending = false;
                }
            }
        }
    }

    fn has_wake_pending(&self, bot: Id, lane: Lane, worker_id: u64) -> bool {
        match lane {
            Lane::Main(chat, thread) => self.bots.lock().ok().is_some_and(|bots| {
                bots.get(&(bot, chat, thread)).is_some_and(|pump| {
                    pump.wake_pending
                        && pump.worker.as_ref().is_some_and(|(id, _)| *id == worker_id)
                })
            }),
            Lane::Subagent(subagent) => self.subagents.lock().ok().is_some_and(|subagents| {
                subagents.get(&(bot, subagent)).is_some_and(|pump| {
                    pump.wake_pending
                        && pump.worker.as_ref().is_some_and(|(id, _)| *id == worker_id)
                })
            }),
        }
    }

    /// Starts the Pod drain: no new Run, Step, Model attempt, or Action starts.
    ///
    /// Unlike [`Self::stop`], a drain does not abort a pump or abandon the Run
    /// it works: the current Model attempt or Action finishes, and the Run
    /// stays `Running` in the record for its new owner to resume. A pump that
    /// was waiting for the next queued Run stops at its next check.
    pub fn begin_drain(&self) {
        let _gate = self.drain_gate.lock().expect("drain gate");
        self.draining.store(true, Ordering::SeqCst);
        let _ = self.drain.send_replace(true);
    }

    /// Returns whether the Pod began draining.
    pub fn draining(&self) -> bool {
        self.draining.load(Ordering::SeqCst)
    }

    /// Takes one Run execution slot unless the Pod is draining.
    ///
    /// The caller holds the returned guard until the Run's pump work ends;
    /// [`Self::wait_for_drain`] waits for the last guard to drop. The drain
    /// gate makes the check and the count change atomic with
    /// [`Self::begin_drain`], so no execution begins after a drain returns.
    fn begin_work(&self) -> Option<DrainWork<'_>> {
        let _gate = self.drain_gate.lock().expect("drain gate");
        if self.draining.load(Ordering::SeqCst) {
            return None;
        }
        *self.active_work.lock().expect("drain accounting") += 1;
        Some(DrainWork { runs: self })
    }

    /// Subscribes to the Space stop signal.
    ///
    /// A lazy Computer wait ends when the Space stops, so it must observe the
    /// same transition every pump observes.
    pub fn stop_changes(&self) -> watch::Receiver<bool> {
        self.stop.subscribe()
    }

    /// Subscribes to the Pod drain signal.
    pub fn drain_changes(&self) -> watch::Receiver<bool> {
        self.drain.subscribe()
    }

    /// Takes one background pre-compaction slot for a lane, if the lane is
    /// single-flight, outside failure backoff, has no staged commit, and the
    /// Space-level permit is free. Never waits.
    pub(crate) fn begin_background_compaction(
        self: &Arc<Self>,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
    ) -> Option<BackgroundCompactionGuard> {
        let lane = (bot, chat, thread);
        let now = self.clock.monotonic_now();
        let mut lanes = self
            .bg_compactions
            .lanes
            .lock()
            .expect("background compactions lock");
        lanes.retain(|_, state| !state.is_idle() && !state.is_expired(now));
        if let Some(state) = lanes.get(&lane)
            && (state.in_flight
                || state.pending_commit.is_some()
                || state.next_attempt_at.is_some_and(|at| now < at))
        {
            return None;
        }
        let permit = Arc::clone(&self.bg_compactions.permit)
            .try_acquire_owned()
            .ok()?;
        lanes.entry(lane).or_default().in_flight = true;

        Some(BackgroundCompactionGuard {
            runs: Arc::clone(self),
            lane,
            _permit: permit,
            settled: false,
        })
    }

    /// Records how one background task settled its lane.
    fn settle_background_lane(&self, lane: MainLaneKey, outcome: BackgroundLaneOutcome) {
        let mut lanes = self
            .bg_compactions
            .lanes
            .lock()
            .expect("background compactions lock");
        let state = lanes.entry(lane).or_default();
        state.in_flight = false;
        match outcome {
            BackgroundLaneOutcome::Success => {
                state.consecutive_failures = 0;
                state.last_failed_up_to_seq = None;
                state.next_attempt_at = None;
            }
            BackgroundLaneOutcome::Failure(up_to_seq) => {
                state.consecutive_failures = state.consecutive_failures.saturating_add(1);
                if let Some(seq) = up_to_seq {
                    state.last_failed_up_to_seq = Some(seq);
                }
                let index = usize::try_from(state.consecutive_failures.saturating_sub(1))
                    .unwrap_or(usize::MAX)
                    .min(BG_COMPACTION_BACKOFF.len() - 1);
                state.next_attempt_at =
                    Some(self.clock.monotonic_now() + BG_COMPACTION_BACKOFF[index]);
            }
            BackgroundLaneOutcome::Skipped => {}
        }
        if state.is_idle() {
            lanes.remove(&lane);
        }
    }

    /// Tracks one spawned background task so shutdown can abort and join it.
    pub(crate) fn track_background_task(&self, handle: JoinHandle<()>) {
        let mut tasks = self
            .bg_compactions
            .tasks
            .lock()
            .expect("background compactions lock");
        tasks.retain(|task| !task.is_finished());
        tasks.push(handle);
    }

    /// Returns the cut a lane last failed a background summary on.
    pub(crate) fn last_failed_background_up_to(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
    ) -> Option<Seq> {
        self.bg_compactions
            .lanes
            .lock()
            .expect("background compactions lock")
            .get(&(bot, chat, thread))
            .and_then(|state| state.last_failed_up_to_seq)
    }

    /// Stages one finished summary until the lane's foreground Run ends.
    ///
    /// A newer cut replaces an older staged one; an older cut never does.
    pub(crate) fn store_pending_background_compaction(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        prepared: PreparedCompaction,
    ) {
        let mut lanes = self
            .bg_compactions
            .lanes
            .lock()
            .expect("background compactions lock");
        let state = lanes.entry((bot, chat, thread)).or_default();
        if state
            .pending_commit
            .as_ref()
            .is_some_and(|pending| pending.up_to_seq >= prepared.up_to_seq)
        {
            return;
        }
        state.pending_commit = Some(prepared);
    }

    /// Puts a staged summary back after a transient read failure, unless a
    /// newer cut was staged meanwhile.
    fn restore_pending_background_compaction(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        prepared: PreparedCompaction,
    ) {
        let mut lanes = self
            .bg_compactions
            .lanes
            .lock()
            .expect("background compactions lock");
        let state = lanes.entry((bot, chat, thread)).or_default();
        if state
            .pending_commit
            .as_ref()
            .is_none_or(|pending| pending.up_to_seq < prepared.up_to_seq)
        {
            state.pending_commit = Some(prepared);
        }
    }

    /// Test seam: stages one summary the way a finished background task would.
    #[cfg(any(test, feature = "test-support"))]
    pub fn stage_background_compaction_for_test(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        prepared: PreparedCompaction,
    ) {
        self.store_pending_background_compaction(bot, chat, thread, prepared);
    }

    /// Commits a staged background summary now that the lane is idle.
    ///
    /// The caller holds the Bot's gate. A staged summary whose cut was already
    /// passed by a newer compaction is dropped, and a Store refusal (such as a
    /// Bot deleted while the task ran) is ignored silently: the reducer's
    /// `ChatCompacted` rules are the final authority on monotonicity and
    /// liveness.
    pub(crate) async fn flush_pending_background_compaction(
        &self,
        store: &neha_record::store::ProjectedStore,
        state: neha_record::state::StateRef<'_>,
        host: &dyn BotHost,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
    ) {
        if self.draining() {
            return;
        }
        // Fail closed when the state lock is poisoned or any Main-lane Run is
        // still executing or waiting on this lane.
        let busy = match state.read() {
            Ok(guard) => self.main_lane_busy(&guard, bot, chat, thread),
            Err(_) => true,
        };
        if busy {
            return;
        }
        let lane = (bot, chat, thread);
        let prepared = {
            let mut lanes = self
                .bg_compactions
                .lanes
                .lock()
                .expect("background compactions lock");
            let taken = lanes
                .get_mut(&lane)
                .and_then(|state| state.pending_commit.take());
            if lanes.get(&lane).is_some_and(BackgroundLaneState::is_idle) {
                lanes.remove(&lane);
            }
            taken
        };
        let Some(prepared) = prepared else {
            return;
        };
        match compaction_accounts_active(state, host, prepared.bot, prepared.acting).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(_) => {
                self.restore_pending_background_compaction(
                    prepared.bot,
                    prepared.chat,
                    prepared.thread,
                    prepared,
                );
                return;
            }
        }
        match store
            .reader()
            .compaction(prepared.chat, prepared.thread, prepared.bot)
            .await
        {
            Ok(Some(latest)) if latest.up_to_seq >= prepared.up_to_seq => return,
            Ok(_) => {}
            Err(_) => {
                // Keep the staged summary for the next idle check.
                self.restore_pending_background_compaction(
                    prepared.bot,
                    prepared.chat,
                    prepared.thread,
                    prepared,
                );
                return;
            }
        }
        let Ok(data) = serde_json::to_value(Compacted {
            chat: prepared.chat,
            thread: prepared.thread,
            bot: prepared.bot,
            up_to_seq: prepared.up_to_seq,
            summary: neha::computer::sanitize_nul(prepared.summary),
        }) else {
            return;
        };
        let command = Id::new();
        let draft = EventDraft::new(EventKind::ChatCompacted, Author::Bot(prepared.bot), data)
            .acting(prepared.acting);
        if let Err(error) = store
            .append(AppendRequest::new(
                command,
                format!("run.record:{command}"),
                vec![draft],
            ))
            .await
        {
            tracing::warn!(
                target: "neha::store",
                event = "store.fail",
                operation = "record_background_compaction",
                error_message = scrub_error(&error.to_string()).as_str(),
                "cannot record a staged background compaction"
            );
        }
    }

    /// Test seam: commits a staged background summary now that the lane is
    /// idle, without a real background task.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn flush_background_compaction_for_test(
        &self,
        store: &neha_record::store::ProjectedStore,
        state: neha_record::state::StateRef<'_>,
        host: &dyn BotHost,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
    ) {
        self.flush_pending_background_compaction(store, state, host, bot, chat, thread)
            .await;
    }

    /// Test seam: waits for every in-flight background compaction task to
    /// settle and exit naturally without aborting it.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn join_background_compactions_for_test(&self) {
        let _all = self
            .bg_compactions
            .permit
            .acquire_many(MAX_CONCURRENT_BG_COMPACTIONS as u32)
            .await;
        let tasks: Vec<JoinHandle<()>> = self
            .bg_compactions
            .tasks
            .lock()
            .expect("background compactions lock")
            .drain(..)
            .collect();
        for task in tasks {
            let _ = task.await;
        }
    }

    /// Ends one Run execution and wakes a drain waiter when it was the last.
    fn end_work(&self) {
        let last = {
            let mut active = self.active_work.lock().expect("drain accounting");
            *active -= 1;
            *active == 0
        };
        if last {
            self.drain_idle.notify_waiters();
        }
    }

    /// Waits until every Run pump reached a safe point, or the budget expires.
    ///
    /// Returns `true` when no Run execution is in flight: every active pump
    /// either returned or parked, and the record is ready to hand off.
    /// Returns `false` when `budget` elapsed; the caller then falls back to
    /// [`Self::shutdown`], which aborts what is left. Call
    /// [`Self::begin_drain`] first, or a pump may still take new work.
    pub async fn wait_for_drain(&self, budget: Duration) -> bool {
        tokio::time::timeout(budget, async {
            loop {
                if *self.active_work.lock().expect("drain accounting") == 0 {
                    return;
                }
                let idle = self.drain_idle.notified();
                tokio::pin!(idle);
                idle.as_mut().enable();
                if *self.active_work.lock().expect("drain accounting") == 0 {
                    return;
                }
                idle.as_mut().await;
            }
        })
        .await
        .is_ok()
            || *self.active_work.lock().expect("drain accounting") == 0
    }

    /// Reseeds in-flight `FirstUseLocal` claims from SQL-loaded pending Approval
    /// rows when a Space wakes from passivation or restarts, preventing a
    /// concurrent lane from raising a duplicate first-use card.
    pub fn reseed_first_use_with(
        &self,
        state: &neha_record::state::State,
        pending_approvals: &[neha_record::state::ApprovalView],
    ) {
        let mut claims = self.first_use.lock().expect("first-use lock");
        for approval in pending_approvals {
            if approval.reason != neha::record::ApprovalReason::FirstUseLocal
                || approval.decided.is_some()
                || approval.expired
            {
                continue;
            }
            let still_waiting = state.runs.get(&approval.run).is_some_and(|run| {
                run.status == RunStatus::Waiting && run.approval == Some(approval.approval)
            });
            if !still_waiting {
                continue;
            }
            claims
                .entry((approval.bot, approval.acting, approval.computer))
                .or_insert_with(|| {
                    let (sender, _) = watch::channel(0_u64);
                    let token = self.first_use_token.fetch_add(1, Ordering::SeqCst) + 1;
                    (approval.run, token, sender)
                });
        }
    }

    /// Reseeds in-flight `FirstUseLocal` claims from pending Approval cards a
    /// caller loaded for `state` when a Space wakes from passivation or
    /// restarts, preventing a concurrent lane from raising a duplicate
    /// first-use card.
    #[cfg(any(test, feature = "test-support"))]
    pub fn reseed_first_use(
        &self,
        state: &neha_record::state::State,
        pending_approvals: &[neha_record::state::ApprovalView],
    ) {
        self.reseed_first_use_with(state, pending_approvals);
    }

    /// Reclaims a deleted Bot's main pumps, any Subagent pumps, delivery
    /// coordinator, and first-use claims so deleted Bots leave no idle Tokio
    /// tasks or map rows.
    pub async fn retire_bot(&self, bot: Id) {
        let workers: Vec<JoinHandle<()>> = {
            let mut bots = self.bots.lock().expect("run queue lock");
            let mut workers = Vec::new();
            let bot_keys: Vec<(Id, Id, Option<Id>)> =
                bots.keys().copied().filter(|(b, _, _)| *b == bot).collect();
            for key in bot_keys {
                if let Some(pump) = bots.remove(&key)
                    && let Some((_, worker)) = pump.worker
                {
                    workers.push(worker);
                }
            }
            let mut subagents = self.subagents.lock().expect("subagent queue lock");
            let keys: Vec<(Id, Id)> = subagents
                .keys()
                .copied()
                .filter(|(b, _)| *b == bot)
                .collect();
            for key in keys {
                if let Some(pump) = subagents.remove(&key)
                    && let Some((_, worker)) = pump.worker
                {
                    workers.push(worker);
                }
            }
            let mut deliveries = self.deliveries.lock().expect("delivery coordinator lock");
            if let Some(coordinator) = deliveries.remove(&bot)
                && let Some(worker) = coordinator.worker
            {
                workers.push(worker);
            }
            workers
        };
        let released: Vec<watch::Sender<u64>> = {
            let mut claims = self.first_use.lock().expect("first-use lock");
            let keys: Vec<FirstUseKey> = claims
                .keys()
                .copied()
                .filter(|(b, _, _)| *b == bot)
                .collect();
            keys.into_iter()
                .filter_map(|key| claims.remove(&key).map(|(_, _, sender)| sender))
                .collect()
        };
        for sender in released {
            let _ = sender.send_replace(0);
        }
        for worker in workers {
            worker.abort();
            let _ = worker.await;
        }
    }

    /// Claims the first-use approval for one Local Computer.
    ///
    /// The first caller inserts a claim and returns; a later caller subscribes
    /// to the claim's watch before releasing the lock, so a release that lands
    /// between the check and the wait still wakes it.
    #[cfg(test)]
    pub async fn claim_first_use(&self, key: FirstUseKey, owner: Id) -> FirstUseClaim<'_> {
        self.claim_first_use_inner(key, owner, None).await
    }

    /// Claims the first-use approval, clearing a claim whose owner is gone or
    /// already terminal. A Group deletion or member removal can end the owner
    /// without running its recorder cleanup.
    pub async fn claim_first_use_with_state(
        &self,
        key: FirstUseKey,
        owner: Id,
        state: neha_record::state::StateRef<'_>,
    ) -> FirstUseClaim<'_> {
        self.claim_first_use_inner(key, owner, Some(state)).await
    }

    async fn claim_first_use_inner(
        &self,
        key: FirstUseKey,
        owner: Id,
        state: Option<neha_record::state::StateRef<'_>>,
    ) -> FirstUseClaim<'_> {
        loop {
            // A draining Pod hands the Space to a new owner: a Lane waiting
            // behind another Lane's first-use card stops waiting here instead
            // of holding the drain open. The unowned claim releases nothing.
            if self.draining() {
                return FirstUseClaim {
                    runs: self,
                    key,
                    token: 0,
                    held: false,
                };
            }
            let (token, wait) = {
                let mut claims = self.first_use.lock().expect("first use lock");
                let existing = claims.get(&key).map(|(existing_owner, token, sender)| {
                    (*existing_owner, *token, sender.subscribe())
                });
                match existing {
                    Some((existing_owner, existing_token, receiver)) => {
                        let stale = state.is_some_and(|state| {
                            state.read().is_ok_and(|state| {
                                state
                                    .runs
                                    .get(&existing_owner)
                                    .is_none_or(|run| !run.status.is_active())
                            })
                        });
                        if stale {
                            let notify = claims.remove(&key).map(|(_, _, notify)| notify);
                            drop(claims);
                            if let Some(notify) = notify {
                                notify.send_replace(0);
                            }
                            continue;
                        }
                        (existing_token, Some(receiver))
                    }
                    None => {
                        let (sender, _) = tokio::sync::watch::channel(0_u64);
                        let token = self.first_use_token.fetch_add(1, Ordering::SeqCst) + 1;
                        claims.insert(key, (owner, token, sender));
                        (token, None)
                    }
                }
            };
            let Some(mut receiver) = wait else {
                return FirstUseClaim {
                    runs: self,
                    key,
                    token,
                    held: true,
                };
            };
            let mut drain = self.drain.subscribe();
            if *drain.borrow_and_update() {
                continue;
            }
            if state.is_some() {
                // A cancellation can end the owner without running the
                // recorder's cleanup (a Group member removal cancels the Run).
                // Recheck the owner periodically instead of sleeping forever.
                tokio::select! {
                    _ = receiver.changed() => {}
                    _ = drain.changed() => {}
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
            } else {
                tokio::select! {
                    _ = receiver.changed() => {}
                    _ = drain.changed() => {}
                }
            }
        }
    }

    /// Releases the claim only when the guard's token still owns the key.
    fn release_first_use_if_owned(&self, key: FirstUseKey, token: u64) {
        let notify = {
            let mut claims = self.first_use.lock().expect("first use lock");
            if claims.get(&key).is_some_and(|(_, held, _)| *held == token) {
                claims.remove(&key).map(|(_, _, notify)| notify)
            } else {
                None
            }
        };
        if let Some(notify) = notify {
            notify.send_replace(0);
        }
    }

    /// Releases the first-use claim after its decision or expiry.
    pub fn release_first_use(&self, key: (Id, Id, Id)) {
        let sender = self
            .first_use
            .lock()
            .expect("first use lock")
            .remove(&key)
            .map(|(_, _, sender)| sender);
        if let Some(sender) = sender {
            sender.send_replace(0);
        }
    }

    /// Releases every claim a terminal Run owned.
    pub fn release_first_use_for_run(&self, run: Id) {
        let mut senders = Vec::new();
        {
            let mut claims = self.first_use.lock().expect("first use lock");
            let keys: Vec<_> = claims
                .iter()
                .filter(|(_, (owner, _, _))| *owner == run)
                .map(|(key, _)| *key)
                .collect();
            for key in keys {
                if let Some((_, _, sender)) = claims.remove(&key) {
                    senders.push(sender);
                }
            }
        }
        for sender in senders {
            sender.send_replace(0);
        }
    }

    /// Waits until this Bot may take the next place in its queue.
    ///
    /// The caller holds the guard while it computes the place, records the
    /// run, and wakes the pump, so two commands never read the same place.
    ///
    /// Global lock order: this Bot admit lock comes before the command plane's
    /// computer-assignment lock.
    pub async fn admit(&self, bot: Id) -> neha_record::locks::OwnedLockGuard<()> {
        #[cfg(feature = "test-support")]
        let waiting = AdmitWaiter::new(bot);
        let admit = self.admits.lock(neha_record::locks::Rank::Admit, bot).await;
        #[cfg(feature = "test-support")]
        drop(waiting);

        admit
    }

    /// Returns this Bot's gate over its runs' lives.
    ///
    /// Every writer of a run's events holds the gate while it reads the run's
    /// status and records its events: the run's own loop, a stop, a start, and
    /// a run's end. The record therefore never holds an event a run wrote after
    /// it ended, and a stop is never overwritten by the step it interrupted.
    pub async fn gate(&self, bot: Id) -> neha_record::locks::OwnedLockGuard<()> {
        #[cfg(feature = "test-support")]
        let waiting = GateWaiter::new(bot);
        let gate = self.gates.lock(neha_record::locks::Rank::Gate, bot).await;
        #[cfg(feature = "test-support")]
        drop(waiting);

        gate
    }

    /// Returns the Run this Bot's pump is executing in `(chat, thread)`, when one is.
    ///
    /// The caller holds the Bot's gate for the answer to be the one a steer
    /// decision and a finish guard agree on. A marker left by a finished task
    /// is not activity, matching [`Self::has_active_run`].
    #[must_use]
    pub fn active_run(&self, bot: Id, chat: Id, thread: Option<Id>) -> Option<Id> {
        self.bots
            .lock()
            .expect("run queue lock")
            .get(&(bot, chat, thread))
            .filter(|pump| {
                pump.worker
                    .as_ref()
                    .is_some_and(|(_, worker)| !worker.is_finished())
            })
            .and_then(|pump| pump.active_run)
    }

    /// Returns the Run this Bot's pump is actively executing in `(chat, thread)`,
    /// also matching a Group `Automation` Run that started on `(bot, chat, None)`
    /// and backfilled its `run.thread_id` to `Some(thread)` mid-run.
    ///
    /// Lock order: caller holds `state`, this acquires `bots`.
    #[must_use]
    pub fn active_run_for_thread(
        &self,
        state: &neha_record::state::State,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
    ) -> Option<Id> {
        if let Some(run) = self.active_run(bot, chat, thread) {
            return Some(run);
        }
        if thread.is_some()
            && let Some(run) = self.active_run(bot, chat, None)
            && state
                .runs
                .get(&run)
                .is_some_and(|view| view.thread_id == thread)
        {
            return Some(run);
        }
        None
    }

    /// Returns whether one Main lane still has an open Run, either actively
    /// executing on a pump or projected as `Running` / `Waiting` in `state`.
    ///
    /// Lock order: caller holds `state`, this acquires `bots`.
    pub(crate) fn main_lane_busy(
        &self,
        state: &neha_record::state::State,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
    ) -> bool {
        self.active_run_for_thread(state, bot, chat, thread)
            .is_some()
            || state.runs.values().any(|run| {
                run.bot == bot
                    && run.chat == chat
                    && run.thread_id == thread
                    && run.subagent.is_none()
                    && matches!(run.status, RunStatus::Running | RunStatus::Waiting)
            })
    }

    /// Returns any executing Main-lane Run for `bot` across its Conversation
    /// and Thread lanes, for tests that only hold a Bot ID.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn any_active_main_run_for_test(&self, bot: Id) -> Option<Id> {
        self.bots
            .lock()
            .expect("run queue lock")
            .iter()
            .filter(|((b, _, _), pump)| {
                *b == bot
                    && pump
                        .worker
                        .as_ref()
                        .is_some_and(|(_, worker)| !worker.is_finished())
            })
            .find_map(|(_, pump)| pump.active_run)
    }

    /// Returns how many Main-lane Runs `bot` is actively executing across all
    /// Conversations and Threads right now, optionally excluding one Run ID.
    ///
    /// Waiting Runs and Subagent Runs are never counted here.
    #[must_use]
    pub fn executing_main_count(&self, bot: Id, exclude: Option<Id>) -> usize {
        self.bots
            .lock()
            .expect("run queue lock")
            .iter()
            .filter(|((b, _, _), pump)| {
                *b == bot
                    && pump.active_run.is_some_and(|id| Some(id) != exclude)
                    && pump
                        .worker
                        .as_ref()
                        .is_some_and(|(_, worker)| !worker.is_finished())
            })
            .count()
    }

    /// Returns whether this exact run still has a live pump task. A marker left
    /// by a finished task is not activity.
    pub fn has_active_run(&self, run: Id) -> bool {
        let live = |pump: &Pump| {
            pump.active_run == Some(run)
                && pump
                    .worker
                    .as_ref()
                    .is_some_and(|(_, worker)| !worker.is_finished())
        };
        self.bots.lock().expect("run queue lock").values().any(live)
            || self
                .subagents
                .lock()
                .expect("subagent queue lock")
                .values()
                .any(live)
    }

    /// Marks one Run as the Bot's executing Run.
    ///
    /// The caller holds the Bot's gate: a send that reads the marker and
    /// records a steer holds the same gate, so the marker it saw is the one
    /// the pump set.
    pub fn set_active(&self, bot: Id, lane: Lane, run: Id) {
        match lane {
            Lane::Main(chat, thread) => {
                let mut bots = self.bots.lock().expect("run queue lock");
                bots.entry((bot, chat, thread))
                    .or_insert_with(Pump::new)
                    .active_run = Some(run);
            }
            Lane::Subagent(subagent) => {
                if let Some(pump) = self
                    .subagents
                    .lock()
                    .expect("subagent queue lock")
                    .get_mut(&(bot, subagent))
                {
                    pump.active_run = Some(run);
                }
            }
        }
    }

    /// Marks one Run as the lane's executing Run and returns the guard that
    /// clears the marker when the pump leaves it.
    fn set_active_guarded(&self, bot: Id, lane: Lane, run: Id) -> ActiveRunGuard<'_> {
        self.set_active(bot, lane, run);
        ActiveRunGuard {
            runs: self,
            bot,
            lane,
            run,
        }
    }

    /// Marks a Run's lane active and returns the guard that clears it.
    pub(crate) fn set_active_run_guarded(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        run: Id,
        subagent: Option<Id>,
    ) -> ActiveRunGuard<'_> {
        self.set_active_guarded(bot, Lane::for_run(chat, thread, subagent), run)
    }

    /// Returns the raw active-Run marker of one `(bot, chat, thread)` main pump, for
    /// tests that must tell a cleared marker from a hidden finished worker.
    #[cfg(any(test, feature = "test-support"))]
    pub fn active_run_marker_for_test(&self, bot: Id, chat: Id, thread: Option<Id>) -> Option<Id> {
        self.bots
            .lock()
            .expect("run queue lock")
            .get(&(bot, chat, thread))
            .and_then(|pump| pump.active_run)
    }

    /// Makes the next lane read of one Bot fail, for retry tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_next_lane_runs_for_test(&self, bot: Id, count: usize) {
        let mut failures = LANE_RUNS_FAILURES.lock().expect("lane failure lock");
        failures.get_or_insert_with(HashMap::new).insert(bot, count);
    }

    /// Makes the next pump of one Bot panic after it starts a Run, for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn panic_after_start_for_test(&self, bot: Id) {
        let mut flags = PANIC_AFTER_START.lock().expect("pump panic flag lock");
        flags.get_or_insert_with(HashMap::new).insert(bot, 1);
    }

    /// Starts one Subagent lane for a test without a full command.
    #[cfg(any(test, feature = "test-support"))]
    pub fn enqueue_subagent_for_test(&self, deps: &RunDeps, bot: Id, subagent: Id) {
        self.enqueue_subagent_deps(deps, bot, subagent);
    }

    /// Returns how many Subagent lanes the queue holds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn subagent_lanes_for_test(&self) -> usize {
        self.subagents.lock().expect("subagent queue lock").len()
    }

    /// Returns how many Main Bot lanes the queue holds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn bot_lanes_for_test(&self) -> usize {
        self.bots.lock().expect("run queue lock").len()
    }

    /// Clears the Bot's executing Run when it is the one named.
    ///
    /// A later Run that already set the marker is left alone: the named Run
    /// ended or went to wait, and the marker now describes the next one.
    pub fn clear_active(&self, bot: Id, lane: Lane, run: Id) {
        match lane {
            Lane::Main(chat, thread) => {
                let mut bots = self.bots.lock().expect("run queue lock");
                if let Some(pump) = bots.get_mut(&(bot, chat, thread))
                    && pump.active_run == Some(run)
                {
                    pump.active_run = None;
                }
            }
            Lane::Subagent(subagent) => {
                if let Some(pump) = self
                    .subagents
                    .lock()
                    .expect("subagent queue lock")
                    .get_mut(&(bot, subagent))
                    && pump.active_run == Some(run)
                {
                    pump.active_run = None;
                }
            }
        }
    }

    /// Clears the marker of a Run whatever lane it was in.
    pub fn clear_active_run(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        run: Id,
        subagent: Option<Id>,
    ) {
        self.clear_active(bot, Lane::for_run(chat, thread, subagent), run);
    }

    /// Marks a Run's lane active, choosing the lane from its Conversation, Thread, and Subagent.
    pub fn set_active_run(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        run: Id,
        subagent: Option<Id>,
    ) {
        self.set_active(bot, Lane::for_run(chat, thread, subagent), run);
    }

    /// Retires a Main `(bot, chat, thread)` lane that has drained, removing its
    /// pump and Task so idle Conversations and Threads do not leak pumps.
    async fn retire_main_lane(
        &self,
        deps: &RunDeps,
        (bot, chat, thread): MainLaneKey,
        worker_id: u64,
        wake: &Arc<Notify>,
        lane: &LaneRuns,
    ) -> SubagentRetire {
        let hot_has_work = deps.plane.state.read().ok().is_some_and(|state| {
            let queued_live = lane.queued.is_some_and(|id| {
                state.runs.get(&id).is_some_and(|run| {
                    run.bot == bot
                        && run.chat == chat
                        && run.thread_id == thread
                        && run.subagent.is_none()
                        && run.status == RunStatus::Queued
                })
            });
            let any_active = state.runs.values().any(|run| {
                run.bot == bot
                    && run.chat == chat
                    && run.thread_id == thread
                    && run.subagent.is_none()
                    && run.status.is_active()
            });
            queued_live || any_active
        });
        if hot_has_work {
            return SubagentRetire::Park;
        }
        {
            let mut bots = self.bots.lock().expect("run queue lock");
            let Some(pump) = bots.get(&(bot, chat, thread)) else {
                return SubagentRetire::Retired;
            };
            if !Arc::ptr_eq(&pump.wake, wake)
                || !pump.worker.as_ref().is_none_or(|(id, _)| *id == worker_id)
            {
                return SubagentRetire::Retired;
            }
            if pump.wake_pending {
                return SubagentRetire::Continue;
            }
            bots.remove(&(bot, chat, thread));
        }
        let read = deps
            .plane
            .store
            .reader()
            .lane_runs(LaneRunQuery {
                bot,
                chat: Some(chat),
                thread,
                subagent: None,
            })
            .await;
        match read {
            Ok(lane) if lane.queued.is_none() => SubagentRetire::Retired,
            _ => {
                self.wake_main(deps, bot, chat, thread);
                SubagentRetire::Retired
            }
        }
    }

    /// Retires a Subagent lane that has drained, removing its pump and Task.
    ///
    /// The lane's pass read the projection before it decided there was no
    /// work. A Run may still be recorded between that read and this removal;
    /// the pump is removed first and the projection is read again, and work
    /// that appeared starts a fresh pump instead of losing the wake that only
    /// this lane could consume. Returns whether the lane is gone.
    async fn retire_subagent_lane(
        &self,
        deps: &RunDeps,
        bot: Id,
        subagent: Id,
        worker_id: u64,
        wake: &Arc<Notify>,
        lane: &LaneRuns,
    ) -> SubagentRetire {
        let hot_has_work = deps.plane.state.read().ok().is_some_and(|state| {
            let queued_live = lane.queued.is_some_and(|id| {
                state.runs.get(&id).is_some_and(|run| {
                    run.bot == bot
                        && run.subagent == Some(subagent)
                        && run.status == RunStatus::Queued
                })
            });
            let active_live = lane.active_run.is_some_and(|id| {
                state.runs.get(&id).is_some_and(|run| {
                    run.bot == bot
                        && run.subagent == Some(subagent)
                        && run.status.is_active()
                        && run.status != RunStatus::Queued
                })
            });
            queued_live || active_live
        });
        if hot_has_work {
            return SubagentRetire::Park;
        }
        {
            let mut subagents = self.subagents.lock().expect("subagent queue lock");
            let Some(pump) = subagents.get(&(bot, subagent)) else {
                return SubagentRetire::Retired;
            };
            if !Arc::ptr_eq(&pump.wake, wake)
                || !pump.worker.as_ref().is_none_or(|(id, _)| *id == worker_id)
            {
                return SubagentRetire::Retired;
            }
            if pump.wake_pending {
                return SubagentRetire::Continue;
            }
            subagents.remove(&(bot, subagent));
        }
        let read = deps
            .plane
            .store
            .reader()
            .lane_runs(LaneRunQuery {
                bot,
                chat: None,
                thread: None,
                subagent: Some(subagent),
            })
            .await;
        match read {
            Ok(lane) if lane.queued.is_none() && lane.active_run.is_none() => {
                SubagentRetire::Retired
            }
            _ => {
                // Work appeared after this pass read the lane, or the read
                // failed. Start the lane again so the Run keeps a pump; a
                // shutdown refuses the start and leaves the record for the
                // next Space start.
                self.enqueue_subagent_deps(deps, bot, subagent);
                SubagentRetire::Retired
            }
        }
    }

    /// Returns whether a Bot's admit lock is held, for lock-order tests.
    #[cfg(feature = "test-support")]
    pub fn admit_held_for_test(&self, bot: Id) -> bool {
        self.admits.is_held(bot)
    }

    /// Wakes all active Main `(bot, chat, thread)` lanes, Subagent lanes, and
    /// the per-Bot delivery reconciliation coordinator.
    ///
    /// The record already holds the run, so a lost wake-up, or a pump that
    /// ended after a store failure, is healed by the next wake or start.
    pub fn enqueue_deps(&self, deps: &RunDeps, bot: Id) {
        let mut lanes: Vec<(Id, Option<Id>)> = {
            let Ok(state) = deps.plane.state.read() else {
                return;
            };
            if !Self::bot_has_live_state(&state, bot) {
                return;
            }
            state
                .runs
                .values()
                .filter(|run| run.bot == bot && run.subagent.is_none() && run.status.is_active())
                .map(|run| (run.chat, run.thread_id))
                .collect()
        };
        {
            let bots = self.bots.lock().expect("run queue lock");
            for (b, chat, thread) in bots.keys().copied() {
                if b == bot {
                    lanes.push((chat, thread));
                }
            }
        }
        lanes.sort_unstable();
        lanes.dedup();
        for (chat, thread) in lanes {
            self.wake_main(deps, bot, chat, thread);
        }
        self.wake_mains_from_projection(deps, bot, None, false);
        self.reconcile_deliveries_for_bot(deps, bot);
        self.wake_subagents_from_projection(deps, bot, None, false);
    }

    /// Returns whether `bot` still exists or still holds an active Run.
    fn bot_has_live_state(state: &neha_record::state::State, bot: Id) -> bool {
        state.bots.contains_key(&bot)
            || state
                .runs
                .values()
                .any(|run| run.bot == bot && run.status.is_active())
    }

    /// Holds the cancellation channel of one in-flight Run until the guard
    /// drops.
    ///
    /// The pump and the Run's execution each hold one guard; the channel is
    /// removed when the last one drops, so a later Run of the same Bot never
    /// inherits a stale cancellation.
    pub fn hold_cancel(&self, run: Id) -> (CancelHold<'_>, RunCancel) {
        let mut cancels = self.cancels.lock().expect("run cancel lock");
        let entry = cancels.entry(run).or_insert_with(|| {
            let (sender, _) = watch::channel(false);
            CancelEntry { sender, holders: 0 }
        });
        entry.holders += 1;
        let cancel = RunCancel {
            state: entry.sender.subscribe(),
        };
        (CancelHold { runs: self, run }, cancel)
    }

    /// Signals the cancellation channel of one in-flight Run, when one is held.
    ///
    /// A Run with no held channel is between executions: its stop command
    /// already recorded the terminal end, so its next start sees the record and
    /// never runs.
    pub fn cancel_run(&self, run: Id) {
        let cancels = self.cancels.lock().expect("run cancel lock");
        if let Some(entry) = cancels.get(&run) {
            entry.sender.send_replace(true);
        }
    }

    fn release_cancel(&self, run: Id) {
        let mut cancels = self.cancels.lock().expect("run cancel lock");
        let Some(entry) = cancels.get_mut(&run) else {
            return;
        };
        entry.holders = entry.holders.saturating_sub(1);
        if entry.holders == 0 {
            cancels.remove(&run);
        }
    }

    /// Makes the next executions of one Bot fail after they start, for tests
    /// of the pump's terminal-error path.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_execution_after_start_for_test(&self, bot: Id, count: usize) {
        let mut flags = FAIL_EXECUTION_AFTER_START
            .lock()
            .expect("pump failure flag lock");
        flags.get_or_insert_with(HashMap::new).insert(bot, count);
    }

    /// Wakes one `(bot, chat, thread)` Main pump, starting it when not running.
    pub fn wake_main(&self, deps: &RunDeps, bot: Id, chat: Id, thread: Option<Id>) {
        if !deps
            .plane
            .state
            .read()
            .is_ok_and(|state| Self::bot_has_live_state(&state, bot))
        {
            return;
        }
        {
            let mut bots = self.bots.lock().expect("run queue lock");
            // A shutdown that began before this call must not see a new pump.
            if *self.stop.borrow() || deps.is_closed() || self.draining() {
                return;
            }
            let pump = bots.entry((bot, chat, thread)).or_insert_with(Pump::new);
            if pump
                .worker
                .as_ref()
                .is_some_and(|(_, handle)| handle.is_finished())
            {
                pump.worker = None;
            }
            if pump.worker.is_none() {
                let wake = Arc::clone(&pump.wake);
                let stop = self.stop.subscribe();
                let worker_id = self.next_worker_id();
                pump.wake_pending = false;
                pump.worker = Some((
                    worker_id,
                    tokio::spawn(work(
                        deps.clone(),
                        bot,
                        Lane::Main(chat, thread),
                        worker_id,
                        wake,
                        stop,
                    )),
                ));
            } else {
                pump.wake_pending = true;
            }
            pump.wake.notify_one();
        }
    }

    /// Wakes the other Main `(bot, chat, thread)` lanes that hold queued or
    /// resumable work, after a Main Run releases a per-Bot concurrency slot.
    pub fn wake_queued_mains(&self, deps: &RunDeps, bot: Id, except: Option<(Id, Option<Id>)>) {
        // Strict global FIFO fairness: each lane is ordered by the `seq` of
        // its earliest executable Run (queued or parked resumable), so a lane
        // with a smaller UUID cannot jump ahead of an older queued lane. Only
        // as many lanes as there are free per-Bot concurrency slots wake; the
        // remaining lanes wake when the next slot frees. Runs that cannot
        // start now (an offline Local Automation, a ProcessEvent deferred
        // behind a Waiting ProcessEvent) never consume a wake slot, and
        // confirmed startable queued lanes take precedence over parked
        // resumable Running lanes whose readiness needs SQL wait rows.
        let (mut wake_lanes, limit) = deps
            .plane
            .state
            .read()
            .ok()
            .map(|state| {
                let candidates = state
                    .runs
                    .values()
                    .map(|run| (run.id, (run.chat, run.thread_id)));
                let lanes = collect_main_wake_lanes(
                    &state,
                    deps.plane.links.as_ref(),
                    bot,
                    except,
                    candidates,
                    &|run| self.has_active_run(run),
                );
                let limit = deps
                    .plane
                    .automation
                    .effective_limits(&state)
                    .max_concurrent_runs_per_bot as usize;
                (lanes, limit)
            })
            .unwrap_or_default();
        let available_slots = limit.saturating_sub(self.executing_main_count(bot, None));
        let parked_running = std::mem::take(&mut wake_lanes.parked_runs);
        if !parked_running.is_empty()
            && let Ok(mut state) = deps.plane.state.write()
        {
            let now = deps.plane.expiry.clock().now();
            for run in parked_running {
                if state
                    .runs
                    .get(&run)
                    .is_some_and(|view| view.status == RunStatus::Running)
                {
                    state.run_activity.insert(run, now);
                }
            }
        }
        for (chat, thread) in selected_main_wake_lanes(wake_lanes, available_slots) {
            self.wake_main(deps, bot, chat, thread);
        }
        self.wake_mains_from_projection(deps, bot, except, true);
    }

    /// Wakes active Main `(bot, chat, thread)` lanes using the partial active-Bot
    /// index so cold/evicted queued Runs are never stranded.
    fn wake_mains_from_projection(
        &self,
        deps: &RunDeps,
        bot: Id,
        except: Option<(Id, Option<Id>)>,
        queued_only: bool,
    ) {
        let mut tasks = self.wake_tasks.lock().expect("wake tasks lock");
        tasks.retain(|handle| !handle.is_finished());
        if *self.stop.borrow() || deps.is_closed() || self.draining() {
            return;
        }
        let deps = deps.clone();
        tasks.push(tokio::spawn(async move {
            if *deps.plane.runs.stop.borrow() || deps.is_closed() {
                return;
            }
            let candidates = match deps.plane.store.reader().active_main_runs(bot).await {
                Ok(rows) => rows,
                Err(error) => {
                    if *deps.plane.runs.stop.borrow() || deps.is_closed() {
                        return;
                    }
                    deps.plane.host.store_error("active_main_runs");
                    tracing::warn!(
                        target: "neha::store",
                        event = "store.fail",
                        operation = "active_main_runs",
                        bot_id = %bot,
                        error_message = scrub_error(&error.to_string()).as_str(),
                        "cannot read active Main lanes"
                    );
                    return;
                }
            };
            if *deps.plane.runs.stop.borrow() || deps.is_closed() || candidates.is_empty() {
                return;
            }
            let (wake_lanes, limit) = {
                let Ok(state) = deps.plane.state.read() else {
                    return;
                };
                let lanes = collect_main_wake_lanes(
                    &state,
                    deps.plane.links.as_ref(),
                    bot,
                    except,
                    candidates
                        .into_iter()
                        .map(|entry| (entry.run, (entry.chat, entry.thread))),
                    &|run| deps.plane.runs.has_active_run(run),
                );
                let limit = deps
                    .plane
                    .automation
                    .effective_limits(&state)
                    .max_concurrent_runs_per_bot as usize;
                (lanes, limit)
            };
            let selected = if queued_only {
                let available =
                    limit.saturating_sub(deps.plane.runs.executing_main_count(bot, None));
                selected_main_wake_lanes(wake_lanes, available)
            } else {
                selected_main_wake_lanes(wake_lanes, usize::MAX)
            };
            for (chat, thread) in selected {
                deps.plane.runs.wake_main(&deps, bot, chat, thread);
            }
        }));
    }

    /// Runs Subagent delivery reconciliation through one serialized per-Bot
    /// coordinator so concurrent Main pumps of the same Bot never reconcile
    /// deliveries twice or stall delivery.
    pub fn reconcile_deliveries_for_bot(&self, deps: &RunDeps, bot: Id) {
        if *self.stop.borrow() || deps.is_closed() || self.draining() {
            return;
        }
        if !deps
            .plane
            .state
            .read()
            .is_ok_and(|state| Self::bot_has_live_state(&state, bot))
        {
            return;
        }
        let mut deliveries = self.deliveries.lock().expect("delivery coordinator lock");
        if *self.stop.borrow() || deps.is_closed() || self.draining() {
            return;
        }
        let entry = deliveries
            .entry(bot)
            .or_insert_with(|| DeliveryCoordinator {
                rerun: false,
                worker: None,
            });
        if entry
            .worker
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            entry.rerun = true;
            return;
        }
        entry.rerun = false;
        let deps = deps.clone();
        entry.worker = Some(tokio::spawn(async move {
            neha_record::locks::pump_root(async move {
                loop {
                    if *deps.plane.runs.stop.borrow()
                        || deps.is_closed()
                        || deps.plane.runs.draining()
                    {
                        break;
                    }
                    #[cfg(any(test, feature = "test-support"))]
                    deps.plane
                        .runs
                        .reconcile_passes
                        .fetch_add(1, Ordering::SeqCst);
                    if let Err(error) = reconcile_deliveries(&deps, bot).await {
                        tracing::warn!(
                            target: "neha::runs",
                            event = "subagent.deliveries.reconcile",
                            bot_id = %bot,
                            error = %error,
                            "a finished Subagent could not be reconciled"
                        );
                    }
                    #[cfg(any(test, feature = "test-support"))]
                    deps.plane
                        .runs
                        .reconcile_finished
                        .fetch_add(1, Ordering::SeqCst);

                    let should_rerun = {
                        let Ok(mut deliveries) = deps.plane.runs.deliveries.lock() else {
                            break;
                        };
                        if let Some(coord) = deliveries.get_mut(&bot)
                            && coord.rerun
                            && !*deps.plane.runs.stop.borrow()
                            && !deps.is_closed()
                            && !deps.plane.runs.draining()
                        {
                            coord.rerun = false;
                            true
                        } else {
                            deliveries.remove(&bot);
                            false
                        }
                    };
                    if !should_rerun {
                        break;
                    }
                }
            })
            .await;
        }));
    }

    /// Wakes the Subagent lanes that hold queued work, optionally excepting
    /// the lane that just released a concurrency slot.
    pub fn wake_queued_subagents(&self, deps: &RunDeps, bot: Id, except: Option<Id>) {
        self.wake_subagents_from_projection(deps, bot, except, true);
    }

    /// Wakes active Subagent lanes of `bot` using the partial Subagent index,
    /// without scanning every Hot Run.
    ///
    /// A short background task queries `runs_active_subagent` and verifies
    /// each candidate against Hot so only lanes matching `queued_only` are
    /// started or woken.
    fn wake_subagents_from_projection(
        &self,
        deps: &RunDeps,
        bot: Id,
        except: Option<Id>,
        queued_only: bool,
    ) {
        let mut tasks = self.wake_tasks.lock().expect("wake tasks lock");
        tasks.retain(|handle| !handle.is_finished());
        if *self.stop.borrow() || deps.is_closed() || self.draining() {
            return;
        }
        let deps = deps.clone();
        tasks.push(tokio::spawn(async move {
            if *deps.plane.runs.stop.borrow() || deps.is_closed() {
                return;
            }
            let candidates = match deps.plane.store.reader().active_subagent_runs(bot).await {
                Ok(rows) => rows,
                Err(error) => {
                    if *deps.plane.runs.stop.borrow() || deps.is_closed() {
                        return;
                    }
                    deps.plane.host.store_error("active_subagent_runs");
                    tracing::warn!(
                        target: "neha::store",
                        event = "store.fail",
                        operation = "active_subagent_runs",
                        bot_id = %bot,
                        error_message = scrub_error(&error.to_string()).as_str(),
                        "cannot read active Subagent lanes"
                    );
                    return;
                }
            };
            if *deps.plane.runs.stop.borrow() || deps.is_closed() || candidates.is_empty() {
                return;
            }
            let mut subagents = {
                let Ok(state) = deps.plane.state.read() else {
                    return;
                };
                candidates
                    .into_iter()
                    .filter(|entry| Some(entry.subagent) != except)
                    .filter(|entry| {
                        state.runs.get(&entry.run).is_some_and(|run| {
                            run.bot == bot
                                && run.subagent == Some(entry.subagent)
                                && if queued_only {
                                    run.status == RunStatus::Queued
                                } else {
                                    run.status.is_active()
                                }
                        })
                    })
                    .map(|entry| entry.subagent)
                    .collect::<Vec<_>>()
            };
            subagents.sort_unstable();
            subagents.dedup();
            for subagent in subagents {
                deps.plane.runs.enqueue_subagent_deps(&deps, bot, subagent);
            }
        }));
    }

    /// Wakes one Subagent lane, starting its pump when it is not running.
    fn enqueue_subagent_deps(&self, deps: &RunDeps, bot: Id, subagent: Id) {
        if !deps
            .plane
            .state
            .read()
            .is_ok_and(|state| Self::bot_has_live_state(&state, bot))
        {
            return;
        }
        let mut subagents = self.subagents.lock().expect("subagent queue lock");
        if *self.stop.borrow() || deps.is_closed() || self.draining() {
            return;
        }
        let pump = subagents.entry((bot, subagent)).or_insert_with(Pump::new);
        if pump
            .worker
            .as_ref()
            .is_some_and(|(_, handle)| handle.is_finished())
        {
            pump.worker = None;
        }
        if pump.worker.is_none() {
            let wake = Arc::clone(&pump.wake);
            let stop = self.stop.subscribe();
            let worker_id = self.next_worker_id();
            pump.wake_pending = false;
            pump.worker = Some((
                worker_id,
                tokio::spawn(work(
                    deps.clone(),
                    bot,
                    Lane::Subagent(subagent),
                    worker_id,
                    wake,
                    stop,
                )),
            ));
        } else {
            pump.wake_pending = true;
        }
        pump.wake.notify_one();
    }

    /// Wakes every Bot that has a run waiting in the record.
    ///
    /// A start after a stop and a Computer connecting or leaving need it: the
    /// pumps then work the record in its own order, so no wake-up has to be
    /// remembered.
    pub fn wake_all_deps(&self, deps: &RunDeps) {
        if *self.stop.borrow() || deps.is_closed() || self.draining() {
            return;
        }
        let denied_waiting = deps.plane.store.denied_waiting_runs().unwrap_or_default();
        let (bots, check_bots): (Vec<Id>, Vec<Id>) = {
            let Ok(state) = deps.plane.state.read() else {
                return;
            };
            let mut bots: Vec<Id> = state
                .runs
                .values()
                .filter(|run| {
                    run.status == RunStatus::Queued
                        || run.status == RunStatus::Running
                        || (run.status == RunStatus::Waiting && denied_waiting.contains(&run.id))
                        // A finished Subagent with no delivery Run is the
                        // crash-recovery case: the main pump reconciles it.
                        || (run.subagent.is_some()
                            && run.status.is_terminal()
                            && run.status != RunStatus::Cancelled
                            && !run.delivered)
                })
                .map(|run| run.bot)
                .collect();
            bots.sort_unstable();
            bots.dedup();
            // Evicted terminal Subagent Runs live in `runs`, not Hot
            // `state.runs`; check the remaining Bots asynchronously through
            // `wake_tasks` so a cold open or handoff still reconciles them.
            let check_bots: Vec<Id> = state
                .bots
                .keys()
                .copied()
                .filter(|bot| bots.binary_search(bot).is_err())
                .collect();
            (bots, check_bots)
        };
        for bot in bots {
            self.enqueue_deps(deps, bot);
        }
        if !check_bots.is_empty()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let mut tasks = self.wake_tasks.lock().expect("wake tasks lock");
            tasks.retain(|task| !task.is_finished());
            if *self.stop.borrow() || deps.is_closed() || self.draining() {
                return;
            }
            let deps = deps.clone();
            tasks.push(handle.spawn(async move {
                if *deps.plane.runs.stop.borrow() || deps.is_closed() || deps.plane.runs.draining()
                {
                    return;
                }
                for bot in check_bots {
                    if *deps.plane.runs.stop.borrow()
                        || deps.is_closed()
                        || deps.plane.runs.draining()
                    {
                        return;
                    }
                    let pending = match deps
                        .plane
                        .store
                        .reader()
                        .pending_deliveries(PendingDeliveryQuery {
                            bot,
                            chat: None,
                            acting: None,
                            cancelled: false,
                        })
                        .await
                    {
                        Ok(rows) => rows,
                        Err(_) => continue,
                    };
                    let has_pending = deps.plane.state.read().is_ok_and(|state| {
                        pending.iter().any(|child| {
                            // A child may have completed in a Board Thread before restart.
                            state.bots.contains_key(&child.bot)
                                && neha_record::state::StateAccess::container_kind(
                                    &*state, child.chat,
                                )
                                .is_some()
                        })
                    });
                    if has_pending {
                        deps.plane.runs.enqueue_deps(&deps, bot);
                    }
                }
            }));
        }
    }

    /// Stops every pump without waiting for the run it works to finish.
    pub async fn shutdown(&self) {
        self.stop();
        let workers: Vec<JoinHandle<()>> = {
            let mut bots = self.bots.lock().expect("run queue lock");
            let mut workers: Vec<JoinHandle<()>> = bots
                .drain()
                .filter_map(|(_, pump)| pump.worker.map(|(_, worker)| worker))
                .collect();
            let mut subagents = self.subagents.lock().expect("subagent queue lock");
            workers.extend(
                subagents
                    .drain()
                    .filter_map(|(_, pump)| pump.worker.map(|(_, worker)| worker)),
            );
            let mut deliveries = self.deliveries.lock().expect("delivery coordinator lock");
            workers.extend(deliveries.drain().filter_map(|(_, coord)| coord.worker));
            let mut wake_tasks = self.wake_tasks.lock().expect("wake tasks lock");
            workers.extend(wake_tasks.drain(..));
            workers
        };
        for worker in workers {
            worker.abort();
            let _ = worker.await;
        }
        // Drain background compaction tasks after pump workers finish so a
        // pump racing `shutdown()` cannot leave an un-awaited task behind.
        let bg_tasks: Vec<JoinHandle<()>> = {
            let mut tasks = self
                .bg_compactions
                .tasks
                .lock()
                .expect("background compactions lock");
            tasks.drain(..).collect()
        };
        for task in bg_tasks {
            task.abort();
            let _ = task.await;
        }
    }

    /// Stops admission and aborts every current pump without waiting.
    ///
    /// Fatal close calls this from a synchronous handler. The normal shutdown
    /// path still joins the same handles after they have been aborted.
    pub fn stop(&self) {
        let _ = self.stop.send_replace(true);
        let bots = self.bots.lock().expect("run queue lock");
        for pump in bots.values() {
            if let Some((_, worker)) = &pump.worker {
                worker.abort();
            }
        }
        let subagents = self.subagents.lock().expect("subagent queue lock");
        for pump in subagents.values() {
            if let Some((_, worker)) = &pump.worker {
                worker.abort();
            }
        }
        let deliveries = self.deliveries.lock().expect("delivery coordinator lock");
        for coord in deliveries.values() {
            if let Some(worker) = &coord.worker {
                worker.abort();
            }
        }
        let wake_tasks = self.wake_tasks.lock().expect("wake tasks lock");
        for task in wake_tasks.iter() {
            task.abort();
        }
        let bg_tasks = self
            .bg_compactions
            .tasks
            .lock()
            .expect("background compactions lock");
        for task in bg_tasks.iter() {
            task.abort();
        }
    }

    /// Joins existing pumps without sending another stop, for fatal-path tests.
    #[cfg(feature = "test-support")]
    pub async fn join_pumps_for_test(&self) {
        let workers: Vec<JoinHandle<()>> = {
            let mut bots = self.bots.lock().expect("run queue lock");
            let mut workers: Vec<JoinHandle<()>> = bots
                .values_mut()
                .filter_map(|pump| pump.worker.take().map(|(_, worker)| worker))
                .collect();
            let mut subagents = self.subagents.lock().expect("subagent queue lock");
            workers.extend(
                subagents
                    .values_mut()
                    .filter_map(|pump| pump.worker.take().map(|(_, worker)| worker)),
            );
            let mut deliveries = self.deliveries.lock().expect("delivery coordinator lock");
            workers.extend(
                deliveries
                    .values_mut()
                    .filter_map(|coord| coord.worker.take()),
            );
            let mut wake_tasks = self.wake_tasks.lock().expect("wake tasks lock");
            workers.extend(wake_tasks.drain(..));
            workers
        };
        for worker in workers {
            let _ = worker.await;
        }
        let bg_tasks: Vec<JoinHandle<()>> = self
            .bg_compactions
            .tasks
            .lock()
            .expect("background compactions lock")
            .drain(..)
            .collect();
        for task in bg_tasks {
            task.abort();
            let _ = task.await;
        }
    }
}

/// A test seam: counts the callers queued for one Bot's admit lock.
///
/// A command that takes the lock can be interleaved with a paused run start
/// deterministically: a test waits until the command is queued on the lock
/// instead of sleeping and hoping.
#[cfg(feature = "test-support")]
static ADMIT_WAITERS: Mutex<Option<HashMap<Id, usize>>> = Mutex::new(None);

#[cfg(feature = "test-support")]
struct AdmitWaiter(Id);

#[cfg(feature = "test-support")]
impl AdmitWaiter {
    fn new(bot: Id) -> Self {
        if let Ok(mut waiters) = ADMIT_WAITERS.lock() {
            *waiters
                .get_or_insert_with(HashMap::new)
                .entry(bot)
                .or_insert(0) += 1;
        }
        Self(bot)
    }
}

#[cfg(feature = "test-support")]
impl Drop for AdmitWaiter {
    fn drop(&mut self) {
        if let Ok(mut waiters) = ADMIT_WAITERS.lock()
            && let Some(counts) = waiters.as_mut()
            && let Some(count) = counts.get_mut(&self.0)
        {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(&self.0);
            }
        }
    }
}

/// Returns how many callers wait for one Bot's admit lock.
#[cfg(feature = "test-support")]
pub fn admit_waiters(bot: Id) -> usize {
    ADMIT_WAITERS
        .lock()
        .ok()
        .and_then(|waiters| {
            waiters
                .as_ref()
                .and_then(|counts| counts.get(&bot).copied())
        })
        .unwrap_or(0)
}
/// A test seam: counts the callers queued for one Bot's gate.
#[cfg(feature = "test-support")]
static GATE_WAITERS: Mutex<Option<HashMap<Id, usize>>> = Mutex::new(None);

#[cfg(feature = "test-support")]
struct GateWaiter(Id);

#[cfg(feature = "test-support")]
impl GateWaiter {
    fn new(bot: Id) -> Self {
        if let Ok(mut waiters) = GATE_WAITERS.lock() {
            *waiters
                .get_or_insert_with(HashMap::new)
                .entry(bot)
                .or_insert(0) += 1;
        }
        Self(bot)
    }
}

#[cfg(feature = "test-support")]
impl Drop for GateWaiter {
    fn drop(&mut self) {
        if let Ok(mut waiters) = GATE_WAITERS.lock()
            && let Some(counts) = waiters.as_mut()
            && let Some(count) = counts.get_mut(&self.0)
        {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(&self.0);
            }
        }
    }
}

/// Returns how many callers wait for one Bot's gate.
#[cfg(feature = "test-support")]
pub fn gate_waiters(bot: Id) -> usize {
    GATE_WAITERS
        .lock()
        .ok()
        .and_then(|waiters| {
            waiters
                .as_ref()
                .and_then(|counts| counts.get(&bot).copied())
        })
        .unwrap_or(0)
}

#[cfg(feature = "test-support")]
static START_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

/// Installs a pause for one Bot's next start.
#[cfg(feature = "test-support")]
pub fn pause_start_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
    START_PAUSES.arm(bot)
}

#[cfg(feature = "test-support")]
async fn pause_before_start(bot: Id) {
    START_PAUSES.hit(&bot).await;
}

/// A test seam: when a test pauses a Bot, its pump waits after a resume took
/// the Bot's execution place and before its execution starts, so a stop can
/// land between them deterministically.
#[cfg(feature = "test-support")]
static RESUME_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

/// Installs a pause for one Bot's next resume, between its execution place
/// and its execution.
#[cfg(feature = "test-support")]
pub fn pause_resume_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
    RESUME_PAUSES.arm(bot)
}

#[cfg(feature = "test-support")]
async fn pause_before_resume(bot: Id) {
    RESUME_PAUSES.hit(&bot).await;
}

#[cfg(feature = "test-support")]
static WORK_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

/// Installs a pause for one Bot's pump before it takes the Bot's admit lock.
#[cfg(feature = "test-support")]
pub fn pause_work_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
    WORK_PAUSES.arm(bot)
}

#[cfg(feature = "test-support")]
async fn pause_work(bot: Id) {
    WORK_PAUSES.hit(&bot).await;
}

/// The injected lane-read failures by Bot, consumed once per failed read.
#[cfg(any(test, feature = "test-support"))]
static LANE_RUNS_FAILURES: Mutex<Option<HashMap<Id, usize>>> = Mutex::new(None);

/// The Bots whose next pump panics after starting a Run, for tests.
#[cfg(any(test, feature = "test-support"))]
static PANIC_AFTER_START: Mutex<Option<HashMap<Id, usize>>> = Mutex::new(None);

/// The Bots whose next executions fail after starting, for tests.
#[cfg(any(test, feature = "test-support"))]
static FAIL_EXECUTION_AFTER_START: Mutex<Option<HashMap<Id, usize>>> = Mutex::new(None);

/// Consumes one injected execution failure of a Bot, when armed.
#[cfg(any(test, feature = "test-support"))]
fn take_execution_failure(bot: Id) -> Option<BotError> {
    let mut flags = FAIL_EXECUTION_AFTER_START
        .lock()
        .expect("pump failure flag lock");
    let flags = flags.as_mut()?;
    let count = flags.get_mut(&bot)?;
    *count = count.saturating_sub(1);
    if *count == 0 {
        flags.remove(&bot);
    }
    Some(BotError::internal("injected executor failure"))
}

/// Consumes one injected lane-read failure of a Bot, when armed.
#[cfg(any(test, feature = "test-support"))]
fn take_lane_runs_failure(bot: Id) -> bool {
    let mut failures = LANE_RUNS_FAILURES.lock().expect("lane failure lock");
    let Some(failures) = failures.as_mut() else {
        return false;
    };
    let Some(count) = failures.get_mut(&bot) else {
        return false;
    };
    if *count == 0 {
        failures.remove(&bot);
        return false;
    }
    *count -= 1;
    if *count == 0 {
        failures.remove(&bot);
    }
    true
}

/// Panics inside a test pump after it started its Run.
#[cfg(any(test, feature = "test-support"))]
fn maybe_panic_after_start(bot: Id) {
    let fire = {
        let mut flags = PANIC_AFTER_START.lock().expect("pump panic flag lock");
        let Some(flags) = flags.as_mut() else {
            return;
        };
        let Some(count) = flags.get_mut(&bot) else {
            return;
        };
        *count = count.saturating_sub(1);
        let fire = *count == 0;
        if fire {
            flags.remove(&bot);
        }
        fire
    };
    if fire {
        panic!("the test pump panics after starting its Run");
    }
}

/// Fails the queued Runs of one Bot whose member or owner is gone.
///
/// The pump only reaches a queued Run it can start, and it skips one whose
/// Computer is offline. A member who left took their Computer with them, so
/// without this sweep their Run stays queued until that Computer returns,
/// which is never. Returns whether it failed one, so the caller re-reads the
/// queue instead of waiting for a wake that may not come.
async fn fail_queued_runs_without_their_members(
    deps: &RunDeps,
    bot: Id,
    chat: Id,
    thread: Option<Id>,
    stop: &mut watch::Receiver<bool>,
    wake: &Notify,
) -> QueuedSweep {
    let queued = {
        let Ok(state) = deps.plane.state.read() else {
            return QueuedSweep::default();
        };
        let mut runs = state
            .runs
            .values()
            .filter(|run| {
                run.bot == bot
                    && run.chat == chat
                    && run.thread_id == thread
                    && run.subagent.is_none()
                    && run.status == RunStatus::Queued
            })
            .cloned()
            .collect::<Vec<_>>();
        runs.sort_by_key(|run| run.seq);
        runs
    };
    let mut sweep = QueuedSweep::default();
    for run in queued {
        let reason = match deps.plane.host.delegated_member_active(run.acting).await {
            Ok(true) => {
                let owner = deps
                    .plane
                    .state
                    .read()
                    .ok()
                    .and_then(|state| state.bots.get(&bot).map(|bot| bot.owner));
                let Some(owner) = owner.filter(|owner| *owner != run.acting) else {
                    continue;
                };
                match deps.plane.host.delegated_member_active(owner).await {
                    Ok(true) => continue,
                    Ok(false) => "the Bot owner's Account is disabled or has left the Space",
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::runs",
                            event = "run.owner_check.failed",
                            run_id = %run.id,
                            error_message = scrub_error(&error.to_string()).as_str(),
                            "the Bot owner check failed; keeping the Run queued"
                        );
                        sweep.unresolved = true;
                        continue;
                    }
                }
            }
            Ok(false) => "the acting User is no longer active in this Space",
            Err(error) => {
                tracing::warn!(
                    target: "neha::runs",
                    event = "run.membership_check.failed",
                    run_id = %run.id,
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "the Membership check failed; keeping the Run queued"
                );
                sweep.unresolved = true;
                continue;
            }
        };
        if !fail_queued_run_retrying(deps, &run, reason, stop, wake).await {
            sweep.stopped = true;
            return sweep;
        }
        sweep.failed = true;
    }
    sweep
}

/// What one idle sweep of a Bot's queued Runs found.
#[derive(Default)]
struct QueuedSweep {
    /// It failed at least one Run.
    failed: bool,
    /// A membership check failed, so some Runs are undecided.
    unresolved: bool,
    /// The pump must stop instead of retrying a failed write.
    stopped: bool,
}

/// Whether the pump must stop instead of retrying a failed record operation.
fn pumping_stopped(deps: &RunDeps, stop: &watch::Receiver<bool>) -> bool {
    deps.is_closed() || *stop.borrow() || deps.plane.runs.draining()
}

/// Whether preparing a queued Run failed in a way a later pass may heal.
///
/// The Bot error hides whether an internal failure was a record read or a
/// state lock; both are worth another attempt while the Space stays open,
/// while a refused Model, missing Conversation, or quota refusal is final.
fn recoverable_prepare_failure(error: &BotError) -> bool {
    matches!(error, BotError::Internal)
}

/// Whether a failed failure-write is a recoverable record failure.
///
/// Command-level refusals (an invalid event, an unsupported version) would
/// fail the same way on every attempt, so they keep the pump's old stop.
fn recoverable_record_failure(error: &BotError) -> bool {
    matches!(error, BotError::Internal | BotError::Unavailable(_))
}

/// Reads a lane's projected queue, honoring the test-only failure injection.
async fn read_lane_runs(
    deps: &RunDeps,
    bot: Id,
    lane: Lane,
) -> Result<LaneRuns, neha_record::store::StoreError> {
    #[cfg(any(test, feature = "test-support"))]
    if take_lane_runs_failure(bot) {
        return Err(neha_record::store::StoreError::Database(
            "injected lane_runs read failure".to_owned(),
        ));
    }
    deps.plane
        .store
        .reader()
        .lane_runs(LaneRunQuery {
            bot,
            chat: lane.chat(),
            thread: lane.thread(),
            subagent: lane.subagent(),
        })
        .await
}

/// Records a queued Run's failure, retrying a recoverable store failure while
/// the Space stays open. Returns `false` when the pump must stop.
async fn fail_queued_run_retrying(
    deps: &RunDeps,
    run: &RunView,
    reason: &str,
    stop: &mut watch::Receiver<bool>,
    wake: &Notify,
) -> bool {
    let mut backoff = RetryBackoff::new(deps.plane.runs.retry_delays());
    loop {
        match fail_queued_run(
            &deps.plane.store,
            &deps.plane.state,
            &deps.plane.events,
            run,
            reason,
            &deps.plane.runs,
        )
        .await
        {
            Ok(()) => return true,
            Err(error) => {
                deps.plane.host.store_error("fail_queued_run");
                tracing::error!(
                    target: "neha::store",
                    event = "store.fail",
                    operation = "fail_queued_run",
                    run_id = %run.id,
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "cannot fail queued run"
                );
                if !recoverable_record_failure(&error) || pumping_stopped(deps, stop) {
                    return false;
                }
                if !backoff.wait(stop, wake).await {
                    return false;
                }
                if pumping_stopped(deps, stop) {
                    return false;
                }
            }
        }
    }
}

/// Records a Run that returned a pump-level execution error as failed, so the
/// record never leaves it `Running` until the stale sweep.
///
/// The write is retried only for a recoverable record failure; `false` means
/// the pump must stop instead of moving on to later work.
async fn fail_execution_error_retrying(
    deps: &RunDeps,
    run: &RunView,
    error: &BotError,
    stop: &mut watch::Receiver<bool>,
    wake: &Notify,
) -> bool {
    let mut backoff = RetryBackoff::new(deps.plane.runs.retry_delays());
    let text = format!("I could not finish the run: {error}");
    let detail = error.to_string();
    loop {
        match super::lifecycle::fail_run_after_error(
            &deps.plane.store,
            &deps.plane.state,
            run,
            &text,
            &detail,
            &deps.plane.runs,
        )
        .await
        {
            Ok(()) => return true,
            Err(failure) => {
                deps.plane.host.store_error("fail_run_after_error");
                tracing::error!(
                    target: "neha::store",
                    event = "store.fail",
                    operation = "fail_run_after_error",
                    run_id = %run.id,
                    error_message = scrub_error(&failure.to_string()).as_str(),
                    "cannot record a failed run"
                );
                if !recoverable_record_failure(&failure) || pumping_stopped(deps, stop) {
                    return false;
                }
                if !backoff.wait(stop, wake).await {
                    return false;
                }
                if pumping_stopped(deps, stop) {
                    return false;
                }
            }
        }
    }
}

/// SQL-loaded Approval and Vault request rows for one lane's candidate
/// `Running`/`Waiting` Runs, replacing Hot `state.approvals` /
/// `state.vault_requests` scans on the pump hot path.
#[derive(Default)]
struct LaneWaitRows {
    latest_approvals: HashMap<Id, neha_record::state::ApprovalView>,
    vault_requests: HashMap<Id, Vec<neha_record::state::VaultRequestView>>,
}

impl LaneWaitRows {
    fn approval(&self, run: Id) -> Option<&neha_record::state::ApprovalView> {
        self.latest_approvals.get(&run)
    }

    fn vault_requests(&self, run: Id) -> &[neha_record::state::VaultRequestView] {
        self.vault_requests.get(&run).map_or(&[], Vec::as_slice)
    }
}

async fn read_lane_wait_rows(deps: &RunDeps, run_ids: &[Id]) -> Result<LaneWaitRows, BotError> {
    if run_ids.is_empty() {
        return Ok(LaneWaitRows::default());
    }
    let reader = deps.plane.store.reader();
    let latest_approvals = reader
        .latest_approvals_for_runs(run_ids)
        .await
        .map_err(BotError::from_store_error)?;
    let vault_rows = reader
        .vault_requests_for_runs(run_ids)
        .await
        .map_err(BotError::from_store_error)?;
    let mut vault_requests: HashMap<Id, Vec<neha_record::state::VaultRequestView>> = HashMap::new();
    for row in vault_rows {
        vault_requests.entry(row.run).or_default().push(row);
    }
    Ok(LaneWaitRows {
        latest_approvals,
        vault_requests,
    })
}

/// The work one Bot's pump takes next, in the order the record decides.
///
/// A resumable or recovering run that can run now resumes first. One whose
/// Computer is away is skipped instead of holding the Bot: a later move, a new
/// run, or another run's denial must still make progress. It resumes when its
/// Computer reconnects, because the run keeps the Computer it began with.
fn next_work(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    bot: Id,
    lane: Lane,
    lane_runs: &LaneRuns,
    wait_rows: &LaneWaitRows,
) -> Option<Work> {
    if let Some(run) = next_resumable(state, links, bot, lane, wait_rows) {
        return Some(Work::Resume(run));
    }
    if let Some(run) = state
        .runs
        .values()
        .filter(|run| {
            run.bot == bot
                && lane.holds(run)
                && neha_record::state::waits::is_denied_with(run, wait_rows.approval(run.id))
        })
        .min_by_key(|run| run.seq)
    {
        return Some(Work::Deny(run.clone()));
    }
    next_queued(state, bot, links, lane, lane_runs).map(Work::Queued)
}

/// Why a Run cannot work in the directory it names, or `None` when it can.
///
/// The Computer decides whether it supports a run working directory at all;
/// the directory itself is checked in the Computer's path style.
fn working_directory_refusal(
    state: neha_record::state::StateRef<'_>,
    links: &dyn BotLinksPort,
    computer: Id,
    cwd: Option<&str>,
) -> Option<String> {
    let cwd = cwd?;
    // An SSH Computer is dialed by this process, so its recorded view is the
    // whole declaration; every channel-reached Computer keeps the capabilities
    // its daemon reported.
    let ssh = state
        .read()
        .ok()
        .and_then(|state| state.computers.get(&computer).cloned())
        .filter(|view| view.kind == "ssh");
    let (supports_cwd, path_style) = match ssh {
        Some(view) => (view.supports_cwd, view.path_style),
        None => {
            let access = links.access_capabilities(computer);
            (access.supports_cwd, access.path_style)
        }
    };
    if !supports_cwd {
        return Some("this Computer does not support a run working directory".to_owned());
    }
    crate::run::admission::working_directory(cwd, path_style)
        .err()
        .map(|error| error.to_string())
}

/// Works the runs of one Bot, one at a time.
/// Releases first-use claims once a Run has a recorded terminal state.
///
/// A Waiting Run keeps its claim: its first-use card is still unanswered.
fn release_first_use_if_terminal(deps: &RunDeps, run: Id) {
    let terminal = deps.plane.state.read().is_ok_and(|state| {
        state
            .runs
            .get(&run)
            .is_some_and(|view| view.status.is_terminal())
    });
    if terminal {
        deps.plane.runs.release_first_use_for_run(run);
    }
}

/// Wakes the queued Subagent lanes and the per-Bot delivery coordinator after
/// a child terminal transition.
fn wake_child_slot(deps: &RunDeps, bot: Id, chat: Id, thread: Option<Id>, lane: Lane) {
    if !lane.is_main() {
        // The parent reconciles a failed child; the queued lanes take the
        // released slot.
        deps.plane.runs.wake_main(deps, bot, chat, thread);
        deps.plane.runs.reconcile_deliveries_for_bot(deps, bot);
        deps.plane.runs.wake_queued_subagents(deps, bot, None);
    }
}

async fn work(
    deps: RunDeps,
    bot: Id,
    lane: Lane,
    worker_id: u64,
    wake: Arc<Notify>,
    stop: watch::Receiver<bool>,
) {
    // `tokio::spawn` does not inherit task-locals, so the pump enters its own
    // lock-order root here before it can take an admit lock or a gate.
    neha_record::locks::pump_root(work_inner(deps, bot, lane, worker_id, wake, stop)).await;
}

/// How the pump continues after one step of its inner work loop.
enum PumpFlow {
    /// Work the next item now.
    Continue,
    /// Park until the next wake.
    Park,
    /// Stop this pump.
    Return,
}

/// The per-pump inputs one inner work loop shares across its extracted steps.
struct PumpTurn<'a> {
    deps: &'a RunDeps,
    bot: Id,
    lane: Lane,
    worker_id: u64,
    wake: &'a Arc<Notify>,
    stop: &'a mut watch::Receiver<bool>,
    retry_backoff: RetryBackoff,
    stale_projection_retries: u8,
    /// Read by [`PumpExitGuard`] when this pump unwinds.
    started_run: &'a mut bool,
}

async fn work_inner(
    deps: RunDeps,
    bot: Id,
    lane: Lane,
    worker_id: u64,
    wake: Arc<Notify>,
    mut stop: watch::Receiver<bool>,
) {
    let mut exit_guard = PumpExitGuard {
        deps: deps.clone(),
        bot,
        lane,
        worker_id,
        stop: stop.clone(),
        started_run: false,
    };
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            _ = wake.notified() => {}
        }
        // A test can hold the pump here, before it takes the Bot's admit lock,
        // so a command that takes the same lock still runs while it waits.
        #[cfg(feature = "test-support")]
        if lane.is_main() {
            pause_work(bot).await;
        }
        // A wake stands for the whole backlog: keep working while the record
        // holds work of this lane. A waiting run does not hold the pump: it is
        // skipped until the acting User answers.
        let mut turn = PumpTurn {
            deps: &deps,
            bot,
            lane,
            worker_id,
            wake: &wake,
            stop: &mut stop,
            retry_backoff: RetryBackoff::new(deps.plane.runs.retry_delays()),
            stale_projection_retries: 0,
            started_run: &mut exit_guard.started_run,
        };
        loop {
            // A draining Pod starts no new Run or Step; the current one was
            // allowed to reach its safe point by the code that ran it.
            if deps.is_closed() || *turn.stop.borrow() || deps.plane.runs.draining() {
                return;
            }
            #[cfg(any(test, feature = "test-support"))]
            if !lane.is_main() {
                deps.plane
                    .runs
                    .child_iterations
                    .fetch_add(1, Ordering::SeqCst);
            }
            let Some((lane_runs, wait_rows)) = turn.read_lane_snapshot().await else {
                return;
            };
            // The Bot's admit lock covers choosing the work, snapshotting the
            // Computer it starts on, and recording `RunStarted`. A `bot_moved`
            // takes the same lock, so the record's order decides which Computer
            // a run uses: a run started before the move keeps the old one, and
            // one started after it uses the new one. The lock is released
            // before any wait and before the run itself, so commands and the
            // run never block each other.
            let admit = deps.plane.runs.admit(bot).await;
            let work = deps.plane.state.read().ok().and_then(|state| {
                next_work(
                    &state,
                    deps.plane.links.as_ref(),
                    bot,
                    lane,
                    &lane_runs,
                    &wait_rows,
                )
            });
            let Some(work) = work else {
                drop(admit);
                match turn.handle_idle_lane(&lane_runs).await {
                    PumpFlow::Continue => continue,
                    PumpFlow::Park => break,
                    PumpFlow::Return => return,
                }
            };
            turn.stale_projection_retries = 0;
            let flow = match work {
                Work::Deny(run) => {
                    drop(admit);
                    turn.run_denied_work(run).await
                }
                Work::Resume(run) => {
                    drop(admit);
                    turn.run_resumed_work(run).await
                }
                Work::Queued(run) => turn.run_queued_work(admit, run).await,
            };
            match flow {
                PumpFlow::Continue => {}
                PumpFlow::Park => break,
                PumpFlow::Return => return,
            }
        }
    }
}

impl PumpTurn<'_> {
    /// Reads one lane's projected queue and the wait rows its candidates need.
    ///
    /// Returns `None` when the pump must stop: a record failure outlived its
    /// retry delays, or the stop signal arrived while backing off.
    async fn read_lane_snapshot(&mut self) -> Option<(LaneRuns, LaneWaitRows)> {
        let deps = self.deps;
        let bot = self.bot;
        let lane = self.lane;
        let lane_runs = {
            let mut backoff = RetryBackoff::new(deps.plane.runs.retry_delays());
            loop {
                *self.started_run = false;
                deps.plane
                    .runs
                    .clear_wake_pending(bot, lane, self.worker_id);
                match read_lane_runs(deps, bot, lane).await {
                    Ok(lane_runs) => break lane_runs,
                    Err(error) => {
                        deps.plane.host.store_error("lane_runs");
                        tracing::warn!(
                            target: "neha::store",
                            event = "store.fail",
                            operation = "lane_runs",
                            bot_id = %bot,
                            error_message = scrub_error(&error.to_string()).as_str(),
                            "cannot read a lane's queued Runs"
                        );
                        // The record decides which Run starts; a transient
                        // failure backs off and retries instead of parking
                        // the pump with work still queued.
                        if pumping_stopped(deps, self.stop) {
                            return None;
                        }
                        if !backoff.wait(self.stop, self.wake).await {
                            return None;
                        }
                        if pumping_stopped(deps, self.stop) {
                            return None;
                        }
                    }
                }
            }
        };
        let wait_candidates: Vec<Id> = deps
            .plane
            .state
            .read()
            .ok()
            .map(|state| {
                state
                    .runs
                    .values()
                    .filter(|run| {
                        run.bot == bot
                            && lane.holds(run)
                            && (run.status == RunStatus::Running
                                || (run.status == RunStatus::Waiting && run.approval.is_some()))
                    })
                    .map(|run| run.id)
                    .collect()
            })
            .unwrap_or_default();
        let wait_rows = {
            let mut backoff = RetryBackoff::new(deps.plane.runs.retry_delays());
            loop {
                match read_lane_wait_rows(deps, &wait_candidates).await {
                    Ok(rows) => break rows,
                    Err(error) => {
                        deps.plane.host.store_error("lane_waits");
                        tracing::warn!(
                            target: "neha::store",
                            event = "store.fail",
                            operation = "lane_waits",
                            bot_id = %bot,
                            error_message = scrub_error(&error.to_string()).as_str(),
                            "cannot read a lane's wait rows"
                        );
                        if pumping_stopped(deps, self.stop) {
                            return None;
                        }
                        if !backoff.wait(self.stop, self.wake).await {
                            return None;
                        }
                        if pumping_stopped(deps, self.stop) {
                            return None;
                        }
                    }
                }
            }
        };
        Some((lane_runs, wait_rows))
    }

    /// Handles a lane whose record holds no startable work: a stale projection
    /// retry, a retiring Subagent lane, a membership sweep, or parking.
    async fn handle_idle_lane(&mut self, lane_runs: &LaneRuns) -> PumpFlow {
        let deps = self.deps;
        let bot = self.bot;
        let lane = self.lane;
        let stale_lane = deps.plane.state.read().ok().is_some_and(|state| {
            let stale_queued = lane_runs.queued.is_some_and(|projected| {
                state
                    .runs
                    .get(&projected)
                    .is_none_or(|run| run.status != RunStatus::Queued)
            });
            let stale_active = lane_runs.active_run.is_some_and(|active_id| {
                state
                    .runs
                    .get(&active_id)
                    .is_none_or(|run| !(run.status.is_active() && run.status != RunStatus::Queued))
            });
            stale_queued || stale_active
        });
        if stale_lane && self.stale_projection_retries < 4 {
            // The projected queued or active Run changed state concurrently
            // (e.g. cancelled); re-read so a later queued Run is not stranded
            // and an empty Subagent lane retires.
            self.stale_projection_retries += 1;
            return PumpFlow::Continue;
        }
        if let Lane::Subagent(subagent) = lane {
            match deps
                .plane
                .runs
                .retire_subagent_lane(deps, bot, subagent, self.worker_id, self.wake, lane_runs)
                .await
            {
                SubagentRetire::Retired => return PumpFlow::Return,
                SubagentRetire::Continue => return PumpFlow::Continue,
                SubagentRetire::Park => {
                    if deps.plane.runs.has_wake_pending(bot, lane, self.worker_id) {
                        return PumpFlow::Continue;
                    }
                    // The lane still has work it cannot start (waiting, at the
                    // limit, or offline). Park until a real wake; the caller
                    // that queued that work left a permit on this Notify.
                    return PumpFlow::Park;
                }
            }
        }
        let Lane::Main(chat, thread) = lane else {
            unreachable!("Subagent lane returned above");
        };
        // Nothing here can start: `next_queued` skips a Run whose Computer is
        // offline, so a Run whose member left would stay queued until that
        // Computer came back. Fail those here.
        let sweep =
            fail_queued_runs_without_their_members(deps, bot, chat, thread, self.stop, self.wake)
                .await;
        if sweep.stopped {
            return PumpFlow::Return;
        }
        if sweep.failed {
            self.retry_backoff.reset();
            if !pumping_stopped(deps, self.stop) {
                deps.plane.runs.reconcile_deliveries_for_bot(deps, bot);
                deps.plane
                    .runs
                    .wake_queued_mains(deps, bot, Some((chat, thread)));
                schedule_for_idle_bot(deps, bot).await;
            }
            return PumpFlow::Continue;
        }
        if sweep.unresolved {
            // A membership check failed this round. The departed Computer
            // will not wake the pump again, so ask once more instead of waiting
            // for a wake that may never come.
            if pumping_stopped(deps, self.stop) {
                return PumpFlow::Return;
            }
            if !self.retry_backoff.wait(self.stop, self.wake).await {
                return PumpFlow::Return;
            }
            return PumpFlow::Continue;
        }
        match deps
            .plane
            .runs
            .retire_main_lane(
                deps,
                (bot, chat, thread),
                self.worker_id,
                self.wake,
                lane_runs,
            )
            .await
        {
            SubagentRetire::Retired => PumpFlow::Return,
            SubagentRetire::Continue => PumpFlow::Continue,
            SubagentRetire::Park => {
                if deps.plane.runs.has_wake_pending(bot, lane, self.worker_id) {
                    return PumpFlow::Continue;
                }
                PumpFlow::Park
            }
        }
    }

    /// Fails a Run whose approval was denied, retrying a recoverable store
    /// failure while the Space stays open.
    async fn run_denied_work(&mut self, run: RunView) -> PumpFlow {
        let deps = self.deps;
        let bot = self.bot;
        let lane = self.lane;
        let mut backoff = RetryBackoff::new(deps.plane.runs.retry_delays());
        loop {
            match fail_denied_run(&deps.plane.store, &deps.plane.state, &run, &deps.plane.runs)
                .await
            {
                Ok(_) => break,
                Err(error) => {
                    deps.plane.host.store_error("fail_denied_run");
                    tracing::error!(
                        target: "neha::store",
                        event = "store.fail",
                        operation = "fail_denied_run",
                        run_id = %run.id,
                        error_message = scrub_error(&error.to_string()).as_str(),
                        "cannot record a denied run"
                    );
                    if !recoverable_record_failure(&error) || pumping_stopped(deps, self.stop) {
                        return PumpFlow::Return;
                    }
                    if !backoff.wait(self.stop, self.wake).await {
                        return PumpFlow::Return;
                    }
                    if pumping_stopped(deps, self.stop) {
                        return PumpFlow::Return;
                    }
                }
            }
        }
        self.retry_backoff.reset();
        if !lane.is_main() {
            if let Err(error) = enqueue_delivery(deps, bot, &run).await {
                tracing::warn!(
                    target: "neha::runs",
                    event = "subagent.delivery.fail",
                    run_id = %run.id,
                    error = %error,
                    "a finished Subagent could not wake its parent"
                );
                deps.plane.runs.reconcile_deliveries_for_bot(deps, bot);
            }
        } else {
            settle_main_lane(deps, bot, run.chat, run.thread_id).await;
        }
        PumpFlow::Continue
    }

    /// Continues one Run that is ready to resume after a wait or recovery.
    async fn run_resumed_work(&mut self, run: RunView) -> PumpFlow {
        let deps = self.deps;
        let bot = self.bot;
        let lane = self.lane;
        // A drain that began after the pump picked this Run keeps it
        // resumable in the record instead of starting it here.
        let Some(_drain_work) = deps.plane.runs.begin_work() else {
            return PumpFlow::Continue;
        };
        // The target can leave between `next_resumable` and this point.
        // Re-read the newest state before the Run holds the Bot's execution
        // place, so an approval is not spent on an Action that would answer
        // offline.
        let Ok(resume_waits) = read_lane_wait_rows(deps, &[run.id]).await else {
            return PumpFlow::Continue;
        };
        let can_start = deps.plane.state.read().is_ok_and(|state| {
            state.runs.get(&run.id).is_some_and(|current| {
                let latest_approval = resume_waits.approval(current.id);
                let vault_requests = resume_waits.vault_requests(current.id);
                neha_record::state::waits::ready_to_resume_with(
                    &state,
                    current,
                    latest_approval,
                    vault_requests,
                ) && resumable_can_start_with(
                    &state,
                    deps.plane.links.as_ref(),
                    current,
                    latest_approval,
                    vault_requests,
                )
            })
        });
        if !can_start {
            if let Lane::Main(chat, thread) = lane {
                deps.plane
                    .runs
                    .wake_queued_mains(deps, bot, Some((chat, thread)));
            }
            return PumpFlow::Continue;
        }
        let recovering = deps
            .plane
            .state
            .read()
            .ok()
            .is_some_and(|state| state.is_recovering(&run));
        // The Run the pump is about to continue holds the Bot's one execution
        // place; a send that steers now joins this Run and not the sibling
        // whose approval merely made it Running.
        let (active_run, _cancel_hold, cancel) = {
            let _gate = deps.plane.runs.gate(bot).await;
            // The gate can wait behind a command; the target may have left
            // while it was held. Check once more before this Run takes the
            // execution place.
            let Ok(resume_waits) = read_lane_wait_rows(deps, &[run.id]).await else {
                return PumpFlow::Continue;
            };
            let (still_startable, thread_busy, max_main) = deps
                .plane
                .state
                .read()
                .ok()
                .map(|state| {
                    let startable = state.runs.get(&run.id).is_some_and(|current| {
                        let latest_approval = resume_waits.approval(current.id);
                        let vault_requests = resume_waits.vault_requests(current.id);
                        neha_record::state::waits::ready_to_resume_with(
                            &state,
                            current,
                            latest_approval,
                            vault_requests,
                        ) && resumable_can_start_with(
                            &state,
                            deps.plane.links.as_ref(),
                            current,
                            latest_approval,
                            vault_requests,
                        )
                    });
                    let busy = lane.is_main()
                        && deps
                            .plane
                            .runs
                            .active_run_for_thread(&state, bot, run.chat, run.thread_id)
                            .is_some_and(|active| active != run.id);
                    let max_main = deps
                        .plane
                        .automation
                        .effective_limits(&state)
                        .max_concurrent_runs_per_bot as usize;
                    (startable, busy, max_main)
                })
                .unwrap_or((
                    false,
                    false,
                    deps.plane
                        .automation
                        .resolved_base_limits()
                        .max_concurrent_runs_per_bot as usize,
                ));
            if !still_startable {
                drop(_gate);
                if let Lane::Main(chat, thread) = lane {
                    deps.plane
                        .runs
                        .wake_queued_mains(deps, bot, Some((chat, thread)));
                }
                return PumpFlow::Continue;
            }
            if thread_busy
                || (lane.is_main()
                    && deps.plane.runs.executing_main_count(bot, Some(run.id)) >= max_main)
            {
                // Either a lane-migrated Run still executes in this Thread or
                // the Bot reached its per-Bot Main concurrency limit; park
                // until a Main lane frees the slot and wakes this lane.
                return PumpFlow::Park;
            }
            // The cancellation channel exists while the gate is still held.
            // A stop records the Run's end under this gate and signals the
            // channel right after, so a stop that lands as the gate opens
            // reaches this resume instead of finding no channel to signal.
            let (cancel_hold, cancel) = deps.plane.runs.hold_cancel(run.id);
            let active_run = deps.plane.runs.set_active_guarded(bot, lane, run.id);
            if recovering && let Ok(mut state) = deps.plane.state.write() {
                state.clear_recovered(run.id);
            }
            (active_run, cancel_hold, cancel)
        };
        // Only a recovering resume has already cleared its recovery marker and
        // made strictly monotonic progress; a plain `Resumable` wait has not
        // mutated state/DB yet, so respawning on a pre-mutation panic would
        // re-select the same Run in a tight loop.
        *self.started_run = recovering;
        let started_at = deps.plane.runs.monotonic_now();
        let run_span = tracing::info_span!(
            target: "neha::runs",
            "run",
            run_id = %run.id,
            bot_id = %run.bot,
            chat_id = %run.chat,
            resumed = true,
            otel.kind = "internal",
        );
        run_span.in_scope(|| {
            tracing::info!(
                target: "neha::runs",
                event = "run.start",
                run_id = %run.id,
                bot_id = %run.bot,
                chat_id = %run.chat,
                resumed = true,
                "a run resumed"
            );
        });
        // A stop that recorded the end before the execution started left the
        // Run nothing to do: starting it would only wait out work the User
        // stopped. The channel the gate block took is signalled after that
        // end is recorded, and the record itself is the authority.
        #[cfg(feature = "test-support")]
        pause_before_resume(bot).await;
        let outcome = if run_ended_before_execution(deps, run.id, &cancel) {
            Ok(crate::run::Finished::Cancelled)
        } else {
            resume_outcome(deps, bot, &run, recovering, &run_span).await
        };
        self.settle_finished_run(&run, started_at, &run_span, true, outcome, active_run)
            .await
    }

    /// Starts one queued Run and runs it, holding `admit` from selecting it
    /// until the Run is recorded as started or put back.
    async fn run_queued_work(
        &mut self,
        admit: neha_record::locks::OwnedLockGuard<()>,
        run: RunView,
    ) -> PumpFlow {
        let deps = self.deps;
        let bot = self.bot;
        let lane = self.lane;
        if run.origin == RunOrigin::ProcessEvent
            && process_event_run_is_superseded(&deps.plane, &run)
        {
            drop(admit);
            if !settle_superseded_process_event_retrying(deps, &run, self.stop, self.wake).await {
                return PumpFlow::Return;
            }
            self.retry_backoff.reset();
            if lane.is_main() {
                settle_main_lane(deps, bot, run.chat, run.thread_id).await;
            }
            return PumpFlow::Continue;
        }
        let active = match deps.plane.host.delegated_member_active(run.acting).await {
            Ok(active) => active,
            Err(error) => {
                drop(admit);
                tracing::warn!(
                    target: "neha::runs",
                    event = "run.membership_check.failed",
                    run_id = %run.id,
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "the Membership check failed; keeping the Run queued"
                );
                if pumping_stopped(deps, self.stop) {
                    return PumpFlow::Return;
                }
                if !self.retry_backoff.wait(self.stop, self.wake).await {
                    return PumpFlow::Return;
                }
                return PumpFlow::Continue;
            }
        };
        if !active {
            drop(admit);
            if !fail_queued_run_retrying(
                deps,
                &run,
                "the acting User is no longer active in this Space",
                self.stop,
                self.wake,
            )
            .await
            {
                return PumpFlow::Return;
            }
            self.retry_backoff.reset();
            if lane.is_main() {
                settle_main_lane(deps, bot, run.chat, run.thread_id).await;
            }
            return PumpFlow::Continue;
        }
        let owner = deps
            .plane
            .state
            .read()
            .ok()
            .and_then(|state| state.bots.get(&run.bot).map(|bot| bot.owner));
        if let Some(owner) = owner.filter(|owner| *owner != run.acting) {
            let active = match deps.plane.host.delegated_member_active(owner).await {
                Ok(active) => active,
                Err(error) => {
                    drop(admit);
                    tracing::warn!(
                        target: "neha::runs",
                        event = "run.owner_check.failed",
                        run_id = %run.id,
                        error_message = scrub_error(&error.to_string()).as_str(),
                        "the Bot owner check failed; keeping the Run queued"
                    );
                    if pumping_stopped(deps, self.stop) {
                        return PumpFlow::Return;
                    }
                    if !self.retry_backoff.wait(self.stop, self.wake).await {
                        return PumpFlow::Return;
                    }
                    return PumpFlow::Continue;
                }
            };
            if !active {
                drop(admit);
                if !fail_queued_run_retrying(
                    deps,
                    &run,
                    "the Bot owner's Account is disabled or has left the Space",
                    self.stop,
                    self.wake,
                )
                .await
                {
                    return PumpFlow::Return;
                }
                self.retry_backoff.reset();
                wake_child_slot(deps, bot, run.chat, run.thread_id, lane);
                if lane.is_main() {
                    settle_main_lane(deps, bot, run.chat, run.thread_id).await;
                }
                return PumpFlow::Continue;
            }
        }
        if lane.is_main() {
            let (thread_busy, max_main) = deps
                .plane
                .state
                .read()
                .ok()
                .map(|state| {
                    let busy = deps
                        .plane
                        .runs
                        .active_run_for_thread(&state, bot, run.chat, run.thread_id)
                        .is_some_and(|active| active != run.id);
                    let max_main = deps
                        .plane
                        .automation
                        .effective_limits(&state)
                        .max_concurrent_runs_per_bot as usize;
                    (busy, max_main)
                })
                .unwrap_or((
                    false,
                    deps.plane
                        .automation
                        .resolved_base_limits()
                        .max_concurrent_runs_per_bot as usize,
                ));
            if thread_busy || deps.plane.runs.executing_main_count(bot, Some(run.id)) >= max_main {
                // Another Run holds this Thread or the last Main concurrency
                // slot; keep this Run queued until it finishes or waits.
                drop(admit);
                return PumpFlow::Park;
            }
        } else {
            let candidates = match deps.plane.store.reader().active_subagent_runs(bot).await {
                Ok(rows) => rows,
                Err(error) => {
                    deps.plane.host.store_error("active_subagent_runs");
                    tracing::warn!(
                        target: "neha::store",
                        event = "store.fail",
                        operation = "active_subagent_runs",
                        bot_id = %bot,
                        error_message = scrub_error(&error.to_string()).as_str(),
                        "cannot read active Subagent Runs for concurrency check"
                    );
                    drop(admit);
                    if pumping_stopped(deps, self.stop) {
                        return PumpFlow::Return;
                    }
                    if !self.retry_backoff.wait(self.stop, self.wake).await {
                        return PumpFlow::Return;
                    }
                    return PumpFlow::Continue;
                }
            };
            let at_limit = if let Ok(state) = deps.plane.state.read() {
                let active = candidates
                    .iter()
                    .filter(|entry| {
                        state.runs.get(&entry.run).is_some_and(|run| {
                            run.bot == bot
                                && run.subagent == Some(entry.subagent)
                                && run.status.is_active()
                                && run.status != RunStatus::Queued
                        })
                    })
                    .count();
                active
                    >= deps
                        .plane
                        .automation
                        .effective_limits(&state)
                        .max_concurrent_subagents as usize
            } else {
                false
            };
            if at_limit {
                // Another lane won the last slot while this one waited for
                // admit. Keep this Run queued; the next child end wakes the
                // lane.
                drop(admit);
                return PumpFlow::Park;
            }
        }
        #[cfg(feature = "test-support")]
        pause_before_start(bot).await;
        // A Provider commit takes this lock too. The snapshot and the recorded
        // start therefore see one state, while a slow Provider read holds only
        // provider_writes.
        let commit = deps.plane.locks.provider_commit().await;
        let record = deps.plane.store.record();
        let pending = match resume_pending_with_billing(
            Some(record.as_ref()),
            &deps.plane.state,
            deps.model.as_ref(),
            deps.plane.quota.as_ref(),
            deps.plane.expiry.clock().now(),
            &run,
        )
        .await
        {
            Ok(pending) => pending,
            Err(error) => {
                drop(commit);
                drop(admit);
                if recoverable_prepare_failure(&error) && !deps.is_closed() {
                    tracing::warn!(
                        target: "neha::runs",
                        event = "run.prepare_retry",
                        run_id = %run.id,
                        error = %error,
                        "a queued Run could not be prepared; retrying"
                    );
                    if pumping_stopped(deps, self.stop) {
                        return PumpFlow::Return;
                    }
                    if !self.retry_backoff.wait(self.stop, self.wake).await {
                        return PumpFlow::Return;
                    }
                    return PumpFlow::Continue;
                }
                let reason = error.to_string();
                if !fail_queued_run_retrying(deps, &run, &reason, self.stop, self.wake).await {
                    return PumpFlow::Return;
                }
                self.retry_backoff.reset();
                wake_child_slot(deps, bot, run.chat, run.thread_id, lane);
                if lane.is_main() {
                    settle_main_lane(deps, bot, run.chat, run.thread_id).await;
                }
                return PumpFlow::Continue;
            }
        };
        // A revoke may land between selecting this run and recording its start.
        // Take the same gate the revoke holds and re-check the channel under
        // it: revocation wins leaves the run queued instead of starting and
        // failing it after the owner already saw success.
        let revoking = deps.plane.links.lock_revocations().await;
        let still_online = deps.plane.state.read().is_ok_and(|state| {
            queued_run_can_start(&state, deps.plane.links.as_ref(), &run, pending.bot.id)
        });
        if !still_online {
            drop(commit);
            drop(revoking);
            drop(admit);
            if let Lane::Main(chat, thread) = lane {
                deps.plane
                    .runs
                    .wake_queued_mains(deps, bot, Some((chat, thread)));
            }
            return PumpFlow::Continue;
        }
        let active = match deps
            .plane
            .host
            .delegated_member_active(pending.acting)
            .await
        {
            Ok(active) => active,
            Err(error) => {
                drop(commit);
                drop(revoking);
                drop(admit);
                tracing::warn!(
                    target: "neha::runs",
                    event = "run.membership_check.failed",
                    run_id = %run.id,
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "the Membership check failed; keeping the Run queued"
                );
                if pumping_stopped(deps, self.stop) {
                    return PumpFlow::Return;
                }
                if !self.retry_backoff.wait(self.stop, self.wake).await {
                    return PumpFlow::Return;
                }
                return PumpFlow::Continue;
            }
        };
        if !active {
            drop(commit);
            drop(revoking);
            drop(admit);
            if !fail_queued_run_retrying(
                deps,
                &run,
                "the acting User is no longer active in this Space",
                self.stop,
                self.wake,
            )
            .await
            {
                return PumpFlow::Return;
            }
            self.retry_backoff.reset();
            wake_child_slot(deps, bot, run.chat, run.thread_id, lane);
            if lane.is_main() {
                settle_main_lane(deps, bot, run.chat, run.thread_id).await;
            }
            return PumpFlow::Continue;
        }
        // A historical record pinned a configured folder when its owner set it,
        // and a missing folder is the Computer's to report; only the directory
        // the User named for this Run is refused here.
        let directory_refusal = if pending.cwd_configured {
            None
        } else {
            working_directory_refusal(
                &deps.plane.state,
                deps.plane.links.as_ref(),
                pending.computer,
                pending.cwd.as_deref(),
            )
        };
        if let Some(reason) = directory_refusal {
            drop(commit);
            drop(revoking);
            drop(admit);
            if !fail_queued_run_retrying(deps, &run, &reason, self.stop, self.wake).await {
                return PumpFlow::Return;
            }
            self.retry_backoff.reset();
            wake_child_slot(deps, bot, run.chat, run.thread_id, lane);
            if lane.is_main() {
                settle_main_lane(deps, bot, run.chat, run.thread_id).await;
            }
            return PumpFlow::Continue;
        }
        // The drain gate makes this check and the execution count atomic with
        // `begin_drain`: no Run starts after it returns.
        let Some(_drain_work) = deps.plane.runs.begin_work() else {
            drop(commit);
            drop(revoking);
            drop(admit);
            return PumpFlow::Continue;
        };
        // The cancellation channel exists before `RunStarted` is recorded, so
        // a stop that lands right after the start reaches the execution
        // instead of missing it.
        let (_cancel_hold, _cancel) = deps.plane.runs.hold_cancel(pending.run);
        let active_run = match start_run(
            &deps.plane.store,
            &deps.plane.state,
            &deps.plane.events,
            &pending,
            &deps.plane.runs,
            deps.plane.host.as_ref(),
            &deps.plane.expiry,
            &deps.plane.automation,
        )
        .await
        {
            // The run was stopped before it could start; the pump keeps working
            // the queue behind it.
            Ok(StartRunOutcome::NotQueued) => {
                drop(commit);
                drop(revoking);
                drop(admit);
                if lane.is_main() {
                    settle_main_lane(deps, bot, run.chat, run.thread_id).await;
                }
                return PumpFlow::Continue;
            }
            // Another Run holds this Thread or the last concurrency slot under
            // the Bot's gate; park until a Main lane releases the slot.
            Ok(StartRunOutcome::AtLimit) => {
                drop(commit);
                drop(revoking);
                drop(admit);
                return PumpFlow::Park;
            }
            Ok(StartRunOutcome::Started(active_run)) => active_run,
            Err(error) => {
                tracing::warn!(
                    target: "neha::runs",
                    event = "run.start_retry",
                    run_id = %pending.run,
                    error = %error,
                    "a queued Run could not start; it stays queued for retry"
                );
                drop(commit);
                drop(revoking);
                drop(admit);
                if pumping_stopped(deps, self.stop) {
                    return PumpFlow::Return;
                }
                if !wait_for_start_retry(&mut self.retry_backoff, self.stop, self.wake, _drain_work)
                    .await
                {
                    return PumpFlow::Return;
                }
                return PumpFlow::Continue;
            }
        };
        // `admit` is released before the Run executes: the guard is owned by
        // this step, so the compiler keeps the lock's release before
        // `finish_run` on every path out of the start.
        drop(commit);
        drop(revoking);
        drop(admit);
        *self.started_run = true;
        self.retry_backoff.reset();
        #[cfg(any(test, feature = "test-support"))]
        maybe_panic_after_start(bot);
        let started_at = deps.plane.runs.monotonic_now();
        let run_span = tracing::info_span!(
            target: "neha::runs",
            "run",
            run_id = %pending.run,
            bot_id = %pending.bot.id,
            chat_id = %pending.chat.id(),
            resumed = false,
            otel.kind = "internal",
        );
        run_span.in_scope(|| {
            tracing::info!(
                target: "neha::runs",
                event = "run.start",
                run_id = %pending.run,
                bot_id = %pending.bot.id,
                chat_id = %pending.chat.id(),
                resumed = false,
                "a run started"
            );
        });
        let outcome = {
            #[cfg(any(test, feature = "test-support"))]
            if let Some(error) = take_execution_failure(bot) {
                Err(error)
            } else if pending.quiet {
                deps.plane
                    .executor
                    .finish_quiet_run(deps, pending)
                    .instrument(run_span.clone())
                    .await
            } else {
                deps.plane
                    .executor
                    .finish_run(deps, pending)
                    .instrument(run_span.clone())
                    .await
            }
            #[cfg(not(any(test, feature = "test-support")))]
            if pending.quiet {
                deps.plane
                    .executor
                    .finish_quiet_run(deps, pending)
                    .instrument(run_span.clone())
                    .await
            } else {
                deps.plane
                    .executor
                    .finish_run(deps, pending)
                    .instrument(run_span.clone())
                    .await
            }
        };
        self.settle_finished_run(&run, started_at, &run_span, false, outcome, active_run)
            .await
    }

    /// Settles one finished Run execution shared by the resumed and queued
    /// paths: terminal logs, a stranded steer, delivery wake, slot release,
    /// and the error path.
    #[allow(clippy::too_many_arguments)]
    async fn settle_finished_run(
        &mut self,
        run: &RunView,
        started_at: std::time::Instant,
        run_span: &tracing::Span,
        resumed: bool,
        outcome: Result<crate::run::Finished, BotError>,
        active_run: ActiveRunGuard<'_>,
    ) -> PumpFlow {
        let deps = self.deps;
        let bot = self.bot;
        let lane = self.lane;
        match outcome {
            Ok(crate::run::Finished::Completed(_)) => {
                log_run_finish(deps, run, started_at, run_span);
            }
            Ok(crate::run::Finished::Waiting) => {
                resume_if_free(deps, run.id).await;
                log_run_finish(deps, run, started_at, run_span);
            }
            // The stop command already recorded the end.
            Ok(crate::run::Finished::Cancelled) => {
                log_run_finish(deps, run, started_at, run_span);
            }
            // The Pod is draining: the Run keeps its place in the record, and
            // its new owner resumes it.
            Ok(crate::run::Finished::Draining) => {
                log_run_finish(deps, run, started_at, run_span);
            }
            // The execution loop continues a steered run before returning;
            // recover it here rather than leave a live Run with no pump
            // working it.
            Ok(crate::run::Finished::SteersPending) => {
                run_span.in_scope(|| {
                    tracing::error!(
                        target: "neha::runs",
                        event = "run.steer.stranded",
                        run_id = %run.id,
                        resumed,
                        "a steered run returned without continuing"
                    );
                });
                if let Ok(mut state) = deps.plane.state.write() {
                    state.mark_recovered(run.id);
                }
                deps.plane.runs.enqueue_deps(deps, bot);
            }
            Err(error) => {
                drop(active_run);
                deps.plane.runs.release_first_use_for_run(run.id);
                // The run stays in the record until its terminal failure is
                // written below; the next start reports a missing write.
                run_span.in_scope(|| {
                    let elapsed = deps
                        .plane
                        .runs
                        .monotonic_now()
                        .saturating_duration_since(started_at);
                    let duration_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
                    if resumed {
                        tracing::error!(
                            target: "neha::runs",
                            event = "run.fail",
                            run_id = %run.id,
                            resumed = true,
                            error_kind = ?error.code(),
                            duration_ms,
                            "a resumed run could not finish"
                        );
                    } else {
                        tracing::error!(
                            target: "neha::runs",
                            event = "run.fail",
                            run_id = %run.id,
                            error_kind = ?error.code(),
                            duration_ms,
                            "a run could not finish"
                        );
                    }
                });
                // A failed execution must not leave the Run `Running` until
                // the stale sweep: record its terminal failure first, then let
                // the queue move on to the work behind it.
                let recorded =
                    fail_execution_error_retrying(deps, run, &error, self.stop, self.wake).await;
                if recorded
                    && !lane.is_main()
                    && let Err(delivery_error) = enqueue_delivery(deps, bot, run).await
                {
                    tracing::warn!(
                        target: "neha::runs",
                        event = "subagent.delivery.fail",
                        run_id = %run.id,
                        error = %delivery_error,
                        "a failed Subagent could not wake its parent"
                    );
                }
                if !lane.is_main() {
                    // This lane gave up its execution place whether or not
                    // the failure reached the record: the parent that waits
                    // on this Subagent and the siblings queued behind its
                    // slot must not wait for a wake that never comes.
                    deps.plane
                        .runs
                        .wake_main(deps, bot, run.chat, run.thread_id);
                    deps.plane.runs.reconcile_deliveries_for_bot(deps, bot);
                    deps.plane
                        .runs
                        .wake_queued_subagents(deps, bot, run.subagent);
                }
                if !recorded {
                    return PumpFlow::Return;
                }
                if lane.is_main() {
                    // The settled Run released a concurrency slot and its
                    // container's scheduling slot, as any other settled Run does.
                    settle_main_lane(deps, bot, run.chat, run.thread_id).await;
                }
                self.retry_backoff.reset();
                return PumpFlow::Continue;
            }
        }
        release_first_use_if_terminal(deps, run.id);
        drop(active_run);
        if !lane.is_main()
            && let Err(error) = enqueue_delivery(deps, bot, run).await
        {
            tracing::warn!(
                target: "neha::runs",
                event = "subagent.delivery.fail",
                run_id = %run.id,
                error = %error,
                "a finished Subagent could not wake its parent"
            );
            deps.plane.runs.reconcile_deliveries_for_bot(deps, bot);
        }
        // A settled or waiting Run releases a Main concurrency slot and its
        // container's scheduling slot.
        if lane.is_main() {
            settle_main_lane(deps, bot, run.chat, run.thread_id).await;
        }
        self.retry_backoff.reset();
        PumpFlow::Continue
    }
}

/// Whether a Run's end was recorded while the pump was about to continue it.
///
/// A stop records the end under the Bot's gate and then signals the Run's
/// cancellation channel. Either fact means the Run already ended, and a
/// resume that started now would only wait out work the User stopped.
fn run_ended_before_execution(deps: &RunDeps, run: Id, cancel: &RunCancel) -> bool {
    cancel.is_cancelled()
        || !deps.plane.state.read().is_ok_and(|state| {
            state
                .runs
                .get(&run)
                .is_some_and(|run| run.status.is_active())
        })
}

/// Runs one resumed Run's execution, or the failure a test injected for it.
///
/// The resume's future holds a finished Run's record reads; boxing it keeps
/// the pump's poll frame small.
async fn resume_outcome(
    deps: &RunDeps,
    bot: Id,
    run: &RunView,
    recovering: bool,
    run_span: &tracing::Span,
) -> Result<crate::run::Finished, BotError> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(error) = take_execution_failure(bot) {
        return Err(error);
    }
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = bot;
    Box::pin(deps.plane.executor.resume_run(deps, run, recovering))
        .instrument(run_span.clone())
        .await
}

/// Records the end of a run, with the usage the record now holds.
fn log_run_finish(
    deps: &RunDeps,
    run: &RunView,
    started: std::time::Instant,
    span: &tracing::Span,
) {
    let (outcome, usage) = deps
        .plane
        .state
        .read()
        .ok()
        .and_then(|state| state.runs.get(&run.id).cloned())
        .map_or(("unknown", None), |record| {
            let outcome = match record.status {
                RunStatus::Succeeded => "succeeded",
                RunStatus::Failed => "failed",
                RunStatus::Waiting => "waiting",
                RunStatus::Running => "running",
                RunStatus::Queued => "queued",
                RunStatus::Cancelled => "cancelled",
            };
            (outcome, record.usage)
        });
    let elapsed = deps
        .plane
        .runs
        .monotonic_now()
        .saturating_duration_since(started);
    let duration_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    span.in_scope(|| match usage {
        Some(usage) => tracing::info!(
            target: "neha::runs",
            event = "run.finish",
            run_id = %run.id,
            bot_id = %run.bot,
            chat_id = %run.chat,
            outcome,
            duration_ms,
            input_tokens = usage.uncached_input,
            cache_read_tokens = usage.cache_read,
            output_tokens = usage.output,
            reasoning_tokens = usage.reasoning,
            "a run finished"
        ),
        None => tracing::info!(
            target: "neha::runs",
            event = "run.finish",
            run_id = %run.id,
            bot_id = %run.bot,
            chat_id = %run.chat,
            outcome,
            duration_ms,
            "a run finished"
        ),
    });
}

/// The work one turn of a pump does.
enum Work {
    /// Continue a run ready to resume after a settled wait or interruption.
    Resume(RunView),
    /// Fail a run whose approval was denied.
    Deny(RunView),
    /// Start the earliest queued run.
    Queued(RunView),
}

/// Returns the earliest resumable or recovering run of a Bot whose Computer is
/// online.
fn next_resumable(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    bot: Id,
    lane: Lane,
    wait_rows: &LaneWaitRows,
) -> Option<RunView> {
    state
        .runs
        .values()
        .filter(|run| {
            run.bot == bot
                && lane.holds(run)
                && neha_record::state::waits::ready_to_resume_with(
                    state,
                    run,
                    wait_rows.approval(run.id),
                    wait_rows.vault_requests(run.id),
                )
        })
        .filter(|run| {
            resumable_can_start_with(
                state,
                links,
                run,
                wait_rows.approval(run.id),
                wait_rows.vault_requests(run.id),
            )
        })
        .min_by_key(|run| run.seq)
        .cloned()
}

/// Whether one Computer is ready for a Computer Action.
///
/// A reset holds every Run. A Local Computer that is offline holds only the
/// work that needs its channel; a purely textual Run never asks here.
pub fn computer_ready(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    computer: Id,
) -> bool {
    computer_ready_with_reset(
        state,
        links,
        &|computer| links.computer_resetting(computer),
        computer,
    )
}

/// Whether one Computer is ready when its reset gate comes from a caller's
/// port rather than the link table.
pub fn computer_ready_with_reset(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    resetting: &dyn Fn(Id) -> bool,
    computer: Id,
) -> bool {
    if resetting(computer) {
        return false;
    }
    !state
        .computers
        .get(&computer)
        .is_some_and(|view| view.kind == "local")
        || links.online(computer)
}

/// Whether the earliest queued Run of a Bot may start now.
///
/// Only a reset, Local Automation whose machine is offline, or a Local
/// resume that would verify an approved Computer Action / unfinished
/// `write_file` holds the queue. Every other interactive Run starts its Model
/// turn without a Computer.
fn queued_run_can_start(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    run: &RunView,
    bot: Id,
) -> bool {
    let Some(home) = run
        .computer
        .or_else(|| state.bots.get(&bot).map(|bot| bot.computer))
    else {
        return false;
    };
    if links.computer_resetting(home) {
        return false;
    }
    run.origin != neha::record::RunOrigin::Automation || computer_ready(state, links, home)
}

/// Hot-state readiness pre-check for a parked `Running` lane before SQL wait
/// rows are read. Mirrors the home-Computer check in `resumable_can_start_with`.
fn parked_running_may_start(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    run: &RunView,
) -> bool {
    if state.is_final_recovered(run.id) {
        return true;
    }
    let Some(home) = run
        .computer
        .or_else(|| state.bots.get(&run.bot).map(|bot| bot.computer))
    else {
        return true;
    };
    if links.computer_resetting(home) {
        return false;
    }
    run.origin != RunOrigin::Automation || computer_ready(state, links, home)
}

/// Whether a resumable Run must wait for its offline Local Computer.
///
/// The target is the Computer the recorded Approval or unfinished Action
/// names, not the Run's Home: a granted Local action approved while the Home
/// was online must still wait for its own machine. A transfer checks both
/// ends. MCP tools are never Computer actions, even when a server names one
/// `shell` or `write_file`.
#[cfg(test)]
fn resumable_can_start(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    run: &RunView,
    latest_approval: Option<&neha_record::state::ApprovalView>,
) -> bool {
    // Hot State keeps no Vault requests; production passes SQL-loaded rows to
    // `resumable_can_start_with`.
    let vault_requests: Vec<neha_record::state::VaultRequestView> = Vec::new();
    resumable_can_start_with(state, links, run, latest_approval, &vault_requests)
}

fn resumable_can_start_with(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    run: &RunView,
    latest_approval: Option<&neha_record::state::ApprovalView>,
    vault_requests: &[neha_record::state::VaultRequestView],
) -> bool {
    if state.is_final_recovered(run.id) {
        return true;
    }
    let Some(bot) = state.bots.get(&run.bot) else {
        return true;
    };
    let home = run.computer.unwrap_or(bot.computer);
    if links.computer_resetting(home) {
        return false;
    }
    if run.origin == neha::record::RunOrigin::Automation
        && state
            .computers
            .get(&home)
            .is_some_and(|view| view.kind == "local")
        && !links.online(home)
    {
        return false;
    }
    let mut targets: Vec<Id> = Vec::new();
    match neha_record::state::waits::classify_resume_with(
        state,
        run,
        latest_approval,
        vault_requests,
    ) {
        Some(neha_record::state::waits::ResumeKind::Resumable(
            neha_record::state::waits::ResumableWait::Approval(approval),
        )) => {
            let Some(view) = latest_approval.filter(|view| view.approval == approval) else {
                return true;
            };
            // A denied, expired, or skipped card never runs the action.
            if view.expired || view.decided == Some(false) || view.handoff {
                return true;
            }
            if view.server.is_some() || !crate::computer_access::is_computer_action_tool(&view.tool)
            {
                return true;
            }
            targets.push(view.computer);
            if view.tool == neha_loop::tools::TRANSFER_FILE {
                // The source is the Computer the card resolved, so a rename
                // between the answer and the resume cannot swap it for another
                // machine here and quiet a readiness check the dispatch will
                // then act on. Only a card written before the source was
                // recorded reads the name the call carries.
                let source = match view.transfer_from {
                    // A source the Run may no longer reach — a missing
                    // Computer, a revoked Grant, a Group Chat, or a Bot that
                    // changed hands — is answered by the resume path, so a
                    // revoked source never holds the queue for a channel that
                    // will not come back.
                    Some(source) => {
                        crate::computer_access::resolve_run_computer_use(state, run, bot, source)
                            .ok()
                            .map(|_| source)
                    }
                    None => {
                        let named = view
                            .arguments
                            .get("from_computer")
                            .and_then(|value| value.as_str());
                        crate::computer_access::resolve_named_computer(state, run, bot, named).ok()
                    }
                };
                match source {
                    Some(source) => targets.push(source),
                    // A revoked or missing source is refused by the normal
                    // resume path with a readable answer, not held forever.
                    None => return true,
                }
            }
        }
        Some(neha_record::state::waits::ResumeKind::Recovering) => {
            let Some(action) = run.actions.iter().find(|action| {
                !action.finished && action.tool == "write_file" && action.server.is_none()
            }) else {
                return true;
            };
            targets.push(action.computer.unwrap_or(home));
        }
        _ => return true,
    }
    targets
        .into_iter()
        .all(|target| computer_ready(state, links, target))
}

/// Returns whether the earliest queued run may start now.
///
/// Only a reset, Local Automation whose computer is offline, or a Local
/// resume that would verify an approved Computer Action / unfinished
/// `write_file` holds the queue. Every other interactive Run starts its Model
/// turn without a Computer.
///
/// The projection names the lane's earliest queued Run; Hot stays the authority
/// for its current fields, so a projection that races a commit can only make
/// this pass skip work that the next wake heals.
fn next_queued(
    state: &neha_record::state::State,
    bot: Id,
    links: &dyn BotLinksPort,
    lane: Lane,
    lane_runs: &LaneRuns,
) -> Option<RunView> {
    if let Lane::Subagent(subagent) = lane
        && lane_runs.active_run.is_some_and(|active_id| {
            state.runs.get(&active_id).is_some_and(|run| {
                run.bot == bot
                    && run.subagent == Some(subagent)
                    && run.status.is_active()
                    && run.status != RunStatus::Queued
            })
        })
    {
        // The follow-up waits for its own Subagent's earlier Run to end; the
        // child never works two turns at once.
        return None;
    }
    let projected = lane_runs.queued?;
    let run = state.runs.get(&projected)?;
    if run.bot != bot || run.status != RunStatus::Queued || !lane.holds(run) {
        return None;
    }
    if run.origin == RunOrigin::ProcessEvent && waiting_process_event_in_container(state, run) {
        // A ProcessEvent Run in this container is already waiting (for example
        // on an unattended approval card). Defer newer ProcessEvent wakes until
        // it settles so two wakes do not race or post duplicate replies, while
        // still letting non-ProcessEvent Runs (such as User messages) proceed.
        return state
            .runs
            .values()
            .filter(|other| {
                other.bot == bot
                    && other.status == RunStatus::Queued
                    && lane.holds(other)
                    && !(other.origin == RunOrigin::ProcessEvent
                        && waiting_process_event_in_container(state, other))
                    && queued_run_can_start(state, links, other, bot)
            })
            .min_by_key(|other| other.seq)
            .cloned();
    }
    let run = run.clone();
    if !queued_run_can_start(state, links, &run, bot) {
        return None;
    }

    Some(run)
}

/// Whether another `ProcessEvent` Run in the same `(bot, chat, thread, acting)`
/// container is currently `Waiting`.
fn waiting_process_event_in_container(
    state: &neha_record::state::State,
    candidate: &RunView,
) -> bool {
    state.runs.values().any(|other| {
        other.id != candidate.id
            && other.bot == candidate.bot
            && other.chat == candidate.chat
            && other.thread_id == candidate.thread_id
            && other.acting == candidate.acting
            && other.origin == RunOrigin::ProcessEvent
            && other.status == RunStatus::Waiting
    })
}

/// Whether a queued `ProcessEvent` Run has been superseded before starting.
///
/// Two cases supersede a queued wake without spending a Model turn:
/// 1. A soft silence-watch wake for a session that already has a newer queued
///    `ProcessEvent` Run (for example its terminal exit wake) in the same
///    `(bot, chat, thread, acting)` container.
/// 2. A non-user-stopped wake for a session whose terminal exit was already
///    collected (streams at end) or explicitly stopped by a foreground Run.
fn process_event_run_is_superseded(plane: &PlaneHolder, run: &RunView) -> bool {
    let Some(session_id) = crate::run::process_wake::wake_session_id(run.input.as_deref()) else {
        return false;
    };
    if !crate::run::process_wake::is_user_stop_wake_input(run.input.as_deref())
        && plane
            .process_sessions()
            .is_exit_wake_consumed_for_session(session_id)
    {
        return true;
    }
    if !crate::run::process_wake::is_watch_wake_input(run.input.as_deref()) {
        return false;
    }
    plane
        .state
        .read()
        .is_ok_and(|state| watch_superseded_in_state(&state, run, session_id))
}

/// Whether a queued silence-watch wake for `session_id` has a newer queued
/// `ProcessEvent` Run for the same session in the same container.
fn watch_superseded_in_state(
    state: &neha_record::state::State,
    run: &RunView,
    session_id: &str,
) -> bool {
    if !crate::run::process_wake::is_watch_wake_input(run.input.as_deref()) {
        return false;
    }
    state.runs.values().any(|other| {
        other.id != run.id
            && other.seq > run.seq
            && other.bot == run.bot
            && other.chat == run.chat
            && other.thread_id == run.thread_id
            && other.acting == run.acting
            && other.origin == RunOrigin::ProcessEvent
            && other.status == RunStatus::Queued
            && crate::run::process_wake::wake_session_id(other.input.as_deref()) == Some(session_id)
    })
}

/// Finishes a superseded queued `ProcessEvent` Run silently without calling
/// the Model, retrying recoverable record failures while the Space stays open.
async fn settle_superseded_process_event_retrying(
    deps: &RunDeps,
    run: &RunView,
    stop: &mut watch::Receiver<bool>,
    wake: &Notify,
) -> bool {
    let mut backoff = RetryBackoff::new(deps.plane.runs.retry_delays());
    loop {
        match settle_superseded_process_event(deps, run).await {
            Ok(()) => return true,
            Err(error) => {
                deps.plane
                    .host
                    .store_error("settle_superseded_process_event");
                tracing::warn!(
                    target: "neha::store",
                    event = "store.fail",
                    operation = "settle_superseded_process_event",
                    run_id = %run.id,
                    error_message = scrub_error(&error.to_string()).as_str(),
                    "cannot settle superseded ProcessEvent run"
                );
                if !recoverable_record_failure(&error) || pumping_stopped(deps, stop) {
                    return false;
                }
                if !backoff.wait(stop, wake).await {
                    return false;
                }
                if pumping_stopped(deps, stop) {
                    return false;
                }
            }
        }
    }
}

/// Appends a silent `RunFinished(Succeeded)` for a still-queued `ProcessEvent`
/// Run that was superseded before starting.
async fn settle_superseded_process_event(deps: &RunDeps, run: &RunView) -> Result<(), BotError> {
    let _gate = deps.plane.runs.gate(run.bot).await;
    let still_queued = {
        let state = deps
            .plane
            .state
            .read()
            .map_err(|_| BotError::internal("state lock"))?;
        state
            .runs
            .get(&run.id)
            .is_some_and(|view| view.status == RunStatus::Queued)
    };
    if !still_queued {
        return Ok(());
    }
    let finished = crate::run::finish_run(
        run.bot,
        run.acting,
        run.id,
        RunStatus::Succeeded,
        None,
        neha::usage::Usage::default(),
        None,
        run.tainted,
        run.external_taint,
        false,
    )
    .acting(run.acting);
    BotError::append(
        &deps.plane.store,
        Id::new(),
        format!("run.supersede:{}", run.id),
        vec![finished],
        None,
    )
    .await?;
    Ok(())
}

/// Decides once whether one ending Run must leave its active claim open for
/// pending child work.
///
/// A Subagent Run itself never defers a claim. For a main Run, the host
/// decides under the Bot's gate whether any active child or undelivered child
/// result belonging to that Run's claim remains pending.
pub async fn subagents_pending(
    state: neha_record::state::StateRef<'_>,
    host: &dyn BotHost,
    run: Id,
) -> Result<bool, BotError> {
    {
        let state = state.read().map_err(|_| BotError::internal("state lock"))?;
        let Some(view) = state.runs.get(&run) else {
            return Ok(false);
        };
        if view.subagent.is_some() {
            return Ok(false);
        }
    }
    host.has_pending_claim_work(run).await
}

/// Queues one delivery Run for a finished Subagent.
///
/// A main Run already working the same Conversation reads the finished
/// Subagent at its next step, so no second Run is queued. Otherwise one
/// `SubagentDelivery` Run wakes the parent once, and the next finished
/// Subagent joins it instead of starting another.
///
/// The pump calls this on every main-lane pass; a crash between a child's end
/// and its delivery append is healed by the next start's wake.
async fn reconcile_deliveries(deps: &RunDeps, bot: Id) -> Result<(), BotError> {
    let candidates = load_waking_delivery_candidates(deps, bot).await?;
    for child in waking_deliveries(candidates) {
        enqueue_delivery_inner(deps, bot, &child, false).await?;
    }
    Ok(())
}

/// Loads all terminal, undelivered, non-cancelled Subagent Runs of `bot`
/// whose container and Bot are still alive.
async fn load_waking_delivery_candidates(
    deps: &RunDeps,
    bot: Id,
) -> Result<Vec<(RunView, Option<Id>)>, BotError> {
    let children = deps
        .plane
        .store
        .reader()
        .pending_deliveries(PendingDeliveryQuery {
            bot,
            chat: None,
            acting: None,
            cancelled: false,
        })
        .await
        .map_err(BotError::from_store_error)?;
    let mut candidates = Vec::new();
    for child in children {
        // Prefer Hot if resident; terminal Subagent Runs leave Hot on eviction
        // and keep their projected row while their Bot and Conversation exist.
        let (child, thread) = {
            let state = deps
                .plane
                .state
                .read()
                .map_err(|_| BotError::internal("state lock"))?;
            let child = match state.runs.get(&child.id) {
                Some(hot) => hot.clone(),
                None => {
                    // Historical deliveries require their original container to survive.
                    if !state.bots.contains_key(&child.bot)
                        || neha_record::state::StateAccess::container_kind(&*state, child.chat)
                            .is_none()
                    {
                        continue;
                    }
                    child
                }
            };
            if child.bot != bot
                || child.subagent.is_none()
                || child.delivered
                || !child.status.is_terminal()
            {
                continue;
            }
            if child.status == RunStatus::Cancelled {
                continue;
            }
            let thread = state.run_thread_id(&child);
            (child, thread)
        };
        candidates.push((child, thread));
    }
    Ok(candidates)
}

/// Returns whether `child`'s `(bot, chat, acting, thread)` scope should pause
/// briefly before queuing a parent wake: `true` only when no parent/delivery
/// Run is already active in that scope and a sibling Subagent is actively
/// `Running` or `Queued` (excluding `Waiting` siblings blocked on humans).
fn should_wait_for_delivery_batch(deps: &RunDeps, bot: Id, child: &RunView) -> bool {
    let Ok(state) = deps.plane.state.read() else {
        return false;
    };
    state_should_wait_for_delivery_batch(&state, bot, child)
}

fn state_should_wait_for_delivery_batch(
    state: &neha_record::state::State,
    bot: Id,
    child: &RunView,
) -> bool {
    let thread = state.run_thread_id(child);
    let mut has_active_sibling = false;
    for other in state.runs.values() {
        if other.id == child.id
            || other.bot != bot
            || other.chat != child.chat
            || other.acting != child.acting
            || state.run_thread_id(other) != thread
        {
            continue;
        }
        if other.subagent.is_none() && other.status.is_active() {
            // A parent or delivery Run is already active/queued in this scope
            // and will read this finished child without needing a new wake.
            return false;
        }
        if other.subagent.is_some()
            && matches!(other.status, RunStatus::Running | RunStatus::Queued)
        {
            has_active_sibling = true;
        }
    }
    has_active_sibling
}

/// Waits up to `window` for active sibling Subagents in `child`'s Thread to
/// finish so their results batch into one parent wake, returning early as soon
/// as no active sibling remains (or a sibling pauses on human input, or a
/// parent/delivery Run starts) and returning `false` immediately on stop/drain.
async fn wait_for_delivery_batch(
    deps: &RunDeps,
    bot: Id,
    child: &RunView,
    window: Duration,
) -> bool {
    let mut stop = deps.plane.runs.stop.subscribe();
    let mut drain = deps.plane.runs.drain.subscribe();
    if *stop.borrow() || *drain.borrow() || deps.is_closed() {
        return false;
    }
    let mut events = deps.plane.events.subscribe();
    if !should_wait_for_delivery_batch(deps, bot, child) {
        return true;
    }
    let deadline = tokio::time::sleep(window);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => {
                if *stop.borrow() {
                    return false;
                }
            }
            _ = drain.changed() => {
                if *drain.borrow() {
                    return false;
                }
            }
            _ = &mut deadline => return true,
            event = events.recv() => {
                match event {
                    Ok(event)
                        if matches!(
                            event.kind,
                            EventKind::RunFinished
                                | EventKind::RunWaiting
                                | EventKind::ApprovalRequested
                                | EventKind::QuestionRequested
                                | EventKind::VaultRequested
                                | EventKind::RunQueued
                                | EventKind::RunStarted
                        ) =>
                    {
                        if !should_wait_for_delivery_batch(deps, bot, child) {
                            return true;
                        }
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if !should_wait_for_delivery_batch(deps, bot, child) {
                            return true;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return true,
                }
            }
        }
    }
}

/// Returns the children that can wake a delivery.
///
/// A stopped child carries no result. The queue asks the claim about each
/// remaining child instead of letting the first child of a scope stand for the
/// whole scope: a stale result of an earlier claim must not suppress the result
/// of the claim that lives now.
fn waking_deliveries(children: impl IntoIterator<Item = (RunView, Option<Id>)>) -> Vec<RunView> {
    children
        .into_iter()
        .filter(|(child, _)| {
            !child.delivered && child.status.is_terminal() && child.status != RunStatus::Cancelled
        })
        .map(|(child, _)| child)
        .collect()
}

async fn load_delivery_child_raw(
    deps: &RunDeps,
    run_id: Id,
) -> Result<Option<(RunView, bool)>, BotError> {
    if let Some(hot) = deps
        .plane
        .state
        .read()
        .map_err(|_| BotError::internal("state lock"))?
        .runs
        .get(&run_id)
        .cloned()
    {
        return Ok(Some((hot, true)));
    }
    Ok(deps
        .plane
        .store
        .reader()
        .run_by_id(run_id)
        .await
        .map_err(BotError::from_store_error)?
        .map(|cold| (cold, false)))
}

async fn load_delivery_child(
    deps: &RunDeps,
    run_id: Id,
) -> Result<Option<(RunView, bool)>, BotError> {
    let Some((run, from_hot)) = load_delivery_child_raw(deps, run_id).await? else {
        return Ok(None);
    };
    let state = deps
        .plane
        .state
        .read()
        .map_err(|_| BotError::internal("state lock"))?;
    // A delivery targets only a live, unarchived Container whose Bot still exists.
    if !state.bots.contains_key(&run.bot)
        || neha_record::state::StateAccess::container_kind(&*state, run.chat).is_none()
        || neha_record::state::StateAccess::container_archived(&*state, run.chat)
    {
        return Ok(None);
    }
    Ok(Some((run, from_hot)))
}

/// Enqueues a delivery Run for one finished Subagent through the real
/// production delivery path.
#[cfg(any(test, feature = "test-support"))]
pub async fn enqueue_delivery_for_test(
    deps: &RunDeps,
    bot: Id,
    child: &RunView,
) -> Result<(), BotError> {
    enqueue_delivery(deps, bot, child).await
}

async fn read_queued_origin_automation(
    deps: &RunDeps,
    run_id: Id,
    queued_seq: neha::seq::Seq,
) -> Result<Option<Id>, BotError> {
    deps.plane
        .store
        .reader()
        .run_origin_automation(run_id, queued_seq)
        .await
        .map_err(BotError::from_store_error)
}

async fn resolve_delivery_origin_automation(
    deps: &RunDeps,
    carried: Option<Id>,
    current: &RunView,
    current_from_hot: bool,
    parent_run: Option<(&RunView, bool)>,
) -> Result<Option<Id>, BotError> {
    let mut work = carried.or(current.origin_automation);
    if work.is_none() && !current_from_hot {
        work = read_queued_origin_automation(deps, current.id, current.seq).await?;
    }
    if work.is_none()
        && let Some((parent_run, parent_from_hot)) = parent_run
    {
        work = parent_run.origin_automation.or_else(|| {
            (parent_run.origin == RunOrigin::Automation && !parent_run.quiet)
                .then_some(parent_run.automation)
                .flatten()
        });
        if work.is_none()
            && !parent_from_hot
            && matches!(
                parent_run.origin,
                RunOrigin::Subagent | RunOrigin::SubagentDelivery
            )
        {
            work = read_queued_origin_automation(deps, parent_run.id, parent_run.seq).await?;
        }
    }
    Ok(work.filter(|work| {
        deps.plane.state.read().ok().is_some_and(|state| {
            state.automation.get(work).is_some_and(|view| {
                matches!(view.trigger, neha::record::AutomationTrigger::Schedule(_))
                    && view.bot == current.bot
                    && view.conversation == current.chat
            })
        })
    }))
}

async fn enqueue_delivery(deps: &RunDeps, bot: Id, child: &RunView) -> Result<(), BotError> {
    enqueue_delivery_inner(deps, bot, child, true).await
}

async fn enqueue_delivery_inner(
    deps: &RunDeps,
    bot: Id,
    child: &RunView,
    allow_batch_wait: bool,
) -> Result<(), BotError> {
    let carried_origin_automation = child.origin_automation;
    // The pump selected this Run before it worked it, so its local view still
    // says what it said then. The record holds how it ended.
    let Some((child, _)) = load_delivery_child_raw(deps, child.id).await? else {
        return Ok(());
    };
    let carried_origin_automation = carried_origin_automation.or(child.origin_automation);
    let child = &child;
    if child.subagent.is_none() || !child.status.is_terminal() {
        return Ok(());
    }
    // A child end frees a concurrency slot even when no delivery Run is
    // created (parent working, cancelled child, archived/deleted container, or
    // exhausted budget). Wake the lanes waiting on that slot before any early
    // return below.
    deps.plane
        .runs
        .wake_queued_subagents(deps, bot, child.subagent);
    // When parallel sibling Subagents are actively running or queued in the
    // same Thread (and no parent/delivery Run is already active), pause
    // briefly before acquiring the Bot gate so siblings finishing within the
    // window coalesce into one parent delivery wake. Reconciliation sweeps
    // pass `allow_batch_wait = false` so they never head-of-line block.
    let batch_window = deps.plane.runs.delivery_batch_window();
    if allow_batch_wait
        && child.status != RunStatus::Cancelled
        && !batch_window.is_zero()
        && should_wait_for_delivery_batch(deps, bot, child)
        && !wait_for_delivery_batch(deps, bot, child, batch_window).await
    {
        return Ok(());
    }
    let _admit = deps.plane.runs.admit(bot).await;
    let _gate = deps.plane.runs.gate(bot).await;
    let Some((current, current_from_hot)) = load_delivery_child(deps, child.id).await? else {
        return Ok(());
    };
    // The host owns the decision for an exclusive lane on the Thread; an
    // ordinary Chat or Group Thread keeps the queue's own rule. The decision
    // is asked under the Bot's gate, so the record it reads cannot move before
    // the write below.
    let parent = match deps.plane.host.delivery_decision(bot, &current).await? {
        BotDeliveryDecision::Wait => return Ok(()),
        BotDeliveryDecision::Settled { chat } => {
            drop(_gate);
            drop(_admit);
            schedule_after_settlement(deps, bot, chat).await;
            return Ok(());
        }
        BotDeliveryDecision::Continue { parent } => Some(parent),
        BotDeliveryDecision::Ordinary { excluded_runs } => {
            let context = delivery_context(deps, bot, &current, true).await?;
            let needs = {
                let state = deps
                    .plane
                    .state
                    .read()
                    .map_err(|_| BotError::internal("state lock"))?;
                delivery_needed(&state, bot, &current, &context.active_runs, &excluded_runs)
            };
            if !needs {
                // A Run that already reads the Thread consumes it; a stopped
                // child carries no result.
                return Ok(());
            }
            // A Chat or Group Thread delivers automatically only so many
            // times between two User Messages.
            if delivery_budget_exhausted(&context, deps) {
                return Ok(());
            }
            None
        }
    };
    let origin_parent_run = match current.subagent_parent {
        Some(origin_parent) => load_delivery_child_raw(deps, origin_parent).await?,
        None => None,
    };
    // A background process wake must never spawn a Subagent, and any legacy
    // in-flight Subagent started by one before upgrade must never wake an
    // ordinary delivery anchored on the conversation's User message.
    if parent.is_none()
        && origin_parent_run
            .as_ref()
            .is_some_and(|(origin_parent, _)| origin_parent.origin == RunOrigin::ProcessEvent)
    {
        return Ok(());
    }
    let run = Id::new();
    // A delivery answers for the Run that spawned the finished Subagent, so
    // it keeps the locale that Run read; the child inherited the same one.
    let locale = origin_parent_run
        .as_ref()
        .and_then(|(parent, _)| parent.locale.clone())
        .or_else(|| current.locale.clone());
    // An ordinary delivery inherits the Schedule its finished child came
    // from across single or chained Subagent hops, even after both the child
    // and its parent left Hot state.
    let origin_automation = if parent.is_some() {
        None
    } else {
        resolve_delivery_origin_automation(
            deps,
            carried_origin_automation,
            &current,
            current_from_hot,
            origin_parent_run
                .as_ref()
                .map(|(parent, from_hot)| (parent, *from_hot)),
        )
        .await?
    };
    let data = RunQueued {
        run,
        chat: current.chat,
        bot,
        command: run,
        message: current.message,
        settles_command: false,
        allow_silent: true,
        origin: RunOrigin::SubagentDelivery,
        automation: None,
        origin_automation,
        quiet: false,
        automation_command: None,
        automation_interval: None,
        automation_generation: None,
        automation_scheduled_at: None,
        automation_manual: false,
        automation_instruction: None,
        session_time_zone: None,
        locale,
        subagent: None,
        subagent_title: None,
        // A Board Task's delivery continues the binding Run it was queued for:
        // the record's claim chain follows this link. An ordinary delivery
        // continues nothing, so its field stays empty.
        subagent_parent: parent,
        input: None,
        external_taint: None,
    };
    let data = serde_json::to_value(data).map_err(|error| BotError::internal(error.to_string()))?;
    let draft =
        EventDraft::new(EventKind::RunQueued, Author::Bot(bot), data).acting(current.acting);
    // The commit reactor binds the Task to this Run in the same transaction,
    // so the Task and the Run that settles it never disagree.
    deps.plane
        .store
        .append(AppendRequest::new(
            Id::new(),
            format!("subagent.delivery:{run}"),
            vec![draft],
        ))
        .await
        .map_err(|error| BotError::internal(error.to_string()))?;
    deps.plane
        .runs
        .wake_main(deps, bot, current.chat, current.thread_id);
    deps.plane.runs.wake_queued_subagents(deps, bot, None);
    Ok(())
}

/// Reads the Runs and cursors one ordinary delivery decides with from the
/// projection.
///
/// The caller holds the Bot's gate and re-reads the child from Hot before it
/// asks, and the anchor Message's current row decides the Thread, so a Run
/// queued before its Message existed still follows the Thread that Message
/// joined later.
async fn delivery_context(
    deps: &RunDeps,
    bot: Id,
    child: &RunView,
    include_budget: bool,
) -> Result<DeliveryContext, BotError> {
    let thread = {
        let state = deps
            .plane
            .state
            .read()
            .map_err(|_| BotError::internal("state lock"))?;
        state.run_thread_id(child)
    };
    deps.plane
        .store
        .reader()
        .delivery_context(DeliveryContextQuery {
            bot,
            chat: child.chat,
            acting: child.acting,
            thread,
            since: None,
            include_budget,
            // A Chat or Group delivery spends the Thread's budget; the claim
            // filter belongs to the Board Task caller.
            claim_deliveries_only: false,
        })
        .await
        .map_err(BotError::from_store_error)
}

/// Whether this Conversation has used its automatic wake-ups since the last
/// User Message.
///
/// The budget counts the delivery Runs recorded after the Thread's latest
/// human cursor. The cursor log keeps a repeated Message ID's earlier writes,
/// so a later rewrite cannot hide the User Message the budget resets on.
fn delivery_budget_exhausted(context: &DeliveryContext, deps: &RunDeps) -> bool {
    context.deliveries_since_user >= u64::from(deps.plane.automation.limits.max_subagent_deliveries)
}

/// Reconciles suppressed Subagent deliveries, wakes other queued Main lanes
/// waiting on the Bot's concurrency cap, and offers Ready Board Tasks once a
/// Main Run settles, waits, fails before starting, or is skipped.
async fn settle_main_lane(deps: &RunDeps, bot: Id, chat: Id, thread: Option<Id>) {
    deps.plane.runs.reconcile_deliveries_for_bot(deps, bot);
    deps.plane
        .runs
        .wake_queued_mains(deps, bot, Some((chat, thread)));
    schedule_after_settlement(deps, bot, chat).await;
}

/// Claims the ready Tasks one settlement unlocks, once its gate is released.
///
/// A threaded container may have Tasks whose dependency just completed and can
/// now be claimed by any eligible Bot. The settling Bot itself may also still
/// have free concurrency slots for other containers (or may have just finished
/// a Chat Run), so we always offer it the Ready Tasks it may claim across open
/// containers; `schedule_for_bot` returns early when the Bot is at its limit.
async fn schedule_after_settlement(deps: &RunDeps, bot: Id, chat: Id) {
    // Tasks share the Thread index across Groups and standalone Boards.
    let threaded =
        deps.plane.state.read().is_ok_and(|state| {
            neha_record::state::StateAccess::is_threaded_container(&*state, chat)
        });
    if threaded {
        match deps.plane.host.schedule_container(chat).await {
            Ok(queued) => {
                for queued_bot in queued {
                    deps.plane.runs.enqueue_deps(deps, queued_bot);
                }
            }
            Err(error) => tracing::warn!(
                target: "neha::runs",
                event = "board.schedule.fail",
                chat_id = %chat,
                error = %error,
                "the Board scheduler could not claim a ready Task"
            ),
        }
    }
    // `schedule_for_bot` returns early when `bot` is already at
    // `max_concurrent_runs_per_bot`, so always offer remaining slots across
    // other containers even if `chat` claimed one Task for `bot`.
    schedule_for_idle_bot(deps, bot).await;
}

/// Offers one Bot whose Main lane went idle the Ready Tasks it may claim.
async fn schedule_for_idle_bot(deps: &RunDeps, bot: Id) {
    match deps.plane.host.schedule_for_bot(bot).await {
        Ok(queued) => {
            for bot in queued {
                deps.plane.runs.enqueue_deps(deps, bot);
            }
        }
        Err(error) => tracing::warn!(
            target: "neha::runs",
            event = "board.schedule.fail",
            bot_id = %bot,
            error = %error,
            "the Board scheduler could not offer an idle Bot its ready Tasks"
        ),
    }
}

/// Whether a delivery Run should wake the parent for this finished Subagent.
///
/// The projection narrows `active_runs` to `(bot, chat, thread, acting)` active
/// main Runs; Hot stays the authority for each candidate's live status, origin,
/// and anchor Message Thread. Any Run ID in `excluded_runs` belongs to an
/// exclusive lane on the same Thread (such as a live claim chain) and must not
/// suppress an ordinary Subagent's delivery.
fn delivery_needed(
    state: &neha_record::state::State,
    bot: Id,
    child: &RunView,
    active_runs: &[Id],
    excluded_runs: &[Id],
) -> bool {
    if child.delivered {
        return false;
    }
    // A stopped Subagent carries no result worth waking its parent for.
    if child.status == RunStatus::Cancelled {
        return false;
    }
    let thread = state.run_thread_id(child);
    let may_read = |run: &neha_record::state::RunView| -> bool {
        run.subagent.is_none() && !excluded_runs.contains(&run.id)
    };
    let working = active_runs.iter().any(|id| {
        state.runs.get(id).is_some_and(|run| {
            run.bot == bot
                && run.chat == child.chat
                && run.acting == child.acting
                && run.status == RunStatus::Running
                && state.run_thread_id(run) == thread
                && may_read(run)
        })
    });
    let queued = active_runs.iter().any(|id| {
        state.runs.get(id).is_some_and(|run| {
            run.origin == RunOrigin::SubagentDelivery
                && run.bot == bot
                && run.chat == child.chat
                && run.acting == child.acting
                && run.status.is_active()
                && run.status != RunStatus::Waiting
                && state.run_thread_id(run) == thread
                && may_read(run)
        })
    });
    // A User Run already queued behind the parent reads the finished child
    // when it starts; a separate delivery Run would only duplicate it. Runs
    // listed in `excluded_runs` belong to a separate lane and never suppress
    // an ordinary result.
    let user_queued = active_runs.iter().any(|id| {
        state.runs.get(id).is_some_and(|run| {
            run.origin == RunOrigin::User
                && run.bot == bot
                && run.chat == child.chat
                && run.acting == child.acting
                && run.status == RunStatus::Queued
                && state.run_thread_id(run) == thread
                && may_read(run)
        })
    });
    !working && !queued && !user_queued
}

/// Resumes the runs whose wait for control ended because their screen was
/// already free, and wakes the Bot when the record holds its resume.
///
/// The run may wait again on a later action. A screen that was given back
/// while the wait was recorded resumes the run instead of stranding it. The
/// screen control owns the settlement; the pump only wakes what it settled.
async fn resume_if_free(deps: &RunDeps, run: Id) {
    for bot in deps.plane.host.resume_if_free(run).await {
        deps.plane.runs.enqueue_deps(deps, bot);
    }
}

/// Orders Main wake lanes by each lane's earliest executable Run `seq`.
///
/// Ties break deterministically by `(chat, thread)` UUID, but the primary key
/// is always submission order so a smaller UUID cannot starve an older lane.
fn lanes_by_earliest_seq(
    runs: impl IntoIterator<Item = ((Id, Option<Id>), neha::seq::Seq)>,
) -> Vec<(neha::seq::Seq, (Id, Option<Id>))> {
    let mut earliest = std::collections::BTreeMap::<(Id, Option<Id>), neha::seq::Seq>::new();
    for (lane, seq) in runs {
        earliest
            .entry(lane)
            .and_modify(|current| *current = (*current).min(seq))
            .or_insert(seq);
    }
    let mut ordered: Vec<(neha::seq::Seq, (Id, Option<Id>))> = earliest
        .into_iter()
        .map(|(lane, seq)| (seq, lane))
        .collect();
    ordered.sort_unstable();
    ordered
}

/// Main wake lanes split into confirmed queued work and parked resumable Runs.
#[derive(Default)]
struct MainWakeLanes {
    /// Lanes with at least one currently startable queued Run, ordered by
    /// earliest Run `seq`.
    confirmed: Vec<(Seq, (Id, Option<Id>))>,
    /// Lanes whose only candidate is a parked resumable Running Run, ordered
    /// by earliest Run `seq`.
    parked: Vec<(Seq, (Id, Option<Id>))>,
    /// Parked Running Runs seen while collecting, for activity stamping.
    parked_runs: Vec<Id>,
}

/// One Main lane `(chat, thread)`.
type MainWakeLane = (Id, Option<Id>);

/// Queued Main Runs per lane, collected for one wake pass.
type MainLaneQueuedRuns = std::collections::BTreeMap<MainWakeLane, Vec<(Seq, Id)>>;

/// Collects the Main lanes a wake pass may wake now.
///
/// Queued Runs that cannot start now (`queued_run_can_start` false, or a
/// ProcessEvent deferred behind a Waiting ProcessEvent in the same container)
/// and Waiting Runs are excluded so they never consume a wake slot. A lane
/// with startable queued work is confirmed; a lane with only a parked
/// resumable Running Run is unconfirmed because its SQL wait rows decide
/// whether it can resume.
fn collect_main_wake_lanes(
    state: &neha_record::state::State,
    links: &dyn BotLinksPort,
    bot: Id,
    except: Option<(Id, Option<Id>)>,
    candidate_runs: impl IntoIterator<Item = (Id, (Id, Option<Id>))>,
    is_active_run: &dyn Fn(Id) -> bool,
) -> MainWakeLanes {
    let mut occupied = std::collections::BTreeSet::new();
    for run in state.runs.values() {
        if run.bot == bot
            && run.subagent.is_none()
            && run.status == RunStatus::Running
            && is_active_run(run.id)
        {
            occupied.insert((run.chat, run.thread_id));
        }
    }
    let mut queued_by_lane = MainLaneQueuedRuns::new();
    let mut parked = Vec::new();
    let mut parked_runs = Vec::new();
    for (run_id, lane) in candidate_runs {
        if Some(lane) == except || occupied.contains(&lane) {
            continue;
        }
        let Some(run) = state.runs.get(&run_id) else {
            continue;
        };
        if run.bot != bot || run.subagent.is_some() {
            continue;
        }
        match run.status {
            RunStatus::Queued => {
                queued_by_lane
                    .entry(lane)
                    .or_default()
                    .push((run.seq, run.id));
            }
            RunStatus::Running if !is_active_run(run.id) => {
                if parked_running_may_start(state, links, run) {
                    parked.push((lane, run.seq));
                }
                parked_runs.push(run.id);
            }
            _ => {}
        }
    }
    let mut confirmed = Vec::new();
    for (lane, mut runs) in queued_by_lane {
        runs.sort_unstable();
        let Some((earliest_seq, earliest_id)) = runs.first().copied() else {
            continue;
        };
        let Some(earliest) = state.runs.get(&earliest_id) else {
            continue;
        };
        let deferred_process_event = earliest.origin == RunOrigin::ProcessEvent
            && waiting_process_event_in_container(state, earliest);
        let startable_seq = if deferred_process_event {
            // `next_queued` falls back to another startable queued Run in the
            // same lane when the earliest ProcessEvent is deferred.
            runs.iter().skip(1).find_map(|(seq, id)| {
                let run = state.runs.get(id)?;
                let deferred = run.origin == RunOrigin::ProcessEvent
                    && waiting_process_event_in_container(state, run);
                (!deferred && queued_run_can_start(state, links, run, bot)).then_some(*seq)
            })
        } else if queued_run_can_start(state, links, earliest, bot) {
            Some(earliest_seq)
        } else {
            None
        };
        if let Some(seq) = startable_seq {
            confirmed.push((lane, seq));
        }
    }
    let mut confirmed_lanes = lanes_by_earliest_seq(confirmed);
    let mut confirmed_seq: std::collections::HashMap<(Id, Option<Id>), Seq> = confirmed_lanes
        .iter()
        .map(|(seq, lane)| (*lane, *seq))
        .collect();
    let mut parked_only = Vec::new();
    for (lane, seq) in parked {
        if let Some(current) = confirmed_seq.get_mut(&lane) {
            *current = (*current).min(seq);
        } else {
            parked_only.push((lane, seq));
        }
    }
    for (seq, lane) in &mut confirmed_lanes {
        *seq = confirmed_seq[lane];
    }
    confirmed_lanes.sort_unstable();
    MainWakeLanes {
        confirmed: confirmed_lanes,
        parked: lanes_by_earliest_seq(parked_only),
        parked_runs,
    }
}

/// Picks the lanes to wake in priority order: confirmed queued lanes first,
/// then parked resumable lanes when slots remain. Every parked lane is woken
/// once a slot is still open because Hot state alone cannot distinguish a
/// ready resume from one still waiting on SQL wait rows; each woken lane
/// re-checks the per-Bot concurrency cap under its own gate.
fn selected_main_wake_lanes(lanes: MainWakeLanes, available_slots: usize) -> Vec<(Id, Option<Id>)> {
    let mut ordered = lanes.confirmed;
    ordered.truncate(available_slots);
    if ordered.len() < available_slots {
        ordered.extend(lanes.parked);
    }
    ordered.into_iter().map(|(_, lane)| lane).collect()
}

#[cfg(test)]
mod tests {
    use super::{computer_ready, resumable_can_start};
    use neha_record::state::RunStatus;

    /// A Bot boundary whose live Computers a test connects explicitly.
    pub(super) struct FakeLinks {
        online: std::sync::Mutex<std::collections::HashSet<neha::id::Id>>,
        resetting: std::sync::Mutex<std::collections::HashSet<neha::id::Id>>,
    }

    impl FakeLinks {
        pub(super) fn new() -> Self {
            Self {
                online: std::sync::Mutex::new(std::collections::HashSet::new()),
                resetting: std::sync::Mutex::new(std::collections::HashSet::new()),
            }
        }

        pub(super) fn connect(&self, computer: neha::id::Id) {
            self.online.lock().unwrap().insert(computer);
        }

        pub(super) fn set_resetting(&self, computer: neha::id::Id, resetting: bool) {
            let mut set = self.resetting.lock().unwrap();
            if resetting {
                set.insert(computer);
            } else {
                set.remove(&computer);
            }
        }
    }

    impl crate::ports::BotLinksPort for FakeLinks {
        fn online(&self, computer: neha::id::Id) -> bool {
            self.online.lock().unwrap().contains(&computer)
        }

        fn path_style(&self, _computer: neha::id::Id) -> neha::folder::PathStyle {
            neha::folder::PathStyle::Posix
        }

        fn hosted_workers(&self) -> bool {
            false
        }

        fn channel_version(&self, _computer: neha::id::Id) -> Option<u32> {
            None
        }

        fn access_capabilities(&self, _computer: neha::id::Id) -> crate::ports::BotComputerAccess {
            Default::default()
        }

        fn read_isolation(
            &self,
            _computer: neha::id::Id,
        ) -> Option<neha::computer::ReadIsolationReport> {
            None
        }

        fn lock_revocations(
            &self,
        ) -> futures_util::future::BoxFuture<'_, neha_record::locks::LockGuard<'_>> {
            Box::pin(async { std::future::pending().await })
        }

        fn notify_background_changed(
            &self,
            _computer: neha::id::Id,
            _acting: Option<neha::id::Id>,
        ) {
        }

        fn stop_background_scope(
            &self,
            _computer: neha::id::Id,
            _bot: &str,
            _owner_key: Option<&str>,
            _session: Option<&str>,
        ) {
        }

        fn origin(&self, _computer: neha::id::Id) -> Option<String> {
            None
        }

        fn public_host(&self) -> Option<String> {
            None
        }

        fn offers_screen(&self, _computer: neha::id::Id, _kind: &str) -> bool {
            false
        }

        fn offers_apps(
            &self,
            _state: &neha_record::state::State,
            _computer: &neha_record::state::ComputerView,
            _acting: neha::id::Id,
        ) -> bool {
            false
        }

        fn supports_local_control(&self, _computer: neha::id::Id) -> bool {
            false
        }

        fn computer_resetting(&self, computer: neha::id::Id) -> bool {
            self.resetting.lock().unwrap().contains(&computer)
        }
    }

    fn private_chat(bot: &neha_record::state::BotView) -> neha_record::state::ChatView {
        serde_json::from_value(serde_json::json!({
            "id": bot.chat,
            "owner": bot.owner,
            "bot": bot.id,
        }))
        .unwrap()
    }

    fn run_view() -> neha_record::state::RunView {
        let mut run: neha_record::state::RunView = serde_json::from_value(serde_json::json!({
            "id": neha::id::Id::new(),
            "chat": neha::id::Id::new(),
            "bot": neha::id::Id::new(),
            "acting": neha::id::Id::new(),
            "command": neha::id::Id::new(),
            "message": neha::id::Id::new(),
            "seq": "1",
            "status": "running",
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
        }))
        .unwrap();
        run.settles_command = true;
        run.started = Some(neha::seq::Seq::from_i64(2).unwrap());
        run.started_at = Some(neha::time::Timestamp::UNIX_EPOCH);
        run
    }

    fn delivery_child(
        chat: neha::id::Id,
        bot: neha::id::Id,
        acting: neha::id::Id,
        status: RunStatus,
        seq: &str,
    ) -> neha_record::state::RunView {
        serde_json::from_value(serde_json::json!({
            "id": neha::id::Id::new(),
            "chat": chat,
            "bot": bot,
            "acting": acting,
            "command": neha::id::Id::new(),
            "message": neha::id::Id::new(),
            "seq": seq,
            "status": status,
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
            "subagent": neha::id::Id::new(),
        }))
        .unwrap()
    }

    #[test]
    fn an_earlier_cancelled_child_does_not_claim_its_scope_from_a_later_success() {
        let (chat, bot, acting, thread) = (
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
        );
        let cancelled = delivery_child(chat, bot, acting, RunStatus::Cancelled, "1");
        let succeeded = delivery_child(chat, bot, acting, RunStatus::Succeeded, "2");
        let woken = super::waking_deliveries([
            (cancelled, Some(thread)),
            (succeeded.clone(), Some(thread)),
        ]);
        assert_eq!(
            woken.iter().map(|run| run.id).collect::<Vec<_>>(),
            [succeeded.id],
            "a stopped child must not take the one wake its scope has"
        );
    }

    #[test]
    fn a_cancelled_child_alone_never_wakes() {
        let (chat, bot, acting, thread) = (
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
        );
        let cancelled = delivery_child(chat, bot, acting, RunStatus::Cancelled, "1");
        assert!(super::waking_deliveries([(cancelled, Some(thread))]).is_empty());
    }

    #[test]
    fn a_tracked_reset_keeps_queued_work_off_the_computer() {
        let computer = neha::id::Id::new();
        let bot = neha::id::Id::new();
        let mut state = neha_record::state::State::default();
        state.computers.insert(
            computer,
            serde_json::from_value(serde_json::json!({
                "id": computer,
                "owner": bot,
                "kind": "hosted",
                "online": false,
                "workspace": "workspaces/test",
                "name": "Test",
                "sharing": "exclusive",
                "space": false,
            }))
            .unwrap(),
        );
        state.bots.insert(
            bot,
            serde_json::from_value(serde_json::json!({
                "id": bot,
                "owner": bot,
                "name": "Test",
                "computer": computer,
                "chat": bot,
            }))
            .unwrap(),
        );
        let links = FakeLinks::new();
        let computer = state.bots[&bot].computer;
        links.set_resetting(computer, true);
        assert!(!computer_ready(&state, &links, computer));
        links.set_resetting(computer, false);
        assert!(computer_ready(&state, &links, computer));
    }

    #[test]
    fn a_resumable_target_gate_reads_the_actual_approval_target() {
        let home = neha::id::Id::new();
        let granted = neha::id::Id::new();
        let owner = neha::id::Id::new();
        let bot_id = neha::id::Id::new();
        let mut state = neha_record::state::State::default();
        state.computers.insert(
            home,
            serde_json::from_value(serde_json::json!({
                "id": home, "owner": owner, "kind": "hosted", "online": true,
                "workspace": "workspaces/home", "name": "Home",
                "sharing": "exclusive", "space": false,
            }))
            .unwrap(),
        );
        state.computers.insert(
            granted,
            serde_json::from_value(serde_json::json!({
                "id": granted, "owner": owner, "kind": "local", "online": false,
                "workspace": "workspaces/granted", "name": "Laptop",
                "sharing": "exclusive", "space": false,
            }))
            .unwrap(),
        );
        state.bots.insert(
            bot_id,
            serde_json::from_value(serde_json::json!({
                "id": bot_id, "owner": owner, "name": "Scout",
                "computer": home, "chat": neha::id::Id::new(),
            }))
            .unwrap(),
        );
        let mut run = run_view();
        run.bot = bot_id;
        run.acting = owner;
        let chat = private_chat(&state.bots[&bot_id]);
        run.chat = chat.id;
        state.chats.insert(chat.id, chat);
        run.computer = Some(home);
        run.status = RunStatus::Running;
        let approval = neha::id::Id::new();
        run.approval = Some(approval);
        state.runs.insert(run.id, run.clone());
        let approval_view = neha_record::state::ApprovalView {
            approval,
            run: run.id,
            bot: bot_id,
            computer: granted,
            transfer_from: None,
            chat: run.chat,
            thread: None,
            subagent_title: None,
            acting: owner,
            action: neha::id::Id::new(),
            index: 0,
            step: 1,
            call: "c1".to_owned(),
            tool: "shell".to_owned(),
            arguments: serde_json::json!({"command": "pwd"}),
            summary: "run".to_owned(),
            reason: neha::record::ApprovalReason::Rule,
            ambiguous: false,
            rule: None,
            lasting_scope: None,
            lasting_scope_display: None,
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            grant_folder: None,
            read_grant_folder: None,
            cwd: None,
            path_style: None,
            ssh_settings: None,
            transfer_from_settings: None,
            ssh_host_key_fingerprint: None,
            mcp_url_plan: None,
            cautions: Vec::new(),
            decided: Some(true),
            expires_at: None,
            review_reason: None,
            review_context: None,
            review_unavailable: false,
            review_failed: false,
            outgoing_draft: None,
            decided_outgoing_draft: None,
            expired: false,
            handoff: false,
            seq: neha::seq::Seq::from_i64(2).unwrap(),
        };
        let links = FakeLinks::new();
        assert!(
            !resumable_can_start(&state, &links, &run, Some(&approval_view)),
            "a granted Local target is offline even though Home is online"
        );
        for skip in [
            neha_record::state::ApprovalView {
                decided: Some(false),
                ..approval_view.clone()
            },
            neha_record::state::ApprovalView {
                expired: true,
                ..approval_view.clone()
            },
            neha_record::state::ApprovalView {
                handoff: true,
                ..approval_view.clone()
            },
            neha_record::state::ApprovalView {
                server: Some(neha::id::Id::new()),
                ..approval_view.clone()
            },
        ] {
            assert!(
                resumable_can_start(&state, &links, &run, Some(&skip)),
                "a skipped card or an MCP call never waits for a Computer"
            );
        }
    }

    #[test]
    fn a_mixed_question_then_approval_waits_for_an_offline_local_computer() {
        let computer = neha::id::Id::new();
        let owner = neha::id::Id::new();
        let bot_id = neha::id::Id::new();
        let mut state = neha_record::state::State::default();
        state.computers.insert(
            computer,
            serde_json::from_value(serde_json::json!({
                "id": computer, "owner": owner, "kind": "local", "online": false,
                "workspace": "workspaces/local", "name": "Laptop",
                "sharing": "exclusive", "space": false,
            }))
            .unwrap(),
        );
        state.bots.insert(
            bot_id,
            serde_json::from_value(serde_json::json!({
                "id": bot_id, "owner": owner, "name": "Scout",
                "computer": computer, "chat": neha::id::Id::new(),
            }))
            .unwrap(),
        );
        let mut run = run_view();
        run.bot = bot_id;
        run.acting = owner;
        run.computer = Some(computer);
        run.status = RunStatus::Running;
        state.runs.insert(run.id, run.clone());

        let question = neha::id::Id::new();
        state.questions.insert(
            question,
            neha_record::state::QuestionView {
                question,
                message: neha::id::Id::new(),
                run: run.id,
                chat: run.chat,
                bot: bot_id,
                acting: owner,
                step: 1,
                index: 0,
                call: "c0".to_owned(),
                input: neha::record::QuestionInput {
                    text: "Continue?".to_owned(),
                    options: None,
                    multi: None,
                    fields: None,
                    detail: None,
                },
                decision: Some(neha::record::QuestionDecision::Answered {
                    text: "Yes".to_owned(),
                    option: None,
                    options: None,
                    answers: None,
                }),
                answer: None,
                expired: false,
                closed: false,
                expires_at: None,
                seq: neha::seq::Seq::from_i64(2).unwrap(),
            },
        );
        let approval_view = neha_record::state::ApprovalView {
            approval: neha::id::Id::new(),
            run: run.id,
            bot: bot_id,
            computer,
            transfer_from: None,
            chat: run.chat,
            thread: None,
            subagent_title: None,
            acting: owner,
            action: neha::id::Id::new(),
            index: 1,
            step: 1,
            call: "c1".to_owned(),
            tool: "shell".to_owned(),
            arguments: serde_json::json!({"command": "run-once"}),
            summary: "run".to_owned(),
            reason: neha::record::ApprovalReason::Rule,
            ambiguous: false,
            rule: None,
            lasting_scope: None,
            lasting_scope_display: None,
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            grant_folder: None,
            read_grant_folder: None,
            cwd: None,
            path_style: None,
            ssh_settings: None,
            transfer_from_settings: None,
            ssh_host_key_fingerprint: None,
            mcp_url_plan: None,
            cautions: Vec::new(),
            decided: Some(true),
            expires_at: None,
            review_reason: None,
            review_context: None,
            review_unavailable: false,
            review_failed: false,
            outgoing_draft: None,
            decided_outgoing_draft: None,
            expired: false,
            handoff: false,
            seq: neha::seq::Seq::from_i64(3).unwrap(),
        };

        let links = FakeLinks::new();
        assert!(
            !resumable_can_start(&state, &links, &run, Some(&approval_view)),
            "an approved shell call after an answered Question still waits for its offline Local Computer"
        );

        links.connect(computer);
        assert!(
            resumable_can_start(&state, &links, &run, Some(&approval_view)),
            "once the Local Computer is online the mixed step may resume"
        );
    }

    /// Builds a Space holding the named Computers, one Bot on `home`, and the
    /// Grants given, for the resumable-transfer readiness tests.
    fn transfer_gate_state(
        computers: &[(neha::id::Id, &str, &str, bool)],
        home: neha::id::Id,
        grants: &[neha::id::Id],
    ) -> (
        neha_record::state::State,
        neha_record::state::RunView,
        neha::id::Id,
        neha::id::Id,
    ) {
        let owner = neha::id::Id::new();
        let bot_id = neha::id::Id::new();
        let mut state = neha_record::state::State::default();
        for (id, kind, name, online) in computers {
            state.computers.insert(
                *id,
                serde_json::from_value(serde_json::json!({
                    "id": id, "owner": owner, "kind": kind, "online": online,
                    "workspace": "/srv/work", "name": name,
                    "sharing": "shared", "space": false,
                }))
                .unwrap(),
            );
            state.computer_order.push(*id);
        }
        state.bots.insert(
            bot_id,
            serde_json::from_value(serde_json::json!({
                "id": bot_id, "owner": owner, "name": "Scout",
                "computer": home, "chat": neha::id::Id::new(),
            }))
            .unwrap(),
        );
        for computer in grants {
            state.computer_grants.insert((*computer, bot_id));
        }
        let mut run = run_view();
        run.bot = bot_id;
        run.acting = owner;
        let chat = private_chat(&state.bots[&bot_id]);
        run.chat = chat.id;
        state.chats.insert(chat.id, chat);
        run.computer = Some(home);
        run.status = RunStatus::Running;
        let approval = neha::id::Id::new();
        run.approval = Some(approval);
        state.runs.insert(run.id, run.clone());
        (state, run, approval, bot_id)
    }

    /// The transfer card one resumable Run waits on.
    fn transfer_card(
        approval: neha::id::Id,
        run: &neha_record::state::RunView,
        bot: neha::id::Id,
        destination: neha::id::Id,
        source: Option<neha::id::Id>,
        named_source: &str,
    ) -> neha_record::state::ApprovalView {
        neha_record::state::ApprovalView {
            approval,
            run: run.id,
            bot,
            computer: destination,
            transfer_from: source,
            chat: run.chat,
            thread: None,
            subagent_title: None,
            acting: run.acting,
            action: neha::id::Id::new(),
            index: 0,
            step: 1,
            call: "c1".to_owned(),
            tool: neha_loop::tools::TRANSFER_FILE.to_owned(),
            arguments: serde_json::json!({
                "from_computer": named_source,
                "from_path": "/srv/work/report.txt",
                "to_computer": "Beta",
                "to_path": "/srv/work/report.txt",
            }),
            summary: "copy".to_owned(),
            reason: neha::record::ApprovalReason::CrossComputerPivot,
            ambiguous: false,
            rule: None,
            lasting_scope: None,
            lasting_scope_display: None,
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            grant_folder: None,
            read_grant_folder: None,
            cwd: None,
            path_style: None,
            ssh_settings: None,
            transfer_from_settings: None,
            ssh_host_key_fingerprint: None,
            mcp_url_plan: None,
            cautions: Vec::new(),
            // The User answered the card; the Run is waiting for its Machine.
            decided: Some(true),
            expires_at: None,
            review_reason: None,
            review_context: None,
            review_unavailable: false,
            review_failed: false,
            outgoing_draft: None,
            decided_outgoing_draft: None,
            expired: false,
            handoff: false,
            seq: neha::seq::Seq::from_i64(2).unwrap(),
        }
    }

    #[test]
    fn a_resumable_transfer_waits_for_both_recorded_computers() {
        let remote = neha::id::Id::new();
        let beta = neha::id::Id::new();
        let laptop = neha::id::Id::new();
        let (state, run, approval, bot) = transfer_gate_state(
            &[
                (remote, "ssh", "Remote", true),
                (beta, "ssh", "Beta", true),
                (laptop, "local", "Laptop", false),
            ],
            remote,
            &[beta],
        );
        // The source is renamed away, so the name the card was planned with
        // no longer resolves. The destination is offline, and the Run must
        // still wait for it rather than resume into a dead channel.
        let card = transfer_card(
            approval,
            &run,
            bot,
            laptop,
            Some(remote),
            "Remote (old name)",
        );
        let links = FakeLinks::new();
        assert!(
            !resumable_can_start(&state, &links, &run, Some(&card)),
            "an offline destination waits even when the source name is gone"
        );

        // A card written before the source was recorded keeps the legacy
        // answer: an unresolvable name is left to the resume path.
        let card = transfer_card(approval, &run, bot, beta, None, "Remote (old name)");
        assert!(
            resumable_can_start(&state, &links, &run, Some(&card)),
            "a legacy card leaves an unknown source to the resume path"
        );

        // A source the record no longer names is answered there too.
        let card = transfer_card(
            approval,
            &run,
            bot,
            beta,
            Some(neha::id::Id::new()),
            "Remote",
        );
        assert!(
            resumable_can_start(&state, &links, &run, Some(&card)),
            "a vanished source is answered, not waited for"
        );
    }

    #[test]
    fn a_resumable_transfer_waits_on_the_recorded_source_not_the_name() {
        let remote = neha::id::Id::new();
        let beta = neha::id::Id::new();
        let laptop = neha::id::Id::new();
        let (state, run, approval, bot) = transfer_gate_state(
            &[
                // The SSH source was renamed; the old name now belongs to a
                // granted Local Computer that is offline.
                (remote, "ssh", "Alpha Box", true),
                (beta, "ssh", "Beta", true),
                (laptop, "local", "Alpha", false),
            ],
            remote,
            &[beta, laptop],
        );
        // The name really does resolve to the offline Local now.
        let named = crate::computer_access::resolve_named_computer(
            &state,
            &run,
            state.bots.get(&bot).unwrap(),
            Some("Alpha"),
        );
        assert_eq!(
            named.ok(),
            Some(laptop),
            "the fixture makes the name point at another Computer"
        );

        let card = transfer_card(approval, &run, bot, beta, Some(remote), "Alpha");
        let links = FakeLinks::new();
        assert!(
            resumable_can_start(&state, &links, &run, Some(&card)),
            "an offline Computer that took the old name must not stall the copy"
        );
    }

    #[test]
    fn a_revoked_transfer_source_does_not_hold_the_queue() {
        let remote = neha::id::Id::new();
        let beta = neha::id::Id::new();
        let laptop = neha::id::Id::new();
        let (mut state, run, approval, bot) = transfer_gate_state(
            &[
                (remote, "ssh", "Remote", true),
                (beta, "ssh", "Beta", true),
                (laptop, "local", "Laptop", false),
            ],
            remote,
            &[beta, laptop],
        );
        let card = transfer_card(approval, &run, bot, beta, Some(laptop), "Laptop");
        let links = FakeLinks::new();
        assert!(
            !resumable_can_start(&state, &links, &run, Some(&card)),
            "a granted Local source waits for its channel"
        );

        // The Grant goes while the Local is offline. The Run must resume so the
        // answer can say the source is out of reach, not wait for a channel
        // that will never come back.
        state.computer_grants.remove(&(laptop, bot));
        assert!(
            resumable_can_start(&state, &links, &run, Some(&card)),
            "a revoked source is answered by the resume path"
        );
    }

    #[tokio::test]
    async fn a_first_use_claim_serializes_its_lanes() {
        use std::sync::Arc;

        let queue = Arc::new(super::RunQueue::new());
        let key = (
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
        );
        queue.claim_first_use(key, neha::id::Id::new()).await.keep();
        let waiting = Arc::clone(&queue);
        let second = tokio::spawn(async move {
            waiting
                .claim_first_use(key, neha::id::Id::new())
                .await
                .keep();
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(
            !second.is_finished(),
            "a second lane waits for the decision"
        );
        queue.release_first_use(key);
        tokio::time::timeout(std::time::Duration::from_secs(1), second)
            .await
            .expect("the released claim wakes the second lane")
            .expect("the waiter does not panic");
    }

    #[tokio::test]
    async fn a_terminal_run_releases_its_first_use_claim() {
        use std::sync::Arc;

        let queue = Arc::new(super::RunQueue::new());
        let run = neha::id::Id::new();
        let key = (
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
        );
        queue.claim_first_use(key, run).await.keep();
        let waiting = Arc::clone(&queue);
        let second = tokio::spawn(async move {
            waiting
                .claim_first_use(key, neha::id::Id::new())
                .await
                .keep();
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(!second.is_finished());
        queue.release_first_use_for_run(run);
        tokio::time::timeout(std::time::Duration::from_secs(1), second)
            .await
            .expect("a terminal Run releases its claim")
            .expect("the waiter does not panic");
    }

    #[tokio::test]
    async fn draining_interrupts_a_blocked_first_use_claim() {
        use std::sync::Arc;
        use std::time::Duration;

        let queue = Arc::new(super::RunQueue::new());
        let key = (
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
        );
        queue.claim_first_use(key, neha::id::Id::new()).await.keep();
        let waiting = Arc::clone(&queue);
        let second = tokio::spawn(async move {
            waiting
                .claim_first_use(key, neha::id::Id::new())
                .await
                .keep();
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!second.is_finished(), "the second lane waits");

        queue.begin_drain();

        tokio::time::timeout(Duration::from_secs(1), second)
            .await
            .expect("a drain wakes the blocked claim instead of holding the handoff")
            .expect("the waiter does not panic");
    }

    #[tokio::test]
    async fn a_drain_refuses_new_work_and_waits_for_the_active_one() {
        use std::time::Duration;

        let queue = super::RunQueue::new();
        let work = queue.begin_work().expect("a clean queue admits work");
        queue.begin_drain();
        assert!(
            queue.begin_work().is_none(),
            "a draining Pod starts no new Run"
        );
        assert!(
            !queue.wait_for_drain(Duration::from_millis(20)).await,
            "an active Run keeps the drain from finishing"
        );
        drop(work);
        assert!(
            queue.wait_for_drain(Duration::from_secs(1)).await,
            "the last safe point completes the drain"
        );
    }

    #[tokio::test]
    async fn an_idle_drain_reaches_its_safe_point_at_once() {
        use std::time::Duration;

        let queue = super::RunQueue::new();
        queue.begin_drain();
        assert!(queue.draining());
        assert!(queue.wait_for_drain(Duration::from_millis(1)).await);
    }

    #[tokio::test(start_paused = true)]
    async fn a_drain_that_reaches_idle_as_its_budget_expires_still_finishes() {
        use std::sync::Arc;
        use std::time::Duration;

        let queue = Arc::new(super::RunQueue::new());
        *queue.active_work.lock().expect("drain accounting") = 1;
        queue.begin_drain();
        let waiting = Arc::clone(&queue);
        let waiter =
            tokio::spawn(async move { waiting.wait_for_drain(Duration::from_millis(20)).await });
        for _ in 0..2 {
            tokio::task::yield_now().await;
        }
        assert!(!waiter.is_finished(), "the drain waits for the active Run");
        // The last worker reaches zero in the window between the decrement and
        // its wake-up, so the timeout expires with no notification.
        *queue.active_work.lock().expect("drain accounting") = 0;
        tokio::time::advance(Duration::from_millis(20)).await;
        assert!(
            waiter.await.expect("the drain waiter does not panic"),
            "an idle queue completes the drain even when the last worker did not notify"
        );
    }

    #[tokio::test]
    async fn dropping_a_first_use_claim_releases_it() {
        use std::sync::Arc;

        let queue = Arc::new(super::RunQueue::new());
        let key = (
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
        );
        let claim = queue.claim_first_use(key, neha::id::Id::new()).await;
        drop(claim);
        let waiting = Arc::clone(&queue);
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            waiting.claim_first_use(key, neha::id::Id::new()),
        )
        .await
        .expect("dropping an unkept claim releases the next lane")
        .keep();
    }

    fn delivery_view(
        run: neha::id::Id,
        subagent: Option<neha::id::Id>,
        status: RunStatus,
    ) -> neha_record::state::RunView {
        serde_json::from_value(serde_json::json!({
            "id": run,
            "chat": neha::id::Id::new(),
            "bot": neha::id::Id::new(),
            "acting": neha::id::Id::new(),
            "command": run,
            "message": neha::id::Id::new(),
            "seq": "1",
            "status": status,
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
            "subagent": subagent,
        }))
        .unwrap()
    }

    #[test]
    fn a_cancelled_queued_user_run_no_longer_suppresses_delivery() {
        let bot = neha::id::Id::new();
        let child = delivery_view(
            neha::id::Id::new(),
            Some(neha::id::Id::new()),
            RunStatus::Succeeded,
        );
        let mut user = delivery_view(neha::id::Id::new(), None, RunStatus::Queued);
        user.bot = bot;
        user.chat = child.chat;
        user.acting = child.acting;
        let mut state = neha_record::state::State::default();
        state.runs.insert(child.id, child.clone());
        state.runs.insert(user.id, user.clone());
        assert!(
            !super::delivery_needed(&state, bot, &child, &[user.id], &[]),
            "a queued User Run reads the child when it starts"
        );
        user.status = RunStatus::Cancelled;
        state.runs.insert(user.id, user.clone());
        assert!(
            super::delivery_needed(&state, bot, &child, &[user.id], &[]),
            "a cancelled queued Run must not suppress the fallback delivery"
        );
        let mut delivered = child.clone();
        delivered.delivered = true;
        assert!(!super::delivery_needed(&state, bot, &delivered, &[], &[]));
        let mut cancelled = child;
        cancelled.status = RunStatus::Cancelled;
        assert!(!super::delivery_needed(&state, bot, &cancelled, &[], &[]));
    }
    #[tokio::test]
    async fn an_old_guard_does_not_release_a_new_claim() {
        let queue = super::RunQueue::new();
        let key = (
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
        );
        let owner_a = neha::id::Id::new();
        let first = queue.claim_first_use(key, owner_a).await;
        queue.release_first_use_for_run(owner_a);
        let second = queue.claim_first_use(key, neha::id::Id::new()).await;
        drop(first);
        let third = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            queue.claim_first_use(key, neha::id::Id::new()),
        )
        .await;
        assert!(
            third.is_err(),
            "dropping an old guard must not release the current claim"
        );
        drop(second);
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            queue.claim_first_use(key, neha::id::Id::new()),
        )
        .await
        .expect("dropping the current guard releases the next lane")
        .keep();
    }

    #[tokio::test]
    async fn a_stale_owner_claim_is_replaced() {
        let queue = super::RunQueue::new();
        let state = neha_record::state::SharedState::new(
            neha_record::state::HotControlState::default(),
            std::sync::Arc::new(neha_record::state::FatalHandlers::default()),
        );
        let key = (
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
        );
        let first = queue
            .claim_first_use_with_state(key, neha::id::Id::new(), &state)
            .await;
        let second = queue
            .claim_first_use_with_state(key, neha::id::Id::new(), &state)
            .await;
        drop(first);
        drop(second);
    }
    #[tokio::test]
    async fn a_waiting_lane_recovers_when_its_owner_is_cancelled_without_release() {
        use std::sync::Arc;

        let queue = Arc::new(super::RunQueue::new());
        let state = neha_record::state::SharedState::new(
            neha_record::state::HotControlState::default(),
            std::sync::Arc::new(neha_record::state::FatalHandlers::default()),
        );
        let owner_a = neha::id::Id::new();
        let owner_b = neha::id::Id::new();
        let key = (
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
        );
        state
            .write()
            .unwrap()
            .runs
            .insert(owner_a, delivery_view(owner_a, None, RunStatus::Running));
        let first = queue.claim_first_use_with_state(key, owner_a, &state).await;
        let waiter = {
            let queue = Arc::clone(&queue);
            let state = state.clone();
            tokio::spawn(async move {
                queue
                    .claim_first_use_with_state(key, owner_b, &state)
                    .await
                    .keep();
            })
        };
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(!waiter.is_finished(), "the waiter subscribes behind A");
        state
            .write()
            .unwrap()
            .runs
            .get_mut(&owner_a)
            .unwrap()
            .status = RunStatus::Cancelled;
        tokio::time::timeout(std::time::Duration::from_secs(3), waiter)
            .await
            .expect("a cancelled owner wakes the waiting lane")
            .expect("the waiter does not panic");
        drop(first);
    }

    #[tokio::test]
    async fn a_panicking_pump_clears_its_active_run_marker() {
        use std::sync::Arc;

        let queue = Arc::new(super::RunQueue::new());
        let bot = neha::id::Id::new();
        let chat = neha::id::Id::new();
        let run = neha::id::Id::new();
        let task_queue = Arc::clone(&queue);
        let pump = tokio::spawn(async move {
            let _active = task_queue.set_active_guarded(bot, super::Lane::Main(chat, None), run);
            panic!("the pump panics while its Run is active");
        });
        assert!(pump.await.unwrap_err().is_panic());
        assert_eq!(
            queue.active_run_marker_for_test(bot, chat, None),
            None,
            "the guard clears the marker when the pump unwinds"
        );
        assert_eq!(queue.active_run(bot, chat, None), None);
    }

    #[test]
    fn an_old_active_guard_does_not_clear_a_later_runs_marker() {
        let queue = super::RunQueue::new();
        let bot = neha::id::Id::new();
        let chat = neha::id::Id::new();
        let first = neha::id::Id::new();
        let second = neha::id::Id::new();
        let guard = queue.set_active_guarded(bot, super::Lane::Main(chat, None), first);
        queue.set_active(bot, super::Lane::Main(chat, None), second);
        drop(guard);
        assert_eq!(
            queue.active_run_marker_for_test(bot, chat, None),
            Some(second)
        );
    }

    #[tokio::test]
    async fn active_run_ignores_a_finished_pump() {
        let queue = super::RunQueue::new();
        let bot = neha::id::Id::new();
        let chat = neha::id::Id::new();
        let run = neha::id::Id::new();
        let (release, wait) = tokio::sync::oneshot::channel::<()>();
        let worker = tokio::spawn(async move {
            let _ = wait.await;
        });
        {
            let mut bots = queue.bots.lock().unwrap();
            let pump = bots
                .entry((bot, chat, None))
                .or_insert_with(super::Pump::new);
            pump.active_run = Some(run);
            pump.worker = Some((1, worker));
        }
        assert_eq!(queue.active_run(bot, chat, None), Some(run));
        release.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            loop {
                let finished = queue
                    .bots
                    .lock()
                    .unwrap()
                    .get(&(bot, chat, None))
                    .and_then(|pump| pump.worker.as_ref())
                    .is_some_and(|(_, worker)| worker.is_finished());
                if finished {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the pump task finishes");
        assert_eq!(queue.active_run(bot, chat, None), None);
    }

    #[tokio::test]
    async fn retry_wait_stops_on_the_stop_signal() {
        let (stop_tx, mut stop) = tokio::sync::watch::channel(false);
        let wake = tokio::sync::Notify::new();
        let mut backoff = super::RetryBackoff::new(super::FAST_RETRY_DELAYS_FOR_TEST);
        let stopper = tokio::spawn(async move {
            tokio::task::yield_now().await;
            stop_tx.send_replace(true);
        });
        assert!(!backoff.wait(&mut stop, &wake).await);
        stopper.await.unwrap();
    }

    #[tokio::test]
    async fn a_failed_start_retry_releases_the_drain_gate_before_waiting() {
        let queue = super::RunQueue::new();
        let work = queue.begin_work().expect("a clean queue admits work");
        queue.begin_drain();
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let mut stop = stop_rx;
        let wake = tokio::sync::Notify::new();
        let mut backoff = super::RetryBackoff::new(super::FAST_RETRY_DELAYS_FOR_TEST);
        // Use the longest retry delay so the gate release is observable
        // before the backoff ends.
        for _ in 0..super::FAST_RETRY_DELAYS_FOR_TEST.len() {
            backoff.next_delay();
        }
        let waiting = super::wait_for_start_retry(&mut backoff, &mut stop, &wake, work);
        tokio::pin!(waiting);
        let release = async {
            assert!(
                queue
                    .wait_for_drain(std::time::Duration::from_millis(100))
                    .await,
                "a failed start holds no drain gate while it waits to retry"
            );
            stop_tx.send_replace(true);
        };
        let (retried, ()) = tokio::join!(waiting, release);
        assert!(
            !retried,
            "stop interrupts the retry wait after the gate is released"
        );
    }

    #[tokio::test]
    async fn reseed_first_use_blocks_concurrent_lane_until_released_and_ignores_settled_cards() {
        use neha::id::Id;
        use neha_record::state::{RunStatus, RunView};

        let queue = std::sync::Arc::new(super::RunQueue::new());
        let bot = Id::new();
        let acting = Id::new();
        let live_computer = Id::new();
        let decided_computer = Id::new();
        let expired_computer = Id::new();
        let rule_computer = Id::new();
        let finished_computer = Id::new();

        let make_run = |id: Id, status: RunStatus, approval: Option<Id>| -> RunView {
            serde_json::from_value(serde_json::json!({
                "id": id,
                "chat": Id::new(),
                "bot": bot,
                "acting": acting,
                "command": id,
                "message": Id::new(),
                "seq": "1",
                "status": status,
                "reply": null,
                "usage": null,
                "error": null,
                "approval": approval,
                "vault_request": null,
                "question": null,
                "cwd": null,
                "cwd_writable": false,
                "once_grant": null,
                "steps": [],
                "actions": [],
                "plan": [],
                "subagent": null,
            }))
            .unwrap()
        };
        let make_approval = |approval: Id,
                             run: Id,
                             computer: Id,
                             reason: neha::record::ApprovalReason,
                             decided: Option<bool>,
                             expired: bool| {
            neha_record::state::ApprovalView {
                approval,
                run,
                chat: Id::new(),
                thread: None,
                subagent_title: None,
                bot,
                acting,
                computer,
                transfer_from: None,
                action: Id::new(),
                step: 1,
                index: 0,
                call: "call-1".to_owned(),
                tool: "run_shell".to_owned(),
                arguments: serde_json::json!({}),
                summary: "First use".to_owned(),
                reason,
                ambiguous: false,
                rule: None,
                lasting_scope: None,
                lasting_scope_display: None,
                server: None,
                skill: None,
                script: None,
                script_sha256: None,
                grant_folder: None,
                read_grant_folder: None,
                cwd: None,
                path_style: None,
                ssh_settings: None,
                transfer_from_settings: None,
                ssh_host_key_fingerprint: None,
                mcp_url_plan: None,
                cautions: Vec::new(),
                decided,
                expires_at: None,
                review_reason: None,
                review_context: None,
                review_unavailable: false,
                review_failed: false,
                outgoing_draft: None,
                decided_outgoing_draft: None,
                expired,
                handoff: false,
                seq: neha::seq::Seq::ZERO,
            }
        };

        let mut state = neha_record::state::State::default();
        let mut approvals = Vec::new();
        let live_run = Id::new();
        let live_approval = Id::new();
        state.runs.insert(
            live_run,
            make_run(live_run, RunStatus::Waiting, Some(live_approval)),
        );
        approvals.push(make_approval(
            live_approval,
            live_run,
            live_computer,
            neha::record::ApprovalReason::FirstUseLocal,
            None,
            false,
        ));

        // Decided, expired, non-FirstUseLocal, and terminal-run approvals must NOT seed claims.
        let decided_run = Id::new();
        let decided_approval = Id::new();
        state.runs.insert(
            decided_run,
            make_run(decided_run, RunStatus::Waiting, Some(decided_approval)),
        );
        approvals.push(make_approval(
            decided_approval,
            decided_run,
            decided_computer,
            neha::record::ApprovalReason::FirstUseLocal,
            Some(true),
            false,
        ));

        let expired_run = Id::new();
        let expired_approval = Id::new();
        state.runs.insert(
            expired_run,
            make_run(expired_run, RunStatus::Waiting, Some(expired_approval)),
        );
        approvals.push(make_approval(
            expired_approval,
            expired_run,
            expired_computer,
            neha::record::ApprovalReason::FirstUseLocal,
            None,
            true,
        ));

        let rule_run = Id::new();
        let rule_approval = Id::new();
        state.runs.insert(
            rule_run,
            make_run(rule_run, RunStatus::Waiting, Some(rule_approval)),
        );
        approvals.push(make_approval(
            rule_approval,
            rule_run,
            rule_computer,
            neha::record::ApprovalReason::Rule,
            None,
            false,
        ));

        let finished_run = Id::new();
        let finished_approval = Id::new();
        state.runs.insert(
            finished_run,
            make_run(finished_run, RunStatus::Succeeded, Some(finished_approval)),
        );
        approvals.push(make_approval(
            finished_approval,
            finished_run,
            finished_computer,
            neha::record::ApprovalReason::FirstUseLocal,
            None,
            false,
        ));

        queue.reseed_first_use(&state, &approvals);

        // Non-pending / non-FirstUseLocal keys acquire immediately.
        let shared = neha_record::state::SharedState::from_state(state);
        for computer in [
            decided_computer,
            expired_computer,
            rule_computer,
            finished_computer,
        ] {
            let claim = tokio::time::timeout(
                std::time::Duration::from_millis(100),
                queue.claim_first_use_with_state((bot, acting, computer), Id::new(), &shared),
            )
            .await
            .expect("non-live approvals must not block concurrent lanes");
            drop(claim);
        }

        // The live pending FirstUseLocal claim blocks a concurrent lane until released.
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let waiter = tokio::spawn({
            let queue = std::sync::Arc::clone(&queue);
            let shared = shared.clone();
            async move {
                let _ = entered_tx.send(());
                let _claim = queue
                    .claim_first_use_with_state((bot, acting, live_computer), Id::new(), &shared)
                    .await;
            }
        });
        entered_rx.await.unwrap();
        tokio::task::yield_now().await;
        assert!(
            !waiter.is_finished(),
            "a reseeded pending FirstUseLocal approval must block a second concurrent lane"
        );

        queue.release_first_use((bot, acting, live_computer));
        tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
            .await
            .expect("releasing the reseeded FirstUseLocal approval wakes the concurrent lane")
            .unwrap();
    }

    #[tokio::test]
    async fn retire_bot_reclaims_main_subagent_lanes_and_first_use_claims() {
        use neha::id::Id;

        let queue = std::sync::Arc::new(super::RunQueue::new());
        let bot = Id::new();
        let other_bot = Id::new();
        let subagent = Id::new();
        let acting = Id::new();
        let computer = Id::new();

        let chat = Id::new();
        {
            let mut bots = queue.bots.lock().unwrap();
            let mut pump = super::Pump::new();
            pump.worker = Some((1, tokio::spawn(std::future::pending::<()>())));
            bots.insert((bot, chat, None), pump);
            bots.insert((other_bot, Id::new(), None), super::Pump::new());
        }
        {
            let mut subagents = queue.subagents.lock().unwrap();
            let mut pump = super::Pump::new();
            pump.worker = Some((2, tokio::spawn(std::future::pending::<()>())));
            subagents.insert((bot, subagent), pump);
        }
        let claim = queue
            .claim_first_use((bot, acting, computer), Id::new())
            .await;
        claim.keep();

        let waiter = tokio::spawn({
            let queue = std::sync::Arc::clone(&queue);
            async move {
                let _next = queue
                    .claim_first_use((bot, acting, computer), Id::new())
                    .await;
            }
        });
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());

        assert_eq!(queue.bot_lanes_for_test(), 2);
        assert_eq!(queue.subagents.lock().unwrap().len(), 1);
        queue.retire_bot(bot).await;
        assert_eq!(
            queue.bot_lanes_for_test(),
            1,
            "retire_bot must remove the deleted bot's main lane while keeping siblings"
        );
        assert_eq!(
            queue.subagents.lock().unwrap().len(),
            0,
            "retire_bot must remove the deleted bot's subagent lanes"
        );
        tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
            .await
            .expect("retire_bot releases the deleted bot's first-use claims")
            .unwrap();
    }
}

#[cfg(test)]
mod delivery_guard_tests {
    use super::*;

    /// A minimal Run row for the delivery guard.
    fn view(run: Id, subagent: Option<Id>, status: RunStatus) -> RunView {
        serde_json::from_value(serde_json::json!({
            "id": run,
            "chat": Id::new(),
            "bot": Id::new(),
            "acting": Id::new(),
            "command": run,
            "message": Id::new(),
            "seq": "1",
            "status": status,
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
            "subagent": subagent,
        }))
        .unwrap()
    }

    #[test]
    fn a_working_main_run_suppresses_its_thread_delivery() {
        let bot = Id::new();
        let child = view(Id::new(), Some(Id::new()), RunStatus::Succeeded);
        let mut working = view(Id::new(), None, RunStatus::Running);
        working.bot = bot;
        working.chat = child.chat;
        working.acting = child.acting;
        let mut state = neha_record::state::State::default();
        state.runs.insert(child.id, child.clone());
        state.runs.insert(working.id, working.clone());
        assert!(
            !delivery_needed(&state, bot, &child, &[working.id], &[]),
            "a working main Run consumes the result at its next step"
        );

        // A delivery Run already queued for the same scope suppresses a second
        // one even when no main Run works it.
        let mut queued = view(Id::new(), None, RunStatus::Queued);
        queued.bot = bot;
        queued.chat = child.chat;
        queued.acting = child.acting;
        queued.origin = RunOrigin::SubagentDelivery;
        state.runs.insert(queued.id, queued.clone());
        assert!(
            !delivery_needed(&state, bot, &child, &[queued.id], &[]),
            "one queued delivery Run owns the scope"
        );

        // A queued User Run reads it when it starts: no second lane is needed.
        let mut user = view(Id::new(), None, RunStatus::Queued);
        user.bot = bot;
        user.chat = child.chat;
        user.acting = child.acting;
        state.runs.insert(user.id, user.clone());
        state.runs.remove(&queued.id);
        assert!(!delivery_needed(&state, bot, &child, &[user.id], &[]));
        user.status = RunStatus::Cancelled;
        state.runs.insert(user.id, user.clone());
        assert!(
            delivery_needed(&state, bot, &child, &[user.id], &[]),
            "a cancelled queued Run must not starve the fallback delivery"
        );
    }

    #[test]
    fn active_sibling_batch_check_matches_running_or_queued_and_excludes_waiting() {
        let bot = Id::new();
        let mut finished = view(Id::new(), Some(Id::new()), RunStatus::Succeeded);
        finished.bot = bot;
        let chat = finished.chat;
        let acting = finished.acting;

        let mut state = neha_record::state::State::default();
        state.runs.insert(finished.id, finished.clone());

        // Solo finished subagent never waits.
        assert!(!state_should_wait_for_delivery_batch(
            &state, bot, &finished
        ));

        // A sibling blocked on human Approval/Question (`Waiting`) must not trigger the batch wait.
        let mut waiting_sibling = view(Id::new(), Some(Id::new()), RunStatus::Waiting);
        waiting_sibling.bot = bot;
        waiting_sibling.chat = chat;
        waiting_sibling.acting = acting;
        state.runs.insert(waiting_sibling.id, waiting_sibling);
        assert!(!state_should_wait_for_delivery_batch(
            &state, bot, &finished
        ));

        // A sibling in a different Chat must not trigger the batch wait.
        let mut other_chat_sibling = view(Id::new(), Some(Id::new()), RunStatus::Running);
        other_chat_sibling.bot = bot;
        other_chat_sibling.acting = acting;
        state.runs.insert(other_chat_sibling.id, other_chat_sibling);
        assert!(!state_should_wait_for_delivery_batch(
            &state, bot, &finished
        ));

        // A `Running` sibling in the same `(bot, chat, acting, thread)` triggers the batch window.
        let mut running_sibling = view(Id::new(), Some(Id::new()), RunStatus::Running);
        running_sibling.bot = bot;
        running_sibling.chat = chat;
        running_sibling.acting = acting;
        state
            .runs
            .insert(running_sibling.id, running_sibling.clone());
        assert!(state_should_wait_for_delivery_batch(&state, bot, &finished));

        // If a parent or delivery Run is already active in this scope, no wait is needed.
        let mut active_parent = view(Id::new(), None, RunStatus::Queued);
        active_parent.bot = bot;
        active_parent.chat = chat;
        active_parent.acting = acting;
        state.runs.insert(active_parent.id, active_parent.clone());
        assert!(!state_should_wait_for_delivery_batch(
            &state, bot, &finished
        ));
        state.runs.remove(&active_parent.id);

        // Once that sibling turns `Queued`, it still counts; once `Succeeded`, the wait ends.
        running_sibling.status = RunStatus::Queued;
        state
            .runs
            .insert(running_sibling.id, running_sibling.clone());
        assert!(state_should_wait_for_delivery_batch(&state, bot, &finished));

        running_sibling.status = RunStatus::Succeeded;
        state.runs.insert(running_sibling.id, running_sibling);
        assert!(!state_should_wait_for_delivery_batch(
            &state, bot, &finished
        ));
    }

    #[test]
    fn excluded_runs_do_not_suppress_ordinary_delivery_on_mixed_thread() {
        let bot = Id::new();
        let child = view(Id::new(), Some(Id::new()), RunStatus::Succeeded);
        let mut claim_working = view(Id::new(), None, RunStatus::Running);
        claim_working.bot = bot;
        claim_working.chat = child.chat;
        claim_working.acting = child.acting;
        claim_working.origin = RunOrigin::BoardTask;

        let mut claim_delivery = view(Id::new(), None, RunStatus::Queued);
        claim_delivery.bot = bot;
        claim_delivery.chat = child.chat;
        claim_delivery.acting = child.acting;
        claim_delivery.origin = RunOrigin::SubagentDelivery;

        let mut ordinary_working = view(Id::new(), None, RunStatus::Running);
        ordinary_working.bot = bot;
        ordinary_working.chat = child.chat;
        ordinary_working.acting = child.acting;
        ordinary_working.origin = RunOrigin::User;

        let mut state = neha_record::state::State::default();
        state.runs.insert(child.id, child.clone());
        state.runs.insert(claim_working.id, claim_working.clone());
        state.runs.insert(claim_delivery.id, claim_delivery.clone());
        state
            .runs
            .insert(ordinary_working.id, ordinary_working.clone());

        let excluded = [claim_working.id, claim_delivery.id];
        assert!(
            delivery_needed(
                &state,
                bot,
                &child,
                &[claim_working.id, claim_delivery.id],
                &excluded,
            ),
            "active claim-lane Runs excluded by delivery_decision must not suppress an ordinary child"
        );
        assert!(
            !delivery_needed(
                &state,
                bot,
                &child,
                &[claim_working.id, ordinary_working.id],
                &excluded,
            ),
            "a non-excluded ordinary working Run in the same Thread still suppresses duplicate delivery"
        );
    }

    #[test]
    fn queued_process_event_defers_behind_waiting_process_event_without_blocking_user_runs() {
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let computer = Id::new();

        let mut waiting = view(Id::new(), None, RunStatus::Waiting);
        waiting.bot = bot;
        waiting.chat = chat;
        waiting.acting = acting;
        waiting.computer = Some(computer);
        waiting.origin = RunOrigin::ProcessEvent;
        waiting.seq = neha::seq::Seq::from_i64(1).unwrap();

        let mut queued_wake = view(Id::new(), None, RunStatus::Queued);
        queued_wake.bot = bot;
        queued_wake.chat = chat;
        queued_wake.acting = acting;
        queued_wake.computer = Some(computer);
        queued_wake.origin = RunOrigin::ProcessEvent;
        queued_wake.seq = neha::seq::Seq::from_i64(2).unwrap();

        let mut state = neha_record::state::State::default();
        state.runs.insert(waiting.id, waiting.clone());
        state.runs.insert(queued_wake.id, queued_wake.clone());

        let lane_runs = neha_record::store::read::LaneRuns {
            queued: Some(queued_wake.id),
            active_run: Some(waiting.id),
        };
        let links = super::tests::FakeLinks::new();

        // While a ProcessEvent Run is Waiting in the same lane, a queued
        // ProcessEvent wake stays deferred so two wakes do not race.
        assert!(
            super::next_queued(&state, bot, &links, Lane::Main(chat, None), &lane_runs).is_none(),
            "queued ProcessEvent must wait for Waiting ProcessEvent in the same container"
        );

        // A User Run queued behind it is NOT blocked by the Waiting ProcessEvent.
        let mut user_run = view(Id::new(), None, RunStatus::Queued);
        user_run.bot = bot;
        user_run.chat = chat;
        user_run.acting = acting;
        user_run.computer = Some(computer);
        user_run.origin = RunOrigin::User;
        user_run.seq = neha::seq::Seq::from_i64(3).unwrap();
        state.runs.insert(user_run.id, user_run.clone());

        let chosen = super::next_queued(&state, bot, &links, Lane::Main(chat, None), &lane_runs)
            .expect("User Run must still start ahead of deferred ProcessEvent");
        assert_eq!(chosen.id, user_run.id);

        // Once the waiting ProcessEvent finishes, the deferred wake can start.
        state.runs.get_mut(&waiting.id).unwrap().status = RunStatus::Succeeded;
        let unblocked = super::next_queued(&state, bot, &links, Lane::Main(chat, None), &lane_runs)
            .expect("deferred ProcessEvent starts once waiting ProcessEvent settles");
        assert_eq!(unblocked.id, queued_wake.id);
    }

    #[test]
    fn watch_wake_is_superseded_by_newer_ended_wake_for_same_session() {
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();

        let mut watch = view(Id::new(), None, RunStatus::Queued);
        watch.bot = bot;
        watch.chat = chat;
        watch.acting = acting;
        watch.origin = RunOrigin::ProcessEvent;
        watch.seq = neha::seq::Seq::from_i64(10).unwrap();
        watch.input = Some(
            "[background process bg-1]\nA background process you started has gone quiet.\n"
                .to_owned(),
        );

        let mut ended = view(Id::new(), None, RunStatus::Queued);
        ended.bot = bot;
        ended.chat = chat;
        ended.acting = acting;
        ended.origin = RunOrigin::ProcessEvent;
        ended.seq = neha::seq::Seq::from_i64(11).unwrap();
        ended.input = Some(
            "[background process bg-1]\nA background process you started has ended.\n".to_owned(),
        );

        let mut other_session = view(Id::new(), None, RunStatus::Queued);
        other_session.bot = bot;
        other_session.chat = chat;
        other_session.acting = acting;
        other_session.origin = RunOrigin::ProcessEvent;
        other_session.seq = neha::seq::Seq::from_i64(12).unwrap();
        other_session.input = Some(
            "[background process bg-2]\nA background process you started has gone quiet.\n"
                .to_owned(),
        );

        let mut state = neha_record::state::State::default();
        state.runs.insert(watch.id, watch.clone());
        state.runs.insert(ended.id, ended.clone());
        state.runs.insert(other_session.id, other_session.clone());

        // Check header parsing and matching invariants directly.
        assert_eq!(
            crate::run::process_wake::wake_session_id(watch.input.as_deref()),
            Some("bg-1")
        );
        assert!(crate::run::process_wake::is_watch_wake_input(
            watch.input.as_deref()
        ));
        assert!(!crate::run::process_wake::is_watch_wake_input(
            ended.input.as_deref()
        ));
        assert!(!super::waiting_process_event_in_container(&state, &watch));
        assert!(super::watch_superseded_in_state(&state, &watch, "bg-1"));
        assert!(!super::watch_superseded_in_state(&state, &ended, "bg-1"));
        assert!(!super::watch_superseded_in_state(
            &state,
            &other_session,
            "bg-2"
        ));
    }

    #[tokio::test]
    async fn active_run_for_thread_matches_mid_run_backfilled_automation_lane() {
        let queue = RunQueue::new();
        let bot = Id::new();
        let group = Id::new();
        let thread = Id::new();
        let sibling_thread = Id::new();
        let automation_run = Id::new();

        // Simulate a live Group Automation Run that started on `(bot, group, None)`
        // and later backfilled `state.runs[&automation_run].thread_id = Some(thread)`.
        let live_worker = tokio::spawn(std::future::pending::<()>());
        {
            let mut bots = queue.bots.lock().expect("run queue lock");
            bots.insert(
                (bot, group, None),
                Pump {
                    wake: Arc::new(Notify::new()),
                    worker: Some((1, live_worker)),
                    wake_pending: false,
                    active_run: Some(automation_run),
                },
            );
        }

        let mut run = view(automation_run, None, RunStatus::Running);
        run.bot = bot;
        run.chat = group;
        run.thread_id = Some(thread);
        run.origin = RunOrigin::Automation;
        let mut state = neha_record::state::State::default();
        state.runs.insert(automation_run, run);

        assert_eq!(
            queue.active_run_for_thread(&state, bot, group, Some(thread)),
            Some(automation_run),
            "mid-run backfilled Automation Run is recognized in its new Thread"
        );
        assert_eq!(
            queue.active_run_for_thread(&state, bot, group, Some(sibling_thread)),
            None,
            "sibling Threads remain unblocked"
        );
        assert_eq!(
            queue.active_run_for_thread(&state, bot, group, None),
            Some(automation_run)
        );

        queue.shutdown().await;
    }
}

#[cfg(test)]
mod background_compaction_tests {
    use super::*;
    use crate::run::queue::tests::FakeLinks;
    use neha_record::clock::ManualClock;

    #[tokio::test]
    async fn background_compaction_is_single_flight_per_lane_and_capped_across_lanes() {
        let queue = Arc::new(RunQueue::new());
        let (bot, chat) = (Id::new(), Id::new());
        let first = queue
            .begin_background_compaction(bot, chat, None)
            .expect("a free Space slot");
        assert!(
            queue.begin_background_compaction(bot, chat, None).is_none(),
            "one background task per lane"
        );
        let second_lane = (Id::new(), Id::new());
        let second = queue
            .begin_background_compaction(second_lane.0, second_lane.1, None)
            .expect("a second Space slot");
        assert!(
            queue
                .begin_background_compaction(Id::new(), Id::new(), None)
                .is_none(),
            "two background compactions per Space at most"
        );
        first.succeed();
        let third_lane = (Id::new(), Id::new());
        let third = queue
            .begin_background_compaction(third_lane.0, third_lane.1, None)
            .expect("a settled task frees its permit");
        second.skip();
        third.skip();
        queue.shutdown().await;
    }

    #[tokio::test]
    async fn a_staged_commit_blocks_the_lane_until_flushed() {
        let queue = Arc::new(RunQueue::new());
        let (bot, chat, acting) = (Id::new(), Id::new(), Id::new());
        queue.store_pending_background_compaction(
            bot,
            chat,
            None,
            PreparedCompaction {
                chat,
                thread: None,
                bot,
                acting,
                up_to_seq: Seq::from_i64(9).expect("a cursor"),
                summary: "staged".to_owned(),
            },
        );
        assert!(
            queue.begin_background_compaction(bot, chat, None).is_none(),
            "a staged summary is one lane's single flight"
        );
        queue.shutdown().await;
    }

    #[tokio::test]
    async fn background_compaction_failure_backs_off_only_its_own_lane() {
        let clock = Arc::new(ManualClock::default());
        let queue = Arc::new(RunQueue::with_clock(clock.clone()));
        let (bot, chat) = (Id::new(), Id::new());
        let cut = Seq::from_i64(11).expect("a cursor");
        let guard = queue
            .begin_background_compaction(bot, chat, None)
            .expect("a free Space slot");
        guard.fail(Some(cut));
        assert_eq!(
            queue.last_failed_background_up_to(bot, chat, None),
            Some(cut)
        );
        assert!(
            queue.begin_background_compaction(bot, chat, None).is_none(),
            "the lane waits out its backoff"
        );
        assert!(
            queue
                .begin_background_compaction(bot, Id::new(), None)
                .is_some(),
            "another lane stays eligible"
        );
        clock.advance(Duration::from_secs(59));
        assert!(
            queue.begin_background_compaction(bot, chat, None).is_none(),
            "the first backoff is 60 seconds"
        );
        clock.advance(Duration::from_secs(1));
        assert!(
            queue.begin_background_compaction(bot, chat, None).is_some(),
            "the lane is eligible again once its backoff expires"
        );
        queue.shutdown().await;
    }

    #[tokio::test]
    async fn dropping_an_unsettled_slot_fails_the_lane_instead_of_wedging_it() {
        let queue = Arc::new(RunQueue::new());
        let (bot, chat) = (Id::new(), Id::new());
        let guard = queue
            .begin_background_compaction(bot, chat, None)
            .expect("a free Space slot");
        drop(guard);
        assert_eq!(queue.last_failed_background_up_to(bot, chat, None), None);
        assert!(
            queue.begin_background_compaction(bot, chat, None).is_none(),
            "a dropped slot still releases its permit and backs the lane off"
        );
        queue.shutdown().await;
    }

    #[tokio::test]
    async fn stop_and_shutdown_abort_and_join_background_tasks() {
        let ended = Arc::new(AtomicBool::new(false));
        struct EndGuard(Arc<AtomicBool>);
        impl Drop for EndGuard {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let queue = Arc::new(RunQueue::new());
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let guard = EndGuard(Arc::clone(&ended));
        let handle = tokio::spawn(async move {
            let _guard = guard;
            let _ = started_tx.send(());
            std::future::pending::<()>().await;
        });
        queue.track_background_task(handle);
        started_rx.await.expect("the background task started");
        queue.stop();
        queue.shutdown().await;
        assert!(
            ended.load(Ordering::SeqCst),
            "shutdown aborts and joins the background task"
        );
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn join_pumps_for_test_aborts_background_tasks() {
        let ended = Arc::new(AtomicBool::new(false));
        struct EndGuard(Arc<AtomicBool>);
        impl Drop for EndGuard {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let queue = Arc::new(RunQueue::new());
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let guard = EndGuard(Arc::clone(&ended));
        let handle = tokio::spawn(async move {
            let _guard = guard;
            let _ = started_tx.send(());
            std::future::pending::<()>().await;
        });
        queue.track_background_task(handle);
        started_rx.await.expect("the background task started");
        queue.join_pumps_for_test().await;
        assert!(
            ended.load(Ordering::SeqCst),
            "the fatal-path join aborts and joins background tasks too"
        );
    }

    #[tokio::test]
    async fn expired_background_lane_entries_are_pruned_instead_of_leaking() {
        let clock = Arc::new(ManualClock::default());
        let queue = Arc::new(RunQueue::with_clock(clock.clone()));
        let (bot, old_chat, fresh_chat) = (Id::new(), Id::new(), Id::new());
        let guard = queue
            .begin_background_compaction(bot, old_chat, None)
            .expect("slot");
        guard.fail(Some(Seq::from_i64(10).unwrap()));
        assert_eq!(
            queue.bg_compactions.lanes.lock().expect("lanes lock").len(),
            1
        );

        // Once the backoff plus stale TTL pass, a later compaction prunes the
        // dead lane entry.
        clock.advance(Duration::from_secs(60) + BG_COMPACTION_STALE_TTL);
        let fresh = queue
            .begin_background_compaction(bot, fresh_chat, None)
            .expect("fresh slot");
        assert!(
            !queue
                .bg_compactions
                .lanes
                .lock()
                .expect("lanes lock")
                .contains_key(&(bot, old_chat, None)),
            "expired lane entry was pruned"
        );
        fresh.succeed();
        assert!(
            queue
                .bg_compactions
                .lanes
                .lock()
                .expect("lanes lock")
                .is_empty(),
            "settled idle lane entry was removed"
        );
        queue.shutdown().await;
    }
    #[test]
    fn offline_automation_lane_does_not_hide_a_later_user_lane() {
        let bot = Id::new();
        let acting = Id::new();
        let computer = Id::new();
        let automation_lane: (Id, Option<Id>) = (Id::new(), None);
        let user_lane: (Id, Option<Id>) = (Id::new(), None);
        let mut state = neha_record::state::State::default();
        state.computers.insert(
            computer,
            serde_json::from_value(serde_json::json!({
                "id": computer, "owner": acting, "kind": "local", "online": false,
                "workspace": "workspaces/local", "name": "Laptop",
                "sharing": "exclusive", "space": false,
            }))
            .unwrap(),
        );
        let automation = queued_or_running_run(
            bot,
            automation_lane.0,
            acting,
            10,
            RunStatus::Queued,
            RunOrigin::Automation,
            computer,
        );
        let user = queued_or_running_run(
            bot,
            user_lane.0,
            acting,
            20,
            RunStatus::Queued,
            RunOrigin::User,
            computer,
        );
        state.runs.insert(automation.id, automation);
        state.runs.insert(user.id, user);
        let links = FakeLinks::new();
        let candidates = state
            .runs
            .values()
            .map(|run| (run.id, (run.chat, run.thread_id)));
        let lanes = collect_main_wake_lanes(&state, &links, bot, None, candidates, &|_| false);
        assert!(
            lanes.confirmed.iter().all(|(_, lane)| *lane == user_lane),
            "the offline Automation lane must not consume a wake slot"
        );
        assert_eq!(
            selected_main_wake_lanes(lanes, 1),
            vec![user_lane],
            "the runnable User lane wakes even though it has a later seq"
        );
    }

    #[test]
    fn delayed_process_event_lane_does_not_starve_a_later_user_lane() {
        let bot = Id::new();
        let acting = Id::new();
        let computer = Id::new();
        let process_lane: (Id, Option<Id>) = (Id::new(), None);
        let user_lane: (Id, Option<Id>) = (Id::new(), None);
        let mut state = neha_record::state::State::default();
        let waiting = queued_or_running_run(
            bot,
            process_lane.0,
            acting,
            5,
            RunStatus::Waiting,
            RunOrigin::ProcessEvent,
            computer,
        );
        let deferred = queued_or_running_run(
            bot,
            process_lane.0,
            acting,
            10,
            RunStatus::Queued,
            RunOrigin::ProcessEvent,
            computer,
        );
        let user = queued_or_running_run(
            bot,
            user_lane.0,
            acting,
            20,
            RunStatus::Queued,
            RunOrigin::User,
            computer,
        );
        state.runs.insert(waiting.id, waiting);
        state.runs.insert(deferred.id, deferred);
        state.runs.insert(user.id, user);
        let links = FakeLinks::new();
        let candidates = state
            .runs
            .values()
            .map(|run| (run.id, (run.chat, run.thread_id)));
        let lanes = collect_main_wake_lanes(&state, &links, bot, None, candidates, &|_| false);
        assert_eq!(
            selected_main_wake_lanes(lanes, 1),
            vec![user_lane],
            "a deferred ProcessEvent lane must not starve a runnable User lane"
        );
    }

    #[test]
    fn waiting_runs_do_not_take_a_projection_wake_slot() {
        let bot = Id::new();
        let acting = Id::new();
        let computer = Id::new();
        let waiting_lane: (Id, Option<Id>) = (Id::new(), None);
        let user_lane: (Id, Option<Id>) = (Id::new(), None);
        let mut state = neha_record::state::State::default();
        let waiting = queued_or_running_run(
            bot,
            waiting_lane.0,
            acting,
            10,
            RunStatus::Waiting,
            RunOrigin::User,
            computer,
        );
        let user = queued_or_running_run(
            bot,
            user_lane.0,
            acting,
            20,
            RunStatus::Queued,
            RunOrigin::User,
            computer,
        );
        state.runs.insert(waiting.id, waiting.clone());
        state.runs.insert(user.id, user.clone());
        let links = FakeLinks::new();
        let lanes = collect_main_wake_lanes(
            &state,
            &links,
            bot,
            None,
            [(waiting.id, waiting_lane), (user.id, user_lane)],
            &|_| false,
        );
        assert_eq!(
            selected_main_wake_lanes(lanes, 1),
            vec![user_lane],
            "a Waiting Run must not consume the projection wake slot"
        );
    }

    #[test]
    fn confirmed_queued_lane_wins_the_slot_over_an_earlier_parked_running_lane() {
        let bot = Id::new();
        let acting = Id::new();
        let computer = Id::new();
        let parked_lane: (Id, Option<Id>) = (Id::new(), None);
        let queued_lane: (Id, Option<Id>) = (Id::new(), None);
        let mut state = neha_record::state::State::default();
        let parked = queued_or_running_run(
            bot,
            parked_lane.0,
            acting,
            10,
            RunStatus::Running,
            RunOrigin::User,
            computer,
        );
        let queued = queued_or_running_run(
            bot,
            queued_lane.0,
            acting,
            20,
            RunStatus::Queued,
            RunOrigin::User,
            computer,
        );
        state.runs.insert(parked.id, parked);
        state.runs.insert(queued.id, queued);
        let links = FakeLinks::new();
        let candidates = state
            .runs
            .values()
            .map(|run| (run.id, (run.chat, run.thread_id)));
        let lanes = collect_main_wake_lanes(&state, &links, bot, None, candidates, &|_| false);
        assert_eq!(
            selected_main_wake_lanes(lanes, 1),
            vec![queued_lane],
            "an unconfirmed parked Running lane must not crowd a startable queued lane"
        );
    }

    #[test]
    fn parked_running_lane_with_unready_computer_is_skipped_in_favor_of_ready_parked_lane() {
        let bot = Id::new();
        let acting = Id::new();
        let resetting_computer = Id::new();
        let offline_local = Id::new();
        let online_local = Id::new();
        let resetting_lane: (Id, Option<Id>) = (Id::new(), None);
        let offline_auto_lane: (Id, Option<Id>) = (Id::new(), None);
        let ready_lane: (Id, Option<Id>) = (Id::new(), None);
        let mut state = neha_record::state::State::default();
        for (computer, online) in [
            (resetting_computer, true),
            (offline_local, false),
            (online_local, true),
        ] {
            state.computers.insert(
                computer,
                serde_json::from_value(serde_json::json!({
                    "id": computer, "owner": acting, "kind": "local", "online": online,
                    "workspace": "workspaces/local", "name": "Laptop",
                    "sharing": "exclusive", "space": false,
                }))
                .unwrap(),
            );
        }
        let resetting_run = queued_or_running_run(
            bot,
            resetting_lane.0,
            acting,
            10,
            RunStatus::Running,
            RunOrigin::User,
            resetting_computer,
        );
        let offline_auto = queued_or_running_run(
            bot,
            offline_auto_lane.0,
            acting,
            15,
            RunStatus::Running,
            RunOrigin::Automation,
            offline_local,
        );
        let ready_run = queued_or_running_run(
            bot,
            ready_lane.0,
            acting,
            20,
            RunStatus::Running,
            RunOrigin::User,
            online_local,
        );
        let all_ids = [resetting_run.id, offline_auto.id, ready_run.id];
        state.runs.insert(resetting_run.id, resetting_run);
        state.runs.insert(offline_auto.id, offline_auto);
        state.runs.insert(ready_run.id, ready_run);
        let links = FakeLinks::new();
        links.connect(resetting_computer);
        links.connect(online_local);
        links.set_resetting(resetting_computer, true);
        let candidates = state
            .runs
            .values()
            .map(|run| (run.id, (run.chat, run.thread_id)));
        let lanes = collect_main_wake_lanes(&state, &links, bot, None, candidates, &|_| false);
        for id in all_ids {
            assert!(
                lanes.parked_runs.contains(&id),
                "parked_runs keeps every parked Running run for activity stamping"
            );
        }
        assert_eq!(
            lanes
                .parked
                .iter()
                .map(|(_, lane)| *lane)
                .collect::<Vec<_>>(),
            vec![ready_lane],
            "resetting and offline-Automation parked lanes are excluded from wake candidates"
        );
        assert_eq!(selected_main_wake_lanes(lanes, 1), vec![ready_lane]);
    }

    #[test]
    fn selected_main_wake_lanes_wakes_trailing_parked_lanes_when_slot_open_while_confirmed_still_wins()
     {
        let bot = Id::new();
        let acting = Id::new();
        let computer = Id::new();
        let first_parked: (Id, Option<Id>) = (Id::new(), None);
        let second_parked: (Id, Option<Id>) = (Id::new(), None);
        let confirmed_lane: (Id, Option<Id>) = (Id::new(), None);
        let mut state = neha_record::state::State::default();
        let parked_a = queued_or_running_run(
            bot,
            first_parked.0,
            acting,
            10,
            RunStatus::Running,
            RunOrigin::User,
            computer,
        );
        let parked_b = queued_or_running_run(
            bot,
            second_parked.0,
            acting,
            20,
            RunStatus::Running,
            RunOrigin::User,
            computer,
        );
        let queued = queued_or_running_run(
            bot,
            confirmed_lane.0,
            acting,
            30,
            RunStatus::Queued,
            RunOrigin::User,
            computer,
        );
        state.runs.insert(parked_a.id, parked_a);
        state.runs.insert(parked_b.id, parked_b);
        state.runs.insert(queued.id, queued);
        let links = FakeLinks::new();
        let collect = || {
            let candidates = state
                .runs
                .values()
                .map(|run| (run.id, (run.chat, run.thread_id)));
            collect_main_wake_lanes(&state, &links, bot, None, candidates, &|_| false)
        };
        assert_eq!(
            selected_main_wake_lanes(collect(), 0),
            Vec::<(Id, Option<Id>)>::new(),
            "zero free slots wake no lanes"
        );
        assert_eq!(
            selected_main_wake_lanes(collect(), 1),
            vec![confirmed_lane],
            "confirmed queued lanes still win when they fill all available slots"
        );
        assert_eq!(
            selected_main_wake_lanes(collect(), 2),
            vec![confirmed_lane, first_parked, second_parked],
            "when slots remain after confirmed lanes, every parked lane wakes so an SQL-unready head cannot starve a ready lane behind it"
        );
    }

    fn queued_or_running_run(
        bot: Id,
        chat: Id,
        acting: Id,
        seq: i64,
        status: RunStatus,
        origin: RunOrigin,
        computer: Id,
    ) -> neha_record::state::RunView {
        let mut run: neha_record::state::RunView = serde_json::from_value(serde_json::json!({
            "id": Id::new(),
            "chat": chat,
            "bot": bot,
            "acting": acting,
            "command": Id::new(),
            "message": Id::new(),
            "seq": seq.to_string(),
            "status": status,
            "origin": origin,
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
            "subagent": null,
        }))
        .unwrap();
        run.computer = Some(computer);
        run
    }

    #[test]
    fn main_wake_lanes_order_by_earliest_seq_not_uuid() {
        let large_uuid: Id = "01900000-0000-7000-8000-0000000000ff".parse().unwrap();
        let small_uuid: Id = "01900000-0000-7000-8000-000000000001".parse().unwrap();
        assert!(large_uuid > small_uuid);
        let mut later_gap = Id::new();
        while later_gap <= large_uuid {
            later_gap = Id::new();
        }
        let ordered = lanes_by_earliest_seq([
            // The larger UUID lane submitted first, and also has a later run.
            ((large_uuid, None), neha::seq::Seq::from_i64(10).unwrap()),
            ((large_uuid, None), neha::seq::Seq::from_i64(30).unwrap()),
            // The smaller UUID lane submitted later.
            ((small_uuid, None), neha::seq::Seq::from_i64(20).unwrap()),
            (
                (later_gap, Some(large_uuid)),
                neha::seq::Seq::from_i64(25).unwrap(),
            ),
        ]);
        let ordered_lanes: Vec<(Id, Option<Id>)> =
            ordered.into_iter().map(|(_, lane)| lane).collect();
        assert_eq!(
            ordered_lanes,
            vec![
                (large_uuid, None),
                (small_uuid, None),
                (later_gap, Some(large_uuid))
            ],
            "seq order wins over UUID order, ties and duplicates fold to the earliest run"
        );
    }
}
