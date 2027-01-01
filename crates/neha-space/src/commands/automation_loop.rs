//! App entry for Automation startup scans and the deadline watcher.
//!
//! Scheduling rules, limits, and idempotent firing live in
//! [`neha_bot::automation`]; this module owns the Space handle that scans at
//! startup, watches deadlines, wakes Bots, and stops with the hosting open.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::record::{
    Author, AutomationRemoved, AutomationStopped, AutomationTrigger, AutomationUpdate, Event,
    EventKind, RunFinished, RunOrigin, RunQueued,
};
use neha::time::Timestamp;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

use crate::commands::plane::CommandPlane;
use neha_bot::automation::{AutomationOps, fire_command, latest_due_with};
use neha_bot::run::RunDeps;
use neha_record::state::{AutomationView, RunStatus, State, StateAccess as _};

/// A gate the hosting open provides: true once the deployment stopped opening.
pub(crate) type StartupHalt = Arc<dyn Fn() -> bool + Send + Sync>;

/// Test-only synthetic wake Bot that reaches the startup wake gate.
#[cfg(feature = "test-support")]
static FORCED_STARTUP_WAKES: std::sync::Mutex<Option<std::collections::HashMap<Id, Vec<Id>>>> =
    std::sync::Mutex::new(None);

/// Test-only record of the Bots the startup scan woke, keyed by Space.
#[cfg(feature = "test-support")]
static STARTUP_WAKES: std::sync::Mutex<Option<std::collections::HashMap<Id, Vec<Id>>>> =
    std::sync::Mutex::new(None);

/// Test-only pauses at the startup wake gate.
#[cfg(feature = "test-support")]
static STARTUP_WAKE_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

/// Forces the next startup wake to carry one Bot into the wake gate.
#[cfg(feature = "test-support")]
pub(crate) fn force_startup_wake_for_test(space: Id, bot: Id) {
    FORCED_STARTUP_WAKES
        .lock()
        .expect("forced standing wake lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .entry(space)
        .or_default()
        .push(bot);
}

/// Pauses the next startup wake at its gate for one Space.
#[cfg(feature = "test-support")]
pub(crate) fn pause_startup_wake_for_test(space: Id) -> neha_record::pause::PauseGuard<Id> {
    STARTUP_WAKE_PAUSES.arm(space)
}

/// Returns the Bots the startup scan woke for one Space, and clears them.
#[cfg(feature = "test-support")]
pub(crate) fn startup_wakes_for_test(space: Id) -> Vec<Id> {
    STARTUP_WAKES
        .lock()
        .expect("startup wake record")
        .as_mut()
        .and_then(|records| records.remove(&space))
        .unwrap_or_default()
}

/// Pauses at the startup wake gate, when a test installed a pause.
#[cfg(feature = "test-support")]
async fn pause_startup_wake(space: Option<Id>) {
    if let Some(space) = space {
        STARTUP_WAKE_PAUSES.hit(&space).await;
    }
}

/// Takes the forced startup wake Bots for one Space.
#[cfg(feature = "test-support")]
fn take_forced_startup_wakes(space: Option<Id>) -> Vec<Id> {
    let Some(space) = space else {
        return Vec::new();
    };
    FORCED_STARTUP_WAKES
        .lock()
        .ok()
        .and_then(|mut forced| forced.as_mut().and_then(|forced| forced.remove(&space)))
        .unwrap_or_default()
}

/// Records one startup wake for the test assertion.
#[cfg(feature = "test-support")]
fn record_startup_wake(space: Option<Id>, bot: Id) {
    if let Some(space) = space {
        STARTUP_WAKES
            .lock()
            .expect("startup wake record")
            .get_or_insert_with(std::collections::HashMap::new)
            .entry(space)
            .or_default()
            .push(bot);
    }
}

/// Returns the Space identifier a test hook keys on.
#[cfg(feature = "test-support")]
fn startup_space(plane: &CommandPlane) -> Option<Id> {
    plane.space_id.parse().ok()
}

/// Returns whether a startup scan or watcher must stop before acting.
fn startup_stopped(plane: &CommandPlane, halt: Option<&StartupHalt>) -> bool {
    plane.is_closed() || plane.runs.draining() || halt.is_some_and(|halt| halt())
}

fn next_backoff(current: Duration) -> Duration {
    if current.is_zero() {
        Duration::from_secs(1)
    } else {
        (current * 2).min(Duration::from_secs(30))
    }
}

/// Remembers which Runs the watcher saw queued as Automation Runs.
///
/// A `RunFinished` event is published after the projection applied the end,
/// which retired the terminal Run out of Hot state. The watcher therefore
/// recognises an Automation Run from the `RunQueued` events it saw (and
/// from the active Run IDs each tick reads) instead of reading the record for
/// every finished Run. A lagged broadcast leaves `reliable` false until the
/// active set is rebuilt from the record and the retained backlog is drained,
/// so an unrecognised finish still consults the record while that backlog can
/// hold a missed queue event.
#[derive(Default)]
struct AutomationRunTracker {
    /// Automation Run IDs whose `RunFinished` has not arrived yet.
    active: HashSet<Id>,
    /// Whether the watcher has seen every Automation `RunQueued` event
    /// since its last active scan.
    reliable: bool,
    /// Whether a successful tick must rebuild the active set from the record
    /// before `reliable` may become true again.
    needs_resync: bool,
}

impl AutomationRunTracker {
    fn new() -> Self {
        Self {
            active: HashSet::new(),
            reliable: true,
            needs_resync: false,
        }
    }

    fn record_queued(&mut self, run: Id) {
        self.active.insert(run);
    }

    /// Removes one finished Run and reports whether it was a tracked Automation
    /// Run.
    fn finish(&mut self, run: Id) -> bool {
        self.active.remove(&run)
    }

    /// Adds the active Automation Run IDs a tick read. While a resync is
    /// still needed after a lag or unreadable `RunQueued`, the set is rebuilt
    /// from that authoritative read; once `needs_resync` is cleared, any later
    /// tick during backlog drain only extends the set so an in-flight Run
    /// whose `RunFinished` is still queued in the broadcast channel cannot be
    /// erased before its finish event arrives.
    ///
    /// This does not end the resync: a tick that fails after the read must
    /// still keep the tracker unreliable until [`Self::mark_resynced`].
    fn remember_active(&mut self, active_ids: &[Id]) {
        if self.needs_resync {
            self.active.clear();
        }
        self.active.extend(active_ids.iter().copied());
    }

    /// Marks the active-set rebuild complete after the whole tick succeeded.
    ///
    /// Clearing the resync only here means a failure after `remember_active`
    /// cannot let the next ignored event mark the tracker reliable.
    fn mark_resynced(&mut self) {
        self.needs_resync = false;
    }

    fn mark_lagged(&mut self) {
        self.reliable = false;
        self.needs_resync = true;
    }

    /// Marks the tracker synced once a successful tick has rebuilt the active
    /// set and the retained backlog is drained, so a later untracked
    /// `RunFinished` is known to be an ordinary Run again.
    fn mark_synced_when_drained(&mut self, drained: bool) {
        if !self.needs_resync && drained {
            self.reliable = true;
        }
    }
}

/// What one broadcast event did to the Automation watcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EventAction {
    /// The event needed no Automation pass.
    Ignored,
    /// An Automation tick ran and succeeded.
    Ticked,
}

/// Whether an event kind can change Automation, its schedule, or wake a
/// queued Automation Run.
///
/// `RunQueued` feeds [`AutomationRunTracker`] without a tick, and `RunFinished`
/// is classified separately so ordinary Run ends pay no lock or SQL.
fn event_requests_tick(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::AutomationAdded
            | EventKind::AutomationUpdated
            | EventKind::AutomationRemoved
            | EventKind::AutomationFired
            | EventKind::AutomationFingerprint
            | EventKind::AutomationAutoPaused
            | EventKind::AutomationStopped
            | EventKind::SpaceUpdated
            | EventKind::BotDeleted
            | EventKind::UserRemoved
            | EventKind::ComputerDeleted
            | EventKind::LabsFlagSet
    )
}

fn event_bot(event: &Event) -> Option<Id> {
    match event.author {
        Author::Bot(bot) => Some(bot),
        _ => None,
    }
}

/// What a finished Run asks of the Standing watcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FinishedRunInterest {
    /// The end cannot change Automation or release a queued slot.
    Ignore,
    /// An ordinary Run freed a slot for a queued Automation Run of its Bot.
    ReleaseSlot,
    /// The finished Run itself belongs to Automation.
    Automation,
    /// The lagged tracker cannot say; the record must name the Run.
    Lookup,
}

/// Classifies one `RunFinished` from the tracker, the broadcast state, and the
/// finished Run's Bot.
fn finished_run_interest(
    tracked: bool,
    reliable: bool,
    queued_for_bot: bool,
    work_for_bot: bool,
) -> FinishedRunInterest {
    if tracked {
        return FinishedRunInterest::Automation;
    }
    if reliable {
        return if queued_for_bot {
            FinishedRunInterest::ReleaseSlot
        } else {
            FinishedRunInterest::Ignore
        };
    }
    if queued_for_bot || work_for_bot {
        FinishedRunInterest::Lookup
    } else {
        FinishedRunInterest::Ignore
    }
}

fn has_queued_automation_run(state: &State, bot: Id) -> bool {
    state.runs.values().any(|run| {
        run.bot == bot && run.origin == RunOrigin::Automation && run.status == RunStatus::Queued
    })
}

fn has_automation_for_bot(state: &State, bot: Id) -> bool {
    state.automation.values().any(|work| work.bot == bot)
}

fn automation_present(plane: &CommandPlane) -> Result<bool, String> {
    let state = plane.state.read().map_err(|_| "state lock".to_owned())?;
    Ok(!state.automation.is_empty() || state.automation_active_count() > 0)
}

/// Backs off after one failed Automation pass and waits for the retry.
///
/// The caller keeps any Standing lock it holds across this wait, so the
/// failure path stays serialised with the tick it belongs to. `true` means the
/// Space started stopping and the caller must return.
async fn wait_after_failure(
    plane: &CommandPlane,
    stopping: &mut tokio::sync::broadcast::Receiver<()>,
    error: &str,
    message: &'static str,
    backoff: &mut Duration,
    pending_check_recovery: &mut bool,
) -> bool {
    *pending_check_recovery = true;
    *backoff = next_backoff(*backoff);
    tracing::warn!(target: "neha::automation", event = "automation.failed", error_message = %error, "{}", message);
    let retry = Timestamp::from_microseconds(
        plane.expiry.clock().now().as_microseconds()
            + i64::try_from(backoff.as_micros()).unwrap_or(i64::MAX),
    )
    .unwrap_or(Timestamp::UNIX_EPOCH);
    tokio::select! {
        _ = stopping.recv() => true,
        _ = plane.expiry.clock().sleep_until(retry) => false,
    }
}

/// Settles the watcher's retry and sync state after one event or tick attempt.
///
/// Only a successful tick clears the pending recovery and its backoff; an
/// ignored event leaves both for the next loop pass to recover. A failed
/// attempt changes nothing, and the tracker is only marked synced once a
/// successful tick rebuilt its active set and the broadcast backlog is
/// drained.
fn settle_watcher_result(
    result: Result<EventAction, String>,
    drained: bool,
    automation_runs: &mut AutomationRunTracker,
    backoff: &mut Duration,
    pending_check_recovery: &mut bool,
) -> Result<(), String> {
    let action = result?;
    if action == EventAction::Ticked {
        *backoff = Duration::ZERO;
        *pending_check_recovery = false;
    }
    automation_runs.mark_synced_when_drained(drained);
    Ok(())
}

/// Runs the startup scan and then the record-driven deadline watcher.
pub(crate) async fn spawn(
    plane: Arc<CommandPlane>,
    deps: RunDeps,
    stopping: broadcast::Receiver<()>,
) -> Result<JoinHandle<()>, String> {
    spawn_with_halt(plane, deps, stopping, None).await
}

/// Runs the startup scan behind a hosting stop gate, then the watcher.
///
/// The scan re-checks the gate before firing or waking Automation: an open
/// that a shutdown refuses must not start a Run pump on an unpublished runtime.
pub(crate) async fn spawn_with_halt(
    plane: Arc<CommandPlane>,
    deps: RunDeps,
    mut stopping: broadcast::Receiver<()>,
    halt: Option<StartupHalt>,
) -> Result<JoinHandle<()>, String> {
    if startup_stopped(&plane, halt.as_ref()) {
        return Ok(tokio::spawn(async {}));
    }
    let mut events = plane.events.subscribe();
    let mut deferred_wake_changes = plane.deferred_wake_changes();
    let mut automation_runs = AutomationRunTracker::new();
    {
        // The startup scan runs in the starting task; a spawn does not inherit
        // task-locals, so it enters its own command root here.
        crate::commands::command_root(async {
            if startup_stopped(&plane, halt.as_ref()) {
                return Ok::<(), String>(());
            }
            let _decision = plane.automation.lock.lock().await;
            let ops = plane.automation_ops();
            tick_with_halt(
                &plane,
                &deps,
                &ops,
                true,
                true,
                halt.as_ref(),
                &mut automation_runs,
            )
            .await
            .map_err(|error| error.to_string())?;
            Ok::<(), String>(())
        })
        .await?;
    }
    // A stop that began after the scan must not start the watcher either.
    if startup_stopped(&plane, halt.as_ref()) {
        return Ok(tokio::spawn(async {}));
    }
    Ok(tokio::spawn(crate::commands::command_root(async move {
        let mut backoff = Duration::ZERO;
        let mut pending_check_recovery = false;
        loop {
            if startup_stopped(&plane, halt.as_ref()) {
                return;
            }
            let now = plane.expiry.clock().now();
            let next = if pending_check_recovery {
                Some(now)
            } else {
                next_wake(&plane, now).await
            };
            let clock = plane.expiry.clock();
            tokio::select! {
                _ = stopping.recv() => return,
                changed = deferred_wake_changes.recv() => {
                    if matches!(changed, Err(RecvError::Closed)) {
                        return;
                    }
                    // Recompute `next_wake` on the next loop iteration (and fire
                    // immediately if a wake is already due).
                    continue;
                }
                result = events.recv() => match result {
                    Ok(event) => {
                        if startup_stopped(&plane, halt.as_ref()) {
                            return;
                        }
                        if let Err(error) = settle_watcher_result(
                            on_event(
                                &plane,
                                &deps,
                                &event,
                                pending_check_recovery,
                                halt.as_ref(),
                                &mut automation_runs,
                            )
                            .await,
                            events.is_empty(),
                            &mut automation_runs,
                            &mut backoff,
                            &mut pending_check_recovery,
                        ) && wait_after_failure(
                            &plane,
                            &mut stopping,
                            &error,
                            "cannot process Automation",
                            &mut backoff,
                            &mut pending_check_recovery,
                        )
                        .await
                        {
                            return;
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        automation_runs.mark_lagged();
                        let _decision = plane.automation.lock.lock().await;
                        let lag_result = async {
                            crate::commands::deferred_wake::reconcile_pending(&plane).await?;
                            tick_with_halt(
                                &plane,
                                &deps,
                                &plane.automation_ops(),
                                true,
                                true,
                                halt.as_ref(),
                                &mut automation_runs,
                            )
                            .await
                            .map(|()| EventAction::Ticked)
                        }
                        .await;
                        if let Err(error) = settle_watcher_result(
                            lag_result,
                            events.is_empty(),
                            &mut automation_runs,
                            &mut backoff,
                            &mut pending_check_recovery,
                        ) && wait_after_failure(
                            &plane,
                            &mut stopping,
                            &error,
                            "cannot scan Automation",
                            &mut backoff,
                            &mut pending_check_recovery,
                        )
                        .await
                        {
                            return;
                        }
                    }
                    Err(RecvError::Closed) => return,
                },
                _ = async move {
                    if let Some(at) = next {
                        clock.sleep_until(at).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    if startup_stopped(&plane, halt.as_ref()) {
                        return;
                    }
                    let _decision = plane.automation.lock.lock().await;
                    if startup_stopped(&plane, halt.as_ref()) {
                        return;
                    }
                    if let Err(error) = settle_watcher_result(
                        tick_with_halt(
                            &plane,
                            &deps,
                            &plane.automation_ops(),
                            true,
                            true,
                            halt.as_ref(),
                            &mut automation_runs,
                        )
                        .await
                        .map(|()| EventAction::Ticked),
                        events.is_empty(),
                        &mut automation_runs,
                        &mut backoff,
                        &mut pending_check_recovery,
                    ) && wait_after_failure(
                        &plane,
                        &mut stopping,
                        &error,
                        "cannot fire Automation",
                        &mut backoff,
                        &mut pending_check_recovery,
                    )
                    .await
                    {
                        return;
                    }
                }
            }
        }
    })))
}

async fn on_event(
    plane: &Arc<CommandPlane>,
    deps: &RunDeps,
    event: &Event,
    recover_checks: bool,
    halt: Option<&StartupHalt>,
    automation_runs: &mut AutomationRunTracker,
) -> Result<EventAction, String> {
    cleanup_deferred_wakes_for_event(plane, event).await;
    if event.kind == EventKind::RunQueued {
        // Remember an Automation Run before its end retires it out of Hot
        // state, so a later RunFinished can be classified without a record
        // read. A queued Automation Run also wakes its Bot here because a
        // RunQueued-only handoff (a Watcher check) runs no tick. No other
        // RunQueued needs a tick or wake.
        match serde_json::from_value::<RunQueued>(event.data.clone()) {
            Ok(queued) => {
                if queued.origin == RunOrigin::Automation {
                    automation_runs.record_queued(queued.run);
                    // No Automation lock is held here, and the wake reads Hot
                    // state without SQL.
                    plane.runs.enqueue_deps(deps, queued.bot);
                }
            }
            // A payload this version cannot read might belong to an Automation;
            // fall back to the record for later finishes.
            Err(_) => automation_runs.mark_lagged(),
        }
        return Ok(EventAction::Ignored);
    }

    let mut finished = None;
    let mut handle_finished = false;
    if event.kind == EventKind::RunFinished {
        let payload: RunFinished =
            serde_json::from_value(event.data.clone()).map_err(|error| error.to_string())?;
        let tracked = automation_runs.finish(payload.run);
        let bot = event_bot(event);
        let (queued, work_for_bot) = {
            let state = plane.state.read().map_err(|_| "state lock".to_owned())?;
            (
                bot.is_some_and(|bot| has_queued_automation_run(&state, bot)),
                bot.is_some_and(|bot| has_automation_for_bot(&state, bot)),
            )
        };
        match finished_run_interest(tracked, automation_runs.reliable, queued, work_for_bot) {
            FinishedRunInterest::Ignore => return Ok(EventAction::Ignored),
            FinishedRunInterest::ReleaseSlot => {}
            FinishedRunInterest::Automation => handle_finished = true,
            FinishedRunInterest::Lookup => {
                // A lagged broadcast may have dropped the RunQueued event. A
                // Bot that still owns Automation gets one authoritative
                // record read before an ordinary finish is ignored.
                let run = plane
                    .store
                    .reader()
                    .run_by_id(payload.run)
                    .await
                    .map_err(|error| error.to_string())?;
                if run.is_some_and(|run| run.automation.is_some()) {
                    handle_finished = true;
                } else if !queued {
                    return Ok(EventAction::Ignored);
                }
            }
        }
        finished = Some(payload);
    } else if !event_requests_tick(event.kind) {
        return Ok(EventAction::Ignored);
    }

    // A removal or trigger update still has sealed Webhook state to clean up
    // even when the record now holds no Automation (for example, deleting the
    // last one), so those events bypass the idle shortcut.
    let webhook_cleanup = matches!(
        event.kind,
        EventKind::AutomationRemoved | EventKind::AutomationStopped | EventKind::AutomationUpdated
    );
    // An idle watcher pays one read lock and no SQL: with no Automation and
    // no Automation Run there is nothing to scan, pause, or wake.
    if !recover_checks
        && !automation_runs.needs_resync
        && !webhook_cleanup
        && !automation_present(plane)?
    {
        return Ok(EventAction::Ignored);
    }

    let _decision = plane.automation.lock.lock().await;
    if startup_stopped(plane, halt) {
        return Ok(EventAction::Ignored);
    }
    cleanup_removed_webhooks(plane, event).await;
    let ops = plane.automation_ops();
    if handle_finished && let Some(finished) = finished.as_ref() {
        handle_run_finished(plane, &ops, finished).await?;
    }
    let drain_webhooks = handle_finished
        || recover_checks
        || matches!(
            event.kind,
            EventKind::AutomationUpdated
                | EventKind::SpaceUpdated
                | EventKind::AutomationRemoved
                | EventKind::AutomationStopped
                | EventKind::LabsFlagSet
        );
    tick_with_halt(
        plane,
        deps,
        &ops,
        recover_checks || automation_runs.needs_resync,
        drain_webhooks,
        halt,
        automation_runs,
    )
    .await?;
    Ok(EventAction::Ticked)
}

/// Settles the Automation side of a finished Automation Run.
async fn handle_run_finished(
    plane: &Arc<CommandPlane>,
    ops: &AutomationOps<'_>,
    finished: &RunFinished,
) -> Result<(), String> {
    let hot_run = plane
        .state
        .read()
        .map_err(|_| "state lock".to_owned())?
        .runs
        .get(&finished.run)
        .cloned();
    let run = match hot_run {
        Some(run) => Some(run),
        None => plane
            .store
            .reader()
            .run_by_id(finished.run)
            .await
            .map_err(|error| error.to_string())?,
    };
    if let Some(run) = run
        && let Some(work) = run.automation
    {
        if run.quiet {
            ops.complete_check(run.id)
                .await
                .map_err(|error| error.to_string())?;
        } else {
            ops.maybe_auto_pause(work)
                .await
                .map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

/// Drops sealed Webhook state after its Automation is removed or its trigger
/// no longer matches the issued credential.
async fn cleanup_removed_webhooks(plane: &Arc<CommandPlane>, event: &Event) {
    let env = crate::commands::webhook::WebhookEnv::from_plane(plane);
    match event.kind {
        EventKind::AutomationRemoved => {
            if let Ok(removed) = serde_json::from_value::<AutomationRemoved>(event.data.clone()) {
                crate::commands::webhook::discard(&env, removed.work).await;
            }
        }
        EventKind::AutomationStopped => {
            if let Ok(stopped) = serde_json::from_value::<AutomationStopped>(event.data.clone()) {
                crate::commands::webhook::discard(&env, stopped.work).await;
            }
        }
        EventKind::AutomationUpdated => {
            let Ok(update) = serde_json::from_value::<AutomationUpdate>(event.data.clone()) else {
                return;
            };
            if update.trigger.is_none() {
                return;
            }
            let current = plane
                .state
                .read()
                .ok()
                .and_then(|state| state.automation.get(&update.work).cloned());
            let Some(current) = current else {
                return;
            };
            // Only the event that produced the current Automation view may
            // clean up. A delayed update event whose trigger was superseded
            // (including a round trip back to the same mode) must not delete
            // the newer credential or queue.
            if current.seq != event.seq {
                return;
            }
            match &current.trigger {
                AutomationTrigger::Webhook(webhook) => {
                    if !crate::commands::webhook::credential_matches_auth_mode(
                        env.secrets,
                        update.work,
                        webhook.auth_mode,
                    )
                    .await
                    {
                        crate::commands::webhook::discard(&env, update.work).await;
                    }
                }
                _ => crate::commands::webhook::discard(&env, update.work).await,
            }
        }
        _ => {}
    }
}

async fn tick_with_halt(
    plane: &Arc<CommandPlane>,
    deps: &RunDeps,
    ops: &AutomationOps<'_>,
    recover_checks: bool,
    drain_webhooks: bool,
    halt: Option<&StartupHalt>,
    automation_runs: &mut AutomationRunTracker,
) -> Result<(), String> {
    if startup_stopped(plane, halt) {
        return Ok(());
    }
    // One active-Run read serves both the stale scan and the wake pass.
    let active_ids = ops
        .active_automation_run_ids(None)
        .await
        .map_err(|error| error.to_string())?;
    automation_runs.remember_active(&active_ids);
    ops.scan_stale_with_ids(&active_ids)
        .await
        .map_err(|error| error.to_string())?;
    let work_ids: Vec<Id> = plane
        .state
        .read()
        .map_err(|_| "state lock".to_owned())?
        .automation
        .keys()
        .copied()
        .collect();
    for work in work_ids {
        if startup_stopped(plane, halt) {
            return Ok(());
        }
        ops.maybe_auto_pause(work)
            .await
            .map_err(|error| error.to_string())?;
    }
    let now = plane.expiry.clock().now();
    let candidate_works: Vec<(AutomationView, Timestamp)> = {
        let state = plane.state.read().map_err(|_| "state lock".to_owned())?;
        if state.automations_paused {
            // A global pause writes no skipped firing; resume recalculates
            // every next_due from that instant.
            Vec::new()
        } else {
            state
                .automation
                .values()
                .filter(|work| !work.paused && !work.done)
                .filter_map(|work| {
                    let first = work.next_due?;
                    (first <= now).then(|| (work.clone(), first))
                })
                .collect()
        }
    };
    let mut due = Vec::new();
    let reader = plane.store.reader();
    for (work, first) in candidate_works {
        let handled = reader
            .automation_handled_occurrences(work.work, first, Some(now))
            .await
            .map_err(|error| error.to_string())?;
        if let Some(at) = latest_due_with(&work, now, |cursor| handled.contains(&cursor)) {
            due.push((work.work, at));
        }
    }
    for (work, at) in due {
        if startup_stopped(plane, halt) {
            return Ok(());
        }
        // A Space that paused every Automation after the due scan must not
        // record a skipped firing.
        if plane
            .state
            .read()
            .map_err(|_| "state lock".to_owned())?
            .automations_paused
        {
            break;
        }
        let command = fire_command(work, at);
        ops.fire(work, at, false, command, None, None)
            .await
            .map_err(|error| error.to_string())?;
    }
    // A crash may have committed a quiet run's end without its firing. Rebuild
    // the outcome from the recorded Action rather than executing the command again.
    if recover_checks {
        let checks = reader
            .automation_unfired_checks()
            .await
            .map_err(|error| error.to_string())?;
        for check in checks {
            if startup_stopped(plane, halt) {
                return Ok(());
            }
            ops.complete_check(check)
                .await
                .map_err(|error| error.to_string())?;
        }
    }
    if drain_webhooks {
        let env = crate::commands::webhook::WebhookEnv::from_plane(plane);
        crate::commands::webhook::drain(&env, ops)
            .await
            .map_err(|_| "cannot drain Webhook deliveries".to_owned())?;
    }
    crate::commands::deferred_wake::fire_due(plane, deps).await?;
    wake_automation_bots(plane, deps, halt).await?;
    // The tick is complete: a later successful settle may mark the tracker
    // reliable once the broadcast backlog is drained.
    automation_runs.mark_resynced();
    Ok(())
}

async fn wake_automation_bots(
    plane: &Arc<CommandPlane>,
    deps: &RunDeps,
    halt: Option<&StartupHalt>,
) -> Result<(), String> {
    if startup_stopped(plane, halt) {
        return Ok(());
    }
    // Read queued Automation Runs from Hot state after the fire pass, so a
    // Run queued by this tick wakes its Bot too. The tick already read the
    // active Run IDs once for the stale scan; this keeps the wake pass at zero
    // extra SQL.
    let bots: Vec<Id> = {
        let state = plane.state.read().map_err(|_| "state lock".to_owned())?;
        let mut bots: Vec<Id> = state
            .runs
            .values()
            .filter(|run| run.origin == RunOrigin::Automation && run.status == RunStatus::Queued)
            .map(|run| run.bot)
            .collect();
        bots.sort_unstable();
        bots.dedup();
        bots
    };
    for bot in bots {
        if startup_stopped(plane, halt) {
            return Ok(());
        }
        plane.runs.enqueue_deps(deps, bot);
        #[cfg(feature = "test-support")]
        record_startup_wake(startup_space(plane), bot);
    }
    #[cfg(feature = "test-support")]
    for bot in take_forced_startup_wakes(startup_space(plane)) {
        pause_startup_wake(startup_space(plane)).await;
        if startup_stopped(plane, halt) {
            return Ok(());
        }
        record_startup_wake(startup_space(plane), bot);
    }
    Ok(())
}

async fn cleanup_deferred_wakes_for_event(plane: &Arc<CommandPlane>, event: &Event) {
    match event.kind {
        EventKind::RunStarted => {
            if let Ok(started) =
                serde_json::from_value::<neha::record::RunStarted>(event.data.clone())
                && started.subagent.is_none()
            {
                let (hot_run, is_threaded) = plane
                    .state
                    .read()
                    .ok()
                    .map(|state| {
                        (
                            state
                                .runs
                                .get(&started.run)
                                .map(|run| (run.thread_id, run.quiet)),
                            state.is_threaded_container(started.chat),
                        )
                    })
                    .unwrap_or((None, false));
                let (resolved_thread, quiet) = match hot_run {
                    Some((thread, quiet)) => (Some(thread), quiet),
                    None => match plane.store.reader().run_by_id(started.run).await {
                        Ok(Some(run)) => (Some(run.thread_id), run.quiet),
                        Ok(None) | Err(_) => (None, false),
                    },
                };
                if quiet {
                    return;
                }
                // Avoid cancelling `(chat, None)` for a threaded container when
                // the Run's Thread could not be resolved.
                let Some(thread) = resolved_thread else {
                    return;
                };
                if is_threaded && thread.is_none() {
                    return;
                }
                crate::commands::deferred_wake::cancel_pending_scope(
                    plane,
                    started.chat,
                    thread,
                    Some(started.bot),
                    Some(started.run),
                )
                .await;
            }
        }
        EventKind::TaskStateChanged => {
            if let Ok(changed) =
                serde_json::from_value::<neha::record::TaskStateChanged>(event.data.clone())
                && matches!(
                    changed.state,
                    neha::record::TaskState::Completed
                        | neha::record::TaskState::Canceled
                        | neha::record::TaskState::Failed
                        | neha::record::TaskState::Ready
                        | neha::record::TaskState::Blocked
                )
            {
                let scope = plane
                    .store
                    .reader()
                    .task_by_id(changed.task)
                    .await
                    .ok()
                    .flatten()
                    .map(|t| (t.group, t.thread));
                if let Some((group, thread)) = scope {
                    crate::commands::deferred_wake::reset_scope(plane, group, Some(thread)).await;
                }
            }
        }
        EventKind::ThreadArchived => {
            if let Ok(data) =
                serde_json::from_value::<neha::record::ThreadArchived>(event.data.clone())
                && data.archived
            {
                crate::commands::deferred_wake::reset_scope(plane, data.chat, Some(data.thread))
                    .await;
            }
        }
        EventKind::GroupArchived => {
            if let Ok(data) =
                serde_json::from_value::<neha::record::GroupArchived>(event.data.clone())
                && data.archived
            {
                crate::commands::deferred_wake::delete_for_chat(plane, data.group).await;
            }
        }
        EventKind::GroupDeleted => {
            if let Ok(data) =
                serde_json::from_value::<neha::record::GroupDeleted>(event.data.clone())
            {
                crate::commands::deferred_wake::delete_for_chat(plane, data.group).await;
            }
        }
        EventKind::BoardArchived => {
            if let Ok(data) =
                serde_json::from_value::<neha::record::BoardArchived>(event.data.clone())
                && data.archived
            {
                crate::commands::deferred_wake::delete_for_chat(plane, data.board).await;
            }
        }
        EventKind::BoardDeleted => {
            if let Ok(data) =
                serde_json::from_value::<neha::record::BoardDeleted>(event.data.clone())
            {
                crate::commands::deferred_wake::delete_for_chat(plane, data.board).await;
            }
        }
        EventKind::BotDeleted => {
            if let Ok(data) = serde_json::from_value::<neha::record::BotDeleted>(event.data.clone())
            {
                crate::commands::deferred_wake::delete_for_bot(plane, data.bot).await;
            }
        }
        EventKind::UserRemoved => {
            if let Ok(data) =
                serde_json::from_value::<neha::record::UserRemoved>(event.data.clone())
            {
                crate::commands::deferred_wake::delete_for_user(plane, data.user).await;
            }
        }
        _ => {}
    }
}

async fn next_wake(plane: &CommandPlane, now: Timestamp) -> Option<Timestamp> {
    let deferred = crate::commands::deferred_wake::next_wake_due_at(plane, now).await;
    let auto_next = if let Ok(state) = plane.state.read()
        && state.automations_paused
    {
        // While every Automation is paused, overdue schedules wait for the
        // resume event instead of waking the watcher repeatedly. A queued Run
        // that will still turn stale keeps its deadline.
        state
            .runs
            .values()
            .filter_map(neha_record::state::schedule::queued_stale_deadline)
            .filter(|stale| *stale > now)
            .min()
    } else {
        plane.store.next_automation_wake(now).ok().flatten()
    };
    [auto_next, deferred].into_iter().flatten().min()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::SpaceServer;
    use neha::record::EventDraft;
    use neha_record_sql::store::AppendRequest;

    async fn open_server() -> (tempfile::TempDir, Arc<SpaceServer>) {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let server = Arc::new(SpaceServer::open(home).await.unwrap());
        (directory, server)
    }

    fn queued_payload(
        bot: Id,
        chat: Id,
        run: Id,
        command: Id,
        message: Id,
        origin: RunOrigin,
    ) -> serde_json::Value {
        serde_json::json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": command,
            "message": message,
            "origin": origin
        })
    }

    fn event(
        kind: EventKind,
        author: Author,
        acting: Option<Id>,
        data: serde_json::Value,
        seq: i64,
    ) -> Event {
        Event {
            seq: neha::seq::Seq::from_i64(seq).unwrap(),
            kind,
            version: neha::record::KIND_VERSION,
            at: Timestamp::UNIX_EPOCH,
            author,
            acting,
            command: Some(Id::new()),
            data,
        }
    }

    fn state_with_queued_run(bot: Id, origin: RunOrigin) -> State {
        let user = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let message = Id::new();
        let run = Id::new();
        let command = Id::new();
        let mut state = State::default();
        let mut cold = neha_record::state::ColdStore::complete();
        let events = [
            event(
                EventKind::UserJoined,
                Author::User(user),
                None,
                serde_json::json!({"display_name": "Ada", "is_admin": true}),
                1,
            ),
            event(
                EventKind::ComputerCreated,
                Author::User(user),
                None,
                serde_json::json!({
                    "computer": computer,
                    "owner": user,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace"
                }),
                2,
            ),
            event(
                EventKind::BotCreated,
                Author::User(user),
                None,
                serde_json::json!({
                    "bot": bot,
                    "owner": user,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat
                }),
                3,
            ),
            event(
                EventKind::ChatCreated,
                Author::User(user),
                None,
                serde_json::json!({"chat": chat, "owner": user, "bot": bot}),
                4,
            ),
            event(
                EventKind::MessageAdded,
                Author::User(user),
                Some(user),
                serde_json::json!({"message": message, "chat": chat, "text": "go", "run": run}),
                5,
            ),
            event(
                EventKind::RunQueued,
                Author::Bot(bot),
                Some(user),
                serde_json::json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": command,
                    "message": message,
                    "origin": origin
                }),
                6,
            ),
        ];
        for event in &events {
            neha_record::state::apply_event::<State, neha_record::state::ColdStore>(
                &mut state, &mut cold, event,
            )
            .expect("the test record applies");
        }
        state
    }

    #[tokio::test]
    async fn a_blocked_task_state_change_clears_its_pending_deferred_wake() {
        use crate::commands::fixtures::{TestSpace, account};
        use neha_record::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};

        let space = TestSpace::open().await;
        let owner = account(true);
        let computer = Id::new();
        let bot = Id::new();
        let group = Id::new();
        let root = Id::new();
        let task = Id::new();
        space
            .record(
                Id::new(),
                "automation-loop-blocked-wake-fixture",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        serde_json::json!({"display_name": owner.display_name, "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        serde_json::json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        serde_json::json!({
                            "bot": bot,
                            "owner": owner.id,
                            "name": "Scout",
                            "computer": computer,
                            "chat": Id::new(),
                        }),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner.id),
                        serde_json::json!({"group": group, "name": "Ops", "owner": owner.id}),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(owner.id),
                        serde_json::json!({
                            "group": group,
                            "principal": {"kind": "bot", "id": bot},
                            "role": "post",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner.id),
                        serde_json::json!({"message": root, "chat": group, "text": "Track work"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner.id),
                        serde_json::json!({
                            "task": task,
                            "group": group,
                            "root_message": root,
                            "owner": owner.id,
                            "assignee": bot,
                            "state": "in_progress",
                            "tags": [],
                            "needs": [],
                        }),
                    )
                    .at_version(2),
                ],
                serde_json::json!({}),
            )
            .await;
        let now = space.plane.expiry.clock().now();
        space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(DeferredWakeRow {
                bot_id: bot,
                chat_id: group,
                thread_id: Some(root),
                acting_user_id: owner.id,
                origin_run_id: Id::new(),
                origin_message_id: root,
                origin_automation_id: None,
                origin_attended: true,
                externally_tainted: false,
                reason: "check later".to_owned(),
                due_at: Some(
                    Timestamp::from_microseconds(now.as_microseconds() + 600_000_000).unwrap(),
                ),
                consecutive_wakes: 0,
                status: DeferredWakeStatus::Pending,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
        let blocked = event(
            EventKind::TaskStateChanged,
            Author::User(owner.id),
            Some(owner.id),
            serde_json::json!({
                "task": task,
                "state": "blocked",
                "by": owner.id,
                "reason": "waiting on the User",
                "source": "user",
            }),
            1,
        );
        cleanup_deferred_wakes_for_event(&space.plane, &blocked).await;
        assert!(
            space
                .plane
                .store
                .deferred_wakes()
                .pending_deferred_wakes_for_scope(group, Some(root))
                .await
                .unwrap()
                .is_empty(),
            "a blocked Task transition must clear its stale pending wake"
        );
    }

    #[tokio::test]
    async fn a_thread_archived_event_clears_its_pending_deferred_wake() {
        use crate::commands::fixtures::{TestSpace, account};
        use neha_record::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};

        let space = TestSpace::open().await;
        let owner = account(true);
        let computer = Id::new();
        let bot = Id::new();
        let group = Id::new();
        let root = Id::new();
        space
            .record(
                Id::new(),
                "automation-loop-thread-archived-fixture",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        serde_json::json!({"display_name": owner.display_name, "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        serde_json::json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        serde_json::json!({
                            "bot": bot,
                            "owner": owner.id,
                            "name": "Scout",
                            "computer": computer,
                            "chat": Id::new(),
                        }),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner.id),
                        serde_json::json!({"group": group, "name": "Ops", "owner": owner.id}),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(owner.id),
                        serde_json::json!({
                            "group": group,
                            "principal": {"kind": "bot", "id": bot},
                            "role": "post",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner.id),
                        serde_json::json!({"message": root, "chat": group, "text": "Track work"}),
                    ),
                ],
                serde_json::json!({}),
            )
            .await;
        let now = space.plane.expiry.clock().now();
        let wake_row = || DeferredWakeRow {
            bot_id: bot,
            chat_id: group,
            thread_id: Some(root),
            acting_user_id: owner.id,
            origin_run_id: Id::new(),
            origin_message_id: root,
            origin_automation_id: None,
            origin_attended: true,
            externally_tainted: false,
            reason: "check later".to_owned(),
            due_at: Some(
                Timestamp::from_microseconds(now.as_microseconds() + 600_000_000).unwrap(),
            ),
            consecutive_wakes: 0,
            status: DeferredWakeStatus::Pending,
            created_at: now,
            updated_at: now,
        };
        space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(wake_row())
            .await
            .unwrap();
        let archived = event(
            EventKind::ThreadArchived,
            Author::User(owner.id),
            Some(owner.id),
            serde_json::json!({
                "chat": group,
                "thread": root,
                "archived": true,
            }),
            1,
        );
        cleanup_deferred_wakes_for_event(&space.plane, &archived).await;
        assert!(
            space
                .plane
                .store
                .deferred_wakes()
                .pending_deferred_wakes_for_scope(group, Some(root))
                .await
                .unwrap()
                .is_empty(),
            "archiving a Thread must clear its pending wake"
        );

        space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(wake_row())
            .await
            .unwrap();
        let restored = event(
            EventKind::ThreadArchived,
            Author::User(owner.id),
            Some(owner.id),
            serde_json::json!({
                "chat": group,
                "thread": root,
                "archived": false,
            }),
            2,
        );
        cleanup_deferred_wakes_for_event(&space.plane, &restored).await;
        assert_eq!(
            space
                .plane
                .store
                .deferred_wakes()
                .pending_deferred_wakes_for_scope(group, Some(root))
                .await
                .unwrap()
                .len(),
            1,
            "restoring a Thread keeps its pending wake"
        );
    }

    #[tokio::test]
    async fn a_quiet_watcher_run_started_event_does_not_cancel_a_pending_wake() {
        use crate::commands::fixtures::{TestSpace, account};
        use neha_record::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};

        let space = TestSpace::open().await;
        let owner = account(true);
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let message = Id::new();
        space
            .record(
                Id::new(),
                "automation-loop-quiet-wake-fixture",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        serde_json::json!({"display_name": owner.display_name, "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        serde_json::json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        serde_json::json!({
                            "bot": bot,
                            "owner": owner.id,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner.id),
                        serde_json::json!({"chat": chat, "owner": owner.id, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner.id),
                        serde_json::json!({"message": message, "chat": chat, "text": "go"}),
                    ),
                ],
                serde_json::json!({}),
            )
            .await;
        let now = space.plane.expiry.clock().now();
        space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(DeferredWakeRow {
                bot_id: bot,
                chat_id: chat,
                thread_id: None,
                acting_user_id: owner.id,
                origin_run_id: Id::new(),
                origin_message_id: message,
                origin_automation_id: None,
                origin_attended: true,
                externally_tainted: false,
                reason: "check later".to_owned(),
                due_at: Some(
                    Timestamp::from_microseconds(now.as_microseconds() + 600_000_000).unwrap(),
                ),
                consecutive_wakes: 0,
                status: DeferredWakeStatus::Pending,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
        let quiet_run = Id::new();
        let command = Id::new();
        space
            .record(
                Id::new(),
                "automation-loop-quiet-wake-run",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        serde_json::json!({
                            "run": quiet_run,
                            "chat": chat,
                            "bot": bot,
                            "command": command,
                            "message": message,
                            "origin": "automation",
                            "quiet": true,
                            "automation": Id::new(),
                        }),
                    )
                    .acting(owner.id),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        serde_json::json!({
                            "run": quiet_run,
                            "chat": chat,
                            "bot": bot,
                            "command": command,
                            "message": message,
                        }),
                    )
                    .acting(owner.id),
                ],
                serde_json::json!({}),
            )
            .await;
        let started = event(
            EventKind::RunStarted,
            Author::Bot(bot),
            Some(owner.id),
            serde_json::json!({
                "run": quiet_run,
                "chat": chat,
                "bot": bot,
                "command": command,
                "message": message,
            }),
            1,
        );
        cleanup_deferred_wakes_for_event(&space.plane, &started).await;
        assert_eq!(
            space
                .plane
                .store
                .deferred_wakes()
                .pending_deferred_wakes_for_scope(chat, None)
                .await
                .unwrap()
                .len(),
            1,
            "a quiet Watcher check must not cancel a pending deferred wake"
        );
    }

    #[tokio::test]
    async fn a_stale_trigger_event_does_not_discard_newer_webhook_state() {
        use neha::flags::LabsScope;
        use neha::record::{
            AutomationTrigger, AutomationUpdate, AutomationWebhook, WebhookAuthMode,
        };
        use neha::seq::Seq;
        use neha_record::state::{LabsOverrideRecord, StateCollections};

        use crate::commands::fixtures::{TestSpace, account};
        use crate::webhook::{QueuedDelivery, WebhookState};

        let space = TestSpace::open().await;
        let owner = account(true);
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        space
            .record(
                Id::new(),
                "webhook-loop-cleanup-fixture",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        serde_json::json!({"display_name": owner.display_name, "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        serde_json::json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        serde_json::json!({
                            "bot": bot,
                            "owner": owner.id,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner.id),
                        serde_json::json!({"chat": chat, "owner": owner.id, "bot": bot}),
                    ),
                ],
                serde_json::json!({}),
            )
            .await;
        {
            let mut state = space.state.write().unwrap();
            state.insert_labs_override(
                (LabsScope::Space, None, "webhook_triggers".to_owned()),
                LabsOverrideRecord {
                    enabled: true,
                    updated_seq: 1,
                },
            );
        }
        let ops = space.plane.automation_ops();
        let work = ops
            .create(
                Id::new(),
                "webhook-loop-create".to_owned(),
                bot,
                chat,
                owner.id,
                "External event".to_owned(),
                AutomationTrigger::Webhook(AutomationWebhook {
                    auth_mode: WebhookAuthMode::Bearer,
                }),
                "Summarize the event.".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap()
            .work;
        let (credential, _) =
            crate::webhook::issue_credential(WebhookAuthMode::Bearer, Timestamp::UNIX_EPOCH);
        crate::webhook::save_credential(&space.plane.secrets, work, &credential)
            .await
            .unwrap();
        let mut state = WebhookState::default();
        assert!(state.enqueue(QueuedDelivery {
            scheduled_at: Timestamp::UNIX_EPOCH,
            firing_id: Id::new(),
            payload: Some("queued".to_owned()),
            content_type: Some("text/plain".to_owned()),
            delivery_id: None,
            accepted_at: Timestamp::UNIX_EPOCH,
        }));
        crate::webhook::save_state(&space.plane.secrets, work, &state)
            .await
            .unwrap();

        let stale = event(
            EventKind::AutomationUpdated,
            Author::Bot(bot),
            Some(owner.id),
            serde_json::to_value(AutomationUpdate {
                work,
                name: None,
                trigger: Some(AutomationTrigger::Webhook(AutomationWebhook {
                    auth_mode: WebhookAuthMode::StandardWebhooks,
                })),
                prompt: None,
                paused: None,
            })
            .unwrap(),
            1,
        );
        cleanup_removed_webhooks(&space.plane, &stale).await;
        assert!(
            crate::webhook::load_credential(&space.plane.secrets, work)
                .await
                .unwrap()
                .is_some(),
            "a delayed update event must not delete the newer credential"
        );
        assert!(
            !crate::webhook::load_state(&space.plane.secrets, work)
                .await
                .unwrap()
                .is_empty(),
            "a delayed update event must not delete the newer queue"
        );

        {
            let mut state = space.state.write().unwrap();
            let view = state.automation.get_mut(&work).unwrap();
            view.trigger = AutomationTrigger::Webhook(AutomationWebhook {
                auth_mode: WebhookAuthMode::StandardWebhooks,
            });
            view.seq = Seq::from_i64(100).unwrap();
        }
        let current = event(
            EventKind::AutomationUpdated,
            Author::Bot(bot),
            Some(owner.id),
            serde_json::to_value(AutomationUpdate {
                work,
                name: None,
                trigger: Some(AutomationTrigger::Webhook(AutomationWebhook {
                    auth_mode: WebhookAuthMode::StandardWebhooks,
                })),
                prompt: None,
                paused: None,
            })
            .unwrap(),
            100,
        );
        cleanup_removed_webhooks(&space.plane, &current).await;
        assert!(
            crate::webhook::load_credential(&space.plane.secrets, work)
                .await
                .unwrap()
                .is_none(),
            "the current trigger still clears a mismatched credential"
        );
        assert!(
            crate::webhook::load_state(&space.plane.secrets, work)
                .await
                .unwrap()
                .is_empty(),
            "the current trigger still clears its queue"
        );
    }

    #[tokio::test]
    async fn same_mode_webhook_update_without_credential_preserves_queue_and_dedup() {
        use neha::flags::LabsScope;
        use neha::record::{
            AutomationTrigger, AutomationUpdate, AutomationWebhook, WebhookAuthMode,
        };
        use neha_record::state::{LabsOverrideRecord, StateCollections};

        use crate::commands::fixtures::{TestSpace, account};
        use crate::webhook::{DedupEntry, QueuedDelivery, WebhookSpaceState, WebhookState};

        let space = TestSpace::open().await;
        let owner = account(true);
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        space
            .record(
                Id::new(),
                "webhook-same-mode-fixture",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        serde_json::json!({"display_name": owner.display_name, "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        serde_json::json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        serde_json::json!({
                            "bot": bot,
                            "owner": owner.id,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner.id),
                        serde_json::json!({"chat": chat, "owner": owner.id, "bot": bot}),
                    ),
                ],
                serde_json::json!({}),
            )
            .await;
        {
            let mut state = space.state.write().unwrap();
            state.insert_labs_override(
                (LabsScope::Space, None, "webhook_triggers".to_owned()),
                LabsOverrideRecord {
                    enabled: true,
                    updated_seq: 1,
                },
            );
        }
        let ops = space.plane.automation_ops();
        let created = ops
            .create(
                Id::new(),
                "webhook-same-mode-create".to_owned(),
                bot,
                chat,
                owner.id,
                "External event".to_owned(),
                AutomationTrigger::Webhook(AutomationWebhook {
                    auth_mode: WebhookAuthMode::Bearer,
                }),
                "Summarize the event.".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap();
        let work = created.work;
        let now = space.plane.expiry.clock().now();
        let firing_id = neha_bot::automation::webhook_run_id(work, now);
        let mut state = WebhookState::default();
        assert!(state.enqueue(QueuedDelivery {
            scheduled_at: now,
            firing_id,
            payload: Some("local queued".to_owned()),
            content_type: Some("text/plain".to_owned()),
            delivery_id: Some("local-key".to_owned()),
            accepted_at: now,
        }));
        state.insert_dedup(
            "local-key".to_owned(),
            DedupEntry {
                firing_id,
                scheduled_at: now,
                expires_at: Timestamp::from_microseconds(
                    now.as_microseconds() + 24 * 60 * 60 * 1_000_000,
                )
                .unwrap(),
            },
        );
        crate::webhook::save_state(&space.plane.secrets, work, &state)
            .await
            .unwrap();
        let mut space_state = WebhookSpaceState::default();
        space_state.mark_queued(work);
        crate::webhook::save_space_state(&space.plane.secrets, &space_state)
            .await
            .unwrap();

        let update = event(
            EventKind::AutomationUpdated,
            Author::Bot(bot),
            Some(owner.id),
            serde_json::to_value(AutomationUpdate {
                work,
                name: Some("Renamed".to_owned()),
                trigger: Some(AutomationTrigger::Webhook(AutomationWebhook {
                    auth_mode: WebhookAuthMode::Bearer,
                })),
                prompt: None,
                paused: None,
            })
            .unwrap(),
            created.seq.as_i64(),
        );
        cleanup_removed_webhooks(&space.plane, &update).await;

        let loaded = crate::webhook::load_state(&space.plane.secrets, work)
            .await
            .unwrap();
        assert_eq!(
            loaded.queued_count(),
            1,
            "same-mode update without a credential must preserve queued deliveries"
        );
        assert!(
            loaded.dedup_for("local-key").is_some(),
            "same-mode update without a credential must preserve dedup entries"
        );
        assert!(
            crate::webhook::load_space_state(&space.plane.secrets)
                .await
                .unwrap()
                .queued_works()
                .contains(&work)
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn finishing_another_automation_run_drains_queued_webhook_unblocked_by_concurrency() {
        use neha::flags::LabsScope;
        use neha::record::{
            AutomationOutcome, AutomationSchedule, AutomationTrigger, AutomationWebhook,
            WebhookAuthMode,
        };
        use neha_bot::automation::FireResult;
        use neha_record::state::{LabsOverrideRecord, StateCollections};

        use crate::webhook::{QueuedDelivery, WebhookSpaceState, WebhookState};

        let (_directory, server) = open_server().await;
        let user = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        server
            .store
            .append(AppendRequest::new(
                Id::new(),
                "webhook-concurrency-drain-fixture".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(user),
                        serde_json::json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(user),
                        serde_json::json!({
                            "computer": computer,
                            "owner": user,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(user),
                        serde_json::json!({
                            "bot": bot,
                            "owner": user,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(user),
                        serde_json::json!({"chat": chat, "owner": user, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::SpaceLimitsUpdated,
                        Author::User(user),
                        serde_json::json!({"automations_concurrent": 1}),
                    ),
                ],
            ))
            .await
            .unwrap();
        {
            let mut state = server.plane.state.write().unwrap();
            state.insert_labs_override(
                (LabsScope::Space, None, "webhook_triggers".to_owned()),
                LabsOverrideRecord {
                    enabled: true,
                    updated_seq: 1,
                },
            );
        }
        let ops = server.plane.automation_ops();
        let work_a = ops
            .create(
                Id::new(),
                "create-schedule-a".to_owned(),
                bot,
                chat,
                user,
                "Schedule A".to_owned(),
                AutomationTrigger::Schedule(AutomationSchedule {
                    every_seconds: Some(3600),
                    ..AutomationSchedule::default()
                }),
                "Run A.".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap()
            .work;
        let work_b = ops
            .create(
                Id::new(),
                "create-webhook-b".to_owned(),
                bot,
                chat,
                user,
                "Webhook B".to_owned(),
                AutomationTrigger::Webhook(AutomationWebhook {
                    auth_mode: WebhookAuthMode::Bearer,
                }),
                "Run B.".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap()
            .work;

        let now = server.plane.expiry.clock().now();
        let run_a = {
            let _decision = server.plane.automation.lock.lock().await;
            match ops
                .fire(work_a, now, true, Id::new(), None, Some(user))
                .await
                .unwrap()
            {
                FireResult::Fired(AutomationOutcome::Started { run, .. }) => run,
                other => panic!("expected Schedule A to start: {other:?}"),
            }
        };

        let queued_at = Timestamp::from_microseconds(now.as_microseconds() - 1_000_000).unwrap();
        let mut state_b = WebhookState::default();
        assert!(state_b.enqueue(QueuedDelivery {
            scheduled_at: queued_at,
            firing_id: neha_bot::automation::webhook_run_id(work_b, queued_at),
            payload: Some("waiting for concurrency slot".to_owned()),
            content_type: Some("text/plain".to_owned()),
            delivery_id: Some("b-key".to_owned()),
            accepted_at: queued_at,
        }));
        crate::webhook::save_state(&server.plane.secrets, work_b, &state_b)
            .await
            .unwrap();
        let mut space_state = WebhookSpaceState::default();
        space_state.mark_queued(work_b);
        crate::webhook::save_space_state(&server.plane.secrets, &space_state)
            .await
            .unwrap();

        // While A occupies the single concurrency slot, B stays queued.
        {
            let _decision = server.plane.automation.lock.lock().await;
            let env = crate::commands::webhook::WebhookEnv::from_plane(&server.plane);
            crate::commands::webhook::drain(&env, &ops).await.unwrap();
        }
        assert_eq!(
            crate::webhook::load_state(&server.plane.secrets, work_b)
                .await
                .unwrap()
                .queued_count(),
            1
        );

        let admit = server.runs.admit(bot).await;
        let finished_draft = neha_bot::run::finish_run(
            bot,
            user,
            run_a,
            RunStatus::Succeeded,
            None,
            neha::usage::Usage::default(),
            None,
            Some(false),
            None,
            false,
        );
        let appended = server
            .store
            .append(AppendRequest::new(
                Id::new(),
                "finish-run-a".to_owned(),
                vec![finished_draft],
            ))
            .await
            .unwrap();
        let finished_event = appended.events.last().unwrap().clone();

        let mut tracker = AutomationRunTracker::new();
        tracker.record_queued(run_a);
        let action = on_event(
            &server.plane,
            &server.run_deps(),
            &finished_event,
            false,
            None,
            &mut tracker,
        )
        .await
        .unwrap();
        assert_eq!(action, EventAction::Ticked);

        assert_eq!(
            crate::webhook::load_state(&server.plane.secrets, work_b)
                .await
                .unwrap()
                .queued_count(),
            0,
            "finishing Schedule A must drain Webhook B's queued delivery"
        );
        assert!(
            !crate::webhook::load_space_state(&server.plane.secrets)
                .await
                .unwrap()
                .queued_works()
                .contains(&work_b)
        );
        let active_b = ops.active_automation_run_ids(Some(work_b)).await.unwrap();
        assert_eq!(active_b.len(), 1);
        assert_eq!(
            server.plane.state.read().unwrap().runs[&active_b[0]].automation_scheduled_at,
            Some(queued_at)
        );

        server.runs.stop();
        drop(admit);
        server.runs.shutdown().await;
        server.store.drain().await;
        server.store.checkpoint().await.unwrap();
    }

    #[test]
    fn only_automation_and_ownership_events_request_a_tick() {
        for kind in [
            EventKind::MessageAdded,
            EventKind::RunReply,
            EventKind::ActionStarted,
            EventKind::ActionFinished,
            EventKind::RunStep,
            EventKind::RunQueued,
            EventKind::RunStarted,
            EventKind::RunFinished,
            EventKind::RunContext,
            EventKind::FileAdded,
        ] {
            assert!(
                !event_requests_tick(kind),
                "{kind:?} must not trigger a tick"
            );
        }
        for kind in [
            EventKind::AutomationAdded,
            EventKind::AutomationUpdated,
            EventKind::AutomationRemoved,
            EventKind::AutomationFired,
            EventKind::AutomationFingerprint,
            EventKind::AutomationAutoPaused,
            EventKind::AutomationStopped,
            EventKind::SpaceUpdated,
            EventKind::BotDeleted,
            EventKind::UserRemoved,
            EventKind::ComputerDeleted,
        ] {
            assert!(event_requests_tick(kind), "{kind:?} must trigger a tick");
        }
    }

    #[test]
    fn finished_run_interest_keeps_slot_release_and_lag_fallback() {
        assert_eq!(
            finished_run_interest(true, false, false, false),
            FinishedRunInterest::Automation
        );
        assert_eq!(
            finished_run_interest(false, true, false, true),
            FinishedRunInterest::Ignore,
            "a reliable tracker knows an ordinary Run even for a Bot with work"
        );
        assert_eq!(
            finished_run_interest(false, true, true, false),
            FinishedRunInterest::ReleaseSlot
        );
        assert_eq!(
            finished_run_interest(false, false, false, false),
            FinishedRunInterest::Ignore
        );
        assert_eq!(
            finished_run_interest(false, false, false, true),
            FinishedRunInterest::Lookup
        );
        assert_eq!(
            finished_run_interest(false, false, true, false),
            FinishedRunInterest::Lookup
        );
    }

    #[test]
    fn the_tracker_remembers_standing_runs_until_their_finish_and_resyncs_after_lag() {
        let mut tracker = AutomationRunTracker::new();
        let queued = Id::new();
        assert!(!tracker.finish(queued));
        tracker.record_queued(queued);
        assert!(tracker.finish(queued));
        assert!(!tracker.finish(queued));

        let active = Id::new();
        tracker.record_queued(queued);
        tracker.mark_lagged();
        tracker.remember_active(&[active]);
        assert!(
            !tracker.finish(queued),
            "a lagged tracker rebuilds its set from the active read"
        );
        assert!(tracker.finish(active));

        tracker.record_queued(queued);
        tracker.mark_resynced();
        tracker.mark_synced_when_drained(true);
        tracker.remember_active(&[Id::new()]);
        assert!(
            tracker.finish(queued),
            "a synced tracker keeps queued Runs alongside the active read"
        );
    }

    #[test]
    fn a_queued_standing_run_is_looked_up_for_the_finished_runs_bot() {
        let bot = Id::new();
        let standing = state_with_queued_run(bot, RunOrigin::Automation);
        assert!(has_queued_automation_run(&standing, bot));
        assert!(!has_queued_automation_run(&standing, Id::new()));
        let ordinary = state_with_queued_run(bot, RunOrigin::User);
        assert!(!has_queued_automation_run(&ordinary, bot));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_queued_standing_run_event_wakes_its_bot_without_a_tick() {
        let (_directory, server) = open_server().await;
        let user = Id::new();
        let computer = Id::new();
        let computer_b = Id::new();
        let (bot_a, chat_a) = (Id::new(), Id::new());
        let (bot_b, chat_b) = (Id::new(), Id::new());
        let (message_a, run_a, command_a) = (Id::new(), Id::new(), Id::new());
        let (message_b, run_b, command_b) = (Id::new(), Id::new(), Id::new());
        let drafts = vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(user),
                serde_json::json!({"display_name": "Ada", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(user),
                serde_json::json!({
                    "computer": computer,
                    "owner": user,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace"
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(user),
                serde_json::json!({
                    "bot": bot_a,
                    "owner": user,
                    "name": "Alpha",
                    "computer": computer,
                    "chat": chat_a
                }),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(user),
                serde_json::json!({"chat": chat_a, "owner": user, "bot": bot_a}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(user),
                serde_json::json!({
                    "message": message_a,
                    "chat": chat_a,
                    "text": "go",
                    "run": run_a
                }),
            ),
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot_a),
                queued_payload(
                    bot_a,
                    chat_a,
                    run_a,
                    command_a,
                    message_a,
                    RunOrigin::Automation,
                ),
            )
            .acting(user),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(user),
                serde_json::json!({
                    "computer": computer_b,
                    "owner": user,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace-b"
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(user),
                serde_json::json!({
                    "bot": bot_b,
                    "owner": user,
                    "name": "Beta",
                    "computer": computer_b,
                    "chat": chat_b
                }),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(user),
                serde_json::json!({"chat": chat_b, "owner": user, "bot": bot_b}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(user),
                serde_json::json!({
                    "message": message_b,
                    "chat": chat_b,
                    "text": "go",
                    "run": run_b
                }),
            ),
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot_b),
                queued_payload(bot_b, chat_b, run_b, command_b, message_b, RunOrigin::User),
            )
            .acting(user),
        ];
        server
            .store
            .append(AppendRequest::new(
                Id::new(),
                "automation-loop-queued-wake".to_owned(),
                drafts,
            ))
            .await
            .expect("the queued Runs are recorded");
        assert_eq!(server.runs.bot_lanes_for_test(), 0);

        // Hold `bot_a`'s admit lock so the woken providerless pump cannot
        // immediately fail `run_a` and retire its lane before the lane-count
        // assertions below.
        let admit = server.runs.admit(bot_a).await;

        let mut tracker = AutomationRunTracker::new();
        let standing = event(
            EventKind::RunQueued,
            Author::Bot(bot_a),
            Some(user),
            queued_payload(
                bot_a,
                chat_a,
                run_a,
                command_a,
                message_a,
                RunOrigin::Automation,
            ),
            7,
        );
        assert_eq!(
            on_event(
                &server.plane,
                &server.run_deps(),
                &standing,
                false,
                None,
                &mut tracker
            )
            .await
            .unwrap(),
            EventAction::Ignored
        );
        assert!(tracker.finish(run_a));
        assert_eq!(
            server.runs.bot_lanes_for_test(),
            1,
            "a queued Automation Run wakes its Bot without a tick"
        );

        let ordinary = event(
            EventKind::RunQueued,
            Author::Bot(bot_b),
            Some(user),
            queued_payload(bot_b, chat_b, run_b, command_b, message_b, RunOrigin::User),
            8,
        );
        assert_eq!(
            on_event(
                &server.plane,
                &server.run_deps(),
                &ordinary,
                false,
                None,
                &mut tracker
            )
            .await
            .unwrap(),
            EventAction::Ignored
        );
        assert!(!tracker.finish(run_b));
        assert_eq!(
            server.runs.bot_lanes_for_test(),
            1,
            "an ordinary RunQueued does not wake a Bot"
        );

        server.runs.stop();
        drop(admit);
        server.runs.shutdown().await;
        server.store.drain().await;
        server.store.checkpoint().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_malformed_queued_event_keeps_the_tracker_unreliable_until_a_tick_resyncs() {
        let (_directory, server) = open_server().await;
        let mut tracker = AutomationRunTracker::new();
        let malformed = event(
            EventKind::RunQueued,
            Author::Bot(Id::new()),
            None,
            serde_json::json!({"run": "not-an-id"}),
            1,
        );
        let action = on_event(
            &server.plane,
            &server.run_deps(),
            &malformed,
            false,
            None,
            &mut tracker,
        )
        .await
        .unwrap();
        assert_eq!(action, EventAction::Ignored);

        let mut backoff = Duration::ZERO;
        let mut pending_check_recovery = false;
        settle_watcher_result(
            Ok(action),
            true,
            &mut tracker,
            &mut backoff,
            &mut pending_check_recovery,
        )
        .unwrap();
        assert!(
            !tracker.reliable,
            "an empty broadcast buffer does not mask a malformed queue event"
        );
        assert!(tracker.needs_resync);
        assert_eq!(
            finished_run_interest(false, tracker.reliable, false, true),
            FinishedRunInterest::Lookup,
            "a later finish consults the record while the resync is pending"
        );

        tracker.remember_active(&[]);
        tracker.mark_resynced();
        settle_watcher_result(
            Ok(EventAction::Ticked),
            true,
            &mut tracker,
            &mut backoff,
            &mut pending_check_recovery,
        )
        .unwrap();
        assert!(tracker.reliable, "a successful tick resyncs the tracker");
        assert_eq!(
            finished_run_interest(false, tracker.reliable, true, false),
            FinishedRunInterest::ReleaseSlot
        );
        server.store.drain().await;
        server.store.checkpoint().await.unwrap();
    }

    #[test]
    fn a_failed_tick_after_lag_does_not_mark_the_tracker_synced() {
        let mut tracker = AutomationRunTracker::new();
        let mut backoff = Duration::from_secs(8);
        let mut pending_check_recovery = true;
        tracker.mark_lagged();
        assert!(
            settle_watcher_result(
                Err("the active Run read failed".to_owned()),
                true,
                &mut tracker,
                &mut backoff,
                &mut pending_check_recovery,
            )
            .is_err()
        );
        assert!(!tracker.reliable);
        assert!(tracker.needs_resync);
        assert!(pending_check_recovery);
        assert_eq!(backoff, Duration::from_secs(8));

        // A tick that rebuilt the active set before failing still waits for a
        // successful tick to settle its reliability.
        tracker.remember_active(&[Id::new()]);
        assert!(
            tracker.needs_resync,
            "a failed tick after the active read must keep the resync pending"
        );
        assert!(!tracker.reliable);
        assert!(
            settle_watcher_result(
                Err("the tick failed after rebuilding active Runs".to_owned()),
                true,
                &mut tracker,
                &mut backoff,
                &mut pending_check_recovery,
            )
            .is_err()
        );
        assert!(
            !tracker.reliable,
            "a failed tick must not mark the tracker synced"
        );
        assert!(pending_check_recovery);
        assert_eq!(
            finished_run_interest(false, tracker.reliable, false, true),
            FinishedRunInterest::Lookup
        );
        // An ignored event after the failed tick must not clear the pending
        // resync merely because the broadcast buffer is empty.
        settle_watcher_result(
            Ok(EventAction::Ignored),
            true,
            &mut tracker,
            &mut backoff,
            &mut pending_check_recovery,
        )
        .unwrap();
        assert!(
            !tracker.reliable && tracker.needs_resync,
            "an ignored event cannot settle a failed tick's resync"
        );
        tracker.mark_resynced();
        settle_watcher_result(
            Ok(EventAction::Ticked),
            true,
            &mut tracker,
            &mut backoff,
            &mut pending_check_recovery,
        )
        .unwrap();
        assert!(tracker.reliable);
        assert!(!pending_check_recovery);
        assert_eq!(backoff, Duration::ZERO);
    }

    #[test]
    fn remember_active_during_post_lag_drain_preserves_queued_runs_after_resync() {
        let mut tracker = AutomationRunTracker::new();
        let in_flight = Id::new();
        tracker.mark_lagged();
        // The resync tick rebuilt the active set and succeeded, clearing
        // `needs_resync`, while buffered events still keep `reliable == false`.
        tracker.remember_active(&[]);
        tracker.mark_resynced();
        assert!(!tracker.needs_resync && !tracker.reliable);
        // A Run queued in the backlog enters `active`, then finishes in SQL
        // before its `RunFinished` is broadcast; a second tick while draining
        // must not erase it from `active`.
        tracker.record_queued(in_flight);
        tracker.remember_active(&[]);
        tracker.mark_synced_when_drained(true);
        assert!(tracker.reliable);
        assert!(
            tracker.finish(in_flight),
            "post-resync drain ticks must keep runs recorded from the backlog"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ignored_events_leave_a_pending_check_recovery_set() {
        let (_directory, server) = open_server().await;
        let mut tracker = AutomationRunTracker::new();
        let mut pending_check_recovery = true;
        let mut backoff = Duration::from_secs(8);
        let bot = Id::new();
        let queued = queued_payload(
            bot,
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            RunOrigin::User,
        );
        let mut recovered = false;
        for index in 0..10 {
            let kind = match index % 3 {
                0 => EventKind::RunStep,
                1 => EventKind::MessageAdded,
                _ => EventKind::RunQueued,
            };
            let data = if kind == EventKind::RunQueued {
                queued.clone()
            } else {
                serde_json::json!({})
            };
            let event = event(kind, Author::User(Id::new()), None, data, index + 1);
            let action = on_event(
                &server.plane,
                &server.run_deps(),
                &event,
                pending_check_recovery,
                None,
                &mut tracker,
            )
            .await
            .unwrap();
            let before = backoff;
            settle_watcher_result(
                Ok(action),
                true,
                &mut tracker,
                &mut backoff,
                &mut pending_check_recovery,
            )
            .unwrap();
            match action {
                EventAction::Ignored => {
                    if !recovered {
                        assert!(
                            pending_check_recovery,
                            "{kind:?} must not clear a pending check recovery"
                        );
                        assert_eq!(
                            backoff, before,
                            "{kind:?} must not reset the recovery backoff"
                        );
                    }
                }
                EventAction::Ticked => {
                    assert!(
                        !pending_check_recovery,
                        "a recovery tick settles the pending check recovery"
                    );
                    assert_eq!(backoff, Duration::ZERO);
                    recovered = true;
                }
            }
        }
        assert!(
            pending_check_recovery || recovered,
            "ignored events leave the recovery for the next loop pass or tick immediately"
        );
        server.store.drain().await;
        server.store.checkpoint().await.unwrap();
    }
}
