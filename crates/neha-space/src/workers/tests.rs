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
    CreateOutcome, DemandKind, ResetTracking, SupervisorClient, WorkerConfig, WorkerPhase,
    WorkerRuntime, build_http_client, stop_space_workers,
};
use crate::computer_link::ComputerLinks;
use crate::screens::Screens;
use crate::space::workers::{computer_active, snapshot, workspace_path};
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
            .claim_command(command, "reset")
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

    runtime.reconcile_reset(&server, computer).await;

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

/// A `404` reset read names a missing Worker instead of an unreadable
/// Supervisor, so the caller can skip polling a Job that does not exist.
#[tokio::test]
async fn a_missing_worker_is_a_distinct_reset_status() {
    let app = Router::new().route(
        "/v1/workers/{computer}/reset",
        get(|| async {
            (
                axum::http::StatusCode::NOT_FOUND,
                Json(json!({"error": "the Worker does not exist"})),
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
        Duration::from_secs(600),
    );
    let client = SupervisorClient::new(&config).unwrap();

    assert!(matches!(
        client.reset_status(Id::new()).await,
        Err(ResetStatusError::NotFound)
    ));
}

/// The Watcher idle window defaults to one minute and can never exceed the
/// interactive window it is a shorter form of.
#[test]
fn a_watcher_idle_defaults_to_one_minute_and_clamps_to_the_idle_window() {
    let config = WorkerConfig::from_supervisor_url_lookup("http://127.0.0.1:9".into(), |name| {
        (name == "NEHA_WORKER_SUPERVISOR_TOKEN").then(|| "secret".into())
    });
    assert_eq!(config.watcher_idle, Duration::from_secs(60));
    assert_eq!(config.idle, Duration::from_secs(600));

    // A configured Watcher window longer than the interactive one is clamped:
    // a silent check may never keep a Worker up longer than real work would.
    let config =
        WorkerConfig::from_supervisor_url_lookup("http://127.0.0.1:9".into(), |name| match name {
            "NEHA_WORKER_IDLE_SECONDS" => Some("30".into()),
            "NEHA_WORKER_WATCHER_IDLE_SECONDS" => Some("900".into()),
            _ => None,
        });
    assert_eq!(config.idle, Duration::from_secs(30));
    assert_eq!(config.watcher_idle, Duration::from_secs(30));

    // A shorter Watcher window is kept as configured.
    let config = WorkerConfig::from_supervisor_url_lookup("http://127.0.0.1:9".into(), |name| {
        (name == "NEHA_WORKER_WATCHER_IDLE_SECONDS").then(|| "15".into())
    });
    assert_eq!(config.watcher_idle, Duration::from_secs(15));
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
