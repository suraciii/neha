//! Server-authoritative expiry for unattended waiting requests.
//!
//! The record says when a request expires. This module watches those deadlines,
//! writes one expiry event for each still-pending request, and wakes the run's
//! Bot. Startup scans the projection as well, so a Space that was asleep when a
//! deadline passed catches up before it serves new work.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::record::EventDraft;
use neha::time::Timestamp;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

use crate::bot::run::RunDeps;
use crate::clock::Clock;
use crate::commands::plane::CommandPlane;
use crate::state::waits::{ExpirableWait, ExpirableWaitMeta, WaitExpiryPolicy};
use crate::state::{RunStatus, RunView, State};
use crate::store::{AppendRequest, ProjectedStore};
use neha::diagnostics::scrub_error;

/// A gate the hosting open provides: true once the deployment stopped opening.
pub(crate) type StartupHalt = Arc<dyn Fn() -> bool + Send + Sync>;

/// Test-only synthetic due Bot that reaches the startup enqueue gate.
#[cfg(feature = "test-support")]
static FORCED_STARTUP_EXPIRIES: std::sync::Mutex<Option<std::collections::HashMap<Id, Vec<Id>>>> =
    std::sync::Mutex::new(None);

/// Test-only record of the Bots the startup scan enqueued.
#[cfg(feature = "test-support")]
static STARTUP_ENQUEUES: std::sync::Mutex<Vec<(Id, Id)>> = std::sync::Mutex::new(Vec::new());

/// One installed startup scan pause.
#[cfg(feature = "test-support")]
type StartupGatePause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

/// Test-only pauses at the startup enqueue gate.
#[cfg(feature = "test-support")]
static STARTUP_GATE_PAUSES: std::sync::Mutex<
    Option<std::collections::HashMap<Id, StartupGatePause>>,
> = std::sync::Mutex::new(None);

/// Forces the next startup scan to carry one due Bot into the enqueue gate.
#[cfg(feature = "test-support")]
pub(crate) fn force_startup_expiry_for_test(space: Id, bot: Id) {
    FORCED_STARTUP_EXPIRIES
        .lock()
        .expect("forced expiry lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .entry(space)
        .or_default()
        .push(bot);
}

/// Pauses the next startup scan at the enqueue gate for one Space.
#[cfg(feature = "test-support")]
pub(crate) fn pause_startup_enqueue_for_test(space: Id) -> StartupGatePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    STARTUP_GATE_PAUSES
        .lock()
        .expect("startup gate pause lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(space, pause.clone());
    pause
}

/// Test-only synthetic due Bot that reaches the watcher enqueue gate.
#[cfg(feature = "test-support")]
static FORCED_WATCHER_ENQUEUES: std::sync::Mutex<Option<std::collections::HashMap<Id, Vec<Id>>>> =
    std::sync::Mutex::new(None);

/// Test-only record of the Bots the watcher enqueued.
#[cfg(feature = "test-support")]
static WATCHER_ENQUEUES: std::sync::Mutex<Vec<(Id, Id)>> = std::sync::Mutex::new(Vec::new());

/// Test-only pauses at the watcher enqueue gate.
#[cfg(feature = "test-support")]
static WATCHER_GATE_PAUSES: std::sync::Mutex<
    Option<std::collections::HashMap<Id, StartupGatePause>>,
> = std::sync::Mutex::new(None);

/// Forces the running watcher to carry one Bot into the enqueue gate.
#[cfg(feature = "test-support")]
pub(crate) fn force_watcher_enqueue_for_test(space: Id, bot: Id) {
    FORCED_WATCHER_ENQUEUES
        .lock()
        .expect("forced watcher enqueue lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .entry(space)
        .or_default()
        .push(bot);
}

/// Pauses the running watcher at its enqueue gate for one Space.
#[cfg(feature = "test-support")]
pub(crate) fn pause_watcher_enqueue_for_test(space: Id) -> StartupGatePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    WATCHER_GATE_PAUSES
        .lock()
        .expect("watcher gate pause lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(space, pause.clone());
    pause
}

/// Returns the Bots the watcher enqueued for one Space, and clears them.
#[cfg(feature = "test-support")]
pub(crate) fn watcher_enqueues_for_test(space: Id) -> Vec<Id> {
    let mut records = WATCHER_ENQUEUES.lock().expect("watcher enqueue record");
    let taken = records
        .iter()
        .filter(|(recorded, _)| *recorded == space)
        .map(|(_, bot)| *bot)
        .collect();
    records.retain(|(recorded, _)| *recorded != space);
    taken
}

/// Pauses at the watcher enqueue gate, when a test installed a pause.
#[cfg(feature = "test-support")]
async fn pause_watcher_enqueue(space: Option<Id>) {
    let Some(space) = space else { return };
    let pause = WATCHER_GATE_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&space)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Takes the forced watcher enqueue Bots for one Space.
#[cfg(feature = "test-support")]
fn take_forced_watcher_enqueues(space: Option<Id>) -> Vec<Id> {
    let Some(space) = space else {
        return Vec::new();
    };
    FORCED_WATCHER_ENQUEUES
        .lock()
        .ok()
        .and_then(|mut forced| forced.as_mut().and_then(|forced| forced.remove(&space)))
        .unwrap_or_default()
}

/// Records one watcher enqueue for the test assertion.
#[cfg(feature = "test-support")]
fn record_watcher_enqueue(space: Option<Id>, bot: Id) {
    if let Some(space) = space {
        WATCHER_ENQUEUES
            .lock()
            .expect("watcher enqueue record")
            .push((space, bot));
    }
}

/// Returns the Bots the startup scan enqueued for one Space, and clears them.
#[cfg(feature = "test-support")]
pub(crate) fn startup_enqueues_for_test(space: Id) -> Vec<Id> {
    let mut records = STARTUP_ENQUEUES.lock().expect("startup enqueue record");
    let taken = records
        .iter()
        .filter(|(recorded, _)| *recorded == space)
        .map(|(_, bot)| *bot)
        .collect();
    records.retain(|(recorded, _)| *recorded != space);
    taken
}

/// Pauses at the startup enqueue gate, when a test installed a pause.
#[cfg(feature = "test-support")]
async fn pause_startup_enqueue(space: Option<Id>) {
    let Some(space) = space else { return };
    let pause = STARTUP_GATE_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&space)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Takes the forced startup Bots for one Space.
#[cfg(feature = "test-support")]
fn take_forced_startup_expiries(space: Option<Id>) -> Vec<Id> {
    let Some(space) = space else {
        return Vec::new();
    };
    FORCED_STARTUP_EXPIRIES
        .lock()
        .ok()
        .and_then(|mut forced| forced.as_mut().and_then(|forced| forced.remove(&space)))
        .unwrap_or_default()
}

/// Records one startup enqueue for the test assertion.
#[cfg(feature = "test-support")]
fn record_startup_enqueue(space: Option<Id>, bot: Id) {
    if let Some(space) = space {
        STARTUP_ENQUEUES
            .lock()
            .expect("startup enqueue record")
            .push((space, bot));
    }
}

/// Returns the Space identifier a test hook keys on.
#[cfg(feature = "test-support")]
fn startup_space(server: &CommandPlane) -> Option<Id> {
    server.space_id.parse().ok()
}

/// Returns whether a startup scan or watcher must stop before acting.
fn startup_stopped(server: &CommandPlane, halt: Option<&StartupHalt>) -> bool {
    server.is_closed() || server.runs.draining() || halt.is_some_and(|halt| halt())
}

/// How often the expiry cycle checks for a Run whose pump disappeared.
const STALE_SCAN_INTERVAL: Duration = Duration::from_secs(30);
/// The minimum age of a Run's last event before a missing pump can close it.
const RUN_STALE_AFTER: Duration = Duration::from_secs(10 * 60);

/// The expiry policy and clock one Space uses.
#[derive(Clone)]
pub struct Expiry {
    clock: Arc<dyn Clock>,
    unattended_expiry: Duration,
}

impl Expiry {
    /// Uses an explicit clock and limit.
    pub(crate) fn with_clock(clock: Arc<dyn Clock>, unattended_expiry: Duration) -> Self {
        Self {
            clock,
            unattended_expiry,
        }
    }

    /// Returns the clock.
    pub(crate) fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
    }

    /// Returns the deadline a request made now carries.
    ///
    /// Delegates to [`WaitExpiryPolicy::for_run`] so one authoritative policy
    /// owns attendance and origin rules.
    ///
    /// `chain` is the claim of the Board Task in the Run's Thread as the
    /// record holds it; a Thread no Task owns leaves it absent.
    pub(crate) fn expires_at(
        &self,
        state: &State,
        run: &RunView,
        chain: Option<&crate::state::TaskChain>,
    ) -> Option<Timestamp> {
        match WaitExpiryPolicy::for_run(state, run, chain) {
            WaitExpiryPolicy::NoExpiry => None,
            policy @ WaitExpiryPolicy::Unattended => {
                policy.deadline(self.clock.now(), self.unattended_expiry)
            }
        }
    }
}

fn timestamp_after(at: Timestamp, duration: Duration) -> Timestamp {
    let micros = i64::try_from(duration.as_micros()).unwrap_or(i64::MAX);
    Timestamp::from_microseconds(at.as_microseconds().saturating_add(micros)).unwrap_or(at)
}

fn stale_candidate(
    run: &RunView,
    last_activity: Option<Timestamp>,
    now: Timestamp,
    stale_after: Duration,
) -> bool {
    run.status == RunStatus::Running
        && last_activity.is_some_and(|at| timestamp_after(at, stale_after) <= now)
}

/// Projection metadata for one due waiting request.
pub(crate) type DueRequest = ExpirableWaitMeta;

/// Returns the request when its deadline has passed and it still waits.
///
/// Answer handlers and the watcher both call this while holding the Bot gate.
/// The clock, not the watcher's event, is the authority for `now >= expires_at`.
pub(crate) fn due_request(
    state: &State,
    expiry: &Expiry,
    wait: ExpirableWait,
) -> Option<DueRequest> {
    let now = expiry.clock().now();
    let (at, meta) = wait.pending_deadline(state)?;
    (at <= now).then_some(meta)
}

/// Builds the one event that closes a due request.
pub(crate) fn expiry_draft(request: DueRequest) -> EventDraft {
    request.expiry_draft()
}

/// Writes a due request's expiry event. The caller holds the Bot gate.
pub(crate) async fn expire_request(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    expiry: &Expiry,
    wait: ExpirableWait,
) -> Result<Option<Vec<neha::record::Event>>, String> {
    let request = {
        let state = state.read().map_err(|_| "state lock".to_owned())?;
        let Some(request) = due_request(&state, expiry, wait) else {
            return Ok(None);
        };
        request
    };
    append_expiry(store, state, request).await.map(Some)
}

async fn append_expiry(
    store: &ProjectedStore,
    _state: crate::state::StateRef<'_>,
    request: DueRequest,
) -> Result<Vec<neha::record::Event>, String> {
    let kind = request.wait.expiry_event_kind();
    let appended = store
        .append(AppendRequest::new(
            request.expiry_command(),
            format!("expiry:{}:{}", kind.as_str(), request.id()),
            vec![expiry_draft(request)],
        ))
        .await
        .map_err(|error| error.to_string())?;
    Ok(appended.events)
}

type Deadline = (Timestamp, ExpirableWait);

fn take_due(deadlines: &mut BTreeSet<Deadline>, now: Timestamp) -> Vec<ExpirableWait> {
    let mut due = Vec::new();
    while let Some(&(at, wait)) = deadlines.first() {
        if at > now {
            break;
        }
        deadlines.pop_first();
        due.push(wait);
    }
    due
}

fn schedule_request(state: &State, deadlines: &mut BTreeSet<Deadline>, wait: ExpirableWait) {
    if let Some(at) = wait.lookup(state).and_then(|meta| meta.expires_at) {
        deadlines.insert((at, wait));
    }
}

fn initial_deadlines(state: &State) -> BTreeSet<Deadline> {
    pending_expiries(state)
        .into_iter()
        .map(|(at, request)| (at, request.wait))
        .collect()
}

fn next_backoff(current: Duration) -> Duration {
    if current.is_zero() {
        Duration::from_secs(1)
    } else {
        (current * 2).min(Duration::from_secs(30))
    }
}

/// Runs the startup expiry scan, then starts the deadline watcher.
///
/// The returned future resolves only after the first scan has committed its
/// events, so the listener never serves a Space with an unscanned backlog.
pub(crate) async fn spawn(
    server: Arc<CommandPlane>,
    deps: RunDeps,
    stopping: tokio::sync::broadcast::Receiver<()>,
) -> Result<JoinHandle<()>, String> {
    spawn_with_halt(server, deps, stopping, None).await
}

/// Runs the startup expiry scan behind a hosting stop gate, then the watcher.
///
/// The scan re-checks the gate before enqueueing a Bot: an open that a
/// shutdown refuses must not start a Run pump on an unpublished runtime.
pub(crate) async fn spawn_with_halt(
    server: Arc<CommandPlane>,
    deps: RunDeps,
    mut stopping: tokio::sync::broadcast::Receiver<()>,
    halt: Option<StartupHalt>,
) -> Result<JoinHandle<()>, String> {
    if startup_stopped(&server, halt.as_ref()) {
        return Ok(tokio::spawn(async {}));
    }
    // The caller subscribes before spawning: a request committed between the
    // startup scan and the first receive is already in the receiver's backlog.
    let mut events = server.events.subscribe();
    let pending = {
        let state = server.state.read().map_err(|_| "state lock".to_owned())?;
        pending_expiries(&state)
    };
    let mut deadlines: BTreeSet<Deadline> = pending
        .iter()
        .map(|(at, request)| (*at, request.wait))
        .collect();
    let now = server.expiry.clock().now();
    let due: Vec<DueRequest> = pending
        .into_iter()
        .filter(|(at, _)| *at <= now)
        .map(|(_, request)| request)
        .collect();
    #[cfg(feature = "test-support")]
    let forced = take_forced_startup_expiries(startup_space(&server));
    #[cfg(not(feature = "test-support"))]
    let forced: Vec<Id> = Vec::new();
    if !due.is_empty() || !forced.is_empty() {
        // The startup scan runs in the starting task; a spawn does not inherit
        // task-locals, so it enters its own command root here.
        let closed = crate::commands::command_root(async {
            let _answers = server.locks.approvals().await;
            for request in due {
                if startup_stopped(&server, halt.as_ref()) {
                    return Ok::<bool, String>(true);
                }
                let _gate = server.runs.gate(request.bot).await;
                if startup_stopped(&server, halt.as_ref()) {
                    return Ok(true);
                }
                let first_use = approval_first_use(&server.state, request.wait);
                if expire_request(
                    server.store.as_ref(),
                    &server.state,
                    &server.expiry,
                    request.wait,
                )
                .await?
                .is_some()
                {
                    if let Some(key) = first_use {
                        server.runs.release_first_use(key);
                    }
                    // The expiry event is durable; the enqueue is not owed once
                    // the deployment stopped: the new owner resumes the work.
                    #[cfg(feature = "test-support")]
                    pause_startup_enqueue(startup_space(&server)).await;
                    if startup_stopped(&server, halt.as_ref()) {
                        return Ok(true);
                    }
                    #[cfg(feature = "test-support")]
                    record_startup_enqueue(startup_space(&server), request.bot);
                    server.runs.enqueue_deps(&deps, request.bot);
                }
            }
            for bot in forced {
                #[cfg(feature = "test-support")]
                pause_startup_enqueue(startup_space(&server)).await;
                if startup_stopped(&server, halt.as_ref()) {
                    return Ok(true);
                }
                #[cfg(feature = "test-support")]
                record_startup_enqueue(startup_space(&server), bot);
                #[cfg(not(feature = "test-support"))]
                let _ = bot;
            }
            Ok(false)
        })
        .await?;
        if closed {
            return Ok(tokio::spawn(async {}));
        }
    }
    // A stop that began after the scan must not start the watcher either.
    if startup_stopped(&server, halt.as_ref()) {
        return Ok(tokio::spawn(async {}));
    }
    Ok(tokio::spawn(crate::commands::command_root(async move {
        let mut backoff = Duration::ZERO;
        let mut next_stale_scan = server.expiry.clock().now();
        loop {
            if startup_stopped(&server, halt.as_ref()) {
                return;
            }
            #[cfg(feature = "test-support")]
            for bot in take_forced_watcher_enqueues(startup_space(&server)) {
                pause_watcher_enqueue(startup_space(&server)).await;
                if startup_stopped(&server, halt.as_ref()) {
                    return;
                }
                record_watcher_enqueue(startup_space(&server), bot);
            }
            let now = server.expiry.clock().now();
            let due = take_due(&mut deadlines, now);
            let mut failed = false;
            if !due.is_empty() {
                let _answers = server.locks.approvals().await;
                for wait in due {
                    if startup_stopped(&server, halt.as_ref()) {
                        return;
                    }
                    let request = {
                        let Ok(state) = server.state.read() else {
                            return;
                        };
                        wait.lookup(&state).map(|meta| meta.bot)
                    };
                    let Some(bot) = request else {
                        continue;
                    };
                    let _gate = server.runs.gate(bot).await;
                    if startup_stopped(&server, halt.as_ref()) {
                        return;
                    }
                    let first_use = approval_first_use(&server.state, wait);
                    match expire_request(server.store.as_ref(), &server.state, &server.expiry, wait)
                        .await
                    {
                        Ok(Some(_)) => {
                            if let Some(key) = first_use {
                                server.runs.release_first_use(key);
                            }
                            // A hosting stop must not wake a pump on a runtime
                            // that was never published or is handing off.
                            if startup_stopped(&server, halt.as_ref()) {
                                return;
                            }
                            #[cfg(feature = "test-support")]
                            record_watcher_enqueue(startup_space(&server), bot);
                            server.runs.enqueue_deps(&deps, bot);
                        }
                        Ok(None) => {}
                        Err(error) => {
                            failed = true;
                            backoff = next_backoff(backoff);
                            deadlines.insert((
                                Timestamp::from_microseconds(
                                    server.expiry.clock().now().as_microseconds()
                                        + i64::try_from(backoff.as_micros()).unwrap_or(i64::MAX),
                                )
                                .unwrap_or(Timestamp::UNIX_EPOCH),
                                wait,
                            ));
                            tracing::warn!(
                                target: "neha::expiry",
                                event = "expiry.failed",
                                error_message = %error,
                                "cannot record an expired request"
                            );
                        }
                    }
                }
                if !failed {
                    backoff = Duration::ZERO;
                }
            }
            if !startup_stopped(&server, halt.as_ref()) && now >= next_stale_scan {
                fail_stale_runs(&server, &deps, halt.as_ref()).await;
                next_stale_scan = timestamp_after(now, STALE_SCAN_INTERVAL);
            }
            if failed {
                // Retry persistent store failures without holding the answer
                // lock or spinning on the expired deadline.
                tokio::time::sleep(backoff).await;
            }
            let next = deadlines
                .first()
                .map(|(at, _)| *at)
                .into_iter()
                .chain(std::iter::once(next_stale_scan))
                .min();
            let clock = server.expiry.clock();
            tokio::select! {
                _ = stopping.recv() => return,
                result = events.recv() => match result {
                    Ok(event) => {
                        if startup_stopped(&server, halt.as_ref()) {
                            return;
                        }
                        if let Some(wait) = ExpirableWait::from_request_event(&event) {
                            let Ok(state) = server.state.read() else {
                                return;
                            };
                            schedule_request(&state, &mut deadlines, wait);
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        let Ok(state) = server.state.read() else {
                            return;
                        };
                        deadlines = initial_deadlines(&state);
                    }
                    Err(RecvError::Closed) => return,
                },
                _ = async move {
                    if let Some(at) = next {
                        clock.sleep_until(at).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {}
            }
        }
    })))
}

/// Closes Running runs whose pump is gone and last event is old. The
/// active-pump recheck happens under the Bot gate, the same gate that starts a
/// Run, so a newly live pump cannot be failed by this sweep. A remaining
/// recovery marker protects only the restart-to-pump handoff; the pump clears
/// it when taking over.
async fn fail_stale_runs(server: &CommandPlane, deps: &RunDeps, halt: Option<&StartupHalt>) {
    if startup_stopped(server, halt) {
        return;
    }
    let now = server.expiry.clock().now();
    let candidates: Vec<RunView> = {
        let Ok(state) = server.state.read() else {
            return;
        };
        state
            .runs
            .values()
            .filter(|run| !state.is_recovering(run))
            .filter(|run| {
                stale_candidate(
                    run,
                    state.run_activity.get(&run.id).copied().or(run.started_at),
                    now,
                    RUN_STALE_AFTER,
                )
            })
            .cloned()
            .collect()
    };
    for run in candidates {
        let _gate = server.runs.gate(run.bot).await;
        if startup_stopped(server, halt) {
            return;
        }
        let current = {
            let Ok(state) = server.state.read() else {
                return;
            };
            state.runs.get(&run.id).cloned()
        };
        let Some(current) = current else {
            continue;
        };
        if server.runs.has_active_run(current.id)
            || !stale_candidate(
                &current,
                server
                    .state
                    .read()
                    .ok()
                    .and_then(|state| state.run_activity.get(&current.id).copied())
                    .or(current.started_at),
                server.expiry.clock().now(),
                RUN_STALE_AFTER,
            )
        {
            continue;
        }
        tracing::warn!(
            target: "neha::runs",
            event = "run.stale",
            run_id = %current.id,
            bot_id = %current.bot,
            budget_deadline = current.budget_deadline.map(|deadline| deadline.to_string()),
            "a Run has no live pump and stopped making progress"
        );
        let result = crate::bot::run::fail_run_locked(
            server.store.as_ref(),
            &server.state,
            &current,
            "I could not continue my run: it stopped making progress.",
            "the Run's pump stopped before the Run finished",
        )
        .await
        .map_err(|error| error.to_string());
        match result {
            Ok(_) => {
                server
                    .runs
                    .clear_active_run(current.bot, current.id, current.subagent);
                server.runs.enqueue_deps(deps, current.bot);
            }
            Err(error) => tracing::warn!(
                target: "neha::runs",
                event = "run.recover.failed",
                run_id = %current.id,
                error_message = scrub_error(&error).as_str(),
                "cannot record a stale Run's failure"
            ),
        }
    }
}

/// The first-use key an expiring Approval appeared on, if it was such a card.
fn approval_first_use(
    state: crate::state::StateRef<'_>,
    wait: ExpirableWait,
) -> Option<(Id, Id, Id)> {
    let ExpirableWait::Approval(id) = wait else {
        return None;
    };
    let state = state.read().ok()?;
    let approval = state.approvals.iter().find(|view| view.approval == id)?;
    if approval.reason != neha::record::ApprovalReason::FirstUseLocal {
        return None;
    }
    Some((approval.bot, approval.acting, approval.computer))
}

pub(crate) fn pending_expiries(state: &State) -> Vec<(Timestamp, DueRequest)> {
    ExpirableWait::all_pending(state)
}

#[cfg(test)]
mod tests {
    use neha::record::{Author, EventKind};

    use super::*;
    use crate::clock::ManualClock;

    #[test]
    fn scheduler_recomputes_only_for_requests_and_bounds_backoff() {
        let question = Id::new();
        let event = neha::record::Event {
            seq: neha::seq::Seq::ZERO,
            kind: EventKind::QuestionRequested,
            version: 1,
            at: Timestamp::UNIX_EPOCH,
            author: Author::Bot(Id::new()),
            acting: Some(Id::new()),
            command: None,
            data: serde_json::json!({"question": question}),
        };
        assert_eq!(
            ExpirableWait::from_request_event(&event),
            Some(ExpirableWait::Question(question))
        );
        let message = neha::record::Event {
            kind: EventKind::MessageAdded,
            ..event.clone()
        };
        assert_eq!(ExpirableWait::from_request_event(&message), None);
        assert_eq!(next_backoff(Duration::ZERO), Duration::from_secs(1));
        assert_eq!(next_backoff(Duration::from_secs(1)), Duration::from_secs(2));
        assert_eq!(
            next_backoff(Duration::from_secs(30)),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn scheduler_consumes_only_the_due_deadline_prefix() {
        let now = Timestamp::from_microseconds(100).unwrap();
        let first = Id::new();
        let second = Id::new();
        let future = Id::new();
        let mut deadlines = BTreeSet::from([
            (now, ExpirableWait::Approval(first)),
            (now, ExpirableWait::Question(second)),
            (
                Timestamp::from_microseconds(101).unwrap(),
                ExpirableWait::Credential(future),
            ),
        ]);
        assert_eq!(
            take_due(&mut deadlines, now),
            vec![
                ExpirableWait::Approval(first),
                ExpirableWait::Question(second),
            ]
        );
        assert_eq!(deadlines.len(), 1);
        assert_eq!(deadlines.first().unwrap().1.request_id(), future);
    }

    #[test]
    fn an_expiry_retry_uses_the_same_command() {
        let request = Id::new();
        assert_eq!(
            ExpirableWait::Approval(request).expiry_command(),
            ExpirableWait::Approval(request).expiry_command()
        );
        assert_ne!(
            ExpirableWait::Approval(request).expiry_command(),
            ExpirableWait::Question(request).expiry_command()
        );
        assert_ne!(
            ExpirableWait::Approval(request).expiry_command(),
            ExpirableWait::Approval(Id::new()).expiry_command()
        );
    }

    #[test]
    fn a_run_without_a_user_source_has_a_deadline() {
        let state = State::default();
        let clock = Arc::new(ManualClock::default());
        let expiry = Expiry::with_clock(clock.clone(), Duration::from_secs(60));
        let run = RunView {
            cwd_configured: false,
            result: None,
            delivered: false,
            tainted: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            id: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
            acting: Id::new(),
            command: Id::new(),
            settles_command: true,
            origin: neha::record::RunOrigin::User,
            standing_work: None,
            quiet: false,
            standing_command: None,
            standing_interval: None,
            standing_generation: None,
            standing_scheduled_at: None,
            standing_manual: false,
            standing_instruction: None,
            session_time_zone: None,
            budget_deadline: None,
            allow_silent: false,
            message: Id::new(),
            thread_id: None,
            seq: neha::seq::Seq::ZERO,
            started: None,
            started_at: None,
            finished_at: None,
            status: RunStatus::Running,
            reply: None,
            usage: None,
            usage_seq: neha::seq::Seq::ZERO,
            error: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            once_grant: None,
            once_read_grant: None,
            computer: None,
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            waiting: None,
        };
        assert!(!state.attended(&run));
        assert_eq!(
            expiry.expires_at(&state, &run, None),
            Some(Timestamp::from_microseconds(clock.now().as_microseconds() + 60_000_000).unwrap())
        );
    }

    fn running_run(now: Timestamp) -> RunView {
        RunView {
            cwd_configured: false,
            result: None,
            delivered: false,
            tainted: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            id: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
            acting: Id::new(),
            command: Id::new(),
            settles_command: false,
            allow_silent: false,
            origin: neha::record::RunOrigin::User,
            standing_work: None,
            quiet: false,
            standing_command: None,
            standing_interval: None,
            standing_generation: None,
            standing_scheduled_at: None,
            standing_manual: false,
            standing_instruction: None,
            session_time_zone: None,
            budget_deadline: Some(
                Timestamp::from_microseconds(now.as_microseconds() - 61_000_000).unwrap(),
            ),
            message: Id::new(),
            thread_id: None,
            seq: neha::seq::Seq::ZERO,
            started: None,
            started_at: Some(
                Timestamp::from_microseconds(now.as_microseconds() - 601_000_000).unwrap(),
            ),
            finished_at: None,
            status: RunStatus::Running,
            reply: None,
            usage: None,
            usage_seq: neha::seq::Seq::ZERO,
            error: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            once_grant: None,
            once_read_grant: None,
            computer: None,
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            waiting: None,
        }
    }

    #[test]
    fn a_stale_run_needs_old_activity_but_not_an_exhausted_budget() {
        let now = Timestamp::from_microseconds(2_000_000_000).unwrap();
        let mut run = running_run(now);
        let old = Timestamp::from_microseconds(now.as_microseconds() - 601_000_000).unwrap();
        assert!(stale_candidate(&run, Some(old), now, RUN_STALE_AFTER));

        let recent = Timestamp::from_microseconds(now.as_microseconds() - 599_000_000).unwrap();
        assert!(!stale_candidate(&run, Some(recent), now, RUN_STALE_AFTER));

        run.budget_deadline =
            Some(Timestamp::from_microseconds(now.as_microseconds() + 60_000_000).unwrap());
        assert!(stale_candidate(&run, Some(old), now, RUN_STALE_AFTER));

        run.status = RunStatus::Waiting;
        assert!(!stale_candidate(&run, Some(old), now, RUN_STALE_AFTER));
    }

    #[test]
    fn run_activity_is_derived_and_absent_from_persisted_state() {
        let mut state = State::default();
        state.run_activity.insert(Id::new(), Timestamp::UNIX_EPOCH);
        let value = serde_json::to_value(&state).unwrap();
        assert!(value.get("run_activity").is_none());
        let restored: State = serde_json::from_value(value).unwrap();
        assert!(restored.run_activity.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fail_stale_runs_transitions_bound_board_task_to_failed() {
        let dir = tempfile::tempdir().unwrap();
        let home =
            crate::home::Home::open_with_ticket_directory(dir.path(), dir.path().join("tickets"))
                .unwrap();
        let clock = Arc::new(ManualClock::default());
        let running = crate::server::start_with_clock(home, 0, clock.clone())
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(5), async {
            while clock.sleepers() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("expiry watcher armed its timer");

        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let root = Id::new();
        let task = Id::new();
        let run = Id::new();
        let run_command = Id::new();
        let started_at = clock.now();
        running
            .server
            .store
            .append(
                AppendRequest::new(
                    Id::new(),
                    format!("test.stale.board.task:{task}"),
                    vec![
                        EventDraft::new(
                            EventKind::UserJoined,
                            Author::User(owner),
                            serde_json::json!({
                                "display_name": "Owner",
                                "is_admin": true,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(owner),
                            serde_json::json!({
                                "computer": computer,
                                "owner": owner,
                                "kind": "managed",
                                "workspace": "/tmp/workspace",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::BotCreated,
                            Author::User(owner),
                            serde_json::json!({
                                "bot": bot,
                                "owner": owner,
                                "name": "Worker",
                                "computer": computer,
                                "chat": chat,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::GroupCreated,
                            Author::User(owner),
                            serde_json::json!({
                                "group": group,
                                "owner": owner,
                                "name": "Ops",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::GroupGrantSet,
                            Author::User(owner),
                            serde_json::json!({
                                "group": group,
                                "principal": {"kind": "bot", "id": bot},
                                "role": "post",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::MessageAdded,
                            Author::User(owner),
                            serde_json::json!({
                                "message": root,
                                "chat": group,
                                "text": "stale task",
                                "mentions": [],
                                "all_bots": false,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::TaskCreated,
                            Author::User(owner),
                            serde_json::json!({
                                "task": task,
                                "group": group,
                                "root_message": root,
                                "owner": owner,
                                "state": "ready",
                                "tags": [],
                                "needs": [],
                            }),
                        ),
                        EventDraft::new(
                            EventKind::TaskStateChanged,
                            Author::Bot(bot),
                            serde_json::json!({
                                "task": task,
                                "state": "claimed",
                                "run": run,
                                "bot": bot,
                                "by": owner,
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunQueued,
                            Author::Bot(bot),
                            serde_json::json!({
                                "run": run,
                                "chat": group,
                                "bot": bot,
                                "message": root,
                                "command": run_command,
                                "settles_command": false,
                                "origin": "board_task",
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunStarted,
                            Author::Bot(bot),
                            serde_json::json!({
                                "run": run,
                                "chat": group,
                                "bot": bot,
                                "command": run_command,
                                "message": root,
                            }),
                        )
                        .acting(owner),
                    ],
                )
                .with_at(started_at),
            )
            .await
            .unwrap();

        // Advance the ManualClock past RUN_STALE_AFTER (10m) so fail_stale_runs closes the Run.
        clock.advance(Duration::from_secs(11 * 60));

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let done = running
                    .server
                    .state
                    .read()
                    .unwrap()
                    .tasks
                    .get(&task)
                    .is_some_and(|view| view.state == neha::record::TaskState::Failed);
                if done {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("fail_stale_runs moves the bound Board Task to failed");

        let events = running
            .server
            .store
            .events_from(neha::seq::Seq::ZERO, 1000)
            .await
            .unwrap()
            .events;
        let finished = events
            .iter()
            .find(|event| {
                event.kind == EventKind::RunFinished && event.data["run"] == serde_json::json!(run)
            })
            .expect("stale sweep writes RunFinished");
        let task_failed = events
            .iter()
            .find(|event| {
                event.kind == EventKind::TaskStateChanged
                    && event.data["task"] == serde_json::json!(task)
                    && event.data["state"] == serde_json::json!("failed")
            })
            .expect("stale sweep writes TaskStateChanged(Failed)");
        assert_eq!(
            task_failed.command, finished.command,
            "fail_stale_runs commits TaskStateChanged(Failed) atomically with RunFinished"
        );
        assert!(task_failed.seq < finished.seq);
        {
            let state = running.server.state.read().unwrap();
            assert!(!state.runs.contains_key(&run));
            assert_eq!(state.tasks[&task].state, neha::record::TaskState::Failed);
            assert!(state.tasks[&task].active_run.is_none());
            assert_eq!(state.tasks[&task].changed_seq, task_failed.seq);
        }
        assert_eq!(
            running
                .server
                .store
                .reader()
                .run_by_id(run)
                .await
                .unwrap()
                .unwrap()
                .status,
            RunStatus::Failed
        );
        assert_eq!(
            running
                .server
                .store
                .reader()
                .active_task_for_run(run)
                .await
                .unwrap(),
            None
        );

        running.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fail_stale_runs_skips_a_draining_space() {
        let dir = tempfile::tempdir().unwrap();
        let home =
            crate::home::Home::open_with_ticket_directory(dir.path(), dir.path().join("tickets"))
                .unwrap();
        let clock = Arc::new(ManualClock::default());
        let running = crate::server::start_with_clock(home, 0, clock.clone())
            .await
            .unwrap();

        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let message = Id::new();
        let run = Id::new();
        let run_command = Id::new();
        let started_at = clock.now();
        running
            .server
            .store
            .append(
                AppendRequest::new(
                    Id::new(),
                    format!("test.stale.drain:{run}"),
                    vec![
                        EventDraft::new(
                            EventKind::UserJoined,
                            Author::User(owner),
                            serde_json::json!({
                                "display_name": "Owner",
                                "is_admin": true,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(owner),
                            serde_json::json!({
                                "computer": computer,
                                "owner": owner,
                                "kind": "managed",
                                "workspace": "/tmp/workspace",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::BotCreated,
                            Author::User(owner),
                            serde_json::json!({
                                "bot": bot,
                                "owner": owner,
                                "name": "Worker",
                                "computer": computer,
                                "chat": chat,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ChatCreated,
                            Author::User(owner),
                            serde_json::json!({
                                "chat": chat,
                                "owner": owner,
                                "bot": bot,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::MessageAdded,
                            Author::User(owner),
                            serde_json::json!({
                                "message": message,
                                "chat": chat,
                                "text": "drained run",
                                "mentions": [],
                                "all_bots": false,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::RunQueued,
                            Author::Bot(bot),
                            serde_json::json!({
                                "run": run,
                                "chat": chat,
                                "bot": bot,
                                "message": message,
                                "command": run_command,
                                "settles_command": true,
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunStarted,
                            Author::Bot(bot),
                            serde_json::json!({
                                "run": run,
                                "chat": chat,
                                "bot": bot,
                                "command": run_command,
                                "message": message,
                            }),
                        )
                        .acting(owner),
                    ],
                )
                .with_at(started_at),
            )
            .await
            .unwrap();

        // Mark the Space draining (simulating a cleanly parked Run awaiting
        // handoff) and advance past RUN_STALE_AFTER.
        running.server.begin_pod_drain();
        clock.advance(Duration::from_secs(11 * 60));

        fail_stale_runs(&running.server.plane, &running.server.run_deps(), None).await;

        let status = running
            .server
            .state
            .read()
            .unwrap()
            .runs
            .get(&run)
            .map(|view| view.status);
        assert_eq!(
            status,
            Some(RunStatus::Running),
            "fail_stale_runs must never fail a cleanly drained Run"
        );
        running.shutdown().await;
    }
}
