//! App entry for the expiry startup scan, deadline watcher, and stale-Run sweep.
//!
//! The expiry policy, deadline rules, and event draft live in
//! [`neha_bot::expiry`]; this module owns the Space handle that writes due
//! expiries, enqueues their Bots, and stops with the hosting open.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use neha::diagnostics::scrub_error;
use neha::id::Id;
use neha::time::Timestamp;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

use crate::commands::plane::CommandPlane;
use crate::state::window_preview::PreviewRunLifetime;
use neha_bot::expiry::{
    Deadline, DueRequest, RUN_STALE_AFTER, expire_request, initial_deadlines_with, next_backoff,
    pending_expiries_with, schedule_request_with, stale_candidate, take_due, timestamp_after,
};
#[cfg(feature = "test-support")]
use neha_bot::expiry::{
    pause_startup_enqueue, pause_watcher_enqueue, record_startup_enqueue, record_watcher_enqueue,
    take_forced_startup_expiries, take_forced_watcher_enqueues,
};
use neha_bot::run::RunDeps;
use neha_record::state::RunView;
use neha_record::state::waits::ExpirableWait;

/// A gate the hosting open provides: true once the deployment stopped opening.
pub(crate) type StartupHalt = Arc<dyn Fn() -> bool + Send + Sync>;

/// Returns the Space identifier a test hook keys on.
#[cfg(feature = "test-support")]
fn startup_space(server: &CommandPlane) -> Option<Id> {
    server.space_id.parse().ok()
}

/// Test-only pauses at the watcher cycle boundary.
#[cfg(feature = "test-support")]
static WATCHER_CYCLE_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

/// Pauses the running watcher before its next deadline check for one Space.
#[cfg(feature = "test-support")]
pub(crate) fn pause_watcher_cycle_for_test(space: Id) -> neha_record::pause::PauseGuard<Id> {
    WATCHER_CYCLE_PAUSES.arm(space)
}

#[cfg(feature = "test-support")]
async fn pause_watcher_cycle(space: Option<Id>) {
    if let Some(space) = space {
        WATCHER_CYCLE_PAUSES.hit(&space).await;
    }
}

/// Returns whether a startup scan or watcher must stop before acting.
fn startup_stopped(server: &CommandPlane, halt: Option<&StartupHalt>) -> bool {
    server.is_closed() || server.runs.draining() || halt.is_some_and(|halt| halt())
}

/// How often the expiry cycle checks for a Run whose pump disappeared.
const STALE_SCAN_INTERVAL: Duration = Duration::from_secs(30);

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
    let pending_approvals = server
        .store
        .reader()
        .pending_approvals(None, true)
        .await
        .map_err(|error| error.to_string())?;
    let pending_requests = server
        .store
        .reader()
        .pending_vault_requests(None, None, true)
        .await
        .map_err(|error| error.to_string())?;
    let pending = {
        let state = server.state.read().map_err(|_| "state lock".to_owned())?;
        pending_expiries_with(&state, &pending_approvals, &pending_requests)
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
                let first_use = approval_first_use(server.store.as_ref(), request.wait).await;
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
            pause_watcher_cycle(startup_space(&server)).await;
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
                    let request = wait_bot(server.store.as_ref(), &server.state, wait).await;
                    let Some(bot) = request else {
                        continue;
                    };
                    let _gate = server.runs.gate(bot).await;
                    if startup_stopped(&server, halt.as_ref()) {
                        return;
                    }
                    let first_use = approval_first_use(server.store.as_ref(), wait).await;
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
                let lifetimes = server.state.read().map(|state| {
                    state
                        .runs
                        .iter()
                        .map(|(id, run)| {
                            (
                                *id,
                                if run.status.is_active() {
                                    PreviewRunLifetime::Active
                                } else {
                                    run.finished_at.map_or(PreviewRunLifetime::Unknown, |at| {
                                        PreviewRunLifetime::Finished(at)
                                    })
                                },
                            )
                        })
                        .collect::<std::collections::HashMap<_, _>>()
                });
                if let Ok(lifetimes) = lifetimes
                    && let Ok(mut runtime) = server.runtime.lock()
                {
                    runtime.window_previews.prune(now, |run| {
                        lifetimes
                            .get(&run)
                            .copied()
                            .unwrap_or(PreviewRunLifetime::Unknown)
                    });
                }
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
                            let (approval, request) = match wait {
                                ExpirableWait::Approval(id) => (
                                    server.store.reader().approval_by_id(id).await.ok().flatten(),
                                    None,
                                ),
                                ExpirableWait::Credential(id) => (
                                    None,
                                    server.store.reader().vault_request(id).await.ok().flatten(),
                                ),
                                ExpirableWait::Question(_) => (None, None),
                            };
                            let Ok(state) = server.state.read() else {
                                return;
                            };
                            schedule_request_with(
                                &state,
                                &mut deadlines,
                                wait,
                                approval.as_ref(),
                                request.as_ref(),
                            );
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        let pending_approvals = server
                            .store
                            .reader()
                            .pending_approvals(None, true)
                            .await
                            .unwrap_or_default();
                        let pending_requests = server
                            .store
                            .reader()
                            .pending_vault_requests(None, None, true)
                            .await
                            .unwrap_or_default();
                        let Ok(state) = server.state.read() else {
                            return;
                        };
                        deadlines =
                            initial_deadlines_with(&state, &pending_approvals, &pending_requests);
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
        let gate = server.runs.gate(run.bot).await;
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
        if current.status != neha_record::state::RunStatus::Running
            || server.runs.has_active_run(current.id)
        {
            continue;
        }
        let parked_behind_capacity = current.subagent.is_none() && {
            let (lane_busy, max_main) = server
                .state
                .read()
                .ok()
                .map(|state| {
                    let busy = server
                        .runs
                        .active_run_for_thread(&state, current.bot, current.chat, current.thread_id)
                        .is_some_and(|active| active != current.id);
                    let max_main = server
                        .automation
                        .effective_limits(&state)
                        .max_concurrent_runs_per_bot as usize;
                    (busy, max_main)
                })
                .unwrap_or((
                    false,
                    server
                        .automation
                        .resolved_base_limits()
                        .max_concurrent_runs_per_bot as usize,
                ));
            lane_busy
                || server
                    .runs
                    .executing_main_count(current.bot, Some(current.id))
                    >= max_main
        };
        if parked_behind_capacity {
            // A resumed Main Run legitimately parked behind another active
            // Run in its lane or behind `max_concurrent_runs_per_bot` is not
            // stalled; refresh its activity timestamp so freeing the slot
            // leaves a full grace window for its pump to resume.
            if let Ok(mut state) = server.state.write() {
                state
                    .run_activity
                    .insert(current.id, server.expiry.clock().now());
            }
            continue;
        }
        if !stale_candidate(
            &current,
            server
                .state
                .read()
                .ok()
                .and_then(|state| state.run_activity.get(&current.id).copied())
                .or(current.started_at),
            server.expiry.clock().now(),
            RUN_STALE_AFTER,
        ) {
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
        let result = neha_bot::run::fail_run_locked(
            server.store.as_ref(),
            &server.state,
            &current,
            "I could not continue my run: it stopped making progress.",
            "the Run's pump stopped before the Run finished",
        )
        .await
        .map_err(|error| error.to_string());
        match result {
            Ok(events) => {
                crate::commands::cleanup::release_ended_executions(
                    &server.runs,
                    &server.screens,
                    &events,
                );
                server.screens.release_run_lease(current.id);
                server.runs.clear_active_run(
                    current.bot,
                    current.chat,
                    current.thread_id,
                    current.id,
                    current.subagent,
                );
                if current.subagent.is_some() {
                    server.runs.note_subagent_settled(current.id);
                }
                server.runs.enqueue_deps(deps, current.bot);
                drop(gate);
                if current.subagent.is_none() {
                    match crate::commands::schedule_for_bot(
                        &server.store,
                        &server.state,
                        server.locks.groups(),
                        &server.runs,
                        current.bot,
                        server.effective_max_concurrent_runs_per_bot(),
                    )
                    .await
                    {
                        Ok(queued) => {
                            for bot in queued {
                                server.runs.enqueue_deps(deps, bot);
                            }
                        }
                        Err(error) => tracing::warn!(
                            target: "neha::runs",
                            event = "board.schedule.fail",
                            bot_id = %current.bot,
                            error = %error,
                            "the Board scheduler could not offer a recovered Bot its ready Tasks"
                        ),
                    }
                }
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

/// Resolves the Bot owning an expiring wait without reading evicted Hot
/// `State::approvals` / `State::vault_requests`.
async fn wait_bot(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    wait: ExpirableWait,
) -> Option<Id> {
    match wait {
        ExpirableWait::Approval(id) => store
            .reader()
            .approval_by_id(id)
            .await
            .ok()
            .flatten()
            .map(|view| view.bot),
        ExpirableWait::Credential(id) => store
            .reader()
            .vault_request(id)
            .await
            .ok()
            .flatten()
            .map(|view| view.bot),
        ExpirableWait::Question(_) => {
            let state = state.read().ok()?;
            wait.lookup(&state).map(|meta| meta.bot)
        }
    }
}

/// The first-use key an expiring Approval appeared on, if it was such a card.
async fn approval_first_use(
    store: &neha_record_sql::store::ProjectedStore,
    wait: ExpirableWait,
) -> Option<(Id, Id, Id)> {
    let ExpirableWait::Approval(id) = wait else {
        return None;
    };
    let approval = store.reader().approval_by_id(id).await.ok().flatten()?;
    if approval.reason != neha::record::ApprovalReason::FirstUseLocal {
        return None;
    }
    Some((approval.bot, approval.acting, approval.computer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::record::{Author, EventDraft, EventKind};
    use neha_record::clock::{Clock, ManualClock};
    use neha_record::state::RunStatus;
    use neha_record_sql::store::AppendRequest;

    #[tokio::test(flavor = "multi_thread")]
    async fn fail_stale_runs_transitions_bound_board_task_to_failed() {
        let dir = tempfile::tempdir().unwrap();
        let home =
            crate::home::Home::open_with_ticket_directory(dir.path(), dir.path().join("tickets"))
                .unwrap();
        let clock = Arc::new(ManualClock::default());
        let running = crate::space::start::start_with_clock(home, 0, clock.clone())
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(5), async {
            while clock.sleepers() == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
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
                let sql_done = running
                    .server
                    .store
                    .reader()
                    .task_by_id(task)
                    .await
                    .unwrap()
                    .is_some_and(|view| view.state == neha::record::TaskState::Failed);
                let hot_done = !running.server.state.read().unwrap().runs.contains_key(&run);
                if sql_done && hot_done {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("fail_stale_runs moves the bound Board Task to failed and removes the terminal Run from Hot state");

        let events = running
            .server
            .store
            .reader()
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
        assert!(!running.server.state.read().unwrap().runs.contains_key(&run));
        let stored_task = running
            .server
            .store
            .reader()
            .task_by_id(task)
            .await
            .unwrap()
            .expect("Task stays in tasks");
        assert_eq!(stored_task.state, neha::record::TaskState::Failed);
        assert!(stored_task.active_run.is_none());
        assert_eq!(stored_task.changed_seq, task_failed.seq);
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
        let running = crate::space::start::start_with_clock(home, 0, clock.clone())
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

    #[tokio::test]
    async fn fail_stale_runs_releases_screen_lease_of_failed_stale_run() {
        let clock = Arc::new(ManualClock::default());
        let space = crate::commands::fixtures::TestSpace::builder()
            .clock(clock.clone())
            .open()
            .await;

        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let message = Id::new();
        let run = Id::new();
        let run_command = Id::new();
        let started_at = clock.now();
        space
            .plane
            .store
            .append(
                AppendRequest::new(
                    Id::new(),
                    format!("test.stale.lease:{run}"),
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
                                "kind": "hosted",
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
                                "text": "stale screen run",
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

        let key = space
            .plane
            .screens
            .acquire_run_lease(computer, bot, run, chat, owner)
            .expect("stale Run acquires screen lease");
        assert!(space.plane.screens.run_lease_holder(key).is_some());

        clock.advance(Duration::from_secs(11 * 60));
        fail_stale_runs(&space.plane, space.deps(), None).await;

        assert_eq!(
            space
                .plane
                .store
                .reader()
                .run_by_id(run)
                .await
                .unwrap()
                .unwrap()
                .status,
            RunStatus::Failed
        );
        assert!(
            space.plane.screens.run_lease_holder(key).is_none(),
            "fail_stale_runs explicitly clears the failed Run's screen lease"
        );
    }

    #[tokio::test]
    async fn fail_stale_runs_releases_resources_of_cascade_cancelled_subagents() {
        let clock = Arc::new(ManualClock::default());
        let space = crate::commands::fixtures::TestSpace::builder()
            .clock(clock.clone())
            .open()
            .await;

        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let group = Id::new();
        let root = Id::new();
        let task = Id::new();
        let parent = Id::new();
        let child = Id::new();
        let subagent = Id::new();
        let started_at = clock.now();
        space
            .plane
            .store
            .append(
                AppendRequest::new(
                    Id::new(),
                    format!("test.stale.cascade:{parent}"),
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
                                "kind": "hosted",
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
                                "chat": group,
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
                                "run": parent,
                                "bot": bot,
                                "by": owner,
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunQueued,
                            Author::Bot(bot),
                            serde_json::json!({
                                "run": parent,
                                "chat": group,
                                "bot": bot,
                                "message": root,
                                "command": Id::new(),
                                "settles_command": false,
                                "origin": "board_task",
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunStarted,
                            Author::Bot(bot),
                            serde_json::json!({
                                "run": parent,
                                "chat": group,
                                "bot": bot,
                                "command": Id::new(),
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

        // Advance the ManualClock past RUN_STALE_AFTER (10m) so the parent is
        // stale, then start the Subagent at the new time so it is not itself a
        // stale candidate: only the parent's cascade can cancel it.
        clock.advance(Duration::from_secs(11 * 60));
        space
            .plane
            .store
            .append(
                AppendRequest::new(
                    Id::new(),
                    format!("test.stale.cascade.child:{child}"),
                    vec![
                        EventDraft::new(
                            EventKind::RunQueued,
                            Author::Bot(bot),
                            serde_json::json!({
                                "run": child,
                                "chat": group,
                                "bot": bot,
                                "message": root,
                                "command": Id::new(),
                                "settles_command": false,
                                "origin": "subagent",
                                "subagent": subagent,
                                "subagent_title": "Worker",
                                "subagent_parent": parent,
                                "input": "dig",
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunStarted,
                            Author::Bot(bot),
                            serde_json::json!({
                                "run": child,
                                "chat": group,
                                "bot": bot,
                                "command": Id::new(),
                                "message": root,
                                "subagent": subagent,
                            }),
                        )
                        .acting(owner),
                    ],
                )
                .with_at(clock.now()),
            )
            .await
            .unwrap();

        let key = space
            .plane
            .screens
            .acquire_run_lease(computer, bot, child, group, owner)
            .expect("the Subagent acquires its screen lease");

        fail_stale_runs(&space.plane, space.deps(), None).await;

        let reader = space.plane.store.reader();
        assert_eq!(
            reader.run_by_id(parent).await.unwrap().unwrap().status,
            RunStatus::Failed
        );
        assert_eq!(
            reader.run_by_id(child).await.unwrap().unwrap().status,
            RunStatus::Cancelled,
            "the Board reactor cancels the stale Task's active Subagent"
        );
        assert!(
            space.plane.screens.run_lease_holder(key).is_none(),
            "fail_stale_runs releases the cascaded Subagent's screen lease"
        );
    }
}
