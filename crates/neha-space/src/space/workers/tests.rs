//! The fleet manager's unit tests.
//!
//! They drive [`super::ManagerState`] against a scripted Supervisor through a
//! real [`crate::workers::WorkerRuntime`], so they live beside the manager.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::Json;
use axum::Router;
use axum::response::IntoResponse as _;
use axum::routing::post;
use neha::id::Id;
use serde_json::json;

use super::test_support::{
    close_space, manager_space, recorded_operations, recording_supervisor, run_manager_tick,
};
use crate::workers::{START_RETRY_BACKOFF, WorkerPhase};

use super::{ManagerSpawn, ManagerState, ManagerTask};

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
    state.last_active.insert(computer, Instant::now());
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
    let last_active = Instant::now() - Duration::from_secs(5);
    state.last_active.insert(computer, last_active);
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
        state.last_active.get(&computer),
        Some(&last_active),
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
    state.last_active.insert(computer, Instant::now());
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
    state.last_active.insert(computer, Instant::now());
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
    state.last_active.insert(computer, Instant::now());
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

    let guard = runtime.acquire_run_demand(broken, Id::new(), Id::new());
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
async fn idle_create_failure_and_recovery_never_leaves_start_failed_stuck() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&attempts);
    let app = Router::new().route(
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

    // First idle boot tick fails while nobody demanded a wake: must not
    // latch start_failed onto a sleeping Computer.
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert!(!runtime.has_start_failure(computer));

    // Even if a prior start failure was recorded, a successful create clears it.
    runtime.record_start_failure(computer, "stale failure");
    assert!(runtime.has_start_failure(computer));
    state.clear_error_backoff_for(computer);
    run_manager_tick(&mut state, &manager, &mut tasks, &server, computer).await;
    assert!(
        !runtime.has_start_failure(computer),
        "successful provision must clear any prior start failure even when idle"
    );

    // Explicit wake also clears a stale pull_failure.
    runtime.set_pull_failure_for_test(computer, "pull denied");
    assert!(runtime.has_start_failure(computer));
    runtime.wake(computer).await.unwrap();
    assert!(!runtime.has_start_failure(computer));

    supervisor_task.abort();
    close_space(&server).await;
}
