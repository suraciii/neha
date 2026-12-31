//! Leader election, Standby forwarding, and failover tests against the mock API.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::response::Response;
use neha::cluster::CreateWorkerRequest;
use neha_supervisor_k8s::http::TaskRegistry;
use neha_supervisor_k8s::supervisor::REQUEST_BUDGET;
use neha_supervisor_k8s::{
    AppState, Config, Error, FORWARDED_HEADER, ShutdownBudget, Supervisor, SupervisorServer,
    router, serve_with_shutdown,
};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tower::ServiceExt as _;

use crate::mock::MockK8s;

const TOKEN: &str = "supervisor-secret";
const SPACE: &str = "01a22190-0000-7000-8000-000000000000";
const COMPUTER: &str = "01a22191-0000-7000-8000-000000000000";
const COMPUTER_2: &str = "01a22192-0000-7000-8000-000000000000";
const LEASE_NAME: &str = "neha-supervisor-leader";
const RENEW_INTERVAL: Duration = Duration::from_millis(40);
const WATCHDOG: Duration = Duration::from_millis(500);
const LEASE_TTL: Duration = Duration::from_secs(1);
const LEASE_REQUEST_TIMEOUT: Duration = Duration::from_millis(250);

/// One process-wide loopback HTTP client for leader-election tests.
///
/// Using an empty root cert store avoids reloading `/etc/ssl/certs` per test
/// while still failing closed on any HTTPS request.
fn http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
        reqwest::Client::builder()
            .tls_certs_only(std::iter::empty())
            .build()
            .expect("loopback HTTP client")
    });
    &CLIENT
}

struct Replica {
    id: &'static str,
    addr: SocketAddr,
    supervisor: Arc<Supervisor>,
    server: JoinHandle<()>,
}

struct PreparedReplica {
    id: &'static str,
    addr: SocketAddr,
    listener: tokio::net::TcpListener,
    supervisor: Arc<Supervisor>,
    app: axum::Router,
    registry: Arc<TaskRegistry>,
}

async fn prepare_replica(
    mock: &MockK8s,
    id: &'static str,
    clock: Option<Arc<AtomicI64>>,
    budget: Duration,
) -> PreparedReplica {
    prepare_replica_with_max_active(mock, id, clock, budget, None).await
}

async fn prepare_replica_with_max_active(
    mock: &MockK8s,
    id: &'static str,
    clock: Option<Arc<AtomicI64>>,
    budget: Duration,
    max_active: Option<usize>,
) -> PreparedReplica {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the Supervisor listener");
    let addr = listener.local_addr().expect("the listener has an address");
    let mut config = Config::new("neha-workers", TOKEN)
        .with_worker_image("worker:test")
        .with_runtime_class("kata")
        .with_space_url("http://neha-gateway.neha-system.svc.cluster.local")
        .with_public_host("neha.test")
        .with_leader_election(id, addr)
        .with_leader_timing(LEASE_TTL, RENEW_INTERVAL, WATCHDOG)
        .with_leader_request_timeout(LEASE_REQUEST_TIMEOUT);
    if let Some(max_active) = max_active {
        config = config.with_max_active(max_active);
    }
    let supervisor = Arc::new(match clock {
        Some(clock) => Supervisor::with_unix_clock(
            mock.client(),
            config,
            Arc::new(move || clock.load(Ordering::SeqCst)),
        ),
        None => Supervisor::new(mock.client(), config),
    });
    let registry = Arc::new(TaskRegistry::default());
    let state = Arc::new(AppState::with_limits_and_registry(
        Arc::clone(&supervisor),
        TOKEN,
        budget,
        64,
        Arc::clone(&registry),
    ));
    let app = router(state);
    supervisor.start_cache();
    supervisor.wait_cache_synced().await;
    PreparedReplica {
        id,
        addr,
        listener,
        supervisor,
        app,
        registry,
    }
}

impl Replica {
    async fn spawn(mock: &MockK8s, id: &'static str, clock: Option<Arc<AtomicI64>>) -> Self {
        Self::spawn_with_max_active(mock, id, clock, None).await
    }

    async fn spawn_with_max_active(
        mock: &MockK8s,
        id: &'static str,
        clock: Option<Arc<AtomicI64>>,
        max_active: Option<usize>,
    ) -> Self {
        let PreparedReplica {
            id,
            addr,
            listener,
            supervisor,
            app,
            registry: _,
        } = prepare_replica_with_max_active(mock, id, clock, REQUEST_BUDGET, max_active).await;
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            id,
            addr,
            supervisor,
            server,
        }
    }

    fn identity(&self) -> String {
        format!("{}@{}", self.id, self.addr)
    }
}

impl Drop for Replica {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn seed_lease(mock: &MockK8s) {
    mock.seed(
        "leases",
        json!({
            "metadata": { "name": LEASE_NAME, "namespace": "neha-system" },
            "spec": { "leaseDurationSeconds": 15 },
        }),
    );
}

fn lease_holder(mock: &MockK8s) -> Option<String> {
    mock.get("leases", LEASE_NAME)
        .and_then(|lease| lease["spec"]["holderIdentity"].as_str().map(str::to_owned))
}

fn lease_timestamp_now() -> String {
    serde_json::to_value(k8s_openapi::apimachinery::pkg::apis::meta::v1::MicroTime(
        k8s_openapi::jiff::Timestamp::now(),
    ))
    .expect("MicroTime serializes")
    .as_str()
    .expect("MicroTime is a string")
    .to_owned()
}

fn lease_reads(mock: &MockK8s) -> usize {
    mock.requests()
        .iter()
        .filter(|request| {
            request.method == "GET" && request.path.ends_with(&format!("/leases/{LEASE_NAME}"))
        })
        .count()
}

fn pod_name(computer: &str) -> String {
    format!("neha-worker-{computer}")
}

fn pvc_name(computer: &str) -> String {
    format!("neha-ws-{computer}")
}

fn worker_body(computer: &str) -> Value {
    json!({
        "computer": computer,
        "workspace": format!("spaces/{SPACE}/workspaces/{computer}"),
        "space_id": SPACE,
        "public_host": "work.neha.test",
        "token": "worker-token",
    })
}

fn create_request(computer: &str) -> CreateWorkerRequest {
    CreateWorkerRequest {
        computer: computer.to_owned(),
        workspace: neha::cluster::expected_workspace(computer, Some(SPACE)),
        space_id: Some(SPACE.to_owned()),
        public_host: Some("work.neha.test".to_owned()),
        token: "worker-token".to_owned(),
        image: None,
    }
}

#[derive(Clone, Copy, Default)]
struct Traffic {
    authorize: bool,
    epoch: Option<u64>,
    forwarded: bool,
}

impl Traffic {
    fn authorized(epoch: Option<u64>) -> Self {
        Self {
            authorize: true,
            epoch,
            forwarded: false,
        }
    }

    fn forwarded() -> Self {
        Self {
            authorize: true,
            epoch: None,
            forwarded: true,
        }
    }
}

async fn send(
    client: &reqwest::Client,
    method: Method,
    addr: SocketAddr,
    path: &str,
    traffic: Traffic,
    body: Option<Value>,
) -> reqwest::Response {
    let mut builder = client.request(method, format!("http://{addr}{path}"));
    if traffic.authorize {
        builder = builder.header("authorization", format!("Bearer {TOKEN}"));
    }
    if let Some(epoch) = traffic.epoch {
        builder = builder.header("x-neha-epoch", epoch.to_string());
    }
    if traffic.forwarded {
        builder = builder.header(FORWARDED_HEADER, "1");
    }
    if let Some(body) = body {
        builder = builder
            .header("content-type", "application/json")
            .body(serde_json::to_vec(&body).expect("request JSON"));
    }
    builder.send().await.expect("the Supervisor responds")
}

fn retry_after(response: &reqwest::Response) -> Option<&str> {
    response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
}

async fn wait_until(mut condition: impl FnMut() -> bool, what: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

async fn await_reached(reached: &Arc<Notify>) {
    tokio::time::timeout(Duration::from_secs(10), reached.notified())
        .await
        .expect("the mock barrier was reached");
}

async fn wait_for_leader(a: &Replica, b: &Replica) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let a_leader = a.supervisor.is_ready_leader();
        let b_leader = b.supervisor.is_ready_leader();
        assert!(
            !(a_leader && b_leader),
            "two replicas were ready Leaders at the same time"
        );
        if a_leader || b_leader {
            return a_leader;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no replica became a ready Leader"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

async fn wait_for_standby_forwarding(
    client: &reqwest::Client,
    standby: &Replica,
    path: &str,
) -> StatusCode {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let response = send(
            client,
            Method::GET,
            standby.addr,
            path,
            Traffic::authorized(None),
            None,
        )
        .await;
        let status = response.status();
        if status != StatusCode::SERVICE_UNAVAILABLE {
            return status;
        }
        assert_eq!(retry_after(&response), Some("1"));
        assert!(
            tokio::time::Instant::now() < deadline,
            "the Standby never forwarded a request to the Leader"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

async fn wait_for_capacity(
    client: &reqwest::Client,
    addr: SocketAddr,
    what: &str,
    ready: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let response = send(
            client,
            Method::GET,
            addr,
            "/v1/capacity",
            Traffic::authorized(None),
            None,
        )
        .await;
        let status = response.status();
        if status == StatusCode::OK {
            let text = response
                .text()
                .await
                .expect("the capacity body is readable");
            let body: Value = serde_json::from_str(&text).expect("capacity JSON");
            if ready(&body) {
                return body;
            }
        } else if status == StatusCode::SERVICE_UNAVAILABLE {
            assert_eq!(retry_after(&response), Some("1"));
        } else {
            panic!("unexpected capacity status {status}");
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

fn reset_status_path(computer: &str) -> String {
    format!("/v1/workers/{computer}/reset?space_id={SPACE}")
}

#[derive(Clone)]
struct FakeLeader {
    seen: Arc<Mutex<Option<SeenRequest>>>,
}

struct SeenRequest {
    method: String,
    path: String,
    authorization: Option<String>,
    epoch: Option<String>,
    forwarded: Option<String>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

async fn fake_leader(State(state): State<FakeLeader>, request: Request<Body>) -> Response {
    let (parts, body) = request.into_parts();
    let body = axum::body::to_bytes(body, 1024 * 1024)
        .await
        .expect("the fake Leader reads the body")
        .to_vec();
    let header = |name: &str| {
        parts
            .headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    *state.seen.lock().expect("the fake Leader state") = Some(SeenRequest {
        method: parts.method.to_string(),
        path: parts
            .uri
            .path_and_query()
            .map_or_else(|| "/".to_owned(), |query| query.as_str().to_owned()),
        authorization: header("authorization"),
        epoch: header("x-neha-epoch"),
        forwarded: header(FORWARDED_HEADER),
        headers: parts
            .headers
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    value.to_str().unwrap_or_default().to_owned(),
                )
            })
            .collect(),
        body,
    });
    let mut response = Response::new(Body::from(
        serde_json::to_vec(&json!({ "forwarded": true })).expect("fake Leader JSON"),
    ));
    *response.status_mut() = StatusCode::ACCEPTED;
    response
        .headers_mut()
        .append("x-fake-response", HeaderValue::from_static("one"));
    response
        .headers_mut()
        .append("x-fake-response", HeaderValue::from_static("two"));
    response
        .headers_mut()
        .insert("x-keep-response", HeaderValue::from_static("keep-me"));
    response
        .headers_mut()
        .insert("connection", HeaderValue::from_static("x-strip-response"));
    response
        .headers_mut()
        .insert("x-strip-response", HeaderValue::from_static("drop-me"));
    response
}

async fn oneshot_status(app: &axum::Router, path: &str) -> (StatusCode, Option<String>) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(path)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("router response");
    let status = response.status();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    (status, retry_after)
}

async fn oneshot_authorized_status(app: &axum::Router, path: &str) -> (StatusCode, Option<String>) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(path)
                .header("authorization", format!("Bearer {TOKEN}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("router response");
    let status = response.status();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    (status, retry_after)
}

#[tokio::test]
async fn single_replica_readyz_tracks_the_reflector_and_draining_without_a_lease() {
    let mock = MockK8s::new();
    let config = Config::new("neha-workers", TOKEN)
        .with_worker_image("worker:test")
        .with_runtime_class("kata")
        .with_space_url("http://neha-gateway.neha-system.svc.cluster.local")
        .with_public_host("neha.test");
    let supervisor = Arc::new(Supervisor::new(mock.client(), config));
    let registry = Arc::new(TaskRegistry::default());
    let state = Arc::new(AppState::with_limits_and_registry(
        Arc::clone(&supervisor),
        TOKEN,
        REQUEST_BUDGET,
        64,
        registry,
    ));
    let app = router(state);
    let (status, _) = oneshot_status(&app, "/readyz").await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "a single replica is not Ready before its reflectors sync"
    );
    supervisor.start_cache();
    supervisor.wait_cache_synced().await;
    let (status, _) = oneshot_status(&app, "/readyz").await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = oneshot_status(&app, "/healthz").await;
    assert_eq!(status, StatusCode::OK);
    supervisor.begin_draining();
    let (status, _) = oneshot_status(&app, "/readyz").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _) = oneshot_status(
        &app,
        &format!("/v1/workers/{COMPUTER}/reset?space_id={SPACE}"),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "authorization runs before the draining refusal"
    );
    let (status, retry_after) = oneshot_authorized_status(
        &app,
        &format!("/v1/workers/{COMPUTER}/reset?space_id={SPACE}"),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry_after.as_deref(), Some("1"));
    let (status, _) = oneshot_status(&app, "/healthz").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !mock
            .requests()
            .iter()
            .any(|request| request.path.contains("/leases")),
        "the single-replica mode must never touch the leader Lease"
    );
}

#[tokio::test]
async fn two_replicas_are_ready_and_a_standby_forwards_to_the_leader() {
    let mock = MockK8s::new();
    seed_lease(&mock);
    let a = Replica::spawn(&mock, "supervisor-a", None).await;
    let b = Replica::spawn(&mock, "supervisor-b", None).await;
    let tasks_a = a.supervisor.start_leader();
    let tasks_b = b.supervisor.start_leader();
    let client = http_client().clone();
    let a_is_leader = wait_for_leader(&a, &b).await;
    let (leader, standby) = if a_is_leader { (&a, &b) } else { (&b, &a) };

    for replica in [&a, &b] {
        let health = send(
            &client,
            Method::GET,
            replica.addr,
            "/healthz",
            Traffic::default(),
            None,
        )
        .await;
        assert_eq!(health.status(), StatusCode::OK);
        let ready = send(
            &client,
            Method::GET,
            replica.addr,
            "/readyz",
            Traffic::default(),
            None,
        )
        .await;
        assert_eq!(
            ready.status(),
            StatusCode::OK,
            "both Active and Standby must be Ready while synced and not draining"
        );
    }
    assert_eq!(
        lease_holder(&mock).as_deref(),
        Some(leader.identity().as_str())
    );

    // A create request to the Standby is transparently forwarded to the
    // Leader with its Authorization, epoch, method, and body intact.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut created = false;
    while tokio::time::Instant::now() < deadline {
        let response = send(
            &client,
            Method::POST,
            standby.addr,
            "/v1/workers",
            Traffic::authorized(Some(1)),
            Some(worker_body(COMPUTER)),
        )
        .await;
        if response.status() == StatusCode::CREATED {
            created = true;
            break;
        }
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(retry_after(&response), Some("1"));
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(
        created,
        "the Standby did not forward the create request to the Leader"
    );
    assert!(
        mock.get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_some()
    );

    // A request that already carries the anti-loop header is never forwarded
    // again by a Standby.
    let response = send(
        &client,
        Method::GET,
        standby.addr,
        &reset_status_path(COMPUTER),
        Traffic::forwarded(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry_after(&response), Some("1"));

    // The Leader does serve a request that arrived from another Supervisor.
    let response = send(
        &client,
        Method::GET,
        leader.addr,
        &reset_status_path(COMPUTER_2),
        Traffic::forwarded(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    tasks_a.shutdown(a.supervisor.leader()).await;
    tasks_b.shutdown(b.supervisor.leader()).await;
}

#[tokio::test]
async fn a_standby_forwards_capacity_and_a_queued_start_body_to_the_leader() {
    let mock = MockK8s::new();
    seed_lease(&mock);
    let a = Replica::spawn_with_max_active(&mock, "supervisor-a", None, Some(1)).await;
    let b = Replica::spawn_with_max_active(&mock, "supervisor-b", None, Some(1)).await;
    let tasks_a = a.supervisor.start_leader();
    let tasks_b = b.supervisor.start_leader();
    let a_is_leader = wait_for_leader(&a, &b).await;
    let (leader, standby) = if a_is_leader { (&a, &b) } else { (&b, &a) };
    let client = http_client().clone();
    let snapshot = wait_for_capacity(
        &client,
        standby.addr,
        "the Standby capacity forward",
        |body| body == &json!({ "active": 0, "limit": 1, "queued": 0, "pressure": "normal" }),
    )
    .await;
    assert_eq!(
        snapshot,
        json!({ "active": 0, "limit": 1, "queued": 0, "pressure": "normal" })
    );
    let unauthorized = send(
        &client,
        Method::GET,
        leader.addr,
        "/v1/capacity",
        Traffic::default(),
        None,
    )
    .await;
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    for computer in [COMPUTER, COMPUTER_2] {
        let created = send(
            &client,
            Method::POST,
            leader.addr,
            "/v1/workers",
            Traffic::authorized(Some(1)),
            Some(worker_body(computer)),
        )
        .await;
        assert_eq!(created.status(), StatusCode::CREATED);
    }
    let started = send(
        &client,
        Method::POST,
        leader.addr,
        &format!("/v1/workers/{COMPUTER}/start?space_id={SPACE}"),
        Traffic::authorized(Some(2)),
        Some(json!({ "priority": "interactive", "fair_key": "owner-a" })),
    )
    .await;
    assert_eq!(started.status(), StatusCode::NO_CONTENT);
    wait_for_capacity(&client, leader.addr, "the active Worker Pod", |body| {
        body == &json!({ "active": 1, "limit": 1, "queued": 0, "pressure": "full" })
    })
    .await;

    let queued = send(
        &client,
        Method::POST,
        standby.addr,
        &format!("/v1/workers/{COMPUTER_2}/start?space_id={SPACE}"),
        Traffic::authorized(Some(2)),
        Some(json!({
            "priority": "unattended",
            "fair_key": "owner-b",
            "queued_since_ms": 1_700_000_000_000_u64,
        })),
    )
    .await;
    assert_eq!(queued.status(), StatusCode::ACCEPTED);
    assert_eq!(
        queued
            .headers()
            .get("x-neha-capacity-pressure")
            .and_then(|value| value.to_str().ok()),
        Some("full")
    );
    let text = queued
        .text()
        .await
        .expect("the queued response body is readable");
    let body: Value = serde_json::from_str(&text).expect("the queued response is JSON");
    assert_eq!(
        body,
        json!({
            "status": "queued",
            "retry_after_ms": 2000,
            "pressure": "full",
            "reason": "capacity_limit",
        }),
        "a forwarded body makes the Leader answer a queue-capable 202, not a legacy 503"
    );
    assert!(mock.get("pods", &pod_name(COMPUTER_2)).is_none());
    assert_eq!(
        wait_for_capacity(&client, standby.addr, "the queued capacity", |body| {
            body["active"] == json!(1) && body["queued"] == json!(1)
        })
        .await,
        json!({ "active": 1, "limit": 1, "queued": 1, "pressure": "full" })
    );

    let stopped = send(
        &client,
        Method::POST,
        standby.addr,
        &format!("/v1/workers/{COMPUTER}/stop?space_id={SPACE}"),
        Traffic::authorized(Some(3)),
        None,
    )
    .await;
    assert_eq!(stopped.status(), StatusCode::NO_CONTENT);
    wait_for_capacity(&client, standby.addr, "the stopped Worker", |body| {
        body["active"] == json!(0)
    })
    .await;
    let resumed = send(
        &client,
        Method::POST,
        standby.addr,
        &format!("/v1/workers/{COMPUTER_2}/start?space_id={SPACE}"),
        Traffic::authorized(Some(3)),
        Some(json!({ "priority": "unattended", "fair_key": "owner-b" })),
    )
    .await;
    assert_eq!(resumed.status(), StatusCode::NO_CONTENT);
    assert!(mock.get("pods", &pod_name(COMPUTER_2)).is_some());

    tasks_a.shutdown(a.supervisor.leader()).await;
    tasks_b.shutdown(b.supervisor.leader()).await;
}

#[tokio::test]
async fn a_reset_status_waiting_on_a_lock_times_out_with_503() {
    let mock = MockK8s::new();
    let config = Config::new("neha-workers", TOKEN)
        .with_worker_image("worker:test")
        .with_runtime_class("kata")
        .with_space_url("http://neha-gateway.neha-system.svc.cluster.local")
        .with_public_host("neha.test");
    let supervisor = Arc::new(Supervisor::new(mock.client(), config));
    supervisor.start_cache();
    supervisor.wait_cache_synced().await;
    supervisor
        .create_worker(create_request(COMPUTER), 1)
        .await
        .expect("the Worker was created");
    let (reached, release) = mock.pause_before_intent_clear(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.start-intent",
    );
    let holder = Arc::clone(&supervisor);
    let start = tokio::spawn(async move { holder.start_worker(COMPUTER, Some(SPACE), 2).await });
    await_reached(&reached).await;
    let registry = Arc::new(TaskRegistry::default());
    let state = Arc::new(AppState::with_limits_and_registry(
        Arc::clone(&supervisor),
        TOKEN,
        Duration::from_millis(100),
        64,
        Arc::clone(&registry),
    ));
    let app = router(state);
    let started = tokio::time::Instant::now();
    let (status, retry_after) = oneshot_authorized_status(&app, &reset_status_path(COMPUTER)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry_after.as_deref(), Some("5"));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "reset_status must return within its request budget"
    );
    release.notify_one();
    start
        .await
        .expect("the start task joins")
        .expect("the start completes after the barrier");
    assert_eq!(registry.drain(Duration::from_secs(2)).await, 0);
}

#[tokio::test]
async fn a_shutdown_deadline_aborts_locked_reads_and_releases_the_lease() {
    let mock = MockK8s::new();
    seed_lease(&mock);
    let PreparedReplica {
        id: _,
        addr,
        listener,
        supervisor,
        app,
        registry,
    } = prepare_replica(&mock, "supervisor-a", None, Duration::from_secs(30)).await;
    let identity = format!("supervisor-a@{addr}");
    let tasks = supervisor.start_leader();
    let (signal_tx, signal_rx) = tokio::sync::oneshot::channel::<()>();
    let server_supervisor = Arc::clone(&supervisor);
    let server = tokio::spawn(async move {
        serve_with_shutdown(
            SupervisorServer {
                listener,
                app,
                supervisor: server_supervisor,
                registry,
                leader_tasks: Some(tasks),
                reconciliation: None,
                budget: ShutdownBudget {
                    http_grace: Duration::from_millis(200),
                    registry_drain: Duration::from_millis(200),
                    overall: Duration::from_millis(500),
                },
            },
            async move {
                let _ = signal_rx.await;
            },
        )
        .await
    });
    wait_until(|| supervisor.is_ready_leader(), "the Leader").await;
    assert_eq!(lease_holder(&mock).as_deref(), Some(identity.as_str()));
    supervisor
        .create_worker(create_request(COMPUTER), 1)
        .await
        .expect("the Worker was created");
    let (reached, release) = mock.pause_before_intent_clear(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.start-intent",
    );
    let client = http_client().clone();
    let start_client = client.clone();
    let start_request = tokio::spawn(async move {
        start_client
            .post(format!(
                "http://{addr}/v1/workers/{COMPUTER}/start?space_id={SPACE}"
            ))
            .header("authorization", format!("Bearer {TOKEN}"))
            .header("x-neha-epoch", "2")
            .send()
            .await
    });
    await_reached(&reached).await;
    let reset_client = client.clone();
    let reset_request = tokio::spawn(async move {
        reset_client
            .get(format!(
                "http://{addr}/v1/workers/{COMPUTER}/reset?space_id={SPACE}"
            ))
            .header("authorization", format!("Bearer {TOKEN}"))
            .send()
            .await
    });
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
    let started = tokio::time::Instant::now();
    signal_tx.send(()).expect("the shutdown signal");
    let report = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("the server task finishes")
        .expect("the server task joins")
        .expect("the server result");
    assert!(
        report.http_timed_out,
        "the hung reset_status and mutation must hit the HTTP shutdown deadline"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "shutdown must stay bounded, took {:?}",
        started.elapsed()
    );
    assert!(
        lease_holder(&mock).is_none(),
        "shutdown must release the Lease despite the hung handlers"
    );
    assert!(!supervisor.is_ready_leader());
    release.notify_one();
    start_request.abort();
    reset_request.abort();
    let _ = start_request.await;
    let _ = reset_request.await;
}

#[tokio::test]
async fn a_delayed_claim_response_does_not_promote_the_old_claimant() {
    let mock = MockK8s::new();
    seed_lease(&mock);
    let (reached, release) = mock.pause_after_update("leases", LEASE_NAME);
    let a = Replica::spawn(&mock, "supervisor-a", None).await;
    let tasks_a = a.supervisor.start_leader();
    await_reached(&reached).await;
    assert_eq!(lease_holder(&mock).as_deref(), Some(a.identity().as_str()));
    assert!(!a.supervisor.is_ready_leader());
    // The delayed response times out; keep this claimant from renewing so the
    // Lease expires and the second replica can take over.
    mock.deny_updates_for_holder(&a.identity());
    let b = Replica::spawn(&mock, "supervisor-b", None).await;
    let tasks_b = b.supervisor.start_leader();
    wait_until(
        || b.supervisor.is_ready_leader(),
        "the new Leader after the expired claim",
    )
    .await;
    assert_eq!(lease_holder(&mock).as_deref(), Some(b.identity().as_str()));
    assert!(!a.supervisor.is_ready_leader());

    release.notify_one();
    let reads = lease_reads(&mock);
    wait_until(
        || lease_reads(&mock) >= reads + 2,
        "the old claimant's Lease polling after the late response",
    )
    .await;
    assert!(!a.supervisor.is_ready_leader());
    assert_eq!(lease_holder(&mock).as_deref(), Some(b.identity().as_str()));
    tasks_a.shutdown(a.supervisor.leader()).await;
    assert_eq!(lease_holder(&mock).as_deref(), Some(b.identity().as_str()));
    tasks_b.shutdown(b.supervisor.leader()).await;
}

#[tokio::test]
async fn a_delayed_renew_response_does_not_extend_the_watchdog() {
    let mock = MockK8s::new();
    seed_lease(&mock);
    let a = Replica::spawn(&mock, "supervisor-a", None).await;
    let tasks_a = a.supervisor.start_leader();
    wait_until(|| a.supervisor.is_ready_leader(), "the Leader").await;
    let b = Replica::spawn(&mock, "supervisor-b", None).await;
    let tasks_b = b.supervisor.start_leader();
    let (reached, release) = mock.pause_after_update("leases", LEASE_NAME);
    await_reached(&reached).await;
    mock.deny_updates_for_holder(&a.identity());
    wait_until(
        || !a.supervisor.is_ready_leader(),
        "the watchdog to demote the Leader whose renew response is late",
    )
    .await;
    assert!(!a.supervisor.is_ready_leader());

    let now = lease_timestamp_now();
    mock.update_spec(
        "leases",
        LEASE_NAME,
        json!({
            "holderIdentity": b.identity(),
            "leaseDurationSeconds": LEASE_TTL.as_secs(),
            "acquireTime": now,
            "renewTime": now,
        }),
    );
    wait_until(
        || b.supervisor.is_ready_leader(),
        "the second replica to become the Leader",
    )
    .await;
    release.notify_one();
    let reads = lease_reads(&mock);
    wait_until(
        || lease_reads(&mock) >= reads + 2,
        "the old Leader's Lease polling after the late renew response",
    )
    .await;
    assert!(!a.supervisor.is_ready_leader());
    assert_eq!(lease_holder(&mock).as_deref(), Some(b.identity().as_str()));
    tasks_a.shutdown(a.supervisor.leader()).await;
    assert_eq!(lease_holder(&mock).as_deref(), Some(b.identity().as_str()));
    tasks_b.shutdown(b.supervisor.leader()).await;
}

#[tokio::test]
async fn releasing_the_lease_retries_after_a_conflict() {
    let mock = MockK8s::new();
    seed_lease(&mock);
    let a = Replica::spawn(&mock, "supervisor-a", None).await;
    let tasks = a.supervisor.start_leader();
    wait_until(|| a.supervisor.is_ready_leader(), "the Leader").await;
    assert_eq!(lease_holder(&mock).as_deref(), Some(a.identity().as_str()));
    mock.conflict_next_update("leases");
    let started = tokio::time::Instant::now();
    tasks.shutdown(a.supervisor.leader()).await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the retrying release must stay within its timeout"
    );
    assert!(
        lease_holder(&mock).is_none(),
        "the release must retry a CAS conflict and clear the holder"
    );
}

#[tokio::test]
async fn a_standby_forwards_with_the_anti_loop_header_and_original_headers() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the fake Leader");
    let fake_addr = listener.local_addr().expect("the fake Leader address");
    let seen = Arc::new(Mutex::new(None));
    let fake = axum::Router::new()
        .fallback(fake_leader)
        .with_state(FakeLeader {
            seen: Arc::clone(&seen),
        });
    let fake_server = tokio::spawn(async move {
        let _ = axum::serve(listener, fake).await;
    });
    let mock = MockK8s::new();
    let timestamp = lease_timestamp_now();
    mock.seed(
        "leases",
        json!({
            "metadata": { "name": LEASE_NAME, "namespace": "neha-system" },
            "spec": {
                "holderIdentity": format!("fake-leader@{fake_addr}"),
                "leaseDurationSeconds": 15,
                "acquireTime": timestamp,
                "renewTime": timestamp,
            },
        }),
    );
    let a = Replica::spawn(&mock, "supervisor-a", None).await;
    let tasks = a.supervisor.start_leader();
    let client = http_client().clone();
    let body = worker_body(COMPUTER);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let response = send(
            &client,
            Method::POST,
            a.addr,
            "/v1/workers",
            Traffic::authorized(Some(7)),
            Some(body.clone()),
        )
        .await;
        if response.status() == StatusCode::ACCEPTED {
            break;
        }
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(retry_after(&response), Some("1"));
        assert!(
            tokio::time::Instant::now() < deadline,
            "the Standby never forwarded to the observed Leader"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    *seen.lock().expect("the fake Leader state") = None;
    let mut headers = HeaderMap::new();
    headers.insert(
        "authorization",
        format!("Bearer {TOKEN}").parse().expect("header value"),
    );
    headers.insert("x-neha-epoch", "7".parse().expect("header value"));
    headers.append("x-multi", "first".parse().expect("header value"));
    headers.append("x-multi", "second".parse().expect("header value"));
    headers.append("connection", "x-hop".parse().expect("header value"));
    headers.append("x-hop", "drop-me".parse().expect("header value"));
    headers.append("x-keep", "kept".parse().expect("header value"));
    headers.insert(
        "content-type",
        "application/json".parse().expect("header value"),
    );
    let response = client
        .post(format!("http://{}/v1/workers", a.addr))
        .headers(headers)
        .body(serde_json::to_vec(&body).expect("request JSON"))
        .send()
        .await
        .expect("forwarded request");
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let response_multi: Vec<&str> = response
        .headers()
        .get_all("x-fake-response")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect();
    assert_eq!(response_multi, vec!["one", "two"]);
    assert_eq!(
        response
            .headers()
            .get("x-keep-response")
            .and_then(|value| value.to_str().ok()),
        Some("keep-me")
    );
    assert!(
        response.headers().get("x-strip-response").is_none(),
        "the response hop-by-hop header named by Connection must be stripped"
    );
    let captured = seen
        .lock()
        .expect("the fake Leader state")
        .take()
        .expect("the fake Leader received a request");
    assert_eq!(captured.method, "POST");
    assert_eq!(captured.path, "/v1/workers");
    assert_eq!(
        captured.authorization.as_deref(),
        Some(format!("Bearer {TOKEN}").as_str())
    );
    assert_eq!(captured.epoch.as_deref(), Some("7"));
    assert_eq!(captured.forwarded.as_deref(), Some("1"));
    let forwarded_multi: Vec<&str> = captured
        .headers
        .iter()
        .filter(|(name, _)| name == "x-multi")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(forwarded_multi, vec!["first", "second"]);
    assert!(
        !captured.headers.iter().any(|(name, _)| name == "x-hop"),
        "the request hop-by-hop header named by Connection must be stripped"
    );
    assert!(
        captured
            .headers
            .iter()
            .any(|(name, value)| name == "x-keep" && value == "kept")
    );
    assert_eq!(
        captured.body,
        serde_json::to_vec(&body).expect("request JSON")
    );
    tasks.shutdown(a.supervisor.leader()).await;
    fake_server.abort();
}

#[tokio::test]
async fn a_missing_lease_retries_without_creating_it_and_returns_retryable_503() {
    let mock = MockK8s::new();
    let a = Replica::spawn(&mock, "supervisor-a", None).await;
    let tasks = a.supervisor.start_leader();
    wait_until(|| lease_reads(&mock) >= 1, "the first Lease read").await;
    let client = http_client().clone();

    let ready = send(
        &client,
        Method::GET,
        a.addr,
        "/readyz",
        Traffic::default(),
        None,
    )
    .await;
    assert_eq!(
        ready.status(),
        StatusCode::OK,
        "a synced Standby is Ready even while no Leader exists"
    );
    let response = send(
        &client,
        Method::POST,
        a.addr,
        "/v1/workers",
        Traffic::authorized(Some(1)),
        Some(worker_body(COMPUTER)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry_after(&response), Some("1"));
    assert!(!a.supervisor.is_ready_leader());
    assert!(
        mock.get("leases", LEASE_NAME).is_none(),
        "the Supervisor must not create a missing Lease"
    );
    let mutations: Vec<_> = mock
        .requests()
        .into_iter()
        .filter(|request| request.path.contains(LEASE_NAME) && request.method != "GET")
        .collect();
    assert!(
        mutations.is_empty(),
        "the Supervisor mutated a missing Lease: {mutations:?}"
    );

    let reads = lease_reads(&mock);
    wait_until(|| lease_reads(&mock) > reads, "another Lease retry").await;
    tasks.shutdown(a.supervisor.leader()).await;
}

#[tokio::test]
async fn a_promoted_leader_serves_only_after_its_reflector_resync() {
    let mock = MockK8s::new();
    seed_lease(&mock);
    let a = Replica::spawn(&mock, "supervisor-a", None).await;
    let (reached, release) = mock.pause_after_list("pods");
    let tasks = a.supervisor.start_leader();
    await_reached(&reached).await;
    let client = http_client().clone();

    let response = send(
        &client,
        Method::POST,
        a.addr,
        "/v1/workers",
        Traffic::authorized(Some(1)),
        Some(worker_body(COMPUTER)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry_after(&response), Some("1"));
    assert_eq!(
        lease_holder(&mock).as_deref(),
        Some(a.identity().as_str()),
        "the Lease is acquired before the resync completes"
    );
    assert!(!a.supervisor.is_ready_leader());
    let ready = send(
        &client,
        Method::GET,
        a.addr,
        "/readyz",
        Traffic::default(),
        None,
    )
    .await;
    assert_eq!(
        ready.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "a reflector resync clears the readiness sync barrier"
    );

    release.notify_one();
    wait_until(|| a.supervisor.is_ready_leader(), "the promoted Leader").await;
    let response = send(
        &client,
        Method::POST,
        a.addr,
        "/v1/workers",
        Traffic::authorized(Some(1)),
        Some(worker_body(COMPUTER)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let ready = send(
        &client,
        Method::GET,
        a.addr,
        "/readyz",
        Traffic::default(),
        None,
    )
    .await;
    assert_eq!(ready.status(), StatusCode::OK);

    wait_until(
        || {
            let requests = mock.requests();
            ["pods", "jobs"].iter().all(|resource| {
                requests.iter().any(|request| {
                    request.method == "GET"
                        && request.path.ends_with(&format!("/{resource}"))
                        && !request
                            .query
                            .as_deref()
                            .unwrap_or_default()
                            .contains("watch=true")
                }) && requests.iter().any(|request| {
                    request.method == "GET"
                        && request.path.ends_with(&format!("/{resource}"))
                        && request
                            .query
                            .as_deref()
                            .is_some_and(|query| query.contains("watch=true"))
                })
            })
        },
        "the promoted Leader's Reflector resync",
    )
    .await;
    tasks.shutdown(a.supervisor.leader()).await;
}

#[tokio::test]
async fn sigterm_drains_releases_the_lease_and_the_standby_takes_over_with_a_resync() {
    let mock = MockK8s::new();
    seed_lease(&mock);
    let a = Replica::spawn(&mock, "supervisor-a", None).await;
    let b = Replica::spawn(&mock, "supervisor-b", None).await;
    let mut tasks_a = Some(a.supervisor.start_leader());
    let mut tasks_b = Some(b.supervisor.start_leader());
    let client = http_client().clone();
    let a_is_leader = wait_for_leader(&a, &b).await;
    let (leader, standby) = if a_is_leader { (&a, &b) } else { (&b, &a) };
    assert_eq!(
        wait_for_standby_forwarding(&client, standby, &reset_status_path(COMPUTER)).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        lease_holder(&mock).as_deref(),
        Some(leader.identity().as_str())
    );

    mock.clear_requests();
    // SIGTERM first flips readiness and refuses new work, then finishes the
    // in-flight drain before releasing the Lease.
    leader.supervisor.begin_draining();
    let ready = send(
        &client,
        Method::GET,
        leader.addr,
        "/readyz",
        Traffic::default(),
        None,
    )
    .await;
    assert_eq!(ready.status(), StatusCode::SERVICE_UNAVAILABLE);
    let health = send(
        &client,
        Method::GET,
        leader.addr,
        "/healthz",
        Traffic::default(),
        None,
    )
    .await;
    assert_eq!(health.status(), StatusCode::OK);
    let refused = send(
        &client,
        Method::POST,
        leader.addr,
        "/v1/workers",
        Traffic::authorized(Some(1)),
        Some(worker_body(COMPUTER)),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry_after(&refused), Some("1"));
    // A Standby that still points at the draining Leader relays its retryable 503.
    let relayed = send(
        &client,
        Method::POST,
        standby.addr,
        "/v1/workers",
        Traffic::authorized(Some(1)),
        Some(worker_body(COMPUTER)),
    )
    .await;
    assert_eq!(relayed.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry_after(&relayed), Some("1"));

    let leader_tasks = if a_is_leader {
        tasks_a.take().expect("leader tasks")
    } else {
        tasks_b.take().expect("leader tasks")
    };
    leader_tasks.shutdown(leader.supervisor.leader()).await;
    wait_until(
        || standby.supervisor.is_ready_leader(),
        "the Standby to take over",
    )
    .await;
    let lease = mock.get("leases", LEASE_NAME).expect("a Lease");
    assert_eq!(
        lease["spec"]["holderIdentity"],
        json!(standby.identity()),
        "the promoted Standby renewed the Lease under its own identity"
    );
    wait_until(
        || {
            let requests = mock.requests();
            ["pods", "jobs"].iter().all(|resource| {
                requests.iter().any(|request| {
                    request.method == "GET"
                        && request.path.ends_with(&format!("/{resource}"))
                        && !request
                            .query
                            .as_deref()
                            .unwrap_or_default()
                            .contains("watch=true")
                }) && requests.iter().any(|request| {
                    request.method == "GET"
                        && request.path.ends_with(&format!("/{resource}"))
                        && request
                            .query
                            .as_deref()
                            .is_some_and(|query| query.contains("watch=true"))
                })
            })
        },
        "the new Leader's Reflector resync",
    )
    .await;
    let created = send(
        &client,
        Method::POST,
        standby.addr,
        "/v1/workers",
        Traffic::authorized(Some(1)),
        Some(worker_body(COMPUTER)),
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    if let Some(tasks) = tasks_a.take() {
        tasks.shutdown(a.supervisor.leader()).await;
    }
    if let Some(tasks) = tasks_b.take() {
        tasks.shutdown(b.supervisor.leader()).await;
    }
}

#[tokio::test]
async fn a_stale_clear_does_not_remove_a_newer_exact_intent() {
    let mock = MockK8s::new();
    seed_lease(&mock);
    let clock = Arc::new(AtomicI64::new(1_000));
    let a = Replica::spawn(&mock, "supervisor-a", Some(Arc::clone(&clock))).await;
    let tasks = a.supervisor.start_leader();
    wait_until(|| a.supervisor.is_ready_leader(), "the Leader").await;
    a.supervisor
        .create_worker(create_request(COMPUTER), 1)
        .await
        .expect("the Worker was created");

    let (reached, release) = mock.pause_before_intent_clear(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.start-intent",
    );
    let supervisor = Arc::clone(&a.supervisor);
    let start =
        tokio::spawn(async move { supervisor.start_worker(COMPUTER, Some(SPACE), 2).await });
    await_reached(&reached).await;
    assert_eq!(
        mock.get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.start-intent"],
        json!("1000")
    );

    // A new operation writes a newer exact timestamp while the old clear PATCH
    // is still in flight.
    mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.start-intent",
        "2000",
    );
    release.notify_one();
    start
        .await
        .expect("the start task joins")
        .expect("the start succeeds after the clear is skipped");

    let pvc = mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .expect("the Worker PVC");
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.start-intent"],
        json!("2000"),
        "a stale clear must not remove the newer exact intent"
    );
    assert_eq!(pvc["metadata"]["labels"]["neha.has-intent"], json!("1"));
    let clearing_patches = mock
        .patches()
        .iter()
        .filter(|patch| {
            patch["metadata"]["name"] == json!(pvc_name(COMPUTER))
                && patch["metadata"]["annotations"]
                    .as_object()
                    .is_some_and(|annotations| {
                        annotations
                            .get("neha.start-intent")
                            .is_some_and(Value::is_null)
                    })
        })
        .count();
    assert_eq!(
        clearing_patches, 1,
        "the conflicting clear was not retried after the exact value differed"
    );
    assert!(a.supervisor.is_ready_leader());
    tasks.shutdown(a.supervisor.leader()).await;
}

#[tokio::test]
async fn watchdog_loss_aborts_the_old_leader_and_preserves_the_new_leader_intent() {
    let mock = MockK8s::new();
    seed_lease(&mock);
    let clock = Arc::new(AtomicI64::new(1_000));
    let a = Replica::spawn(&mock, "supervisor-a", Some(Arc::clone(&clock))).await;
    let tasks_a = a.supervisor.start_leader();
    wait_until(|| a.supervisor.is_ready_leader(), "the first Leader").await;
    a.supervisor
        .create_worker(create_request(COMPUTER), 1)
        .await
        .expect("the Worker was created");
    a.supervisor
        .create_worker(create_request(COMPUTER_2), 1)
        .await
        .expect("the second Worker was created");
    let b = Replica::spawn(&mock, "supervisor-b", Some(Arc::clone(&clock))).await;
    let tasks_b = b.supervisor.start_leader();
    wait_until(|| lease_reads(&mock) > 0, "the Standby to poll the Lease").await;

    let (clear_reached, clear_release) = mock.pause_before_intent_clear(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.start-intent",
    );
    let supervisor = Arc::clone(&a.supervisor);
    let start =
        tokio::spawn(async move { supervisor.start_worker(COMPUTER, Some(SPACE), 2).await });
    await_reached(&clear_reached).await;
    assert_eq!(
        mock.get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.start-intent"],
        json!("1000")
    );
    assert!(
        mock.get("pods", &pod_name(COMPUTER)).is_some(),
        "the Worker Pod was created before the intent clear"
    );

    // Stop this Leader's renewals without touching the Lease: the local
    // monotonic watchdog must demote it.
    let (lease_reached, lease_release) = mock.pause_before_update("leases", LEASE_NAME);
    await_reached(&lease_reached).await;
    // A competing candidate takes the Lease while the old Leader's renewal is
    // stuck; the watchdog must demote the old Leader.
    let now = lease_timestamp_now();
    mock.update_spec(
        "leases",
        LEASE_NAME,
        json!({
            "holderIdentity": b.identity(),
            "leaseDurationSeconds": LEASE_TTL.as_secs(),
            "acquireTime": now,
            "renewTime": now,
        }),
    );
    wait_until(
        || !a.supervisor.is_ready_leader(),
        "the watchdog to demote the old Leader",
    )
    .await;
    wait_until(
        || b.supervisor.is_ready_leader(),
        "the second replica to become the Leader",
    )
    .await;
    mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.start-intent",
        "2000",
    );

    lease_release.notify_one();
    clear_release.notify_one();
    let started = start.await.expect("the old start task joins");
    assert!(
        matches!(started, Err(Error::NotLeader)),
        "the demoted Leader's in-flight write must abort: {started:?}"
    );

    let pvc = mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .expect("the Worker PVC");
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.start-intent"],
        json!("2000"),
        "the demoted Leader must not overwrite the new Leader's intent"
    );
    assert_eq!(pvc["metadata"]["labels"]["neha.has-intent"], json!("1"));
    assert!(!a.supervisor.is_ready_leader());
    assert!(b.supervisor.is_ready_leader());
    assert_eq!(lease_holder(&mock).as_deref(), Some(b.identity().as_str()));

    // The demoted replica refuses new mutations before touching Kubernetes.
    let refused = a.supervisor.start_worker(COMPUTER_2, Some(SPACE), 1).await;
    assert!(matches!(refused, Err(Error::NotLeader)), "{refused:?}");
    assert!(mock.get("pods", &pod_name(COMPUTER_2)).is_none());
    let second_pvc = mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER_2))
        .expect("the second Worker PVC");
    assert!(
        second_pvc["metadata"]["annotations"]
            .get("neha.start-intent")
            .is_none()
    );

    tasks_a.shutdown(a.supervisor.leader()).await;
    tasks_b.shutdown(b.supervisor.leader()).await;
}
