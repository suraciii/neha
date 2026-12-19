//! App entry for Standing Work startup scans and the deadline watcher.
//!
//! Scheduling rules, limits, and idempotent firing live in
//! [`neha_bot::automation`]; this module owns the Space handle that scans at
//! startup, watches deadlines, wakes Bots, and stops with the hosting open.

use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::record::{Event, EventKind, RunFinished, RunOrigin};
use neha::time::Timestamp;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

use crate::server::SpaceServer;
use neha_bot::automation::{StandingOps, fire_command, latest_due_with};
use neha_record::state::{RunStatus, StandingWorkView};

/// A gate the hosting open provides: true once the deployment stopped opening.
pub(crate) type StartupHalt = Arc<dyn Fn() -> bool + Send + Sync>;

/// Test-only synthetic wake Bot that reaches the startup wake gate.
#[cfg(feature = "test-support")]
static FORCED_STARTUP_WAKES: std::sync::Mutex<Option<std::collections::HashMap<Id, Vec<Id>>>> =
    std::sync::Mutex::new(None);

/// Test-only record of the Bots the startup scan woke.
#[cfg(feature = "test-support")]
static STARTUP_WAKES: std::sync::Mutex<Vec<(Id, Id)>> = std::sync::Mutex::new(Vec::new());

/// One installed startup wake pause.
#[cfg(feature = "test-support")]
type StartupWakePause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

/// Test-only pauses at the startup wake gate.
#[cfg(feature = "test-support")]
static STARTUP_WAKE_PAUSES: std::sync::Mutex<
    Option<std::collections::HashMap<Id, StartupWakePause>>,
> = std::sync::Mutex::new(None);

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
pub(crate) fn pause_startup_wake_for_test(space: Id) -> StartupWakePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    STARTUP_WAKE_PAUSES
        .lock()
        .expect("startup wake pause lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(space, pause.clone());
    pause
}

/// Returns the Bots the startup scan woke for one Space, and clears them.
#[cfg(feature = "test-support")]
pub(crate) fn startup_wakes_for_test(space: Id) -> Vec<Id> {
    let mut records = STARTUP_WAKES.lock().expect("startup wake record");
    let taken = records
        .iter()
        .filter(|(recorded, _)| *recorded == space)
        .map(|(_, bot)| *bot)
        .collect();
    records.retain(|(recorded, _)| *recorded != space);
    taken
}

/// Pauses at the startup wake gate, when a test installed a pause.
#[cfg(feature = "test-support")]
async fn pause_startup_wake(space: Option<Id>) {
    let Some(space) = space else { return };
    let pause = STARTUP_WAKE_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&space)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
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
            .push((space, bot));
    }
}

/// Returns the Space identifier a test hook keys on.
#[cfg(feature = "test-support")]
fn startup_space(server: &SpaceServer) -> Option<Id> {
    server.space_id.parse().ok()
}

/// Returns whether a startup scan or watcher must stop before acting.
fn startup_stopped(server: &SpaceServer, halt: Option<&StartupHalt>) -> bool {
    server.is_closed() || server.runs.draining() || halt.is_some_and(|halt| halt())
}

fn next_backoff(current: Duration) -> Duration {
    if current.is_zero() {
        Duration::from_secs(1)
    } else {
        (current * 2).min(Duration::from_secs(30))
    }
}

/// Backs off after one failed Standing Work pass and waits for the retry.
///
/// The caller keeps any Standing lock it holds across this wait, so the
/// failure path stays serialised with the tick it belongs to. `true` means the
/// Space started stopping and the caller must return.
async fn wait_after_failure(
    server: &SpaceServer,
    stopping: &mut tokio::sync::broadcast::Receiver<()>,
    error: &str,
    message: &'static str,
    backoff: &mut Duration,
    pending_check_recovery: &mut bool,
) -> bool {
    *pending_check_recovery = true;
    *backoff = next_backoff(*backoff);
    tracing::warn!(target: "neha::standing", event = "standing.failed", error_message = %error, "{}", message);
    let retry = Timestamp::from_microseconds(
        server.expiry.clock().now().as_microseconds()
            + i64::try_from(backoff.as_micros()).unwrap_or(i64::MAX),
    )
    .unwrap_or(Timestamp::UNIX_EPOCH);
    tokio::select! {
        _ = stopping.recv() => true,
        _ = server.expiry.clock().sleep_until(retry) => false,
    }
}

/// Runs the startup scan and then the record-driven deadline watcher.
pub(crate) async fn spawn(server: Arc<SpaceServer>) -> Result<JoinHandle<()>, String> {
    spawn_with_halt(server, None).await
}

/// Runs the startup scan behind a hosting stop gate, then the watcher.
///
/// The scan re-checks the gate before firing or waking Standing Work: an open
/// that a shutdown refuses must not start a Run pump on an unpublished runtime.
pub(crate) async fn spawn_with_halt(
    server: Arc<SpaceServer>,
    halt: Option<StartupHalt>,
) -> Result<JoinHandle<()>, String> {
    if startup_stopped(&server, halt.as_ref()) {
        return Ok(tokio::spawn(async {}));
    }
    let mut events = server.events.subscribe();
    let mut stopping = server.subscribe_stopping();
    {
        // The startup scan runs in the starting task; a spawn does not inherit
        // task-locals, so it enters its own command root here.
        crate::commands::command_root(async {
            if startup_stopped(&server, halt.as_ref()) {
                return Ok::<(), String>(());
            }
            let _decision = server.standing.lock.lock().await;
            let ops = server.standing_ops();
            ops.scan_stale().await.map_err(|error| error.to_string())?;
            tick_with_halt(&server, &ops, true, halt.as_ref())
                .await
                .map_err(|error| error.to_string())?;
            Ok::<(), String>(())
        })
        .await?;
    }
    // A stop that began after the scan must not start the watcher either.
    if startup_stopped(&server, halt.as_ref()) {
        return Ok(tokio::spawn(async {}));
    }
    Ok(tokio::spawn(crate::commands::command_root(async move {
        let mut backoff = Duration::ZERO;
        let mut pending_check_recovery = false;
        loop {
            if startup_stopped(&server, halt.as_ref()) {
                return;
            }
            let now = server.expiry.clock().now();
            let next = if pending_check_recovery {
                Some(now)
            } else {
                next_wake(&server, now)
            };
            let clock = server.expiry.clock();
            tokio::select! {
                _ = stopping.recv() => return,
                result = events.recv() => match result {
                    Ok(event) => {
                        if startup_stopped(&server, halt.as_ref()) {
                            return;
                        }
                        if let Err(error) =
                            on_event(&server, &event, pending_check_recovery, halt.as_ref())
                                .await
                        {
                            if wait_after_failure(
                                &server,
                                &mut stopping,
                                &error,
                                "cannot process Standing Work",
                                &mut backoff,
                                &mut pending_check_recovery,
                            )
                            .await
                            {
                                return;
                            }
                        } else {
                            backoff = Duration::ZERO;
                            pending_check_recovery = false;
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        let _decision = server.standing.lock.lock().await;
                        if let Err(error) =
                            tick_with_halt(&server, &server.standing_ops(), true, halt.as_ref())
                                .await
                        {
                            if wait_after_failure(
                                &server,
                                &mut stopping,
                                &error,
                                "cannot scan Standing Work",
                                &mut backoff,
                                &mut pending_check_recovery,
                            )
                            .await
                            {
                                return;
                            }
                        } else {
                            backoff = Duration::ZERO;
                            pending_check_recovery = false;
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
                    if startup_stopped(&server, halt.as_ref()) {
                        return;
                    }
                    let _decision = server.standing.lock.lock().await;
                    if startup_stopped(&server, halt.as_ref()) {
                        return;
                    }
                    if let Err(error) =
                        tick_with_halt(&server, &server.standing_ops(), true, halt.as_ref()).await
                    {
                        if wait_after_failure(
                            &server,
                            &mut stopping,
                            &error,
                            "cannot fire Standing Work",
                            &mut backoff,
                            &mut pending_check_recovery,
                        )
                        .await
                        {
                            return;
                        }
                    } else {
                        backoff = Duration::ZERO;
                        pending_check_recovery = false;
                    }
                }
            }
        }
    })))
}

async fn on_event(
    server: &Arc<SpaceServer>,
    event: &Event,
    recover_checks: bool,
    halt: Option<&StartupHalt>,
) -> Result<(), String> {
    let _decision = server.standing.lock.lock().await;
    if startup_stopped(server, halt) {
        return Ok(());
    }
    let ops = server.standing_ops();
    if event.kind == EventKind::RunFinished {
        let finished: RunFinished =
            serde_json::from_value(event.data.clone()).map_err(|error| error.to_string())?;
        let hot_run = server
            .state
            .read()
            .map_err(|_| "state lock".to_owned())?
            .runs
            .get(&finished.run)
            .cloned();
        let run = match hot_run {
            Some(run) => Some(run),
            None => server
                .store
                .reader()
                .run_by_id(finished.run)
                .await
                .map_err(|error| error.to_string())?,
        };
        if let Some(run) = run
            && let Some(work) = run.standing_work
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
    }
    tick_with_halt(server, &ops, recover_checks, halt).await
}

async fn tick_with_halt(
    server: &Arc<SpaceServer>,
    ops: &StandingOps<'_>,
    recover_checks: bool,
    halt: Option<&StartupHalt>,
) -> Result<(), String> {
    if startup_stopped(server, halt) {
        return Ok(());
    }
    ops.scan_stale().await.map_err(|error| error.to_string())?;
    let work_ids: Vec<Id> = server
        .state
        .read()
        .map_err(|_| "state lock".to_owned())?
        .standing_work
        .keys()
        .copied()
        .collect();
    for work in work_ids {
        if startup_stopped(server, halt) {
            return Ok(());
        }
        ops.maybe_auto_pause(work)
            .await
            .map_err(|error| error.to_string())?;
    }
    let now = server.expiry.clock().now();
    let candidate_works: Vec<(StandingWorkView, Timestamp)> = {
        let state = server.state.read().map_err(|_| "state lock".to_owned())?;
        if state.standing_work_paused {
            // A global pause writes no skipped firing; resume recalculates
            // every next_due from that instant.
            Vec::new()
        } else {
            state
                .standing_work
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
    let reader = server.store.reader();
    for (work, first) in candidate_works {
        let handled = reader
            .standing_handled_occurrences(work.work, first, Some(now))
            .await
            .map_err(|error| error.to_string())?;
        if let Some(at) = latest_due_with(&work, now, |cursor| handled.contains(&cursor)) {
            due.push((work.work, at));
        }
    }
    for (work, at) in due {
        if startup_stopped(server, halt) {
            return Ok(());
        }
        // A Space that paused every Automation after the due scan must not
        // record a skipped firing.
        if server
            .state
            .read()
            .map_err(|_| "state lock".to_owned())?
            .standing_work_paused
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
            .standing_unfired_checks()
            .await
            .map_err(|error| error.to_string())?;
        for check in checks {
            if startup_stopped(server, halt) {
                return Ok(());
            }
            ops.complete_check(check)
                .await
                .map_err(|error| error.to_string())?;
        }
    }
    wake_standing_bots(server, halt).await?;
    Ok(())
}

async fn wake_standing_bots(
    server: &Arc<SpaceServer>,
    halt: Option<&StartupHalt>,
) -> Result<(), String> {
    if startup_stopped(server, halt) {
        return Ok(());
    }
    let active_ids = server
        .store
        .reader()
        .standing_active_runs(None)
        .await
        .map_err(|error| error.to_string())?;
    let bots: Vec<Id> = if active_ids.is_empty() {
        Vec::new()
    } else {
        let state = server.state.read().map_err(|_| "state lock".to_owned())?;
        let mut bots: Vec<Id> = active_ids
            .into_iter()
            .filter_map(|id| state.runs.get(&id))
            .filter(|run| run.origin == RunOrigin::StandingWork && run.status == RunStatus::Queued)
            .map(|run| run.bot)
            .collect();
        bots.sort_unstable();
        bots.dedup();
        bots
    };
    for bot in bots {
        if startup_stopped(server, halt) {
            return Ok(());
        }
        server.runs.enqueue_deps(&server.run_deps(), bot);
        #[cfg(feature = "test-support")]
        record_startup_wake(startup_space(server), bot);
    }
    #[cfg(feature = "test-support")]
    for bot in take_forced_startup_wakes(startup_space(server)) {
        pause_startup_wake(startup_space(server)).await;
        if startup_stopped(server, halt) {
            return Ok(());
        }
        record_startup_wake(startup_space(server), bot);
    }
    Ok(())
}

fn next_wake(server: &SpaceServer, now: Timestamp) -> Option<Timestamp> {
    if let Ok(state) = server.state.read()
        && state.standing_work_paused
    {
        // While every Automation is paused, overdue schedules wait for the
        // resume event instead of waking the watcher repeatedly. A queued Run
        // that will still turn stale keeps its deadline.
        return state
            .runs
            .values()
            .filter_map(neha_record::state::schedule::queued_stale_deadline)
            .filter(|stale| *stale > now)
            .min();
    }
    server.store.next_standing_wake(now).ok().flatten()
}

impl SpaceServer {
    /// Builds the shared Standing Work operation seam.
    pub(crate) fn standing_ops(&self) -> StandingOps<'_> {
        StandingOps {
            store: &self.store,
            state: &self.state,
            events: &self.events,
            runs: &self.runs,
            links: self.links.as_ref(),
            expiry: &self.expiry,
            control: &self.standing,
            server: Some(self.plane.as_ref()),
            quota: Some(self.plane.as_ref()),
        }
    }
}
