//! Unit tests for the Worker Supervisor HTTP client and configuration.
//!
//! They script a real local HTTP Supervisor and verify request construction,
//! retry classification, reset polling, and configuration defaults without
//! starting a Space runtime.

use std::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::Router;
use axum::http::{HeaderMap, Uri};
use axum::response::IntoResponse as _;
use axum::routing::{delete, get, post};
use neha::id::Id;
use serde_json::{Value, json};

use crate::{
    CancelArchiveOutcome, CapacityPressure, CapacitySnapshot, ResetError, ResetPoll,
    ResetPostOutcome, ResetStatusError, ResetTracking, StartError, StartOutcome, StartPriority,
    StartWorkerRequest, SupervisorClient, WorkerConfig, build_http_client, stop_space_workers,
};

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

#[tokio::test]
async fn a_hosted_worker_names_its_space() {
    let supervisor = crate::test_support::FakeSupervisor::start().await;
    let space = "01a22190-0000-7000-8000-000000000000";
    let config = supervisor
        .config("secret", std::time::Duration::from_secs(1))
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
    let calls = supervisor.calls();
    assert_eq!(calls.len(), 1);
    let body = calls[0].body.as_ref().expect("create request body");
    assert_eq!(body["space_id"], json!(space));
    assert_eq!(body["public_host"], json!("work.neha.test"));
    assert_eq!(body["image"], json!("neha-worker:v11"));
    assert_eq!(
        body["workspace"],
        json!(format!("spaces/{space}/workspaces/{computer}"))
    );
    assert_eq!(calls[0].epoch, "0");
}

/// A Supervisor `Recreate` roll leaves no listening socket for several
/// seconds. Both `send` and `post_reset` must retry connect refusals across
/// the configured retry budget, and the production budget must span a real
/// restart window without slowing down tests.
#[tokio::test]
async fn a_refused_supervisor_connection_takes_the_transient_retry() {
    assert!(
        crate::config::ConnectRetryPolicy::production().budget >= Duration::from_secs(10),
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
    use neha::clock::{Clock, ManualClock};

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
                            [(axum::http::header::RETRY_AFTER, "2")],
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
    let clock = Arc::new(ManualClock::default());
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    );
    let client = SupervisorClient::new(&config)
        .unwrap()
        .with_clock(Arc::clone(&clock) as Arc<dyn Clock>);

    let task = tokio::spawn(async move { client.reset(computer, 0).await });
    clock.wait_for_registrations(1).await;
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    clock.advance(Duration::from_secs(1));
    tokio::task::yield_now().await;
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "client must honor RFC 9110 integer Retry-After seconds before retrying"
    );
    clock.advance(Duration::from_secs(1));
    task.await.unwrap().unwrap();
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
        target: Some(1),
        ..ResetTracking::new(0)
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

#[tokio::test]
async fn a_brief_read_failure_does_not_release_a_long_running_reset() {
    use neha::clock::{Clock, ManualClock};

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
    let clock = Arc::new(ManualClock::default());
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    )
    .with_reset_lost_window(Duration::from_millis(50));
    let client = SupervisorClient::new(&config)
        .unwrap()
        .with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
    let mut tracking = ResetTracking {
        target: Some(1),
        ..ResetTracking::new_at(0, clock.monotonic_now())
    };

    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Pending
    ));
    clock.advance(Duration::from_millis(100));
    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Unavailable
    ));
    clock.advance(Duration::from_millis(100));
    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Pending
    ));
    clock.advance(Duration::from_millis(100));
    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Complete
    ));
}

#[tokio::test]
async fn persistent_unreadable_reset_state_is_released_as_lost() {
    use neha::clock::{Clock, ManualClock};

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
    let clock = Arc::new(ManualClock::default());
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    )
    .with_reset_lost_window(Duration::from_millis(50));
    let client = SupervisorClient::new(&config)
        .unwrap()
        .with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
    let started = clock.monotonic_now();
    clock.advance(Duration::from_millis(60));
    let mut tracking = ResetTracking {
        before: 0,
        target: Some(1),
        started,
        unreadable_since: Some(started),
        none_since: None,
        not_found_since: None,
        saw_running: false,
    };

    let task = tokio::spawn({
        let clock = Arc::clone(&clock);
        async move {
            for i in 1..=3 {
                clock.wait_for_registrations(i).await;
                clock.advance(Duration::from_secs(1));
            }
        }
    });
    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Failed(ResetError::Definitive(message))
            if message.contains("lost the reset")
    ));
    task.await.unwrap();
}

#[tokio::test]
async fn a_running_reset_fails_at_its_total_limit_but_tolerates_unavailable_reads_before_it() {
    use neha::clock::{Clock, ManualClock};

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
                    )
                        .into_response(),
                    _ => (
                        axum::http::StatusCode::BAD_GATEWAY,
                        Json(json!({"error": "temporarily unavailable"})),
                    )
                        .into_response(),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let clock = Arc::new(ManualClock::default());
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    )
    .with_reset_lost_window(Duration::from_millis(50))
    .with_reset_running_timeout(Duration::from_millis(100));
    let client = SupervisorClient::new(&config)
        .unwrap()
        .with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
    let mut tracking = ResetTracking {
        target: Some(1),
        ..ResetTracking::new_at(0, clock.monotonic_now())
    };

    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Pending
    ));
    // Past the short lost window but still inside the running limit, an
    // unreadable Supervisor does not release a reset that was seen running.
    clock.advance(Duration::from_millis(60));
    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Unavailable
    ));
    // At the total running limit the reset can no longer make progress.
    clock.advance(Duration::from_millis(50));
    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Failed(ResetError::Definitive(message))
            if message.contains("did not finish")
    ));
}

#[tokio::test]
async fn consecutive_not_found_after_running_fails_after_the_lost_window() {
    use neha::clock::{Clock, ManualClock};

    let computer = Id::new();
    let reads = Arc::new(AtomicUsize::new(0));
    let read_count = Arc::clone(&reads);
    let app = Router::new().route(
        "/v1/workers/{computer}/reset",
        get(move || {
            let read_count = Arc::clone(&read_count);
            async move {
                match read_count.fetch_add(1, Ordering::SeqCst) {
                    0 | 2 => (
                        axum::http::StatusCode::OK,
                        Json(json!({"state": "running", "generation": 1})),
                    )
                        .into_response(),
                    _ => (
                        axum::http::StatusCode::NOT_FOUND,
                        Json(json!({"error": "not found"})),
                    )
                        .into_response(),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    let clock = Arc::new(ManualClock::default());
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    )
    .with_reset_lost_window(Duration::from_millis(50));
    let client = SupervisorClient::new(&config)
        .unwrap()
        .with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
    let mut tracking = ResetTracking {
        target: Some(1),
        ..ResetTracking::new_at(0, clock.monotonic_now())
    };

    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Pending
    ));
    // One not-found read is not yet the lost window.
    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Unavailable
    ));
    // A running read in between resets the consecutive not-found window.
    clock.advance(Duration::from_millis(20));
    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Pending
    ));
    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Unavailable
    ));
    clock.advance(Duration::from_millis(60));
    assert!(matches!(
        client.poll_reset(computer, &mut tracking).await,
        ResetPoll::Failed(ResetError::Definitive(message))
            if message.contains("lost the reset")
    ));
}

#[test]
fn legacy_desktop_quota_and_ceiling_env_fallbacks_work_and_canonical_wins() {
    let from_pairs = |pairs: &[(&str, &str)]| {
        WorkerConfig::from_env_lookup(|name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| std::ffi::OsString::from(value))
        })
    };

    let legacy = from_pairs(&[
        ("NEHA_WORKER_SUPERVISOR_URL", "http://127.0.0.1:9000"),
        ("NEHA_DESKTOPS_PER_USER", "2"),
        ("NEHA_DESKTOPS_PER_SPACE", "6"),
        ("NEHA_MAX_DESKTOPS_PER_USER", "4"),
        ("NEHA_MAX_DESKTOPS_PER_SPACE", "12"),
    ])
    .unwrap()
    .unwrap();
    assert_eq!(legacy.desktop_limits(), (2, 6));
    assert_eq!(legacy.desktop_limit_ceilings(), (Some(4), Some(12)));

    let canonical_wins = from_pairs(&[
        ("NEHA_WORKER_SUPERVISOR_URL", "http://127.0.0.1:9000"),
        ("NEHA_HOSTED_COMPUTERS_PER_USER", "5"),
        ("NEHA_DESKTOPS_PER_USER", "1"),
        ("NEHA_HOSTED_COMPUTERS_PER_SPACE", "8"),
        ("NEHA_DESKTOPS_PER_SPACE", "2"),
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_USER", "7"),
        ("NEHA_MAX_DESKTOPS_PER_USER", "3"),
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE", "15"),
        ("NEHA_MAX_DESKTOPS_PER_SPACE", "4"),
    ])
    .unwrap()
    .unwrap();
    assert_eq!(canonical_wins.desktop_limits(), (5, 8));
    assert_eq!(canonical_wins.desktop_limit_ceilings(), (Some(7), Some(15)));

    let bad_legacy = from_pairs(&[
        ("NEHA_WORKER_SUPERVISOR_URL", "http://127.0.0.1:9000"),
        ("NEHA_MAX_DESKTOPS_PER_USER", "not-a-number"),
    ])
    .unwrap_err();
    assert!(
        bad_legacy.contains("NEHA_MAX_DESKTOPS_PER_USER"),
        "{bad_legacy}"
    );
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
    .with_reset_lost_window(Duration::from_secs(1))
    .with_reset_timeout(Duration::from_secs(1));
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
    })
    .unwrap();
    assert_eq!(config.watcher_idle, Duration::from_secs(60));
    assert_eq!(config.idle, Duration::from_secs(600));

    // A configured Watcher window longer than the interactive one is clamped:
    // a silent check may never keep a Worker up longer than real work would.
    let config =
        WorkerConfig::from_supervisor_url_lookup("http://127.0.0.1:9".into(), |name| match name {
            "NEHA_WORKER_IDLE_SECONDS" => Some("30".into()),
            "NEHA_WORKER_WATCHER_IDLE_SECONDS" => Some("900".into()),
            _ => None,
        })
        .unwrap();
    assert_eq!(config.idle, Duration::from_secs(30));
    assert_eq!(config.watcher_idle, Duration::from_secs(30));

    // A shorter Watcher window is kept as configured.
    let config = WorkerConfig::from_supervisor_url_lookup("http://127.0.0.1:9".into(), |name| {
        (name == "NEHA_WORKER_WATCHER_IDLE_SECONDS").then(|| "15".into())
    })
    .unwrap();
    assert_eq!(config.watcher_idle, Duration::from_secs(15));
}

fn worker_config_from(values: &[(&str, &str)]) -> Result<WorkerConfig, String> {
    WorkerConfig::from_supervisor_url_lookup("http://127.0.0.1:9".into(), |name| {
        values
            .iter()
            .find_map(|(key, value)| (*key == name).then(|| (*value).to_owned().into()))
    })
}

#[test]
fn desktop_limit_ceilings_keep_unconfigured_defaults_and_apply_the_space_implicit_user_limit() {
    let unconfigured = worker_config_from(&[]).unwrap();
    assert_eq!(unconfigured.desktop_limits(), (3, 10));
    assert_eq!(unconfigured.desktop_limit_ceilings(), (None, None));

    // Existing non-ceiling variables keep their permissive parse behavior.
    let compatible = worker_config_from(&[
        ("NEHA_HOSTED_COMPUTERS_PER_USER", "not-a-number"),
        ("NEHA_HOSTED_COMPUTERS_PER_SPACE", "0"),
    ])
    .unwrap();
    assert_eq!(compatible.desktop_limits(), (3, 0));
    assert_eq!(compatible.desktop_limit_ceilings(), (None, None));

    let space_only = worker_config_from(&[
        ("NEHA_HOSTED_COMPUTERS_PER_SPACE", "4"),
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE", "4"),
    ])
    .unwrap();
    assert_eq!(space_only.desktop_limits(), (3, 4));
    assert_eq!(space_only.desktop_limit_ceilings(), (Some(4), Some(4)));

    let user_only = worker_config_from(&[
        ("NEHA_HOSTED_COMPUTERS_PER_USER", "2"),
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_USER", "2"),
    ])
    .unwrap();
    assert_eq!(user_only.desktop_limit_ceilings(), (Some(2), None));

    let both = worker_config_from(&[
        ("NEHA_HOSTED_COMPUTERS_PER_USER", "2"),
        ("NEHA_HOSTED_COMPUTERS_PER_SPACE", "5"),
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_USER", "2"),
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE", "5"),
    ])
    .unwrap();
    assert_eq!(both.desktop_limit_ceilings(), (Some(2), Some(5)));
}

#[test]
fn desktop_limit_ceilings_reject_invalid_or_conflicting_startup_values() {
    for (name, value) in [
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_USER", "0"),
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_USER", "-1"),
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_USER", "one"),
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_USER", ""),
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE", "0"),
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE", "1.5"),
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE", "4294967296"),
    ] {
        let error = worker_config_from(&[(name, value)]).unwrap_err();
        assert!(error.contains(name), "{name}={value}: {error}");
    }

    let error = worker_config_from(&[
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_USER", "3"),
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE", "2"),
    ])
    .unwrap_err();
    assert!(
        error.contains("NEHA_MAX_HOSTED_COMPUTERS_PER_USER"),
        "{error}"
    );
    assert!(
        error.contains("NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE"),
        "{error}"
    );
}

#[test]
fn desktop_limit_ceilings_reject_defaults_above_the_platform_limit() {
    for (values, expected_variables) in [
        (
            vec![
                ("NEHA_MAX_HOSTED_COMPUTERS_PER_USER", "2"),
                ("NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE", "10"),
            ],
            [
                "NEHA_HOSTED_COMPUTERS_PER_USER",
                "NEHA_MAX_HOSTED_COMPUTERS_PER_USER",
            ],
        ),
        (
            vec![("NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE", "5")],
            [
                "NEHA_HOSTED_COMPUTERS_PER_SPACE",
                "NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE",
            ],
        ),
        (
            vec![("NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE", "2")],
            [
                "NEHA_HOSTED_COMPUTERS_PER_USER",
                "NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE",
            ],
        ),
    ] {
        let error = worker_config_from(&values).unwrap_err();
        for variable in expected_variables {
            assert!(error.contains(variable), "{values:?}: {error}");
        }
    }
}

#[tokio::test]
async fn a_start_carries_its_priority_fairness_group_and_queue_time() {
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let recorded = Arc::clone(&bodies);
    let app = Router::new().route(
        "/v1/workers/{computer}/start",
        post(move |Json(body): Json<Value>| {
            let recorded = Arc::clone(&recorded);
            async move {
                recorded.lock().unwrap().push(body);
                let mut response = axum::http::StatusCode::NO_CONTENT.into_response();
                response.headers_mut().insert(
                    "x-neha-capacity-pressure",
                    axum::http::HeaderValue::from_static("high"),
                );
                response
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
    let computer = Id::new();
    let request = StartWorkerRequest {
        priority: StartPriority::Unattended,
        fair_key: Some("owner-a".to_owned()),
        queued_since_ms: Some(1_700_000_000_000),
    };
    let outcome = client.start_with(computer, 4, &request).await.unwrap();
    assert_eq!(
        outcome,
        StartOutcome::Started {
            pressure: Some(CapacityPressure::High)
        }
    );
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["priority"], json!("unattended"));
    assert_eq!(bodies[0]["fair_key"], json!("owner-a"));
    assert_eq!(bodies[0]["queued_since_ms"], json!(1_700_000_000_000_u64));
}

#[tokio::test]
async fn a_queued_start_reports_its_retry_window_pressure_and_reason() {
    let app = Router::new().route(
        "/v1/workers/{computer}/start",
        post(|| async {
            (
                axum::http::StatusCode::ACCEPTED,
                Json(json!({
                    "status": "queued",
                    "retry_after_ms": 3000,
                    "pressure": "full",
                    "reason": "cluster_capacity",
                })),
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
    let client = SupervisorClient::new(&config).unwrap();
    let outcome = client.start(Id::new(), 0).await.unwrap();
    assert_eq!(
        outcome,
        StartOutcome::Queued {
            retry_after: Duration::from_millis(3000),
            pressure: CapacityPressure::Full,
            reason: Some("cluster_capacity".to_owned()),
        }
    );
}

#[tokio::test]
async fn a_full_queue_is_a_settled_refusal_after_one_request() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&attempts);
    let app = Router::new().route(
        "/v1/workers/{computer}/start",
        post(move || {
            let counted = Arc::clone(&counted);
            async move {
                counted.fetch_add(1, Ordering::SeqCst);
                (
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({
                        "code": "capacity_exhausted",
                        "error": "hosted compute queue is full",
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
    let client = SupervisorClient::new(&config).unwrap();
    let error = client.start(Id::new(), 0).await.unwrap_err();
    assert!(
        matches!(error, StartError::CapacityExhausted(_)),
        "{error:?}"
    );
    assert!(error.into_message().contains("queue is full"));
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "a full queue must not burn the transient retry budget"
    );
}

#[tokio::test]
async fn capacity_reads_a_snapshot_and_treats_a_missing_route_as_unknown() {
    let snapshot = CapacitySnapshot {
        active: 2,
        limit: Some(3),
        queued: 1,
        pressure: CapacityPressure::Full,
    };
    let expected = snapshot.clone();
    let app = Router::new().route(
        "/v1/capacity",
        get(move || {
            let snapshot = expected.clone();
            async move { Json(snapshot) }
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
    assert_eq!(client.capacity().await.unwrap(), Some(snapshot));

    let old_app = Router::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, old_app).into_future());
    let old_config = WorkerConfig::for_test(
        format!("http://{address}"),
        "secret",
        false,
        Duration::from_secs(1),
    );
    let old_client = SupervisorClient::new(&old_config).unwrap();
    assert_eq!(old_client.capacity().await.unwrap(), None);
}

#[tokio::test]
async fn an_unreadable_queued_answer_is_a_failure() {
    let app = Router::new().route(
        "/v1/workers/{computer}/start",
        post(|| async { (axum::http::StatusCode::ACCEPTED, "not json") }),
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
    let error = client.start(Id::new(), 0).await.unwrap_err();
    assert!(matches!(error, StartError::Failed(_)), "{error:?}");
}

#[tokio::test]
async fn a_queued_start_clamps_its_retry_window() {
    let retry_after_ms = Arc::new(AtomicU64::new(0));
    let served = Arc::clone(&retry_after_ms);
    let app = Router::new().route(
        "/v1/workers/{computer}/start",
        post(move || {
            let served = Arc::clone(&served);
            async move {
                (
                    axum::http::StatusCode::ACCEPTED,
                    Json(json!({
                        "status": "queued",
                        "retry_after_ms": served.load(Ordering::SeqCst),
                        "pressure": "full",
                        "reason": "capacity_limit",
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
    let client = SupervisorClient::new(&config).unwrap();
    let max = crate::client::QUEUE_RETRY_MAX;
    let min = crate::client::QUEUE_RETRY_MIN;
    for (raw, expected) in [
        (u64::MAX, max),
        (u64::MAX / 2, max),
        (30_001, max),
        (30_000, max),
        (29_999, Duration::from_millis(29_999)),
        (3_000, Duration::from_millis(3_000)),
        (2_000, Duration::from_millis(2_000)),
        (100, Duration::from_millis(100)),
        (99, min),
        (1, min),
        (0, min),
    ] {
        retry_after_ms.store(raw, Ordering::SeqCst);
        assert_eq!(
            client.start(Id::new(), 0).await.unwrap(),
            StartOutcome::Queued {
                retry_after: expected,
                pressure: CapacityPressure::Full,
                reason: Some("capacity_limit".to_owned()),
            },
            "retry_after_ms={raw}"
        );
    }
}

#[tokio::test]
async fn a_positional_array_is_neither_a_queued_answer_nor_a_capacity_snapshot() {
    let app = Router::new()
        .route(
            "/v1/workers/{computer}/start",
            post(|| async {
                (
                    axum::http::StatusCode::ACCEPTED,
                    Json(json!(["queued", 3000, "full", "capacity_limit"])),
                )
            }),
        )
        .route(
            "/v1/capacity",
            get(|| async { Json(json!([2, 3, 1, "full"])) }),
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
    let error = client.start(Id::new(), 0).await.unwrap_err();
    assert!(matches!(error, StartError::Failed(_)), "{error:?}");
    assert!(client.capacity().await.is_err());
}

#[tokio::test]
async fn archive_cancel_sends_the_generation_query_and_classifies_the_answer() {
    let answer = Arc::new(AtomicU16::new(204));
    let scripted = Arc::clone(&answer);
    let supervisor = crate::test_support::FakeSupervisor::builder()
        .on_archive_delete(move |_call| {
            let answer = Arc::clone(&scripted);
            async move {
                axum::http::StatusCode::from_u16(answer.load(Ordering::SeqCst))
                    .unwrap()
                    .into_response()
            }
        })
        .start()
        .await;
    let space = "01a22190-0000-7000-8000-000000000000";
    let config = supervisor
        .config("secret", Duration::from_secs(1))
        .with_space(space);
    let client = SupervisorClient::new(&config).unwrap();
    let computer = Id::new();

    assert_eq!(
        client.cancel_archive(computer, 9, 3).await,
        CancelArchiveOutcome::Cancelled
    );
    let call = supervisor.calls().pop().expect("one cancel request");
    assert_eq!(call.method, "DELETE");
    assert_eq!(call.path, format!("/v1/workers/{computer}/archive"));
    assert_eq!(call.authorization, "Bearer secret");
    assert_eq!(call.epoch, "9");
    assert!(
        call.query.split('&').any(|pair| pair == "generation=3"),
        "{}",
        call.query
    );
    assert!(
        call.query
            .split('&')
            .any(|pair| pair == format!("space_id={space}")),
        "{}",
        call.query
    );

    // A completed or moved archive: the caller must keep waiting.
    answer.store(409, Ordering::SeqCst);
    assert!(matches!(
        client.cancel_archive(computer, 9, 3).await,
        CancelArchiveOutcome::Refused(_)
    ));
    // An older Supervisor has no DELETE route.
    for status in [404, 405] {
        answer.store(status, Ordering::SeqCst);
        assert_eq!(
            client.cancel_archive(computer, 9, 3).await,
            CancelArchiveOutcome::Unsupported
        );
    }
    // Every other answer leaves the caller on its original polling path.
    for status in [400, 500] {
        answer.store(status, Ordering::SeqCst);
        assert!(
            matches!(
                client.cancel_archive(computer, 9, 3).await,
                CancelArchiveOutcome::Failed(_)
            ),
            "status={status}"
        );
    }
}
