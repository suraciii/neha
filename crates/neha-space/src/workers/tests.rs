//! The worker unit tests.
//!
//! They drive a real [`super::WorkerRuntime`] against a scripted Supervisor and
//! a recording event sink, so they sit beside the module under test instead of
//! in `tests/it`, which starts a whole Space.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::Router;
use axum::http::HeaderMap;
use axum::response::IntoResponse as _;
use axum::routing::{delete, get, post};
use neha::id::Id;
use serde_json::json;

use super::reset;
use super::{DemandKind, WorkerPhase, WorkerRuntime};
use crate::computer_link::ComputerLinks;
use crate::screens::Screens;
use crate::space::workers::snapshot;
use crate::state::SharedRuntime;
use crate::workers::{computer_active, workspace_path};
use neha_record::state::State;
use neha_supervisor_client::{CreateOutcome, ResetTracking, WorkerConfig, build_http_client};
#[test]
fn a_drain_change_notifies_viewers_and_subscribed_clients() {
    let config = WorkerConfig::for_test(
        "http://127.0.0.1:9",
        "secret",
        false,
        Duration::from_secs(1),
    );
    let runtime = WorkerRuntime::new(config).unwrap();
    let links = Arc::new(ComputerLinks::new());
    runtime.set_link_table(Arc::downgrade(&links));
    let mut clients = links.changes();
    let mut viewers = runtime.drain_changes();
    let computer = Id::new();

    runtime.mark_draining(computer, "the Hosted Compute credit is exhausted");
    assert_eq!(clients.try_recv(), Ok(computer));
    assert!(
        viewers.has_changed().unwrap_or(false),
        "a viewer waiting for the Computer must wake on its drain"
    );
    viewers.borrow_and_update();

    // A repeated refusal is a new generation: a bind that awaited Billing
    // must observe it and must not clear the mark as stale.
    runtime.mark_draining(computer, "the Hosted Compute credit is exhausted");
    assert_eq!(clients.try_recv(), Ok(computer));
    assert!(viewers.has_changed().unwrap_or(false));
    viewers.borrow_and_update();

    runtime.clear_draining(computer);
    assert_eq!(clients.try_recv(), Ok(computer));
    assert!(
        viewers.has_changed().unwrap_or(false),
        "a viewer must also wake when the drain lifts"
    );
}

#[test]
fn a_manager_drain_reason_never_carries_owner_amounts() {
    let refusal = neha_record::billing::ComputeRefusal::OwnerLimitExceeded {
        spent_micro_usd: 12_345_678,
        limit_micro_usd: 12_000_000,
        resets_at: neha::time::Timestamp::now(),
        for_owner: true,
    };
    let reason = crate::workers::compute_drain_reason(&refusal);
    assert!(
        !reason.contains('$') && !reason.contains("12,345") && !reason.contains("12.34"),
        "a manager drain reason leaked owner amounts: {reason}"
    );
    assert!(
        reason.contains("owner's monthly"),
        "the non-owner wording should explain whose limit stopped the Computer: {reason}"
    );
}

/// Each Hosted Compute refusal names the code a viewer reports.
#[test]
fn a_drain_code_names_the_hosted_compute_refusal() {
    use neha_record::billing::ComputeRefusal;

    let resets_at = neha::time::Timestamp::now();
    for (refusal, code) in [
        (ComputeRefusal::Paused, super::DrainCode::ComputePaused),
        (
            ComputeRefusal::AccountSuspended { for_owner: true },
            super::DrainCode::CreditSuspended,
        ),
        (
            ComputeRefusal::AccountCreditExhausted {
                granted_micro_usd: 1_000,
                spent_micro_usd: 1_000,
                for_owner: true,
            },
            super::DrainCode::CreditSuspended,
        ),
        (
            ComputeRefusal::OwnerLimitExceeded {
                spent_micro_usd: 1_000,
                limit_micro_usd: 1_000,
                resets_at,
                for_owner: true,
            },
            super::DrainCode::QuotaExceeded,
        ),
        (
            ComputeRefusal::StoreUnavailable,
            super::DrainCode::Unavailable,
        ),
    ] {
        assert_eq!(super::DrainCode::for_refusal(&refusal), code);
    }
}

/// A free-text drain keeps admitting clients with the compatibility code,
/// while a coded drain reports the refusal that caused it.
#[test]
fn a_free_text_drain_defaults_to_the_quota_code() {
    let runtime = super::WorkerRuntime::new(super::WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        Duration::from_secs(60),
    ))
    .unwrap();
    let computer = Id::new();
    runtime.mark_draining(computer, "Hosted Compute is unavailable");
    let drain = runtime.drain(computer).expect("the Computer is draining");
    assert_eq!(drain.code, super::DrainCode::QuotaExceeded);
    assert_eq!(drain.reason, "Hosted Compute is unavailable");

    runtime.mark_draining_with_code(computer, "paused", super::DrainCode::ComputePaused);
    assert_eq!(
        runtime.drain(computer).unwrap().code,
        super::DrainCode::ComputePaused
    );
}

#[tokio::test]
async fn a_runtime_sends_its_acquired_epoch() {
    let epochs = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = Arc::clone(&epochs);
    let app = Router::new().route(
        "/v1/workers/{computer}/stop",
        post(move |headers: HeaderMap| {
            let recorded = Arc::clone(&recorded);
            async move {
                recorded.lock().unwrap().push(
                    headers
                        .get("x-neha-epoch")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_owned(),
                );
                axum::http::StatusCode::NO_CONTENT
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    );
    let runtime = WorkerRuntime::new(config).unwrap();
    assert_eq!(runtime.epoch(), 0);
    runtime.set_epoch(42);

    runtime.stop(Id::new()).await.unwrap();

    assert_eq!(epochs.lock().unwrap()[0], "42");
}

#[tokio::test]
async fn an_image_pull_answer_is_one_request_and_starts_the_wait() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&attempts);
    let app = Router::new().route(
        "/v1/workers",
        post(move || {
            let counted = Arc::clone(&counted);
            async move {
                counted.fetch_add(1, Ordering::SeqCst);
                (
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    [(axum::http::header::RETRY_AFTER, "2")],
                    Json(json!({
                        "error": "the Worker image is being pulled; retry in a moment",
                        "code": "image_pulling",
                    })),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    );
    let runtime = WorkerRuntime::new(config).unwrap();
    let computer = Id::new();

    let outcome = runtime
        .create(computer, "workspaces/test", "worker-token")
        .await
        .unwrap();

    assert_eq!(
        outcome,
        CreateOutcome::ImagePulling {
            retry_after: Duration::from_secs(2)
        }
    );
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "an image pull is one HTTP attempt, not the 25 ms retry loop"
    );
    assert!(runtime.pulling(computer));
    // The pull record does not write the phase: the tick that saw this
    // answer sets Starting or Asleep from live demand, so an idle Computer
    // does not flicker Starting on every pull-wait pass.
    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    assert!(
        runtime
            .create_after(computer)
            .is_some_and(|after| after > Instant::now()),
        "the Supervisor's Retry-After must hold off the next create"
    );
    assert_eq!(
        runtime.pull_failure(computer),
        None,
        "a pull in progress is not a failure"
    );
}

#[tokio::test]
async fn a_coded_pull_failure_ends_the_wait_for_a_viewer() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&attempts);
    let app = Router::new().route(
        "/v1/workers",
        post(move || {
            let counted = Arc::clone(&counted);
            async move {
                if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        [(axum::http::header::RETRY_AFTER, "2")],
                        Json(json!({
                            "error": "the Worker image is being pulled",
                            "code": "image_pulling",
                        })),
                    )
                        .into_response()
                } else {
                    (
                        axum::http::StatusCode::BAD_GATEWAY,
                        Json(json!({
                            "error": "registry unreachable",
                            "code": "image_pull_failed",
                        })),
                    )
                        .into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    );
    let runtime = WorkerRuntime::new(config).unwrap();
    let computer = Id::new();

    assert!(matches!(
        runtime
            .create(computer, "workspaces/test", "worker-token")
            .await
            .unwrap(),
        CreateOutcome::ImagePulling { .. }
    ));
    let outcome = runtime
        .create(computer, "workspaces/test", "worker-token")
        .await
        .unwrap();

    let CreateOutcome::PullFailed(failure) = outcome else {
        panic!("expected a pull failure, got {outcome:?}");
    };
    assert!(failure.contains("registry unreachable"), "{failure}");
    assert!(!runtime.pulling(computer), "the pull wait has ended");
    assert_eq!(
        runtime
            .pull_failure(computer)
            .map(|(message, _)| message)
            .as_deref(),
        Some(failure.as_str()),
        "a waiting viewer reads this failure"
    );
}

#[tokio::test]
async fn an_ordinary_create_failure_never_becomes_an_image_pull_failure() {
    // A Cluster conflict is not a failed download: a waiting viewer must
    // see the ordinary offline outcome, not `image_pull_failed`.
    let app = Router::new().route(
        "/v1/workers",
        post(|| async {
            (
                axum::http::StatusCode::CONFLICT,
                Json(json!({"error": "epoch is stale"})),
            )
                .into_response()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    );
    let runtime = WorkerRuntime::new(config).unwrap();
    let computer = Id::new();

    let failure = runtime
        .create(computer, "workspaces/test", "worker-token")
        .await
        .unwrap_err();

    assert!(failure.contains("409"), "{failure}");
    assert_eq!(runtime.pull_failure(computer), None);
    assert!(!runtime.pulling(computer));
    assert_eq!(runtime.create_after(computer), None);
}

#[tokio::test]
async fn a_created_worker_clears_the_pull_state() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&attempts);
    let app = Router::new().route(
        "/v1/workers",
        post(move || {
            let counted = Arc::clone(&counted);
            async move {
                if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({
                            "error": "the Worker image is being pulled",
                            "code": "image_pulling",
                        })),
                    )
                        .into_response()
                } else {
                    (
                        axum::http::StatusCode::CREATED,
                        Json(json!({"container": "fake-worker"})),
                    )
                        .into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    );
    let runtime = WorkerRuntime::new(config).unwrap();
    let computer = Id::new();

    assert!(matches!(
        runtime
            .create(computer, "workspaces/test", "worker-token")
            .await
            .unwrap(),
        CreateOutcome::ImagePulling { .. }
    ));
    assert_eq!(
        runtime
            .create(computer, "workspaces/test", "worker-token")
            .await
            .unwrap(),
        CreateOutcome::Created
    );

    assert!(!runtime.pulling(computer));
    assert_eq!(runtime.pull_failure(computer), None);
    assert_eq!(runtime.create_after(computer), None);
}

#[tokio::test]
async fn an_idle_stop_keeps_a_manual_hold_but_an_explicit_stop_ends_it() {
    let app = Router::new().route(
        "/v1/workers/{computer}/stop",
        post(|| async { axum::http::StatusCode::NO_CONTENT }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    );
    let runtime = WorkerRuntime::new(config).unwrap();
    let computer = Id::new();

    // The manager's idle stop must not erase a Wake that raced it: the
    // next pass has to see the hold and start the Worker again.
    runtime.hold(computer);
    runtime.mark_interactive(computer);
    runtime.stop_worker(computer).await.unwrap();
    assert!(runtime.held(computer), "an idle stop ended a manual hold");
    assert_eq!(
        runtime.last_interactive_activity(computer),
        None,
        "a stopped Worker kept its interactive idle mark"
    );
    assert!(
        runtime.reconcile_pending(computer),
        "a stop marks the Worker for reconciliation"
    );

    // An explicit stop (a User's, an Admin's, or a departure) ends it.
    runtime.stop(computer).await.unwrap();
    assert!(!runtime.held(computer), "an explicit stop kept the hold");
}

#[test]
fn a_shared_pool_keeps_epoch_and_phase_per_space() {
    let http = Arc::new(build_http_client().unwrap());
    let first = WorkerRuntime::with_http(
        WorkerConfig::for_test(
            "http://127.0.0.1:1",
            "first-token",
            false,
            Duration::from_secs(1),
        ),
        Arc::clone(&http),
    )
    .unwrap();
    let second = WorkerRuntime::with_http(
        WorkerConfig::for_test(
            "http://127.0.0.1:2",
            "second-token",
            false,
            Duration::from_secs(1),
        ),
        http,
    )
    .unwrap();
    assert!(Arc::ptr_eq(first.http_for_test(), second.http_for_test()));

    let computer = Id::new();
    first.set_epoch(42);
    first.set_phase(computer, WorkerPhase::Awake);
    assert_eq!(second.epoch(), 0);
    assert_eq!(second.phase(computer), WorkerPhase::Asleep);
}

#[test]
fn a_late_reset_completion_cannot_clear_a_newer_operation() {
    let config = WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        Duration::from_secs(1),
    );
    let runtime = WorkerRuntime::new(config).unwrap();
    let computer = Id::new();
    let old_op = Id::new();
    let new_op = Id::new();
    {
        let mut resets = runtime.resets.lock().unwrap();
        resets.insert(
            old_op,
            reset::TrackedReset {
                op_id: old_op,
                computer,
                command: Id::new(),
                result: serde_json::json!({}),
                poll: ResetTracking {
                    target: Some(1),
                    ..ResetTracking::new(0)
                },
                foreground: false,
                confirmed_complete: false,
            },
        );
        resets.insert(
            new_op,
            reset::TrackedReset {
                op_id: new_op,
                computer,
                command: Id::new(),
                result: serde_json::json!({}),
                poll: ResetTracking {
                    target: Some(2),
                    ..ResetTracking::new(1)
                },
                foreground: false,
                confirmed_complete: false,
            },
        );
    }

    runtime.forget_reset(computer, old_op);

    assert!(!runtime.resets.lock().unwrap().contains_key(&old_op));
    assert!(runtime.resets.lock().unwrap().contains_key(&new_op));
    assert!(!runtime.is_current_reset(computer, old_op));
    assert!(runtime.is_current_reset(computer, new_op));
}

#[tokio::test]
async fn a_cancelled_supervisor_reset_hands_tracking_to_recovery() {
    let computer = Id::new();
    let hold = Arc::new(tokio::sync::Notify::new());
    let held = Arc::clone(&hold);
    let entered = Arc::new(tokio::sync::Notify::new());
    let posted = Arc::clone(&entered);
    let app = Router::new().route(
        "/v1/workers/{computer}/reset",
        get(|| async { Json(json!({"state": "none", "generation": 1})) }).post(move || {
            let held = Arc::clone(&held);
            let posted = Arc::clone(&posted);
            async move {
                posted.notify_one();
                held.notified().await;
                (
                    axum::http::StatusCode::ACCEPTED,
                    Json(json!({"generation": 2})),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    );
    let runtime = Arc::new(WorkerRuntime::new(config).unwrap());
    let registered = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let task = {
        let runtime = Arc::clone(&runtime);
        let registered = Arc::clone(&registered);
        tokio::spawn(async move {
            let _ = runtime
                .reset(computer, registered, Id::new(), serde_json::json!({}))
                .await;
        })
    };
    entered.notified().await;
    assert!(
        registered.load(std::sync::atomic::Ordering::SeqCst),
        "the Supervisor tracker is registered before the posted request"
    );

    task.abort();
    let _ = task.await;
    let resets = runtime.resets.lock().unwrap();
    assert!(
        resets
            .values()
            .any(|tracking| tracking.computer == computer && !tracking.foreground),
        "a cancelled Supervisor reset is handed to the worker manager"
    );
}

#[tokio::test]
async fn a_failed_delete_keeps_reset_tracking() {
    let computer = Id::new();
    let app = Router::new().route(
        "/v1/workers/{computer}",
        delete(|| async {
            (
                axum::http::StatusCode::CONFLICT,
                Json(json!({"error": "reset in progress"})),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    );
    let runtime = WorkerRuntime::new(config).unwrap();
    let op_id = Id::new();
    runtime.resets.lock().unwrap().insert(
        op_id,
        reset::TrackedReset {
            op_id,
            computer,
            command: Id::new(),
            result: serde_json::json!({}),
            poll: ResetTracking {
                target: Some(1),
                ..ResetTracking::new(0)
            },
            foreground: false,
            confirmed_complete: false,
        },
    );
    let process = SharedRuntime::default();
    runtime.mark_interactive(computer);

    assert!(runtime.delete(computer, &process).await.is_err());
    assert!(runtime.resets.lock().unwrap().contains_key(&op_id));
    assert!(
        runtime.last_interactive_activity(computer).is_some(),
        "a failed delete cleared the interactive mark"
    );
}

#[tokio::test]
async fn a_successful_delete_clears_reset_tracking_and_mark() {
    let computer = Id::new();
    let app = Router::new().route(
        "/v1/workers/{computer}",
        delete(|| async { axum::http::StatusCode::NO_CONTENT }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    );
    let runtime = WorkerRuntime::new(config).unwrap();
    let op_id = Id::new();
    runtime.resets.lock().unwrap().insert(
        op_id,
        reset::TrackedReset {
            op_id,
            computer,
            command: Id::new(),
            result: serde_json::json!({}),
            poll: ResetTracking {
                target: Some(1),
                saw_running: true,
                ..ResetTracking::new(0)
            },
            foreground: false,
            confirmed_complete: false,
        },
    );
    let process = SharedRuntime::default();
    process.lock().unwrap().begin_reset(computer);
    runtime.mark_interactive(computer);

    runtime.delete(computer, &process).await.unwrap();

    assert!(runtime.resets.lock().unwrap().is_empty());
    assert!(!process.lock().unwrap().is_resetting(computer));
    assert_eq!(
        runtime.last_interactive_activity(computer),
        None,
        "a successful delete kept the interactive mark of a removed Computer"
    );
    assert_eq!(runtime.interactive_generation(computer), 0);
}

#[test]
fn a_hosted_workspace_is_namespaced_to_its_space() {
    let computer = Id::new();
    assert_eq!(
        workspace_path(Some("01a22190-0000-7000-8000-000000000000"), computer),
        format!("spaces/01a22190-0000-7000-8000-000000000000/workspaces/{computer}")
    );
    assert_eq!(
        workspace_path(None, computer),
        format!("workspaces/{computer}")
    );
}

#[test]
fn a_held_screen_keeps_its_computer_active_through_the_grace() {
    let state = State::default();
    let screens = Screens::default();
    let (computer, bot, account) = (Id::new(), Id::new(), Id::new());

    // A User takes the screen and their viewer leaves: no viewer and no
    // run remain, but the screen still waits for its account.
    let viewer = screens.open(computer, bot, account);
    screens.claim(&viewer.session).expect("the screen is free");
    screens.close(&viewer.session).expect("the session ends");
    assert!(screens.watched_bots().is_empty(), "no viewer remains");
    assert!(state.runs.is_empty(), "no run works on the Computer");
    assert!(
        computer_active(&screens, false, computer),
        "a screen held inside the grace is demand: its desktop must stay up"
    );

    // The grace runs out: the screen goes back to its Bots, and the
    // Computer is no longer kept awake by it.
    let deadline = screens
        .grace_deadline(computer, bot)
        .expect("the grace runs");
    assert!(
        screens.expire(computer, bot, account, deadline).is_some(),
        "the grace expires"
    );
    assert!(
        !computer_active(&screens, false, computer),
        "after the grace the Computer has no demand left"
    );
}

#[test]
fn a_drain_generation_changes_on_every_mark_and_clears_atomically() {
    let worker = WorkerRuntime::new(WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        Duration::from_secs(60),
    ))
    .unwrap();
    let computer = Id::new();
    worker.mark_draining_with_code(computer, "paused", super::DrainCode::ComputePaused);
    let first = worker.drain_generation(computer).unwrap();
    // The same reason marks a new refusal: a stale clear must not erase it.
    worker.mark_draining_with_code(computer, "paused", super::DrainCode::ComputePaused);
    let second = worker.drain_generation(computer).unwrap();
    assert!(second > first);
    assert!(!worker.clear_draining_if_generation(computer, first));
    assert!(worker.is_draining(computer));
    assert!(worker.clear_draining_if_generation(computer, second));
    assert!(!worker.is_draining(computer));
    // A clear followed by a re-mark must not reuse a generation: a stale
    // clear with the pre-clear value cannot erase the new refusal.
    worker.mark_draining_with_code(computer, "paused", super::DrainCode::ComputePaused);
    assert!(!worker.clear_draining_if_generation(computer, second));
    assert!(worker.is_draining(computer));
}

#[tokio::test]
async fn a_run_demand_guard_keeps_and_releases_the_computer() {
    let worker = WorkerRuntime::new(WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        Duration::from_secs(60),
    ))
    .unwrap();
    let computer = Id::new();
    let run = Id::new();
    let acting = Id::new();
    assert!(!worker.has_run_demand(computer));
    let guard = worker.acquire_run_demand(computer, run, acting);
    assert!(worker.has_run_demand(computer));
    assert_eq!(worker.demand_acting(computer), Some(acting));
    // A short-lived auxiliary runtime (a transfer target) holds a second
    // guard for the same pair; the demand survives the first drop.
    let auxiliary = worker.acquire_run_demand(computer, run, acting);
    drop(guard);
    assert!(worker.has_run_demand(computer));
    drop(auxiliary);
    assert!(!worker.has_run_demand(computer));
    assert_eq!(worker.demand_acting(computer), None);
}

#[tokio::test]
async fn worker_snapshot_uses_the_runtime_hosted_workspace_root() {
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let server = Arc::new(crate::server::SpaceServer::open(home).await.unwrap());
    let computer = Id::new();
    server.state.write().unwrap().computers.insert(
        computer,
        serde_json::from_value(json!({
            "id": computer,
            "owner": Id::new(),
            "kind": "hosted",
            "online": false,
            "workspace": "/old/snapshot/workspace",
            "name": "Old Desktop",
            "sharing": "exclusive",
            "space": false,
        }))
        .unwrap(),
    );
    let workspace = std::path::PathBuf::from(format!("workspaces/{computer}"));
    server
        .runtime
        .lock()
        .unwrap()
        .insert_hosted_workspace(computer, workspace.clone());

    let computers = snapshot(&server);

    assert_eq!(
        computers,
        vec![(computer, workspace.to_string_lossy().into_owned())]
    );
    server.store.drain().await;
    server.store.checkpoint().await.unwrap();
}

#[test]
fn phase_and_start_failure_notify_clients_without_waking_channel_changes() {
    let config = WorkerConfig::for_test(
        "http://127.0.0.1:9",
        "secret",
        false,
        Duration::from_secs(1),
    );
    let runtime = WorkerRuntime::new(config).unwrap();
    let links = Arc::new(ComputerLinks::with_hosted_workers());
    runtime.set_link_table(Arc::downgrade(&links));
    let mut clients = links.changes();
    let mut channels = links.channel_changes();
    let computer = Id::new();

    // Transitioning phase notifies subscribed clients once per real change
    // and never feeds back into the manager's channel_changes receiver.
    runtime.set_phase(computer, WorkerPhase::Asleep);
    assert_eq!(clients.try_recv(), Ok(computer));
    runtime.set_phase(computer, WorkerPhase::Asleep);
    assert!(
        clients.try_recv().is_err(),
        "unchanged phase must not spam client notifications"
    );
    assert!(channels.try_recv().is_err());

    // Recording a start failure sets has_start_failure and notifies clients
    // once without waking channel_changes.
    runtime.record_start_failure(computer, "supervisor unreachable");
    assert!(runtime.has_start_failure(computer));
    assert_eq!(clients.try_recv(), Ok(computer));
    runtime.record_start_failure(computer, "supervisor still unreachable");
    assert!(
        clients.try_recv().is_err(),
        "repeated failure while already failed must not spam clients"
    );
    assert!(channels.try_recv().is_err());

    // Lazy Run demand immediately marks an asleep offline Computer Starting
    // with one notification while leaving failure records intact for any
    // concurrent bind waiter; `viewed_computer` hides `start_failed` while
    // `starting` is true.
    runtime.set_pull_failure_for_test(computer, "image pull failed");
    let _demand = runtime.acquire_run_demand(computer, Id::new(), Id::new());
    assert_eq!(runtime.phase(computer), WorkerPhase::Starting);
    assert_eq!(clients.try_recv(), Ok(computer));
    assert!(
        clients.try_recv().is_err(),
        "lazy demand phase transition must emit one ComputerChanged"
    );
    assert!(
        channels.try_recv().is_err(),
        "view-only phase and failure changes must never trigger channel_changes"
    );
}

/// A quiet Watcher check registers Watcher demand before it binds. The bind's
/// ordinary interactive acquire for the same Run must merge into that entry
/// without upgrading the idle window.
#[test]
fn a_watcher_demand_is_not_upgraded_by_its_bind() {
    let worker = WorkerRuntime::new(WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        Duration::from_secs(600),
    ))
    .unwrap();
    let computer = Id::new();
    let run = Id::new();
    let acting = Id::new();

    let watcher = worker.acquire_run_demand_of_kind(computer, run, acting, DemandKind::Watcher);
    // The quiet check's RemoteRuntime binds and acquires the ordinary demand
    // for the same Run.
    let bind = worker.acquire_run_demand(computer, run, acting);
    assert_eq!(
        worker.last_interactive_activity(computer),
        None,
        "the Watcher check's own bind upgraded it to interactive"
    );
    assert!(
        worker.demanding_interactive_runs(computer).is_empty(),
        "a Watcher-only Run was reported as interactive demand"
    );
    assert!(worker.has_run_demand(computer));
    drop(bind);
    assert!(worker.has_run_demand(computer));
    drop(watcher);
    assert!(!worker.has_run_demand(computer));

    // An interactive Run's first acquisition records its own activity and is
    // the only kind that reports interactive demand.
    let interactive_run = Id::new();
    let interactive = worker.acquire_run_demand(computer, interactive_run, acting);
    assert!(worker.last_interactive_activity(computer).is_some());
    assert_eq!(
        worker.demanding_interactive_runs(computer),
        vec![interactive_run],
        "an interactive Run was not reported as interactive demand"
    );
    drop(interactive);
}

/// A Supervisor that lost the Worker answers `404`; stopping an already-gone
/// Worker is the state the caller asked for.
#[tokio::test]
async fn stopping_a_worker_the_supervisor_never_provisioned_is_success() {
    let app = Router::new().route(
        "/v1/workers/{computer}/stop",
        post(|| async {
            (
                axum::http::StatusCode::NOT_FOUND,
                Json(json!({"error": "the Worker does not exist"})),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let runtime = WorkerRuntime::new(WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(600),
    ))
    .unwrap();
    let computer = Id::new();
    runtime.mark_interactive(computer);

    runtime.stop(computer).await.unwrap();

    assert_eq!(runtime.phase(computer), WorkerPhase::Asleep);
    assert_eq!(
        runtime.last_interactive_activity(computer),
        None,
        "a stop kept the interactive mark"
    );
}

/// The K8s Supervisor answers `404` to both reset reads and posts for a
/// Computer it never provisioned: the reset has nothing to clear and must
/// still register a confirmed tracking entry instead of polling a Job.
#[tokio::test]
async fn an_empty_machine_reset_is_confirmed_without_polling() {
    let computer = Id::new();
    let reads = Arc::new(AtomicUsize::new(0));
    let posts = Arc::new(AtomicUsize::new(0));
    let read_count = Arc::clone(&reads);
    let post_count = Arc::clone(&posts);
    let app = Router::new().route(
        "/v1/workers/{computer}/reset",
        get(move || {
            let read_count = Arc::clone(&read_count);
            async move {
                read_count.fetch_add(1, Ordering::SeqCst);
                (
                    axum::http::StatusCode::NOT_FOUND,
                    Json(json!({"error": "the Worker does not exist"})),
                )
            }
        })
        .post(move || {
            let post_count = Arc::clone(&post_count);
            async move {
                post_count.fetch_add(1, Ordering::SeqCst);
                (
                    axum::http::StatusCode::NOT_FOUND,
                    Json(json!({"error": "the Worker does not exist"})),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let runtime = WorkerRuntime::new(WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(600),
    ))
    .unwrap();
    let command = Id::new();

    let lease = runtime
        .reset(
            computer,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            command,
            serde_json::json!({"computer": computer}),
        )
        .await
        .expect("an empty machine's reset is complete");
    assert_eq!(reads.load(Ordering::SeqCst), 1, "the reset was polled");
    assert_eq!(posts.load(Ordering::SeqCst), 1, "the reset was re-posted");

    // Handing the confirmed entry to recovery keeps it tracked, so a failed
    // settlement replays rather than re-clearing or polling.
    lease.handoff();
    assert_eq!(runtime.tracked_reset_computers(), vec![computer]);
}

/// The confirmed empty-machine tracking settles through background recovery
/// without asking the Supervisor for a reset Job that does not exist.
#[tokio::test]
async fn an_empty_machine_reset_settles_through_recovery() {
    let reads = Arc::new(AtomicUsize::new(0));
    let read_count = Arc::clone(&reads);
    let app = Router::new().route(
        "/v1/workers/{computer}/reset",
        get(move || {
            let read_count = Arc::clone(&read_count);
            async move {
                read_count.fetch_add(1, Ordering::SeqCst);
                (
                    axum::http::StatusCode::NOT_FOUND,
                    Json(json!({"error": "the Worker does not exist"})),
                )
            }
        })
        .post(|| async {
            (
                axum::http::StatusCode::NOT_FOUND,
                Json(json!({"error": "the Worker does not exist"})),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let server = Arc::new(crate::server::SpaceServer::open(home).await.unwrap());
    let computer = Id::new();
    let runtime = WorkerRuntime::new(WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(600),
    ))
    .unwrap();
    let command = Id::new();
    assert!(
        server
            .store
            .claim_command(command, "reset", Id::new())
            .await
            .unwrap()
            .is_none(),
        "the fixture claims a fresh command row"
    );

    let lease = runtime
        .reset(
            computer,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            command,
            serde_json::json!({"computer": computer}),
        )
        .await
        .expect("an empty machine's reset is complete");
    // The foreground task dies before settling the row: recovery owns the
    // confirmed entry.
    drop(lease);
    assert_eq!(runtime.tracked_reset_computers(), vec![computer]);
    let reads_before = reads.load(Ordering::SeqCst);

    runtime.reconcile_reset(server.as_ref(), computer).await;

    assert!(
        runtime.tracked_reset_computers().is_empty(),
        "recovery did not release the confirmed reset"
    );
    assert_eq!(
        reads.load(Ordering::SeqCst),
        reads_before,
        "recovery polled a reset Job that does not exist"
    );
    server.store.drain().await;
    server.store.checkpoint().await.unwrap();
}

/// A viewer, Run, or background process that marks the Computer while its
/// stop is in flight keeps its mark and activity: the stop clears only the
/// state it observed.
#[tokio::test]
async fn a_stop_does_not_clear_interactive_work_marked_while_it_was_in_flight() {
    let received = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let handler_received = Arc::clone(&received);
    let handler_release = Arc::clone(&release);
    let app = Router::new().route(
        "/v1/workers/{computer}/stop",
        post(move || {
            let handler_received = Arc::clone(&handler_received);
            let handler_release = Arc::clone(&handler_release);
            async move {
                handler_received.notify_one();
                handler_release.notified().await;
                axum::http::StatusCode::NO_CONTENT
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let runtime = WorkerRuntime::new(WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(600),
    ))
    .unwrap();
    let computer = Id::new();
    runtime.mark_interactive(computer);
    let stopping = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.stop_worker(computer).await }
    });
    tokio::time::timeout(Duration::from_secs(5), received.notified())
        .await
        .expect("the stop reached the Supervisor");
    // New interactive work lands while the Supervisor has not answered.
    runtime.mark_interactive(computer);
    release.notify_one();
    stopping.await.unwrap().unwrap();

    assert!(
        runtime.last_interactive_activity(computer).is_some(),
        "a stop cleared interactive work marked while it was in flight"
    );
    assert!(runtime.interactive_generation(computer) > 0);
}

/// A manual Wake's hold keeps the Desktop up without marking interactive work;
/// real interactive work (a Run's demand) records its own time.
#[test]
fn a_wake_hold_does_not_mark_interactive_work() {
    let runtime = WorkerRuntime::new(WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        Duration::from_secs(600),
    ))
    .unwrap();
    let computer = Id::new();

    runtime.hold(computer);
    assert_eq!(
        runtime.last_interactive_activity(computer),
        None,
        "a Wake's hold recorded work time"
    );
    assert_eq!(
        runtime.interactive_generation(computer),
        0,
        "a Wake's hold marked the Computer as interactive work"
    );

    // A real interactive action (a Run's first demand) records its own time.
    drop(runtime.acquire_run_demand(computer, Id::new(), Id::new()));
    assert!(
        runtime.last_interactive_activity(computer).is_some(),
        "real interactive work recorded no time"
    );
    assert!(
        runtime.interactive_generation(computer) > 0,
        "real interactive work lost the interactive generation"
    );
}

/// The interactive generation and activity time are produced inside one
/// critical section, so concurrent marks cannot land out of order.
#[test]
fn interactive_marks_take_generation_and_time_inside_one_lock() {
    let runtime = WorkerRuntime::new(WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        Duration::from_secs(600),
    ))
    .unwrap();
    let computer = Id::new();
    let mut previous_generation = 0;
    for _ in 0..32 {
        runtime.mark_interactive(computer);
        let generation = runtime.interactive_generation(computer);
        assert!(
            generation > previous_generation,
            "an interactive mark did not advance the generation"
        );
        previous_generation = generation;
    }
    // A later mark never records an older time than the one it replaces.
    let activity = runtime
        .last_interactive_activity(computer)
        .expect("a mark recorded its time");
    runtime.mark_interactive(computer);
    assert!(
        runtime
            .last_interactive_activity(computer)
            .is_some_and(|latest| latest >= activity),
        "a mark moved the work time backwards"
    );

    // Concurrent marks: the final generation is exactly the number of marks,
    // and the stored time is one taken inside the last writer's critical
    // section. Allocating either outside the lock can leave an older mark last.
    let runtime = WorkerRuntime::new(WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        Duration::from_secs(600),
    ))
    .unwrap();
    const THREADS: usize = 8;
    const MARKS: usize = 50;
    let before = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..THREADS {
            let runtime = Arc::clone(&runtime);
            scope.spawn(move || {
                for _ in 0..MARKS {
                    runtime.mark_interactive(computer);
                }
            });
        }
    });
    let after = Instant::now();
    assert_eq!(
        runtime.interactive_generation(computer),
        u64::try_from(THREADS * MARKS).unwrap(),
        "concurrent marks lost or reordered their generations"
    );
    let activity = runtime
        .last_interactive_activity(computer)
        .expect("a concurrent mark recorded no time");
    assert!(
        before <= activity && activity <= after,
        "the recorded activity time was not taken inside a mark"
    );
}

/// A hold records when the Wake began, a natural expiry is consumed once, and
/// an early `clear_hold` leaves nothing for the manager to consume.
#[test]
fn a_hold_tracks_its_start_and_only_a_natural_expiry_is_consumed() {
    let runtime = WorkerRuntime::new(WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        Duration::from_secs(600),
    ))
    .unwrap();
    let computer = Id::new();

    // A live hold reports its start and is not consumed early.
    runtime.hold(computer);
    let started = runtime
        .hold_started(computer)
        .expect("a hold records when its Wake began");
    assert_eq!(
        runtime.take_expired_hold(computer, Instant::now()),
        None,
        "a live hold was consumed before it expired"
    );
    assert!(runtime.held(computer));
    runtime.clear_hold(computer);
    assert_eq!(
        runtime.take_expired_hold(computer, Instant::now() + Duration::from_secs(3600)),
        None,
        "an early-cleared hold was returned as a natural expiry"
    );

    // A naturally expired hold returns its start exactly once.
    let past_started = Instant::now() - Duration::from_secs(600);
    let past_until = Instant::now() - Duration::from_secs(1);
    runtime.set_hold_for_test(computer, past_started, past_until);
    assert_eq!(runtime.hold_started(computer), Some(past_started));
    assert!(!runtime.held(computer));
    assert_eq!(
        runtime.take_expired_hold(computer, Instant::now()),
        Some(past_started)
    );
    assert_eq!(
        runtime.take_expired_hold(computer, Instant::now()),
        None,
        "an expired hold was consumed twice"
    );
    assert_eq!(runtime.hold_started(computer), None);
    assert!(started <= Instant::now());
}

/// Concurrent Wakes cannot shorten a newer hold: each start and window is
/// taken and written inside the hold's one lock, so the surviving hold is a
/// full window from the latest Wake rather than an older reordered one.
#[test]
fn concurrent_wakes_keep_the_newest_hold_window() {
    let runtime = WorkerRuntime::new(WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        Duration::from_secs(600),
    ))
    .unwrap();
    let computer = Id::new();

    // Sequential Wakes only ever move the start forward.
    runtime.hold(computer);
    let first = runtime
        .hold_started(computer)
        .expect("a Wake recorded no start");
    runtime.hold(computer);
    let second = runtime
        .hold_started(computer)
        .expect("a Wake recorded no start");
    assert!(
        second >= first,
        "a newer Wake moved the hold start backwards"
    );

    // Concurrent Wakes: the surviving start is one taken inside the hold's
    // critical section, and its window is still live. Forcing the scheduler to
    // interleave an older time across the lock is not deterministic here; the
    // assertion pins the lock-interval invariant the fix guarantees.
    const THREADS: usize = 8;
    const HOLDS: usize = 50;
    let before = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..THREADS {
            let runtime = Arc::clone(&runtime);
            scope.spawn(move || {
                for _ in 0..HOLDS {
                    runtime.hold(computer);
                }
            });
        }
    });
    let after = Instant::now();
    let started = runtime
        .hold_started(computer)
        .expect("a concurrent Wake recorded no start");
    assert!(
        before <= started && started <= after,
        "a Wake's start was taken outside the hold's critical section"
    );
    assert!(
        runtime.held(computer),
        "the newest Wake's hold window was lost"
    );
}

#[tokio::test]
async fn lifecycle_lock_prunes_released_entries_while_serializing_active_waiters() {
    let runtime = WorkerRuntime::new(WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        Duration::from_secs(600),
    ))
    .unwrap();
    let computer_a = Id::new();
    let computer_b = Id::new();

    // Holding a lifecycle guard for `computer_a` must keep a concurrent waiter
    // serialized on the same mutex.
    let guard_a = runtime.lock_lifecycle(computer_a).await;
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let runtime_waiter = Arc::clone(&runtime);
    let waiter = tokio::spawn(async move {
        let _ = entered_tx.send(());
        let _guard = runtime_waiter.lock_lifecycle(computer_a).await;
    });
    entered_rx.await.unwrap();
    tokio::task::yield_now().await;
    assert!(
        !waiter.is_finished(),
        "concurrent lifecycle waiter must wait for active holder"
    );
    drop(guard_a);
    waiter.await.unwrap();

    // Once all guards for `computer_a` drop, acquiring another Computer's lock
    // prunes the dead Weak entry so deleted Computers cannot accumulate.
    let _guard_b = runtime.lock_lifecycle(computer_b).await;
    let lifecycle = runtime.lifecycle.lock().unwrap();
    assert!(
        !lifecycle.contains_key(&computer_a),
        "released lifecycle lock must be pruned"
    );
    assert!(lifecycle.contains_key(&computer_b));
}
