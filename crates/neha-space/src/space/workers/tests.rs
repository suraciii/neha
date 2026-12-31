//! The fleet manager's unit tests.
//!
//! They drive [`super::ManagerState`] against a scripted Supervisor through a
//! real [`crate::workers::WorkerRuntime`], so they live beside the manager.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::Router;
use axum::response::IntoResponse as _;
use axum::routing::{get, post};
use neha::id::Id;
use neha_supervisor_client::{CapacityPressure, StartPriority};
use serde_json::json;

use super::test_support::{
    close_space, manager_space, recorded_operations, recording_supervisor, run_manager_tick,
};
use crate::workers::{
    COMPUTER_READY_WAKE_PROMPT, DEFERRED_WAKE_TTL, DeferredComputerWake, DemandKind, READY_GRACE,
    START_RETRY_BACKOFF, WorkerPhase,
};
use neha_record::state::RunStatus;

use super::{
    ManagerSpawn, ManagerState, ManagerTask, PassTrigger, demanded, deterministic_jitter,
    effective_start_priority, is_worker_idle, live_interactive_demand, poll_pressure_if_due,
    pressure_poll_interval, pressured_idle_windows,
};

/// A projected Run with the fields the manager's demand check reads.
fn run_view(id: Id, status: neha_record::state::RunStatus) -> neha_record::state::RunView {
    neha_record::state::RunView {
        queued_at: None,
        cwd_configured: false,
        id,
        chat: Id::new(),
        bot: Id::new(),
        acting: Id::new(),
        command: Id::new(),
        settles_command: true,
        origin: neha::record::RunOrigin::User,
        origin_attended: false,
        origin_automation: None,
        automation: None,
        quiet: false,
        automation_command: None,
        automation_interval: None,
        automation_generation: None,
        automation_scheduled_at: None,
        automation_manual: false,
        automation_instruction: None,
        session_time_zone: None,
        budget_deadline: None,
        allow_silent: false,
        message: Id::new(),
        thread_id: None,
        seq: neha::seq::Seq::ZERO,
        started: None,
        started_at: None,
        finished_at: None,
        status,
        reply: None,
        usage: None,
        usage_seq: neha::seq::Seq::ZERO,
        error: None,
        error_code: None,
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
        result: None,
        delivered: false,
        tainted: None,
        external_taint: None,
        subagent: None,
        subagent_title: None,
        subagent_parent: None,
        input: None,
        locale: None,
    }
}

#[test]
fn an_event_pass_that_skips_an_in_flight_computer_owes_one_follow_up() {
    let computer = Id::new();
    let mut state = ManagerState::default();
    state.in_flight.insert(computer);

    // The independent interval deadline only skips the Computer: the next
    // deadline re-evaluates it, so no follow-up is owed.
    assert!(!state.begin_computer(computer, false));
    assert!(state.pending_pass.is_empty());

    // Demand that arrives while a task is in flight is owed a pass.
    assert!(!state.begin_computer(computer, true));
    assert!(state.pending_pass.contains(&computer));

    // The task's completion reports the follow-up exactly once.
    assert_eq!(state.release_computer(computer), Some(computer));
    assert_eq!(
        state.release_computer(computer),
        None,
        "a completion without new demand ran an extra pass"
    );

    // The follow-up pass spawns the task and clears the debt.
    assert!(state.begin_computer(computer, true));
    assert!(state.pending_pass.is_empty());
    assert!(state.in_flight.contains(&computer));
}

#[test]
fn completing_one_computer_does_not_re_mark_another() {
    let (first, second) = (Id::new(), Id::new());
    let mut state = ManagerState::default();
    state.in_flight.insert(first);
    state.in_flight.insert(second);

    // One demand pass cannot serve either Computer, so each owes its own
    // follow-up.
    assert!(!state.begin_computer(first, true));
    assert!(!state.begin_computer(second, true));
    assert_eq!(state.pending_pass.len(), 2);

    // Completing the first reports only the first; the second's debt is
    // untouched, so one completion can never reschedule the other.
    assert_eq!(state.release_computer(first), Some(first));
    assert!(!state.pending_pass.contains(&first));
    assert!(state.pending_pass.contains(&second));
    assert!(!state.in_flight.contains(&first));
    assert!(state.in_flight.contains(&second));

    // Completing the second clears the last debt. Completions never create
    // new debt, so a settled manager stays settled.
    assert_eq!(state.release_computer(second), Some(second));
    assert!(state.pending_pass.is_empty());
    assert_eq!(state.release_computer(first), None);
    assert_eq!(state.release_computer(second), None);
    assert!(state.pending_pass.is_empty());
}

/// A manager task that queued behind a Stop must decide from live demand:
/// the Worker a command stopped stays stopped and Asleep.
#[tokio::test]
async fn a_queued_manager_task_does_not_restart_a_worker_a_stop_ended() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);
    state
        .last_work_active
        .insert(computer, Some(Instant::now()));
    // The start is outside the backoff window, so only a live read of the
    // stopped container tells the tick not to start the Worker again.
    state.last_start.insert(
        computer,
        Instant::now() - START_RETRY_BACKOFF - Duration::from_secs(1),
    );
    runtime.hold(computer);
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    // A Stop holds the lifecycle lock while it stops the Worker; the pass
    // has already snapshotted the held, running Computer, so its task
    // queues behind this guard.
    let lifecycle = runtime.lock_lifecycle_for_test(computer).await;
    assert!(state.spawn_computer(
        &manager,
        &mut tasks,
        computer,
        format!("workspaces/{computer}"),
        false,
        false,
    ));
    runtime.stop(computer).await.unwrap();
    let supervisor_calls = calls.lock().unwrap().clone();
    drop(lifecycle);

    let joined = tasks.join_next().await.expect("the queued task ends");
    let Ok(ManagerTask::Computer(outcome)) = joined else {
        panic!("expected a Computer outcome");
    };
    state.apply(&server, &config, outcome);

    assert_eq!(
        recorded_operations(&calls, "start", computer),
        0,
        "a queued manager task restarted the Worker a command stopped"
    );
    assert_eq!(
        *calls.lock().unwrap(),
        supervisor_calls,
        "the queued task made a Supervisor call against the stopped Worker"
    );
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    assert_eq!(server.workers_running.load(Ordering::Relaxed), 0);
    supervisor_task.abort();
    close_space(&server).await;
}

/// A manual Wake's hold that expires on its own stops the Worker at the hold,
/// even when the work clock still points at work from before the Wake.
#[tokio::test]
async fn a_naturally_expired_wake_hold_stops_even_with_an_older_work_clock() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    // The idle window is longer than the hold, so only the hold can stop it.
    let config = config.with_idle(Duration::from_secs(3600), Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);
    // Work from before the Wake: the Bot check that woke it earlier. Old
    // interactive activity from before the Wake is in the runtime as well.
    state
        .last_work_active
        .insert(computer, Some(Instant::now() - Duration::from_secs(700)));
    // A Wake happened 600s ago and its hold ended one second ago, with no work
    // during it.
    let started = Instant::now() - Duration::from_secs(600);
    let until = Instant::now() - Duration::from_secs(1);
    runtime.set_hold_for_test(computer, started, until);
    runtime.set_interactive_activity_for_test(computer, started - Duration::from_secs(300));
    assert!(!runtime.held(computer));
    assert_eq!(runtime.hold_started(computer), Some(started));

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        1,
        "an expired Wake hold did not stop the Worker at its hold"
    );
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    assert!(!state.running.contains(&computer));
    assert_eq!(
        runtime.hold_started(computer),
        None,
        "the expired hold was not consumed"
    );
    assert_eq!(
        runtime.last_interactive_activity(computer),
        None,
        "activity from before the Wake survived the clock reset"
    );
    assert_eq!(
        runtime.interactive_generation(computer),
        0,
        "a successful stop kept the stopped Worker's interactive mark"
    );
    supervisor_task.abort();
    close_space(&server).await;
}

/// A manual Wake's hold that saw real work still gets the normal idle window,
/// counted from the work, after the hold expires on its own.
#[tokio::test]
async fn a_naturally_expired_wake_hold_with_work_uses_the_normal_idle_window() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(3600), Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);
    // Real work arrived during the Wake 100s ago.
    let worked = Instant::now() - Duration::from_secs(100);
    state.last_work_active.insert(computer, Some(worked));
    runtime.set_interactive_activity_for_test(computer, worked);
    let started = Instant::now() - Duration::from_secs(600);
    let until = Instant::now() - Duration::from_secs(1);
    runtime.set_hold_for_test(computer, started, until);

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        0,
        "work during the hold was ignored at the hold's natural expiry"
    );
    assert_eq!(state.last_work_active.get(&computer), Some(&Some(worked)));
    assert_eq!(
        runtime.last_interactive_activity(computer),
        Some(worked),
        "work during the Wake was dropped with the expired hold"
    );

    // The full interactive idle window still applies from the work.
    let expired = Instant::now() - Duration::from_secs(3601);
    state.last_work_active.insert(computer, Some(expired));
    runtime.set_interactive_activity_for_test(computer, expired);
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(recorded_operations(&calls, "stop", computer), 1);
    supervisor_task.abort();
    close_space(&server).await;
}

/// A stop that failed after a naturally expired Wake hold retries immediately
/// on the next pass: the reset survives in the runtime, so activity from before
/// the Wake cannot re-arm the old idle window.
#[tokio::test]
async fn a_naturally_expired_wake_hold_retries_its_stop_after_a_failure() {
    let stops = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&stops);
    let app = Router::new().route(
        "/v1/workers/{computer}/stop",
        post(move || {
            let counted = Arc::clone(&counted);
            async move {
                counted.fetch_add(1, Ordering::SeqCst);
                (
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error": "the Supervisor is booting"})),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let supervisor_task = tokio::spawn(axum::serve(listener, app).into_future());
    let (_directory, server, runtime, config, computer) =
        manager_space(format!("http://{address}")).await;
    // The idle window is longer than the hold, so an old work clock would keep
    // the Worker up for thousands of seconds past the Wake's hold.
    let config = config.with_idle(Duration::from_secs(3600), Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);
    let started = Instant::now() - Duration::from_secs(600);
    let until = Instant::now() - Duration::from_secs(1);
    // Old work before the Wake, in both the manager's state and the runtime;
    // the Wake's hold then ran out with no work during it.
    state
        .last_work_active
        .insert(computer, Some(started - Duration::from_secs(100)));
    runtime.set_interactive_activity_for_test(computer, started - Duration::from_secs(300));
    runtime.set_hold_for_test(computer, started, until);

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        stops.load(Ordering::SeqCst),
        1,
        "the expired Wake hold did not try to stop the Worker"
    );
    assert_eq!(
        runtime.last_interactive_activity(computer),
        None,
        "the old activity survived the clock reset"
    );
    assert_eq!(
        runtime.hold_started(computer),
        None,
        "the failed stop kept the expired Wake hold"
    );

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        stops.load(Ordering::SeqCst),
        2,
        "the failed stop waited out the old activity's idle window before retrying"
    );
    supervisor_task.abort();
    close_space(&server).await;
}

/// The manager reads a Run's guard as demand while its projected Run runs.
#[tokio::test]
async fn a_live_run_demand_provisions_and_starts_the_worker() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();
    let run = Id::new();
    server
        .state
        .write()
        .unwrap()
        .runs
        .insert(run, run_view(run, neha_record::state::RunStatus::Running));
    let _guard = runtime.acquire_run_demand(computer, run, Id::new());

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    assert_eq!(recorded_operations(&calls, "create", computer), 1);
    assert_eq!(recorded_operations(&calls, "start", computer), 1);
    assert!(state.provisioned.contains(&computer));
    assert!(state.running.contains(&computer));
    supervisor_task.abort();
    close_space(&server).await;
}

/// A forced stop ends the Run in the record before its pump drops the demand
/// guard. The stale guard must not make the next manager pass start the Worker
/// it just stopped.
#[tokio::test]
async fn a_cancelled_runs_stale_guard_does_not_restart_a_stopped_worker() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();
    let live = Id::new();
    server
        .state
        .write()
        .unwrap()
        .runs
        .insert(live, run_view(live, neha_record::state::RunStatus::Running));
    let _live_guard = runtime.acquire_run_demand(computer, live, Id::new());
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(recorded_operations(&calls, "create", computer), 1);
    assert_eq!(recorded_operations(&calls, "start", computer), 1);

    // The forced stop stops the Worker and ends the Run in the record; the
    // pump still holds its guard. A guard for a Run the record no longer has
    // (or no longer runs) is not demand either.
    let stopped = runtime.stop_worker(computer).await;
    assert!(stopped.is_ok(), "{stopped:?}");
    server
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&live)
        .expect("the Run was projected")
        .status = neha_record::state::RunStatus::Cancelled;
    let _stale_guard = runtime.acquire_run_demand(computer, Id::new(), Id::new());
    state
        .last_work_active
        .insert(computer, Some(Instant::now()));
    let calls_before = calls.lock().unwrap().len();

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    assert_eq!(
        calls.lock().unwrap().len(),
        calls_before,
        "a stale demand guard made the manager provision or start again: {:?}",
        calls.lock().unwrap()
    );
    assert!(!state.running.contains(&computer));
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    supervisor_task.abort();
    close_space(&server).await;
}

/// A 50ms interactive command that completed between two manager ticks is
/// work the idle clock must count from its own time, even when the manager
/// never observed `active`.
#[tokio::test]
async fn a_short_interactive_activity_between_ticks_refreshes_the_idle_clock() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(600), Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);
    // The manager's own stale mark is well past the idle window.
    state
        .last_work_active
        .insert(computer, Some(Instant::now() - Duration::from_secs(599)));

    // The command's mark and time are all that exists: its guard is long gone.
    let completed = Instant::now() - Duration::from_secs(1);
    runtime.set_interactive_activity_for_test(computer, completed);

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        0,
        "a recent interactive command did not protect the Worker"
    );
    assert_eq!(
        state.last_work_active.get(&computer),
        Some(&Some(completed)),
        "the work clock did not take the command's own time"
    );

    // 600s after the command the Worker stops.
    let expired = Instant::now() - Duration::from_secs(601);
    runtime.set_interactive_activity_for_test(computer, expired);
    state.last_work_active.insert(computer, Some(expired));
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(recorded_operations(&calls, "stop", computer), 1);
    supervisor_task.abort();
    close_space(&server).await;
}

/// Interactive work during a manual Wake's hold buys the full idle window
/// after the hold ends, instead of stopping at the hand-off.
#[tokio::test]
async fn a_manual_wake_with_work_keeps_the_full_idle_window_after_its_hold() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(600), Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();
    runtime.wake(computer).await.unwrap();
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    // The wake was twenty seconds ago and a short interactive command ran
    // during the hold ten seconds ago.
    let woke_ago = Instant::now() - Duration::from_secs(20);
    runtime.set_interactive_activity_for_test(computer, woke_ago);
    state.last_work_active.insert(computer, Some(woke_ago));
    let worked = Instant::now() - Duration::from_secs(10);
    runtime.set_interactive_activity_for_test(computer, worked);
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(state.last_work_active.get(&computer), Some(&Some(worked)));

    // The hold ends; the work is only ten seconds old, so the ten-minute
    // window keeps the Worker up.
    runtime.clear_hold(computer);
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        0,
        "the Worker stopped at hold expiry despite recent interactive work"
    );

    // Ten minutes after the work it stops.
    let expired = Instant::now() - Duration::from_secs(601);
    runtime.set_interactive_activity_for_test(computer, expired);
    state.last_work_active.insert(computer, Some(expired));
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(recorded_operations(&calls, "stop", computer), 1);
    supervisor_task.abort();
    close_space(&server).await;
}

/// Interactive work marked after the manager took its snapshot keeps the
/// Worker up and refreshes its clock, even though the snapshot looked idle.
#[tokio::test]
async fn an_interactive_mark_after_the_snapshot_keeps_the_worker_up() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(600), Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);
    state
        .last_work_active
        .insert(computer, Some(Instant::now() - Duration::from_secs(601)));

    // Hold the lifecycle lock so the task snapshots the idle state first.
    let lifecycle = runtime.lock_lifecycle_for_test(computer).await;
    assert!(state.spawn_computer(
        &manager,
        &mut tasks,
        computer,
        format!("workspaces/{computer}"),
        false,
        false,
    ));
    // A 50ms interactive command completes while the task waits for the lock.
    let worked = Instant::now() - Duration::from_secs(1);
    runtime.set_interactive_activity_for_test(computer, worked);
    drop(lifecycle);

    let Ok((task, ManagerTask::Computer(outcome))) = tasks.join_next_with_id().await.unwrap()
    else {
        panic!("expected a Computer outcome");
    };
    state.finish_task(task);
    state.apply(&server, &config, outcome);

    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        0,
        "a snapshot taken before the work stopped the Worker"
    );
    assert_eq!(
        state.last_work_active.get(&computer),
        Some(&Some(worked)),
        "the interactive mark did not refresh the work clock"
    );
    supervisor_task.abort();
    close_space(&server).await;
}

/// A Worker that reconnects after a Space restart is adopted instead of being
/// created again, and its idle clock starts so it is stopped normally.
#[tokio::test]
async fn a_restarted_manager_adopts_an_online_worker_and_stops_it_after_idle() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    // Distinguish the interactive idle window from the short Watcher one: an
    // adopted Worker keeps the interactive window.
    let config = config.with_idle(Duration::from_secs(600), Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();
    // The previous owner's Worker is still running and reconnects before this
    // manager ever created it. The Space has no demand for the Computer.
    let (frames, _frames) = tokio::sync::mpsc::channel(1);
    let _link = server.links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    assert!(
        calls.lock().unwrap().is_empty(),
        "adopting an online Worker asked the Supervisor for work: {:?}",
        calls.lock().unwrap()
    );
    assert!(state.provisioned.contains(&computer));
    assert!(state.running.contains(&computer));
    assert!(!state.stopped.contains(&computer));
    assert_eq!(runtime.phase(computer), WorkerPhase::Awake);
    assert!(
        runtime.interactive_generation(computer) > 0,
        "adoption did not mark the Worker interactive"
    );
    assert!(
        runtime.last_interactive_activity(computer).is_some(),
        "adoption did not record its work time"
    );
    assert!(
        state
            .last_work_active
            .get(&computer)
            .copied()
            .flatten()
            .is_some(),
        "the adopted Worker did not start its idle clock"
    );

    // Past the short Watcher window the adopted Worker stays up: it was not
    // woken by a silent check.
    let past_61s = Instant::now() - Duration::from_secs(61);
    runtime.set_interactive_activity_for_test(computer, past_61s);
    state.last_work_active.insert(computer, Some(past_61s));
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        0,
        "an adopted Worker stopped after the Watcher idle window"
    );

    // An adopted Worker is not exempt from the idle stop: once the full
    // interactive window passes with no work, the manager stops it.
    let past_601s = Instant::now() - Duration::from_secs(601);
    runtime.set_interactive_activity_for_test(computer, past_601s);
    state.last_work_active.insert(computer, Some(past_601s));
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(recorded_operations(&calls, "stop", computer), 1);
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.starts_with("create ") || call.starts_with("start "))
            .count(),
        0,
        "the adopted Worker was created or started again"
    );
    supervisor_task.abort();
    close_space(&server).await;
}

/// A manual Wake with no work stops when its ten-minute hold ends: the hold
/// keeps the Desktop awake, but it is not interactive work and does not
/// refresh either idle clock.
#[tokio::test]
async fn a_manual_wake_without_work_stops_when_its_hold_ends() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    // The idle window is deliberately longer than the hold: a Wake with no
    // work must stop at the hold, not run for the full interactive window.
    let config = config.with_idle(Duration::from_secs(3600), Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();

    runtime.wake(computer).await.unwrap();
    assert_eq!(
        runtime.interactive_generation(computer),
        0,
        "a Wake marked the Computer as interactive work"
    );
    assert_eq!(
        runtime.last_interactive_activity(computer),
        None,
        "a Wake recorded work it never did"
    );
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(recorded_operations(&calls, "start", computer), 1);
    assert_eq!(
        state.last_work_active.get(&computer),
        Some(&None),
        "a held Desktop recorded work it never did"
    );
    assert_eq!(
        runtime.last_interactive_activity(computer),
        None,
        "a held pass recorded work time"
    );

    // Ten minutes later the hold has expired with no work in between. The
    // Worker stops now: the interactive window alone must not keep it for the
    // full 3600s idle.
    runtime.clear_hold(computer);
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        1,
        "a manual Wake with no work outlived its hold"
    );
    supervisor_task.abort();
    close_space(&server).await;
}

/// A Worker only a silent Watcher check woke keeps the short Watcher idle
/// window rather than the interactive one.
#[tokio::test]
async fn a_silent_watcher_keeps_only_the_short_idle_window() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(600), Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);
    // The check did its one shell action and finished; no interactive work
    // has happened since the Worker booted.
    state
        .last_work_active
        .insert(computer, Some(Instant::now() - Duration::from_secs(61)));
    assert_eq!(
        runtime.last_interactive_activity(computer),
        None,
        "a silent Watcher check recorded interactive activity"
    );

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        1,
        "a silent Watcher kept the interactive idle window"
    );
    supervisor_task.abort();
    close_space(&server).await;
}

/// A 50ms interactive command upgrades the worker's idle window even though
/// it began and ended between two manager ticks.
#[tokio::test]
async fn a_brief_interactive_command_upgrades_the_idle_window() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(600), Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);
    state
        .last_work_active
        .insert(computer, Some(Instant::now() - Duration::from_secs(61)));

    // The Run's guard is acquired and dropped around a 50ms command, before
    // any manager tick observes the demand.
    drop(runtime.acquire_run_demand(computer, Id::new(), Id::new()));
    assert!(
        runtime.interactive_generation(computer) > 0,
        "a short interactive command did not mark the Worker interactive"
    );
    assert!(
        runtime.last_interactive_activity(computer).is_some(),
        "a short interactive command recorded no work time"
    );

    // 61s after the command the interactive window (600s) has not passed.
    let past_61s = Instant::now() - Duration::from_secs(61);
    runtime.set_interactive_activity_for_test(computer, past_61s);
    state.last_work_active.insert(computer, Some(past_61s));
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        0,
        "interactive work kept only the Watcher idle window"
    );

    // The full interactive window then stops it.
    let past_601s = Instant::now() - Duration::from_secs(601);
    runtime.set_interactive_activity_for_test(computer, past_601s);
    state.last_work_active.insert(computer, Some(past_601s));
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(recorded_operations(&calls, "stop", computer), 1);
    supervisor_task.abort();
    close_space(&server).await;
}

#[test]
fn is_worker_idle_requires_both_deadlines() {
    let now = Instant::now();
    let idle = Duration::from_secs(600);
    let watcher_idle = Duration::from_secs(60);

    // No activity at all is idle.
    assert!(is_worker_idle(now, None, None, idle, watcher_idle));

    // A quiet Watcher check inside the short window keeps the Worker up.
    let recent_work = now - Duration::from_secs(59);
    assert!(!is_worker_idle(
        now,
        Some(recent_work),
        None,
        idle,
        watcher_idle
    ));

    // The short work window elapsed and there is no interactive activity.
    let old_work = now - watcher_idle;
    assert!(is_worker_idle(
        now,
        Some(old_work),
        None,
        idle,
        watcher_idle
    ));

    // Recent interactive work keeps the Worker up for the full window even
    // after the short work window passed.
    let recent_interactive = now - Duration::from_secs(300);
    assert!(!is_worker_idle(
        now,
        Some(old_work),
        Some(recent_interactive),
        idle,
        watcher_idle
    ));

    // Once the interactive window passes too, both deadlines are met.
    let old_interactive = now - idle;
    assert!(is_worker_idle(
        now,
        Some(old_work),
        Some(old_interactive),
        idle,
        watcher_idle
    ));
}

/// Interactive demand is a Running interactive Run, a watched or held
/// screen, or a background process. A quiet Watcher check or a cancelled
/// Run's trailing guard is not.
#[tokio::test]
async fn live_interactive_demand_counts_only_running_interactive_work() {
    let (_directory, server, runtime, _config, _computer) =
        manager_space("http://127.0.0.1:1".to_owned()).await;

    // A Running interactive Run is interactive demand; a cancelled Run whose
    // guard trails the record is not.
    let run_computer = Id::new();
    let run = Id::new();
    server
        .state
        .write()
        .unwrap()
        .runs
        .insert(run, run_view(run, RunStatus::Running));
    let guard = runtime.acquire_run_demand(run_computer, run, Id::new());
    assert!(live_interactive_demand(&server, &runtime, run_computer));
    server
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&run)
        .expect("the Run was projected")
        .status = RunStatus::Cancelled;
    assert!(
        !live_interactive_demand(&server, &runtime, run_computer),
        "a cancelled Run's trailing guard counted as interactive demand"
    );
    drop(guard);

    // A quiet Watcher check is demand, but never interactive demand.
    let watcher_computer = Id::new();
    let watcher_run = Id::new();
    server
        .state
        .write()
        .unwrap()
        .runs
        .insert(watcher_run, run_view(watcher_run, RunStatus::Running));
    let watcher = runtime.acquire_run_demand_of_kind(
        watcher_computer,
        watcher_run,
        Id::new(),
        DemandKind::Watcher,
    );
    assert!(runtime.has_run_demand(watcher_computer));
    assert!(
        !live_interactive_demand(&server, &runtime, watcher_computer),
        "a quiet Watcher check counted as interactive demand"
    );
    drop(watcher);

    // A watched screen is interactive demand.
    let screen_computer = Id::new();
    let _viewer = server.screens.open(screen_computer, Id::new(), Id::new());
    assert!(
        live_interactive_demand(&server, &runtime, screen_computer),
        "a watched screen was not interactive demand"
    );

    // An active background process is interactive demand.
    let process_computer = Id::new();
    assert!(server.process_sessions().opened_background(
        process_computer,
        Id::new(),
        "owner-key",
        "session",
        None
    ));
    assert!(
        live_interactive_demand(&server, &runtime, process_computer),
        "an active background process was not interactive demand"
    );

    close_space(&server).await;
}

/// After one interactive turn, a quiet Watcher that keeps running every
/// five minutes refreshes only the work clock: the Worker stops once the
/// interactive idle window passed and the last Watcher's short window ended.
#[tokio::test]
async fn interactive_then_periodic_quiet_watchers_sleep_after_interactive_idle() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(600), Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);

    let watcher_run = Id::new();
    server
        .state
        .write()
        .unwrap()
        .runs
        .insert(watcher_run, run_view(watcher_run, RunStatus::Running));

    // t0: interactive work completed. A quiet Watcher check at t0+300s and
    // another at t0+600s are each demand of kind Watcher for a Running Run.
    for age in [Duration::from_secs(300), Duration::from_secs(600)] {
        let t0 = Instant::now() - age;
        runtime.set_interactive_activity_for_test(computer, t0);
        state.last_work_active.insert(computer, Some(t0));
        let watcher = runtime.acquire_run_demand_of_kind(
            computer,
            watcher_run,
            Id::new(),
            DemandKind::Watcher,
        );
        let before = Instant::now();
        run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
        assert_eq!(
            runtime.last_interactive_activity(computer),
            Some(t0),
            "a quiet Watcher check refreshed the interactive clock"
        );
        assert!(
            state
                .last_work_active
                .get(&computer)
                .copied()
                .flatten()
                .is_some_and(|active| active >= before),
            "a quiet Watcher check did not refresh the work clock"
        );
        assert_eq!(
            recorded_operations(&calls, "stop", computer),
            0,
            "the Worker stopped while a quiet Watcher check still ran"
        );
        drop(watcher);
    }

    // The last Watcher check ended 30s ago: the short work window still runs.
    state
        .last_work_active
        .insert(computer, Some(Instant::now() - Duration::from_secs(30)));
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        0,
        "the Watcher's short idle window was cut short"
    );

    // A full watcher_idle after that check passed: both deadlines are met,
    // even though the interactive window is long gone and the old boot latch
    // would have kept the Worker up forever.
    state
        .last_work_active
        .insert(computer, Some(Instant::now() - Duration::from_secs(60)));
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        1,
        "periodic quiet Watcher checks kept the Worker up past the interactive idle window"
    );
    supervisor_task.abort();
    close_space(&server).await;
}

/// A long interactive Run refreshes the interactive clock on every tick while
/// it runs, so its full idle window starts when it ends, not when it began.
#[tokio::test]
async fn long_interactive_run_refreshes_interactive_clock_before_finishing() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(600), Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);

    let run = Id::new();
    server
        .state
        .write()
        .unwrap()
        .runs
        .insert(run, run_view(run, RunStatus::Running));
    let guard = runtime.acquire_run_demand(computer, run, Id::new());
    // The interactive Run has been working longer than the idle window: its
    // last recorded mark is 700s old even though the Run still holds demand.
    let stale = Instant::now() - Duration::from_secs(700);
    runtime.set_interactive_activity_for_test(computer, stale);
    state.last_work_active.insert(computer, Some(stale));
    let before = Instant::now();
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    let refreshed = runtime
        .last_interactive_activity(computer)
        .expect("the Run's tick recorded an interactive time");
    assert!(
        refreshed >= before,
        "a long interactive Run did not refresh the interactive clock before finishing"
    );
    assert_eq!(recorded_operations(&calls, "stop", computer), 0);

    // The Run ends. 61s later the short work window passed, but the full
    // interactive window from the end of the Run has not: the Worker stays up.
    drop(guard);
    let ended_61s_ago = refreshed - Duration::from_secs(61);
    runtime.set_interactive_activity_for_test(computer, ended_61s_ago);
    state.last_work_active.insert(computer, Some(ended_61s_ago));
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        0,
        "a long interactive Run's idle window started when the Run began"
    );

    // Ten minutes after the Run ended the Worker stops.
    let expired = Instant::now() - Duration::from_secs(601);
    runtime.set_interactive_activity_for_test(computer, expired);
    state.last_work_active.insert(computer, Some(expired));
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(recorded_operations(&calls, "stop", computer), 1);
    supervisor_task.abort();
    close_space(&server).await;
}

/// A manual Wake's hold is not interactive work, and a quiet Watcher check
/// during the hold does not inherit an interactive window from before it.
#[tokio::test]
async fn a_hold_with_only_quiet_watchers_does_not_inherit_the_old_interactive_window() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(3600), Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);
    let now = Instant::now();
    let started = now - Duration::from_secs(600);
    let until = now - Duration::from_secs(1);
    // Interactive work from before the Wake, a quiet Watcher check that ran
    // 30s before the hold expired, and the expired hold itself.
    runtime.set_interactive_activity_for_test(computer, started - Duration::from_secs(300));
    state
        .last_work_active
        .insert(computer, Some(now - Duration::from_secs(30)));
    runtime.set_hold_for_test(computer, started, until);

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        0,
        "the hold ended while the Watcher's short window still ran"
    );
    assert_eq!(
        runtime.last_interactive_activity(computer),
        None,
        "the old interactive activity survived the expired hold"
    );
    assert_eq!(runtime.hold_started(computer), None);

    // 30s later the Watcher's short window ended. The pre-Wake interactive
    // window must not keep the Worker up.
    state
        .last_work_active
        .insert(computer, Some(Instant::now() - Duration::from_secs(60)));
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        1,
        "a hold with only quiet Watcher checks inherited the old interactive window"
    );
    supervisor_task.abort();
    close_space(&server).await;
}

/// A manager task that queued behind a reset must not create or start the
/// Worker: a foreground reset that hands off to the background
/// reconciliation still owns the Computer after releasing the lock.
#[tokio::test]
async fn a_queued_manager_task_does_not_touch_a_computer_the_reset_owns() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let mut state = ManagerState::default();
    // The manager already knows the Worker is provisioned and running; a
    // skipped outcome must leave that bookkeeping alone instead of
    // applying its own empty snapshot.
    state.provisioned.insert(computer);
    state.running.insert(computer);
    let last_work_active = Instant::now() - Duration::from_secs(5);
    state
        .last_work_active
        .insert(computer, Some(last_work_active));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let lifecycle = runtime.lock_lifecycle_for_test(computer).await;
    assert!(state.spawn_computer(
        &manager,
        &mut tasks,
        computer,
        format!("workspaces/{computer}"),
        false,
        false,
    ));
    // The reset loses its POST answer, so the Computer stays marked for the
    // background reconciliation; it releases the lifecycle lock with the
    // mark still in place.
    let error = runtime
        .reset(
            computer,
            Arc::new(std::sync::atomic::AtomicBool::new(true)),
            Id::new(),
            serde_json::json!({}),
        )
        .await
        .expect_err("the lost reset answer is unknown");
    assert!(error.is_unknown(), "{error:?}");
    drop(lifecycle);

    let joined = tasks.join_next().await.expect("the queued task ends");
    let Ok(ManagerTask::Computer(outcome)) = joined else {
        panic!("expected a Computer outcome");
    };
    assert!(
        outcome.skipped,
        "the queued task did not skip the Computer the reset owns"
    );
    state.apply(&server, &config, outcome);

    assert!(
        calls.lock().unwrap().is_empty(),
        "the queued task reached the Supervisor for a Computer being reset: {:?}",
        calls.lock().unwrap()
    );
    assert!(
        state.provisioned.contains(&computer),
        "the skipped outcome cleared the Computer's provisioning"
    );
    assert!(
        state.running.contains(&computer),
        "the skipped outcome cleared the Computer's running state"
    );
    assert!(state.stopped.is_empty());
    assert_eq!(
        state.last_work_active.get(&computer),
        Some(&Some(last_work_active)),
        "the skipped outcome overwrote the Computer's activity mark"
    );
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    supervisor_task.abort();
    close_space(&server).await;
}

/// A Wake within the start backoff after a manual Stop starts the Worker
/// now: the stop's reconcile mark says the container is down even though
/// the manager still holds `running` and the old channel is up.
#[tokio::test]
async fn a_quick_rewake_after_a_stop_starts_the_worker_now() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    // The manager believes the Worker runs and started it a moment ago, and
    // the channel has not dropped yet.
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);
    state
        .last_work_active
        .insert(computer, Some(Instant::now()));
    state.last_start.insert(computer, Instant::now());
    let (frames, _frames) = tokio::sync::mpsc::channel(1);
    let _link = server.links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();

    // A manual Stop, then a Wake well inside the two-second backoff.
    runtime.stop(computer).await.unwrap();
    runtime.wake(computer).await.unwrap();
    assert!(state.spawn_computer(
        &manager,
        &mut tasks,
        computer,
        format!("workspaces/{computer}"),
        false,
        false,
    ));

    let joined = tasks.join_next().await.expect("the manager task ends");
    let Ok(ManagerTask::Computer(outcome)) = joined else {
        panic!("expected a Computer outcome");
    };
    assert_eq!(
        recorded_operations(&calls, "start", computer),
        1,
        "a quick re-wake waited out the dead start's backoff"
    );
    assert!(outcome.start_attempted.is_some());
    assert_eq!(
        outcome.phase, None,
        "the task must publish the phase under the lifecycle lock"
    );
    assert_eq!(runtime.phase(computer), WorkerPhase::Awake);
    state.apply(&server, &config, outcome);
    assert!(!runtime.reconcile_pending(computer));
    assert!(state.running.contains(&computer));
    supervisor_task.abort();
    close_space(&server).await;
}

/// A phase the manager collects late must not overwrite a Stop that ran
/// after the tick: the task publishes the phase under the lifecycle lock,
/// so a later `apply` changes no phase.
#[tokio::test]
async fn a_collected_outcome_does_not_overwrite_a_later_stops_phase() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);
    state
        .last_work_active
        .insert(computer, Some(Instant::now()));
    state.last_start.insert(computer, Instant::now());
    runtime.hold(computer);
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    assert!(state.spawn_computer(
        &manager,
        &mut tasks,
        computer,
        format!("workspaces/{computer}"),
        false,
        false,
    ));
    let Ok((task, joined)) = tasks
        .join_next_with_id()
        .await
        .expect("the manager task ends")
    else {
        panic!("the manager task panicked");
    };
    state.finish_task(task);
    let ManagerTask::Computer(outcome) = joined else {
        panic!("expected a Computer outcome");
    };
    assert_eq!(
        runtime.phase(computer),
        WorkerPhase::Starting,
        "the task did not publish its phase under the lifecycle lock"
    );
    assert_eq!(
        outcome.phase, None,
        "the collected outcome still carries a phase to overwrite a Stop"
    );

    // A Stop lands between the task's decision and the manager collecting
    // its outcome. Applying the older outcome must not bring Starting back.
    runtime.stop(computer).await.unwrap();
    assert_eq!(
        *calls.lock().unwrap(),
        vec![format!("stop {computer}")],
        "a phase-only tick made a Supervisor call"
    );
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    state.apply(&server, &config, outcome);
    assert_eq!(
        runtime.phase(computer),
        WorkerPhase::Asleep,
        "applying a collected outcome overwrote the Stop's phase"
    );
    supervisor_task.abort();
    close_space(&server).await;
}

/// A fresh create settles the stop mark, so the next tick does not force a
/// second start against the Worker this create just started.
#[tokio::test]
async fn a_create_settles_the_stop_mark_and_the_next_tick_starts_once() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    // The manager holds no provisioning entry (an earlier start failed) and
    // a Stop leaves its reconcile mark. The Stop is followed by a demand.
    let mut state = ManagerState::default();
    runtime.stop(computer).await.unwrap();
    runtime.wake(computer).await.unwrap();
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    assert_eq!(
        recorded_operations(&calls, "start", computer),
        1,
        "the stop's stale reconcile mark forced a second start"
    );
    assert_eq!(
        recorded_operations(&calls, "create", computer),
        1,
        "the stop's stale reconcile mark forced a second create"
    );
    supervisor_task.abort();
    close_space(&server).await;
}

/// A quick re-wake with no channel must start the Worker even inside the
/// start backoff: the stop's reconcile mark, not the old `last_start`,
/// decides.
#[tokio::test]
async fn a_quick_rewake_without_a_channel_starts_the_worker_inside_the_backoff() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    // The manager still holds the old running state and a start from a
    // moment ago, and the Worker has no channel.
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);
    state
        .last_work_active
        .insert(computer, Some(Instant::now()));
    state.last_start.insert(computer, Instant::now());
    runtime.stop(computer).await.unwrap();
    runtime.wake(computer).await.unwrap();
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    assert!(state.spawn_computer(
        &manager,
        &mut tasks,
        computer,
        format!("workspaces/{computer}"),
        false,
        false,
    ));
    let joined = tasks.join_next().await.expect("the manager task ends");
    let Ok(ManagerTask::Computer(outcome)) = joined else {
        panic!("expected a Computer outcome");
    };

    assert_eq!(
        recorded_operations(&calls, "start", computer),
        1,
        "the offline re-wake waited out the dead start's backoff"
    );
    assert_eq!(runtime.phase(computer), WorkerPhase::Starting);
    state.apply(&server, &config, outcome);
    assert!(state.running.contains(&computer));
    supervisor_task.abort();
    close_space(&server).await;
}

#[tokio::test]
async fn a_failed_supervisor_start_records_start_failure_backs_off_and_resets_on_recovery() {
    let fail = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let fail_create = Arc::clone(&fail);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(move || {
                let fail_create = Arc::clone(&fail_create);
                async move {
                    if fail_create.load(Ordering::SeqCst) {
                        (
                            axum::http::StatusCode::CONFLICT,
                            Json(json!({"error": "epoch 0 is older than the recorded epoch 1"})),
                        )
                            .into_response()
                    } else {
                        axum::http::StatusCode::CREATED.into_response()
                    }
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(|| async { axum::http::StatusCode::NO_CONTENT }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let supervisor_task = tokio::spawn(axum::serve(listener, app).into_future());
    let (_directory, server, runtime, config, computer) =
        manager_space(format!("http://{address}")).await;
    let config = config.with_reconcile_interval(Duration::from_secs(5));
    let mut state = ManagerState::default();
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let failure_watch = runtime.start_failure_changes();

    runtime.wake(computer).await.unwrap();
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    assert!(
        failure_watch.has_changed().unwrap_or(false),
        "a Supervisor create failure must notify waiting Hosted binds"
    );
    let (message, _) = runtime
        .start_failure(computer)
        .expect("the create failure is recorded as a start failure");
    assert!(message.contains("409 Conflict"), "{message}");
    assert!(message.contains("epoch 0 is older"), "{message}");
    assert_eq!(
        runtime.pull_failure(computer),
        None,
        "an ordinary create failure must not become an image pull failure"
    );

    // Background interval ticks back off while the backoff deadline has not elapsed.
    assert!(
        !state.spawn_computer(
            &manager,
            &mut tasks,
            computer,
            format!("workspaces/{computer}"),
            false,
            true,
        ),
        "interval retry must wait out the error backoff"
    );
    assert_eq!(
        crate::space::workers::error_backoff_delay(Duration::from_secs(1), 1),
        Duration::from_secs(1)
    );
    assert_eq!(
        crate::space::workers::error_backoff_delay(Duration::from_secs(1), 2),
        Duration::from_secs(2)
    );
    assert_eq!(
        crate::space::workers::error_backoff_delay(Duration::from_secs(1), 6),
        super::ERROR_BACKOFF_MAX
    );

    // Explicit event passes bypass the interval backoff; recovery clears
    // both the start failure and the backoff/warning state.
    fail.store(false, Ordering::SeqCst);
    assert!(state.spawn_computer(
        &manager,
        &mut tasks,
        computer,
        format!("workspaces/{computer}"),
        true,
        false,
    ));
    let Ok((task, ManagerTask::Computer(outcome))) = tasks.join_next_with_id().await.unwrap()
    else {
        panic!("expected a Computer outcome");
    };
    state.finish_task(task);
    state.apply(&server, &config, outcome);

    assert_eq!(runtime.start_failure(computer), None);
    assert!(!state.error_backoff.contains_key(&computer));
    assert!(!state.warned.contains_key(&computer));
    supervisor_task.abort();
    close_space(&server).await;
}

#[tokio::test]
async fn a_missing_container_start_heals_via_recreate_without_recording_start_failure() {
    let starts = Arc::new(AtomicUsize::new(0));
    let creates = Arc::new(AtomicUsize::new(0));
    let start_calls = Arc::clone(&starts);
    let create_calls = Arc::clone(&creates);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(move || {
                let create_calls = Arc::clone(&create_calls);
                async move {
                    create_calls.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::CREATED.into_response()
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(move || {
                let start_calls = Arc::clone(&start_calls);
                async move {
                    if start_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            axum::http::StatusCode::NOT_FOUND,
                            Json(json!({"error": "worker container not found"})),
                        )
                            .into_response()
                    } else {
                        axum::http::StatusCode::NO_CONTENT.into_response()
                    }
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let supervisor_task = tokio::spawn(axum::serve(listener, app).into_future());
    let (_directory, server, runtime, config, computer) =
        manager_space(format!("http://{address}")).await;
    let mut state = ManagerState::default();
    // Manager believes the container was already provisioned and running,
    // but it disappeared externally (e.g. Docker prune / Pod eviction).
    state.provisioned.insert(computer);
    state.running.insert(computer);
    state.last_start.insert(
        computer,
        Instant::now() - START_RETRY_BACKOFF - Duration::from_secs(1),
    );
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();

    runtime.wake(computer).await.unwrap();
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    assert_eq!(creates.load(Ordering::SeqCst), 1);
    assert_eq!(starts.load(Ordering::SeqCst), 2);
    assert_eq!(
        runtime.start_failure(computer),
        None,
        "a recoverable 404 start must heal inline without recording start_failure"
    );
    assert!(state.provisioned.contains(&computer));
    assert!(state.running.contains(&computer));
    assert_eq!(runtime.phase(computer), WorkerPhase::Starting);
    supervisor_task.abort();
    close_space(&server).await;
}

#[tokio::test]
async fn error_backoff_is_per_computer_and_not_bypassed_by_demand_release() {
    let app = Router::new().route(
        "/v1/workers",
        post(|| async {
            (
                axum::http::StatusCode::CONFLICT,
                Json(json!({"error": "epoch 0 is older than 1"})),
            )
                .into_response()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let supervisor_task = tokio::spawn(axum::serve(listener, app).into_future());
    let (_directory, server, runtime, config, broken) =
        manager_space(format!("http://{address}")).await;
    let other = Id::new();
    let config = config.with_reconcile_interval(Duration::from_secs(5));
    let mut state = ManagerState::default();
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();

    let run = Id::new();
    server
        .state
        .write()
        .unwrap()
        .runs
        .insert(run, run_view(run, neha_record::state::RunStatus::Running));
    let guard = runtime.acquire_run_demand(broken, run, Id::new());
    let (all, resets) = runtime.take_backoff_resets();
    assert!(!all && resets.contains(&broken));
    run_manager_tick(&mut state, &manager, &mut tasks, &server, broken).await;
    assert!(state.error_backoff.contains_key(&broken));

    // Dropping RunDemandGuard must not clear error backoff for `broken`.
    drop(guard);
    let (all, resets) = runtime.take_backoff_resets();
    state.clear_error_backoff(all, &resets);
    assert!(
        !state.spawn_computer(
            &manager,
            &mut tasks,
            broken,
            format!("workspaces/{broken}"),
            true,
            true,
        ),
        "releasing Run demand must not bypass error backoff"
    );

    // Waking an unrelated Computer must not clear `broken`'s error backoff.
    runtime.wake(other).await.unwrap();
    let (all, resets) = runtime.take_backoff_resets();
    state.clear_error_backoff(all, &resets);
    assert!(
        !state.spawn_computer(
            &manager,
            &mut tasks,
            broken,
            format!("workspaces/{broken}"),
            true,
            true,
        ),
        "waking another Computer must not bypass broken Computer's error backoff"
    );

    // Explicitly waking `broken` clears its backoff immediately.
    runtime.wake(broken).await.unwrap();
    let (all, resets) = runtime.take_backoff_resets();
    state.clear_error_backoff(all, &resets);
    assert!(state.spawn_computer(
        &manager,
        &mut tasks,
        broken,
        format!("workspaces/{broken}"),
        true,
        true,
    ));
    let _ = tasks.join_next().await;
    supervisor_task.abort();
    close_space(&server).await;
}

#[tokio::test]
async fn an_idle_computer_without_demand_never_provisions_and_demand_recovers() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&attempts);
    let starts = Arc::new(AtomicUsize::new(0));
    let started = Arc::clone(&starts);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(move || {
                let counter = Arc::clone(&counter);
                async move {
                    if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({"error": "supervisor booting"})),
                        )
                            .into_response()
                    } else {
                        (axum::http::StatusCode::CREATED, Json(json!({}))).into_response()
                    }
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(move || {
                let started = Arc::clone(&started);
                async move {
                    started.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::NO_CONTENT
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let supervisor_task = tokio::spawn(axum::serve(listener, app).into_future());
    let (_directory, server, runtime, config, computer) =
        manager_space(format!("http://{address}")).await;
    let config = config.with_reconcile_interval(Duration::from_millis(1));
    let mut state = ManagerState::default();
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();

    // Nobody needs this Computer: the boot pass asks the Supervisor for
    // nothing, so a sleeping Desktop cannot latch a start failure.
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        0,
        "an idle unprovisioned Computer reached the Supervisor"
    );
    assert!(!runtime.has_start_failure(computer));

    // A Wake is the first demand: the Supervisor's create failure is recorded,
    // and the retry after releasing the error backoff provisions and starts it.
    runtime.wake(computer).await.unwrap();
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert!(
        runtime.has_start_failure(computer),
        "a demanded create failure was not recorded"
    );
    assert!(!state.provisioned.contains(&computer));
    state.clear_error_backoff_for(computer);
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert!(
        !runtime.has_start_failure(computer),
        "a successful provision must clear the recorded start failure"
    );
    assert!(state.provisioned.contains(&computer));
    assert_eq!(starts.load(Ordering::SeqCst), 1);

    // Explicit wake also clears a stale pull_failure.
    runtime.set_pull_failure_for_test(computer, "pull denied");
    assert!(runtime.has_start_failure(computer));
    runtime.wake(computer).await.unwrap();
    assert!(!runtime.has_start_failure(computer));

    supervisor_task.abort();
    close_space(&server).await;
}

// ---------------------------------------------------------------------------
// Workspace archive and restore state machine
// ---------------------------------------------------------------------------

mod archive_tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use neha::id::Id;
    use neha::time::Timestamp;

    use crate::space::workers::test_support::{
        FakeS3, FakeStore, FakeSupervisor, archive_space, close_space, fake_supervisor,
        recorded_operations, run_manager_tick, test_archive_timings,
    };
    use crate::workers::{WorkerConfig, WorkerPhase, WorkerRuntime, WorkspaceArchiveTimings};
    use neha_record_sql::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};

    use super::super::{ComputerTick, ComputerTickOutcome, ManagerSpawn, ManagerState};

    const DAY_MICROS: i64 = 86_400_000_000;

    struct Fixture {
        _directory: tempfile::TempDir,
        server: Arc<crate::server::SpaceServer>,
        runtime: Arc<WorkerRuntime>,
        config: WorkerConfig,
        computer: Id,
        supervisor: FakeSupervisor,
        _s3: FakeS3,
        objects: FakeStore,
        task: tokio::task::JoinHandle<()>,
    }

    impl Fixture {
        async fn open(timings: WorkspaceArchiveTimings) -> Self {
            let (supervisor, task) = fake_supervisor().await;
            let s3 = FakeS3::start().await;
            let objects = s3.store().clone();
            let (directory, server, runtime, config, computer) =
                archive_space(&supervisor, s3.endpoint(), timings).await;
            Self {
                _directory: directory,
                server,
                runtime,
                config,
                computer,
                supervisor,
                _s3: s3,
                objects,
                task,
            }
        }

        async fn close(self) {
            self.task.abort();
            close_space(&self.server).await;
        }

        fn manager(&self) -> ManagerSpawn<'_> {
            ManagerSpawn {
                server: &self.server,
                runtime: &self.runtime,
                config: &self.config,
            }
        }

        async fn tick(&self, state: &mut ManagerState) {
            let manager = self.manager();
            let mut tasks = tokio::task::JoinSet::new();
            run_manager_tick(state, &manager, &mut tasks, &self.server, self.computer).await;
        }

        /// Runs one archive state-machine tick directly, without the ledger
        /// sync the manager performs before its pass.
        async fn archive_tick(&self) -> Option<ComputerTickOutcome> {
            let tick = ComputerTick {
                computer: self.computer,
                workspace: format!("workspaces/{}", self.computer),
                provisioned: false,
                running: false,
                stopped: true,
                last_work_active: None,
                reconcile_pending: false,
                held: false,
                active: false,
                interactive_active: false,
                last_start: None,
                now: Instant::now(),
                always_on: false,
                idle: Duration::from_secs(600),
                watcher_idle: Duration::from_secs(60),
                ensured: false,
                queue_active: false,
                queued_cluster: false,
                queued_since_ms: None,
                pressure_evict: false,
            };
            crate::space::workers::archive::tick(&self.server, &self.runtime, &tick).await
        }

        /// Seeds one Computer's in-memory transfer bookkeeping.
        fn seed_restore_run(
            &self,
            started_at: i64,
            restore_generation: Option<i64>,
            last_poll: Option<Instant>,
            failures: u32,
        ) {
            let mut memory = self.runtime.archive_memory();
            let run = memory.runs.entry(self.computer).or_default();
            run.started_at = started_at;
            run.restore_generation = restore_generation;
            run.last_poll = last_poll;
            run.failures = failures;
        }

        fn stopped_state(&self) -> ManagerState {
            let mut state = ManagerState::default();
            state.provisioned.insert(self.computer);
            state.stopped.insert(self.computer);
            state
        }

        async fn row(&self) -> WorkspaceArchiveRow {
            self.server
                .store
                .archives()
                .computer_workspace_archive(self.computer)
                .await
                .unwrap()
                .expect("the Computer has a ledger row")
        }

        async fn seed_active_due(&self) {
            let now = Timestamp::now().as_microseconds();
            self.server
                .store
                .archives()
                .upsert_workspace_archive(WorkspaceArchiveRow {
                    computer_id: self.computer,
                    state: WorkspaceArchiveState::Active,
                    last_awake_at: now - 10 * DAY_MICROS,
                    unassigned_since: None,
                    archive_generation: 0,
                    multipart_upload_id: None,
                    object_key: None,
                    sha256: None,
                    bytes: None,
                    updated_at: now,
                })
                .await
                .unwrap();
        }

        async fn seed_row(
            &self,
            state: WorkspaceArchiveState,
            generation: i64,
            object_key: Option<String>,
            sha256: Option<String>,
            bytes: Option<i64>,
            updated_at: i64,
        ) {
            self.server
                .store
                .archives()
                .upsert_workspace_archive(WorkspaceArchiveRow {
                    computer_id: self.computer,
                    state,
                    last_awake_at: Timestamp::now().as_microseconds() - 10 * DAY_MICROS,
                    unassigned_since: None,
                    archive_generation: generation,
                    multipart_upload_id: None,
                    object_key,
                    sha256,
                    bytes,
                    updated_at,
                })
                .await
                .unwrap();
        }

        fn object_key(&self, generation: u64) -> String {
            neha_blob::blobs::workspace_archive_key(self.computer, generation, "000000000001")
        }

        fn object_in_store(&self, generation: u64, bytes: &[u8]) {
            self.objects.objects.lock().unwrap().insert(
                format!("test/{}", self.object_key(generation)),
                bytes.to_vec(),
            );
        }

        fn calls(&self, operation: &str) -> usize {
            recorded_operations(&self.supervisor.calls, operation, self.computer)
        }
    }

    fn timings() -> WorkspaceArchiveTimings {
        test_archive_timings()
    }

    /// Gate 3 and 6: the full archive → release → wake → restore → start
    /// round trip, including the presigned headers and object key, and an
    /// archived Computer with no demand making no Supervisor call.
    #[tokio::test]
    async fn an_archive_uploads_verifies_releases_and_restores_on_wake() {
        let fixture = Fixture::open(timings()).await;
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.seed_active_due().await;
        let mut state = fixture.stopped_state();

        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Archiving);
        assert_eq!(row.archive_generation, 1);
        assert!(row.multipart_upload_id.is_some());
        assert_eq!(fixture.objects.pending_uploads(), 1);
        assert_eq!(
            row.object_key.as_deref(),
            Some(fixture.object_key(1).as_str()),
            "the begin CAS persists the nonce key before any upload"
        );
        assert_eq!(
            fixture.runtime.workspace_archive_state(fixture.computer),
            WorkspaceArchiveState::Archiving
        );
        let request = fixture
            .supervisor
            .archive_request(fixture.computer)
            .expect("the Space posted an archive request");
        assert_eq!(request.generation, 1);
        assert_eq!(
            request.workspace,
            format!("workspaces/{}", fixture.computer)
        );
        assert_eq!(
            fixture.supervisor.archive_state(fixture.computer),
            ("running", 1)
        );
        assert!(
            request.url.contains("gen-1-000000000001.tar.gz"),
            "{}",
            request.url
        );
        assert!(
            request.headers.contains_key("x-amz-server-side-encryption"),
            "the presigned request carries the SSE-KMS headers: {:?}",
            request.headers
        );
        assert_eq!(
            request
                .headers
                .get("x-amz-server-side-encryption")
                .map(String::as_str),
            Some("aws:kms")
        );
        assert_eq!(
            request
                .headers
                .get("x-amz-server-side-encryption-aws-kms-key-id")
                .map(String::as_str),
            Some("alias/neha-test")
        );
        assert_eq!(fixture.calls("delete"), 0, "the PVC is still authoritative");

        // Still running: the ledger and the PVC stay.
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archiving);
        assert_eq!(fixture.calls("delete"), 0);

        // Only the first of the authorized parts was needed. The reload must
        // recover its upload ID; a part is not yet a readable S3 object.
        fixture
            .supervisor
            .upload_archive(
                fixture.computer,
                b"archive-payload-0123456789abcdef",
                true,
                32,
            )
            .await;
        assert_eq!(fixture.objects.part_uploads(), 1);
        assert_eq!(
            fixture
                .objects
                .len(&format!("test/{}", fixture.object_key(1))),
            None
        );
        fixture.runtime.forget_workspace_archive(fixture.computer);
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Archived);
        assert_eq!(row.multipart_upload_id, None);
        assert_eq!(fixture.objects.pending_uploads(), 0);
        assert_eq!(
            row.object_key.as_deref(),
            Some(fixture.object_key(1).as_str())
        );
        assert_eq!(
            row.sha256.as_deref(),
            Some(neha::blob::digest(b"archive-payload-0123456789abcdef").as_str())
        );
        assert_eq!(row.bytes, Some(32));
        assert_eq!(
            fixture
                .objects
                .len(&format!("test/{}", fixture.object_key(1))),
            Some(32),
            "the verified object exists under the Space prefix"
        );
        assert_eq!(fixture.calls("delete"), 1, "the verified PVC is released");
        assert!(!state.provisioned.contains(&fixture.computer));
        assert_eq!(
            fixture.runtime.workspace_archive_state(fixture.computer),
            WorkspaceArchiveState::Archived
        );

        // An archived Computer with no demand makes no Supervisor call at all.
        let calls_before = fixture.supervisor.calls.lock().unwrap().len();
        fixture.tick(&mut state).await;
        assert_eq!(fixture.supervisor.calls.lock().unwrap().len(), calls_before);
        assert_eq!(fixture.calls("create"), 0);
        assert_eq!(fixture.calls("start"), 0);

        // A Wake triggers the independent restore from the verified object.
        fixture.runtime.wake(fixture.computer).await.unwrap();
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Restoring);
        assert_eq!(row.archive_generation, 1);
        assert!(fixture.runtime.is_workspace_restoring(fixture.computer));
        let restore = fixture
            .supervisor
            .restore_request(fixture.computer)
            .expect("the Space posted a restore request");
        assert_eq!(restore.generation, 1);
        assert_eq!(
            restore.workspace,
            format!("workspaces/{}", fixture.computer)
        );
        assert_eq!(
            fixture.supervisor.restore_state(fixture.computer),
            ("running", 1)
        );
        assert_eq!(
            restore.sha256,
            neha::blob::digest(b"archive-payload-0123456789abcdef")
        );
        assert!(restore.download_url.contains("gen-1-000000000001.tar.gz"));
        assert!(
            restore.download_url.contains("X-Amz-Signature="),
            "the restore download is a presigned request: {}",
            restore.download_url
        );
        assert!(!restore.token.is_empty());
        assert_eq!(
            fixture.calls("delete"),
            2,
            "residual PVC cleanup before restore"
        );
        assert_eq!(
            fixture.calls("create"),
            0,
            "no Worker starts while restoring"
        );

        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Restoring);

        fixture.supervisor.complete_restore(fixture.computer).await;
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Active);
        assert_eq!(row.object_key, None);
        assert_eq!(row.sha256, None);
        assert_eq!(row.bytes, None);
        assert!(
            row.last_awake_at > Timestamp::now().as_microseconds() - 60_000_000,
            "the restore records a fresh awake time"
        );
        assert_eq!(
            fixture
                .supervisor
                .restored_object(fixture.computer)
                .as_deref(),
            Some(&b"archive-payload-0123456789abcdef"[..])
        );
        assert!(!fixture.runtime.is_workspace_restoring(fixture.computer));

        // The next tick runs the ordinary Worker create/start path.
        fixture.tick(&mut state).await;
        assert!(
            fixture.calls("create") >= 1,
            "the restored Worker is created"
        );
        assert!(
            fixture.calls("start") >= 1,
            "the restored Worker is started"
        );
        assert!(state.running.contains(&fixture.computer));
        fixture.close().await;
    }

    /// Gate 1: upload failure, S3 HEAD failure, and an over-limit archive
    /// failure keep the PVC, return the ledger to active, and back off.
    #[tokio::test]
    async fn archive_failures_keep_the_pvc_and_defer_the_next_idle_window() {
        // A failed upload Job.
        let fixture = Fixture::open(timings()).await;
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.seed_active_due().await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        fixture.supervisor.fail_archive(fixture.computer);
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Active);
        assert_eq!(row.object_key, None);
        assert_eq!(
            fixture.calls("delete"),
            0,
            "a failed archive never deletes the PVC"
        );
        let now = neha::time::Timestamp::now().as_microseconds();
        assert!(
            row.archive_due_at(7)
                .is_some_and(|due| due.as_microseconds() > now),
            "a failed archive defers to the next idle window: {:?}",
            row.archive_due_at(7)
        );
        let retries_before = fixture.calls("archive");
        fixture.tick(&mut state).await;
        assert_eq!(
            fixture.calls("archive"),
            retries_before,
            "a failed archive is not retried before the deferred idle window"
        );
        // Explicitly make the deferred window due: the next attempt is a new
        // generation with a fresh nonce key.
        let mut due_row = row.clone();
        due_row.last_awake_at = now - 8 * DAY_MICROS;
        due_row.updated_at = now;
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(due_row)
            .await
            .unwrap();
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Archiving);
        assert_eq!(row.archive_generation, 2, "a retry is a new generation");
        assert!(
            row.object_key
                .as_deref()
                .is_some_and(|key| key.contains("gen-2-")),
            "the next archive uses a fresh nonce key: {:?}",
            row.object_key
        );
        fixture.close().await;

        // A worker report that disagrees with ListParts cannot publish the object.
        let fixture = Fixture::open(timings()).await;
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.seed_active_due().await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        fixture
            .supervisor
            .upload_archive(
                fixture.computer,
                b"archive-payload-0123456789abcdef",
                true,
                33,
            )
            .await;
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Active);
        assert_eq!(fixture.calls("delete"), 0);
        assert_eq!(
            fixture
                .objects
                .len(&format!("test/{}", fixture.object_key(1))),
            None
        );
        fixture.close().await;

        // A mismatched S3 HEAD after a completed Job.
        let fixture = Fixture::open(timings()).await;
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.seed_active_due().await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        fixture
            .supervisor
            .complete_archive_with_wrong_size(
                fixture.computer,
                b"payload-0123456789abcdef0123456789",
            )
            .await;
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Active);
        assert!(
            row.archive_due_at(7)
                .is_some_and(|due| due.as_microseconds() > now)
        );
        assert_eq!(
            fixture.calls("delete"),
            0,
            "HEAD verification failed before release"
        );
        assert_eq!(fixture.calls("archive"), 1);
        fixture.close().await;

        // A missing S3 object (HEAD 404) after a completed Job.
        let fixture = Fixture::open(timings()).await;
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.seed_active_due().await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        fixture
            .supervisor
            .complete_archive(fixture.computer, b"payload-0123456789abcdef0123456789")
            .await;
        fixture.objects.objects.lock().unwrap().clear();
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Active);
        assert!(
            row.archive_due_at(7)
                .is_some_and(|due| due.as_microseconds() > now)
        );
        assert_eq!(fixture.calls("delete"), 0);
        fixture.close().await;
    }

    /// A demand that arrives while the archive Job is running waits for its
    /// terminal state; a failure starts the original PVC, a success restores
    /// from the verified object. Neither loses the Workspace.
    #[tokio::test]
    async fn demand_during_archive_waits_for_terminal_state_and_never_loses_data() {
        // Failure while demanded: the original PVC starts.
        let fixture = Fixture::open(timings()).await;
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.seed_active_due().await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        fixture.runtime.wake(fixture.computer).await.unwrap();
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archiving);
        assert_eq!(fixture.calls("delete"), 0);
        assert_eq!(
            fixture.calls("archive_cancel"),
            1,
            "an older Supervisor is asked to cancel once"
        );
        assert_eq!(
            fixture.calls("start"),
            0,
            "the archive Job still owns the volume"
        );
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archiving);
        assert_eq!(
            fixture.calls("archive_cancel"),
            1,
            "an unsupported cancel is not retried every tick"
        );
        fixture.supervisor.fail_archive(fixture.computer);
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Active);
        assert_eq!(
            fixture.calls("delete"),
            0,
            "the original PVC was never deleted"
        );
        fixture.tick(&mut state).await;
        assert!(
            fixture.calls("start") >= 1,
            "the original PVC starts after rollback"
        );
        assert!(fixture.calls("create") >= 1);
        fixture.close().await;

        // Success while demanded: the archive is completed, released, and the
        // Computer is restored before its Worker starts.
        let fixture = Fixture::open(timings()).await;
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.seed_active_due().await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        fixture.runtime.wake(fixture.computer).await.unwrap();
        fixture
            .supervisor
            .complete_archive(fixture.computer, b"demanded-archive-0123456789abcdef")
            .await;
        fixture.supervisor.set_archive_cancel_supported(true);
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archived);
        assert_eq!(
            fixture.objects.aborted_uploads(),
            1,
            "legacy PUT leaves no dangling upload"
        );
        assert_eq!(
            fixture.calls("archive_cancel"),
            1,
            "a completed archive refuses cancellation"
        );
        assert_eq!(fixture.calls("delete"), 1);
        assert_eq!(
            fixture.calls("start"),
            0,
            "the restored Worker does not start yet"
        );
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Restoring);
        fixture.supervisor.complete_restore(fixture.computer).await;
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Active);
        fixture.tick(&mut state).await;
        assert!(fixture.calls("start") >= 1);
        assert_eq!(
            fixture
                .supervisor
                .restored_object(fixture.computer)
                .as_deref(),
            Some(&b"demanded-archive-0123456789abcdef"[..])
        );
        fixture.close().await;
    }

    /// A wake that arrives while an uncommitted archive is still running asks
    /// the Supervisor to cancel it. Only the confirmed `204` rolls the ledger
    /// back to active, keeps the wake demand, queues the cancelled attempt's
    /// key, and lets the next tick start the Worker on the original PVC.
    #[tokio::test]
    async fn waking_during_an_uncommitted_archive_cancels_and_reuses_the_pvc() {
        let fixture = Fixture::open(timings()).await;
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.supervisor.set_archive_cancel_supported(true);
        fixture.seed_active_due().await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archiving);
        let key = fixture.object_key(1);

        fixture.runtime.wake(fixture.computer).await.unwrap();
        fixture.tick(&mut state).await;

        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Active);
        assert_eq!(row.object_key, None);
        assert_eq!(
            row.archive_generation, 1,
            "cancellation does not advance the archive generation"
        );
        assert_eq!(fixture.calls("archive_cancel"), 1);
        assert_eq!(fixture.calls("delete"), 0, "the original PVC is kept");
        assert_eq!(
            fixture.calls("start"),
            0,
            "the Worker starts on the next manager pass"
        );
        assert!(
            fixture.runtime.held(fixture.computer),
            "the wake demand is kept"
        );
        assert!(!fixture.runtime.has_start_failure(fixture.computer));
        {
            let memory = fixture.runtime.archive_memory();
            let run = memory.runs.get(&fixture.computer).expect("transfer run");
            assert_eq!(run.failures, 0, "a cancellation is not an archive failure");
            assert!(run.retry_after.is_none());
            assert!(
                memory.orphan_objects.iter().any(|entry| entry.key == key),
                "the confirmed rollback queues the cancelled attempt's key"
            );
        }
        assert_eq!(
            fixture.supervisor.archive_state(fixture.computer),
            ("none", 1)
        );
        assert_eq!(row.multipart_upload_id, None);
        crate::space::workers::archive::retry_orphan_deletes(&fixture.server, &fixture.runtime)
            .await;
        assert_eq!(fixture.objects.aborted_uploads(), 1);
        assert_eq!(fixture.objects.pending_uploads(), 0);

        fixture.tick(&mut state).await;
        assert!(
            fixture.calls("start") >= 1,
            "the Worker reuses the kept PVC"
        );
        assert_eq!(fixture.calls("delete"), 0);
        fixture.close().await;
    }

    /// A wake arriving while the durable ledger is `archiving` but the
    /// Supervisor never recorded that generation (DELETE returns 409, GET
    /// reports `state: "none", generation: 0`) rolls back to `active` without
    /// launching a new archive Job and starts the Worker on the next tick.
    #[tokio::test]
    async fn waking_during_an_unrecorded_archive_rolls_back_without_starting_a_job() {
        let fixture = Fixture::open(timings()).await;
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.supervisor.set_archive_cancel_supported(true);
        fixture
            .seed_row(
                WorkspaceArchiveState::Archiving,
                1,
                Some(fixture.object_key(1)),
                None,
                None,
                Timestamp::now().as_microseconds(),
            )
            .await;
        let mut state = fixture.stopped_state();

        fixture.runtime.wake(fixture.computer).await.unwrap();
        fixture.tick(&mut state).await;

        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Active);
        assert_eq!(row.object_key, None);
        assert_eq!(row.archive_generation, 1);
        assert_eq!(fixture.calls("archive_cancel"), 1);
        assert_eq!(
            fixture.calls("archive"),
            0,
            "a wake must not launch a fresh archive Job"
        );
        assert_eq!(fixture.calls("delete"), 0, "the original PVC is kept");
        assert_eq!(fixture.calls("start"), 0);
        assert!(fixture.runtime.held(fixture.computer));

        fixture.tick(&mut state).await;
        assert!(
            fixture.calls("start") >= 1,
            "the Worker starts on the next tick"
        );
        assert_eq!(fixture.calls("archive"), 0);
        assert_eq!(fixture.calls("delete"), 0);
        fixture.close().await;
    }

    /// A cancellation the Supervisor does not confirm keeps the original
    /// polling path: the PVC is never released early, the failed request is
    /// not charged as an archive failure, and it is asked once per generation.
    #[tokio::test]
    async fn an_unconfirmed_archive_cancellation_stays_on_the_polling_path() {
        let fixture = Fixture::open(timings()).await;
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.supervisor.set_archive_cancel_supported(true);
        fixture.supervisor.set_archive_cancel_failure(Some(500));
        fixture.seed_active_due().await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        fixture.runtime.wake(fixture.computer).await.unwrap();

        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archiving);
        assert_eq!(fixture.calls("archive_cancel"), 1);
        assert_eq!(fixture.calls("delete"), 0, "no early release");
        assert_eq!(fixture.calls("start"), 0);
        {
            let memory = fixture.runtime.archive_memory();
            let run = memory.runs.get(&fixture.computer).expect("transfer run");
            assert_eq!(
                run.failures, 0,
                "a cancel failure is not an archive failure"
            );
            assert!(run.retry_after.is_none());
            assert!(
                memory.orphan_objects.is_empty(),
                "no key is queued before the rollback is confirmed"
            );
        }
        fixture.tick(&mut state).await;
        assert_eq!(
            fixture.calls("archive_cancel"),
            1,
            "each archive generation asks to cancel at most once"
        );
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archiving);

        // The completed Job is still verified and released through the
        // original path.
        fixture
            .supervisor
            .complete_archive(fixture.computer, b"slow-cancel-archive-0123456789abcdef")
            .await;
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archived);
        assert_eq!(fixture.calls("delete"), 1);
        assert_eq!(
            fixture.calls("archive_cancel"),
            1,
            "the cancelled request is not reissued for the same generation"
        );
        fixture.close().await;
    }

    /// Gate 2: an older Supervisor answers `/restore` with 404. The Computer
    /// stays archived, no empty PVC is created, and the wake fails closed.
    #[tokio::test]
    async fn an_older_supervisor_restore_404_keeps_the_workspace_archived() {
        let fixture = Fixture::open(timings()).await;
        let bytes = b"precious-workspace";
        let sha = neha::blob::digest(bytes);
        fixture.object_in_store(1, bytes);
        fixture
            .seed_row(
                WorkspaceArchiveState::Archived,
                1,
                Some(fixture.object_key(1)),
                Some(sha.clone()),
                Some(bytes.len() as i64),
                Timestamp::now().as_microseconds(),
            )
            .await;
        fixture.supervisor.set_restore_supported(false);
        let mut state = ManagerState::default();
        fixture.runtime.wake(fixture.computer).await.unwrap();
        fixture.tick(&mut state).await;

        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Archived);
        assert_eq!(row.object_key, Some(fixture.object_key(1)));
        assert_eq!(row.sha256, Some(sha));
        assert_eq!(row.archive_generation, 1);
        assert!(
            !fixture
                .supervisor
                .state()
                .restore_requests
                .iter()
                .any(|request| request.computer == fixture.computer.to_string()
                    && request.generation > 0)
        );
        assert_eq!(fixture.calls("restore"), 1, "the POST restore returned 404");
        assert_eq!(fixture.calls("create"), 0, "no empty PVC is ever created");
        assert_eq!(fixture.calls("start"), 0);
        assert!(fixture.runtime.has_start_failure(fixture.computer));
        assert_eq!(
            fixture.runtime.workspace_archive_state(fixture.computer),
            WorkspaceArchiveState::Archived
        );
        // The failed restore does not storm the old Supervisor.
        fixture.tick(&mut state).await;
        assert_eq!(fixture.calls("restore"), 1);
        assert_eq!(
            fixture.calls("delete"),
            1,
            "residual PVC cleanup ran before the POST"
        );
        fixture.close().await;
    }

    /// Gate 4: an `archiving` crash recovers from the Supervisor status;
    /// without a PVC the ledger rolls back to active.
    #[tokio::test]
    async fn an_archiving_crash_recovers_or_rolls_back_without_losing_the_pvc() {
        // Supervisor still has the PVC and the Job completed: complete and
        // release from the verified object.
        let fixture = Fixture::open(timings()).await;
        let bytes = b"recovered-archive-0123456789abcdef";
        let sha = neha::blob::digest(bytes);
        let key = fixture.object_key(1);
        fixture.object_in_store(1, bytes);
        fixture.supervisor.seed_archive_complete(
            fixture.computer,
            1,
            sha.clone(),
            bytes.len() as u64,
        );
        fixture
            .seed_row(
                WorkspaceArchiveState::Archiving,
                1,
                Some(key.clone()),
                None,
                None,
                Timestamp::now().as_microseconds(),
            )
            .await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Archived);
        assert_eq!(row.object_key.as_deref(), Some(key.as_str()));
        assert_eq!(fixture.calls("delete"), 1);
        assert_eq!(fixture.calls("archive"), 0, "the recovered Job is adopted");
        fixture.close().await;

        // Supervisor lost the PVC and has no job: roll back to active without
        // deleting anything (there is nothing to delete), so the next demand
        // provisions normally.
        let fixture = Fixture::open(timings()).await;
        fixture
            .seed_row(
                WorkspaceArchiveState::Archiving,
                1,
                None,
                None,
                None,
                Timestamp::now().as_microseconds(),
            )
            .await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Active);
        assert_eq!(row.archive_generation, 1);
        assert_eq!(fixture.calls("delete"), 0);
        fixture.close().await;

        // The Job failed in a previous process: roll back active, keep PVC.
        let fixture = Fixture::open(timings()).await;
        fixture
            .supervisor
            .seed_archive(fixture.computer, 1, "failed");
        fixture
            .seed_row(
                WorkspaceArchiveState::Archiving,
                1,
                None,
                None,
                None,
                Timestamp::now().as_microseconds(),
            )
            .await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Active);
        assert_eq!(fixture.calls("delete"), 0);
        assert_eq!(
            fixture.calls("archive"),
            0,
            "a failed recorded Job is not re-posted"
        );
        fixture.close().await;
    }

    /// Gate 4: an `archived` row with a residual old PVC deletes it before the
    /// standard restore, never hitting the Supervisor's 409.
    #[tokio::test]
    async fn archived_with_residual_pvc_deletes_it_before_restoring() {
        let fixture = Fixture::open(timings()).await;
        let bytes = b"residual-pvc-workspace";
        let sha = neha::blob::digest(bytes);
        fixture.object_in_store(1, bytes);
        fixture
            .seed_row(
                WorkspaceArchiveState::Archived,
                1,
                Some(fixture.object_key(1)),
                Some(sha.clone()),
                Some(bytes.len() as i64),
                Timestamp::now().as_microseconds(),
            )
            .await;
        // Leave a residual PVC from a crash before the archive release.
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.runtime.wake(fixture.computer).await.unwrap();
        let mut state = ManagerState::default();
        fixture.tick(&mut state).await;

        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Restoring);
        let calls = fixture.supervisor.calls.lock().unwrap().clone();
        let delete_at = calls
            .iter()
            .position(|call| *call == format!("delete {}", fixture.computer))
            .expect("the residual PVC is deleted");
        let restore_at = calls
            .iter()
            .position(|call| *call == format!("restore {}", fixture.computer))
            .expect("the restore POST follows");
        assert!(
            delete_at < restore_at,
            "delete precedes the restore POST: {calls:?}"
        );
        let restore = fixture
            .supervisor
            .restore_request(fixture.computer)
            .expect("a restore request");
        assert_eq!(restore.generation, 1);
        assert_eq!(restore.sha256, sha);
        fixture.supervisor.complete_restore(fixture.computer).await;
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Active);
        fixture.close().await;
    }

    /// Gate 4: a `restoring` crash completes when the Job finished, or
    /// deletes the partial PVC and starts the next restore generation.
    #[tokio::test]
    async fn a_restoring_crash_completes_or_starts_the_next_generation() {
        // Completed while the Space was down.
        let fixture = Fixture::open(timings()).await;
        let bytes = b"restored-after-crash";
        let sha = neha::blob::digest(bytes);
        fixture
            .seed_row(
                WorkspaceArchiveState::Restoring,
                1,
                Some(fixture.object_key(1)),
                Some(sha),
                Some(bytes.len() as i64),
                Timestamp::now().as_microseconds(),
            )
            .await;
        fixture
            .supervisor
            .seed_restore_complete(fixture.computer, 1, true);
        let mut state = ManagerState::default();
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Active);
        assert_eq!(row.object_key, None);
        fixture.close().await;

        // Failed while the Space was down: clean the partial PVC and retry as
        // the next restore generation.
        let fixture = Fixture::open(timings()).await;
        let bytes = b"failed-after-crash";
        let sha = neha::blob::digest(bytes);
        fixture.object_in_store(1, bytes);
        fixture
            .seed_row(
                WorkspaceArchiveState::Restoring,
                1,
                Some(fixture.object_key(1)),
                Some(sha),
                Some(bytes.len() as i64),
                Timestamp::now().as_microseconds(),
            )
            .await;
        fixture
            .supervisor
            .seed_restore(fixture.computer, 1, "failed", true);
        fixture.runtime.wake(fixture.computer).await.unwrap();
        let mut state = ManagerState::default();
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Archived);
        assert_eq!(row.archive_generation, 2);
        assert_eq!(fixture.calls("delete"), 1);
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Restoring);
        let restore = fixture
            .supervisor
            .restore_request(fixture.computer)
            .expect("the next restore generation was posted");
        assert_eq!(restore.generation, 2);
        fixture.close().await;
    }

    /// A failed restore retries with the next generation, then backs off and
    /// reports the failure to a waiting Run.
    #[tokio::test]
    async fn restore_failures_retry_with_the_next_generation_then_back_off() {
        let fixture = Fixture::open(timings()).await;
        let bytes = b"retry-restore";
        let sha = neha::blob::digest(bytes);
        fixture.object_in_store(1, bytes);
        fixture
            .seed_row(
                WorkspaceArchiveState::Archived,
                1,
                Some(fixture.object_key(1)),
                Some(sha),
                Some(bytes.len() as i64),
                Timestamp::now().as_microseconds(),
            )
            .await;
        fixture.runtime.wake(fixture.computer).await.unwrap();
        let mut state = ManagerState::default();
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Restoring);
        let mut expected_generation = 1;
        for attempt in 1..=3 {
            fixture.supervisor.fail_restore(fixture.computer);
            fixture.tick(&mut state).await;
            let row = fixture.row().await;
            assert_eq!(row.state, WorkspaceArchiveState::Archived);
            assert_eq!(row.archive_generation, expected_generation + 1);
            expected_generation += 1;
            if attempt < 3 {
                fixture.tick(&mut state).await;
                assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Restoring);
                let restore = fixture
                    .supervisor
                    .restore_request(fixture.computer)
                    .expect("a restore request");
                assert_eq!(restore.generation, expected_generation);
            }
        }
        assert_eq!(fixture.calls("restore"), 3, "attempts are bounded");
        assert!(fixture.runtime.has_start_failure(fixture.computer));
        fixture.tick(&mut state).await;
        assert_eq!(
            fixture.calls("restore"),
            3,
            "the backoff stops further attempts"
        );
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archived);
        // A new explicit demand clears the backoff and retries the next generation.
        fixture.runtime.wake(fixture.computer).await.unwrap();
        fixture
            .runtime
            .clear_workspace_restore_backoff(fixture.computer);
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Restoring);
        assert_eq!(
            fixture
                .supervisor
                .restore_request(fixture.computer)
                .unwrap()
                .generation,
            4
        );
        fixture.close().await;
    }

    /// A restore that outlives the waiting budget keeps the archive state and
    /// retries cleanup until an active Job becomes terminal.
    #[tokio::test]
    async fn a_timed_out_restore_waits_for_an_active_job_then_retries() {
        let fixture = Fixture::open(timings()).await;
        let bytes = b"slow-restore";
        let sha = neha::blob::digest(bytes);
        fixture.object_in_store(1, bytes);
        let old = Timestamp::now().as_microseconds() - 10 * 60 * 1_000_000;
        fixture
            .seed_row(
                WorkspaceArchiveState::Restoring,
                1,
                Some(fixture.object_key(1)),
                Some(sha),
                Some(bytes.len() as i64),
                old,
            )
            .await;
        fixture
            .supervisor
            .seed_restore(fixture.computer, 1, "running", true);
        fixture.supervisor.set_delete_conflicts(true);
        fixture.runtime.wake(fixture.computer).await.unwrap();
        let mut state = ManagerState::default();
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(
            row.state,
            WorkspaceArchiveState::Restoring,
            "an active restore Job cannot be deleted; the Space keeps waiting"
        );
        assert!(fixture.runtime.has_start_failure(fixture.computer));
        assert_eq!(fixture.calls("delete"), 1);
        assert_eq!(
            fixture.calls("restore"),
            0,
            "no second restore while the Job runs"
        );

        // The Job becomes terminal: the cleanup succeeds and the next
        // generation is archived for a later retry.
        fixture.supervisor.set_delete_conflicts(false);
        fixture.supervisor.fail_restore(fixture.computer);
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Archived);
        assert_eq!(row.archive_generation, 2);
        fixture.close().await;
    }

    /// F10: a restore failure whose `restoring -> archived` CAS misses (the
    /// row was deleted or moved to active concurrently) never resurrects or
    /// overwrites the ledger and never charges another restore failure.
    #[tokio::test]
    async fn a_stale_restore_failure_never_resurrects_or_overwrites_the_ledger() {
        // The ledger row was deleted while the mirror still said restoring.
        let fixture = Fixture::open(timings()).await;
        let now = Timestamp::now().as_microseconds();
        let stale = WorkspaceArchiveRow {
            computer_id: fixture.computer,
            state: WorkspaceArchiveState::Restoring,
            last_awake_at: now,
            unassigned_since: Some(now - 1),
            archive_generation: 1,
            multipart_upload_id: None,
            object_key: Some(fixture.object_key(1)),
            sha256: Some(neha::blob::digest(b"stale-restore")),
            bytes: Some(14),
            updated_at: now,
        };
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(stale.clone())
            .await
            .unwrap();
        fixture.runtime.set_workspace_archive_row(stale.clone());
        fixture
            .server
            .store
            .archives()
            .delete_computer_workspace_archive(fixture.computer)
            .await
            .unwrap();
        fixture
            .supervisor
            .seed_restore(fixture.computer, 1, "failed", true);
        fixture.seed_restore_run(now, Some(1), None, 2);

        let outcome = fixture
            .archive_tick()
            .await
            .expect("the restoring mirror row owns the tick");
        assert_eq!(outcome.phase, Some(WorkerPhase::Asleep));
        assert!(!outcome.provisioned && !outcome.running && !outcome.stopped);
        assert!(outcome.error.is_none());
        assert_eq!(
            fixture
                .server
                .store
                .archives()
                .computer_workspace_archive(fixture.computer)
                .await
                .unwrap(),
            None,
            "a stale restore failure resurrected a deleted ledger row"
        );
        assert!(
            fixture
                .runtime
                .workspace_archive_row(fixture.computer)
                .is_none(),
            "the mirror kept a deleted ledger row"
        );
        assert!(!fixture.runtime.has_start_failure(fixture.computer));
        assert!(
            fixture
                .runtime
                .archive_memory()
                .runs
                .get(&fixture.computer)
                .is_none_or(|run| run.failures <= 2),
            "a missed restore rollback charged another failure"
        );
        fixture.close().await;

        // The restore completed elsewhere, so the ledger row is active while
        // the mirror still said restoring.
        let fixture = Fixture::open(timings()).await;
        let now = Timestamp::now().as_microseconds();
        let stale = WorkspaceArchiveRow {
            computer_id: fixture.computer,
            state: WorkspaceArchiveState::Restoring,
            last_awake_at: now,
            unassigned_since: Some(now - 1),
            archive_generation: 1,
            multipart_upload_id: None,
            object_key: Some(fixture.object_key(1)),
            sha256: Some(neha::blob::digest(b"stale-restore")),
            bytes: Some(14),
            updated_at: now,
        };
        let active = WorkspaceArchiveRow {
            computer_id: fixture.computer,
            state: WorkspaceArchiveState::Active,
            last_awake_at: now,
            unassigned_since: None,
            archive_generation: 2,
            multipart_upload_id: None,
            object_key: None,
            sha256: None,
            bytes: None,
            updated_at: now,
        };
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(active.clone())
            .await
            .unwrap();
        fixture.runtime.set_workspace_archive_row(stale);
        fixture
            .supervisor
            .seed_restore(fixture.computer, 1, "failed", true);
        fixture.seed_restore_run(now, Some(1), None, 2);

        let outcome = fixture
            .archive_tick()
            .await
            .expect("the restoring mirror row owns the tick");
        assert_eq!(outcome.phase, Some(WorkerPhase::Asleep));
        assert!(outcome.error.is_none());
        assert_eq!(
            fixture.row().await,
            active,
            "a stale restore failure overwrote an active ledger row"
        );
        assert_eq!(
            fixture.runtime.workspace_archive_row(fixture.computer),
            Some(active)
        );
        let run = fixture
            .runtime
            .archive_memory()
            .runs
            .get(&fixture.computer)
            .cloned()
            .expect("the active row keeps its run");
        assert_eq!(
            run.failures, 2,
            "a missed restore rollback charged a failure"
        );
        assert_eq!(run.restore_generation, None);
        assert_eq!(run.last_poll, None);
        assert!(!run.restore_timeout_reported);
        assert!(!fixture.runtime.has_start_failure(fixture.computer));
        fixture.close().await;
    }

    /// F10: a failed archive's mirror row must carry the refreshed clock the
    /// store committed so the next tick does not immediately re-archive.
    #[tokio::test]
    async fn a_failed_archive_refreshes_the_mirror_before_the_next_tick() {
        let fixture = Fixture::open(timings()).await;
        fixture.supervisor.set_pvc(fixture.computer, true);
        let now = Timestamp::now().as_microseconds();
        let due = WorkspaceArchiveRow {
            computer_id: fixture.computer,
            state: WorkspaceArchiveState::Active,
            last_awake_at: now,
            unassigned_since: Some(now - 1),
            archive_generation: 0,
            multipart_upload_id: None,
            object_key: None,
            sha256: None,
            bytes: None,
            updated_at: now,
        };
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(due)
            .await
            .unwrap();
        crate::space::workers::archive::sync(&fixture.server, &fixture.runtime).await;
        let started = fixture
            .archive_tick()
            .await
            .expect("the unassigned due row starts archiving");
        assert_eq!(started.phase, Some(WorkerPhase::Asleep));
        assert_eq!(fixture.calls("archive"), 1);
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archiving);

        fixture.supervisor.fail_archive(fixture.computer);
        let before_failure = Timestamp::now().as_microseconds();
        let failed = fixture
            .archive_tick()
            .await
            .expect("the archiving row owns the tick");
        assert_eq!(failed.phase, Some(WorkerPhase::Asleep));
        let mirror = fixture
            .runtime
            .workspace_archive_row(fixture.computer)
            .expect("the active mirror row survives the rollback");
        let ledger = fixture.row().await;
        assert_eq!(mirror, ledger, "the mirror matches the committed row");
        assert_eq!(mirror.state, WorkspaceArchiveState::Active);
        assert_eq!(mirror.object_key, None);
        assert!(
            mirror.last_awake_at >= before_failure,
            "the mirror kept the old archive clock: {} < {before_failure}",
            mirror.last_awake_at
        );
        assert_eq!(mirror.unassigned_since, None);
        assert_eq!(fixture.calls("archive"), 1);

        let next = fixture.archive_tick().await;
        assert!(
            next.is_none(),
            "the next tick re-archived before the deferred idle window"
        );
        assert_eq!(
            fixture.calls("archive"),
            1,
            "the failed archive was immediately re-posted"
        );
        assert_eq!(fixture.row().await, mirror);
        fixture.close().await;
    }

    /// F10: once a restore times out, cleanup of a still-running Job is retried
    /// on every poll until the Supervisor releases it or the Job ends, instead
    /// of being suppressed after the first timeout report.
    #[tokio::test]
    async fn a_timed_out_restore_retries_cleanup_until_the_job_is_released() {
        let fixture = Fixture::open(timings()).await;
        let bytes = b"slow-restore";
        let sha = neha::blob::digest(bytes);
        fixture.object_in_store(1, bytes);
        let old = Timestamp::now().as_microseconds() - 10 * 60 * 1_000_000;
        let restoring = WorkspaceArchiveRow {
            computer_id: fixture.computer,
            state: WorkspaceArchiveState::Restoring,
            last_awake_at: old,
            unassigned_since: None,
            archive_generation: 1,
            multipart_upload_id: None,
            object_key: Some(fixture.object_key(1)),
            sha256: Some(sha),
            bytes: Some(bytes.len() as i64),
            updated_at: old,
        };
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(restoring.clone())
            .await
            .unwrap();
        fixture.runtime.set_workspace_archive_row(restoring);
        fixture
            .supervisor
            .seed_restore(fixture.computer, 1, "running", true);
        fixture.supervisor.set_delete_conflicts(true);

        let first = fixture
            .archive_tick()
            .await
            .expect("the restoring row owns the tick");
        assert_eq!(first.phase, Some(WorkerPhase::Starting));
        assert_eq!(fixture.calls("delete"), 1);
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Restoring);
        assert!(fixture.runtime.has_start_failure(fixture.computer));

        // The Supervisor still refuses the delete: the next tick retries it.
        let second = fixture
            .archive_tick()
            .await
            .expect("the restoring row owns the tick");
        assert_eq!(second.phase, Some(WorkerPhase::Starting));
        assert_eq!(
            fixture.calls("delete"),
            2,
            "a timed-out restore stopped retrying the Job cleanup"
        );
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Restoring);
        assert_eq!(fixture.calls("restore"), 0);

        // Once the Job is terminal, the cleanup succeeds and the next
        // generation is archived for a later retry.
        fixture.supervisor.set_delete_conflicts(false);
        fixture.supervisor.fail_restore(fixture.computer);
        let third = fixture
            .archive_tick()
            .await
            .expect("the restoring row owns the tick");
        assert_eq!(third.phase, Some(WorkerPhase::Asleep));
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Archived);
        assert_eq!(row.archive_generation, 2);
        assert_eq!(row.object_key, Some(fixture.object_key(1)));
        assert_eq!(fixture.calls("delete"), 3);
        fixture.close().await;
    }

    /// F10: the first timeout tick observes the Job even when the poll interval
    /// has not elapsed, so a not-yet-due poll cannot swallow the cleanup.
    #[tokio::test]
    async fn a_first_timeout_cleans_up_before_the_next_poll_interval() {
        let mut slow_poll = timings();
        slow_poll.poll = Duration::from_secs(60);
        let fixture = Fixture::open(slow_poll).await;
        let bytes = b"slow-restore";
        let sha = neha::blob::digest(bytes);
        fixture.object_in_store(1, bytes);
        let now = Timestamp::now().as_microseconds();
        let old = now - 10 * 60 * 1_000_000;
        let restoring = WorkspaceArchiveRow {
            computer_id: fixture.computer,
            state: WorkspaceArchiveState::Restoring,
            last_awake_at: old,
            unassigned_since: None,
            archive_generation: 1,
            multipart_upload_id: None,
            object_key: Some(fixture.object_key(1)),
            sha256: Some(sha),
            bytes: Some(bytes.len() as i64),
            updated_at: old,
        };
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(restoring.clone())
            .await
            .unwrap();
        fixture.runtime.set_workspace_archive_row(restoring);
        fixture
            .supervisor
            .seed_restore(fixture.computer, 1, "running", true);
        // The previous poll just happened and the timeout is first observed
        // while the next poll is still an interval away.
        fixture.seed_restore_run(old, Some(1), Some(Instant::now()), 0);

        let outcome = fixture
            .archive_tick()
            .await
            .expect("the restoring row owns the tick");
        assert_eq!(outcome.phase, Some(WorkerPhase::Asleep));
        assert_eq!(
            fixture.calls("delete"),
            1,
            "the first timeout waited for the next poll instead of cleaning up"
        );
        assert_eq!(fixture.calls("restore"), 0);
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Archived);
        assert_eq!(row.archive_generation, 2);
        fixture.close().await;
    }

    fn archive_payload() -> &'static [u8] {
        b"archive-payload-0123456789abcdef"
    }

    fn row(
        computer: Id,
        state: WorkspaceArchiveState,
        key: Option<String>,
        payload: &[u8],
        generation: i64,
    ) -> WorkspaceArchiveRow {
        let now = Timestamp::now().as_microseconds();
        WorkspaceArchiveRow {
            computer_id: computer,
            state,
            last_awake_at: now - 10 * DAY_MICROS,
            unassigned_since: None,
            archive_generation: generation,
            multipart_upload_id: None,
            sha256: key.as_ref().map(|_| neha::blob::digest(payload)),
            bytes: key.as_ref().map(|_| payload.len() as i64),
            object_key: key,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn restore_success_and_archive_failure_clean_the_old_object_and_retry_deletes() {
        let fixture = Fixture::open(timings()).await;
        let payload = archive_payload();
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.seed_active_due().await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        fixture
            .supervisor
            .complete_archive(fixture.computer, payload)
            .await;
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archived);
        fixture.runtime.wake(fixture.computer).await.unwrap();
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Restoring);
        fixture.supervisor.complete_restore(fixture.computer).await;
        fixture.objects.set_delete_failure(true);
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Active);
        let stored = format!("test/{}", fixture.object_key(1));
        assert!(
            fixture.objects.len(&stored).is_some(),
            "a failed object delete never blocks the restore"
        );
        assert!(
            fixture
                .runtime
                .archive_memory()
                .orphan_objects
                .iter()
                .any(|entry| entry.key == fixture.object_key(1))
        );
        fixture.objects.set_delete_failure(false);
        for entry in &mut fixture.runtime.archive_memory().orphan_objects {
            entry.next_retry_at = 0;
        }
        crate::space::workers::archive::retry_orphan_deletes(&fixture.server, &fixture.runtime)
            .await;
        assert!(
            fixture.objects.len(&stored).is_none(),
            "the background retry deletes the orphan"
        );
        assert!(fixture.runtime.archive_memory().orphan_objects.is_empty());
        fixture.close().await;

        // A failed archive generation whose object was uploaded is cleaned
        // best effort, and a failed first delete is retried.
        let fixture = Fixture::open(timings()).await;
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.seed_active_due().await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        fixture.objects.set_delete_failure(true);
        fixture
            .supervisor
            .complete_archive_with_wrong_size(fixture.computer, payload)
            .await;
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Active);
        let stored = format!("test/{}", fixture.object_key(1));
        assert!(fixture.objects.len(&stored).is_some());
        assert!(
            fixture
                .runtime
                .archive_memory()
                .orphan_objects
                .iter()
                .any(|entry| entry.key == fixture.object_key(1))
        );
        fixture.objects.set_delete_failure(false);
        for entry in &mut fixture.runtime.archive_memory().orphan_objects {
            entry.next_retry_at = 0;
        }
        crate::space::workers::archive::retry_orphan_deletes(&fixture.server, &fixture.runtime)
            .await;
        assert!(
            fixture.objects.len(&stored).is_none(),
            "the failed archive generation's object is retried by the background task"
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn orphan_sweep_deletes_only_unreferenced_archive_objects() {
        let fixture = Fixture::open(timings()).await;
        let payload = archive_payload();
        let archived_key = fixture.object_key(1);
        fixture.object_in_store(1, payload);
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(row(
                fixture.computer,
                WorkspaceArchiveState::Archived,
                Some(archived_key.clone()),
                payload,
                1,
            ))
            .await
            .unwrap();
        let other = Id::new();
        let in_flight_computer = Id::new();
        fixture.server.state.write().unwrap().computers.insert(
            in_flight_computer,
            serde_json::from_value(serde_json::json!({
                "id": in_flight_computer,
                "owner": Id::new(),
                "kind": "hosted",
                "online": false,
                "workspace": format!("workspaces/{in_flight_computer}"),
                "name": "InFlight",
                "sharing": "exclusive",
                "space": false,
            }))
            .unwrap(),
        );
        let in_flight_key = format!("workspaces/{in_flight_computer}/gen-2-000000000002.tar.gz");
        let orphan_key = format!("workspaces/{other}/gen-7-000000000007.tar.gz");
        let foreign_key = format!("workspaces/{other}/notes.txt");
        {
            let mut objects = fixture.objects.objects.lock().unwrap();
            objects.insert(format!("test/{in_flight_key}"), payload.to_vec());
            objects.insert(format!("test/{orphan_key}"), payload.to_vec());
            objects.insert(format!("test/{foreign_key}"), b"notes".to_vec());
        }
        let now = Timestamp::now().as_microseconds();
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(WorkspaceArchiveRow {
                computer_id: in_flight_computer,
                state: WorkspaceArchiveState::Archiving,
                last_awake_at: now,
                unassigned_since: None,
                archive_generation: 2,
                multipart_upload_id: None,
                object_key: Some(in_flight_key.clone()),
                sha256: None,
                bytes: None,
                updated_at: now,
            })
            .await
            .unwrap();
        // No mirror sync here: the sweep reads the durable ledger, so the
        // references hold even with a stale/empty mirror.
        crate::space::workers::archive::sweep_orphans(&fixture.server, &fixture.runtime).await;
        assert!(
            fixture
                .objects
                .len(&format!("test/{archived_key}"))
                .is_some(),
            "an archived row's object is referenced"
        );
        assert!(
            fixture
                .objects
                .len(&format!("test/{in_flight_key}"))
                .is_some(),
            "an archiving generation's expected object is in flight"
        );
        assert!(
            fixture.objects.len(&format!("test/{orphan_key}")).is_none(),
            "an unreferenced archive object is deleted"
        );
        assert!(
            fixture
                .objects
                .len(&format!("test/{foreign_key}"))
                .is_some(),
            "non-archive keys under the prefix are left alone"
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn startup_cleanup_clears_a_residual_pvc_once_and_a_demand_restore_takes_over() {
        let fixture = Fixture::open(timings()).await;
        let payload = archive_payload();
        let key = fixture.object_key(1);
        fixture.object_in_store(1, payload);
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(row(
                fixture.computer,
                WorkspaceArchiveState::Archived,
                Some(key.clone()),
                payload,
                1,
            ))
            .await
            .unwrap();
        crate::space::workers::archive::sync(&fixture.server, &fixture.runtime).await;
        crate::space::workers::archive::cleanup_archived_on_startup(
            &fixture.server,
            &fixture.runtime,
        )
        .await;
        assert_eq!(fixture.calls("delete"), 1);
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archived);
        let mut state = fixture.stopped_state();
        for _ in 0..2 {
            fixture.tick(&mut state).await;
        }
        assert_eq!(
            fixture.calls("delete"),
            1,
            "the startup cleanup runs once, not every tick"
        );
        assert_eq!(fixture.calls("create"), 0);
        assert_eq!(fixture.calls("start"), 0);
        fixture.close().await;

        // A failed startup cleanup leaves a quick retry flag, and a later
        // demand still clears the PVC before posting the restore.
        let fixture = Fixture::open(timings()).await;
        let key = fixture.object_key(1);
        fixture.object_in_store(1, payload);
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(row(
                fixture.computer,
                WorkspaceArchiveState::Archived,
                Some(key),
                payload,
                1,
            ))
            .await
            .unwrap();
        crate::space::workers::archive::sync(&fixture.server, &fixture.runtime).await;
        fixture.supervisor.set_delete_failure(Some(503));
        crate::space::workers::archive::cleanup_archived_on_startup(
            &fixture.server,
            &fixture.runtime,
        )
        .await;
        assert!(
            fixture
                .runtime
                .archive_memory()
                .runs
                .get(&fixture.computer)
                .is_some_and(|run| run.pending_cleanup)
        );
        fixture.supervisor.set_delete_failure(None);
        fixture.runtime.wake(fixture.computer).await.unwrap();
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        assert_eq!(fixture.calls("restore"), 1);
        assert!(fixture.calls("delete") >= 2);
        assert_eq!(fixture.calls("create"), 0);
        fixture.close().await;
    }

    #[tokio::test]
    async fn an_unknown_archive_ledger_blocks_workers_until_sync_recovers() {
        let fixture = Fixture::open(timings()).await;
        let payload = archive_payload();
        let key = fixture.object_key(1);
        fixture.object_in_store(1, payload);
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(row(
                fixture.computer,
                WorkspaceArchiveState::Archived,
                Some(key),
                payload,
                1,
            ))
            .await
            .unwrap();
        fixture.runtime.wake(fixture.computer).await.unwrap();
        fixture.runtime.set_archive_sync_failure_for_test(true);
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        assert!(fixture.runtime.archive_ledger_unknown());
        assert_eq!(fixture.calls("create"), 0);
        assert_eq!(fixture.calls("start"), 0);
        assert_eq!(fixture.calls("restore"), 0);
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archived);
        fixture.runtime.set_archive_sync_failure_for_test(false);
        fixture.tick(&mut state).await;
        assert!(!fixture.runtime.archive_ledger_unknown());
        assert_eq!(fixture.calls("restore"), 1);
        assert_eq!(fixture.calls("create"), 0, "the archived row is restored");
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Restoring);
        fixture.close().await;
    }

    #[tokio::test]
    async fn an_archived_row_still_restores_when_archiving_is_disabled_later() {
        let fixture = Fixture::open(timings()).await;
        let payload = archive_payload();
        let key = fixture.object_key(1);
        fixture.object_in_store(1, payload);
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(row(
                fixture.computer,
                WorkspaceArchiveState::Archived,
                Some(key),
                payload,
                1,
            ))
            .await
            .unwrap();
        // Startup preload would have loaded this row before the feature was
        // switched off; the mirror then still requires periodic ledger reads.
        crate::space::workers::archive::sync(&fixture.server, &fixture.runtime).await;
        fixture.server.store.set_workspace_archive_idle_days(0);
        fixture.runtime.wake(fixture.computer).await.unwrap();
        let mut state = fixture.stopped_state();
        fixture.runtime.set_archive_sync_failure_for_test(true);
        fixture.tick(&mut state).await;
        assert!(fixture.runtime.archive_ledger_unknown());
        assert_eq!(fixture.calls("create"), 0);
        assert_eq!(fixture.calls("start"), 0);
        assert_eq!(fixture.calls("restore"), 0);
        fixture.runtime.set_archive_sync_failure_for_test(false);
        fixture.tick(&mut state).await;
        assert!(!fixture.runtime.archive_ledger_unknown());
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Restoring);
        assert_eq!(fixture.calls("restore"), 1);
        assert_eq!(fixture.calls("create"), 0);
        fixture.close().await;
    }

    #[tokio::test]
    async fn default_disabled_archiving_does_not_sync_or_block_workers() {
        let fixture = Fixture::open(timings()).await;
        fixture.server.store.set_workspace_archive_idle_days(0);
        fixture.server.store.set_workspace_archive_enabled(false);
        // Even a forced ledger-read failure must not be triggered or block a
        // default deployment with no archive rows.
        fixture.runtime.set_archive_sync_failure_for_test(true);
        fixture.runtime.wake(fixture.computer).await.unwrap();
        let mut state = ManagerState::default();
        fixture.tick(&mut state).await;
        assert!(!fixture.runtime.archive_ledger_unknown());
        assert!(
            fixture.calls("create") + fixture.calls("start") >= 1,
            "the disabled default path still creates and starts Workers"
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn a_stop_refreshes_last_awake_without_clearing_last_bot_unassigned() {
        let fixture = Fixture::open(timings()).await;
        let now = Timestamp::now().as_microseconds();
        let unassigned = now - 3_600_000_000;
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(WorkspaceArchiveRow {
                computer_id: fixture.computer,
                state: WorkspaceArchiveState::Active,
                last_awake_at: now - 2 * DAY_MICROS,
                unassigned_since: Some(unassigned),
                archive_generation: 0,
                multipart_upload_id: None,
                object_key: None,
                sha256: None,
                bytes: None,
                updated_at: now - 3_600_000_000,
            })
            .await
            .unwrap();
        let mut state = ManagerState::default();
        state.provisioned.insert(fixture.computer);
        state.running.insert(fixture.computer);
        fixture.tick(&mut state).await;
        let stopped = fixture.row().await;
        assert_eq!(stopped.state, WorkspaceArchiveState::Active);
        assert_eq!(
            stopped.unassigned_since,
            Some(unassigned),
            "an idle stop keeps the last-Bot acceleration"
        );
        assert!(
            stopped.last_awake_at > now - 60_000_000,
            "the stop still refreshes last_awake_at"
        );
        assert_eq!(
            stopped.archive_due_at(7).map(|due| due.as_microseconds()),
            Some(unassigned),
            "the earliest deadline stays unassigned_since"
        );
        crate::workers::archive::record_workspace_awake(
            &fixture.server.store,
            Some(&fixture.runtime),
            fixture.computer,
        )
        .await;
        let awake = fixture.row().await;
        assert_eq!(awake.unassigned_since, None, "a real wake clears it");
        assert!(
            awake
                .archive_due_at(7)
                .is_some_and(|due| due.as_microseconds() > now),
            "after the wake the deadline is last_awake_at + idle_days"
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn stop_and_bot_unassign_do_not_lose_each_others_activity_fields() {
        let fixture = Fixture::open(timings()).await;
        let now = Timestamp::now().as_microseconds();
        let old = now - 2 * DAY_MICROS;
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(WorkspaceArchiveRow {
                computer_id: fixture.computer,
                state: WorkspaceArchiveState::Active,
                last_awake_at: old,
                unassigned_since: None,
                archive_generation: 0,
                multipart_upload_id: None,
                object_key: None,
                sha256: None,
                bytes: None,
                updated_at: old,
            })
            .await
            .unwrap();
        let unassigned_at = now + 1;
        let ((), ()) = tokio::join!(
            crate::workers::archive::record_workspace_stop(
                &fixture.server.store,
                Some(&fixture.runtime),
                fixture.computer,
            ),
            async {
                fixture
                    .server
                    .store
                    .archives()
                    .record_computer_unassigned(fixture.computer, unassigned_at)
                    .await
                    .unwrap();
            }
        );
        let row = fixture.row().await;
        assert_eq!(
            row.unassigned_since,
            Some(unassigned_at),
            "the stop's atomic activity update never cleared the concurrent unassign"
        );
        assert!(
            row.last_awake_at > old,
            "the stop refreshed last_awake_at atomically"
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn in_flight_transfers_block_passivation_with_bounded_windows_and_relax_wake_budgets() {
        use std::time::Duration;

        let fixture = Fixture::open(timings()).await;
        let timings = fixture.config.workspace_archive;
        let now = Timestamp::now().as_microseconds();
        let mut archiving = WorkspaceArchiveRow {
            computer_id: fixture.computer,
            state: WorkspaceArchiveState::Archiving,
            last_awake_at: now,
            unassigned_since: None,
            archive_generation: 1,
            multipart_upload_id: None,
            object_key: None,
            sha256: None,
            bytes: None,
            updated_at: now,
        };
        fixture.runtime.set_workspace_archive_row(archiving.clone());
        assert!(fixture.runtime.workspace_transfer_blocks_passivation());
        assert!(fixture.runtime.needs_workspace_restore(fixture.computer));
        assert_eq!(
            fixture.runtime.workspace_wake_timeout(fixture.computer),
            Some(timings.archive_timeout + timings.restore_timeout)
        );
        archiving.updated_at = now
            - i64::try_from((timings.archive_timeout + Duration::from_secs(6 * 60)).as_micros())
                .unwrap();
        fixture.runtime.set_workspace_archive_row(archiving);
        assert!(
            !fixture.runtime.workspace_transfer_blocks_passivation(),
            "a stuck archiving row stops blocking passivation after its timeout"
        );

        let mut restoring = WorkspaceArchiveRow {
            computer_id: fixture.computer,
            state: WorkspaceArchiveState::Restoring,
            last_awake_at: now,
            unassigned_since: None,
            archive_generation: 1,
            multipart_upload_id: None,
            object_key: Some(fixture.object_key(1)),
            sha256: None,
            bytes: None,
            updated_at: now,
        };
        fixture.runtime.set_workspace_archive_row(restoring.clone());
        assert!(fixture.runtime.workspace_transfer_blocks_passivation());
        assert_eq!(
            fixture.runtime.workspace_wake_timeout(fixture.computer),
            Some(timings.restore_timeout)
        );
        restoring.updated_at = now - 36 * 60 * 1_000_000;
        fixture.runtime.set_workspace_archive_row(restoring);
        assert!(!fixture.runtime.workspace_transfer_blocks_passivation());

        let archived = WorkspaceArchiveRow {
            computer_id: fixture.computer,
            state: WorkspaceArchiveState::Archived,
            last_awake_at: now,
            unassigned_since: None,
            archive_generation: 1,
            multipart_upload_id: None,
            object_key: Some(fixture.object_key(1)),
            sha256: None,
            bytes: None,
            updated_at: now,
        };
        fixture.runtime.set_workspace_archive_row(archived);
        assert!(!fixture.runtime.workspace_transfer_blocks_passivation());
        {
            let mut memory = fixture.runtime.archive_memory();
            memory.rows.clear();
            memory
                .runs
                .entry(fixture.computer)
                .or_default()
                .pending_cleanup = true;
            memory
                .runs
                .entry(fixture.computer)
                .or_default()
                .cleanup_pending_since = Some(now);
        }
        assert!(fixture.runtime.workspace_transfer_blocks_passivation());
        fixture
            .runtime
            .archive_memory()
            .runs
            .entry(fixture.computer)
            .or_default()
            .cleanup_pending_since = Some(now - 6 * 60 * 1_000_000);
        assert!(!fixture.runtime.workspace_transfer_blocks_passivation());
        fixture.close().await;
    }

    #[tokio::test]
    async fn a_tiny_archive_object_is_rejected_without_releasing_the_pvc() {
        let fixture = Fixture::open(timings()).await;
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.seed_active_due().await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        fixture
            .supervisor
            .complete_archive(fixture.computer, b"tiny")
            .await;
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Active);
        assert_eq!(row.object_key, None);
        assert_eq!(
            fixture.calls("delete"),
            0,
            "an impossibly small object never releases the PVC"
        );
        assert_eq!(fixture.calls("create"), 0);
        let stored = format!("test/{}", fixture.object_key(1));
        assert!(
            fixture.objects.len(&stored).is_some(),
            "the rejected generation's object waits in the background queue"
        );
        assert!(
            fixture
                .runtime
                .archive_memory()
                .orphan_objects
                .iter()
                .any(|entry| entry.key == fixture.object_key(1))
        );
        fixture.objects.set_delete_failure(false);
        for entry in &mut fixture.runtime.archive_memory().orphan_objects {
            entry.next_retry_at = 0;
        }
        crate::space::workers::archive::retry_orphan_deletes(&fixture.server, &fixture.runtime)
            .await;
        assert!(
            fixture.objects.len(&stored).is_none(),
            "the background retry deletes the rejected generation's object"
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn a_commit_unknown_archive_stays_archived_and_keeps_its_object_for_restore() {
        let fixture = Fixture::open(timings()).await;
        let payload = archive_payload();
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.seed_active_due().await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archiving);

        // Simulate `complete_workspace_archive` having committed the archived
        // row while returning an ambiguous error: the durable ledger is
        // archived, the mirror still says archiving.
        let key = fixture.object_key(1);
        fixture.object_in_store(1, payload);
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(row(
                fixture.computer,
                WorkspaceArchiveState::Archived,
                Some(key.clone()),
                payload,
                1,
            ))
            .await
            .unwrap();
        // The Supervisor no longer has the PVC, so the next archive advance
        // takes the Missing branch and calls fail_archive.
        fixture.supervisor.set_pvc(fixture.computer, false);
        let tick = crate::space::workers::ComputerTick {
            computer: fixture.computer,
            workspace: format!("workspaces/{}", fixture.computer),
            provisioned: false,
            running: false,
            stopped: true,
            last_work_active: None,
            reconcile_pending: false,
            held: false,
            active: false,
            interactive_active: false,
            last_start: None,
            now: std::time::Instant::now(),
            always_on: false,
            idle: std::time::Duration::from_secs(60),
            watcher_idle: std::time::Duration::from_secs(60),
            ensured: false,
            queue_active: false,
            queued_cluster: false,
            queued_since_ms: None,
            pressure_evict: false,
        };
        crate::space::workers::archive::tick(&fixture.server, &fixture.runtime, &tick)
            .await
            .expect("the archiving mirror advances");
        let stored = fixture.row().await;
        assert_eq!(
            stored.state,
            WorkspaceArchiveState::Archived,
            "a failed CAS never rolls the committed archived row back"
        );
        assert_eq!(stored.object_key, Some(key.clone()));
        assert!(
            fixture.objects.len(&format!("test/{key}")).is_some(),
            "the archived generation's object must not be deleted when the CAS is false"
        );
        assert_eq!(
            fixture.runtime.workspace_archive_state(fixture.computer),
            WorkspaceArchiveState::Archived,
            "the mirror is refreshed from the durable ledger"
        );

        // A later demand restores the archived Workspace from the retained
        // object instead of failing against missing bytes.
        fixture.runtime.wake(fixture.computer).await.unwrap();
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Restoring);
        fixture.supervisor.complete_restore(fixture.computer).await;
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Active);
        assert_eq!(
            fixture
                .supervisor
                .restored_object(fixture.computer)
                .as_deref(),
            Some(payload)
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn orphan_delete_retries_are_bounded_and_never_block_computer_ticks() {
        let fixture = Fixture::open(timings()).await;
        for generation in 0..20_u64 {
            let key = format!(
                "workspaces/{}/gen-{generation}-000000000001.tar.gz",
                Id::new()
            );
            fixture
                .objects
                .objects
                .lock()
                .unwrap()
                .insert(format!("test/{key}"), b"orphan".to_vec());
            fixture.runtime.queue_orphan_object(&key);
        }
        fixture.objects.set_delete_failure(true);
        let attempts_before = fixture.objects.delete_attempts();
        // A Computer tick advances (create/start) while orphans wait and S3
        // deletes fail: the orphan retry is not on the tick's path.
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.runtime.wake(fixture.computer).await.unwrap();
        let mut state = ManagerState::default();
        fixture.tick(&mut state).await;
        assert!(
            fixture.calls("create") + fixture.calls("start") >= 1,
            "the Computer tick is not blocked by orphan S3 deletes"
        );
        assert_eq!(
            fixture.objects.delete_attempts(),
            attempts_before,
            "a Computer tick never performs an orphan S3 delete"
        );
        assert!(fixture.server.is_live_owner(), "the fixture owns its Space");
        assert_eq!(
            fixture.runtime.archive_memory().orphan_objects.len(),
            20,
            "the queued orphans survive the Computer tick"
        );

        // First retry pass: at most 16 attempts; every failed key is backed
        // off, so immediate follow-up passes make bounded progress.
        crate::space::workers::archive::retry_orphan_deletes(&fixture.server, &fixture.runtime)
            .await;
        assert_eq!(
            fixture.objects.delete_attempts(),
            attempts_before + 16,
            "one retry pass is capped at 16"
        );
        crate::space::workers::archive::retry_orphan_deletes(&fixture.server, &fixture.runtime)
            .await;
        assert_eq!(
            fixture.objects.delete_attempts(),
            attempts_before + 20,
            "the remaining four eligible keys run next"
        );
        crate::space::workers::archive::retry_orphan_deletes(&fixture.server, &fixture.runtime)
            .await;
        assert_eq!(
            fixture.objects.delete_attempts(),
            attempts_before + 20,
            "failed keys respect their per-key backoff"
        );
        assert_eq!(fixture.runtime.archive_memory().orphan_objects.len(), 20);

        // Once S3 recovers and the keys are due, two capped passes drain the
        // queue and remove every entry.
        fixture.objects.set_delete_failure(false);
        for entry in &mut fixture.runtime.archive_memory().orphan_objects {
            entry.next_retry_at = 0;
        }
        crate::space::workers::archive::retry_orphan_deletes(&fixture.server, &fixture.runtime)
            .await;
        assert_eq!(fixture.runtime.archive_memory().orphan_objects.len(), 4);
        crate::space::workers::archive::retry_orphan_deletes(&fixture.server, &fixture.runtime)
            .await;
        assert!(
            fixture.runtime.archive_memory().orphan_objects.is_empty(),
            "the recovered retry clears the queue"
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn deleted_computer_archive_rows_are_cleaned_and_their_objects_queued() {
        let fixture = Fixture::open(timings()).await;
        let payload = archive_payload();
        let gone = Id::new();
        let gone_key = neha_blob::blobs::workspace_archive_key(gone, 1, "0000000000aa");
        fixture
            .objects
            .objects
            .lock()
            .unwrap()
            .insert(format!("test/{gone_key}"), payload.to_vec());
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(row(
                gone,
                WorkspaceArchiveState::Archived,
                Some(gone_key.clone()),
                payload,
                1,
            ))
            .await
            .unwrap();
        let live_key = fixture.object_key(1);
        fixture.object_in_store(1, payload);
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(row(
                fixture.computer,
                WorkspaceArchiveState::Archived,
                Some(live_key.clone()),
                payload,
                1,
            ))
            .await
            .unwrap();

        crate::space::workers::archive::cleanup_deleted_computer_archives(
            &fixture.server,
            &fixture.runtime,
        )
        .await;
        assert!(
            fixture
                .server
                .store
                .archives()
                .computer_workspace_archive(gone)
                .await
                .unwrap()
                .is_none(),
            "the deleted Computer's stale archive row is removed"
        );
        assert!(
            fixture
                .runtime
                .archive_memory()
                .orphan_objects
                .iter()
                .any(|entry| entry.key == gone_key),
            "its nonce object is queued as an orphan"
        );
        assert!(
            fixture
                .server
                .store
                .archives()
                .computer_workspace_archive(fixture.computer)
                .await
                .unwrap()
                .is_some(),
            "a live Computer's row is untouched"
        );
        fixture.objects.set_delete_failure(false);
        for entry in &mut fixture.runtime.archive_memory().orphan_objects {
            entry.next_retry_at = 0;
        }
        crate::space::workers::archive::retry_orphan_deletes(&fixture.server, &fixture.runtime)
            .await;
        assert!(
            fixture.objects.len(&format!("test/{gone_key}")).is_none(),
            "the background delete removes the deleted Computer's object"
        );
        assert!(
            fixture.objects.len(&format!("test/{live_key}")).is_some(),
            "the live Computer's referenced object is kept"
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn a_closed_or_non_owner_space_never_deletes_archive_objects() {
        let fixture = Fixture::open(timings()).await;
        let payload = archive_payload();
        let key = neha_blob::blobs::workspace_archive_key(Id::new(), 1, "0000000000bb");
        fixture
            .objects
            .objects
            .lock()
            .unwrap()
            .insert(format!("test/{key}"), payload.to_vec());
        fixture.runtime.queue_orphan_object(&key);
        for entry in &mut fixture.runtime.archive_memory().orphan_objects {
            entry.next_retry_at = 0;
        }
        let attempts_before = fixture.objects.delete_attempts();
        // Closing the runtime makes it non-live under the same ownership check
        // a lost lease takes; neither the sweep nor the background retry may
        // delete another owner's objects.
        fixture.server.close();
        crate::space::workers::archive::retry_orphan_deletes(&fixture.server, &fixture.runtime)
            .await;
        crate::space::workers::archive::sweep_orphans(&fixture.server, &fixture.runtime).await;
        assert_eq!(
            fixture.objects.delete_attempts(),
            attempts_before,
            "a non-live owner never issues an S3 delete"
        );
        assert!(fixture.objects.len(&format!("test/{key}")).is_some());
        assert_eq!(fixture.runtime.archive_memory().orphan_objects.len(), 1);
        fixture.task.abort();
    }

    #[tokio::test]
    async fn archive_nonce_keys_keep_old_orphans_from_deleting_a_new_generation() {
        let fixture = Fixture::open(timings()).await;
        let payload = archive_payload();
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.seed_active_due().await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        let key_a = fixture
            .row()
            .await
            .object_key
            .expect("the first archive persists its nonce key");
        assert!(key_a.contains("gen-1-000000000001"), "{key_a}");
        fixture
            .supervisor
            .complete_archive(fixture.computer, payload)
            .await;
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archived);

        // Simulate the archived reset: delete the ledger and queue the old
        // nonce object as a delayed orphan (the reset path is covered in
        // commands::computers::tests).
        fixture
            .server
            .store
            .archives()
            .delete_computer_workspace_archive(fixture.computer)
            .await
            .unwrap();
        fixture.runtime.forget_workspace_archive(fixture.computer);
        fixture.runtime.queue_orphan_object(&key_a);

        // A new archive for the same Computer starts at generation 1 again,
        // but with a fresh nonce key.
        let now = Timestamp::now().as_microseconds();
        let mut new_row = row(
            fixture.computer,
            WorkspaceArchiveState::Active,
            None,
            payload,
            0,
        );
        new_row.last_awake_at = now - 10 * DAY_MICROS;
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(new_row)
            .await
            .unwrap();
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.tick(&mut state).await;
        let row_b = fixture.row().await;
        let key_b = row_b
            .object_key
            .clone()
            .expect("the new archive persists its nonce key");
        assert_ne!(key_a, key_b, "the reused generation gets a fresh nonce");
        assert!(key_b.contains("gen-1-000000000002"), "{key_b}");

        // The old orphan delete is delayed by an S3 failure; meanwhile the
        // new archive uploads under key_b and becomes archived.
        fixture.objects.set_delete_failure(true);
        for entry in &mut fixture.runtime.archive_memory().orphan_objects {
            entry.next_retry_at = 0;
        }
        crate::space::workers::archive::retry_orphan_deletes(&fixture.server, &fixture.runtime)
            .await;
        assert!(
            fixture.objects.len(&format!("test/{key_a}")).is_some(),
            "the failed delete keeps the old orphan queued"
        );
        fixture.objects.set_delete_failure(false);
        fixture
            .supervisor
            .complete_archive(fixture.computer, payload)
            .await;
        fixture.tick(&mut state).await;
        let archived = fixture.row().await;
        assert_eq!(archived.state, WorkspaceArchiveState::Archived);
        assert_eq!(archived.object_key.as_deref(), Some(key_b.as_str()));
        assert!(fixture.objects.len(&format!("test/{key_b}")).is_some());

        // The delayed old-orphan delete removes only key_a; key_b and its
        // archived reference remain intact.
        for entry in &mut fixture.runtime.archive_memory().orphan_objects {
            entry.next_retry_at = 0;
        }
        crate::space::workers::archive::retry_orphan_deletes(&fixture.server, &fixture.runtime)
            .await;
        assert!(
            fixture.objects.len(&format!("test/{key_a}")).is_none(),
            "the old nonce object is deleted"
        );
        assert!(
            fixture.objects.len(&format!("test/{key_b}")).is_some(),
            "the reused generation's new object is never deleted by the old orphan"
        );
        assert_eq!(
            fixture.row().await.object_key.as_deref(),
            Some(key_b.as_str())
        );
        fixture.runtime.wake(fixture.computer).await.unwrap();
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Restoring);
        fixture.supervisor.complete_restore(fixture.computer).await;
        fixture.tick(&mut state).await;
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Active);
        assert_eq!(
            fixture
                .supervisor
                .restored_object(fixture.computer)
                .as_deref(),
            Some(payload)
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn an_archiving_crash_reuses_the_persisted_nonce_key() {
        let fixture = Fixture::open(timings()).await;
        let payload = archive_payload();
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.seed_active_due().await;
        let mut state = fixture.stopped_state();
        fixture.tick(&mut state).await;
        let key = fixture
            .row()
            .await
            .object_key
            .expect("begin persisted the pending key");
        assert!(key.contains("gen-1-000000000001"), "{key}");

        // Restart: forget the in-memory mirror/runs and reload the durable row.
        fixture.runtime.forget_workspace_archive(fixture.computer);
        crate::space::workers::archive::sync(&fixture.server, &fixture.runtime).await;
        let reloaded = fixture
            .runtime
            .workspace_archive_row(fixture.computer)
            .expect("the archiving row reloads");
        assert_eq!(reloaded.object_key.as_deref(), Some(key.as_str()));

        fixture
            .supervisor
            .complete_archive(fixture.computer, payload)
            .await;
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Archived);
        assert_eq!(
            row.object_key.as_deref(),
            Some(key.as_str()),
            "the recovered Job completes under the same persisted key"
        );
        fixture.close().await;
    }

    #[test]
    fn orphan_sweep_waterline_requires_an_old_known_timestamp() {
        let margin = crate::space::workers::archive::ORPHAN_SWEEP_CLOCK_MARGIN_SECONDS * 1_000_000;
        let snapshot = 2_000_000_000_000_000_i64;
        assert!(
            crate::space::workers::archive::sweep_object_is_old_enough(
                Some(snapshot - margin),
                snapshot
            ),
            "exactly at the waterline is old enough"
        );
        assert!(
            !crate::space::workers::archive::sweep_object_is_old_enough(
                Some(snapshot - margin + 1),
                snapshot
            ),
            "one microsecond newer than the waterline is skipped"
        );
        assert!(!crate::space::workers::archive::sweep_object_is_old_enough(
            Some(snapshot),
            snapshot
        ));
        assert!(
            !crate::space::workers::archive::sweep_object_is_old_enough(None, snapshot),
            "an object without a timestamp is never deleted"
        );
    }

    #[tokio::test]
    async fn orphan_sweep_skips_objects_newer_than_the_ledger_snapshot_waterline() {
        let fixture = Fixture::open(timings()).await;
        let payload = archive_payload();
        let old_id = Id::new();
        let new_id = Id::new();
        let old_key = neha_blob::blobs::workspace_archive_key(old_id, 1, "0000000000c1");
        let new_key = neha_blob::blobs::workspace_archive_key(new_id, 1, "0000000000c2");
        let referenced_key = fixture.object_key(1);
        {
            let mut objects = fixture.objects.objects.lock().unwrap();
            for key in [&old_key, &new_key, &referenced_key] {
                objects.insert(format!("test/{key}"), payload.to_vec());
            }
        }
        fixture
            .objects
            .set_last_modified(&format!("test/{old_key}"), Some("2015-10-21T07:28:00.000Z"));
        fixture
            .objects
            .set_last_modified(&format!("test/{new_key}"), Some("2035-01-01T00:00:00.000Z"));
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(row(
                fixture.computer,
                WorkspaceArchiveState::Archived,
                Some(referenced_key.clone()),
                payload,
                1,
            ))
            .await
            .unwrap();

        // Simulates failover: the old owner's ledger snapshot has no key_new
        // (its store timestamp is after the snapshot waterline), while an old
        // unreferenced key and a timestamp-less object are also present.
        crate::space::workers::archive::sweep_orphans(&fixture.server, &fixture.runtime).await;
        assert!(
            fixture.objects.len(&format!("test/{old_key}")).is_none(),
            "an old unreferenced object is swept"
        );
        assert!(
            fixture.objects.len(&format!("test/{new_key}")).is_some(),
            "a new-owner object newer than the snapshot waterline is kept"
        );
        assert!(
            fixture
                .objects
                .len(&format!("test/{referenced_key}"))
                .is_some(),
            "a referenced archived object is kept"
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn orphan_sweep_fails_closed_when_an_object_has_no_last_modified() {
        let fixture = Fixture::open(timings()).await;
        let payload = archive_payload();
        let old_key = neha_blob::blobs::workspace_archive_key(Id::new(), 1, "0000000000c4");
        let missing_key = neha_blob::blobs::workspace_archive_key(Id::new(), 1, "0000000000c5");
        {
            let mut objects = fixture.objects.objects.lock().unwrap();
            for key in [&old_key, &missing_key] {
                objects.insert(format!("test/{key}"), payload.to_vec());
            }
        }
        fixture
            .objects
            .set_last_modified(&format!("test/{old_key}"), Some("2015-10-21T07:28:00.000Z"));
        // opendal's S3 lister requires LastModified on every entry, so one
        // unparseable/missing timestamp fails the whole LIST page; the sweep
        // logs and deletes nothing that round (fail-closed).
        fixture
            .objects
            .set_last_modified(&format!("test/{missing_key}"), None);
        crate::space::workers::archive::sweep_orphans(&fixture.server, &fixture.runtime).await;
        assert!(
            fixture
                .objects
                .len(&format!("test/{missing_key}"))
                .is_some(),
            "an object without LastModified is never deleted"
        );
        assert!(
            fixture.objects.len(&format!("test/{old_key}")).is_some(),
            "a failed listing skips the whole round instead of deleting blindly"
        );
        fixture.close().await;
    }
}

mod archive_endpoint_tests {
    use neha::time::Timestamp;

    use crate::space::workers::test_support::{
        FakeS3, FakeSupervisor, archive_space, close_space, fake_supervisor, recorded_operations,
        run_manager_tick, test_archive_timings,
    };
    use crate::workers::{WorkerConfig, WorkerRuntime};
    use neha_record_sql::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};

    use super::super::{ManagerSpawn, ManagerState};

    struct Fixture {
        _directory: tempfile::TempDir,
        server: std::sync::Arc<crate::server::SpaceServer>,
        runtime: std::sync::Arc<WorkerRuntime>,
        config: WorkerConfig,
        computer: neha::id::Id,
        supervisor: FakeSupervisor,
        _s3: FakeS3,
        task: tokio::task::JoinHandle<()>,
    }

    impl Fixture {
        async fn open() -> Self {
            let (supervisor, task) = fake_supervisor().await;
            let s3 = FakeS3::start().await;
            let (directory, server, runtime, config, computer) =
                archive_space(&supervisor, s3.endpoint(), test_archive_timings()).await;
            Self {
                _directory: directory,
                server,
                runtime,
                config,
                computer,
                supervisor,
                _s3: s3,
                task,
            }
        }

        async fn close(self) {
            self.task.abort();
            close_space(&self.server).await;
        }

        fn manager(&self) -> ManagerSpawn<'_> {
            ManagerSpawn {
                server: &self.server,
                runtime: &self.runtime,
                config: &self.config,
            }
        }

        async fn tick(&self, state: &mut ManagerState) {
            let manager = self.manager();
            let mut tasks = tokio::task::JoinSet::new();
            run_manager_tick(state, &manager, &mut tasks, &self.server, self.computer).await;
        }

        async fn seed_active_due(&self) {
            let now = Timestamp::now().as_microseconds();
            self.server
                .store
                .archives()
                .upsert_workspace_archive(WorkspaceArchiveRow {
                    computer_id: self.computer,
                    state: WorkspaceArchiveState::Active,
                    last_awake_at: now - 10 * 86_400_000_000,
                    unassigned_since: None,
                    archive_generation: 0,
                    multipart_upload_id: None,
                    object_key: None,
                    sha256: None,
                    bytes: None,
                    updated_at: now,
                })
                .await
                .unwrap();
        }

        async fn row(&self) -> WorkspaceArchiveRow {
            self.server
                .store
                .archives()
                .computer_workspace_archive(self.computer)
                .await
                .unwrap()
                .unwrap()
        }

        fn calls(&self, operation: &str) -> usize {
            recorded_operations(&self.supervisor.calls, operation, self.computer)
        }
    }

    /// An older or non-Kubernetes Supervisor answers GET /archive with 404:
    /// the Computer stays active with no generation bump and no retry storm.
    #[tokio::test]
    async fn an_archive_without_a_supervisor_endpoint_is_skipped_without_churning() {
        let fixture = Fixture::open().await;
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.supervisor.set_archive_supported(false);
        fixture.seed_active_due().await;
        let mut state = ManagerState::default();
        state.provisioned.insert(fixture.computer);
        state.stopped.insert(fixture.computer);
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Active);
        assert_eq!(row.archive_generation, 0);
        assert_eq!(fixture.calls("archive"), 0);
        assert_eq!(fixture.calls("delete"), 0);
        assert_eq!(fixture.calls("archive_status"), 1);
        let now = neha::time::Timestamp::now().as_microseconds();
        assert!(
            row.archive_due_at(7)
                .is_some_and(|due| due.as_microseconds() > now),
            "an unsupported archive defers to the next idle window"
        );
        fixture.tick(&mut state).await;
        assert_eq!(
            fixture.calls("archive_status"),
            1,
            "the missing endpoint is not polled again before its deferred window"
        );
        fixture.close().await;
    }

    /// A transient POST failure keeps `archiving` and retries the same
    /// generation instead of rolling back and risking an orphan upload.
    #[tokio::test]
    async fn a_transient_archive_post_failure_defers_the_next_idle_window() {
        let fixture = Fixture::open().await;
        fixture.supervisor.set_pvc(fixture.computer, true);
        fixture.seed_active_due().await;
        fixture.supervisor.set_archive_post_unavailable_once(true);
        let mut state = ManagerState::default();
        state.provisioned.insert(fixture.computer);
        state.stopped.insert(fixture.computer);
        fixture.tick(&mut state).await;
        let row = fixture.row().await;
        assert_eq!(row.state, WorkspaceArchiveState::Active);
        assert_eq!(row.archive_generation, 1);
        assert_eq!(row.object_key, None);
        let now = neha::time::Timestamp::now().as_microseconds();
        assert!(
            row.archive_due_at(7)
                .is_some_and(|due| due.as_microseconds() > now),
            "a failed POST defers the next idle window"
        );
        assert_eq!(fixture.calls("delete"), 0);
        assert!(
            fixture
                .supervisor
                .archive_request(fixture.computer)
                .is_none(),
            "the unavailable Supervisor never recorded the Job"
        );
        fixture.supervisor.set_archive_post_unavailable_once(false);
        let archives_before = fixture.calls("archive");
        fixture.tick(&mut state).await;
        assert_eq!(
            fixture.calls("archive"),
            archives_before,
            "no archive POST runs before the deferred idle window"
        );
        let mut due_row = row;
        due_row.last_awake_at = now - 8 * 86_400_000_000;
        due_row.updated_at = now;
        fixture
            .server
            .store
            .archives()
            .upsert_workspace_archive(due_row)
            .await
            .unwrap();
        fixture.tick(&mut state).await;
        let request = fixture
            .supervisor
            .archive_request(fixture.computer)
            .expect("the next idle window posts a new generation");
        assert_eq!(request.generation, 2);
        assert!(
            request.url.contains("gen-2-"),
            "the retry uses a fresh nonce key: {}",
            request.url
        );
        assert_eq!(fixture.row().await.state, WorkspaceArchiveState::Archiving);
        assert_eq!(fixture.calls("delete"), 0);
        fixture.close().await;
    }
}

/// Runs one full manager pass through [`ManagerState::spawn_pass`] and applies
/// every Computer outcome the way the manager loop does.
async fn run_manager_pass(
    state: &mut ManagerState,
    manager: &ManagerSpawn<'_>,
    tasks: &mut tokio::task::JoinSet<ManagerTask>,
    trigger: PassTrigger,
) {
    state.spawn_pass(manager, tasks, trigger);
    while let Some(joined) = tasks.join_next_with_id().await {
        let (task, joined) = joined.expect("the manager task panicked");
        let owed = state.finish_task(task);
        assert!(owed.is_none(), "the pass unexpectedly owed a follow-up");
        if let ManagerTask::Computer(outcome) = joined {
            state.apply(manager.server, manager.config, outcome);
        }
    }
}

/// Starts one axum Supervisor stand-in and returns its base URL and task.
async fn serve_supervisor(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}"), task)
}

/// Inserts one more Hosted Computer into a manager test Space.
fn add_hosted_computer(server: &crate::server::SpaceServer) -> Id {
    let computer = Id::new();
    server.state.write().unwrap().computers.insert(
        computer,
        serde_json::from_value(json!({
            "id": computer,
            "owner": Id::new(),
            "kind": "hosted",
            "online": false,
            "workspace": format!("workspaces/{computer}"),
            "name": "Desktop",
            "sharing": "exclusive",
            "space": false,
        }))
        .unwrap(),
    );
    computer
}

/// A 202 queue answer mentions the queue and its retry window.
fn queued_reply(retry_after_ms: u64, pressure: &str, reason: &str) -> axum::response::Response {
    (
        axum::http::StatusCode::ACCEPTED,
        Json(json!({
            "status": "queued",
            "retry_after_ms": retry_after_ms,
            "pressure": pressure,
            "reason": reason,
        })),
    )
        .into_response()
}

/// A `Started` answer may carry the current pressure in its header.
fn started_reply(pressure: Option<&'static str>) -> axum::response::Response {
    let mut response = axum::http::StatusCode::NO_CONTENT.into_response();
    if let Some(pressure) = pressure {
        response.headers_mut().insert(
            "x-neha-capacity-pressure",
            axum::http::HeaderValue::from_static(pressure),
        );
    }
    response
}

/// A queued Worker renews with `start` only: no repeated ensure, no error
/// backoff or start failure, no premature archive wake, and the first queue
/// time travels with the retry.
#[tokio::test]
async fn a_queued_worker_renews_with_start_only_and_records_awake_at_started() {
    let creates = Arc::new(AtomicUsize::new(0));
    let starts = Arc::new(AtomicUsize::new(0));
    let bodies = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let create_counter = Arc::clone(&creates);
    let start_counter = Arc::clone(&starts);
    let start_bodies = Arc::clone(&bodies);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(move |Json(_body): Json<serde_json::Value>| {
                let creates = Arc::clone(&create_counter);
                async move {
                    creates.fetch_add(1, Ordering::SeqCst);
                    (
                        axum::http::StatusCode::CREATED,
                        Json(json!({"container": "fake-worker"})),
                    )
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(
                move |axum::extract::Path(computer): axum::extract::Path<String>,
                      Json(body): Json<serde_json::Value>| {
                    let starts = Arc::clone(&start_counter);
                    let start_bodies = Arc::clone(&start_bodies);
                    async move {
                        let call = starts.fetch_add(1, Ordering::SeqCst);
                        start_bodies.lock().unwrap().push(body);
                        if call == 0 {
                            // Keep the retry window comfortably in the future while
                            // asserting no premature poll; the test rewrites
                            // `next_queue_poll` directly below to advance past it.
                            queued_reply(5_000, "full", "capacity_limit")
                        } else {
                            let _ = computer;
                            started_reply(Some("normal"))
                        }
                    }
                },
            ),
        )
        .route(
            "/v1/workers/{computer}/stop",
            post(|| async { axum::http::StatusCode::NO_CONTENT }),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    // Enable the archive ledger so a premature `note_awake` on create would
    // be observable in the mirror.
    server.store.set_workspace_archive_idle_days(7);
    server.store.set_workspace_archive_enabled(true);
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    let mut tasks = tokio::task::JoinSet::new();

    let run = Id::new();
    let mut view = run_view(run, RunStatus::Running);
    view.computer = Some(computer);
    server.state.write().unwrap().runs.insert(run, view);
    let _demand = runtime.acquire_run_demand(computer, run, Id::new());
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    assert_eq!(creates.load(Ordering::SeqCst), 1);
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.phase(computer), WorkerPhase::Queued);
    assert_eq!(runtime.capacity_pressure(), CapacityPressure::Full);
    assert!(!state.running.contains(&computer));
    assert!(state.ensured.contains(&computer));
    assert!(state.error_backoff.is_empty());
    assert_eq!(runtime.start_failure(computer), None);
    assert_eq!(runtime.queue_rejected(computer), None);
    let retry_at = state
        .next_queue_poll
        .get(&computer)
        .copied()
        .expect("a queued Worker records its next poll");
    assert!(retry_at > Instant::now());
    let queued_since = *state
        .queued_since
        .get(&computer)
        .expect("the first queue time is recorded");
    assert!(
        runtime.workspace_archive_row(computer).is_none(),
        "queueing must not record the Workspace awake"
    );
    let owner = server
        .state
        .read()
        .unwrap()
        .computers
        .get(&computer)
        .unwrap()
        .owner;
    {
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["priority"], json!("interactive"));
        assert_eq!(bodies[0]["fair_key"], json!(owner.to_string()));
        assert!(bodies[0].get("queued_since_ms").is_none());
    }

    // Inside the retry window an unrelated event pass cannot poll again.
    assert!(!state.spawn_computer(
        &manager,
        &mut tasks,
        computer,
        format!("workspaces/{computer}"),
        true,
        false,
    ));
    assert_eq!(starts.load(Ordering::SeqCst), 1);

    // The Supervisor retry window elapses (advanced directly so the test
    // never waits on wall-clock time) and the queued Worker renews with
    // `start` only, never another ensure.
    state
        .next_queue_poll
        .insert(computer, Instant::now() - Duration::from_millis(1));
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        creates.load(Ordering::SeqCst),
        1,
        "a queued renewal must not ensure or create the Worker again"
    );
    assert_eq!(starts.load(Ordering::SeqCst), 2);
    assert_eq!(runtime.phase(computer), WorkerPhase::Starting);
    assert!(state.running.contains(&computer));
    assert!(state.ensured.contains(&computer));
    assert!(!state.next_queue_poll.contains_key(&computer));
    assert!(!state.queued_since.contains_key(&computer));
    assert!(state.error_backoff.is_empty());
    assert_eq!(runtime.start_failure(computer), None);
    assert_eq!(runtime.capacity_pressure(), CapacityPressure::Normal);
    assert!(
        runtime.workspace_archive_row(computer).is_some(),
        "Starting records the Workspace awake"
    );
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies[1]["queued_since_ms"], json!(queued_since));
    assert_eq!(bodies[1]["fair_key"], json!(owner.to_string()));
}

/// A full queue records the queue refusal and ends a manual Wake cleanly: the
/// hold is cleared, no start is retried on the next tick, and a new explicit
/// Wake retries at once.
#[tokio::test]
async fn capacity_exhausted_records_queue_rejected_and_retries_start() {
    let creates = Arc::new(AtomicUsize::new(0));
    let starts = Arc::new(AtomicUsize::new(0));
    let stops = Arc::new(AtomicUsize::new(0));
    let create_counter = Arc::clone(&creates);
    let start_counter = Arc::clone(&starts);
    let stop_counter = Arc::clone(&stops);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(move |Json(_body): Json<serde_json::Value>| {
                let creates = Arc::clone(&create_counter);
                async move {
                    creates.fetch_add(1, Ordering::SeqCst);
                    (
                        axum::http::StatusCode::CREATED,
                        Json(json!({"container": "fake-worker"})),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(move || {
                let starts = Arc::clone(&start_counter);
                async move {
                    if starts.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({
                                "code": "capacity_exhausted",
                                "error": "hosted compute queue is full",
                            })),
                        )
                            .into_response()
                    } else {
                        axum::http::StatusCode::NO_CONTENT.into_response()
                    }
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/stop",
            post(move || {
                let stops = Arc::clone(&stop_counter);
                async move {
                    stops.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::NO_CONTENT
                }
            }),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    let mut tasks = tokio::task::JoinSet::new();

    runtime.wake(computer).await.unwrap();
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    assert_eq!(creates.load(Ordering::SeqCst), 1);
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    assert!(!state.running.contains(&computer));
    assert!(state.error_backoff.is_empty());
    assert!(state.next_queue_poll.is_empty());
    assert!(state.queued_since.is_empty());
    assert_eq!(runtime.start_failure(computer), None);
    assert_eq!(
        runtime.hold_started(computer),
        None,
        "a full queue ends the manual Wake instead of retrying every tick"
    );
    assert!(!runtime.held(computer));
    let (message, generation) = runtime
        .queue_rejected(computer)
        .expect("a full queue is recorded for waiting binds");
    assert!(message.contains("queue is full"), "{message}");
    assert_eq!(
        runtime.queue_rejected_generation(computer),
        Some(generation)
    );

    // The next no-demand tick never repeats `start`: the failed Wake ended
    // and the ensured-but-unstarted Worker is stopped instead.
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        starts.load(Ordering::SeqCst),
        1,
        "a cleared manual Wake retried the full queue"
    );
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    assert!(
        runtime.queue_rejected(computer).is_some(),
        "the busy refusal stays until a new attempt supersedes it"
    );

    // An explicit Wake retries at once and clears the refusal.
    runtime.wake(computer).await.unwrap();
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(starts.load(Ordering::SeqCst), 2);
    assert_eq!(runtime.phase(computer), WorkerPhase::Starting);
    assert!(state.running.contains(&computer));
    assert!(state.error_backoff.is_empty());
    assert_eq!(runtime.queue_rejected(computer), None);
    assert!(runtime.held(computer));
}

/// `always_on` keeps asking after a full queue, so it backs off exponentially
/// without flipping the phase or logging a start warning on every tick.
#[tokio::test]
async fn always_on_capacity_exhausted_backs_off_without_phase_flicker() {
    let fail = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let starts = Arc::new(AtomicUsize::new(0));
    let fail_start = Arc::clone(&fail);
    let start_counter = Arc::clone(&starts);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    Json(json!({"container": "fake-worker"})),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(move || {
                let fail = Arc::clone(&fail_start);
                let starts = Arc::clone(&start_counter);
                async move {
                    starts.fetch_add(1, Ordering::SeqCst);
                    if fail.load(Ordering::SeqCst) {
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({
                                "code": "capacity_exhausted",
                                "error": "hosted compute queue is full",
                            })),
                        )
                            .into_response()
                    } else {
                        axum::http::StatusCode::NO_CONTENT.into_response()
                    }
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/stop",
            post(|| async { axum::http::StatusCode::NO_CONTENT }),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, mut config, computer) = manager_space(supervisor).await;
    config.always_on = true;
    // Keep the first backoff longer than the test so the suppressed tick is
    // deterministic without sleeping.
    let config = config.with_reconcile_interval(Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    let mut tasks = tokio::task::JoinSet::new();
    let mut link_changes = server.links.changes();

    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    assert!(state.error_backoff.contains_key(&computer));
    assert!(runtime.queue_rejected(computer).is_some());
    let backoff = state.error_backoff[&computer];
    assert_eq!(backoff.consecutive, 1);
    while link_changes.try_recv().is_ok() {}

    // The backoff suppresses the next interval tick entirely.
    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(
        starts.load(Ordering::SeqCst),
        1,
        "a backed-off always_on Worker hammered the full queue"
    );
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    assert!(
        link_changes.try_recv().is_err(),
        "the backed-off tick broadcast a phase change"
    );

    // Once the backoff elapses the next tick retries and backs off longer,
    // still without a phase transition.
    state
        .error_backoff
        .get_mut(&computer)
        .expect("the backoff entry")
        .retry_after = Instant::now() - Duration::from_millis(1);
    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(starts.load(Ordering::SeqCst), 2);
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    assert_eq!(state.error_backoff[&computer].consecutive, 2);
    assert!(
        link_changes.try_recv().is_err(),
        "a retried 503 broadcast Starting <-> Asleep"
    );

    // Explicit demand clears the backoff and the next attempt succeeds.
    fail.store(false, Ordering::SeqCst);
    state.clear_error_backoff_for(computer);
    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(starts.load(Ordering::SeqCst), 3);
    assert_eq!(runtime.phase(computer), WorkerPhase::Starting);
    assert!(state.running.contains(&computer));
    assert_eq!(runtime.queue_rejected(computer), None);
    assert!(state.error_backoff.is_empty());
}

/// A cancelled queued Worker clears its polling state and stops the Pending
/// Pod that `cluster_capacity` created, without restarting or double-stopping
/// a Worker a User's Stop already stopped.
#[tokio::test]
async fn cancelling_a_queued_cluster_worker_cleans_its_pending_pod() {
    let stops = Arc::new(AtomicUsize::new(0));
    let stop_counter = Arc::clone(&stops);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    Json(json!({"container": "fake-worker"})),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(|| async { queued_reply(5_000, "full", "cluster_capacity") }),
        )
        .route(
            "/v1/workers/{computer}/stop",
            post(move || {
                let stops = Arc::clone(&stop_counter);
                async move {
                    stops.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::NO_CONTENT
                }
            }),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    let mut tasks = tokio::task::JoinSet::new();

    runtime.wake(computer).await.unwrap();
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(runtime.phase(computer), WorkerPhase::Queued);
    assert!(state.queued_cluster.contains(&computer));
    assert!(state.next_queue_poll.contains_key(&computer));
    assert!(state.queued_since.contains_key(&computer));

    // Demand ends (the Run finished or the watch closed) while the poll
    // deadline is still in the future: the manager cleans up immediately.
    runtime.clear_hold(computer);
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    assert!(state.stopped.contains(&computer));
    assert!(!state.running.contains(&computer));
    assert!(!state.ensured.contains(&computer));
    assert!(!state.next_queue_poll.contains_key(&computer));
    assert!(!state.queued_since.contains_key(&computer));
    assert!(!state.queued_cluster.contains(&computer));
    assert!(!state.queue_pending_cleanup.contains(&computer));
    assert!(state.error_backoff.is_empty());

    // A second tick changes nothing and never restarts the cancelled Worker.
    tokio::time::sleep(Duration::from_millis(5)).await;
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
}

/// A User Stop that already stopped the Pending Pod cancels the queue without
/// a second stop or a restart from a stale poll deadline.
#[tokio::test]
async fn a_user_stop_cancels_a_queued_worker_without_restarting_it() {
    let stops = Arc::new(AtomicUsize::new(0));
    let starts = Arc::new(AtomicUsize::new(0));
    let stop_counter = Arc::clone(&stops);
    let start_counter = Arc::clone(&starts);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    Json(json!({"container": "fake-worker"})),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(move || {
                let starts = Arc::clone(&start_counter);
                async move {
                    starts.fetch_add(1, Ordering::SeqCst);
                    queued_reply(5_000, "full", "cluster_capacity")
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/stop",
            post(move || {
                let stops = Arc::clone(&stop_counter);
                async move {
                    stops.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::NO_CONTENT
                }
            }),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    let mut tasks = tokio::task::JoinSet::new();

    runtime.wake(computer).await.unwrap();
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(runtime.phase(computer), WorkerPhase::Queued);

    // The Stop command stops the Worker and clears the hold while the queued
    // retry deadline is still far away.
    runtime.stop(computer).await.unwrap();
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        starts.load(Ordering::SeqCst),
        1,
        "the stop restarted the Worker"
    );
    assert_eq!(
        stops.load(Ordering::SeqCst),
        1,
        "the cancelled queue stopped twice"
    );
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    assert!(state.stopped.contains(&computer));
    assert!(!state.running.contains(&computer));
    assert!(!state.next_queue_poll.contains_key(&computer));
    assert!(!state.queued_since.contains_key(&computer));
    assert!(!state.queued_cluster.contains(&computer));
    assert!(state.error_backoff.is_empty());
}

/// A failed cleanup stop is recorded as an error once and retried after the
/// backoff; it does not spam warnings or restart the Worker.
#[tokio::test]
async fn a_failed_queue_cleanup_stop_is_recorded_and_retried_once() {
    let stops = Arc::new(AtomicUsize::new(0));
    let stop_counter = Arc::clone(&stops);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    Json(json!({"container": "fake-worker"})),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(|| async { queued_reply(5_000, "full", "cluster_capacity") }),
        )
        .route(
            "/v1/workers/{computer}/stop",
            post(move || {
                let stops = Arc::clone(&stop_counter);
                async move {
                    if stops.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            axum::http::StatusCode::BAD_REQUEST,
                            Json(json!({"error": "the Pod is still terminating"})),
                        )
                            .into_response()
                    } else {
                        axum::http::StatusCode::NO_CONTENT.into_response()
                    }
                }
            }),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let config = config.with_reconcile_interval(Duration::from_millis(20));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    let mut tasks = tokio::task::JoinSet::new();

    runtime.wake(computer).await.unwrap();
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    runtime.clear_hold(computer);
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert!(state.error_backoff.contains_key(&computer));
    assert!(state.queue_pending_cleanup.contains(&computer));
    assert!(!state.next_queue_poll.contains_key(&computer));
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);

    tokio::time::sleep(Duration::from_millis(30)).await;
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(stops.load(Ordering::SeqCst), 2);
    assert!(!state.error_backoff.contains_key(&computer));
    assert!(!state.queue_pending_cleanup.contains(&computer));
    assert!(!state.queued_cluster.contains(&computer));
    assert!(state.stopped.contains(&computer));
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
}

/// Capacity pressure reclaims at most one hot-idle Worker per pass, choosing
/// the Computer idle the longest, and only a fresh capacity poll authorizes
/// the next eviction.
#[tokio::test]
async fn pressure_reclaims_only_the_most_idle_worker_per_pass() {
    let stops = Arc::new(Mutex::new(Vec::<Id>::new()));
    let stop_log = Arc::clone(&stops);
    let polls = Arc::new(AtomicUsize::new(0));
    let poll_counter = Arc::clone(&polls);
    let app = Router::new()
        .route(
            "/v1/workers/{computer}/stop",
            post(
                move |axum::extract::Path(computer): axum::extract::Path<String>| {
                    let stops = Arc::clone(&stop_log);
                    async move {
                        stops
                            .lock()
                            .unwrap()
                            .push(computer.parse::<Id>().expect("a Computer id"));
                        axum::http::StatusCode::NO_CONTENT
                    }
                },
            ),
        )
        .route(
            "/v1/capacity",
            get(move || {
                let polls = Arc::clone(&poll_counter);
                async move {
                    polls.fetch_add(1, Ordering::SeqCst);
                    Json(json!({
                        "active": 2,
                        "limit": 2,
                        "queued": 1,
                        "pressure": "full",
                    }))
                }
            }),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, first) = manager_space(supervisor).await;
    let second = add_hosted_computer(&server);
    let config = config.with_idle(Duration::from_secs(600), Duration::from_secs(60));
    runtime.set_capacity_pressure(CapacityPressure::Full);
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    let now = Instant::now();
    for (computer, idle_secs) in [(first, 600), (second, 300)] {
        state.provisioned.insert(computer);
        state.running.insert(computer);
        state
            .last_work_active
            .insert(computer, Some(now - Duration::from_secs(idle_secs)));
        let (frames, _outgoing) = tokio::sync::mpsc::channel(1);
        let _link = server.links.connect(
            computer,
            frames,
            crate::computer_link::AccessCapabilities::SUPPORTED,
        );
        runtime.set_phase(computer, WorkerPhase::Awake);
    }
    let mut tasks = tokio::task::JoinSet::new();

    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(*stops.lock().unwrap(), vec![first]);
    assert!(!state.running.contains(&first));
    assert!(state.stopped.contains(&first));
    assert!(state.running.contains(&second));
    assert!(!state.stopped.contains(&second));

    // The same capacity reading cannot reclaim a second Worker: without a
    // fresh poll the next interval pass has no permit.
    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(*stops.lock().unwrap(), vec![first]);
    assert!(state.running.contains(&second));

    // A new capacity poll that still reads full authorizes one more eviction.
    poll_pressure_if_due(&server, &runtime, &config, &mut state).await;
    assert_eq!(polls.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.capacity_pressure(), CapacityPressure::Full);
    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(*stops.lock().unwrap(), vec![first, second]);
    assert!(!state.running.contains(&second));
    assert!(state.stopped.contains(&second));
}

/// Pressure never reclaims a Worker with an active Run, a background process,
/// or a watched screen, even when it has been idle the longest.
#[tokio::test]
async fn pressure_never_reclaims_active_work_or_a_watched_screen() {
    let stops = Arc::new(AtomicUsize::new(0));
    let stop_counter = Arc::clone(&stops);
    let app = Router::new().route(
        "/v1/workers/{computer}/stop",
        post(move || {
            let stops = Arc::clone(&stop_counter);
            async move {
                stops.fetch_add(1, Ordering::SeqCst);
                axum::http::StatusCode::NO_CONTENT
            }
        }),
    );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, _first) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(3600), Duration::from_secs(60));
    runtime.set_capacity_pressure(CapacityPressure::Full);

    let run_computer = add_hosted_computer(&server);
    let run = Id::new();
    server
        .state
        .write()
        .unwrap()
        .runs
        .insert(run, run_view(run, RunStatus::Running));
    let _run_guard = runtime.acquire_run_demand(run_computer, run, Id::new());

    let process_computer = add_hosted_computer(&server);
    assert!(server.process_sessions().opened_background(
        process_computer,
        Id::new(),
        "owner-key",
        "session",
        None,
    ));

    let screen_computer = add_hosted_computer(&server);
    let _viewer = server.screens.open(screen_computer, Id::new(), Id::new());
    // A manual hold under full pressure is only shortened when no screen
    // viewer or active work protects it.
    let hold_started = Instant::now();
    runtime.set_hold_for_test(
        screen_computer,
        hold_started,
        hold_started + Duration::from_secs(600),
    );

    let idle_computer = add_hosted_computer(&server);
    let (frames, _out_run) = tokio::sync::mpsc::channel(1);
    let _link_run = server.links.connect(
        run_computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let (frames, _out_process) = tokio::sync::mpsc::channel(1);
    let _link_process = server.links.connect(
        process_computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let (frames, _out_screen) = tokio::sync::mpsc::channel(1);
    let _link_screen = server.links.connect(
        screen_computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let (frames, _out_idle) = tokio::sync::mpsc::channel(1);
    let _link_idle = server.links.connect(
        idle_computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    let now = Instant::now();
    for (computer, idle_secs) in [
        (run_computer, 3_000),
        (process_computer, 2_500),
        (screen_computer, 2_000),
        (idle_computer, 300),
    ] {
        state.provisioned.insert(computer);
        state.running.insert(computer);
        state
            .last_work_active
            .insert(computer, Some(now - Duration::from_secs(idle_secs)));
        state.last_start.insert(computer, Instant::now());
        runtime.set_phase(computer, WorkerPhase::Awake);
    }
    let mut tasks = tokio::task::JoinSet::new();

    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert!(!state.running.contains(&idle_computer));
    for protected in [run_computer, process_computer, screen_computer] {
        assert!(
            state.running.contains(&protected),
            "pressure reclaimed an active Computer {protected}"
        );
    }
    assert_eq!(
        runtime.hold_started(screen_computer),
        Some(hold_started),
        "pressure shortened a hold that a watched screen protects"
    );
}

/// `always_on` keeps its Desktop awake under full pressure.
#[tokio::test]
async fn always_on_workers_are_never_reclaimed_by_pressure() {
    let stops = Arc::new(AtomicUsize::new(0));
    let stop_counter = Arc::clone(&stops);
    let app = Router::new().route(
        "/v1/workers/{computer}/stop",
        post(move || {
            let stops = Arc::clone(&stop_counter);
            async move {
                stops.fetch_add(1, Ordering::SeqCst);
                axum::http::StatusCode::NO_CONTENT
            }
        }),
    );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, mut config, computer) = manager_space(supervisor).await;
    config.always_on = true;
    runtime.set_capacity_pressure(CapacityPressure::Full);
    let (frames, _outgoing) = tokio::sync::mpsc::channel(1);
    let _link = server.links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);
    state
        .last_work_active
        .insert(computer, Some(Instant::now() - Duration::from_secs(3_600)));
    let mut tasks = tokio::task::JoinSet::new();

    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(stops.load(Ordering::SeqCst), 0);
    assert!(state.running.contains(&computer));
    assert_eq!(runtime.phase(computer), WorkerPhase::Awake);
}

/// High pressure keeps a fresh manual hold alive and releases one older than
/// a minute once nothing else protects the Desktop.
#[tokio::test]
async fn high_pressure_keeps_a_fresh_wake_hold_and_releases_an_old_one() {
    let stops = Arc::new(AtomicUsize::new(0));
    let stop_counter = Arc::clone(&stops);
    let app = Router::new().route(
        "/v1/workers/{computer}/stop",
        post(move || {
            let stops = Arc::clone(&stop_counter);
            async move {
                stops.fetch_add(1, Ordering::SeqCst);
                axum::http::StatusCode::NO_CONTENT
            }
        }),
    );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(3600), Duration::from_secs(60));
    let (frames, _outgoing) = tokio::sync::mpsc::channel(1);
    let _link = server.links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);
    runtime.set_phase(computer, WorkerPhase::Awake);
    let mut tasks = tokio::task::JoinSet::new();

    runtime.set_capacity_pressure(CapacityPressure::High);
    let started = Instant::now() - Duration::from_secs(10);
    runtime.set_hold_for_test(computer, started, started + Duration::from_secs(600));
    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(stops.load(Ordering::SeqCst), 0);
    assert_eq!(runtime.hold_started(computer), Some(started));
    assert!(state.running.contains(&computer));
    assert_eq!(runtime.phase(computer), WorkerPhase::Awake);

    let old_started = Instant::now() - Duration::from_secs(120);
    runtime.set_hold_for_test(
        computer,
        old_started,
        old_started + Duration::from_secs(600),
    );
    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.hold_started(computer), None);
    assert!(!state.running.contains(&computer));
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
}

/// Full pressure releases a manual hold immediately when no interactive work
/// or screen viewer protects it.
#[tokio::test]
async fn full_pressure_releases_a_wake_hold_immediately() {
    let stops = Arc::new(AtomicUsize::new(0));
    let stop_counter = Arc::clone(&stops);
    let app = Router::new().route(
        "/v1/workers/{computer}/stop",
        post(move || {
            let stops = Arc::clone(&stop_counter);
            async move {
                stops.fetch_add(1, Ordering::SeqCst);
                axum::http::StatusCode::NO_CONTENT
            }
        }),
    );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(3600), Duration::from_secs(60));
    let (frames, _outgoing) = tokio::sync::mpsc::channel(1);
    let _link = server.links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    runtime.set_phase(computer, WorkerPhase::Awake);
    runtime.set_capacity_pressure(CapacityPressure::Full);
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    state.provisioned.insert(computer);
    state.running.insert(computer);
    let started = Instant::now();
    runtime.set_hold_for_test(computer, started, started + Duration::from_secs(600));
    let mut tasks = tokio::task::JoinSet::new();

    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.hold_started(computer), None);
    assert!(!state.running.contains(&computer));
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
}

/// Only a chosen online idle Worker can have its manual hold shortened by
/// pressure: an offline, starting, queued, or image-pulling Computer keeps
/// its wake.
#[tokio::test]
async fn pressure_shortens_a_hold_only_on_the_chosen_online_idle_worker() {
    let stops = Arc::new(Mutex::new(Vec::<Id>::new()));
    let stop_log = Arc::clone(&stops);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    Json(json!({"container": "fake-worker"})),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(|| async { axum::http::StatusCode::NO_CONTENT }),
        )
        .route(
            "/v1/workers/{computer}/stop",
            post(
                move |axum::extract::Path(computer): axum::extract::Path<String>| {
                    let stops = Arc::clone(&stop_log);
                    async move {
                        stops
                            .lock()
                            .unwrap()
                            .push(computer.parse::<Id>().expect("a Computer id"));
                        axum::http::StatusCode::NO_CONTENT
                    }
                },
            ),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, offline) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(3600), Duration::from_secs(60));
    let starting = add_hosted_computer(&server);
    let queued = add_hosted_computer(&server);
    let pulling = add_hosted_computer(&server);
    let awake = add_hosted_computer(&server);
    let (frames, _out_starting) = tokio::sync::mpsc::channel(1);
    let _link_starting = server.links.connect(
        starting,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let (frames, _out_queued) = tokio::sync::mpsc::channel(1);
    let _link_queued = server.links.connect(
        queued,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let (frames, _out_pulling) = tokio::sync::mpsc::channel(1);
    let _link_pulling = server.links.connect(
        pulling,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let (frames, _out_awake) = tokio::sync::mpsc::channel(1);
    let _link_awake = server.links.connect(
        awake,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    runtime.set_capacity_pressure(CapacityPressure::Full);
    runtime.set_phase(starting, WorkerPhase::Starting);
    runtime.set_phase(queued, WorkerPhase::Queued);
    runtime.set_phase(pulling, WorkerPhase::Awake);
    runtime.set_pulling_for_test(pulling, true);
    runtime.set_phase(awake, WorkerPhase::Awake);
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    let now = Instant::now();
    // The offline Computer is the longest idle, so the old "choose the most
    // idle Computer" rule would have spent the permit on it first.
    for (computer, idle_secs) in [
        (offline, 4_000),
        (starting, 3_000),
        (queued, 2_000),
        (pulling, 1_000),
        (awake, 300),
    ] {
        state.provisioned.insert(computer);
        state.running.insert(computer);
        state
            .last_work_active
            .insert(computer, Some(now - Duration::from_secs(idle_secs)));
        state.last_start.insert(computer, Instant::now());
        let started = Instant::now();
        runtime.set_hold_for_test(computer, started, started + Duration::from_secs(600));
    }
    let mut tasks = tokio::task::JoinSet::new();

    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(*stops.lock().unwrap(), vec![awake]);
    assert_eq!(runtime.hold_started(awake), None);
    for kept in [offline, starting, queued, pulling] {
        assert!(
            runtime.hold_started(kept).is_some(),
            "pressure shortened the hold of a non-hot-idle Computer {kept}"
        );
    }
}

/// The capacity poll reads only while this Space has an idle online Hosted
/// Worker, accepts an older Supervisor's missing route as normal pressure, and
/// keeps the last pressure when the read fails.
#[tokio::test]
async fn capacity_poll_uses_snapshots_and_treats_a_missing_route_as_normal() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mode = Arc::new(std::sync::atomic::AtomicU8::new(0));
    let call_counter = Arc::clone(&calls);
    let mode_for_route = Arc::clone(&mode);
    let app = Router::new().route(
        "/v1/capacity",
        get(move || {
            let calls = Arc::clone(&call_counter);
            let mode = mode_for_route.load(Ordering::SeqCst);
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                match mode {
                    1 => axum::http::StatusCode::NOT_FOUND.into_response(),
                    2 => (
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({"error": "capacity unavailable"})),
                    )
                        .into_response(),
                    _ => Json(json!({
                        "active": 2,
                        "limit": 2,
                        "queued": 0,
                        "pressure": "full",
                    }))
                    .into_response(),
                }
            }
        }),
    );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let manager_config = config.clone();
    let mut state = ManagerState::default();

    // No online Hosted Worker: the poll is skipped.
    poll_pressure_if_due(&server, &runtime, &manager_config, &mut state).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(runtime.capacity_pressure(), CapacityPressure::Normal);

    // An idle online Worker makes the poll due; a snapshot sets the pressure.
    let (frames, _outgoing) = tokio::sync::mpsc::channel(1);
    let _link = server.links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    poll_pressure_if_due(&server, &runtime, &manager_config, &mut state).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.capacity_pressure(), CapacityPressure::Full);

    // An older Supervisor without the route reads as normal pressure.
    mode.store(1, Ordering::SeqCst);
    poll_pressure_if_due(&server, &runtime, &manager_config, &mut state).await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(runtime.capacity_pressure(), CapacityPressure::Normal);

    // A failed read keeps the previous pressure instead of flapping to normal.
    runtime.set_capacity_pressure(CapacityPressure::High);
    mode.store(2, Ordering::SeqCst);
    poll_pressure_if_due(&server, &runtime, &manager_config, &mut state).await;
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(runtime.capacity_pressure(), CapacityPressure::High);

    // An active online Worker is not idle, so no poll is made for it.
    mode.store(0, Ordering::SeqCst);
    let run = Id::new();
    server
        .state
        .write()
        .unwrap()
        .runs
        .insert(run, run_view(run, RunStatus::Running));
    let guard = runtime.acquire_run_demand(computer, run, Id::new());
    poll_pressure_if_due(&server, &runtime, &manager_config, &mut state).await;
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    drop(guard);

    // `always_on` deployments do not poll at all.
    let mut always_on = manager_config.clone();
    always_on.always_on = true;
    poll_pressure_if_due(&server, &runtime, &always_on, &mut state).await;
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    close_space(&server).await;
}

/// An `always_on` start carries unattended priority and the owner's fairness
/// key; only an interactive hold or viewer makes a start interactive.
#[tokio::test]
async fn an_always_on_start_uses_unattended_priority() {
    let bodies = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let start_bodies = Arc::clone(&bodies);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    Json(json!({"container": "fake-worker"})),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(move |Json(body): Json<serde_json::Value>| {
                let bodies = Arc::clone(&start_bodies);
                async move {
                    bodies.lock().unwrap().push(body);
                    axum::http::StatusCode::NO_CONTENT
                }
            }),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let mut config = config;
    config.always_on = true;
    let owner = server
        .state
        .read()
        .unwrap()
        .computers
        .get(&computer)
        .unwrap()
        .owner;
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    let mut tasks = tokio::task::JoinSet::new();
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["priority"], json!("unattended"));
    assert_eq!(bodies[0]["fair_key"], json!(owner.to_string()));
    assert_eq!(runtime.phase(computer), WorkerPhase::Starting);
    assert!(state.running.contains(&computer));
}

/// Stopping one idle Worker under full pressure must not cascade to the rest:
/// a link-change event pass never evicts, and only a fresh capacity poll made
/// after the previous eviction authorizes the next one.
#[tokio::test]
async fn pressure_eviction_never_cascades_on_link_changes() {
    let stops = Arc::new(Mutex::new(Vec::<Id>::new()));
    let stop_log = Arc::clone(&stops);
    let app = Router::new()
        .route(
            "/v1/workers/{computer}/stop",
            post(
                move |axum::extract::Path(computer): axum::extract::Path<String>| {
                    let stops = Arc::clone(&stop_log);
                    async move {
                        stops
                            .lock()
                            .unwrap()
                            .push(computer.parse::<Id>().expect("a Computer id"));
                        axum::http::StatusCode::NO_CONTENT
                    }
                },
            ),
        )
        .route(
            "/v1/capacity",
            get(|| async {
                Json(json!({
                    "active": 5,
                    "limit": 5,
                    "queued": 1,
                    "pressure": "full",
                }))
            }),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, first) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(3600), Duration::from_secs(60));
    runtime.set_capacity_pressure(CapacityPressure::Full);
    let mut computers = vec![first];
    for _ in 0..4 {
        computers.push(add_hosted_computer(&server));
    }
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    let now = Instant::now();
    let mut _links = Vec::new();
    for (index, computer) in computers.iter().enumerate() {
        state.provisioned.insert(*computer);
        state.running.insert(*computer);
        state.last_work_active.insert(
            *computer,
            Some(now - Duration::from_secs(1_200 - index as u64 * 100)),
        );
        let (frames, outgoing) = tokio::sync::mpsc::channel(1);
        let link = server.links.connect(
            *computer,
            frames,
            crate::computer_link::AccessCapabilities::SUPPORTED,
        );
        _links.push((link, outgoing));
        runtime.set_phase(*computer, WorkerPhase::Awake);
    }
    let mut tasks = tokio::task::JoinSet::new();

    // A demand or link-change event pass never carries a pressure permit,
    // even before any eviction has happened.
    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Event).await;
    assert!(
        stops.lock().unwrap().is_empty(),
        "an event pass reclaimed a Worker under pressure"
    );

    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(*stops.lock().unwrap(), vec![computers[0]]);

    // The stop's own link change triggers an event pass; it must not stop a
    // second Worker.
    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Event).await;
    assert_eq!(*stops.lock().unwrap(), vec![computers[0]]);

    // A second reconcile pass without a fresh capacity poll also waits.
    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(*stops.lock().unwrap(), vec![computers[0]]);

    // A fresh poll still reading full allows the next single eviction.
    poll_pressure_if_due(&server, &runtime, &config, &mut state).await;
    assert_eq!(runtime.capacity_pressure(), CapacityPressure::Full);
    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Interval).await;
    assert_eq!(*stops.lock().unwrap(), vec![computers[0], computers[1]]);
    for kept in &computers[2..] {
        assert!(state.running.contains(kept));
    }
}

/// A manual Wake under full pressure stays queued across many polls instead of
/// cancelling itself when `FULL_WAKE_HOLD` is zero, then starts once a slot
/// opens.
#[tokio::test]
async fn a_manual_wake_under_full_pressure_stays_queued_until_a_slot_opens() {
    let creates = Arc::new(AtomicUsize::new(0));
    let starts = Arc::new(AtomicUsize::new(0));
    let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let create_counter = Arc::clone(&creates);
    let start_counter = Arc::clone(&starts);
    let released_start = Arc::clone(&released);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(move |Json(_body): Json<serde_json::Value>| {
                let creates = Arc::clone(&create_counter);
                async move {
                    creates.fetch_add(1, Ordering::SeqCst);
                    (
                        axum::http::StatusCode::CREATED,
                        Json(json!({"container": "fake-worker"})),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(move || {
                let starts = Arc::clone(&start_counter);
                let released = Arc::clone(&released_start);
                async move {
                    starts.fetch_add(1, Ordering::SeqCst);
                    if released.load(Ordering::SeqCst) {
                        started_reply(None)
                    } else {
                        queued_reply(100, "full", "capacity_limit")
                    }
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/stop",
            post(|| async { axum::http::StatusCode::NO_CONTENT }),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    let mut tasks = tokio::task::JoinSet::new();

    runtime.wake(computer).await.unwrap();
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(creates.load(Ordering::SeqCst), 1);
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.phase(computer), WorkerPhase::Queued);
    assert_eq!(runtime.capacity_pressure(), CapacityPressure::Full);
    let hold_started = runtime
        .hold_started(computer)
        .expect("the manual Wake's hold is still live");
    assert!(state.next_queue_poll.contains_key(&computer));

    // Several scheduled polls under full pressure keep the queue and the hold.
    for round in 0..3 {
        state
            .next_queue_poll
            .insert(computer, Instant::now() - Duration::from_millis(1));
        run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
        assert_eq!(
            runtime.phase(computer),
            WorkerPhase::Queued,
            "poll {round} cancelled the queued manual Wake"
        );
        assert_eq!(
            runtime.hold_started(computer),
            Some(hold_started),
            "poll {round} deleted the manual hold before the Worker was online"
        );
        assert_eq!(starts.load(Ordering::SeqCst), 2 + round);
        assert_eq!(creates.load(Ordering::SeqCst), 1);
    }

    // The slot opens: the queued Worker starts with the same hold intact.
    released.store(true, Ordering::SeqCst);
    state
        .next_queue_poll
        .insert(computer, Instant::now() - Duration::from_millis(1));
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(starts.load(Ordering::SeqCst), 5);
    assert_eq!(creates.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.phase(computer), WorkerPhase::Starting);
    assert!(state.running.contains(&computer));
    assert_eq!(runtime.hold_started(computer), Some(hold_started));
    assert!(!state.next_queue_poll.contains_key(&computer));
    assert_eq!(runtime.queue_rejected(computer), None);
}

/// A stale `Full` reading neither cancels a new manual Wake nor survives once
/// no online idle, queued, or active Computer remains.
#[tokio::test]
async fn a_stale_full_pressure_does_not_cancel_a_new_wake_and_resets() {
    let starts = Arc::new(AtomicUsize::new(0));
    let stops = Arc::new(AtomicUsize::new(0));
    let capacity_calls = Arc::new(AtomicUsize::new(0));
    let start_counter = Arc::clone(&starts);
    let stop_counter = Arc::clone(&stops);
    let poll_counter = Arc::clone(&capacity_calls);
    let app = Router::new()
        .route(
            "/v1/workers/{computer}/start",
            post(move || {
                let starts = Arc::clone(&start_counter);
                async move {
                    starts.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::NO_CONTENT
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/stop",
            post(move || {
                let stops = Arc::clone(&stop_counter);
                async move {
                    stops.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::NO_CONTENT
                }
            }),
        )
        .route(
            "/v1/capacity",
            get(move || {
                let polls = Arc::clone(&poll_counter);
                async move {
                    polls.fetch_add(1, Ordering::SeqCst);
                    Json(json!({
                        "active": 2,
                        "limit": 2,
                        "queued": 1,
                        "pressure": "full",
                    }))
                }
            }),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(3600), Duration::from_secs(60));
    runtime.set_capacity_pressure(CapacityPressure::Full);
    let mut state = ManagerState::default();

    // A queued Computer still belongs to a real pressure reading.
    runtime.set_phase(computer, WorkerPhase::Queued);
    poll_pressure_if_due(&server, &runtime, &config, &mut state).await;
    assert_eq!(runtime.capacity_pressure(), CapacityPressure::Full);
    assert_eq!(capacity_calls.load(Ordering::SeqCst), 0);

    // With nothing online idle, queued, or active, the stale reading resets
    // without needing a Supervisor call.
    runtime.set_phase(computer, WorkerPhase::Asleep);
    poll_pressure_if_due(&server, &runtime, &config, &mut state).await;
    assert_eq!(runtime.capacity_pressure(), CapacityPressure::Normal);
    assert_eq!(capacity_calls.load(Ordering::SeqCst), 0);

    // A new manual Wake under a stale Full still sends its start request and
    // keeps the hold: the pressure pass no longer spends a permit on an
    // offline Computer.
    runtime.set_capacity_pressure(CapacityPressure::Full);
    state.provisioned.insert(computer);
    state.running.insert(computer);
    state
        .last_work_active
        .insert(computer, Some(Instant::now() - Duration::from_secs(3600)));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    runtime.wake(computer).await.unwrap();
    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Event).await;
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(stops.load(Ordering::SeqCst), 0);
    assert!(runtime.hold_started(computer).is_some());
    assert_eq!(runtime.phase(computer), WorkerPhase::Starting);
    assert!(state.running.contains(&computer));

    poll_pressure_if_due(&server, &runtime, &config, &mut state).await;
    assert_eq!(
        runtime.capacity_pressure(),
        CapacityPressure::Normal,
        "the stale pressure survived with no Worker to release"
    );
    assert_eq!(capacity_calls.load(Ordering::SeqCst), 0);
}

/// A P1 queued Worker whose live demand rises to P0 upgrades at once, bypassing
/// the Supervisor retry window, and `wake()` keeps its `Queued` phase.
#[tokio::test]
async fn a_queued_unattended_worker_upgrades_to_interactive_without_waiting() {
    let creates = Arc::new(AtomicUsize::new(0));
    let starts = Arc::new(AtomicUsize::new(0));
    let bodies = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let create_counter = Arc::clone(&creates);
    let start_counter = Arc::clone(&starts);
    let start_bodies = Arc::clone(&bodies);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(move |Json(_body): Json<serde_json::Value>| {
                let creates = Arc::clone(&create_counter);
                async move {
                    creates.fetch_add(1, Ordering::SeqCst);
                    (
                        axum::http::StatusCode::CREATED,
                        Json(json!({"container": "fake-worker"})),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(move |Json(body): Json<serde_json::Value>| {
                let starts = Arc::clone(&start_counter);
                let bodies = Arc::clone(&start_bodies);
                async move {
                    let call = starts.fetch_add(1, Ordering::SeqCst);
                    bodies.lock().unwrap().push(body);
                    if call == 0 {
                        queued_reply(30_000, "full", "capacity_limit")
                    } else {
                        started_reply(None)
                    }
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/stop",
            post(|| async { axum::http::StatusCode::NO_CONTENT }),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, mut config, computer) = manager_space(supervisor).await;
    config.always_on = true;
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    let mut tasks = tokio::task::JoinSet::new();

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(creates.load(Ordering::SeqCst), 1);
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.phase(computer), WorkerPhase::Queued);
    assert_eq!(
        state.last_queued_priority.get(&computer),
        Some(&StartPriority::Unattended)
    );
    assert!(state.next_queue_poll.contains_key(&computer));
    {
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies[0]["priority"], json!("unattended"));
    }

    // A P0 request (a manual Wake) arrives while the retry window is still far
    // in the future. `wake()` must not overwrite the Queued phase.
    runtime.wake(computer).await.unwrap();
    assert_eq!(runtime.phase(computer), WorkerPhase::Queued);

    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Event).await;
    assert_eq!(
        starts.load(Ordering::SeqCst),
        2,
        "the P1 -> P0 upgrade waited for the queued retry window"
    );
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies[1]["priority"], json!("interactive"));
    assert_eq!(creates.load(Ordering::SeqCst), 1);
    assert!(state.running.contains(&computer));
    assert!(!state.next_queue_poll.contains_key(&computer));
    assert!(!state.last_queued_priority.contains_key(&computer));
    assert_eq!(runtime.phase(computer), WorkerPhase::Starting);
}

/// A billing drain stops the Pending Pod a `cluster_capacity` queue created,
/// clearing the queue bookkeeping with the stop.
#[tokio::test]
async fn a_draining_cluster_queue_stops_its_pending_pod() {
    let stops = Arc::new(AtomicUsize::new(0));
    let stop_counter = Arc::clone(&stops);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    Json(json!({"container": "fake-worker"})),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(|| async { queued_reply(5_000, "full", "cluster_capacity") }),
        )
        .route(
            "/v1/workers/{computer}/stop",
            post(move || {
                let stops = Arc::clone(&stop_counter);
                async move {
                    stops.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::NO_CONTENT
                }
            }),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    let mut tasks = tokio::task::JoinSet::new();

    runtime.wake(computer).await.unwrap();
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(runtime.phase(computer), WorkerPhase::Queued);
    assert!(state.queued_cluster.contains(&computer));
    assert!(state.next_queue_poll.contains_key(&computer));

    runtime.mark_draining(
        computer,
        "the Deployment Hosted Compute credit is exhausted",
    );
    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Event).await;

    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    assert!(state.stopped.contains(&computer));
    assert!(!state.running.contains(&computer));
    assert!(!state.ensured.contains(&computer));
    assert!(!state.next_queue_poll.contains_key(&computer));
    assert!(!state.last_queued_priority.contains_key(&computer));
    assert!(!state.queued_since.contains_key(&computer));
    assert!(!state.queued_cluster.contains(&computer));
    assert!(!state.queue_pending_cleanup.contains(&computer));
    assert!(!runtime.is_draining(computer));
}

/// A pure Docker capacity queue has no Pending Pod: a billing drain clears the
/// queue without issuing a stop.
#[tokio::test]
async fn a_draining_docker_queue_does_not_stop_a_worker() {
    let stops = Arc::new(AtomicUsize::new(0));
    let stop_counter = Arc::clone(&stops);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    Json(json!({"container": "fake-worker"})),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(|| async { queued_reply(5_000, "full", "capacity_limit") }),
        )
        .route(
            "/v1/workers/{computer}/stop",
            post(move || {
                let stops = Arc::clone(&stop_counter);
                async move {
                    stops.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::NO_CONTENT
                }
            }),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut state = ManagerState::default();
    let mut tasks = tokio::task::JoinSet::new();

    runtime.wake(computer).await.unwrap();
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(runtime.phase(computer), WorkerPhase::Queued);
    assert!(!state.queued_cluster.contains(&computer));

    runtime.mark_draining(
        computer,
        "the Deployment Hosted Compute credit is exhausted",
    );
    run_manager_pass(&mut state, &manager, &mut tasks, PassTrigger::Event).await;

    assert_eq!(stops.load(Ordering::SeqCst), 0);
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    assert!(!state.running.contains(&computer));
    assert!(!state.next_queue_poll.contains_key(&computer));
    assert!(!state.last_queued_priority.contains_key(&computer));
    assert!(!runtime.is_draining(computer));
}

/// Pressure never widens a configured idle window, even with grace jitter.
#[test]
fn pressured_idle_windows_never_widen_a_short_configuration() {
    let grace = Duration::from_secs(3);
    assert_eq!(
        pressured_idle_windows(
            Duration::from_secs(3600),
            Duration::from_secs(60),
            CapacityPressure::Full,
            grace,
        ),
        (Duration::from_secs(18), grace)
    );
    assert_eq!(
        pressured_idle_windows(
            Duration::from_secs(3600),
            Duration::from_secs(60),
            CapacityPressure::High,
            grace,
        ),
        (Duration::from_secs(63), grace)
    );
    assert_eq!(
        pressured_idle_windows(
            Duration::from_secs(5),
            Duration::from_secs(2),
            CapacityPressure::Full,
            grace,
        ),
        (Duration::from_secs(5), Duration::from_secs(2)),
        "grace widened a short configured window"
    );
    assert_eq!(
        pressured_idle_windows(
            Duration::from_secs(30),
            Duration::from_secs(10),
            CapacityPressure::Normal,
            grace,
        ),
        (Duration::from_secs(30), Duration::from_secs(10))
    );
}

/// Jitter and pressure-poll cadence are explicit `WorkerConfig` policies rather
/// than compile-time `cfg(test)` splits: production configs enable both, while
/// `WorkerConfig::for_test` disables them and lets tests opt back in.
#[tokio::test]
async fn worker_config_controls_jitter_and_pressure_poll_interval() {
    let production = crate::workers::WorkerConfig::from_supervisor_url_lookup(
        "http://127.0.0.1:9999".to_owned(),
        |_| None,
    )
    .expect("production config");
    assert_eq!(production.pressure_poll_interval, Duration::from_secs(4));
    assert!(production.jitter_enabled);

    let (supervisor, _calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, _runtime, test_config, _computer) = manager_space(supervisor).await;
    assert_eq!(test_config.pressure_poll_interval, Duration::ZERO);
    assert!(!test_config.jitter_enabled);
    assert_eq!(deterministic_jitter(false, "space-a", 1000), Duration::ZERO);
    assert_eq!(
        pressure_poll_interval(&server, &test_config),
        Duration::ZERO
    );

    let jitter_a = deterministic_jitter(true, "space-a", 1000);
    assert_eq!(jitter_a, deterministic_jitter(true, "space-a", 1000));
    assert!(jitter_a <= Duration::from_millis(1000));
    assert!(
        ["space-a", "space-b", "space-c"]
            .into_iter()
            .any(|seed| deterministic_jitter(true, seed, 1000) > Duration::ZERO),
        "enabled jitter spreads seeds instead of collapsing to zero"
    );

    let custom = test_config
        .with_pressure_poll_interval(Duration::from_secs(4))
        .with_jitter_enabled(true);
    let interval = pressure_poll_interval(&server, &custom);
    assert!(interval >= Duration::from_secs(4));
    assert!(interval <= Duration::from_secs(5));

    close_space(&server).await;
    supervisor_task.abort();
}

/// Only live interactive demand (an interactive Run, a background process, a
/// watched or held screen) or a manual hold makes a start interactive; a
/// Watcher-kind Automation run keeps unattended priority.
#[tokio::test]
async fn start_priority_is_interactive_only_for_interactive_demand_or_holds() {
    let (supervisor, _calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, _config, computer) = manager_space(supervisor).await;
    assert_eq!(
        effective_start_priority(&server, &runtime, computer),
        StartPriority::Unattended
    );

    let watcher_run = Id::new();
    let mut watcher = run_view(watcher_run, RunStatus::Running);
    watcher.origin = neha::record::RunOrigin::Automation;
    server
        .state
        .write()
        .unwrap()
        .runs
        .insert(watcher_run, watcher);
    let watcher_demand =
        runtime.acquire_run_demand_of_kind(computer, watcher_run, Id::new(), DemandKind::Watcher);
    assert_eq!(
        effective_start_priority(&server, &runtime, computer),
        StartPriority::Unattended,
        "an Automation run must keep unattended priority"
    );
    drop(watcher_demand);

    let interactive_run = Id::new();
    server.state.write().unwrap().runs.insert(
        interactive_run,
        run_view(interactive_run, RunStatus::Running),
    );
    let interactive_demand = runtime.acquire_run_demand(computer, interactive_run, Id::new());
    assert_eq!(
        effective_start_priority(&server, &runtime, computer),
        StartPriority::Interactive
    );
    drop(interactive_demand);

    runtime.hold(computer);
    assert_eq!(
        effective_start_priority(&server, &runtime, computer),
        StartPriority::Interactive,
        "a manual hold keeps interactive priority"
    );
    runtime.clear_hold(computer);

    let _viewer = server.screens.open(computer, Id::new(), Id::new());
    assert_eq!(
        effective_start_priority(&server, &runtime, computer),
        StartPriority::Interactive,
        "a watched screen keeps interactive priority"
    );
    supervisor_task.abort();
    close_space(&server).await;
}

// ---------------------------------------------------------------------------
// Background queue seats and the ready hand-back
// ---------------------------------------------------------------------------

/// Seeds one owner, Bot, and 1:1 Chat into a manager test Space.
fn seed_owner_bot_chat(server: &crate::server::SpaceServer, computer: Id) -> (Id, Id, Id) {
    use neha_record::state::UserView;

    let owner = Id::new();
    let chat = Id::new();
    let mut bot = crate::commands::fixtures::bot_view();
    bot.owner = owner;
    bot.computer = computer;
    bot.chat = chat;
    let bot_id = bot.id;
    let chat_view = crate::commands::fixtures::private_chat(&bot);
    let mut state = server.state.write().unwrap();
    state.users.insert(
        owner,
        UserView {
            id: owner,
            display_name: "Owner".to_owned(),
            role: neha::role::Role::Owner,
            authenticator: false,
        },
    );
    state.bots.insert(bot_id, bot);
    state.chats.insert(chat, chat_view);
    (owner, bot_id, chat)
}

/// Seeds one standalone Board whose Owner may post and whose Bot may claim.
fn seed_board(server: &crate::server::SpaceServer, owner: Id, bot: Id, archived: bool) -> Id {
    use neha_record::state::{BoardView, GroupMemberView};

    let board = Id::new();
    server.state.write().unwrap().boards.insert(
        board,
        BoardView {
            board,
            owner,
            name: "Launch".to_owned(),
            description: None,
            claimants: Vec::new(),
            tags: Vec::new(),
            created: neha::time::Timestamp::UNIX_EPOCH,
            standalone: true,
            members: vec![
                GroupMemberView {
                    member: neha::record::GroupMemberRef::User { id: owner },
                    added_by: None,
                    role: neha::record::GroupRole::Manage,
                    subscription: None,
                },
                GroupMemberView {
                    member: neha::record::GroupMemberRef::Bot { id: bot },
                    added_by: Some(owner),
                    role: neha::record::GroupRole::Post,
                    subscription: None,
                },
            ],
            everyone: None,
            archived,
            canvas: None,
            canvas_present: Some(false),
            deleted_bots: Vec::new(),

            has_archived_tasks: None,
        },
    );
    board
}

/// One wake a yielding Chat left for a queued Computer.
fn deferred_wake(
    computer: Id,
    chat: Id,
    bot: Id,
    acting: Id,
    thread_id: Option<Id>,
) -> DeferredComputerWake {
    DeferredComputerWake {
        computer,
        chat_id: chat,
        bot_id: bot,
        acting_user_id: acting,
        origin_message_id: Id::new(),
        thread_id,
        locale: Some("zh-CN".to_owned()),
        session_time_zone: None,
        yielded_run_id: Id::new(),
        created_at: Instant::now(),
    }
}

/// The ready wakes the record now holds, found by their synthetic input.
fn ready_runs(server: &crate::server::SpaceServer) -> Vec<neha_record::state::RunView> {
    server
        .state
        .read()
        .unwrap()
        .runs
        .values()
        .filter(|run| run.input.as_deref() == Some(COMPUTER_READY_WAKE_PROMPT))
        .cloned()
        .collect()
}

/// Waits for the off-task ready-wake append to reach the projection.
async fn wait_for_ready_runs(
    server: &crate::server::SpaceServer,
) -> Vec<neha_record::state::RunView> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let runs = ready_runs(server);
            if !runs.is_empty() {
                return runs;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the ready wake was recorded")
}

#[tokio::test]
async fn a_background_seat_is_demand_and_p0_but_never_interactive() {
    let (supervisor, _calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;

    runtime.set_background_wake_for_test(computer, Instant::now() + Duration::from_secs(300));

    assert!(
        demanded(&server, &runtime, computer),
        "an active background seat is demand"
    );
    assert_eq!(
        effective_start_priority(&server, &runtime, computer),
        StartPriority::Interactive,
        "a background seat must keep the queue place at P0"
    );
    assert!(
        !live_interactive_demand(&server, &runtime, computer),
        "a background seat is not interactive work"
    );
    assert_eq!(
        runtime.last_interactive_activity(computer),
        None,
        "a seat refreshed the interactive clock"
    );
    assert_eq!(
        runtime.interactive_generation(computer),
        0,
        "a seat marked the Computer interactive"
    );

    // A tick whose only demand is the seat must not mark interactive work
    // either: the seat keeps the Worker alive without re-arming its idle
    // window.
    let config = config.with_idle(Duration::from_secs(600), Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        runtime.interactive_generation(computer),
        0,
        "a seat-only tick marked the Computer interactive"
    );
    assert_eq!(
        runtime.last_interactive_activity(computer),
        None,
        "a seat-only tick refreshed the interactive clock"
    );

    // A seat whose window passed is no longer demand.
    runtime.set_background_wake_for_test(computer, Instant::now() - Duration::from_secs(1));
    assert!(!demanded(&server, &runtime, computer));
    assert_eq!(
        effective_start_priority(&server, &runtime, computer),
        StartPriority::Unattended
    );

    supervisor_task.abort();
    close_space(&server).await;
}

#[tokio::test]
async fn a_queued_seat_polls_on_the_supervisor_retry_window() {
    let (supervisor, _calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();

    runtime.set_phase(computer, WorkerPhase::Queued);
    runtime.set_background_wake_for_test(computer, Instant::now() + Duration::from_secs(300));
    state
        .next_queue_poll
        .insert(computer, Instant::now() + Duration::from_secs(30));

    // A link or demand event inside the Supervisor's retry window must not
    // ask again: the seat renews on the queue's own cadence.
    assert!(
        !state.spawn_computer(
            &manager,
            &mut tasks,
            computer,
            format!("workspaces/{computer}"),
            true,
            false,
        ),
        "an event pass re-asked the Supervisor inside its retry window"
    );
    assert!(tasks.is_empty());

    supervisor_task.abort();
    close_space(&server).await;
}

#[tokio::test]
async fn an_expired_background_seat_settles_asleep_and_cancels_its_queue_place() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();

    // The Computer still holds the manager's queue bookkeeping, but the seat
    // behind it ran out one second ago.
    state.provisioned.insert(computer);
    state.queued_since.insert(computer, 1_000);
    state
        .next_queue_poll
        .insert(computer, Instant::now() - Duration::from_secs(1));
    runtime.set_phase(computer, WorkerPhase::Queued);
    runtime.set_background_wake_for_test(computer, Instant::now() - Duration::from_secs(1));

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    assert_eq!(
        runtime.phase(computer),
        WorkerPhase::Asleep,
        "an expired seat kept the Computer queued"
    );
    assert!(
        !runtime.has_background_wake(computer),
        "the expired seat was not cleared"
    );
    assert!(state.next_queue_poll.is_empty());
    assert!(state.queued_since.is_empty());
    assert!(!state.running.contains(&computer));
    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        0,
        "a queued Computer with no Pending Pod asked for a stop"
    );

    supervisor_task.abort();
    close_space(&server).await;
}

#[tokio::test]
async fn a_ready_window_keeps_pressure_from_reclaiming_a_just_ready_worker() {
    let (supervisor, calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let config = config.with_idle(Duration::from_secs(600), Duration::from_secs(60));
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();

    // An online, awake, hot-idle Worker is normally the pressure candidate.
    let (frames, _frames) = tokio::sync::mpsc::channel(1);
    let _link = server.links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    runtime.set_phase(computer, WorkerPhase::Awake);
    state.provisioned.insert(computer);
    state.running.insert(computer);
    let idle_since = Instant::now() - Duration::from_secs(601);
    state.last_work_active.insert(computer, Some(idle_since));
    runtime.set_interactive_activity_for_test(computer, idle_since);

    let computers = super::snapshot(&server);
    let resetting = Vec::new();
    assert_eq!(
        state.select_pressure_candidate(&manager, &computers, &resetting, CapacityPressure::Full),
        Some(computer)
    );

    let now = Instant::now();
    runtime.activate_ready_grace(computer, now);
    assert!(runtime.in_ready_grace(computer, now));
    assert_eq!(
        state.select_pressure_candidate(&manager, &computers, &resetting, CapacityPressure::Full),
        None,
        "a ready window was selected for pressure reclamation"
    );

    // A pressure tick in the ready window must not stop the Worker either.
    runtime.set_capacity_pressure(CapacityPressure::Full);
    state.pressure_permit = Some(computer);
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        0,
        "pressure reclaimed a Worker inside its ready window"
    );

    // Expire the window without sleeping: a grace written for a `now` long
    // enough ago has already ended by the time the next tick reads it.
    runtime.activate_ready_grace(
        computer,
        Instant::now() - READY_GRACE - Duration::from_secs(1),
    );
    assert!(!runtime.in_ready_grace(computer, Instant::now()));
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert_eq!(
        recorded_operations(&calls, "stop", computer),
        1,
        "the expired ready window still blocked pressure"
    );

    supervisor_task.abort();
    close_space(&server).await;
}

#[tokio::test]
async fn a_ready_computer_records_one_silent_wake_for_its_yielded_run() {
    let (supervisor, _calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, _runtime, _config, computer) = manager_space(supervisor).await;
    let (owner, bot, chat) = seed_owner_bot_chat(&server, computer);
    let wake = deferred_wake(computer, chat, bot, owner, None);
    let (origin, yielded) = (wake.origin_message_id, wake.yielded_run_id);
    // The record is what this test asserts; a live Run pump would race the
    // dedup check by finishing the wake's Run in the background.
    server.runs.shutdown().await;

    crate::space::computer_ready::enqueue_wakes(&server, vec![wake.clone()]).await;

    let recorded = ready_runs(&server);
    assert_eq!(recorded.len(), 1, "the ready wake was not recorded once");
    let run = &recorded[0];
    assert_eq!(run.chat, chat);
    assert_eq!(run.bot, bot);
    assert_eq!(run.acting, owner);
    assert_eq!(run.origin, neha::record::RunOrigin::User);
    assert!(
        run.allow_silent,
        "a ready wake must be allowed to end with NO_REPLY"
    );
    assert!(!run.quiet);
    assert!(!run.settles_command);
    assert_eq!(run.message, origin, "the wake lost its Thread anchor");
    assert_eq!(run.locale.as_deref(), Some("zh-CN"));
    assert_eq!(run.input.as_deref(), Some(COMPUTER_READY_WAKE_PROMPT));

    // The deterministic command replays to the same Run: a repeated hand-off
    // can never wake the Chat twice.
    crate::space::computer_ready::enqueue_wakes(&server, vec![wake]).await;
    assert_eq!(
        ready_runs(&server).len(),
        1,
        "a replayed ready wake recorded a second Run"
    );

    // A different yield for the same Conversation does not add a second live
    // wake while the first one still waits.
    let second = deferred_wake(computer, chat, bot, owner, None);
    assert_ne!(second.yielded_run_id, yielded);
    crate::space::computer_ready::enqueue_wakes(&server, vec![second]).await;
    assert_eq!(
        ready_runs(&server).len(),
        1,
        "a second live ready wake was recorded for one Conversation"
    );

    supervisor_task.abort();
    close_space(&server).await;
}

#[tokio::test]
async fn a_tick_takes_a_ready_computers_wakes_and_opens_its_grace_window() {
    let (supervisor, _calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let (owner, bot, chat) = seed_owner_bot_chat(&server, computer);
    server.runs.shutdown().await;
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();

    // The Computer comes online with a seat and one deferred wake waiting.
    let (frames, _frames) = tokio::sync::mpsc::channel(1);
    let _link = server.links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    runtime.set_phase(computer, WorkerPhase::Queued);
    runtime.set_background_wake_for_test(computer, Instant::now() + Duration::from_secs(300));
    runtime.set_deferred_wake_for_test(deferred_wake(computer, chat, bot, owner, None));
    let now = Instant::now();

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    assert!(
        runtime.in_ready_grace(computer, now),
        "coming online for a wake did not open the ready window"
    );
    assert!(
        !runtime.has_deferred_wakes(computer),
        "the tick left its wakes waiting for a later pass"
    );
    assert!(
        runtime.has_background_wake(computer),
        "the seat must cover the gap until the wake's Run takes over"
    );
    assert_eq!(runtime.phase(computer), WorkerPhase::Awake);
    let recorded = wait_for_ready_runs(&server).await;
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].chat, chat);

    supervisor_task.abort();
    close_space(&server).await;
}

#[tokio::test]
async fn a_ready_wake_is_dropped_when_its_bot_moved_or_its_chat_lost_access() {
    let (supervisor, _calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, runtime, _config, computer) = manager_space(supervisor).await;
    let (owner, bot, chat) = seed_owner_bot_chat(&server, computer);

    // The Bot moved to a Local Computer while the Hosted Computer queued.
    let moved = deferred_wake(computer, chat, bot, owner, None);
    server
        .state
        .write()
        .unwrap()
        .bots
        .get_mut(&bot)
        .unwrap()
        .computer = Id::new();
    crate::space::computer_ready::enqueue_wakes(&server, vec![moved]).await;
    assert!(
        ready_runs(&server).is_empty(),
        "a moved Bot was woken on its old Hosted Computer"
    );
    server
        .state
        .write()
        .unwrap()
        .bots
        .get_mut(&bot)
        .unwrap()
        .computer = computer;

    // Someone who may read neither the Chat nor drive its Bot.
    let outsider = deferred_wake(computer, chat, bot, Id::new(), None);
    crate::space::computer_ready::enqueue_wakes(&server, vec![outsider]).await;
    assert!(
        ready_runs(&server).is_empty(),
        "an outsider was woken into the Chat"
    );

    // The Board was archived while the Computer queued.
    let board = seed_board(&server, owner, bot, true);
    let archived = deferred_wake(computer, board, bot, owner, Some(Id::new()));
    crate::space::computer_ready::enqueue_wakes(&server, vec![archived]).await;
    assert!(
        ready_runs(&server).is_empty(),
        "an archived Board was woken"
    );

    // A wake older than the deferred TTL is dropped instead of waking a Chat
    // long after it moved on.
    let mut stale = deferred_wake(computer, chat, bot, owner, None);
    stale.created_at = Instant::now() - DEFERRED_WAKE_TTL - Duration::from_secs(1);
    runtime.set_deferred_wake_for_test(stale);
    assert!(
        crate::space::computer_ready::observe_ready(&runtime, computer, Instant::now(), true)
            .is_none()
    );
    assert!(!runtime.has_deferred_wakes(computer));
    assert!(ready_runs(&server).is_empty());

    supervisor_task.abort();
    close_space(&server).await;
}

/// A Chat's serial lane is what orders the wake behind a foreground reply: the
/// wake must be recorded even while the reply still runs, or a Computer that
/// comes online during a reply would never resume the paused work.
#[tokio::test]
async fn a_ready_wake_survives_a_foreground_reply_on_the_same_computer() {
    let (supervisor, _calls, supervisor_task) = recording_supervisor().await;
    let (_directory, server, _runtime, _config, computer) = manager_space(supervisor).await;
    let (owner, bot, chat) = seed_owner_bot_chat(&server, computer);

    // The reply the yielding Message started is still streaming when the
    // Computer comes online. Its Run is stamped with this Computer, exactly
    // like any other started Run.
    let mut reply = crate::commands::fixtures::run_view(None);
    reply.chat = chat;
    reply.bot = bot;
    reply.acting = owner;
    reply.computer = Some(computer);
    reply.status = neha_record::state::RunStatus::Running;
    server.state.write().unwrap().runs.insert(reply.id, reply);

    let wake = deferred_wake(computer, chat, bot, owner, None);
    crate::space::computer_ready::enqueue_wakes(&server, vec![wake]).await;
    assert_eq!(
        ready_runs(&server).len(),
        1,
        "a foreground reply on the same Computer dropped the ready wake"
    );

    supervisor_task.abort();
    close_space(&server).await;
}

#[tokio::test]
async fn a_full_supervisor_queue_clears_the_background_seat() {
    let starts = Arc::new(AtomicUsize::new(0));
    let start_counter = Arc::clone(&starts);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    Json(json!({"container": "fake-worker"})),
                )
                    .into_response()
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            post(move || {
                let starts = Arc::clone(&start_counter);
                async move {
                    starts.fetch_add(1, Ordering::SeqCst);
                    (
                        axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({
                            "code": "capacity_exhausted",
                            "error": "hosted compute queue is full",
                        })),
                    )
                        .into_response()
                }
            }),
        );
    let (supervisor, _task) = serve_supervisor(app).await;
    let (_directory, server, runtime, config, computer) = manager_space(supervisor).await;
    let (owner, bot, chat) = seed_owner_bot_chat(&server, computer);
    let manager = ManagerSpawn {
        server: &server,
        runtime: &runtime,
        config: &config,
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut state = ManagerState::default();

    runtime.set_background_wake_for_test(computer, Instant::now() + Duration::from_secs(300));
    runtime.set_deferred_wake_for_test(deferred_wake(computer, chat, bot, owner, None));

    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;

    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    assert!(
        !runtime.has_background_wake(computer),
        "a full queue left the background seat behind"
    );
    assert!(
        !runtime.has_deferred_wakes(computer),
        "a full queue left a wake for a Computer that is not coming"
    );

    close_space(&server).await;
}

#[test]
fn queued_bind_claim_fences_completion_and_rollback_restores_prior_wake() {
    let runtime = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
        "http://127.0.0.1:9",
        "secret",
        false,
        Duration::from_secs(1),
    ))
    .unwrap();
    let computer = Id::new();
    let run1 = Id::new();
    let run2 = Id::new();
    runtime.set_phase(computer, WorkerPhase::Queued);

    // 1. A claimed bind prevents bind completion; dropping without commit
    // restores `Waiting` so bind completion succeeds.
    let guard1 = runtime.track_queued_bind(run1, computer);
    let claim1 = runtime
        .try_claim_queued_bind(run1, computer)
        .expect("queued bind can be claimed while Waiting");
    assert!(
        !guard1.try_complete(),
        "bind must not complete while message_send holds the yield claim"
    );
    drop(claim1);
    assert!(
        guard1.try_complete(),
        "dropping an uncommitted claim must let the waiting bind complete"
    );
    assert!(
        runtime.try_claim_queued_bind(run1, computer).is_none(),
        "once bind won, a later send cannot claim it"
    );

    // 2. Committing a claim prevents bind completion permanently.
    let guard2 = runtime.track_queued_bind(run2, computer);
    let claim2 = runtime
        .try_claim_queued_bind(run2, computer)
        .expect("second bind can be claimed");
    claim2.commit();
    assert!(
        !guard2.try_complete(),
        "a committed yield must prevent bind completion"
    );

    // 3. Staged hand-offs are invisible to `observe_ready_background` and
    // `yielded_run_for_conversation` until `commit()`, auto-rollback on Drop
    // without clobbering committed wakes or ready grace, and draining refuses
    // new hand-offs cleanly.
    let chat = Id::new();
    let bot = Id::new();
    let user = Id::new();
    let now = Instant::now();
    let w1 = deferred_wake(computer, chat, bot, user, None);
    let w1_run = w1.yielded_run_id;
    let r1 = runtime
        .hand_off_queued_run_to_background(computer, w1)
        .expect("first hand-off stages");
    assert!(
        runtime.has_background_wake(computer),
        "staging immediately reserves the background queue seat"
    );
    assert!(
        runtime
            .yielded_run_for_conversation(chat, bot, None)
            .is_none(),
        "uncommitted wake must not be visible before commit"
    );
    assert!(
        runtime.observe_ready_background(computer, now).is_empty(),
        "observe_ready_background must never take an uncommitted staged wake"
    );
    r1.commit();
    assert_eq!(
        runtime.yielded_run_for_conversation(chat, bot, None),
        Some(w1_run),
        "committed wake becomes visible immediately"
    );

    // Dropping an uncommitted second hand-off leaves the committed first wake
    // and active ready grace intact.
    let w2 = deferred_wake(computer, chat, bot, user, None);
    let r2 = runtime
        .hand_off_queued_run_to_background(computer, w2)
        .expect("second hand-off stages");
    drop(r2);
    assert_eq!(
        runtime.yielded_run_for_conversation(chat, bot, None),
        Some(w1_run),
        "dropping an uncommitted second hand-off must preserve the committed wake"
    );
    assert!(
        runtime.in_ready_grace(computer, now),
        "dropping an uncommitted hand-off must not clear active ready grace"
    );
    let taken = runtime.observe_ready_background(computer, now);
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0].yielded_run_id, w1_run);

    runtime.mark_draining(computer, "stopping");
    assert!(
        runtime
            .hand_off_queued_run_to_background(
                computer,
                deferred_wake(computer, chat, bot, user, None)
            )
            .is_none(),
        "a draining Computer must refuse background hand-offs"
    );
    assert!(
        !runtime.has_background_wake(computer),
        "draining must leave no orphaned background seat"
    );
}

#[tokio::test]
async fn removed_member_in_public_group_is_not_woken_when_computer_is_ready() {
    use neha::record::{Author, EventDraft, EventKind};

    let app = Router::new();
    let (supervisor, supervisor_task) = serve_supervisor(app).await;
    let (_directory, server, _runtime, _config, computer) = manager_space(supervisor).await;
    let owner = Id::new();
    let member = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let root = Id::new();
    crate::commit::append(
        &server.store,
        owner,
        Id::new(),
        "removed-member-public-group".to_owned(),
        vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(member),
                json!({"display_name": "Bob", "is_admin": false}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": Id::new(),
                }),
            ),
            EventDraft::new(
                EventKind::GroupCreated,
                Author::User(owner),
                json!({"group": group, "owner": owner, "name": "Public Desk"}),
            ),
            EventDraft::new(
                EventKind::GroupGrantSet,
                Author::User(owner),
                json!({"group": group, "principal": {"kind": "everyone"}, "role": "post"}),
            ),
            EventDraft::new(
                EventKind::GroupGrantSet,
                Author::User(owner),
                json!({"group": group, "principal": {"kind": "bot", "id": bot}, "role": "post"}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(member),
                json!({"message": root, "chat": group, "text": "run report"}),
            ),
            EventDraft::new(
                EventKind::UserRemoved,
                Author::User(member),
                json!({"user": member, "owner": owner}),
            ),
        ],
        None,
        None,
    )
    .await
    .unwrap();

    let mut wake = deferred_wake(computer, group, bot, member, Some(root));
    wake.origin_message_id = root;
    crate::space::computer_ready::enqueue_wakes(&server, vec![wake]).await;
    assert!(
        ready_runs(&server).is_empty(),
        "a removed Space Member must never be woken even in a public Group"
    );

    supervisor_task.abort();
    close_space(&server).await;
}

#[tokio::test]
async fn canceled_board_task_thread_is_not_woken_when_computer_is_ready() {
    use neha::record::{Author, EventDraft, EventKind};

    let app = Router::new();
    let (supervisor, supervisor_task) = serve_supervisor(app).await;
    let (_directory, server, _runtime, _config, computer) = manager_space(supervisor).await;
    let owner = Id::new();
    let bot = Id::new();
    let board = Id::new();
    let task_id = Id::new();
    let thread = Id::new();
    crate::commit::append(
        &server.store,
        owner,
        Id::new(),
        "canceled-board-task-wake".to_owned(),
        vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": Id::new(),
                }),
            ),
            EventDraft::new(
                EventKind::BoardCreated,
                Author::User(owner),
                json!({
                    "board": board,
                    "owner": owner,
                    "name": "Ops",
                    "claimants": [bot],
                    "tags": [],
                    "standalone": true,
                }),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": thread, "chat": board, "text": "task root"}),
            ),
            EventDraft::new(
                EventKind::TaskCreated,
                Author::User(owner),
                json!({
                    "task": task_id,
                    "group": board,
                    "root_message": thread,
                    "owner": owner,
                    "assignee": bot,
                    "tags": [],
                    "needs": [],
                    "state": "ready",
                }),
            ),
        ],
        None,
        None,
    )
    .await
    .unwrap();
    crate::commit::append(
        &server.store,
        owner,
        Id::new(),
        "cancel-board-task".to_owned(),
        vec![EventDraft::new(
            EventKind::TaskStateChanged,
            Author::User(owner),
            json!({
                "task": task_id,
                "state": "canceled",
                "by": owner,
            }),
        )],
        None,
        None,
    )
    .await
    .unwrap();

    let mut wake = deferred_wake(computer, board, bot, owner, Some(thread));
    wake.origin_message_id = thread;
    crate::space::computer_ready::enqueue_wakes(&server, vec![wake]).await;
    assert!(
        ready_runs(&server).is_empty(),
        "a canceled Board Task Thread must not be woken when the Computer comes online"
    );

    supervisor_task.abort();
    close_space(&server).await;
}
