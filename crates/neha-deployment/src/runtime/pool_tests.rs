//! Compute-pool tests: Space assignment, control routing, maintenance and
//! wake isolation, and the Space Pod entry ownership guard.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, State};
use axum::http::header::HOST;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use axum::response::Response;
use futures_util::future::BoxFuture;
use neha::cluster::GatewaySignature;
use neha::id::Id;
use neha_net::proxy::ProxyConfig;
use neha_space::config::Storage;
use neha_space::space_backend::{
    DepartureImpact, OfflineDirectory, SpaceBackend, SpaceBackendError,
};
use neha_supervisor_client::WorkerConfig;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tower::ServiceExt as _;

use super::*;
use neha_host::store::HostStore;

/// The Gateway secret the test fixtures and mock servers share.
const MOCK_SECRET: &str = "pool-test-secret";

/// Builds a signer reading the live clock for requests a real Gateway verifies.
fn live_signer() -> GatewaySignature {
    GatewaySignature::with_clock_fn(
        MOCK_SECRET.as_bytes().to_vec(),
        Arc::new(neha_net::clock::unix_seconds_now),
    )
}

/// One request a mock Pod or Gateway received.
#[derive(Clone, Debug)]
struct Captured {
    path: String,
    query: Option<String>,
    target: String,
    host: String,
    signature: String,
    signature_valid: bool,
    body: String,
}

type Responder = Arc<dyn Fn(&str, Option<&str>) -> StatusCode + Send + Sync + 'static>;

#[derive(Clone)]
struct MockState {
    calls: Arc<Mutex<Vec<Captured>>>,
    signer: Arc<GatewaySignature>,
    responder: Responder,
    block: bool,
    reached: Arc<Notify>,
    release: Arc<Notify>,
}

/// A mock Space Pod or Gateway that records and verifies every internal request.
struct MockInternal {
    base: String,
    state: MockState,
    task: JoinHandle<()>,
}

impl MockInternal {
    async fn start(
        responder: impl Fn(&str, Option<&str>) -> StatusCode + Send + Sync + 'static,
    ) -> Self {
        Self::start_with(responder, false).await
    }

    async fn start_with(
        responder: impl Fn(&str, Option<&str>) -> StatusCode + Send + Sync + 'static,
        block: bool,
    ) -> Self {
        let state = MockState {
            calls: Arc::new(Mutex::new(Vec::new())),
            signer: Arc::new(live_signer()),
            responder: Arc::new(responder),
            block,
            reached: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
        };
        let app = Router::new()
            .fallback(mock_internal)
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { base, state, task }
    }

    async fn start_blocked(
        responder: impl Fn(&str, Option<&str>) -> StatusCode + Send + Sync + 'static,
    ) -> Self {
        Self::start_with(responder, true).await
    }

    fn authority(&self) -> String {
        self.base.strip_prefix("http://").unwrap().to_owned()
    }

    fn calls(&self) -> Vec<Captured> {
        self.state.calls.lock().unwrap().clone()
    }
}

impl Drop for MockInternal {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn mock_internal(
    State(state): State<MockState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let path = uri.path().to_owned();
    let query = uri.query().map(str::to_owned);
    let target = uri
        .path_and_query()
        .map_or_else(|| path.clone(), |value| value.as_str().to_owned());
    let host = headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let signature = headers
        .get(neha::cluster::GATEWAY_SIGNATURE_HEADER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let signature_valid = state
        .signer
        .verify(method.as_str(), &target, &host, &signature);
    state.calls.lock().unwrap().push(Captured {
        path: path.clone(),
        query: query.clone(),
        target,
        host,
        signature,
        signature_valid,
        body: String::from_utf8_lossy(&body).into_owned(),
    });
    if state.block {
        state.reached.notify_one();
        state.release.notified().await;
    }
    (state.responder)(&path, query.as_deref())
}

fn local_config(root: &std::path::Path, multi_space: bool) -> Config {
    Config {
        root: root.to_path_buf(),
        storage: Storage::Local,
        domain: "neha.example.com".to_owned(),
        origin: "https://neha.example.com".to_owned(),
        external_origin: None,
        ui: None,
        multi_space,
        worker_config: None,
        mailer: None,
    }
}

async fn local_hosting(multi_space: bool) -> (tempfile::TempDir, Arc<Hosting>) {
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open_fast_for_test(directory.path())
        .await
        .unwrap();
    let hosting = Hosting::for_test(local_config(directory.path(), multi_space), store);
    (directory, hosting)
}

async fn create_owner(hosting: &Hosting, email: &str) -> neha_host::store::HostAccount {
    hosting
        .cp
        .store()
        .create_account(email, "Owner", "unused", true, 10)
        .await
        .unwrap()
}

/// Builds a Cluster Space Pod fixture whose Supervisor is a mock server.
async fn cluster_space_hosting(
    multi_space: bool,
    compute_pool: &str,
    supervisor_url: &str,
) -> (
    tempfile::TempDir,
    Arc<Hosting>,
    neha_host::store::HostAccount,
) {
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open_fast_for_test(directory.path())
        .await
        .unwrap();
    let mut hosting = Hosting::for_test(local_config(directory.path(), multi_space), store);
    let owner = create_owner(&hosting, "entry-owner@example.com").await;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Space);
        runtime.compute_pool = compute_pool.to_owned();
        runtime.compute_pools = vec![compute_pool.to_owned()];
        runtime.local_compute_pools = vec![compute_pool.to_owned()];
        runtime.workers =
            neha_space::config::WorkerPlan::Supervisor(Box::new(WorkerConfig::for_test(
                supervisor_url,
                "supervisor-secret",
                false,
                Duration::from_secs(60),
            )));
    });
    crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
        cp.proxy = ProxyConfig::cluster_for_test(MOCK_SECRET, "127.0.0.1/32").unwrap();
    });
    (directory, hosting, owner)
}

#[tokio::test]
async fn a_gateway_wake_signs_the_exact_space_path_without_a_body() {
    let gateway = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let (_dir, hosting, _) = cluster_space_hosting(false, "local", &gateway.base).await;
    let space = Id::new();
    hosting
        .wake_space_through_gateway(space, &gateway.base, Duration::from_secs(5))
        .await
        .unwrap();
    let calls = gateway.calls();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!(call.path, format!("/internal/spaces/{space}/wake"));
    assert_eq!(call.target, call.path);
    assert!(call.query.is_none());
    assert!(call.body.is_empty());
    assert_eq!(format!("http://{}", call.host), gateway.base);
    assert!(!call.signature.is_empty() && call.signature_valid);
}

async fn send(
    hosting: &Arc<Hosting>,
    host: &str,
    method: Method,
    path: &str,
    signed: bool,
    body: &'static str,
) -> Response {
    let uri = path.parse::<axum::http::Uri>().unwrap();
    let mut builder = Request::builder().method(method.clone()).uri(uri.clone());
    builder = builder.header(HOST, host);
    if signed {
        let signature = hosting
            .cp
            .proxy
            .sign_internal(&Method::POST, &uri, host)
            .expect("the test Gateway secret signs internal requests");
        builder = builder.header(neha::cluster::GATEWAY_SIGNATURE_HEADER, signature);
    }
    let mut request = builder.body(Body::from(body)).unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
    hosting
        .deployment_router()
        .oneshot(request)
        .await
        .expect("the router answers")
}

// -------------------------------------------------------------------------
// Space assignment and transparency
// -------------------------------------------------------------------------

#[tokio::test]
async fn host_space_responses_never_expose_the_compute_pool_and_read_absent_as_default() {
    let (_directory, hosting) = local_hosting(true).await;
    let owner = create_owner(&hosting, "wire-owner@example.com").await;
    let space = hosting
        .cp
        .store()
        .insert_space_in_pool(Id::new(), "wire-space", "Wire", owner.id, "pool-a")
        .await
        .unwrap();
    let json = serde_json::to_value(&space).unwrap();
    assert!(json.get("compute_pool").is_none(), "{json}");
    assert!(!json.to_string().contains("pool-a"));
    let view = serde_json::to_value(hosting.cp.space_view(space.clone(), None)).unwrap();
    assert!(view.get("compute_pool").is_none(), "{view}");
    assert!(view["space"].get("compute_pool").is_none(), "{view}");

    let mut raw = serde_json::to_value(&space).unwrap();
    raw.as_object_mut().unwrap().remove("compute_pool");
    let decoded: neha_host::store::HostSpace = serde_json::from_value(raw).unwrap();
    assert_eq!(
        decoded.compute_pool, "default",
        "a Space row saved before the field existed reads as the default pool"
    );
}

#[tokio::test]
async fn the_single_origin_default_space_is_always_in_the_default_pool() {
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open_fast_for_test(directory.path())
        .await
        .unwrap();
    let mut hosting = Hosting::for_test(local_config(directory.path(), false), store);
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        // Even when the allocation list names another pool, the SingleOrigin
        // default Space stays in the default pool.
        runtime.compute_pools = vec!["pool-a".to_owned()];
    });
    let owner = create_owner(&hosting, "default-owner@example.com").await;
    let space = hosting.ensure_default_space(&owner).await.unwrap();
    assert_eq!(space.compute_pool, "default");
    assert_eq!(
        hosting
            .cp
            .store()
            .space(space.id)
            .await
            .unwrap()
            .unwrap()
            .compute_pool,
        "default"
    );
}

#[tokio::test]
async fn create_space_with_the_default_pool_list_assigns_the_default_pool() {
    let (_directory, hosting) = local_hosting(true).await;
    let owner = create_owner(&hosting, "default-pool-owner@example.com").await;
    let space = hosting
        .create_space(&owner, "Default Pool", None)
        .await
        .unwrap();
    assert_eq!(space.compute_pool, "default");
    assert_eq!(
        hosting
            .cp
            .store()
            .space(space.id)
            .await
            .unwrap()
            .unwrap()
            .compute_pool,
        "default"
    );
    assert!(hosting.spaces.read().await.contains_key(&space.id));
}

#[tokio::test]
async fn reconcile_opens_only_creating_spaces_in_this_compute_pool() {
    let (_directory, mut hosting) = local_hosting(true).await;
    let owner = create_owner(&hosting, "reconcile-owner@example.com").await;
    let pool_a = Id::new();
    let pool_b = Id::new();
    hosting
        .cp
        .store()
        .insert_space_in_pool(pool_a, "reconcile-a", "A", owner.id, "pool-a")
        .await
        .unwrap();
    hosting
        .cp
        .store()
        .insert_space_in_pool(pool_b, "reconcile-b", "B", owner.id, "pool-b")
        .await
        .unwrap();
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.compute_pool = "pool-a".to_owned();
        runtime.compute_pools = vec!["pool-a".to_owned()];
    });
    hosting.reconcile_spaces().await.unwrap();
    assert_eq!(
        hosting
            .cp
            .store()
            .space(pool_a)
            .await
            .unwrap()
            .unwrap()
            .status,
        SpaceStatus::Active,
        "a pool-a creating Space is finished and activated"
    );
    assert_eq!(
        hosting
            .cp
            .store()
            .space(pool_b)
            .await
            .unwrap()
            .unwrap()
            .status,
        SpaceStatus::Creating,
        "a pool-b creating Space is left for the pool-b Pods"
    );
    assert!(hosting.spaces.read().await.contains_key(&pool_a));
    assert!(!hosting.spaces.read().await.contains_key(&pool_b));
}

#[tokio::test]
async fn maintenance_purges_expired_spaces_only_in_this_compute_pool() {
    let (_directory, mut hosting) = local_hosting(true).await;
    let owner = create_owner(&hosting, "purge-owner@example.com").await;
    let pool_a = Id::new();
    let pool_b = Id::new();
    let old = neha::time::Timestamp::now().as_microseconds() - 10 * 24 * 60 * 60 * 1_000_000;
    for (id, address, name, pool) in [
        (pool_a, "purge-a", "A", "pool-a"),
        (pool_b, "purge-b", "B", "pool-b"),
    ] {
        hosting
            .cp
            .store()
            .insert_space_in_pool(id, address, name, owner.id, pool)
            .await
            .unwrap();
        hosting.cp.spaces().activate_space(id).await.unwrap();
        hosting
            .cp
            .spaces()
            .delete_space(id, owner.id, name, old)
            .await
            .unwrap();
    }
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.compute_pool = "pool-a".to_owned();
        runtime.compute_pools = vec!["pool-a".to_owned()];
    });
    assert!(hosting.maintenance_round().await.unwrap());
    assert!(
        hosting.cp.store().space(pool_a).await.unwrap().is_none(),
        "the expired pool-a Space row is purged"
    );
    let kept = hosting
        .cp
        .store()
        .space(pool_b)
        .await
        .unwrap()
        .expect("the expired pool-b Space row must remain");
    assert_eq!(kept.status, SpaceStatus::Deleted);
    assert_eq!(kept.compute_pool, "pool-b");
}

#[tokio::test]
async fn maintenance_forgets_only_old_creating_spaces_in_this_compute_pool() {
    let (_directory, mut hosting) = local_hosting(true).await;
    let owner = create_owner(&hosting, "orphan-owner@example.com").await;
    let now = neha::time::Timestamp::now().as_microseconds();
    let minute = 60 * 1_000_000;
    let mut rows = Vec::new();
    for (address, pool, age) in [
        ("orphan-old-a", "pool-a", 11 * minute),
        ("orphan-fresh-a", "pool-a", minute),
        ("orphan-old-b", "pool-b", 11 * minute),
    ] {
        let id = Id::new();
        hosting
            .cp
            .store()
            .insert_space_in_pool(id, address, "Orphan", owner.id, pool)
            .await
            .unwrap();
        hosting
            .cp
            .store()
            .set_space_created_at_for_test(id, now - age)
            .await
            .unwrap();
        rows.push(id);
    }
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.compute_pool = "pool-a".to_owned();
        runtime.compute_pools = vec!["pool-a".to_owned()];
    });
    assert!(hosting.maintenance_round().await.unwrap());
    assert!(
        hosting.cp.store().space(rows[0]).await.unwrap().is_none(),
        "an old creating Space in this pool is forgotten"
    );
    assert_eq!(
        hosting
            .cp
            .store()
            .space(rows[1])
            .await
            .unwrap()
            .unwrap()
            .status,
        SpaceStatus::Creating,
        "a fresh creating Space may still be in flight"
    );
    assert_eq!(
        hosting
            .cp
            .store()
            .space(rows[2])
            .await
            .unwrap()
            .unwrap()
            .status,
        SpaceStatus::Creating,
        "another pool's creating Space belongs to that pool's Pods"
    );
}

#[tokio::test]
async fn a_stateless_host_forgets_only_old_creating_spaces_in_its_configured_pools() {
    let (_directory, mut hosting) = local_hosting(true).await;
    let owner = create_owner(&hosting, "host-orphan-owner@example.com").await;
    let now = neha::time::Timestamp::now().as_microseconds();
    let minute = 60 * 1_000_000;
    let mut rows = Vec::new();
    for (address, pool, age) in [
        ("host-orphan-old-a", "pool-a", 11 * minute),
        ("host-orphan-fresh-a", "pool-a", minute),
        ("host-orphan-old-c", "pool-c", 11 * minute),
    ] {
        let id = Id::new();
        hosting
            .cp
            .store()
            .insert_space_in_pool(id, address, "Host Orphan", owner.id, pool)
            .await
            .unwrap();
        hosting
            .cp
            .store()
            .set_space_created_at_for_test(id, now - age)
            .await
            .unwrap();
        rows.push(id);
    }
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Host);
        runtime.compute_pool = "pool-a".to_owned();
        runtime.compute_pools = vec!["pool-a".to_owned(), "pool-b".to_owned()];
    });
    assert!(!hosting.maintenance_round().await.unwrap());
    assert!(
        hosting.cp.store().space(rows[0]).await.unwrap().is_none(),
        "an old creating Space in a configured pool is forgotten"
    );
    assert_eq!(
        hosting
            .cp
            .store()
            .space(rows[1])
            .await
            .unwrap()
            .unwrap()
            .status,
        SpaceStatus::Creating,
        "a fresh creating Space may still be in flight"
    );
    assert_eq!(
        hosting
            .cp
            .store()
            .space(rows[2])
            .await
            .unwrap()
            .unwrap()
            .status,
        SpaceStatus::Creating,
        "a pool outside NEHA_COMPUTE_POOLS is not this Host's to clean"
    );
}

/// A Space backend whose cold provisioning always fails.
struct FailingColdBackend;

impl SpaceBackend for FailingColdBackend {
    fn directory_available(
        &self,
        _space_id: Id,
    ) -> BoxFuture<'static, Result<bool, SpaceBackendError>> {
        Box::pin(async { Ok(true) })
    }

    fn read_directory(
        &self,
        _space_id: Id,
    ) -> BoxFuture<'static, Result<OfflineDirectory, SpaceBackendError>> {
        Box::pin(async { Err(SpaceBackendError::DirectoryUnavailable) })
    }

    fn departure_impact(
        &self,
        _space_id: Id,
        _subject: &str,
    ) -> BoxFuture<'static, Result<DepartureImpact, SpaceBackendError>> {
        Box::pin(async { Ok(DepartureImpact::default()) })
    }

    fn prepare_restore(&self, _space_id: Id) -> BoxFuture<'static, Result<u64, SpaceBackendError>> {
        Box::pin(async { Ok(0) })
    }

    fn provision_cold(
        &self,
        _space_id: Id,
        _subject: &str,
        _display_name: &str,
        _compute_pool: &str,
    ) -> BoxFuture<'static, Result<(), SpaceBackendError>> {
        Box::pin(async {
            Err(SpaceBackendError::Home(
                "injected cold-provision failure".to_owned(),
            ))
        })
    }
}

#[tokio::test]
async fn a_failed_stateless_host_cold_bootstrap_forgets_its_creating_row() {
    let (_directory, mut hosting) = local_hosting(true).await;
    let owner = create_owner(&hosting, "cold-host-owner@example.com").await;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Host);
        runtime.compute_pool = "pool-a".to_owned();
        runtime.compute_pools = vec!["pool-a".to_owned(), "pool-b".to_owned()];
        runtime.local_compute_pools = vec!["pool-a".to_owned()];
        runtime.workers = neha_space::config::WorkerPlan::Disabled;
    });
    crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
        cp.space_backend = Arc::new(FailingColdBackend);
    });
    let error = hosting
        .create_space(&owner, "Cold Failure", Some("cold-failure"))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("injected cold-provision failure"),
        "{error}"
    );
    assert!(
        hosting
            .cp
            .store()
            .all_space_rows()
            .await
            .unwrap()
            .is_empty(),
        "a failed stateless Host cold bootstrap forgets its creating row"
    );
    assert!(
        hosting
            .cp
            .store()
            .spaces_for_owner(owner.id)
            .await
            .unwrap()
            .is_empty()
    );
}

// -------------------------------------------------------------------------
// Space Pod entry ownership guard
// -------------------------------------------------------------------------

#[tokio::test]
async fn a_wrong_pool_space_gets_a_bare_421_on_every_space_entry() {
    let supervisor = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let (_directory, hosting, owner) =
        cluster_space_hosting(true, "pool-a", &supervisor.base).await;
    let space = Id::new();
    hosting
        .cp
        .store()
        .insert_space_in_pool(space, "foreign-pool", "Foreign", owner.id, "pool-b")
        .await
        .unwrap();
    hosting.cp.spaces().activate_space(space).await.unwrap();

    // Subdomain HTTP entry, including a WebSocket upgrade request.
    for path in ["/", "/api/anything"] {
        let response = send(
            &hosting,
            "foreign-pool.neha.example.com",
            Method::GET,
            path,
            false,
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "{path}");
        assert!(
            response
                .headers()
                .get(neha::cluster::OWNER_ADDR_HEADER)
                .is_none()
        );
    }
    let upgrade = Request::builder()
        .method(Method::GET)
        .uri("/api/ws")
        .header(HOST, "foreign-pool.neha.example.com")
        .header("upgrade", "websocket")
        .header("connection", "Upgrade")
        .body(Body::empty())
        .unwrap();
    let mut upgrade = upgrade;
    upgrade
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
    let response = hosting.deployment_router().oneshot(upgrade).await.unwrap();
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    assert!(
        response
            .headers()
            .get(neha::cluster::OWNER_ADDR_HEADER)
            .is_none()
    );

    // Every signed internal Space route.
    for action in [
        "wake",
        "unfreeze",
        "stop-workers",
        "channel-inbound",
        "freeze",
        "delete",
        "member-provision",
        "member-cleanup",
        "account-freeze",
        "session-revoke",
        "invitation-refresh",
        "compute-policy-changed",
    ] {
        let path = format!("/internal/spaces/{space}/{action}");
        let response = send(
            &hosting,
            "neha.example.com",
            Method::POST,
            &path,
            true,
            "{}",
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::MISDIRECTED_REQUEST,
            "{action} must answer a bare 421"
        );
        assert!(
            response
                .headers()
                .get(neha::cluster::OWNER_ADDR_HEADER)
                .is_none(),
            "{action} must not name another pool's owner"
        );
    }

    // Nothing was opened, claimed, or sent to this pool's Supervisor.
    assert!(hosting.spaces.read().await.is_empty());
    assert!(hosting.opening.lock().await.is_empty());
    assert_eq!(
        hosting.open_runtime("foreign-pool").await.err(),
        Some(StatusCode::MISDIRECTED_REQUEST)
    );
    assert!(
        supervisor.calls().is_empty(),
        "the wrong-pool guard must return before any Supervisor call"
    );
}

#[tokio::test]
async fn a_wrong_pool_single_origin_space_gets_a_bare_421() {
    let supervisor = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open_fast_for_test(directory.path())
        .await
        .unwrap();
    let mut hosting = Hosting::for_test(local_config(directory.path(), false), store);
    let owner = create_owner(&hosting, "single-owner@example.com").await;
    let space = Id::new();
    hosting
        .cp
        .store()
        .insert_space_in_pool(space, "default", "Default", owner.id, "pool-b")
        .await
        .unwrap();
    hosting.cp.spaces().activate_space(space).await.unwrap();
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Space);
        runtime.compute_pool = "pool-a".to_owned();
        runtime.compute_pools = vec!["pool-a".to_owned()];
        runtime.local_compute_pools = vec!["pool-a".to_owned()];
        runtime.workers =
            neha_space::config::WorkerPlan::Supervisor(Box::new(WorkerConfig::for_test(
                &supervisor.base,
                "supervisor-secret",
                false,
                Duration::from_secs(60),
            )));
    });
    crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
        cp.proxy = ProxyConfig::cluster_for_test(MOCK_SECRET, "127.0.0.1/32").unwrap();
    });
    let response = send(&hosting, "neha.example.com", Method::GET, "/", false, "").await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    assert!(
        response
            .headers()
            .get(neha::cluster::OWNER_ADDR_HEADER)
            .is_none()
    );
    assert!(hosting.spaces.read().await.is_empty());
    assert!(supervisor.calls().is_empty());
}

// -------------------------------------------------------------------------
// Self-pool locality and per-role configuration semantics
// -------------------------------------------------------------------------

#[tokio::test]
async fn the_process_compute_pool_is_always_local() {
    let (_directory, mut hosting) = local_hosting(true).await;
    // A Space-hosting process (in-process, Role::All, Role::Space) reaches its
    // own pool even when the local list names only another pool.
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.compute_pool = "pool-b".to_owned();
        runtime.local_compute_pools = vec!["pool-a".to_owned()];
    });
    assert!(
        hosting.compute_pool_is_local("pool-b"),
        "the process pool is local even outside NEHA_LOCAL_COMPUTE_POOLS"
    );
    assert!(hosting.compute_pool_is_local("pool-a"));
    assert!(!hosting.compute_pool_is_local("pool-c"));
    // A stateless Role::Host's own pool is only a management label: it is
    // reachable only when NEHA_LOCAL_COMPUTE_POOLS lists it.
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Host);
        runtime.compute_pool = "pool-b".to_owned();
        runtime.local_compute_pools = vec!["default".to_owned()];
    });
    assert!(
        !hosting.compute_pool_is_local("pool-b"),
        "a stateless Host must not treat its label pool as locally reachable"
    );
    assert!(hosting.compute_pool_is_local("default"));
    // A Role::Space Pod with only its own pool configured is still local.
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Space);
        runtime.compute_pool = "pool-b".to_owned();
        runtime.local_compute_pools = vec!["default".to_owned()];
    });
    assert!(hosting.compute_pool_is_local("pool-b"));
    assert!(!hosting.compute_pool_is_local("pool-a"));
}

#[tokio::test]
async fn a_space_pod_with_only_its_own_pool_wakes_and_takes_channel_inbound_locally() {
    let (_directory, mut hosting) = local_hosting(true).await;
    let owner = create_owner(&hosting, "space-only-pool-owner@example.com").await;
    let space = Id::new();
    hosting
        .cp
        .store()
        .insert_space_in_pool(
            space,
            "space-only-pool",
            "Space Only Pool",
            owner.id,
            "pool-b",
        )
        .await
        .unwrap();
    hosting.cp.spaces().activate_space(space).await.unwrap();
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.compute_pool = "pool-b".to_owned();
        runtime.compute_pools = vec!["pool-b".to_owned()];
        // A Space Pod only needs NEHA_COMPUTE_POOL; the local list stays at
        // its default and must not make pool-b look remote.
        runtime.local_compute_pools = vec!["default".to_owned()];
    });
    hosting
        .wake_space(space)
        .await
        .expect("wake goes local without a configured Gateway URL");
    assert!(hosting.spaces.read().await.contains_key(&space));
    let inbound: neha_space::channel::ChannelInbound = serde_json::from_value(serde_json::json!({
        "connection": Id::new(),
        "sender_id": "wx-user",
        "message_id": "message-1",
        "text": "hello",
        "files": [],
        "quoted_text": null,
        "context_token": "context-1",
        "received_at_ms": 1_700_000_000_000_i64,
    }))
    .unwrap();
    hosting
        .route_channel_inbound(space, inbound)
        .await
        .expect("channel inbound is delivered locally for the process's own pool");
    assert!(hosting.spaces.read().await.contains_key(&space));
}

#[tokio::test]
async fn a_wrong_pool_single_origin_space_answers_421_in_every_state() {
    for state in ["active", "creating", "disabled", "deleted"] {
        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open_fast_for_test(directory.path())
            .await
            .unwrap();
        let mut hosting = Hosting::for_test(local_config(directory.path(), false), store);
        let owner = create_owner(&hosting, "single-state-owner@example.com").await;
        let space = Id::new();
        hosting
            .cp
            .store()
            .insert_space_in_pool(space, "default", "Default", owner.id, "pool-b")
            .await
            .unwrap();
        match state {
            "active" => hosting.cp.spaces().activate_space(space).await.unwrap(),
            "creating" => {}
            "disabled" => {
                hosting.cp.spaces().activate_space(space).await.unwrap();
                hosting
                    .cp
                    .spaces()
                    .set_space_status(space, SpaceStatus::Disabled)
                    .await
                    .unwrap();
            }
            "deleted" => {
                hosting.cp.spaces().activate_space(space).await.unwrap();
                hosting
                    .cp
                    .spaces()
                    .delete_space(
                        space,
                        owner.id,
                        "Default",
                        neha::time::Timestamp::now().as_microseconds(),
                    )
                    .await
                    .unwrap();
            }
            other => panic!("unknown test state {other}"),
        }
        crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
            runtime.compute_pool = "pool-a".to_owned();
            runtime.compute_pools = vec!["pool-a".to_owned()];
        });
        let response = send(&hosting, "neha.example.com", Method::GET, "/", false, "").await;
        assert_eq!(
            response.status(),
            StatusCode::MISDIRECTED_REQUEST,
            "a {state} Space in another pool answers a bare 421"
        );
        assert!(
            response
                .headers()
                .get(neha::cluster::OWNER_ADDR_HEADER)
                .is_none()
        );
    }
}

#[tokio::test]
async fn a_plan_gateway_url_with_a_path_prefix_is_refused_at_start() {
    let directory = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let domain = "localhost".to_owned();
    let origin = format!("http://{domain}:{port}");
    let policy = neha_space::config::DeploymentPolicy::resolve(
        neha_space::config::DeploymentMode::Standalone,
        false,
        Some(&domain),
        false,
        true,
        None,
    )
    .unwrap();
    let plan = neha_space::DeploymentPlan {
        deployment: neha_space::config::DeploymentMode::Standalone,
        policy,
        proxy: ProxyConfig::standalone_for_test(),
        storage: Storage::Local,
        database: neha_space::DatabasePlan::Sqlite,
        kek: None,
        workers: neha_space::config::WorkerPlan::Disabled,
        containerized: true,
        passivation_idle: Duration::from_secs(45),
        gateway_url: Some("https://edge.example.com/edge".to_owned()),
        default_local_space_name: None,
        local_push_relay_url: None,
    };
    let error = Hosting::start_with_plan(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain,
            origin,
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        plan,
        listener,
        Role::All,
    )
    .await
    .expect_err("a Gateway path prefix is refused at startup");
    assert!(
        error.to_string().contains("gateway origin"),
        "the refusal names the origin contract: {error}"
    );
}

#[tokio::test]
async fn failed_least_loaded_reservation_leaves_no_space_row() {
    let (_directory, hosting) = local_hosting(true).await;
    let owner = create_owner(&hosting, "rollback-owner@example.com").await;
    let zero_owner = hosting
        .cp
        .store()
        .create_account("zero-owner@example.com", "Zero", "unused", false, 0)
        .await
        .unwrap();
    let pools = vec!["pool-a".to_owned(), "pool-b".to_owned()];
    let before = hosting.cp.store().all_space_rows().await.unwrap().len();
    let error = hosting
        .cp
        .spaces()
        .reserve_space_in_least_loaded_pool(
            Id::new(),
            "quota-full",
            "Quota",
            zero_owner.id,
            0,
            None,
            &pools,
        )
        .await
        .unwrap_err();
    assert!(matches!(error, HostError::Quota), "{error}");
    assert_eq!(
        hosting.cp.store().all_space_rows().await.unwrap().len(),
        before,
        "a refused allocation writes no Space row"
    );
    let first = hosting
        .cp
        .spaces()
        .reserve_space_in_least_loaded_pool(
            Id::new(),
            "dup-address",
            "Dup",
            owner.id,
            10,
            None,
            &pools,
        )
        .await
        .unwrap();
    assert_eq!(first.compute_pool, "pool-a");
    let error = hosting
        .cp
        .spaces()
        .reserve_space_in_least_loaded_pool(
            Id::new(),
            "dup-address",
            "Dup Two",
            owner.id,
            10,
            None,
            &pools,
        )
        .await
        .unwrap_err();
    assert!(matches!(error, HostError::AddressTaken), "{error}");
    assert_eq!(
        hosting.cp.store().all_space_rows().await.unwrap().len(),
        before + 1,
        "the failed second reservation is rolled back completely"
    );
    let invalid = hosting
        .cp
        .spaces()
        .reserve_space_in_least_loaded_pool(
            Id::new(),
            "bad-pool",
            "Bad Pool",
            owner.id,
            10,
            None,
            &["Pool-A".to_owned()],
        )
        .await
        .unwrap_err();
    assert!(matches!(invalid, HostError::Invalid(_)), "{invalid}");
}

// -------------------------------------------------------------------------
// Rollout-gate predicate, gateway routing, and cross-pool timeout tests
// -------------------------------------------------------------------------

/// Builds a Cluster Host-role fixture over fast SQLite with two compute pools
/// (`pool-a` local, `pool-b` remote) and an installed test Gateway secret.
async fn cluster_host_sqlite_hosting() -> (
    tempfile::TempDir,
    Arc<Hosting>,
    neha_host::store::HostAccount,
) {
    let directory = tempfile::tempdir().unwrap();
    let store = HostStore::open_fast_for_test(directory.path())
        .await
        .unwrap();
    let mut hosting = Hosting::for_test(local_config(directory.path(), true), store);
    let owner = create_owner(&hosting, "cluster-host-owner@example.com").await;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Host);
        runtime.compute_pool = "pool-a".to_owned();
        runtime.compute_pools = vec!["pool-a".to_owned(), "pool-b".to_owned()];
        runtime.local_compute_pools = vec!["pool-a".to_owned()];
        runtime.workers = neha_space::config::WorkerPlan::Disabled;
    });
    crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
        cp.proxy = ProxyConfig::cluster_for_test(MOCK_SECRET, "127.0.0.1/32").unwrap();
    });
    (directory, hosting, owner)
}

#[test]
fn non_default_pool_allocation_gate_enforces_schema_contract_and_pod_labels() {
    let space_baseline = neha::schema::COMPUTE_POOLS_SPACE_SCHEMA_VERSION;
    let host_baseline = neha_host::COMPUTE_POOLS_HOST_SCHEMA_VERSION;
    let current_space = neha_record_sql::schema::SCHEMA_VERSION;
    let current_host = neha_host::HOST_SCHEMA_VERSION;
    let current_label = neha_record_sql::schema::schema_build_label();

    // Ready contract with current or no live Pods allows allocation.
    assert_eq!(
        HostStore::evaluate_compute_pool_allocation_blocker(
            Some(current_space),
            Some(current_space),
            Some(current_host),
            Some(current_host),
            &[Some(current_label.clone())],
        ),
        None
    );

    // Same-schema patch Pods coexist at the fixed 46/15 baseline.
    assert_eq!(
        HostStore::evaluate_compute_pool_allocation_blocker(
            Some(space_baseline),
            Some(space_baseline),
            Some(host_baseline),
            Some(host_baseline),
            &[
                Some(format!("2026.12.1-schema{space_baseline}")),
                Some(format!("2026.12.2-schema{space_baseline}")),
            ],
        ),
        None,
        "same-schema patch Pods may coexist"
    );

    // Future schema rollout mixes baseline and baseline+1 Pods cleanly.
    assert_eq!(
        HostStore::evaluate_compute_pool_allocation_blocker(
            Some(space_baseline + 1),
            Some(space_baseline),
            Some(host_baseline + 1),
            Some(host_baseline),
            &[
                Some(format!("2026.12.1-schema{space_baseline}")),
                Some(format!("2026.12.2-schema{}", space_baseline + 1)),
            ],
        ),
        None,
        "schema N and N+1 Pods above the baseline may coexist during a rollout"
    );

    // Missing, old, or unparseable live Pod labels block non-default pools and
    // map to the sanitized 503 space_creation_unavailable payload.
    for label in [
        None,
        Some(format!("2026.12.0-schema{}", space_baseline - 1)),
        Some(format!("-schema{space_baseline}")),
        Some("garbage".to_owned()),
        Some("2026.12.1-schema0".to_owned()),
    ] {
        let reason = HostStore::evaluate_compute_pool_allocation_blocker(
            Some(space_baseline),
            Some(space_baseline),
            Some(host_baseline),
            Some(host_baseline),
            &[Some(current_label.clone()), label.clone()],
        )
        .unwrap_or_else(|| panic!("a live Pod with {label:?} must block non-default pools"));
        assert!(
            reason.contains("previous Space Pods"),
            "unexpected blocker for {label:?}: {reason}"
        );
        let (status, body) = neha_host::control_plane::routes::HostApiError::from(
            HostingError::ComputePoolUnavailable(reason),
        )
        .into_test_body();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{label:?}");
        assert_eq!(
            body["code"],
            serde_json::json!("space_creation_unavailable"),
            "{label:?}"
        );
        assert_eq!(
            body["message"],
            serde_json::json!("Space creation is temporarily unavailable; retry later"),
            "{label:?}"
        );
    }

    // Incomplete Space or Host schema contracts (or missing rows) block
    // non-default pools and map to the same sanitized 503 payload.
    for (space_v, space_min, host_v, host_min) in [
        (
            Some(current_space),
            Some(space_baseline - 1),
            Some(current_host),
            Some(current_host),
        ),
        (
            Some(space_baseline - 1),
            Some(space_baseline - 1),
            Some(current_host),
            Some(current_host),
        ),
        (
            Some(current_space),
            Some(current_space),
            Some(current_host),
            Some(host_baseline - 1),
        ),
        (
            Some(space_baseline),
            Some(space_baseline - 1),
            Some(host_baseline),
            Some(host_baseline),
        ),
        (
            Some(space_baseline),
            Some(space_baseline),
            Some(host_baseline),
            Some(host_baseline - 1),
        ),
        (None, None, Some(host_baseline), Some(host_baseline)),
        (Some(space_baseline), Some(space_baseline), None, None),
    ] {
        let reason = HostStore::evaluate_compute_pool_allocation_blocker(
            space_v,
            space_min,
            host_v,
            host_min,
            &[],
        )
        .unwrap_or_else(|| {
            panic!(
                "incomplete contract ({space_v:?}/{space_min:?}, {host_v:?}/{host_min:?}) must block"
            )
        });
        assert!(
            reason.contains("contract"),
            "unexpected contract blocker: {reason}"
        );
        let (status, body) = neha_host::control_plane::routes::HostApiError::from(
            HostingError::ComputePoolUnavailable(reason),
        )
        .into_test_body();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body["code"],
            serde_json::json!("space_creation_unavailable")
        );
        assert_eq!(
            body["message"],
            serde_json::json!("Space creation is temporarily unavailable; retry later")
        );
    }
}

#[tokio::test]
async fn wake_space_classifies_gateway_refusals_and_transient_failures() {
    let (_directory, hosting, owner) = cluster_host_sqlite_hosting().await;
    let space = Id::new();
    hosting
        .cp
        .store()
        .insert_space_in_pool(space, "wake-status", "Wake Status", owner.id, "pool-b")
        .await
        .unwrap();
    hosting.cp.spaces().activate_space(space).await.unwrap();
    let status = Arc::new(std::sync::atomic::AtomicU16::new(403));
    let responder = Arc::clone(&status);
    let gateway = MockInternal::start(move |_, _| {
        StatusCode::from_u16(responder.load(std::sync::atomic::Ordering::SeqCst)).unwrap()
    })
    .await;
    hosting.gateway_url.set(gateway.base.clone()).unwrap();
    for (code, transient) in [
        (400, false),
        (401, false),
        (403, false),
        (404, false),
        (408, true),
        (429, true),
        (502, true),
        (503, true),
    ] {
        status.store(code, std::sync::atomic::Ordering::SeqCst);
        let error = hosting.wake_space(space).await.unwrap_err();
        if transient {
            assert!(
                matches!(error, HostingError::Message(_)),
                "{code} must be retryable: {error:?}"
            );
        } else {
            assert!(
                matches!(error, HostingError::WakeRejected(_)),
                "{code} must surface as a refusal: {error:?}"
            );
        }
    }
}

#[tokio::test]
async fn wake_space_surfaces_a_misconfigured_gateway_origin_as_a_refusal() {
    let (_directory, hosting, owner) = cluster_host_sqlite_hosting().await;
    let space = Id::new();
    hosting
        .cp
        .store()
        .insert_space_in_pool(space, "wake-config", "Wake Config", owner.id, "pool-b")
        .await
        .unwrap();
    hosting.cp.spaces().activate_space(space).await.unwrap();
    hosting
        .gateway_url
        .set("http://127.0.0.1:1/prefix".to_owned())
        .unwrap();
    let error = hosting.wake_space(space).await.unwrap_err();
    assert!(
        matches!(error, HostingError::WakeRejected(_)),
        "a malformed Gateway origin must surface: {error:?}"
    );
}

#[tokio::test]
async fn a_gateway_url_path_prefix_fails_closed_instead_of_signing_a_prefixed_route() {
    let (_directory, hosting, owner) = cluster_host_sqlite_hosting().await;
    let space = Id::new();
    hosting
        .cp
        .store()
        .insert_space_in_pool(
            space,
            "prefix-control",
            "Prefix Control",
            owner.id,
            "pool-b",
        )
        .await
        .unwrap();
    hosting.cp.spaces().activate_space(space).await.unwrap();
    let pod = uuid::Uuid::new_v4();
    let gateway = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    hosting
        .gateway_url
        .set(format!("{}/edge", gateway.base))
        .unwrap();
    let request = control::ControlRequest::SessionRevoke {
        space_id: space,
        account_id: owner.id,
        session_id: Id::new(),
        stop_work: false,
    };
    assert!(
        hosting
            .deliver_control_to(
                request,
                control::Owner::Remote {
                    pod_id: pod,
                    address: "10.9.9.9:9999".to_owned(),
                },
                true,
            )
            .await
            .is_err()
    );
    assert!(
        gateway.calls().is_empty(),
        "a Gateway path prefix is refused before any request is signed or sent"
    );
    assert_eq!(hosting.control_retries.lock().await.len(), 1);
}

#[tokio::test]
async fn a_cross_gateway_control_uses_the_injectable_five_second_timeout() {
    let (_directory, mut hosting, owner) = cluster_host_sqlite_hosting().await;
    assert_eq!(hosting.gateway_control_timeout, Duration::from_secs(5));
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.gateway_control_timeout = Duration::from_millis(50);
    });
    let space = Id::new();
    hosting
        .cp
        .store()
        .insert_space_in_pool(space, "slow-gateway", "Slow Gateway", owner.id, "pool-b")
        .await
        .unwrap();
    hosting.cp.spaces().activate_space(space).await.unwrap();
    let pod = uuid::Uuid::new_v4();
    let gateway = MockInternal::start_blocked(|_, _| StatusCode::NO_CONTENT).await;
    hosting.gateway_url.set(gateway.base.clone()).unwrap();
    let request = control::ControlRequest::SessionRevoke {
        space_id: space,
        account_id: owner.id,
        session_id: Id::new(),
        stop_work: false,
    };
    let started = tokio::time::Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        hosting.deliver_control_to(
            request,
            control::Owner::Remote {
                pod_id: pod,
                address: "10.9.9.9:9999".to_owned(),
            },
            true,
        ),
    )
    .await
    .expect("the injected short timeout bounds the request");
    assert!(result.is_err());
    assert!(started.elapsed() < Duration::from_secs(2));
    tokio::time::timeout(Duration::from_secs(2), gateway.state.reached.notified())
        .await
        .expect("the Gateway received the request");
}

#[tokio::test]
async fn a_cross_pool_unfreeze_uses_the_longer_unfreeze_timeout() {
    let (_directory, mut hosting, owner) = cluster_host_sqlite_hosting().await;
    assert_eq!(
        hosting.unfreeze_timeout,
        Duration::from_secs(5),
        "a test runtime injects a bounded unfreeze budget"
    );
    assert_eq!(hosting.gateway_control_timeout, Duration::from_secs(5));
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.unfreeze_timeout = Duration::from_millis(250);
        runtime.gateway_control_timeout = Duration::from_millis(40);
    });
    let space = Id::new();
    hosting
        .cp
        .store()
        .insert_space_in_pool(space, "slow-unfreeze", "Slow Unfreeze", owner.id, "pool-b")
        .await
        .unwrap();
    hosting.cp.spaces().activate_space(space).await.unwrap();
    let gateway = MockInternal::start_blocked(|_, _| StatusCode::NO_CONTENT).await;
    hosting.gateway_url.set(gateway.base.clone()).unwrap();
    let started = tokio::time::Instant::now();
    let error = tokio::time::timeout(
        Duration::from_secs(2),
        hosting.unfreeze_space_through_gateway(space),
    )
    .await
    .expect("the unfreeze has its own bounded timeout")
    .unwrap_err();
    assert!(error.to_string().contains("unfreeze"), "{error}");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(150),
        "a cross-pool unfreeze waits for unfreeze_timeout, not the shorter \
         gateway_control_timeout: {elapsed:?}"
    );
}

#[tokio::test]
async fn a_host_role_label_outside_the_local_list_is_remote() {
    let (_directory, mut hosting, owner) = cluster_host_sqlite_hosting().await;
    let space = Id::new();
    hosting
        .cp
        .store()
        .insert_space_in_pool(
            space,
            "host-label-remote",
            "Host Label Remote",
            owner.id,
            "pool-b",
        )
        .await
        .unwrap();
    hosting.cp.spaces().activate_space(space).await.unwrap();
    let pod = uuid::Uuid::new_v4();
    let pod_mock = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let gateway = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Host);
        runtime.compute_pool = "pool-b".to_owned();
        runtime.local_compute_pools = vec!["default".to_owned()];
    });
    hosting.gateway_url.set(gateway.base.clone()).unwrap();
    assert!(
        !hosting.owner_pool_is_addressable(Some("pool-b")),
        "a stateless Host never names an owner Pod outside its local pools"
    );
    assert!(!hosting.compute_pool_is_local("pool-b"));
    let request = control::ControlRequest::SessionRevoke {
        space_id: space,
        account_id: owner.id,
        session_id: Id::new(),
        stop_work: false,
    };
    assert_eq!(
        hosting
            .deliver_control_to(
                request,
                control::Owner::Remote {
                    pod_id: pod,
                    address: pod_mock.authority(),
                },
                true,
            )
            .await
            .unwrap(),
        control::ControlDelivery::Completed
    );
    assert!(
        pod_mock.calls().is_empty(),
        "the Host must not dial the remote pool's Pod address directly"
    );
    let calls = gateway.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].query.as_deref(),
        Some(format!("target_pod={pod}").as_str())
    );
    assert!(calls[0].signature_valid);
}

#[tokio::test]
async fn a_space_pod_with_another_pool_in_its_local_list_still_answers_bare_421() {
    let pod_mock = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let (_directory, mut hosting, owner) =
        cluster_space_hosting(true, "pool-a", &pod_mock.base).await;
    let space = Id::new();
    hosting
        .cp
        .store()
        .insert_space_in_pool(
            space,
            "local-list-foreign",
            "Local List Foreign",
            owner.id,
            "pool-b",
        )
        .await
        .unwrap();
    hosting.cp.spaces().activate_space(space).await.unwrap();
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Space);
        runtime.compute_pool = "pool-a".to_owned();
        runtime.local_compute_pools = vec!["pool-a".to_owned(), "pool-b".to_owned()];
    });
    // The local list names pool-b, but this Space-hosting process only hosts
    // pool-a: the misrouted pool-b Space must get a bare 421.
    assert!(
        !hosting.owner_pool_is_addressable(Some("pool-b")),
        "a Space Pod never names another pool's owner even when it is locally reachable"
    );
    let response = send(
        &hosting,
        "local-list-foreign.neha.example.com",
        Method::GET,
        "/",
        false,
        "",
    )
    .await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    assert!(
        response
            .headers()
            .get(neha::cluster::OWNER_ADDR_HEADER)
            .is_none()
    );
    let path = format!("/internal/spaces/{space}/wake");
    let response = send(&hosting, "neha.example.com", Method::POST, &path, true, "").await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    assert!(
        response
            .headers()
            .get(neha::cluster::OWNER_ADDR_HEADER)
            .is_none()
    );
    assert!(pod_mock.calls().is_empty());
}

#[cfg(feature = "postgres")]
mod postgres_tests;
