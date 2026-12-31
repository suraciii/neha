//! The background manager that drives one worker-backed Space.
//!
//! A single loop ticks every Computer twice a second and on demand: it starts,
//! stops, drains, and settles Workers, following the decisions
//! [`WorkerRuntime`] records and [`ManagerState`] tracks. The Worker state
//! machine itself stays in `workers.rs`; this module is the driver that acts
//! on it, and it runs at the app tier because it coordinates the Space's
//! state, screens, runs, and billing.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use neha::clock::{Clock, ClockExt as _, ClockInterval};
use neha::diagnostics::scrub_error;
use neha::id::Id;
use neha_supervisor_client::{CapacityPressure, StartOutcome, StartPriority};

use crate::server::SpaceServer;
use neha_record::state::RunStatus;

use crate::workers::{
    CreateOutcome, DrainCode, ERROR_BACKOFF_MAX, START_RETRY_BACKOFF, StartError,
    WARN_REPEAT_INTERVAL, WorkerConfig, WorkerPhase, WorkerRuntime, compute_drain_reason,
    computer_active, workspace_path,
};

pub(crate) mod archive;

/// The interactive idle window under `high` capacity pressure.
const HIGH_IDLE: Duration = Duration::from_secs(60);
/// The interactive idle window under `full` capacity pressure.
const FULL_IDLE: Duration = Duration::from_secs(15);
/// The manual Wake hold under `high` capacity pressure.
const HIGH_WAKE_HOLD: Duration = Duration::from_secs(60);
/// The manual Wake hold under `full` capacity pressure.
const FULL_WAKE_HOLD: Duration = Duration::ZERO;
const QUEUE_POLL_JITTER_MAX_MS: u64 = 300;
const PRESSURE_POLL_JITTER_MAX_MS: u64 = 1000;
const IDLE_GRACE_JITTER_MAX_MS: u64 = 3000;

/// A deterministic 64-bit hash of one string, used only to spread jitter.
fn hash_seed(seed: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in seed.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// A deterministic 0..=`max_ms` jitter derived from `seed`.
///
/// Controlled by [`WorkerConfig::jitter_enabled`]: test configurations keep
/// jitter disabled so manager timing assertions stay exact, while production
/// spreads Computers apart so a pressure pass cannot stop several Workers at
/// the same instant.
fn deterministic_jitter(enabled: bool, seed: &str, max_ms: u64) -> Duration {
    if !enabled {
        return Duration::ZERO;
    }
    Duration::from_millis(hash_seed(seed) % (max_ms.saturating_add(1)))
}

/// The jitter added after one queued Worker's Supervisor retry window.
fn queue_poll_jitter(computer: Id, jitter_enabled: bool) -> Duration {
    deterministic_jitter(
        jitter_enabled,
        &computer.to_string(),
        QUEUE_POLL_JITTER_MAX_MS,
    )
}

/// The per-Computer grace added to pressure-driven idle thresholds.
fn idle_grace(computer: Id, jitter_enabled: bool) -> Duration {
    deterministic_jitter(
        jitter_enabled,
        &format!("idle-{computer}"),
        IDLE_GRACE_JITTER_MAX_MS,
    )
}

/// How often the manager polls capacity for this Space.
fn pressure_poll_interval(server: &SpaceServer, config: &WorkerConfig) -> Duration {
    config
        .pressure_poll_interval
        .saturating_add(deterministic_jitter(
            config.jitter_enabled,
            &server.space_id,
            PRESSURE_POLL_JITTER_MAX_MS,
        ))
}

/// The idle windows one Computer uses under the current capacity pressure.
///
/// Normal pressure keeps the configured windows. High and full tighten them
/// (never loosening a shorter configured window) and add the per-Computer
/// grace jitter so pressured Spaces do not release their Workers in lockstep.
fn effective_idle_windows(
    idle: Duration,
    watcher_idle: Duration,
    pressure: CapacityPressure,
    computer: Id,
    jitter_enabled: bool,
) -> (Duration, Duration) {
    pressured_idle_windows(
        idle,
        watcher_idle,
        pressure,
        idle_grace(computer, jitter_enabled),
    )
}

/// The pressured idle windows with an explicit grace, so the "never widen a
/// short configured window" rule is testable without production jitter.
fn pressured_idle_windows(
    idle: Duration,
    watcher_idle: Duration,
    pressure: CapacityPressure,
    grace: Duration,
) -> (Duration, Duration) {
    match pressure {
        CapacityPressure::Normal => (idle, watcher_idle),
        CapacityPressure::High => (
            idle.min(HIGH_IDLE.saturating_add(grace)),
            watcher_idle.min(grace),
        ),
        CapacityPressure::Full => (
            idle.min(FULL_IDLE.saturating_add(grace)),
            watcher_idle.min(grace),
        ),
    }
}

/// How capacity pressure shortens a manual Wake's hold.
///
/// Normal pressure keeps the natural ten-minute hold (`None`); high releases
/// it after a minute and full releases it immediately. Only the manager
/// applies this to an online, awake, hot-idle Worker it chose to reclaim in
/// this pass, when no interactive work or screen viewer protects the hold.
fn pressure_hold_limit(pressure: CapacityPressure) -> Option<Duration> {
    match pressure {
        CapacityPressure::Normal => None,
        CapacityPressure::High => Some(HIGH_WAKE_HOLD),
        CapacityPressure::Full => Some(FULL_WAKE_HOLD),
    }
}

/// Reads the wall clock in Unix milliseconds.
fn unix_millis_now(clock: &dyn Clock) -> u64 {
    u64::try_from(clock.now().as_microseconds()).unwrap_or(0) / 1000
}

/// Returns the owner of one Hosted Computer, when the record still holds it.
fn computer_owner(server: &SpaceServer, computer: Id) -> Option<Id> {
    server
        .state
        .read()
        .ok()?
        .computers
        .get(&computer)
        .map(|view| view.owner)
}

/// Starts the background lifecycle manager for one worker-backed Space.
pub(super) fn spawn(
    server: Arc<SpaceServer>,
    runtime: Arc<WorkerRuntime>,
) -> tokio::task::JoinHandle<()> {
    let clock = Arc::clone(server.plane.clock());
    runtime.set_clock(Arc::clone(&clock));
    tokio::spawn(async move {
        let config = runtime.config.clone();
        let mut state = ManagerState::default();

        // This process has seen no worker yet: every Hosted Computer starts
        // the projection's life asleep until the manager starts it.
        for (computer, _) in snapshot(&server) {
            runtime.set_phase(computer, WorkerPhase::Asleep);
        }
        // Startup already loaded the archive ledger before serving; do not
        // read it again here. A bounded one-time cleanup clears residual PVCs
        // of archived Computers left by an interrupted release without
        // blocking the loop or every tick.
        {
            let server = Arc::clone(&server);
            let runtime = Arc::clone(&runtime);
            tokio::spawn(async move {
                archive::cleanup_deleted_computer_archives(&server, &runtime).await;
                archive::cleanup_archived_on_startup(&server, &runtime).await;
            });
        }
        let mut last_archive_sync = clock.monotonic_now();
        let mut last_orphan_sweep: Option<Instant> = None;
        let orphan_retry_every = archive::ORPHAN_RETRY_INTERVAL.max(Duration::from_millis(1));
        let mut orphan_retry = ClockInterval::new(Arc::clone(&clock), orphan_retry_every);
        let orphan_retry_flight = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sweep_flight = Arc::new(std::sync::atomic::AtomicBool::new(false));
        // Subscribe before the loop: a channel connect or disconnect between a
        // pass and the wait must wake the manager without reacting to its own
        // view-only phase/failure broadcasts.
        let mut link_changes = server.links.channel_changes();
        let mut stopping = server.subscribe_stopping();
        // Hosted Compute settles on its own clock. A settlement that finds an
        // exhausted credit or a paused policy marks the Computer draining here,
        // and the next pass decides when its Worker may stop.
        let settle_every = config.compute_settle.max(Duration::from_millis(1));
        let mut settle = ClockInterval::new(Arc::clone(&clock), settle_every);
        // The reconcile deadline is its own clock: an event or a completion
        // must not push it back, or a busy Space would never retry an idle
        // stop or re-read the clock without a trigger. Production keeps the
        // one-second floor; tests shorten it so a fixture does not pay it.
        let reconcile_every = config.reconcile_interval.max(Duration::from_millis(1));
        let mut reconcile = ClockInterval::new(Arc::clone(&clock), reconcile_every);
        // A task stays in flight until the loop applies its outcome, so a pass
        // never reads state older than a decision that already ran.
        let mut tasks: tokio::task::JoinSet<ManagerTask> = tokio::task::JoinSet::new();
        // The first pass provisions every Computer the Space already knows.
        let mut pass = Some(PassTrigger::Initial);
        loop {
            if server.is_closed() {
                drain(&mut tasks).await;
                return;
            }
            if let Some(trigger) = pass.take() {
                if runtime.archive_ledger_unknown() && archive::sync(&server, &runtime).await {
                    last_archive_sync = clock.monotonic_now();
                }
                let manager = ManagerSpawn {
                    server: &server,
                    runtime: &runtime,
                    config: &config,
                };
                state.spawn_pass(&manager, &mut tasks, trigger);
            }
            // There is no barrier between passes: a Supervisor call for one
            // Desktop may still be running while another pass serves a later
            // Wake or channel change.
            let follow_up = tokio::select! {
                _ = runtime.wait_demand() => {
                    let (reset_all, reset_computers) = runtime.take_backoff_resets();
                    state.clear_error_backoff(reset_all, &reset_computers);
                    if reset_all {
                        runtime.clear_all_workspace_transfer_backoff();
                    } else {
                        for computer in &reset_computers {
                            runtime.clear_workspace_archive_backoff(*computer);
                            runtime.clear_workspace_restore_backoff(*computer);
                        }
                    }
                    // Another resource spent the shared credit or one owner's
                    // monthly limit: the affected running Computers check
                    // again now, without waiting for their next slice.
                    let billing = runtime.take_billing_recheck();
                    if (billing.all || !billing.owners.is_empty())
                        && let Some(meter) = server.compute_meter()
                    {
                        let refusals = if billing.all {
                            meter.check_all_running(None).await
                        } else {
                            meter.check_all_running(Some(&billing.owners)).await
                        };
                        for (computer, refusal) in refusals {
                            let code = DrainCode::for_refusal(&refusal);
                            let reason = compute_drain_reason(&refusal);
                            runtime.mark_draining_with_code(computer, &reason, code);
                            // An exhausted or paused Worker stops under the
                            // processes it runs. Reap their durable rows and
                            // send each owner one terminal notice now, so no
                            // retry can wake a stopped Worker.
                            let server = Arc::clone(&server);
                            let reason = reason.clone();
                            tokio::spawn(async move {
                                server.reap_drained_background(computer, &reason).await;
                            });
                        }
                    }
                    pass = Some(PassTrigger::Event);
                    None
                }
                // Any Computer channel change re-runs the decisions that read
                // it, and resets error backoff only for the Computer that
                // changed (never for unrelated failing Computers).
                link_event = link_changes.recv() => {
                    if let Ok(computer) = link_event {
                        state.clear_error_backoff_for(computer);
                    }
                    pass = Some(PassTrigger::Event);
                    None
                }
                _ = reconcile.tick() => {
                    // The durable ledger is re-read at a bounded low frequency
                    // only when archiving is enabled, an in-flight/archived row
                    // exists, or the ledger is already unknown. A default
                    // deployment with archiving off and rows empty has no
                    // ledger dependency and never turns a read failure into a
                    // Worker outage.
                    let archive_needed = server.store.archives().workspace_archive_policy().is_active()
                        || runtime.has_workspace_archive_transfer_rows()
                        || runtime.archive_ledger_unknown();
                    let now = clock.monotonic_now();
                    if archive_needed
                        && (runtime.archive_ledger_unknown()
                            || now.saturating_duration_since(last_archive_sync)
                                >= archive::SYNC_INTERVAL)
                        && archive::sync(&server, &runtime).await
                    {
                        last_archive_sync = clock.monotonic_now();
                    }
                    // Unreferenced archive objects are swept at startup and
                    // then hourly in one bounded background task.
                    let sweep_due = last_orphan_sweep.is_none_or(|last| {
                        clock.monotonic_now().saturating_duration_since(last)
                            >= archive::ORPHAN_SWEEP_INTERVAL
                    });
                    if sweep_due
                        && (server.store.archives().workspace_archive_policy().is_active()
                            || runtime.has_workspace_archive_transfer_rows())
                        && !sweep_flight.swap(true, Ordering::SeqCst)
                    {
                        last_orphan_sweep = Some(clock.monotonic_now());
                        let server = Arc::clone(&server);
                        let runtime = Arc::clone(&runtime);
                        let flight = Arc::clone(&sweep_flight);
                        let clock = Arc::clone(&clock);
                        tokio::spawn(async move {
                            let _ = clock
                                .timeout(
                                    archive::ORPHAN_TASK_DEADLINE,
                                    archive::sweep_orphans(&server, &runtime),
                                )
                                .await;
                            flight.store(false, Ordering::SeqCst);
                        });
                    }
                    poll_pressure_if_due(&server, &runtime, &config, &mut state).await;
                    pass = Some(PassTrigger::Interval);
                    None
                }
                // Retry queued orphan deletes in one bounded background task;
                // a slow S3 never blocks a Computer tick, and single-flight
                // keeps at most one retry pass in this Space at once.
                _ = orphan_retry.tick() => {
                    if runtime.has_orphan_objects()
                        && !orphan_retry_flight.swap(true, Ordering::SeqCst)
                    {
                        let server = Arc::clone(&server);
                        let runtime = Arc::clone(&runtime);
                        let flight = Arc::clone(&orphan_retry_flight);
                        let clock = Arc::clone(&clock);
                        tokio::spawn(async move {
                            let _ = clock
                                .timeout(
                                    archive::ORPHAN_TASK_DEADLINE,
                                    archive::retry_orphan_deletes(&server, &runtime),
                                )
                                .await;
                            flight.store(false, Ordering::SeqCst);
                        });
                    }
                    None
                }
                // A settlement refusal is Hosted Compute's stop signal: no new
                // Worker may start, and the queued Runs behind it end now
                // instead of waiting for a start that will be refused.
                _ = settle.tick() => {
                    if let Some(meter) = server.compute_meter() {
                        let mut just_refused = HashSet::new();
                        for (computer, refusal) in meter.settle_due().await {
                            let code = DrainCode::for_refusal(&refusal);
                            let reason = compute_drain_reason(&refusal);
                            runtime.mark_draining_with_code(computer, &reason, code);
                            let server = Arc::clone(&server);
                            let reason = reason.clone();
                            tokio::spawn(async move {
                                server.reap_drained_background(computer, &reason).await;
                            });
                            just_refused.insert(computer);
                            runtime.notify_demand();
                        }
                        // A drained Computer may be allowed again after the
                        // Operator funds the Space or lifts the pause. Only an
                        // asleep Computer is re-checked: one this tick just
                        // refused was checked already, and one whose Worker is
                        // still online is draining its grace instead of waiting
                        // for a recovery to wake it.
                        let waiting: Vec<Id> = runtime
                            .draining_computers()
                            .into_iter()
                            .filter(|computer| !just_refused.contains(computer))
                            .filter(|computer| !server.links.online(*computer))
                            .filter(|computer| runtime.phase(*computer) == WorkerPhase::Asleep)
                            .collect();
                        for computer in waiting {
                            // Re-check with the real identities the next
                            // admission will use, so a Member-triggered Run is
                            // admitted by the same rule its first step asked.
                            let Some((owner, acting)) =
                                compute_identities(&server, &runtime, computer)
                            else {
                                runtime.clear_draining(computer);
                                continue;
                            };
                            let generation = runtime.drain_generation(computer);
                            let admitted = meter.check_allowed(owner, acting).await.is_ok();
                            if admitted {
                                // A concurrent refusal may have replaced the
                                // mark while Billing awaited; only clear the
                                // generation this check actually admitted.
                                if let Some(generation) = generation {
                                    runtime.clear_draining_if_generation(computer, generation);
                                }
                                runtime.notify_demand();
                            }
                        }
                    }
                    None
                }
                // The Space stopped: no pass may start new Supervisor work.
                _ = stopping.recv() => {
                    drain(&mut tasks).await;
                    return;
                }
                joined = tasks.join_next_with_id(), if !tasks.is_empty() => {
                    match joined {
                        Some(Ok((task, ManagerTask::Computer(outcome)))) => {
                            let owed = state.finish_task(task);
                            state.apply(&server, &config, outcome);
                            owed
                        }
                        Some(Ok((task, ManagerTask::Reset))) => state.finish_task(task),
                        // A task that panicked leaves no decision to apply; the
                        // next trigger reads the Computer again instead of
                        // trusting a partial outcome.
                        Some(Err(error)) => {
                            let owed = state.finish_task(error.id());
                            tracing::warn!(
                                target: "neha::worker",
                                event = "worker.tick.failed",
                                "a worker reconcile task ended without an outcome"
                            );
                            owed
                        }
                        None => None,
                    }
                }
            };
            // Demand that arrived while its Computer was in flight gets a pass
            // for exactly that Computer as soon as its task ends. This must not
            // be a global pass: one completion would then re-mark another
            // in-flight Computer, and two completions could keep scheduling
            // each other after all external demand is gone.
            if let Some(computer) = follow_up {
                let manager = ManagerSpawn {
                    server: &server,
                    runtime: &runtime,
                    config: &config,
                };
                state.spawn_follow_up(&manager, &mut tasks, computer);
            }
        }
    })
}

/// Aborts and drains every in-flight task before the manager returns.
async fn drain(tasks: &mut tokio::task::JoinSet<ManagerTask>) {
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
}

/// One in-flight manager task's result.
enum ManagerTask {
    /// A Computer's lifecycle decision.
    Computer(ComputerTickOutcome),
    /// A reset reconciliation, whose effects and logs are its own.
    Reset,
}

/// What asked the manager for a reconcile pass.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PassTrigger {
    /// The first pass after the Space starts.
    Initial,
    /// Demand or a channel change. A pass with this trigger that cannot serve
    /// an in-flight Computer owes it a follow-up pass.
    Event,
    /// The independent reconcile deadline.
    Interval,
}

/// The Space handles one Computer's manager task needs.
struct ManagerSpawn<'a> {
    server: &'a Arc<SpaceServer>,
    runtime: &'a Arc<WorkerRuntime>,
    config: &'a WorkerConfig,
}

/// The manager's per-Space state, changed only by the manager loop.
#[derive(Default)]
struct ManagerState {
    provisioned: HashSet<Id>,
    running: HashSet<Id>,
    stopped: HashSet<Id>,
    /// When the manager last saw real work (not a manual hold) on each
    /// Computer. `None` means no work since the manager learned of it, so the
    /// idle window has no work to wait out.
    last_work_active: HashMap<Id, Option<Instant>>,
    /// When the manager last asked the Supervisor to start each Worker, so a
    /// Worker that is still connecting is not asked to start every pass.
    last_start: HashMap<Id, Instant>,
    /// Last warning emitted per Computer and when it was emitted, so sustained
    /// errors do not spam logs yet still re-surface on error change, recovery,
    /// or after [`WARN_REPEAT_INTERVAL`].
    warned: HashMap<Id, (String, Instant)>,
    /// Per-Computer exponential backoff for repeated background interval
    /// failures. Explicit demand/link events bypass this hold-off so a fresh
    /// Wake or Run retries immediately.
    error_backoff: HashMap<Id, ErrorBackoff>,
    /// Computers with a manager task in flight: one task per Computer.
    in_flight: HashSet<Id>,
    /// The Computer each in-flight task is deciding, so a panic or a drained
    /// task still releases it.
    task_computers: HashMap<tokio::task::Id, Id>,
    /// Computers a demand-triggered pass could not serve because a task was
    /// still in flight; their completion runs the pass they were owed.
    pending_pass: HashSet<Id>,
    /// Computers that received an explicit backoff reset while a task was in
    /// flight, so their follow-up pass runs immediately even if the in-flight
    /// task finished with an error.
    pending_backoff_reset: HashSet<Id>,
    /// Computers whose current wake cycle already succeeded at `ensure`
    /// (`POST /v1/workers`): a queued poll repeats `start` without re-creating
    /// the Worker on every retry.
    ensured: HashSet<Id>,
    /// When a queued Computer's next Supervisor `start` poll is due.
    next_queue_poll: HashMap<Id, Instant>,
    /// The priority each queued Computer's last `start` asked for, so a
    /// queued Worker whose demand rises (P1 to P0) can upgrade in place
    /// without waiting out the Supervisor's retry window.
    last_queued_priority: HashMap<Id, StartPriority>,
    /// When each queued Computer first received `202 Queued`, in Unix ms.
    queued_since: HashMap<Id, u64>,
    /// Computers whose queue reason was `cluster_capacity`, so cancelling
    /// their demand must stop the Pending Pod it created.
    queued_cluster: HashSet<Id>,
    /// A cancelled queue's stop failed once and is still owed before the next
    /// fresh wake; retried after its error backoff.
    queue_pending_cleanup: HashSet<Id>,
    /// The last capacity poll attempt, for the four-second floor.
    last_pressure_poll: Option<Instant>,
    /// The last successful capacity poll, so a pressure eviction is only
    /// repeated after a fresh `/v1/capacity` answer confirms the pressure.
    last_pressure_refresh: Option<Instant>,
    /// When a pressure-driven idle stop actually succeeded. One capacity
    /// reading supports at most one eviction; the next needs a fresh poll.
    last_pressure_eviction: Option<Instant>,
    /// The one Computer a single pass may reclaim under high/full pressure.
    pressure_permit: Option<Id>,
}

impl ManagerState {
    /// Whether this Computer has any queue bookkeeping the manager still owes.
    fn queue_active(&self, computer: Id) -> bool {
        self.next_queue_poll.contains_key(&computer)
            || self.queued_since.contains_key(&computer)
            || self.queued_cluster.contains(&computer)
            || self.queue_pending_cleanup.contains(&computer)
    }

    /// Clears error backoff for explicit Space-wide or per-Computer demand
    /// triggers, remembering resets for Computers currently in flight.
    fn clear_error_backoff(&mut self, all: bool, computers: &HashSet<Id>) {
        if all {
            self.error_backoff.clear();
            for computer in &self.in_flight {
                self.pending_backoff_reset.insert(*computer);
            }
            return;
        }
        for computer in computers {
            self.clear_error_backoff_for(*computer);
        }
    }

    /// Clears error backoff for one Computer, deferring to its follow-up pass
    /// if a task is already in flight.
    fn clear_error_backoff_for(&mut self, computer: Id) {
        self.error_backoff.remove(&computer);
        if self.in_flight.contains(&computer) {
            self.pending_backoff_reset.insert(computer);
        }
    }

    /// Spawns one task per Computer (and per pending reset) not in flight.
    ///
    /// A pass is not a barrier: tasks from earlier passes may still run, and
    /// this pass skips their Computers, so one Computer never has two manager
    /// operations at once.
    fn spawn_pass(
        &mut self,
        manager: &ManagerSpawn<'_>,
        tasks: &mut tokio::task::JoinSet<ManagerTask>,
        trigger: PassTrigger,
    ) {
        let event = trigger == PassTrigger::Event;
        let respect_error_backoff = trigger != PassTrigger::Initial;
        let resetting = resetting_computers(manager.server, manager.runtime);
        let computers = snapshot(manager.server);
        let pressure = manager.runtime.capacity_pressure();
        // Pressure reclaims only on the reconcile deadline, and only after a
        // real capacity poll made after the previous eviction confirmed that
        // pressure still holds. A link change caused by stopping one Worker
        // must never authorize stopping the next one.
        let pressure_rechecked = self.last_pressure_eviction.is_none_or(|evicted| {
            self.last_pressure_refresh
                .is_some_and(|refreshed| refreshed > evicted)
        });
        self.pressure_permit = if trigger == PassTrigger::Interval
            && !manager.config.always_on
            && matches!(pressure, CapacityPressure::High | CapacityPressure::Full)
            && pressure_rechecked
        {
            self.select_pressure_candidate(manager, &computers, &resetting, pressure)
        } else {
            None
        };
        // A reset owns the Computer's lifecycle decision until it completes,
        // and reconcile_reset wakes demand when it does, so a debt recorded
        // for a now-resetting Computer must not schedule another pass against
        // the reset. Debt for a Computer the record no longer holds is gone.
        for computer in &resetting {
            self.pending_pass.remove(computer);
        }
        self.pending_pass
            .retain(|computer| computers.iter().any(|(id, _)| id == computer));
        for computer in resetting.iter().copied() {
            if self.in_flight.contains(&computer) {
                continue;
            }
            let server = Arc::clone(manager.server);
            let runtime = Arc::clone(manager.runtime);
            let handle = tasks.spawn(async move {
                let _lifecycle = runtime.lock_lifecycle(computer).await;
                // A reset may have been requested before this Computer was
                // deleted; nothing is left to reconcile then.
                if computer_exists(&server, computer) {
                    runtime.reconcile_reset(server.as_ref(), computer).await;
                }
                ManagerTask::Reset
            });
            self.claim_task(computer, handle.id());
        }
        for (computer, workspace) in computers {
            if resetting.contains(&computer) {
                continue;
            }
            let _ = self.spawn_computer(
                manager,
                tasks,
                computer,
                workspace,
                event,
                respect_error_backoff,
            );
        }
        // The permit belongs to this pass only; a later pass selects again.
        self.pressure_permit = None;
    }

    /// Selects the one Computer this pressure pass may reclaim.
    ///
    /// Only an online, awake, hot-idle provisioned Worker that is not
    /// protected by active work or a live manual hold qualifies. An offline,
    /// starting, pulling, restoring, or queued Computer is never chosen, so
    /// the permit is spent only on a tick that may actually stop a Worker.
    fn select_pressure_candidate(
        &self,
        manager: &ManagerSpawn<'_>,
        computers: &[(Id, String)],
        resetting: &[Id],
        pressure: CapacityPressure,
    ) -> Option<Id> {
        let now = manager.server.plane.clock().monotonic_now();
        let config = manager.config;
        let runtime = manager.runtime;
        let server = manager.server;
        let mut best: Option<(Duration, Id)> = None;
        for (computer, _) in computers {
            let computer = *computer;
            if resetting.contains(&computer)
                || self.in_flight.contains(&computer)
                || self.stopped.contains(&computer)
                || !(self.provisioned.contains(&computer) || self.running.contains(&computer))
                || self.queue_active(computer)
                || runtime.is_draining(computer)
                // A Computer that just came online for a background wake keeps
                // its ready window (and a live background seat bridges the
                // tick between `POST /start` publishing `Awake` and
                // `observe_ready` opening `ready_grace`): pressure must not
                // reclaim it before the wake's one Chat turn had its chance.
                || runtime.in_ready_grace(computer, now)
                || runtime.has_background_wake_at(computer, now)
                || !server.links.online(computer)
                || runtime.phase(computer) != WorkerPhase::Awake
                || runtime.pulling(computer)
                || runtime.is_workspace_restoring(computer)
            {
                continue;
            }
            if active_now(server, runtime, computer) {
                continue;
            }
            let hold_still_live = runtime.held(computer)
                && runtime.hold_started(computer).is_some_and(|started| {
                    pressure_hold_limit(pressure).is_none_or(|limit| now < started + limit)
                });
            if hold_still_live {
                continue;
            }
            let last_interactive = runtime.last_interactive_activity(computer);
            let last_work = self
                .last_work_active
                .get(&computer)
                .copied()
                .flatten()
                .max(last_interactive);
            let (idle, watcher_idle) = effective_idle_windows(
                config.idle,
                config.watcher_idle,
                pressure,
                computer,
                config.jitter_enabled,
            );
            if !is_worker_idle(now, last_work, last_interactive, idle, watcher_idle) {
                continue;
            }
            let age = last_work.map_or(Duration::MAX, |last| now.saturating_duration_since(last));
            if best.as_ref().is_none_or(|(best_age, best_computer)| {
                age > *best_age || (age == *best_age && computer < *best_computer)
            }) {
                best = Some((age, computer));
            }
        }
        best.map(|(_, computer)| computer)
    }

    /// Spawns one Computer's lifecycle task from the manager's current state.
    ///
    /// Returns false when the Computer is already in flight or backing off an
    /// interval retry; an event pass then records the follow-up pass it is owed.
    fn spawn_computer(
        &mut self,
        manager: &ManagerSpawn<'_>,
        tasks: &mut tokio::task::JoinSet<ManagerTask>,
        computer: Id,
        workspace: String,
        event: bool,
        respect_error_backoff: bool,
    ) -> bool {
        let now = manager.server.plane.clock().monotonic_now();
        // A queued Worker whose live demand rose above the priority its last
        // `start` carried (P1 to P0) upgrades in place at once: the Supervisor
        // reorders and promotes the existing queue entry, so the new demand
        // must not wait out the old retry window.
        let queued_priority_upgrade = manager.runtime.phase(computer) == WorkerPhase::Queued
            && self
                .last_queued_priority
                .get(&computer)
                .is_some_and(|last| {
                    start_priority_rank(effective_start_priority(
                        manager.server,
                        manager.runtime,
                        computer,
                    )) > start_priority_rank(*last)
                });
        // A queued Worker poll obeys the Supervisor's retry window; an
        // unrelated link event must not ask again early. A stop or cancel
        // already moved the phase away from `queued`, so its cleanup is not
        // held back by a stale deadline.
        // A queued Worker waits out the Supervisor's retry window only while
        // demand still exists: a released Run, cancelled watch, or Stop must
        // be observed at once so the queue is cleared and a Pending Pod can
        // be stopped without waiting for the poll deadline.
        if manager.runtime.phase(computer) == WorkerPhase::Queued
            && !queued_priority_upgrade
            && !manager.runtime.is_draining(computer)
            && self
                .next_queue_poll
                .get(&computer)
                .is_some_and(|retry_at| now < *retry_at)
            && (manager.config.always_on
                || manager.runtime.held(computer)
                // A background seat polls on the Supervisor's window too: it
                // must not ask again on every link change while it waits.
                || manager.runtime.has_background_wake(computer)
                || active_now(manager.server, manager.runtime, computer))
        {
            return false;
        }
        if respect_error_backoff
            && !manager.server.links.online(computer)
            && self
                .error_backoff
                .get(&computer)
                .is_some_and(|backoff| now < backoff.retry_after)
        {
            return false;
        }
        if !self.begin_computer(computer, event) {
            return false;
        }
        // The manager's own decisions are this task's snapshot. The live state
        // a command or a channel change alters is read again under the lock
        // below; `last_work_active` falls back to "no work yet".
        let provisioned = self.provisioned.contains(&computer);
        let running = self.running.contains(&computer);
        let stopped = self.stopped.contains(&computer);
        let last_work_active = self.last_work_active.get(&computer).copied().flatten();
        let last_start = self.last_start.get(&computer).copied();
        let ensured = self.ensured.contains(&computer);
        let queue_active = self.queue_active(computer);
        let queued_cluster = self.queued_cluster.contains(&computer);
        let queued_since_ms = self.queued_since.get(&computer).copied();
        let pressure_evict = self.pressure_permit == Some(computer);
        let always_on = manager.config.always_on;
        let idle = manager.config.idle;
        let watcher_idle = manager.config.watcher_idle;
        let server = Arc::clone(manager.server);
        let runtime = Arc::clone(manager.runtime);
        let handle = tasks.spawn(async move {
            // The whole decision runs under the Computer's lifecycle lock, so a
            // command that changes the same Computer waits for it.
            let _lifecycle = runtime.lock_lifecycle(computer).await;
            // The lock may have been queued behind a deletion, so the state
            // read before this wait can describe a Computer the record no
            // longer has. Never create a Worker for it.
            if !computer_exists(&server, computer) {
                return ManagerTask::Computer(ComputerTickOutcome::gone(computer));
            }
            // A reset may have taken the Computer while this task waited: a
            // foreground reset that hands off to the background reconciliation
            // releases the lifecycle lock while the reset still owns the
            // Computer. That reconciliation wakes demand when it ends, so this
            // pass must change nothing.
            if resetting_computers(&server, &runtime).contains(&computer) {
                return ManagerTask::Computer(ComputerTickOutcome::skipped(computer));
            }
            // Demand changed while this task waited: a Stop cleared the hold
            // and recorded Asleep, and a Wake may have taken a new hold. The
            // values read before the lock would restart a Worker a User just
            // stopped or skip one just woken, so re-read live demand and the
            // pull state here.
            let tick = ComputerTick {
                computer,
                workspace,
                provisioned,
                running,
                stopped,
                last_work_active,
                reconcile_pending: runtime.reconcile_pending(computer),
                held: runtime.held(computer),
                active: active_now(&server, &runtime, computer),
                interactive_active: live_interactive_demand(&server, &runtime, computer),
                last_start,
                now: server.plane.clock().monotonic_now(),
                always_on,
                idle,
                watcher_idle,
                ensured,
                queue_active,
                queued_cluster,
                queued_since_ms,
                pressure_evict,
            };
            let mut outcome = run_computer_tick(server, Arc::clone(&runtime), tick).await;
            // Publish the phase while the lifecycle lock is still held. A
            // command that changes this Computer after the task releases the
            // lock — a Stop, for one — must be the last word: writing the
            // phase later, when the manager loop applies the outcome, could
            // overwrite the Asleep that Stop already published.
            if let Some(phase) = outcome.phase.take() {
                runtime.set_phase(computer, phase);
            }
            ManagerTask::Computer(outcome)
        });
        self.claim_task(computer, handle.id());
        true
    }

    /// Spawns the one follow-up pass a Computer was owed when its task ended.
    ///
    /// The spawn is targeted at that Computer. A completion must never run a
    /// global pass: that pass would re-mark another in-flight Computer, and two
    /// completions could keep scheduling each other after all external demand
    /// is gone.
    fn spawn_follow_up(
        &mut self,
        manager: &ManagerSpawn<'_>,
        tasks: &mut tokio::task::JoinSet<ManagerTask>,
        computer: Id,
    ) {
        // A follow-up serves demand that arrived during a task; it never
        // carries a pressure eviction permit from an earlier pass.
        self.pressure_permit = None;
        if self.in_flight.contains(&computer) {
            // The in-flight task stays authoritative; keep the debt so its own
            // completion runs the follow-up.
            self.pending_pass.insert(computer);
            return;
        }
        if resetting_computers(manager.server, manager.runtime).contains(&computer) {
            // A reset owns the Computer, and it wakes demand when it ends.
            return;
        }
        let computers = snapshot(manager.server);
        let Some((_, workspace)) = computers.iter().find(|(id, _)| *id == computer).cloned() else {
            // The record no longer holds it: forget the stale state.
            self.forget(computer);
            manager
                .server
                .workers_running
                .store(self.running.len() as u64, Ordering::Relaxed);
            return;
        };
        let reset_backoff = self.pending_backoff_reset.remove(&computer);
        if reset_backoff {
            self.error_backoff.remove(&computer);
        }
        let _ = self.spawn_computer(manager, tasks, computer, workspace, false, !reset_backoff);
    }

    /// Records one spawned task as in flight for its Computer.
    fn claim_task(&mut self, computer: Id, task: tokio::task::Id) {
        self.in_flight.insert(computer);
        self.task_computers.insert(task, computer);
    }

    /// Claims a Computer for a lifecycle task.
    ///
    /// Returns false when a task is still in flight; an event-triggered pass
    /// then records that the Computer is owed a follow-up pass.
    fn begin_computer(&mut self, computer: Id, event: bool) -> bool {
        if self.in_flight.contains(&computer) {
            if event {
                self.pending_pass.insert(computer);
            }
            return false;
        }
        self.pending_pass.remove(&computer);
        self.in_flight.insert(computer);
        true
    }

    /// Releases the Computer a finished task decided.
    ///
    /// Returns the Computer when demand arrived while its task was in flight, so
    /// the caller spawns exactly that Computer's follow-up pass.
    fn finish_task(&mut self, task: tokio::task::Id) -> Option<Id> {
        let computer = self.task_computers.remove(&task)?;
        self.release_computer(computer)
    }

    /// Releases one Computer and reports it when it was owed a follow-up pass.
    fn release_computer(&mut self, computer: Id) -> Option<Id> {
        self.in_flight.remove(&computer);
        self.pending_pass.remove(&computer).then_some(computer)
    }

    /// Forgets every decision the manager holds for a Computer.
    fn forget(&mut self, computer: Id) {
        self.provisioned.remove(&computer);
        self.running.remove(&computer);
        self.stopped.remove(&computer);
        self.last_work_active.remove(&computer);
        self.last_start.remove(&computer);
        self.warned.remove(&computer);
        self.error_backoff.remove(&computer);
        self.pending_pass.remove(&computer);
        self.pending_backoff_reset.remove(&computer);
        self.ensured.remove(&computer);
        self.next_queue_poll.remove(&computer);
        self.last_queued_priority.remove(&computer);
        self.queued_since.remove(&computer);
        self.queued_cluster.remove(&computer);
        self.queue_pending_cleanup.remove(&computer);
        if self.pressure_permit == Some(computer) {
            self.pressure_permit = None;
        }
    }

    /// Applies one Computer task's decision to the manager's state.
    ///
    /// The phase is not applied here: the task publishes it under the
    /// lifecycle lock, before a command that changed this Computer could run.
    fn apply(&mut self, server: &SpaceServer, config: &WorkerConfig, outcome: ComputerTickOutcome) {
        let computer = outcome.computer;
        if outcome.skipped {
            // A reset owns the Computer and wakes demand when it ends: this
            // pass made no Supervisor call, so its stale snapshot must not
            // overwrite the state that reconciliation is about to settle.
            return;
        }
        if outcome.gone {
            // The record no longer holds the Computer: forget everything this
            // manager knew about it.
            self.forget(computer);
            server
                .workers_running
                .store(self.running.len() as u64, Ordering::Relaxed);
            return;
        }
        if outcome.provisioned {
            self.provisioned.insert(computer);
        } else {
            self.provisioned.remove(&computer);
        }
        if outcome.running {
            self.running.insert(computer);
        } else {
            self.running.remove(&computer);
        }
        if outcome.stopped {
            self.stopped.insert(computer);
        } else {
            self.stopped.remove(&computer);
        }
        if outcome.pressure_evicted {
            // A real pressure-driven stop succeeded: the next eviction waits
            // for a fresh capacity reading after this moment.
            self.last_pressure_eviction = Some(server.plane.clock().monotonic_now());
        }
        self.last_work_active
            .insert(computer, outcome.last_work_active);
        if let Some(attempt) = outcome.start_attempted {
            self.last_start.insert(computer, attempt);
        }
        if let Some(error) = outcome.error {
            let now = server.plane.clock().monotonic_now();
            warn_rate_limited(&mut self.warned, computer, &error, now);
            let entry = self.error_backoff.entry(computer).or_insert(ErrorBackoff {
                consecutive: 0,
                retry_after: now,
            });
            entry.consecutive = entry.consecutive.saturating_add(1);
            let delay = error_backoff_delay(config.reconcile_interval, entry.consecutive);
            entry.retry_after = now + delay;
        } else {
            self.warned.remove(&computer);
            self.error_backoff.remove(&computer);
        }
        if outcome.ensured {
            self.ensured.insert(computer);
        } else {
            self.ensured.remove(&computer);
        }
        match outcome.queue {
            QueueChange::None => {}
            QueueChange::Queued {
                retry_after,
                cluster,
                priority,
            } => {
                let clock = server.plane.clock();
                let now = clock.monotonic_now();
                self.next_queue_poll.insert(
                    computer,
                    now + retry_after
                        .saturating_add(queue_poll_jitter(computer, config.jitter_enabled)),
                );
                self.last_queued_priority.insert(computer, priority);
                self.queued_since
                    .entry(computer)
                    .or_insert_with(|| unix_millis_now(clock.as_ref()));
                if cluster {
                    self.queued_cluster.insert(computer);
                }
                self.queue_pending_cleanup.remove(&computer);
            }
            QueueChange::Clear => {
                self.next_queue_poll.remove(&computer);
                self.last_queued_priority.remove(&computer);
                self.queued_since.remove(&computer);
                self.queued_cluster.remove(&computer);
                self.queue_pending_cleanup.remove(&computer);
            }
            QueueChange::Cancelled { pending_cleanup } => {
                self.next_queue_poll.remove(&computer);
                self.last_queued_priority.remove(&computer);
                self.queued_since.remove(&computer);
                if pending_cleanup {
                    self.queue_pending_cleanup.insert(computer);
                } else {
                    self.queued_cluster.remove(&computer);
                    self.queue_pending_cleanup.remove(&computer);
                }
            }
        }
        server
            .workers_running
            .store(self.running.len() as u64, Ordering::Relaxed);
    }
}

/// Consecutive background tick failure state for one Computer.
#[derive(Clone, Copy, Debug)]
struct ErrorBackoff {
    consecutive: u32,
    retry_after: Instant,
}

/// Computes exponential backoff (`base * 2^(failures - 1)`) capped at
/// [`ERROR_BACKOFF_MAX`] (or `base` if `base` exceeds the cap).
fn error_backoff_delay(base: Duration, consecutive_failures: u32) -> Duration {
    let base = base.max(Duration::from_millis(1));
    let cap = ERROR_BACKOFF_MAX.max(base);
    let shift = consecutive_failures.saturating_sub(1).min(16);
    base.saturating_mul(1u32 << shift).min(cap)
}

/// One Computer's manager state when a reconcile tick starts.
struct ComputerTick {
    computer: Id,
    workspace: String,
    provisioned: bool,
    running: bool,
    stopped: bool,
    last_work_active: Option<Instant>,
    reconcile_pending: bool,
    held: bool,
    /// Whether the Computer has live interactive demand — a running
    /// interactive Run, a watched or held screen, or an active background
    /// process — rather than only a quiet Watcher check.
    interactive_active: bool,
    active: bool,
    last_start: Option<Instant>,
    now: Instant,
    always_on: bool,
    idle: Duration,
    /// The idle window a Worker that only a silent Watcher check woke keeps.
    watcher_idle: Duration,
    /// Whether this wake cycle already ensured its Worker container.
    ensured: bool,
    /// Whether the manager holds any queue bookkeeping for this Computer.
    queue_active: bool,
    /// Whether the Supervisor queued this Computer for cluster capacity, so a
    /// cancelled demand must stop the Pending Pod it created.
    queued_cluster: bool,
    /// When this Computer's wait in the Supervisor queue began, in Unix ms.
    queued_since_ms: Option<u64>,
    /// Whether this pass chose this Computer as its one pressure eviction.
    pressure_evict: bool,
}

/// What one tick changes in the manager's queue bookkeeping.
#[derive(Clone, Copy, Debug, Default)]
enum QueueChange {
    #[default]
    None,
    /// The Supervisor queued the start; poll again after `retry_after`.
    Queued {
        retry_after: Duration,
        cluster: bool,
        /// The priority this tick asked the Supervisor for, so a later rise
        /// in live demand can upgrade the queued entry in place.
        priority: StartPriority,
    },
    /// The wait for a slot ended (started, failed, or was rejected).
    Clear,
    /// The demand ended while queued. When the Pending-Pod cleanup stop fails,
    /// `pending_cleanup` keeps the owe for the next pass.
    Cancelled { pending_cleanup: bool },
}

/// What one Computer's reconcile tick decided, applied by the manager loop.
struct ComputerTickOutcome {
    computer: Id,
    provisioned: bool,
    running: bool,
    stopped: bool,
    last_work_active: Option<Instant>,
    /// The phase this tick decided.
    ///
    /// The task publishes it while it still holds the lifecycle lock and
    /// clears it before returning the outcome, so `apply` cannot overwrite a
    /// phase a later command published.
    phase: Option<WorkerPhase>,
    /// When this tick asked the Supervisor to start the Worker.
    start_attempted: Option<Instant>,
    /// A failure to warn about once for this Computer.
    error: Option<String>,
    /// The record no longer holds this Computer, so its manager state is
    /// pruned and no Supervisor call was made.
    gone: bool,
    /// A reset owns this Computer, so this task made no Supervisor call and
    /// the manager must apply nothing.
    skipped: bool,
    /// Whether this wake cycle's ensure/create succeeded.
    ensured: bool,
    /// The queue bookkeeping change this tick decided.
    queue: QueueChange,
    /// Whether this tick stopped an idle Worker because this pass granted
    /// pressure eviction. Only a successful pressure-driven stop sets it.
    pressure_evicted: bool,
}

impl ComputerTickOutcome {
    /// The outcome for a Computer a command deleted while this task waited.
    fn gone(computer: Id) -> Self {
        Self {
            computer,
            provisioned: false,
            running: false,
            stopped: false,
            last_work_active: None,
            phase: None,
            start_attempted: None,
            error: None,
            gone: true,
            skipped: false,
            ensured: false,
            queue: QueueChange::None,
            pressure_evicted: false,
        }
    }

    /// The outcome for a Computer whose reset owns its lifecycle while this
    /// task waited: no Supervisor call was made and no manager state changes.
    fn skipped(computer: Id) -> Self {
        Self {
            computer,
            provisioned: false,
            running: false,
            stopped: false,
            last_work_active: None,
            phase: None,
            start_attempted: None,
            error: None,
            gone: false,
            skipped: true,
            ensured: false,
            queue: QueueChange::None,
            pressure_evicted: false,
        }
    }
}

/// The Computer owner and the User a start acts for.
///
/// The User is the Run whose demand asked for the Worker, or the owner when a
/// manual Wake, Watch, or `always_on` asks for it. The manager only needs the
/// identity to ask the single billing authority; its refusal is always made
/// privacy-safe before it is relayed.
fn compute_identities(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    computer: Id,
) -> Option<(Id, Id)> {
    let state = server.state.read().ok()?;
    let owner = state.computers.get(&computer)?.owner;
    Some((owner, runtime.demand_acting(computer).unwrap_or(owner)))
}

/// Admits one Supervisor create or start through the Hosted Compute authority.
///
/// Only a path that would really ask the Supervisor calls this, so an idle
/// tick never reads the policy and a healthy Worker that needs no request
/// costs no database work.
async fn compute_admission(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    computer: Id,
) -> Option<neha_record::billing::ComputeRefusal> {
    let meter = server.compute_meter()?;
    let (owner, acting) = compute_identities(server, runtime, computer)?;
    meter
        .check_allowed(owner, acting)
        .await
        .err()
        .map(neha_record::billing::ComputeRefusal::privacy_safe)
}

/// Places one Computer in draining after a refused create or start.
///
/// It does not end the Runs: a textual turn keeps working, and the next
/// Computer tool answers the reason while a paused or exhausted policy
/// refuses the Worker.
fn refuse_compute_start(
    runtime: &WorkerRuntime,
    computer: Id,
    refusal: neha_record::billing::ComputeRefusal,
) {
    let code = DrainCode::for_refusal(&refusal);
    let reason = compute_drain_reason(&refusal);
    runtime.mark_draining_with_code(computer, &reason, code);
    runtime.notify_demand();
}

/// The outcome for a tick that refused to create or start a Worker.
fn refused_outcome(
    server: &SpaceServer,
    computer: Id,
    provisioned: bool,
    running: bool,
    stopped: bool,
    last_work_active: Option<Instant>,
) -> ComputerTickOutcome {
    ComputerTickOutcome {
        computer,
        provisioned,
        running,
        stopped,
        last_work_active,
        phase: Some(if server.links.online(computer) {
            WorkerPhase::Awake
        } else if running {
            WorkerPhase::Starting
        } else {
            WorkerPhase::Asleep
        }),
        start_attempted: None,
        error: None,
        gone: false,
        skipped: false,
        ensured: false,
        queue: QueueChange::Clear,
        pressure_evicted: false,
    }
}

/// Stops one draining Computer when its last Action finished or its grace ended.
///
/// Until then the phase keeps reporting the Worker the Space still has: a
/// drain promises the stop, it does not claim the Desktop is already away.
#[allow(clippy::too_many_arguments)]
async fn drain_computer_tick(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    computer: Id,
    provisioned: bool,
    running: bool,
    stopped: bool,
    last_work_active: Option<Instant>,
    always_on: bool,
    now: Instant,
    queued_cluster: bool,
) -> ComputerTickOutcome {
    let pending = server.links.pending_actions(computer);
    let expired = runtime
        .drain_deadline(computer)
        .is_some_and(|deadline| now >= deadline);
    let phase = Some(if server.links.online(computer) {
        WorkerPhase::Awake
    } else if running {
        WorkerPhase::Starting
    } else {
        WorkerPhase::Asleep
    });
    if pending > 0 && !expired {
        return ComputerTickOutcome {
            computer,
            provisioned,
            running,
            stopped,
            last_work_active,
            phase,
            start_attempted: None,
            error: None,
            gone: false,
            skipped: false,
            ensured: false,
            // Keep the queued-cluster flag while the drain waits for pending
            // Actions, so the Pending Pod is still cleaned up once they end.
            queue: if queued_cluster {
                QueueChange::None
            } else {
                QueueChange::Clear
            },
            pressure_evicted: false,
        };
    }
    // The Supervisor accepted a stop but the channel is still winding down.
    // Keep the drain and wait for the link change instead of issuing /stop
    // once per tick.
    if stopped && server.links.online(computer) {
        return ComputerTickOutcome {
            computer,
            provisioned,
            running,
            stopped,
            last_work_active,
            phase: Some(WorkerPhase::Asleep),
            start_attempted: None,
            error: None,
            gone: false,
            skipped: false,
            ensured: false,
            queue: QueueChange::Clear,
            pressure_evicted: false,
        };
    }
    if !running && !server.links.online(computer) && !queued_cluster {
        // Nothing runs: a refused create never asked for a container, and an
        // earlier stop already put the Worker down. Without always_on a later
        // start asks admission again; with always_on the demand never goes
        // away, so the drain stays until the periodic re-check allows it
        // instead of retrying admission every second. A queued or textual Run
        // is not failed here: the next Computer tool answers the refusal.
        //
        // A `cluster_capacity` queue already created a Pending Pod, so it is
        // not "nothing runs": the stop below deletes that Pod instead of
        // orphaning it to start on its own when a node frees up.
        if !always_on && !live_run_demand(server, runtime, computer) {
            runtime.clear_draining(computer);
        }
        return ComputerTickOutcome {
            computer,
            provisioned,
            running,
            stopped,
            last_work_active,
            phase: Some(WorkerPhase::Asleep),
            start_attempted: None,
            error: None,
            gone: false,
            skipped: false,
            ensured: false,
            queue: QueueChange::Clear,
            pressure_evicted: false,
        };
    }
    match supervised(computer, "stop", runtime.stop_worker(computer)).await {
        Ok(()) => {
            archive::note_stop(server, runtime, computer).await;
            // Keep the drain until the channel is actually gone. A Worker
            // can acknowledge the stop while its connection is still sending
            // an Action; clearing now would admit that Action during the
            // shutdown window. An `always_on` Computer keeps the drain until
            // the periodic recovery check allows it.
            if !always_on
                && !live_run_demand(server, runtime, computer)
                && !server.links.online(computer)
            {
                runtime.clear_draining(computer);
            }
            ComputerTickOutcome {
                computer,
                provisioned,
                running: false,
                stopped: true,
                last_work_active,
                phase: Some(WorkerPhase::Asleep),
                start_attempted: None,
                error: None,
                gone: false,
                skipped: false,
                ensured: false,
                queue: QueueChange::Clear,
                pressure_evicted: false,
            }
        }
        Err(failure) => ComputerTickOutcome {
            computer,
            provisioned,
            running,
            stopped,
            last_work_active,
            phase,
            start_attempted: None,
            error: Some(failure),
            gone: false,
            skipped: false,
            ensured: false,
            queue: QueueChange::None,
            pressure_evicted: false,
        },
    }
}

/// One start attempt's classified result for the manager's tick.
enum StartAttempt {
    Started {
        pressure: Option<CapacityPressure>,
    },
    Queued {
        retry_after: Duration,
        pressure: CapacityPressure,
        reason: Option<String>,
    },
    MissingContainer(String),
    CapacityExhausted(String),
    Failed(String),
}

/// Reads the Supervisor's capacity at the bounded poll cadence while this
/// Space has at least one idle online Hosted Worker that pressure could free.
///
/// The poll runs only when the deployment does not keep Desktops always on.
/// An older Supervisor without the capacity route reads as normal pressure; a
/// failed read keeps the last recorded pressure instead of flapping back.
async fn poll_pressure_if_due(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    config: &WorkerConfig,
    state: &mut ManagerState,
) {
    if config.always_on {
        return;
    }
    let clock = server.plane.clock();
    let now = clock.monotonic_now();
    let computers = snapshot(server);
    let idle_online = computers.iter().any(|(computer, _)| {
        server.links.online(*computer) && !active_now(server, runtime, *computer)
    });
    if !idle_online {
        // No hot idle Worker can act on a pressure reading. Once nothing is
        // queued or active either, any recorded pressure is a stale reading
        // from a fleet this Space no longer has: reset it so it cannot shorten
        // a future Wake's hold or block a new start. The next real `/start` or
        // capacity poll brings the current reading back.
        let busy = computers.iter().any(|(computer, _)| {
            state.queue_active(*computer)
                || runtime.phase(*computer) == WorkerPhase::Queued
                || active_now(server, runtime, *computer)
        });
        if !busy && runtime.capacity_pressure() != CapacityPressure::Normal {
            runtime.set_capacity_pressure(CapacityPressure::Normal);
        }
        return;
    }
    if let Some(last) = state.last_pressure_poll
        && now < last + pressure_poll_interval(server, config)
    {
        return;
    }
    state.last_pressure_poll = Some(now);
    match runtime.poll_capacity().await {
        Ok(_) => state.last_pressure_refresh = Some(clock.monotonic_now()),
        Err(error) => {
            tracing::debug!(
                target: "neha::worker",
                event = "worker.capacity.poll_failed",
                error_message = scrub_error(&error).as_str(),
                "a Hosted Worker capacity poll failed; keeping the previous pressure"
            );
        }
    }
}

/// Asks the Supervisor once to start one Worker, recording the operation.
async fn start_attempt(
    runtime: &WorkerRuntime,
    computer: Id,
    priority: StartPriority,
    fair_key: Option<&str>,
    queued_since_ms: Option<u64>,
) -> StartAttempt {
    match supervised_start(
        computer,
        runtime.start(computer, priority, fair_key, queued_since_ms),
    )
    .await
    {
        Ok(StartOutcome::Started { pressure }) => StartAttempt::Started { pressure },
        Ok(StartOutcome::Queued {
            retry_after,
            pressure,
            reason,
        }) => StartAttempt::Queued {
            retry_after,
            pressure,
            reason,
        },
        Err(StartError::MissingContainer(message)) => StartAttempt::MissingContainer(message),
        Err(StartError::CapacityExhausted(message)) => StartAttempt::CapacityExhausted(message),
        Err(StartError::Failed(message)) => StartAttempt::Failed(message),
    }
}

/// Decides one Computer's create, ensure, start, or idle stop for one tick.
///
/// The task owns a snapshot of the manager's state, so concurrent tasks never
/// touch one another's decisions; the manager applies each outcome when it
/// arrives. The caller holds the Computer's lifecycle lock for the whole task.
async fn run_computer_tick(
    server: Arc<SpaceServer>,
    runtime: Arc<WorkerRuntime>,
    tick: ComputerTick,
) -> ComputerTickOutcome {
    // While the durable archive ledger is unknown, creating or starting a
    // Worker could bind an archived Workspace's old data (or an empty PVC) as
    // if it were active. Fail closed until the manager's ledger sync recovers.
    if runtime.archive_ledger_unknown() {
        let demand = demanded(&server, &runtime, tick.computer);
        return ComputerTickOutcome {
            computer: tick.computer,
            provisioned: tick.provisioned,
            running: tick.running && !tick.reconcile_pending,
            stopped: tick.stopped,
            last_work_active: tick.last_work_active,
            phase: Some(if demand {
                WorkerPhase::Starting
            } else {
                WorkerPhase::Asleep
            }),
            start_attempted: None,
            error: None,
            gone: false,
            skipped: false,
            ensured: tick.ensured && !tick.reconcile_pending,
            queue: QueueChange::None,
            pressure_evicted: false,
        };
    }
    // The archive lifecycle owns a Computer that is archiving, archived, or
    // restoring, and may begin an archive for an idle active Computer whose
    // deadline is due. Otherwise the normal Worker decisions run unchanged.
    if let Some(outcome) = archive::tick(&server, &runtime, &tick).await {
        return outcome;
    }
    let ComputerTick {
        computer,
        workspace,
        mut provisioned,
        mut running,
        mut stopped,
        mut last_work_active,
        reconcile_pending,
        mut held,
        interactive_active,
        active,
        last_start,
        now,
        always_on,
        idle,
        watcher_idle,
        ensured: ensured_before,
        queue_active,
        queued_cluster,
        queued_since_ms,
        pressure_evict,
    } = tick;
    let pressure = runtime.capacity_pressure();
    let pressure_active = matches!(pressure, CapacityPressure::High | CapacityPressure::Full);
    let (effective_idle, effective_watcher_idle) = effective_idle_windows(
        idle,
        watcher_idle,
        pressure,
        computer,
        runtime.config.jitter_enabled,
    );
    let mut ensured = ensured_before && !reconcile_pending && !stopped;
    // Interactive work can arrive and finish between two manager passes (a
    // 50ms command, a screen look, a background process registration): its
    // recorded time is part of the work clock even when no tick saw `active`,
    // and its own clock drives the longer interactive idle deadline.
    let mut last_interactive_active = runtime.last_interactive_activity(computer);
    last_work_active = last_work_active.max(last_interactive_active);
    // A manual Wake's hold that ran out while this task waited is no longer
    // demand. The hold is not interactive work: activity from before the Wake
    // must not extend the run past the hold, even when a quiet Watcher check
    // ran during it. Clearing the interactive time persists the reset in the
    // runtime, so the old mark is not absorbed again on the next pass and a
    // failed stop retries immediately. Capacity pressure shortens the hold
    // while no interactive work or screen viewer protects it.
    let mut ended_hold = runtime.take_expired_hold(computer, now);
    // Capacity pressure may shorten a manual hold only on an online, awake,
    // hot-idle Worker this pass actually chose to reclaim. A Computer that is
    // asleep, starting, queued, pulling its image, restoring its Workspace,
    // or serving work keeps its hold: its wake must not cancel itself before
    // the Worker is even up.
    if ended_hold.is_none()
        && pressure_evict
        && server.links.online(computer)
        && !active_now(&server, &runtime, computer)
        && runtime.phase(computer) == WorkerPhase::Awake
        && !runtime.pulling(computer)
        && !runtime.is_workspace_restoring(computer)
        // A Computer that just came online for a background wake is inside its
        // ready window: pressure may not shorten the hold before the wake's
        // Chat had its one turn.
        && !runtime.in_ready_grace(computer, now)
        && let Some(limit) = pressure_hold_limit(pressure)
    {
        ended_hold = runtime.take_pressure_expired_hold(computer, now, limit);
    }
    if let Some(started) = ended_hold {
        held = false;
        if last_interactive_active.is_none_or(|last| last < started) {
            runtime.clear_interactive_activity_before(computer, started);
            last_interactive_active = runtime.last_interactive_activity(computer);
        }
        if last_work_active.is_none_or(|last| last < started) {
            last_work_active = None;
        }
    }
    let mut created_now = false;
    let mut phase = None;
    let mut start_attempted = None;
    let mut error = None;
    let mut waiting_pull = false;
    let mut queue = QueueChange::None;
    let mut pressure_evicted = false;
    // A stop outside the manager records the reconcile mark but leaves the
    // manager's `running` and `last_start` from before it. This tick must not
    // treat the Worker as still up: a channel that has not dropped yet would
    // take the `running && online` shortcut, and the old `last_start` would
    // hold off the restart by its backoff. The mark is the evidence the
    // container is down, so the tick starts it again.
    if reconcile_pending {
        running = false;
    }
    // A background seat that ran out on its own is no longer demand: it is
    // cleared here so this pass settles the Computer through the ordinary
    // "demand ended while queued" path and releases a Pending Pod it created.
    // The seat keeps the demand, and with it the original `queued_since_ms`,
    // alive while a Chat talks in the foreground; it is not interactive work.
    let expired_seat = runtime.take_expired_background_wake(computer, now);
    let background_seat = !expired_seat && runtime.has_background_wake(computer);
    let demand = always_on || active || held || background_seat;
    // A Computer that came online for a background wake enters its ready
    // window, so High/Full pressure cannot reclaim it before the wake's one
    // Chat turn runs. Skip when the Worker is draining or marked for reconcile
    // (stopping externally while its channel is still closing). The wakes go
    // to their Chats off this task: the record append must not run while the
    // Computer's lifecycle lock is held.
    if !reconcile_pending
        && !runtime.is_draining(computer)
        && let Some(wakes) = super::computer_ready::observe_ready(
            &runtime,
            computer,
            now,
            server.links.online(computer),
        )
    {
        let server = Arc::clone(&server);
        tokio::spawn(async move {
            super::computer_ready::enqueue_wakes(&server, wakes).await;
        });
    }
    let create_held = runtime
        .create_after(computer)
        .is_some_and(|after| now < after);

    // Demand that ends while the Worker still waits for a Supervisor slot
    // leaves no reason to keep polling. Clear the queue state at once, settle
    // Asleep, and release any Pending Pod the Supervisor created for cluster
    // capacity; a User's Stop already stopped it, so only an owed cleanup
    // after a failed stop retries.
    let queue_state = queue_active || runtime.phase(computer) == WorkerPhase::Queued;
    if !demand && queue_state {
        let already_stopped = reconcile_pending && runtime.phase(computer) == WorkerPhase::Asleep;
        let mut pending_cleanup = false;
        if (running || queued_cluster) && !already_stopped {
            match supervised(computer, "stop", runtime.stop_worker(computer)).await {
                Ok(()) => {
                    running = false;
                    stopped = true;
                    ensured = false;
                    archive::note_stop(&server, &runtime, computer).await;
                }
                Err(failure) => {
                    error = Some(failure);
                    pending_cleanup = true;
                }
            }
        } else if already_stopped {
            running = false;
            stopped = true;
            ensured = false;
        } else {
            ensured = false;
        }
        return ComputerTickOutcome {
            computer,
            provisioned,
            running,
            stopped,
            last_work_active,
            phase: Some(WorkerPhase::Asleep),
            start_attempted: None,
            error,
            gone: false,
            skipped: false,
            ensured,
            queue: QueueChange::Cancelled { pending_cleanup },
            pressure_evicted: false,
        };
    }

    // Hosted Compute revoked this Computer's eligibility. It takes no new
    // Worker, and the one it still has stops once its last Action finished or
    // the grace window ended.
    if runtime.is_draining(computer) {
        return drain_computer_tick(
            &server,
            &runtime,
            computer,
            provisioned,
            running,
            stopped,
            last_work_active,
            always_on,
            now,
            queued_cluster,
        )
        .await;
    }

    // A Worker that is already online after a Space restart or failover is
    // adopted, not re-created: the Supervisor still runs the container the
    // previous owner provisioned, and leaving it unaccounted would bill it
    // forever. The adoption starts its idle clock; it is no longer exempt from
    // the normal stop. A reconnecting Worker is not a boot a silent Watcher
    // check caused: it was already running before the restart and may carry a
    // User's session, so it keeps the full interactive idle window.
    if !provisioned && server.links.online(computer) {
        provisioned = true;
        running = true;
        stopped = false;
        last_work_active = Some(now);
        last_interactive_active = Some(now);
        phase = Some(WorkerPhase::Awake);
        runtime.mark_interactive(computer);
        archive::note_awake(&server, &runtime, computer).await;
    }

    if !provisioned {
        // Strictly lazy provisioning: a Computer that was never provisioned,
        // has no demand, and has no online Worker asks the Supervisor for
        // nothing. It stays asleep until a Run, a Wake, a screen, or
        // `always_on` needs it, instead of paying for an idle container.
        if !demand && !server.links.online(computer) {
            return ComputerTickOutcome {
                computer,
                provisioned,
                running,
                stopped,
                last_work_active,
                phase: Some(WorkerPhase::Asleep),
                start_attempted,
                error,
                gone: false,
                skipped: false,
                ensured: false,
                queue: QueueChange::None,
                pressure_evicted: false,
            };
        }
        if create_held {
            // The Supervisor asked for a wait before its next create. A
            // demand or link event inside that window must not drive another
            // request, so the tick answers from the pull state alone.
            return ComputerTickOutcome {
                computer,
                provisioned,
                running,
                stopped,
                last_work_active,
                phase: Some(if demand {
                    WorkerPhase::Starting
                } else {
                    WorkerPhase::Asleep
                }),
                start_attempted,
                error,
                gone: false,
                skipped: false,
                ensured: false,
                queue: QueueChange::None,
                pressure_evicted: false,
            };
        }
        // A refused create must not ask the Supervisor at all: the Worker
        // would be paid for from a credit or a policy that already said no.
        if demand && let Some(refusal) = compute_admission(&server, &runtime, computer).await {
            refuse_compute_start(&runtime, computer, refusal);
            return refused_outcome(
                &server,
                computer,
                provisioned,
                running,
                stopped,
                last_work_active,
            );
        }
        if demand && !server.links.online(computer) {
            runtime.set_phase(computer, WorkerPhase::Starting);
        }
        match token_for(&server, computer).await {
            Ok(token) => {
                match supervised_create(
                    computer,
                    "create",
                    runtime.create(computer, &workspace, &token),
                )
                .await
                {
                    Ok(CreateOutcome::Created) => {
                        provisioned = true;
                        created_now = true;
                        ensured = true;
                        runtime.clear_start_failure(computer);
                        // A create makes the stopped container current: the
                        // stop's reconcile mark is settled here too, or the
                        // next tick would force a start against a Worker this
                        // create just started and send a second `/start`.
                        runtime.reconciled(computer);
                    }
                    Ok(CreateOutcome::ImagePulling { .. }) => {
                        // The Worker image is downloading. Reporting no error
                        // keeps the wait quiet until the pull ends, and the
                        // runtime's retry deadline holds off the next create.
                        phase = Some(if demand {
                            WorkerPhase::Starting
                        } else {
                            WorkerPhase::Asleep
                        });
                    }
                    Ok(CreateOutcome::PullFailed(failure)) => {
                        error = Some(failure);
                        phase = Some(WorkerPhase::Asleep);
                    }
                    Err(failure) => {
                        if demand {
                            runtime.record_start_failure(computer, &failure);
                        }
                        error = Some(failure);
                        phase = Some(WorkerPhase::Asleep);
                    }
                }
            }
            Err(failure) => {
                if demand {
                    runtime.record_start_failure(computer, &failure);
                }
                error = Some(failure);
                phase = Some(WorkerPhase::Asleep);
            }
        }
        if !provisioned {
            return ComputerTickOutcome {
                computer,
                provisioned,
                running,
                stopped,
                last_work_active,
                phase,
                start_attempted,
                error,
                gone: false,
                skipped: false,
                ensured: false,
                queue: QueueChange::None,
                pressure_evicted: false,
            };
        }
    }

    // A background seat is demand like a Wake: the Computer must keep asking
    // the Supervisor for its place (renewing the same `queued_since_ms`) even
    // though no Run holds it. Only real work refreshes the clocks below, so a
    // seat alone never extends the interactive idle window.
    if demand {
        // Work, a watched screen, or a User's wake keeps the Desktop up. Only
        // real work refreshes the idle clock: a manual Wake's hold keeps the
        // Worker up for its window, it does not extend that window with an
        // idle timer of its own.
        if always_on || active {
            last_work_active = Some(now);
        }
        // Interactive work refreshes its own clock until it ends, so a long
        // Run or screen keeps the full idle window afterwards. A quiet Watcher
        // check refreshes only the work clock above and never this one: a
        // check without changes cannot hold the Desktop open for interactive
        // idle.
        if always_on || interactive_active {
            runtime.mark_interactive(computer);
        }
        stopped = false;
        // A worker that slept may predate the current image or resources.
        // Reconcile before the wake: the Supervisor reuses a matching
        // container and replaces a stopped one on the same Workspace, so a
        // rebuilt image reaches this Computer without touching its files.
        // A stop can come from the manager, a User, or an Admin; `stop` marks
        // the Computer either way. The mark survives a Wake that sets the
        // phase to starting, so the next start always compares the container
        // with the current image and resources. A Worker whose wake cycle
        // already ensured it skips this step on every queued retry.
        let ensure_needed = !created_now && !ensured && (reconcile_pending || !running);
        if ensure_needed && let Some(refusal) = compute_admission(&server, &runtime, computer).await
        {
            refuse_compute_start(&runtime, computer, refusal);
            return refused_outcome(
                &server,
                computer,
                provisioned,
                running,
                stopped,
                last_work_active,
            );
        }
        let mut ensure_ready = true;
        if ensure_needed && create_held {
            // The image pull this ensure is waiting on is still running. The
            // container may be replaced when it lands, so starting the old one
            // now would put the wrong image back in service.
            waiting_pull = true;
            ensured = false;
            ensure_ready = false;
        } else if ensure_needed {
            if !server.links.online(computer) {
                runtime.set_phase(computer, WorkerPhase::Starting);
            }
            match token_for(&server, computer).await {
                Ok(token) => {
                    match supervised_create(
                        computer,
                        "ensure",
                        runtime.create(computer, &workspace, &token),
                    )
                    .await
                    {
                        Ok(CreateOutcome::Created) => {
                            runtime.clear_start_failure(computer);
                            runtime.reconciled(computer);
                            ensured = true;
                        }
                        Ok(CreateOutcome::ImagePulling { .. }) => {
                            // The image is downloading again; the next pass
                            // creates or checks the container when it lands.
                            waiting_pull = true;
                            ensured = false;
                            ensure_ready = false;
                        }
                        Ok(CreateOutcome::PullFailed(failure)) => {
                            error = Some(failure);
                            ensured = false;
                            ensure_ready = false;
                        }
                        Err(failure) => {
                            runtime.record_start_failure(computer, &failure);
                            error = Some(failure);
                            ensured = false;
                            ensure_ready = false;
                        }
                    }
                }
                Err(failure) => {
                    runtime.record_start_failure(computer, &failure);
                    error = Some(failure);
                    ensured = false;
                    ensure_ready = false;
                }
            }
        }
        if !ensure_ready {
            phase = Some(if waiting_pull && demand {
                WorkerPhase::Starting
            } else {
                WorkerPhase::Asleep
            });
        } else {
            let online = server.links.online(computer);
            if running && online {
                // A healthy Worker receives no Supervisor request at all: one
                // online channel is the only evidence a running container
                // needs. The phase still follows the channel every tick.
                runtime.clear_wake_failures(computer);
                phase = Some(WorkerPhase::Awake);
                queue = QueueChange::Clear;
            } else if !running
                || last_start
                    .is_none_or(|attempt| now.duration_since(attempt) >= START_RETRY_BACKOFF)
            {
                if let Some(refusal) = compute_admission(&server, &runtime, computer).await {
                    refuse_compute_start(&runtime, computer, refusal);
                    return refused_outcome(
                        &server,
                        computer,
                        provisioned,
                        running,
                        stopped,
                        last_work_active,
                    );
                }
                // A first start, a recovery after a failed start, or a
                // container that died outside this manager is healed here. A
                // Worker that is still connecting is not asked every tick.
                // The phase is published from this tick's outcome rather than
                // written before the Supervisor answers: a queue-full `503`
                // must leave the Computer stably Asleep instead of flapping
                // Starting <-> Asleep on every retry.
                let priority = effective_start_priority(&server, &runtime, computer);
                let fair_key = computer_owner(&server, computer).map(|owner| owner.to_string());
                start_attempted = Some(now);
                let mut heal = true;
                loop {
                    match start_attempt(
                        &runtime,
                        computer,
                        priority,
                        fair_key.as_deref(),
                        queued_since_ms,
                    )
                    .await
                    {
                        StartAttempt::Started { pressure: reported } => {
                            if let Some(reported) = reported {
                                runtime.set_capacity_pressure(reported);
                            }
                            runtime.clear_wake_failures(computer);
                            running = true;
                            stopped = false;
                            ensured = true;
                            phase = Some(if server.links.online(computer) {
                                WorkerPhase::Awake
                            } else {
                                WorkerPhase::Starting
                            });
                            queue = QueueChange::Clear;
                            archive::note_awake(&server, &runtime, computer).await;
                            break;
                        }
                        StartAttempt::Queued {
                            retry_after,
                            pressure: reported,
                            reason,
                        } => {
                            runtime.set_capacity_pressure(reported);
                            running = false;
                            stopped = false;
                            phase = Some(WorkerPhase::Queued);
                            queue = QueueChange::Queued {
                                retry_after,
                                cluster: reason.as_deref() == Some("cluster_capacity"),
                                priority,
                            };
                            break;
                        }
                        StartAttempt::CapacityExhausted(message) => {
                            runtime.record_queue_rejected(computer, &message);
                            // A full queue cannot honour a background seat: the
                            // Chat it belongs to would wait behind a slot that
                            // is not coming, so the seat and its wakes go and
                            // the Computer settles Asleep.
                            runtime.clear_background_wakes(computer);
                            running = false;
                            stopped = false;
                            // A full queue is platform contention. A manual
                            // Wake is the only thing holding this Computer:
                            // end it cleanly so the User can retry, without a
                            // retry loop. `always_on` or live work keeps its
                            // demand and backs off exponentially instead.
                            if held && !always_on && !active {
                                runtime.clear_hold(computer);
                            } else {
                                error = Some(message);
                            }
                            phase = Some(WorkerPhase::Asleep);
                            queue = QueueChange::Clear;
                            break;
                        }
                        StartAttempt::MissingContainer(_) if heal => {
                            // The container was removed outside this manager
                            // (e.g. Docker prune or Pod eviction). Self-heal
                            // inline once before reporting a start failure so
                            // waiting Runs are not aborted on a recoverable 404.
                            heal = false;
                            let recreated = match token_for(&server, computer).await {
                                Ok(token) => {
                                    supervised_create(
                                        computer,
                                        "create",
                                        runtime.create(computer, &workspace, &token),
                                    )
                                    .await
                                }
                                Err(failure) => Err(failure),
                            };
                            match recreated {
                                Ok(CreateOutcome::Created) => {
                                    runtime.clear_start_failure(computer);
                                    runtime.reconciled(computer);
                                    provisioned = true;
                                    ensured = true;
                                    continue;
                                }
                                Ok(CreateOutcome::ImagePulling { .. }) => {
                                    waiting_pull = true;
                                    provisioned = false;
                                    running = false;
                                    ensured = false;
                                    phase = Some(if demand {
                                        WorkerPhase::Starting
                                    } else {
                                        WorkerPhase::Asleep
                                    });
                                    queue = QueueChange::Clear;
                                    break;
                                }
                                Ok(CreateOutcome::PullFailed(failure)) => {
                                    provisioned = false;
                                    running = false;
                                    ensured = false;
                                    phase = Some(WorkerPhase::Asleep);
                                    error = Some(failure);
                                    queue = QueueChange::Clear;
                                    break;
                                }
                                Err(failure) => {
                                    runtime.record_start_failure(computer, &failure);
                                    provisioned = false;
                                    running = false;
                                    stopped = false;
                                    ensured = false;
                                    phase = Some(WorkerPhase::Asleep);
                                    error = Some(failure);
                                    queue = QueueChange::Clear;
                                    break;
                                }
                            }
                        }
                        StartAttempt::MissingContainer(message) | StartAttempt::Failed(message) => {
                            runtime.record_start_failure(computer, &message);
                            phase = Some(WorkerPhase::Asleep);
                            // Forget the provisioning so a future tick reconciles
                            // the container with the Supervisor before starting.
                            provisioned = false;
                            running = false;
                            stopped = false;
                            ensured = false;
                            error = Some(message);
                            queue = QueueChange::Clear;
                            break;
                        }
                    }
                }
            } else {
                phase = Some(WorkerPhase::Starting);
            }
        }
    } else if !stopped
        && (provisioned || running)
        // A ready window blocks pressure reclamation only: with normal
        // capacity the ordinary idle policy still sleeps an unused Worker.
        && (!pressure_active || (pressure_evict && !runtime.in_ready_grace(computer, now)))
        && is_worker_idle(
            now,
            last_work_active,
            last_interactive_active,
            effective_idle,
            effective_watcher_idle,
        )
    {
        // Demand or interactive work may have appeared after this pass read
        // it: a Wake, a viewer, a held screen, queued work, or a short
        // interactive command that has already completed. Stopping would take
        // the Desktop away from it, so re-read the live demand and both clocks
        // immediately before the stop; a new interactive mark also re-arms the
        // full interactive window. A naturally expired Wake already reset the
        // old clocks above, so anything read here arrived after it.
        last_interactive_active = runtime.last_interactive_activity(computer);
        if let Some(activity) = last_interactive_active {
            last_work_active = last_work_active.max(Some(activity));
        }
        if demanded(&server, &runtime, computer) {
            last_work_active = Some(now);
            if live_interactive_demand(&server, &runtime, computer) {
                runtime.mark_interactive(computer);
            }
        } else if is_worker_idle(
            now,
            last_work_active,
            last_interactive_active,
            effective_idle,
            effective_watcher_idle,
        ) {
            // The idle path must not end a manual hold: a Wake that lands
            // while this Supervisor call is in flight still has to wake the
            // Worker on the next pass. Explicit stops go through `stop`.
            match supervised(computer, "stop", runtime.stop_worker(computer)).await {
                Ok(()) => {
                    stopped = true;
                    running = false;
                    ensured = false;
                    queue = QueueChange::Clear;
                    archive::note_stop(&server, &runtime, computer).await;
                    if pressure_active {
                        crate::metrics::install().worker_pressure_eviction();
                        pressure_evicted = pressure_evict;
                    }
                }
                Err(failure) => {
                    // A failed stop leaves the container in place. Removing
                    // the provisioning would make the next tick ask for a
                    // create while the Supervisor still has that container,
                    // and the create/409 avalanche is worse than retrying the
                    // stop: the next tick still finds it idle and tries again.
                    error = Some(failure);
                }
            }
        }
    }

    // A created Worker with no demand is not a starting Desktop, and a failed
    // first create is not one either: settle the phase instead of leaving the
    // Starting mark a pull made earlier. A queued Worker keeps its queue phase
    // until its next poll answers.
    if !running && phase != Some(WorkerPhase::Queued) {
        phase = Some(if waiting_pull && demand {
            WorkerPhase::Starting
        } else {
            WorkerPhase::Asleep
        });
    }

    ComputerTickOutcome {
        computer,
        provisioned,
        running,
        stopped,
        last_work_active,
        phase,
        start_attempted,
        error,
        gone: false,
        skipped: false,
        ensured,
        queue,
        pressure_evicted,
    }
}

/// Returns the Hosted Computers and the Workspace each one mounts.
///
/// This is the pass-wide inventory. A single manager task checks demand for
/// its own Computer with [`active_now`] instead: building every Workspace for
/// every Computer would make a pass quadratic on a Space with many Computers.
pub(crate) fn snapshot(server: &SpaceServer) -> Vec<(Id, String)> {
    let Ok(state) = server.state.read() else {
        return Vec::new();
    };
    let Ok(runtime) = server.runtime.lock() else {
        return Vec::new();
    };
    state
        .computers
        .values()
        .filter(|computer| computer.kind == "hosted")
        .map(|computer| {
            (
                computer.id,
                runtime
                    .hosted_workspace(computer.id)
                    .map(|workspace| workspace.to_string_lossy().into_owned())
                    .unwrap_or_else(|| workspace_path(Some(&server.space_id), computer.id)),
            )
        })
        .collect()
}

/// Whether this Computer has work or a User's screen right now.
///
/// A manager task reads this under the Computer's lifecycle lock. An
/// unreadable record counts as work (see [`live_run_demand`]), and the idle
/// path re-reads [`demanded`] immediately before it stops.
fn active_now(server: &SpaceServer, runtime: &WorkerRuntime, computer: Id) -> bool {
    // An active managed process session is demand: a dev server or a long
    // build must not sleep the Worker underneath it.
    if server.process_sessions().active(computer) > 0 {
        return true;
    }
    computer_active(
        &server.screens,
        live_run_demand(server, runtime, computer),
        computer,
    )
}

/// Whether both idle deadlines passed: no work for the short Watcher window
/// and no interactive work for the full interactive window.
///
/// The two clocks are independent. A quiet Watcher check refreshes only the
/// work clock, so periodic checks cannot keep a Desktop up past the
/// interactive window of its last real interactive work; a long interactive
/// Run or screen keeps the interactive clock current on every pass, so its
/// full window starts when it ends rather than when it began.
fn is_worker_idle(
    now: Instant,
    last_work_active: Option<Instant>,
    last_interactive_active: Option<Instant>,
    idle: Duration,
    watcher_idle: Duration,
) -> bool {
    let work_idle =
        last_work_active.is_none_or(|last| now.saturating_duration_since(last) >= watcher_idle);
    let interactive_idle =
        last_interactive_active.is_none_or(|last| now.saturating_duration_since(last) >= idle);
    work_idle && interactive_idle
}

/// Whether a Run that still exists in the record holds this Computer's demand.
///
/// A Run's runtime holds its demand guard until its pump drops it, which can
/// land one manager pass after the record ended the Run (a forced stop cancels
/// the Run first). A guard whose Run is no longer running is not work: the
/// manager must not start a Worker for it, or a force stop would undo itself.
/// The projection, not the guard, is authoritative here because the guard's
/// lifetime trails the record by one pump cycle.
fn live_run_demand(server: &SpaceServer, runtime: &WorkerRuntime, computer: Id) -> bool {
    runs_running(server, runtime.demanding_runs(computer))
}

/// Whether this Computer has live interactive demand: a running interactive
/// Run, a watched or held screen, or an active background process.
///
/// A quiet Watcher check is not interactive: it keeps the Worker up while it
/// runs but never refreshes the interactive idle clock. A background queue
/// seat is demand as well, but it is deliberately not interactive work: it
/// must keep the Computer polling the Supervisor queue (see [`demanded`])
/// without refreshing `last_interactive_activity` or extending the
/// interactive idle window, or an unused seat would hold the Worker up past
/// its own expiry.
fn live_interactive_demand(server: &SpaceServer, runtime: &WorkerRuntime, computer: Id) -> bool {
    // A managed or background process — a dev server or a long build — is
    // interactive work a person can follow.
    if server.process_sessions().active(computer) > 0 {
        return true;
    }
    computer_active(
        &server.screens,
        runs_running(server, runtime.demanding_interactive_runs(computer)),
        computer,
    )
}

/// The priority one Worker's live demand deserves.
///
/// Interactive work (a running interactive Run, a managed background process,
/// a watched or held screen) or a live manual hold is P0; `always_on` and
/// unattended Automation without interactive demand are P1. A background
/// queue seat is P0 too: it carries the queue place a User's Run had already
/// earned, so the Supervisor must not demote it while the Chat talks in the
/// foreground. This mirrors the priority the tick sends on `start`, so a
/// queued Worker can detect when its live demand rose above what the
/// Supervisor last heard.
fn effective_start_priority(
    server: &SpaceServer,
    runtime: &WorkerRuntime,
    computer: Id,
) -> StartPriority {
    if live_interactive_demand(server, runtime, computer)
        || runtime.held(computer)
        || runtime.has_background_wake(computer)
    {
        StartPriority::Interactive
    } else {
        StartPriority::Unattended
    }
}

/// Orders start priorities from least to most urgent (P1 before P0).
fn start_priority_rank(priority: StartPriority) -> u8 {
    match priority {
        StartPriority::Unattended => 0,
        StartPriority::Interactive => 1,
    }
}

/// Whether any of `runs` is still the projected Running Run in the record.
fn runs_running(server: &SpaceServer, runs: Vec<Id>) -> bool {
    if runs.is_empty() {
        // The common case: no guard at all, so no record read.
        return false;
    }
    let Ok(state) = server.state.read() else {
        // An unreadable record cannot prove the guard stale; keep the Worker
        // rather than stop one a live Run still needs.
        return true;
    };
    runs.into_iter().any(|run| {
        state
            .runs
            .get(&run)
            .is_some_and(|view| view.status == RunStatus::Running)
    })
}

/// Whether the record still holds this Computer.
///
/// A manager task captures its snapshot before it waits for the Computer's
/// lifecycle lock, so a deletion can commit while it is queued. It reads this
/// after acquiring the lock and never creates a Worker for a gone Computer.
fn computer_exists(server: &SpaceServer, computer: Id) -> bool {
    server
        .state
        .read()
        .map_or(true, |state| state.computers.contains_key(&computer))
}

/// The Computers whose reset reconciliation owns their lifecycle.
fn resetting_computers(server: &SpaceServer, runtime: &WorkerRuntime) -> Vec<Id> {
    let mut resetting: Vec<Id> = server
        .runtime
        .lock()
        .map(|runtime| runtime.resetting_computers.iter().copied().collect())
        .unwrap_or_default();
    resetting.extend(runtime.tracked_reset_computers());
    resetting.sort_unstable();
    resetting.dedup();
    resetting
}

/// Whether this Computer has live demand that must keep its Worker up.
///
/// The manager reads it again immediately before an idle stop: a Run, a
/// watcher, a held screen, or a Wake can appear after the pass's snapshot. A
/// background queue seat is demand of its own: it keeps the Computer queued
/// (and polling) without a Run behind it, while [`live_interactive_demand`]
/// keeps it out of the interactive clocks.
/// An unreadable state is not evidence of idleness, so it keeps the Worker.
fn demanded(server: &SpaceServer, runtime: &WorkerRuntime, computer: Id) -> bool {
    runtime.always_on()
        || runtime.held(computer)
        // A session holds the Worker the way a Run does: it has work to lose.
        || server.process_sessions().active(computer) > 0
        || computer_active(
            &server.screens,
            live_run_demand(server, runtime, computer),
            computer,
        )
        || runtime.has_background_wake(computer)
}

/// Reads or creates the one Computer token a worker keeps.
async fn token_for(server: &SpaceServer, computer: Id) -> Result<String, String> {
    let token = server
        .secrets
        .worker_token(computer)
        .await
        .map_err(|error| format!("the worker credential is unavailable: {error}"))?;
    server
        .identity
        .ensure_computer_token(computer, &token)
        .await
        .map_err(|_| "the worker identity cannot be saved".to_owned())?;
    Ok(token)
}

/// Runs one Supervisor request inside a span and records its outcome.
async fn supervised<F, T>(computer: Id, operation: &'static str, future: F) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    use tracing::Instrument as _;

    let span = worker_operation_span(computer, operation);
    let result = future.instrument(span.clone()).await;
    record_worker_operation(
        &span,
        computer,
        operation,
        result.as_ref().err().map(String::as_str),
        true,
    );
    result
}

/// Runs one Supervisor `start` request inside a span and records its outcome.
async fn supervised_start<F>(computer: Id, future: F) -> Result<StartOutcome, StartError>
where
    F: std::future::Future<Output = Result<StartOutcome, StartError>>,
{
    use tracing::Instrument as _;

    let span = worker_operation_span(computer, "start");
    let result = future.instrument(span.clone()).await;
    // A full queue is an expected contention answer that the manager backs
    // off from; warn only for real start failures so a sustained busy queue
    // does not spam the log. The metric still counts the failed request.
    let warn_on_failure = !matches!(&result, Err(StartError::CapacityExhausted(_)));
    record_worker_operation(
        &span,
        computer,
        "start",
        result.as_ref().err().map(StartError::message),
        warn_on_failure,
    );
    result
}

/// Runs one Worker create inside the operation span.
///
/// A coded pull failure is an `Ok` for the caller, which reports it to a
/// waiting viewer, but the download itself failed: the operation metric and
/// log count it as a failure, like any other failed create.
async fn supervised_create<F>(
    computer: Id,
    operation: &'static str,
    future: F,
) -> Result<CreateOutcome, String>
where
    F: std::future::Future<Output = Result<CreateOutcome, String>>,
{
    use tracing::Instrument as _;

    let span = worker_operation_span(computer, operation);
    let result = future.instrument(span.clone()).await;
    let error = match &result {
        Ok(CreateOutcome::PullFailed(message)) => Some(message.as_str()),
        Err(message) => Some(message.as_str()),
        Ok(CreateOutcome::Created | CreateOutcome::ImagePulling { .. }) => None,
    };
    record_worker_operation(&span, computer, operation, error, true);
    result
}

/// Opens the span one Supervisor operation is recorded under.
fn worker_operation_span(computer: Id, operation: &'static str) -> tracing::Span {
    tracing::info_span!(
        target: "neha::worker",
        "worker.operation",
        computer_id = %computer,
        operation,
        otel.kind = "client",
    )
}

/// Records one finished Supervisor operation and whether it failed.
fn record_worker_operation(
    span: &tracing::Span,
    computer: Id,
    operation: &'static str,
    error: Option<&str>,
    warn_on_failure: bool,
) {
    let failed = error.is_some();
    crate::metrics::install().worker_operation(operation, if failed { "failed" } else { "ok" });
    span.in_scope(|| {
        if let Some(error) = error {
            let error_message = scrub_error(error);
            if warn_on_failure {
                tracing::warn!(
                    target: "neha::worker",
                    event = "worker.operation",
                    computer_id = %computer,
                    operation,
                    outcome = "failed",
                    error_message = error_message.as_str(),
                    "a worker operation failed"
                );
            } else {
                tracing::debug!(
                    target: "neha::worker",
                    event = "worker.operation",
                    computer_id = %computer,
                    operation,
                    outcome = "failed",
                    error_message = error_message.as_str(),
                    "a worker operation finished"
                );
            }
        } else {
            tracing::debug!(
                target: "neha::worker",
                event = "worker.operation",
                computer_id = %computer,
                operation,
                outcome = "ok",
                "a worker operation finished"
            );
        }
    });
}

/// Emits a scrubbed `worker.fail` warning when the error is new, changed, or
/// has persisted past [`WARN_REPEAT_INTERVAL`].
fn warn_rate_limited(
    warned: &mut HashMap<Id, (String, Instant)>,
    computer: Id,
    error: &str,
    now: Instant,
) {
    let scrubbed = scrub_error(error);
    let should_warn = match warned.get(&computer) {
        None => true,
        Some((last_error, last_at)) => {
            last_error != &scrubbed || now.duration_since(*last_at) >= WARN_REPEAT_INTERVAL
        }
    };
    if should_warn {
        tracing::warn!(
            target: "neha::worker",
            event = "worker.fail",
            computer_id = %computer,
            operation = "worker",
            error_message = scrubbed.as_str(),
            "a worker operation failed"
        );
        warned.insert(computer, (scrubbed, now));
    }
}

#[cfg(test)]
mod test_support;

#[cfg(test)]
mod tests;
