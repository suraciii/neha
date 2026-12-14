//! The worker unit tests.
//!
//! They drive a real [`super::WorkerRuntime`] against a scripted Supervisor and
//! a recording event sink, so they sit beside the module under test instead of
//! in `tests/it`, which starts a whole Space.

use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::Router;
use axum::http::{HeaderMap, Uri};
use axum::response::IntoResponse as _;
use axum::routing::{delete, get, post};
use neha::id::Id;
use serde_json::{Value, json};

use super::reset::{ResetError, ResetPoll, ResetPostOutcome, ResetStatusError};
use super::{
    CreateOutcome, ResetTracking, START_RETRY_BACKOFF, SupervisorClient, WorkerConfig, WorkerPhase,
    WorkerRuntime, build_http_client, stop_space_workers,
};
use crate::computer_link::ComputerLinks;
use crate::screens::Screens;
use crate::space::workers::{
    ManagerSpawn, ManagerState, ManagerTask, computer_active, snapshot, workspace_path,
};
use crate::state::SharedRuntime;
use crate::state::State;

/// Binds a port without listening on it.
///
/// A connect is refused while the socket exists, and the port cannot be
/// taken by another test process in the meantime, so a reconnect probe is
/// deterministic instead of racing a free ephemeral port.
fn refused_supervisor_addr() -> (socket2::Socket, std::net::SocketAddr) {
    let socket = socket2::Socket::new(
        socket2::Domain::IPV4,
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )
    .unwrap();
    socket
        .bind(&std::net::SocketAddr::from(([127, 0, 0, 1], 0)).into())
        .unwrap();
    let address = socket.local_addr().unwrap().as_socket().unwrap();
    (socket, address)
}

/// Starts listening on a socket bound by [`refused_supervisor_addr`].
fn listen_on(socket: socket2::Socket) -> tokio::net::TcpListener {
    socket.listen(1024).unwrap();
    socket.set_nonblocking(true).unwrap();
    let listener: std::net::TcpListener = socket.into();
    tokio::net::TcpListener::from_std(listener).unwrap()
}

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
    let refusal = crate::billing::ComputeRefusal::OwnerLimitExceeded {
        spent_micro_usd: 12_345_678,
        limit_micro_usd: 12_000_000,
        resets_at: neha::time::Timestamp::now(),
        for_owner: true,
    };
    let reason = crate::space::workers::compute_drain_reason(&refusal);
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
    use crate::billing::ComputeRefusal;

    let resets_at = neha::time::Timestamp::now();
    for (refusal, code) in [
        (ComputeRefusal::Paused, super::DrainCode::ComputePaused),
        (
            ComputeRefusal::SpaceSuspended,
            super::DrainCode::CreditSuspended,
        ),
        (
            ComputeRefusal::SpaceCreditExhausted {
                granted_micro_usd: 1_000,
                spent_micro_usd: 1_000,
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
async fn a_hosted_worker_names_its_space() {
    let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
    let epochs = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = Arc::clone(&calls);
    let recorded_epochs = Arc::clone(&epochs);
    let app = Router::new().route(
        "/v1/workers",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let recorded = Arc::clone(&recorded);
            let recorded_epochs = Arc::clone(&recorded_epochs);
            async move {
                recorded.lock().unwrap().push(body);
                recorded_epochs.lock().unwrap().push(
                    headers
                        .get("x-neha-epoch")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_owned(),
                );
                Json(json!({"container": "fake-worker"}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());

    let space = "01a22190-0000-7000-8000-000000000000";
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        std::time::Duration::from_secs(1),
    )
    .with_space(space)
    .with_public_host("work.neha.test")
    .with_image("neha-worker:v11");
    let client = SupervisorClient::new(&config).unwrap();
    let computer = Id::new();
    client
        .create(
            computer,
            &format!("spaces/{space}/workspaces/{computer}"),
            "worker-token",
            0,
        )
        .await
        .unwrap();
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["space_id"], json!(space));
    assert_eq!(calls[0]["public_host"], json!("work.neha.test"));
    assert_eq!(calls[0]["image"], json!("neha-worker:v11"));
    assert_eq!(
        calls[0]["workspace"],
        json!(format!("spaces/{space}/workspaces/{computer}"))
    );
    assert_eq!(epochs.lock().unwrap()[0], "0");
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

/// A Supervisor `Recreate` roll leaves no listening socket for several
/// seconds. Both `send` and `post_reset` must retry connect refusals across
/// the configured retry budget, and the production budget must span a real
/// restart window without slowing down tests.
#[tokio::test]
async fn a_refused_supervisor_connection_takes_the_transient_retry() {
    assert!(
        super::ConnectRetryPolicy::production().budget >= Duration::from_secs(10),
        "production connect-retry budget must survive a Supervisor Recreate restart"
    );
    let (_refused, address) = refused_supervisor_addr();
    let budget = Duration::from_millis(80);
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    )
    .with_connect_retry(Duration::from_millis(10), Duration::from_millis(30), budget);
    let client = SupervisorClient::new(&config).unwrap();

    let started = Instant::now();
    let request = client
        .http_for_test()
        .get(format!("{}/v1/workers", client.base_for_test()));
    let error = match client.send("start", request).await {
        Ok(_) => panic!("a refused connection must not answer the request"),
        Err(error) => error,
    };
    assert!(error.contains("could not connect"), "{error}");
    assert!(
        started.elapsed() >= budget,
        "send must retry refused connections across its connect-retry budget"
    );

    let post_started = Instant::now();
    let outcome = client.post_reset(Id::new(), 1).await;
    assert!(
        matches!(outcome, ResetPostOutcome::Unknown),
        "post_reset must fail closed to Unknown once connect retries exhaust: {outcome:?}"
    );
    assert!(
        post_started.elapsed() >= budget,
        "post_reset must retry refused connections across its connect-retry budget"
    );
}

#[tokio::test]
async fn a_refused_supervisor_connection_recovers_in_send_and_post_reset() {
    let computer = Id::new();
    let (reserved, address) = refused_supervisor_addr();

    // Bring the Supervisor up mid-retry to simulate a Recreate restart.
    let server_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let listener = listen_on(reserved);
        let app = Router::new()
            .route("/v1/workers", get(|| async { axum::http::StatusCode::OK }))
            .route(
                "/v1/workers/{computer}/reset",
                post(|| async {
                    (
                        axum::http::StatusCode::ACCEPTED,
                        Json(json!({"generation": 7})),
                    )
                }),
            );
        let _ = axum::serve(listener, app).await;
    });

    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    )
    .with_connect_retry(
        Duration::from_millis(10),
        Duration::from_millis(40),
        Duration::from_secs(2),
    );
    let client = SupervisorClient::new(&config).unwrap();

    let request = client
        .http_for_test()
        .get(format!("{}/v1/workers", client.base_for_test()));
    let reply = client
        .send("health", request)
        .await
        .expect("send must succeed once the Supervisor binds")
        .response("health")
        .unwrap();
    assert_eq!(reply.status(), reqwest::StatusCode::OK);
    server_task.abort();

    // Now repeat the same restart-recovery check for `post_reset`.
    let (reserved_reset, reset_address) = refused_supervisor_addr();
    let reset_server = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let listener = listen_on(reserved_reset);
        let app = Router::new().route(
            "/v1/workers/{computer}/reset",
            post(|| async {
                (
                    axum::http::StatusCode::ACCEPTED,
                    Json(json!({"generation": 9})),
                )
            }),
        );
        let _ = axum::serve(listener, app).await;
    });
    let reset_config = WorkerConfig::for_test(
        format!("http://{reset_address}"),
        "secret",
        false,
        Duration::from_secs(1),
    )
    .with_connect_retry(
        Duration::from_millis(10),
        Duration::from_millis(40),
        Duration::from_secs(2),
    );
    let reset_client = SupervisorClient::new(&reset_config).unwrap();
    assert!(matches!(
        reset_client.post_reset(computer, 1).await,
        ResetPostOutcome::Accepted(9)
    ));
    reset_server.abort();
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
    runtime.stop_worker(computer).await.unwrap();
    assert!(runtime.held(computer), "an idle stop ended a manual hold");
    assert!(
        runtime.reconcile_pending(computer),
        "a stop marks the Worker for reconciliation"
    );

    // An explicit stop (a User's, an Admin's, or a departure) ends it.
    runtime.stop(computer).await.unwrap();
    assert!(!runtime.held(computer), "an explicit stop kept the hold");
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

/// A fake Supervisor that records every create and action.
///
/// Creates and actions succeed, so a test observes exactly the calls a
/// manager tick made. A reset status read answers "none"; the reset POST
/// loses its answer, which is the unknown result the manager hands off to
/// the background reconciliation.
async fn recording_supervisor() -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let created = Arc::clone(&calls);
    let acted = Arc::clone(&calls);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(move |Json(body): Json<Value>| {
                let created = Arc::clone(&created);
                async move {
                    let computer = body["computer"].as_str().unwrap_or_default().to_owned();
                    created.lock().unwrap().push(format!("create {computer}"));
                    Json(json!({"container": "fake-worker"}))
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/{action}",
            post(
                move |axum::extract::Path((computer, action)): axum::extract::Path<(
                    String,
                    String,
                )>| {
                    let acted = Arc::clone(&acted);
                    async move {
                        acted.lock().unwrap().push(format!("{action} {computer}"));
                        axum::http::StatusCode::NO_CONTENT
                    }
                },
            ),
        )
        .route(
            "/v1/workers/{computer}/reset",
            get(|| async { Json(json!({"state": "none", "generation": 0})) }).post(|| async {
                (
                    axum::http::StatusCode::BAD_GATEWAY,
                    Json(json!({"error": "the write landed; the answer was lost"})),
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}"), calls, task)
}

/// Opens a Space with one Hosted Computer the manager can decide on.
async fn manager_space(
    supervisor: String,
) -> (
    tempfile::TempDir,
    Arc<crate::server::SpaceServer>,
    Arc<WorkerRuntime>,
    WorkerConfig,
    Id,
) {
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let server = Arc::new(crate::server::SpaceServer::open(home).await.unwrap());
    let config = WorkerConfig::for_test(supervisor, "secret", false, Duration::from_secs(3600));
    let runtime = WorkerRuntime::new(config.clone()).unwrap();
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
    (directory, server, runtime, config, computer)
}

/// The calls the fake Supervisor recorded for one operation on a Computer.
fn recorded_operations(calls: &Arc<Mutex<Vec<String>>>, operation: &str, computer: Id) -> usize {
    let expected = format!("{operation} {computer}");
    calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| **call == expected)
        .count()
}

/// Closes a Space opened by [`manager_space`] without a background manager.
async fn close_space(server: &crate::server::SpaceServer) {
    server.store.drain().await;
    server.store.checkpoint().await.unwrap();
}

/// Runs one manager tick for a Computer and applies its outcome the way
/// the manager loop does.
async fn run_manager_tick(
    state: &mut ManagerState,
    manager: &ManagerSpawn<'_>,
    tasks: &mut tokio::task::JoinSet<ManagerTask>,
    server: &crate::server::SpaceServer,
    computer: Id,
) {
    assert!(state.spawn_computer(
        manager,
        tasks,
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
    let owed = state.finish_task(task);
    assert!(owed.is_none(), "the tick unexpectedly owed a follow-up");
    let ManagerTask::Computer(outcome) = joined else {
        panic!("expected a Computer outcome");
    };
    state.apply(server, manager.config, outcome);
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
            ResetTracking {
                op_id: old_op,
                computer,
                command: Id::new(),
                result: serde_json::json!({}),
                before: 0,
                target: Some(1),
                started: tokio::time::Instant::now(),
                unreadable_since: None,
                none_since: None,
                saw_running: false,
                foreground: false,
                confirmed_complete: false,
            },
        );
        resets.insert(
            new_op,
            ResetTracking {
                op_id: new_op,
                computer,
                command: Id::new(),
                result: serde_json::json!({}),
                before: 1,
                target: Some(2),
                started: tokio::time::Instant::now(),
                unreadable_since: None,
                none_since: None,
                saw_running: false,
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
async fn deleting_space_workers_uses_the_batch_endpoint_and_requires_204() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&calls);
    let status = Arc::new(AtomicU16::new(404));
    let answer = Arc::clone(&status);
    let app = Router::new().route(
        "/v1/spaces/{space_id}/workers",
        delete(move |uri: Uri, headers: HeaderMap| {
            let recorded = Arc::clone(&recorded);
            let answer = Arc::clone(&answer);
            async move {
                recorded.lock().unwrap().push((
                    uri.path().to_owned(),
                    uri.query().unwrap_or_default().to_owned(),
                    headers
                        .get(reqwest::header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned),
                    headers
                        .get("x-neha-epoch")
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned),
                ));
                reqwest::StatusCode::from_u16(answer.load(Ordering::Relaxed)).unwrap()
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
        std::time::Duration::from_secs(1),
    );
    let http = Arc::new(build_http_client().unwrap());
    let space = "01a22190-0000-7000-8000-000000000000";

    status.store(204, Ordering::Relaxed);
    stop_space_workers(&config, Arc::clone(&http), space, true, 7)
        .await
        .unwrap();
    status.store(404, Ordering::Relaxed);
    assert!(
        stop_space_workers(&config, Arc::clone(&http), space, false, 7)
            .await
            .is_err()
    );
    status.store(502, Ordering::Relaxed);
    assert!(
        stop_space_workers(&config, http, space, true, 7)
            .await
            .is_err()
    );

    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    for (path, _, authorization, epoch) in calls.iter() {
        assert_eq!(path, &format!("/v1/spaces/{space}/workers"));
        assert_eq!(authorization.as_deref(), Some("Bearer secret"));
        assert_eq!(epoch.as_deref(), Some("7"));
    }
    assert_eq!(calls[0].1, "keep_data=true");
    assert_eq!(calls[1].1, "keep_data=false");
    assert_eq!(calls[2].1, "keep_data=true");
}

struct CountingResolver {
    calls: Arc<AtomicUsize>,
    port: u16,
}

impl reqwest::dns::Resolve for CountingResolver {
    fn resolve(&self, _name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let address = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, self.port));
        Box::pin(async move {
            let addresses = vec![address];
            Ok(Box::new(addresses.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

#[tokio::test]
async fn stopping_space_workers_uses_the_injected_http_pool() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = Router::new().route(
        "/v1/spaces/{space_id}/workers",
        delete(|| async { reqwest::StatusCode::NO_CONTENT }),
    );
    tokio::spawn(axum::serve(listener, app).into_future());
    let config = WorkerConfig::for_test(
        format!("http://worker.test:{port}"),
        "secret",
        false,
        Duration::from_secs(1),
    );
    let resolutions = Arc::new(AtomicUsize::new(0));
    let http = Arc::new(
        reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(Arc::new(CountingResolver {
                calls: Arc::clone(&resolutions),
                port,
            }))
            .build()
            .unwrap(),
    );

    stop_space_workers(
        &config,
        http,
        "01a22190-0000-7000-8000-000000000000",
        true,
        7,
    )
    .await
    .unwrap();

    assert!(
        resolutions.load(Ordering::SeqCst) > 0,
        "the batch stop must use the injected client's resolver"
    );
}

#[tokio::test]
async fn reset_polls_until_complete_without_an_epoch_on_status_reads() {
    let computer = Id::new();
    let space = "01a22190-0000-7000-8000-000000000000";
    let reads = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let posted = Arc::clone(&calls);
    let read_calls = Arc::clone(&calls);
    let read_count = Arc::clone(&reads);
    let app = Router::new().route(
        "/v1/workers/{computer}/reset",
        post(move |uri: Uri, headers: HeaderMap| {
            let posted = Arc::clone(&posted);
            async move {
                posted.lock().unwrap().push((
                    "post".to_owned(),
                    uri.query().unwrap_or_default().to_owned(),
                    headers
                        .get("x-neha-epoch")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_owned(),
                ));
                (
                    axum::http::StatusCode::ACCEPTED,
                    Json(json!({"generation": 1})),
                )
            }
        })
        .get(move |uri: Uri, headers: HeaderMap| {
            let read_calls = Arc::clone(&read_calls);
            let read_count = Arc::clone(&read_count);
            async move {
                read_calls.lock().unwrap().push((
                    "get".to_owned(),
                    uri.query().unwrap_or_default().to_owned(),
                    headers
                        .get("x-neha-epoch")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_owned(),
                ));
                let read = read_count.fetch_add(1, Ordering::SeqCst);
                let (state, generation) = match read {
                    0 => ("none", 0),
                    1 => ("running", 1),
                    _ => ("complete", 1),
                };
                Json(json!({"state": state, "generation": generation}))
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
    )
    .with_space(space);
    let client = SupervisorClient::new(&config).unwrap();

    client.reset(computer, 9).await.unwrap();

    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 4);
    assert_eq!(
        calls[1],
        (
            "post".to_owned(),
            format!("space_id={space}"),
            "9".to_owned()
        )
    );
    assert_eq!(calls[0].0, "get");
    assert_eq!(calls[2].0, "get");
    assert_eq!(calls[2].1, format!("space_id={space}"));
    assert!(calls[2].2.is_empty(), "status reads carry no epoch");
    assert_eq!(calls[3].0, "get");
}

#[tokio::test]
async fn a_failed_reset_is_actionable() {
    let computer = Id::new();
    let posts = Arc::new(AtomicUsize::new(0));
    let posted = Arc::clone(&posts);
    let generations = Arc::clone(&posts);
    let app = Router::new()
        .route(
            "/v1/workers/{computer}/reset",
            post(move || {
                let posted = Arc::clone(&posted);
                async move {
                    posted.fetch_add(1, Ordering::SeqCst);
                    (
                        axum::http::StatusCode::ACCEPTED,
                        Json(json!({"generation": 1})),
                    )
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/reset",
            get(move || {
                let generations = Arc::clone(&generations);
                async move {
                    let generation = u64::try_from(generations.load(Ordering::SeqCst)).unwrap_or(0);
                    Json(json!({"state": "failed", "generation": generation}))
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
    let client = SupervisorClient::new(&config).unwrap();

    assert_eq!(
        client.reset(computer, 0).await.unwrap_err(),
        ResetError::Definitive("the reset failed; reset again".to_owned())
    );
}

#[tokio::test]
async fn a_malformed_reset_reply_stays_unreadable() {
    let computer = Id::new();
    let body = Arc::new(std::sync::Mutex::new(serde_json::Value::Null));
    let status_body = Arc::clone(&body);
    let accepted_body = Arc::clone(&body);
    let app = Router::new().route(
        "/v1/workers/{computer}/reset",
        post(move || {
            let accepted_body = Arc::clone(&accepted_body);
            async move {
                (
                    axum::http::StatusCode::ACCEPTED,
                    Json(accepted_body.lock().unwrap().clone()),
                )
            }
        })
        .get(move || {
            let status_body = Arc::clone(&status_body);
            async move { Json(status_body.lock().unwrap().clone()) }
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
    let client = SupervisorClient::new(&config).unwrap();

    // Derived structs also accept a positional array, and the state enum
    // also accepts an object spelling. The Supervisor writes an object with
    // a string state; anything else must stay unreadable, as before.
    for malformed in [
        json!(["complete", 4]),
        json!({"state": {"complete": null}, "generation": 4}),
        json!({"state": "complete"}),
    ] {
        *body.lock().unwrap() = malformed.clone();
        assert!(
            matches!(
                client.reset_status(computer).await,
                Err(ResetStatusError::Invalid)
            ),
            "{malformed}"
        );
    }
    for malformed in [json!([4]), json!({"state": "complete"})] {
        *body.lock().unwrap() = malformed.clone();
        assert!(
            matches!(
                client.post_reset(computer, 1).await,
                ResetPostOutcome::Unknown
            ),
            "{malformed}"
        );
    }
}

#[tokio::test]
async fn a_reused_generation_from_an_accepted_post_confirms_the_reset() {
    let computer = Id::new();
    let app = Router::new()
        .route(
            "/v1/workers/{computer}/reset",
            post(|| async {
                (
                    axum::http::StatusCode::ACCEPTED,
                    Json(json!({"generation": 1})),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}/reset",
            get(|| async { Json(json!({"state": "complete", "generation": 1})) }),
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
    let client = SupervisorClient::new(&config).unwrap();

    client.reset(computer, 0).await.unwrap();
}

#[tokio::test]
async fn a_retryable_reset_post_is_accepted_after_retry_after() {
    let computer = Id::new();
    let attempts = Arc::new(AtomicUsize::new(0));
    let posted = Arc::clone(&attempts);
    let generations = Arc::clone(&attempts);
    let app = Router::new()
        .route(
            "/v1/workers/{computer}/reset",
            post(move || {
                let posted = Arc::clone(&posted);
                async move {
                    if posted.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            [(axum::http::header::RETRY_AFTER, "0")],
                            Json(json!({"error": "not ready"})),
                        )
                            .into_response()
                    } else {
                        (
                            axum::http::StatusCode::ACCEPTED,
                            Json(json!({"generation": 1})),
                        )
                            .into_response()
                    }
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/reset",
            get(move || {
                let generations = Arc::clone(&generations);
                async move {
                    let generation = u64::try_from(generations.load(Ordering::SeqCst))
                        .unwrap_or(0)
                        .min(1);
                    Json(json!({"state": "complete", "generation": generation}))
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
    let client = SupervisorClient::new(&config).unwrap();

    client.reset(computer, 0).await.unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_conflict_after_a_transient_reset_post_remains_unknown() {
    let computer = Id::new();
    let attempts = Arc::new(AtomicUsize::new(0));
    let posted = Arc::clone(&attempts);
    let app = Router::new()
        .route(
            "/v1/workers/{computer}/reset",
            post(move || {
                let posted = Arc::clone(&posted);
                async move {
                    if posted.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            [(axum::http::header::RETRY_AFTER, "0")],
                            Json(json!({"error": "not ready"})),
                        )
                            .into_response()
                    } else {
                        (
                            axum::http::StatusCode::CONFLICT,
                            Json(json!({"error": "a reset is already running"})),
                        )
                            .into_response()
                    }
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/reset",
            get(|| async { Json(json!({"state": "none", "generation": 0})) }),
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
    let client = SupervisorClient::new(&config).unwrap();

    let error = client.reset(computer, 0).await.unwrap_err();
    assert!(matches!(error, ResetError::Unknown(_)), "{error:?}");
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_reset_post_server_error_hands_off_for_coordination() {
    let computer = Id::new();
    let app = Router::new()
        .route(
            "/v1/workers/{computer}/reset",
            post(|| async {
                (
                    axum::http::StatusCode::BAD_GATEWAY,
                    Json(json!({"error": "write may have landed"})),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}/reset",
            get(|| async { Json(json!({"state": "none", "generation": 0})) }),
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
    let client = SupervisorClient::new(&config).unwrap();

    let error = client.reset(computer, 0).await.unwrap_err();
    assert!(matches!(error, ResetError::Unknown(_)), "{error:?}");
}

#[tokio::test]
async fn a_newer_running_generation_keeps_the_reset_protected() {
    let computer = Id::new();
    let complete = Arc::new(AtomicUsize::new(0));
    let finished = Arc::clone(&complete);
    let app = Router::new().route(
        "/v1/workers/{computer}/reset",
        get(move || {
            let finished = Arc::clone(&finished);
            async move {
                let state = if finished.load(Ordering::SeqCst) == 0 {
                    "running"
                } else {
                    "complete"
                };
                Json(json!({"state": state, "generation": 2}))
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
    let client = SupervisorClient::new(&config).unwrap();
    let mut tracking = ResetTracking {
        op_id: Id::new(),
        computer,
        command: Id::new(),
        result: serde_json::json!({}),
        before: 0,
        target: Some(1),
        started: tokio::time::Instant::now(),
        unreadable_since: None,
        none_since: None,
        saw_running: false,
        foreground: false,
        confirmed_complete: false,
    };

    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Pending
    ));
    complete.store(1, Ordering::SeqCst);
    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Released
    ));
}

#[tokio::test(start_paused = true)]
async fn a_brief_read_failure_does_not_release_a_long_running_reset() {
    let computer = Id::new();
    let reads = Arc::new(AtomicUsize::new(0));
    let read_count = Arc::clone(&reads);
    let app = Router::new().route(
        "/v1/workers/{computer}/reset",
        get(move || {
            let read_count = Arc::clone(&read_count);
            async move {
                match read_count.fetch_add(1, Ordering::SeqCst) {
                    0 => (
                        axum::http::StatusCode::OK,
                        Json(json!({"state": "running", "generation": 1})),
                    ),
                    1 => (
                        axum::http::StatusCode::BAD_GATEWAY,
                        Json(json!({"error": "brief"})),
                    ),
                    2 => (
                        axum::http::StatusCode::OK,
                        Json(json!({"state": "running", "generation": 1})),
                    ),
                    _ => (
                        axum::http::StatusCode::OK,
                        Json(json!({"state": "complete", "generation": 1})),
                    ),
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
    )
    .with_reset_lost_window(Duration::from_millis(50));
    let client = SupervisorClient::new(&config).unwrap();
    let mut tracking = ResetTracking {
        op_id: Id::new(),
        computer,
        command: Id::new(),
        result: serde_json::json!({}),
        before: 0,
        target: Some(1),
        started: tokio::time::Instant::now(),
        unreadable_since: None,
        none_since: None,
        saw_running: false,
        foreground: false,
        confirmed_complete: false,
    };

    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Pending
    ));
    tokio::time::advance(Duration::from_millis(100)).await;
    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Unavailable
    ));
    tokio::time::advance(Duration::from_millis(100)).await;
    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Pending
    ));
    tokio::time::advance(Duration::from_millis(100)).await;
    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Complete
    ));
}

#[tokio::test]
async fn persistent_unreadable_reset_state_is_released_as_lost() {
    let computer = Id::new();
    let app = Router::new().route(
        "/v1/workers/{computer}/reset",
        get(|| async {
            (
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"error": "unavailable"})),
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
    )
    .with_reset_lost_window(Duration::from_millis(50));
    let client = SupervisorClient::new(&config).unwrap();
    let mut tracking = ResetTracking {
        op_id: Id::new(),
        computer,
        command: Id::new(),
        result: serde_json::json!({}),
        before: 0,
        target: Some(1),
        started: tokio::time::Instant::now() - Duration::from_millis(60),
        unreadable_since: Some(tokio::time::Instant::now() - Duration::from_millis(60)),
        none_since: None,
        saw_running: false,
        foreground: false,
        confirmed_complete: false,
    };

    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Failed(ResetError::Definitive(message))
            if message.contains("lost the reset")
    ));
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
        ResetTracking {
            op_id,
            computer,
            command: Id::new(),
            result: serde_json::json!({}),
            before: 0,
            target: Some(1),
            started: tokio::time::Instant::now(),
            unreadable_since: None,
            none_since: None,
            saw_running: false,
            foreground: false,
            confirmed_complete: false,
        },
    );
    let process = SharedRuntime::default();

    assert!(runtime.delete(computer, &process).await.is_err());
    assert!(runtime.resets.lock().unwrap().contains_key(&op_id));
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
        ResetTracking {
            op_id,
            computer,
            command: Id::new(),
            result: serde_json::json!({}),
            before: 0,
            target: Some(1),
            started: tokio::time::Instant::now(),
            unreadable_since: None,
            none_since: None,
            saw_running: true,
            foreground: false,
            confirmed_complete: false,
        },
    );
    let process = SharedRuntime::default();
    process.lock().unwrap().begin_reset(computer);

    runtime.delete(computer, &process).await.unwrap();

    assert!(runtime.resets.lock().unwrap().is_empty());
    assert!(!process.lock().unwrap().is_resetting(computer));
}

#[tokio::test]
async fn a_conflicting_reset_post_is_a_definitive_rejection() {
    let computer = Id::new();
    let app = Router::new()
        .route(
            "/v1/workers/{computer}/reset",
            post(|| async {
                (
                    axum::http::StatusCode::CONFLICT,
                    Json(json!({"error": "stop the Worker before reset"})),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}/reset",
            get(|| async { Json(json!({"state": "none", "generation": 0})) }),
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
    let client = SupervisorClient::new(&config).unwrap();

    let error = client.reset(computer, 0).await.unwrap_err();
    assert!(matches!(error, ResetError::Definitive(_)), "{error:?}");
    assert!(error.message().contains("409"), "{error}");
}

#[tokio::test]
async fn a_timed_out_reset_post_hands_off_without_confirming_old_complete() {
    let computer = Id::new();
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::clone(&release);
    let reads = Arc::new(AtomicUsize::new(0));
    let read_count = Arc::clone(&reads);
    let app = Router::new()
        .route(
            "/v1/workers/{computer}/reset",
            post(move || {
                let gate = Arc::clone(&gate);
                async move {
                    gate.notified().await;
                    axum::http::StatusCode::NO_CONTENT
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/reset",
            get(move || {
                let read_count = Arc::clone(&read_count);
                async move {
                    let generation = if read_count.fetch_add(1, Ordering::SeqCst) == 0 {
                        0
                    } else {
                        1
                    };
                    Json(json!({"state": "complete", "generation": generation}))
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
    let mut client = SupervisorClient::new(&config).unwrap();
    // The status read answers immediately; only the reset POST blocks.
    // Keep the client timeout well above a loaded host's status read and
    // far below the blocked POST, so the test observes the timeout it
    // names rather than a slow first read.
    client.set_http(Arc::new(
        reqwest::Client::builder()
            .timeout(Duration::from_millis(250))
            .build()
            .unwrap(),
    ));

    let error = tokio::time::timeout(Duration::from_secs(1), client.reset(computer, 0))
        .await
        .expect("the reset status poll finishes")
        .unwrap_err();
    assert!(matches!(error, ResetError::Unknown(_)), "{error:?}");
    release.notify_one();
}

#[tokio::test]
async fn an_old_complete_generation_does_not_confirm_a_new_reset() {
    let computer = Id::new();
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::clone(&release);
    let app = Router::new()
        .route(
            "/v1/workers/{computer}/reset",
            post(move || {
                let gate = Arc::clone(&gate);
                async move {
                    gate.notified().await;
                    axum::http::StatusCode::NO_CONTENT
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/reset",
            get(|| async { Json(json!({"state": "complete", "generation": 0})) }),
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
    let mut client = SupervisorClient::new(&config).unwrap();
    client.set_http(Arc::new(
        reqwest::Client::builder()
            .timeout(Duration::from_millis(25))
            .build()
            .unwrap(),
    ));

    let error = tokio::time::timeout(Duration::from_secs(1), client.reset(computer, 0))
        .await
        .expect("the reset poll reaches its deadline")
        .unwrap_err();
    assert!(matches!(error, ResetError::Unknown(_)), "{error:?}");
    release.notify_one();
}

#[tokio::test]
async fn a_temporary_reset_status_failure_is_retried() {
    let computer = Id::new();
    let reads = Arc::new(AtomicUsize::new(0));
    let read_count = Arc::clone(&reads);
    let app = Router::new()
        .route(
            "/v1/workers/{computer}/reset",
            post(|| async {
                (
                    axum::http::StatusCode::ACCEPTED,
                    Json(json!({"generation": 1})),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}/reset",
            get(move || {
                let read_count = Arc::clone(&read_count);
                async move {
                    let read = read_count.fetch_add(1, Ordering::SeqCst);
                    match read {
                        0 => (
                            axum::http::StatusCode::OK,
                            Json(json!({"state": "none", "generation": 0})),
                        ),
                        1 | 2 => (
                            axum::http::StatusCode::BAD_GATEWAY,
                            Json(json!({"error": "temporary"})),
                        ),
                        _ => (
                            axum::http::StatusCode::OK,
                            Json(json!({"state": "complete", "generation": 1})),
                        ),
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
    )
    .with_reset_lost_window(Duration::from_secs(1));
    let client = SupervisorClient::new(&config).unwrap();

    client.reset(computer, 0).await.unwrap();
}

#[tokio::test]
async fn a_lost_reset_post_hands_off_for_manager_recovery() {
    let computer = Id::new();
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::clone(&release);
    let app = Router::new()
        .route(
            "/v1/workers/{computer}/reset",
            post(move || {
                let gate = Arc::clone(&gate);
                async move {
                    gate.notified().await;
                    axum::http::StatusCode::NO_CONTENT
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/reset",
            get(|| async { Json(json!({"state": "none", "generation": 0})) }),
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
    let mut client = SupervisorClient::new(&config).unwrap();
    // The gate holds only the reset POST. Leave enough budget for the
    // preceding status GET on a loaded CI runner while still timing out
    // the POST that never answers.
    client.set_http(Arc::new(
        reqwest::Client::builder()
            .timeout(Duration::from_millis(250))
            .build()
            .unwrap(),
    ));

    let error = client.reset(computer, 0).await.unwrap_err();
    assert!(matches!(error, ResetError::Unknown(_)), "{error:?}");
    release.notify_one();
}

#[tokio::test]
async fn transient_supervisor_statuses_retry_and_terminal_errors_keep_their_body() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let starts = Arc::new(AtomicUsize::new(0));
    let stops = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&attempts);
    let counted_starts = Arc::clone(&starts);
    let counted_stops = Arc::clone(&stops);
    let app = Router::new().route(
        "/v1/workers/{computer}/{action}",
        post(
            move |axum::extract::Path((_computer, action)): axum::extract::Path<(Id, String)>| {
                let counted = Arc::clone(&counted);
                let counted_starts = Arc::clone(&counted_starts);
                let counted_stops = Arc::clone(&counted_stops);
                async move {
                    counted.fetch_add(1, Ordering::SeqCst);
                    match action.as_str() {
                        "start" => {
                            let attempt = counted_starts.fetch_add(1, Ordering::SeqCst);
                            if attempt == 0 {
                                (
                                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                                    Json(json!({"error": "not ready"})),
                                )
                            } else if attempt == 2 {
                                (
                                    axum::http::StatusCode::CONFLICT,
                                    Json(json!({"error": "epoch is stale"})),
                                )
                            } else {
                                (axum::http::StatusCode::NO_CONTENT, Json(json!({})))
                            }
                        }
                        "stop" if counted_stops.fetch_add(1, Ordering::SeqCst) == 0 => (
                            axum::http::StatusCode::TOO_MANY_REQUESTS,
                            Json(json!({"error": "at capacity"})),
                        ),
                        _ => (axum::http::StatusCode::NO_CONTENT, Json(json!({}))),
                    }
                }
            },
        ),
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
    let client = SupervisorClient::new(&config).unwrap();
    let computer = Id::new();

    client.start(computer, 3).await.unwrap();
    client.stop(computer, 3).await.unwrap();
    let conflict = client.start(computer, 3).await.unwrap_err().into_message();
    assert!(conflict.contains("409"), "{conflict}");
    assert!(conflict.contains("epoch is stale"), "{conflict}");
    assert_eq!(attempts.load(Ordering::SeqCst), 5);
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
