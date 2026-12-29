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
#[cfg(feature = "postgres")]
use neha::role::Role as SpaceRole;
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
        Arc::new(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
                .unwrap_or_default()
        }),
    )
}

/// One request a mock Pod or Gateway received.
#[cfg_attr(not(feature = "postgres"), allow(dead_code))]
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

    #[cfg(feature = "postgres")]
    async fn start_blocked(
        responder: impl Fn(&str, Option<&str>) -> StatusCode + Send + Sync + 'static,
    ) -> Self {
        Self::start_with(responder, true).await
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

    #[cfg(feature = "postgres")]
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
    let store = HostStore::open(directory.path()).await.unwrap();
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
    let store = HostStore::open(directory.path()).await.unwrap();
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

/// Creates one Space through the real root-domain HTTP route.
#[cfg(feature = "postgres")]
async fn create_space_http(hosting: &Arc<Hosting>, token: &str, name: &str) -> Response {
    let body = serde_json::json!({ "name": name }).to_string();
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/host/spaces")
        .header(HOST, "neha.test")
        .header(axum::http::header::ORIGIN, "https://neha.test")
        .header(
            axum::http::header::COOKIE,
            format!("__Host-neha_host={token}"),
        )
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap();
    hosting.router().oneshot(request).await.unwrap()
}

/// Sends one Operator administration PATCH through the root-domain HTTP route.
#[cfg(feature = "postgres")]
async fn admin_patch_http(
    hosting: &Arc<Hosting>,
    token: &str,
    path: &str,
    body: serde_json::Value,
) -> Response {
    let request = Request::builder()
        .method(Method::PATCH)
        .uri(path)
        .header(HOST, "neha.test")
        .header(axum::http::header::ORIGIN, "https://neha.test")
        .header(
            axum::http::header::COOKIE,
            format!("__Host-neha_host={token}"),
        )
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    hosting.router().oneshot(request).await.unwrap()
}

/// Asserts one sanitized 503 keeps its error code and leaks no internal detail.
#[cfg(feature = "postgres")]
async fn assert_sanitized_503(response: Response, code: &str, message: &str) {
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bytes = axum::body::to_bytes(response.into_body(), 8192)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&bytes).to_lowercase();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["code"], serde_json::json!(code));
    assert_eq!(json["message"], serde_json::json!(message));
    for forbidden in ["compute pool", "pool", "gateway"] {
        assert!(
            !body.contains(forbidden),
            "the {code} 503 must not expose {forbidden:?}: {body}"
        );
    }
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
    let store = HostStore::open(directory.path()).await.unwrap();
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
    let store = HostStore::open(directory.path()).await.unwrap();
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

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_same_pool_space_opens_and_wakes_normally() {
    let supervisor = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let (_directory, hosting, owner) =
        cluster_space_hosting(true, "pool-a", &supervisor.base).await;
    let space = Id::new();
    hosting
        .cp
        .store()
        .insert_space_in_pool(space, "same-pool", "Same", owner.id, "pool-a")
        .await
        .unwrap();
    hosting.cp.spaces().activate_space(space).await.unwrap();
    let path = format!("/internal/spaces/{space}/wake");
    let response = send(&hosting, "neha.example.com", Method::POST, &path, true, "").await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(hosting.spaces.read().await.contains_key(&space));
    assert!(
        hosting.open_runtime("same-pool").await.is_ok(),
        "the same-pool Space stays owned by this Pod"
    );
}

// -------------------------------------------------------------------------
// PostgreSQL compute-pool fixtures
// -------------------------------------------------------------------------

#[cfg(feature = "postgres")]
struct PgFixture {
    _directory: tempfile::TempDir,
    hosting: Arc<Hosting>,
    pool: sqlx::PgPool,
    control: sqlx::PgPool,
    admin: sqlx::PgPool,
    account: Id,
    pool_a: String,
    pool_b: String,
    cleanup: Option<(String, String)>,
}

#[cfg(feature = "postgres")]
impl PgFixture {
    async fn open() -> Option<Self> {
        Self::open_with(true).await
    }

    async fn open_isolated() -> Option<Self> {
        Self::open_with(false).await
    }

    async fn open_with(shared: bool) -> Option<Self> {
        let url = neha_record_sql::postgres::test_database_url()?;
        let directory = tempfile::tempdir().unwrap();
        let (pool, schema) = if shared {
            crate::postgres::test_pool_shared_host(&url).await.unwrap()
        } else {
            crate::postgres::test_pool(&url).await.unwrap()
        };
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let control = crate::postgres::control_pool_from(&pool).await.unwrap();
        let store = HostStore::open_postgres_with_control((*pool).clone(), control.clone())
            .await
            .unwrap();
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let suffix = &suffix[..8];
        let (pool_a, pool_b) = if shared {
            (format!("pool-a-{suffix}"), format!("pool-b-{suffix}"))
        } else {
            ("pool-a".to_owned(), "pool-b".to_owned())
        };
        let mut hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "neha.test".to_owned(),
                origin: "https://neha.test".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let account = hosting
            .cp
            .store()
            .create_account(
                &format!("pool-owner-{suffix}@example.com"),
                "Owner",
                "unused",
                false,
                100,
            )
            .await
            .unwrap();
        let backend: Arc<dyn neha_space::space_backend::SpaceBackend> =
            Arc::new(neha_space::space_backend::postgres::PgSpaceBackend::new(
                (*pool).clone(),
                control.clone(),
            ));
        crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
            runtime.placement = SpacePlacement::cluster_for_test(Role::Host);
            runtime.compute_pool = pool_a.clone();
            runtime.compute_pools = vec![pool_a.clone(), pool_b.clone()];
            runtime.local_compute_pools = vec![pool_a.clone()];
            runtime.workers = neha_space::config::WorkerPlan::Disabled;
        });
        crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
            cp.cluster_pool = Some((*pool).clone());
            cp.proxy = ProxyConfig::cluster_for_test(MOCK_SECRET, "127.0.0.1/32").unwrap();
            cp.space_backend = backend;
        });
        Some(Self {
            _directory: directory,
            hosting,
            pool: (*pool).clone(),
            control,
            admin,
            account: account.id,
            pool_a,
            pool_b,
            cleanup: (!shared).then_some((url, schema)),
        })
    }

    async fn cleanup(self) {
        let PgFixture {
            hosting,
            pool,
            control,
            admin,
            cleanup,
            ..
        } = self;
        drop(hosting);
        pool.close().await;
        control.close().await;
        admin.close().await;
        if let Some((url, schema)) = cleanup {
            neha_record_sql::postgres::drop_test_schema(&url, &schema)
                .await
                .unwrap();
        }
    }

    async fn account(&self) -> neha_host::store::HostAccount {
        self.hosting
            .cp
            .store()
            .account(self.account)
            .await
            .unwrap()
            .unwrap()
    }

    async fn seed_space(&self, id: Id, address: &str, compute_pool: &str, status: &str) -> String {
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let address = format!("{address}-{}", &suffix[..8]);
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at, deleted_at, compute_pool) \
             VALUES ($1, $2, $2, $3, $4, 1, NULL, $5)",
        )
        .bind(id.to_string())
        .bind(&address)
        .bind(self.account.to_string())
        .bind(status)
        .bind(compute_pool)
        .execute(&self.admin)
        .await
        .unwrap();
        address
    }

    async fn seed_node(&self, pod: uuid::Uuid, addr: &str, compute_pool: &str) {
        let label = neha_record_sql::schema::schema_build_label();
        self.seed_node_with_app_version(pod, addr, compute_pool, Some(&label))
            .await;
    }

    async fn seed_node_with_app_version(
        &self,
        pod: uuid::Uuid,
        addr: &str,
        compute_pool: &str,
        app_version: Option<&str>,
    ) {
        sqlx::query(
            "INSERT INTO cluster_nodes \
             (pod_id, pod_addr, last_heartbeat, draining, compute_pool, app_version) \
             VALUES ($1, $2, now(), false, $3, $4) \
             ON CONFLICT(pod_id) DO UPDATE SET pod_addr = excluded.pod_addr, \
             last_heartbeat = now(), draining = false, compute_pool = excluded.compute_pool, \
             app_version = excluded.app_version",
        )
        .bind(pod)
        .bind(addr)
        .bind(compute_pool)
        .bind(app_version)
        .execute(&self.admin)
        .await
        .unwrap();
    }

    async fn set_schema_contract(&self, space: (i64, i64), host: (i64, i64)) {
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $2")
            .bind(space.0)
            .bind(space.1)
            .execute(&self.admin)
            .await
            .unwrap();
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $2")
            .bind(host.0)
            .bind(host.1)
            .execute(&self.admin)
            .await
            .unwrap();
    }

    async fn set_owner(&self, space: Id, pod: uuid::Uuid, epoch: i64) {
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&self.pool, space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO space_leases (space_id, owner_pod_id, fencing_token) \
             VALUES ($1, $2, $3) \
             ON CONFLICT(space_id) DO UPDATE SET owner_pod_id = excluded.owner_pod_id, \
             fencing_token = excluded.fencing_token",
        )
        .bind(*space.as_uuid())
        .bind(pod)
        .bind(epoch)
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn create_space_assigns_the_least_loaded_compute_pool_in_configured_order() {
    let Some(mut fixture) = PgFixture::open().await else {
        return;
    };
    let owner = fixture.account().await;
    let pool_a = fixture.pool_a.clone();
    let pool_b = fixture.pool_b.clone();
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let suffix = &suffix[..8];
    let mut assigned = Vec::new();
    for (name, slug) in [
        ("One", "one"),
        ("Two", "two"),
        ("Three", "three"),
        ("Four", "four"),
    ] {
        let space = fixture
            .hosting
            .create_space(&owner, name, Some(&format!("{slug}-{suffix}")))
            .await
            .unwrap();
        let stored = fixture
            .hosting
            .cp
            .store()
            .space(space.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            stored.compute_pool, space.compute_pool,
            "the assigned pool is persisted on the Space row"
        );
        assigned.push(space.compute_pool);
    }
    assert_eq!(
        assigned,
        [
            pool_a.clone(),
            pool_b.clone(),
            pool_a.clone(),
            pool_b.clone()
        ],
        "equal loads rotate through the configured pool list"
    );

    // A heavier pool-a sends the next Space to the loaded-less pool-b.
    fixture
        .hosting
        .cp
        .store()
        .insert_space_in_pool(
            Id::new(),
            &format!("extra-a-{suffix}"),
            "Extra",
            owner.id,
            &pool_a,
        )
        .await
        .unwrap();
    let next = fixture
        .hosting
        .create_space(&owner, "Five", Some(&format!("five-{suffix}")))
        .await
        .unwrap();
    assert_eq!(next.compute_pool, pool_b);

    // Removing a pool stops new assignments; existing Spaces in it stay put.
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.compute_pools = vec![pool_a.clone()];
    });
    let last = fixture
        .hosting
        .create_space(&owner, "Six", Some(&format!("six-{suffix}")))
        .await
        .unwrap();
    assert_eq!(last.compute_pool, pool_a);
    let existing_pool_b = fixture
        .hosting
        .cp
        .store()
        .all_spaces()
        .await
        .unwrap()
        .into_iter()
        .filter(|space| space.compute_pool == pool_b)
        .count();
    assert_eq!(
        existing_pool_b, 3,
        "existing pool-b Spaces are untouched when the pool stops taking new ones"
    );
    fixture.cleanup().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn wake_space_classifies_gateway_refusals_and_transient_failures() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "wake-status", &fixture.pool_b, "active")
        .await;
    let status = Arc::new(std::sync::atomic::AtomicU16::new(403));
    let responder = Arc::clone(&status);
    let gateway = MockInternal::start(move |_, _| {
        StatusCode::from_u16(responder.load(std::sync::atomic::Ordering::SeqCst)).unwrap()
    })
    .await;
    fixture
        .hosting
        .gateway_url
        .set(gateway.base.clone())
        .unwrap();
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
        let error = fixture.hosting.wake_space(space).await.unwrap_err();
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
    fixture.cleanup().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn wake_space_surfaces_a_misconfigured_gateway_origin_as_a_refusal() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "wake-config", &fixture.pool_b, "active")
        .await;
    fixture
        .hosting
        .gateway_url
        .set("http://127.0.0.1:1/prefix".to_owned())
        .unwrap();
    let error = fixture.hosting.wake_space(space).await.unwrap_err();
    assert!(
        matches!(error, HostingError::WakeRejected(_)),
        "a malformed Gateway origin must surface: {error:?}"
    );
    fixture.cleanup().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_local_pool_control_is_posted_directly_to_the_owner_pod() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "local-control", &fixture.pool_a, "active")
        .await;
    let pod = uuid::Uuid::new_v4();
    let mock = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .seed_node(pod, &mock.authority(), &fixture.pool_a)
        .await;
    fixture.set_owner(space, pod, 1).await;
    assert_eq!(
        fixture.hosting.owner(space).await.unwrap(),
        control::Owner::Remote {
            pod_id: pod,
            address: mock.authority(),
        }
    );
    assert_eq!(
        fixture.hosting.owner_address(space).await.as_deref(),
        Some(mock.authority().as_str())
    );
    let request = control::ControlRequest::SessionRevoke {
        space_id: space,
        account_id: fixture.account,
        session_id: Id::new(),
        stop_work: false,
    };
    assert_eq!(
        fixture.hosting.deliver_control(request).await.unwrap(),
        control::ControlDelivery::Completed
    );
    let calls = mock.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].path,
        format!("/internal/spaces/{space}/session-revoke")
    );
    assert_eq!(
        calls[0].query, None,
        "a local-pool control is posted directly, not gateway-addressed"
    );
    assert!(calls[0].signature_valid);
    assert_eq!(calls[0].host, mock.authority());
    assert!(calls[0].body.contains("\"stop_work\":false"));
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn owner_address_names_only_an_owner_pod_in_this_compute_pool() {
    let Some(mut fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "foreign-owner", &fixture.pool_b, "active")
        .await;
    let pod = uuid::Uuid::new_v4();
    let mock = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .seed_node(pod, &mock.authority(), &fixture.pool_b)
        .await;
    fixture.set_owner(space, pod, 1).await;
    let pool_b = fixture.pool_b.clone();
    assert_eq!(
        fixture.hosting.owner_address(space).await,
        None,
        "a pool-a Pod never names a pool-b owner address"
    );
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.compute_pool = pool_b.clone();
        runtime.local_compute_pools = vec![pool_b.clone()];
    });
    assert_eq!(
        fixture.hosting.owner_address(space).await.as_deref(),
        Some(mock.authority().as_str())
    );
    // A Role::Space Pod with only its own pool configured still names a
    // same-pool owner.
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Space);
        runtime.compute_pool = pool_b.clone();
        runtime.local_compute_pools = vec!["default".to_owned()];
    });
    assert_eq!(
        fixture.hosting.owner_address(space).await.as_deref(),
        Some(mock.authority().as_str()),
        "a Space Pod names an owner in its own pool"
    );
    // A stateless Host whose own pool is absent from its local list must not
    // name that pool's owner address.
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Host);
        runtime.compute_pool = pool_b.clone();
        runtime.local_compute_pools = vec!["default".to_owned()];
    });
    assert_eq!(
        fixture.hosting.owner_address(space).await,
        None,
        "a stateless Host names only local-list owners"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_remote_pool_control_goes_through_the_gateway_signed_with_target_pod() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "remote-control", &fixture.pool_b, "active")
        .await;
    let pod = uuid::Uuid::new_v4();
    fixture
        .seed_node(pod, "10.9.9.9:9999", &fixture.pool_b)
        .await;
    fixture.set_owner(space, pod, 1).await;
    let gateway = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .hosting
        .gateway_url
        .set(gateway.base.clone())
        .unwrap();
    let request = control::ControlRequest::SessionRevoke {
        space_id: space,
        account_id: fixture.account,
        session_id: Id::new(),
        stop_work: true,
    };
    assert_eq!(
        fixture.hosting.deliver_control(request).await.unwrap(),
        control::ControlDelivery::Completed
    );
    let calls = gateway.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].path,
        format!("/internal/spaces/{space}/session-revoke"),
        "internal control routes start at /internal on the Gateway origin"
    );
    assert_eq!(
        calls[0].query.as_deref(),
        Some(format!("target_pod={pod}").as_str())
    );
    assert!(calls[0].signature_valid);
    let signer = live_signer();
    assert!(signer.verify(
        "POST",
        &calls[0].target,
        &calls[0].host,
        &calls[0].signature
    ));
    assert!(
        !signer.verify("POST", &calls[0].path, &calls[0].host, &calls[0].signature),
        "the signed raw target includes the target_pod query"
    );
    assert!(calls[0].body.contains("\"stop_work\":true"));
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_fenced_remote_control_still_names_the_original_owner_pod() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "fenced-remote", &fixture.pool_b, "disabled")
        .await;
    let pod = uuid::Uuid::new_v4();
    fixture
        .seed_node(pod, "10.9.9.9:9999", &fixture.pool_b)
        .await;
    fixture.set_owner(space, pod, 1).await;
    let gateway = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .hosting
        .gateway_url
        .set(gateway.base.clone())
        .unwrap();
    let captured = fixture.hosting.owner(space).await.unwrap();
    assert!(matches!(
        captured,
        control::Owner::Remote { pod_id, .. } if pod_id == pod
    ));
    let epoch = fixture
        .hosting
        .fence_space_with_worker_cleanup(space, true)
        .await
        .unwrap();
    assert_eq!(epoch, 2);
    let lease = neha_record_sql::postgres::cluster::lease_for_test(&fixture.pool, space)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lease.0, None, "the fence cleared the lease owner");
    assert!(!matches!(
        fixture.hosting.owner(space).await.unwrap(),
        control::Owner::Remote { .. }
    ));
    let delivery = fixture
        .hosting
        .deliver_control_to(
            control::ControlRequest::Freeze {
                space_id: space,
                epoch,
            },
            captured,
            true,
        )
        .await
        .unwrap();
    assert_eq!(delivery, control::ControlDelivery::Completed);
    let calls = gateway.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, format!("/internal/spaces/{space}/freeze"));
    assert_eq!(
        calls[0].query.as_deref(),
        Some(format!("target_pod={pod}").as_str()),
        "the fenced stop still targets the original Owner Pod"
    );
    assert!(calls[0].signature_valid);
    assert!(calls[0].body.contains(&format!("\"epoch\":{epoch}")));
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_dead_remote_owner_falls_back_to_cold_worker_cleanup_instead_of_a_fake_204() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "dead-owner", &fixture.pool_b, "active")
        .await;
    let pod = uuid::Uuid::new_v4();
    fixture
        .seed_node(pod, "10.9.9.9:9999", &fixture.pool_b)
        .await;
    let gateway = MockInternal::start(|path, query| {
        if query.is_some_and(|query| query.starts_with("target_pod=")) {
            StatusCode::SERVICE_UNAVAILABLE
        } else if path.ends_with("/stop-workers") {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        }
    })
    .await;
    fixture
        .hosting
        .gateway_url
        .set(gateway.base.clone())
        .unwrap();
    let delivery = fixture
        .hosting
        .deliver_control_to(
            control::ControlRequest::Freeze {
                space_id: space,
                epoch: 5,
            },
            control::Owner::Remote {
                pod_id: pod,
                address: "10.9.9.9:9999".to_owned(),
            },
            true,
        )
        .await
        .unwrap();
    assert_eq!(delivery, control::ControlDelivery::Completed);
    assert!(fixture.hosting.control_retries.lock().await.is_empty());
    let calls = gateway.calls();
    assert!(calls.iter().any(|call| {
        call.path == format!("/internal/spaces/{space}/freeze")
            && call.query.as_deref() == Some(format!("target_pod={pod}").as_str())
    }));
    assert!(
        calls.iter().any(|call| {
            call.path == format!("/internal/spaces/{space}/stop-workers") && call.query.is_none()
        }),
        "the cold fallback stops Workers through the Space's pool, not its dead Owner"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_remote_gateway_failure_never_reports_success() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "remote-failure", &fixture.pool_b, "active")
        .await;
    let gateway = MockInternal::start(|_, _| StatusCode::SERVICE_UNAVAILABLE).await;
    fixture
        .hosting
        .gateway_url
        .set(gateway.base.clone())
        .unwrap();
    let result = fixture
        .hosting
        .deliver_control_to(
            control::ControlRequest::Freeze {
                space_id: space,
                epoch: 5,
            },
            control::Owner::Remote {
                pod_id: uuid::Uuid::new_v4(),
                address: "10.9.9.9:9999".to_owned(),
            },
            true,
        )
        .await;
    assert!(
        result.is_err(),
        "a Gateway 503 must never be reported as a completed control"
    );
    assert_eq!(
        fixture.hosting.control_retries.lock().await.len(),
        1,
        "the unfinished control stays queued"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_cross_gateway_control_uses_the_injectable_five_second_timeout() {
    let Some(mut fixture) = PgFixture::open().await else {
        return;
    };
    assert_eq!(
        fixture.hosting.gateway_control_timeout,
        Duration::from_secs(5)
    );
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.gateway_control_timeout = Duration::from_millis(50);
    });
    let space = Id::new();
    fixture
        .seed_space(space, "slow-gateway", &fixture.pool_b, "active")
        .await;
    let pod = uuid::Uuid::new_v4();
    fixture
        .seed_node(pod, "10.9.9.9:9999", &fixture.pool_b)
        .await;
    fixture.set_owner(space, pod, 1).await;
    let gateway = MockInternal::start_blocked(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .hosting
        .gateway_url
        .set(gateway.base.clone())
        .unwrap();
    let request = control::ControlRequest::SessionRevoke {
        space_id: space,
        account_id: fixture.account,
        session_id: Id::new(),
        stop_work: false,
    };
    let started = tokio::time::Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        fixture.hosting.deliver_control(request),
    )
    .await
    .expect("the injected short timeout bounds the request");
    assert!(result.is_err());
    assert!(started.elapsed() < Duration::from_secs(2));
    tokio::time::timeout(Duration::from_secs(2), gateway.state.reached.notified())
        .await
        .expect("the Gateway received the request");
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_cross_pool_unfreeze_uses_the_longer_unfreeze_timeout() {
    let Some(mut fixture) = PgFixture::open().await else {
        return;
    };
    assert_eq!(
        fixture.hosting.unfreeze_timeout,
        Duration::from_secs(5),
        "a test runtime injects a bounded unfreeze budget"
    );
    assert_eq!(
        fixture.hosting.gateway_control_timeout,
        Duration::from_secs(5)
    );
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.unfreeze_timeout = Duration::from_secs(1);
        runtime.gateway_control_timeout = Duration::from_millis(100);
    });
    let space = Id::new();
    fixture
        .seed_space(space, "slow-unfreeze", &fixture.pool_b, "active")
        .await;
    let gateway = MockInternal::start_blocked(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .hosting
        .gateway_url
        .set(gateway.base.clone())
        .unwrap();
    let started = tokio::time::Instant::now();
    let error = tokio::time::timeout(
        Duration::from_secs(4),
        fixture.hosting.unfreeze_space_through_gateway(space),
    )
    .await
    .expect("the unfreeze has its own bounded timeout")
    .unwrap_err();
    assert!(error.to_string().contains("unfreeze"), "{error}");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(700),
        "a cross-pool unfreeze waits for unfreeze_timeout, not the shorter \
         gateway_control_timeout: {elapsed:?}"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn role_all_stops_remote_pool_workers_through_the_gateway_and_own_pool_locally() {
    let Some(mut fixture) = PgFixture::open().await else {
        return;
    };
    let supervisor = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let gateway = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .hosting
        .gateway_url
        .set(gateway.base.clone())
        .unwrap();
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::All);
        runtime.workers =
            neha_space::config::WorkerPlan::Supervisor(Box::new(WorkerConfig::for_test(
                &supervisor.base,
                "supervisor-secret",
                false,
                Duration::from_secs(60),
            )));
    });
    let local_space = Id::new();
    fixture
        .seed_space(local_space, "role-all-local", &fixture.pool_a, "active")
        .await;
    let remote_space = Id::new();
    fixture
        .seed_space(remote_space, "role-all-remote", &fixture.pool_b, "active")
        .await;

    fixture
        .hosting
        .stop_space_workers_for_control(remote_space, true, 7)
        .await
        .unwrap();
    let calls = gateway.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].path,
        format!("/internal/spaces/{remote_space}/stop-workers")
    );
    assert!(calls[0].signature_valid);
    assert!(calls[0].body.contains("\"epoch\":7"));
    assert!(
        supervisor.calls().is_empty(),
        "a Role::All Pod must not stop its own Supervisor for another pool's Space"
    );

    fixture
        .hosting
        .stop_space_workers_for_control(local_space, true, 9)
        .await
        .unwrap();
    assert_eq!(
        gateway.calls().len(),
        1,
        "a Space in this Pod's pool is stopped locally, not through the Gateway"
    );
    let local_calls = supervisor.calls();
    assert_eq!(local_calls.len(), 1);
    assert_eq!(
        local_calls[0].path,
        format!("/v1/spaces/{local_space}/workers")
    );
    assert_eq!(local_calls[0].query.as_deref(), Some("keep_data=true"));
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn role_all_unfreezes_another_pools_space_through_the_gateway() {
    let Some(mut fixture) = PgFixture::open().await else {
        return;
    };
    let supervisor = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let gateway = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .hosting
        .gateway_url
        .set(gateway.base.clone())
        .unwrap();
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::All);
        runtime.workers =
            neha_space::config::WorkerPlan::Supervisor(Box::new(WorkerConfig::for_test(
                &supervisor.base,
                "supervisor-secret",
                false,
                Duration::from_secs(60),
            )));
    });
    let operator = fixture
        .hosting
        .cp
        .store()
        .create_account(
            &format!(
                "role-all-operator-{}@example.com",
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            ),
            "Operator",
            "unused",
            true,
            100,
        )
        .await
        .unwrap();
    let space = Id::new();
    fixture
        .seed_space(space, "role-all-unfreeze", &fixture.pool_b, "disabled")
        .await;
    let unfrozen = fixture
        .hosting
        .set_space_disabled(&operator, space, false)
        .await
        .unwrap();
    assert_eq!(unfrozen.status, SpaceStatus::Active);
    let calls = gateway.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, format!("/internal/spaces/{space}/unfreeze"));
    assert!(calls[0].signature_valid);
    assert!(
        supervisor.calls().is_empty(),
        "another pool's Space must not touch this Pod's Supervisor"
    );
    assert!(
        fixture.hosting.spaces.read().await.is_empty(),
        "another pool's Space must not open a local runtime"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn admin_freeze_and_unfreeze_failures_answer_sanitized_503() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let operator = fixture
        .hosting
        .cp
        .store()
        .create_account(
            &format!("pool-operator-{}@example.com", &suffix[..8]),
            "Operator",
            "unused",
            true,
            100,
        )
        .await
        .unwrap();
    let account = fixture.account().await;
    let token = format!("pool-admin-session-{}", &suffix[..8]);
    fixture
        .hosting
        .cp
        .store()
        .create_session(
            operator.id,
            "browser",
            "",
            &neha_host::store::hash_token(&token),
        )
        .await
        .unwrap();
    let pod = uuid::Uuid::new_v4();
    fixture
        .seed_node(pod, "10.9.9.9:9999", &fixture.pool_b)
        .await;
    let active_space = Id::new();
    fixture
        .seed_space(active_space, "freeze-detail", &fixture.pool_b, "active")
        .await;
    fixture.set_owner(active_space, pod, 1).await;
    let disabled_space = Id::new();
    fixture
        .seed_space(
            disabled_space,
            "unfreeze-detail",
            &fixture.pool_b,
            "disabled",
        )
        .await;

    // The remote Owner's pool has no Gateway URL configured, so freeze
    // delivery fails with an internal pool reason; the response stays generic.
    let response = admin_patch_http(
        &fixture.hosting,
        &token,
        &format!("/api/host/admin/accounts/{}", account.id),
        serde_json::json!({"disabled": true}),
    )
    .await;
    assert_sanitized_503(
        response,
        "freeze_incomplete",
        "the Account is disabled, but its Spaces could not cancel their Runs; retry the disable request",
    )
    .await;

    let response = admin_patch_http(
        &fixture.hosting,
        &token,
        &format!("/api/host/admin/spaces/{disabled_space}"),
        serde_json::json!({"disabled": false}),
    )
    .await;
    assert_sanitized_503(
        response,
        "unfreeze_incomplete",
        "the Space could not be unfrozen; retry later",
    )
    .await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn remote_pool_wake_stop_workers_and_unfreeze_go_through_the_gateway() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "remote-ops", &fixture.pool_b, "active")
        .await;
    let gateway = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .hosting
        .gateway_url
        .set(gateway.base.clone())
        .unwrap();
    fixture.hosting.wake_space(space).await.unwrap();
    fixture
        .hosting
        .stop_space_workers_for_control(space, true, 7)
        .await
        .unwrap();
    fixture
        .hosting
        .unfreeze_space_through_gateway(space)
        .await
        .unwrap();
    let calls = gateway.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].path, format!("/internal/spaces/{space}/wake"));
    assert_eq!(
        calls[1].path,
        format!("/internal/spaces/{space}/stop-workers")
    );
    assert_eq!(calls[2].path, format!("/internal/spaces/{space}/unfreeze"));
    for call in &calls {
        assert!(
            call.query.is_none(),
            "only targeted controls carry a target_pod query"
        );
        assert!(call.signature_valid);
    }
    assert!(calls[1].body.contains("\"epoch\":7"));
    assert!(calls[1].body.contains("\"keep_data\":true"));
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn cold_stop_workers_targets_a_healthy_pod_in_the_spaces_own_pool() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "local-stop", &fixture.pool_a, "active")
        .await;
    let pod_a = uuid::Uuid::new_v4();
    let pod_b = uuid::Uuid::new_v4();
    let mock_a = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let mock_b = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .seed_node(pod_a, &mock_a.authority(), &fixture.pool_a)
        .await;
    fixture
        .seed_node(pod_b, &mock_b.authority(), &fixture.pool_b)
        .await;
    fixture
        .hosting
        .stop_space_workers_for_control(space, true, 3)
        .await
        .unwrap();
    let calls = mock_a.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].path,
        format!("/internal/spaces/{space}/stop-workers")
    );
    assert!(calls[0].signature_valid);
    assert!(calls[0].body.contains("\"epoch\":3"));
    assert!(
        mock_b.calls().is_empty(),
        "a pool-b Pod is never chosen for a pool-a Space"
    );

    // No healthy node in the Space's pool fails closed rather than using pool-b.
    sqlx::query(
        "UPDATE cluster_nodes SET last_heartbeat = now() - interval '60 seconds' \
         WHERE pod_id = $1",
    )
    .bind(pod_a)
    .execute(&fixture.admin)
    .await
    .unwrap();
    assert!(
        fixture
            .hosting
            .stop_space_workers_for_control(space, true, 3)
            .await
            .is_err()
    );
    assert!(mock_b.calls().is_empty());
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn worker_cleanup_retry_touches_only_this_pools_spaces() {
    let Some(mut fixture) = PgFixture::open().await else {
        return;
    };
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::All);
    });
    let pool_a = Id::new();
    let pool_b = Id::new();
    fixture
        .seed_space(pool_a, "cleanup-a", &fixture.pool_a, "disabled")
        .await;
    fixture
        .seed_space(pool_b, "cleanup-b", &fixture.pool_b, "disabled")
        .await;
    for space in [pool_a, pool_b] {
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&fixture.pool, space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO space_leases (space_id, owner_pod_id, fencing_token) \
             VALUES ($1, NULL, 3) \
             ON CONFLICT(space_id) DO UPDATE SET owner_pod_id = NULL, fencing_token = 3",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&fixture.pool, space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO space_worker_cleanups (space_id, epoch, keep_data, created_at) \
             VALUES ($1, 3, true, 1) \
             ON CONFLICT(space_id) DO UPDATE SET epoch = 3",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    fixture
        .hosting
        .retry_pending_worker_cleanups()
        .await
        .unwrap();
    let remaining_a: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_worker_cleanups WHERE space_id = $1")
            .bind(*pool_a.as_uuid())
            .fetch_one(&fixture.admin)
            .await
            .unwrap();
    let remaining_b: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_worker_cleanups WHERE space_id = $1")
            .bind(*pool_b.as_uuid())
            .fetch_one(&fixture.admin)
            .await
            .unwrap();
    assert_eq!(remaining_a, 0, "the pool-a cleanup is confirmed");
    assert_eq!(
        remaining_b, 1,
        "the pool-b cleanup is left for the pool-b Pods"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn member_cleanup_retry_delivers_only_for_this_pools_spaces() {
    let Some(mut fixture) = PgFixture::open().await else {
        return;
    };
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::All);
    });
    let pool_a = Id::new();
    let pool_b = Id::new();
    fixture
        .seed_space(pool_a, "member-a", &fixture.pool_a, "active")
        .await;
    fixture
        .seed_space(pool_b, "member-b", &fixture.pool_b, "active")
        .await;
    for space in [pool_a, pool_b] {
        sqlx::query(
            "INSERT INTO space_members (space_id, account_id, role, created_at, left_at) \
             VALUES ($1, $2, 'member', 1, 2)",
        )
        .bind(space.to_string())
        .bind(fixture.account.to_string())
        .execute(&fixture.admin)
        .await
        .unwrap();
    }
    let mock_a = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let mock_b = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let pod_a = uuid::Uuid::new_v4();
    let pod_b = uuid::Uuid::new_v4();
    fixture
        .seed_node(pod_a, &mock_a.authority(), &fixture.pool_a)
        .await;
    fixture
        .seed_node(pod_b, &mock_b.authority(), &fixture.pool_b)
        .await;
    fixture.set_owner(pool_a, pod_a, 1).await;
    fixture.set_owner(pool_b, pod_b, 1).await;
    fixture
        .hosting
        .retry_pending_member_cleanups()
        .await
        .unwrap();
    let calls = mock_a.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].path,
        format!("/internal/spaces/{pool_a}/member-cleanup")
    );
    assert!(calls[0].signature_valid);
    assert!(
        mock_b.calls().is_empty(),
        "a pool-b Space's Member cleanup is not driven by a pool-a Pod"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn wake_round_scans_only_due_spaces_in_this_compute_pool() {
    let Some(mut fixture) = PgFixture::open().await else {
        return;
    };
    let pool_a = Id::new();
    let pool_b = Id::new();
    fixture
        .seed_space(pool_a, "wake-a", &fixture.pool_a, "active")
        .await;
    fixture
        .seed_space(pool_b, "wake-b", &fixture.pool_b, "active")
        .await;
    for space in [pool_a, pool_b] {
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&fixture.pool, space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO space_next_wakeups (space_id, next_due_at) VALUES ($1, 1) \
             ON CONFLICT(space_id) DO UPDATE SET next_due_at = 1",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    let gateway = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .hosting
        .gateway_url
        .set(gateway.base.clone())
        .unwrap();
    let node = neha_record_sql::postgres::cluster::ClusterNode::start(
        fixture.control.clone(),
        "127.0.0.1:1".to_owned(),
        &fixture.pool_a,
    )
    .await
    .unwrap();
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_with_node_for_test(Role::Space, node);
        runtime.directory_drift.lock().unwrap().last_cluster_run = Some(std::time::Instant::now());
    });
    fixture
        .hosting
        .cluster_round(true, &mut crate::runtime::ClusterRejoin::default())
        .await
        .unwrap();
    fixture.hosting.wait_for_background_wakes_for_test().await;
    let calls = gateway.calls();
    assert_eq!(calls.len(), 1, "only the due pool-a Space is woken");
    assert_eq!(calls[0].path, format!("/internal/spaces/{pool_a}/wake"));
    assert!(calls[0].signature_valid);
    assert_eq!(
        neha_record_sql::postgres::cluster::next_wakeup(&fixture.pool, pool_b)
            .await
            .unwrap(),
        Some(neha::time::Timestamp::from_microseconds(1).unwrap()),
        "the pool-b wakeup is left for the pool-b scanner"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn wake_round_and_worker_cleanup_retry_fall_back_without_poisoning_the_scanner() {
    let Some(mut fixture) = PgFixture::open_isolated().await else {
        return;
    };
    let space_a = Id::new();
    let space_b = Id::new();
    fixture
        .seed_space(space_a, "wake-fallback-a", &fixture.pool_a, "active")
        .await;
    fixture
        .seed_space(space_b, "wake-fallback-b", &fixture.pool_a, "active")
        .await;
    let gateway = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .hosting
        .gateway_url
        .set(gateway.base.clone())
        .unwrap();
    let node = neha_record_sql::postgres::cluster::ClusterNode::start(
        fixture.control.clone(),
        "127.0.0.1:1".to_owned(),
        &fixture.pool_a,
    )
    .await
    .unwrap();
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_with_node_for_test(Role::Space, node);
        runtime.directory_drift.lock().unwrap().last_cluster_run = Some(std::time::Instant::now());
    });

    // 1. The function exists but the runtime role lost EXECUTE: the probe
    // selects the per-Space loop before the scanner transaction opens, so the
    // old path commits successfully instead of failing with 25P02.
    sqlx::query("REVOKE EXECUTE ON FUNCTION neha_due_wakeups(INT) FROM neha_runtime")
        .execute(&fixture.admin)
        .await
        .expect("the function EXECUTE grant is revoked");
    seed_due_wakeup(&fixture.pool, space_a).await;
    fixture
        .hosting
        .cluster_round(true, &mut crate::runtime::ClusterRejoin::default())
        .await
        .expect("the permission-denied fallback succeeds");
    fixture.hosting.wait_for_background_wakes_for_test().await;
    let calls = gateway.calls();
    assert_eq!(
        calls.len(),
        1,
        "only the due Space is woken through the old per-Space path"
    );
    assert_eq!(calls[0].path, format!("/internal/spaces/{space_a}/wake"));

    // 2. The function is missing entirely (N-1 schema): drop it, clear the
    // cached probe, and verify a second scan also succeeds through the old
    // path inside a fresh scanner transaction.
    clear_due_wakeup(&fixture.pool, space_a).await;
    sqlx::query("DROP FUNCTION neha_due_wakeups(INT)")
        .execute(&fixture.admin)
        .await
        .expect("the additive wakeup function is dropped");
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        *runtime
            .wake_scan_fast_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    });
    seed_due_wakeup(&fixture.pool, space_b).await;
    fixture
        .hosting
        .cluster_round(true, &mut crate::runtime::ClusterRejoin::default())
        .await
        .expect("the missing-function fallback succeeds");
    fixture.hosting.wait_for_background_wakes_for_test().await;
    let calls = gateway.calls();
    assert_eq!(
        calls.len(),
        2,
        "the missing-function fallback wakes the second due Space"
    );
    assert_eq!(calls[1].path, format!("/internal/spaces/{space_b}/wake"));

    // 3. The Worker cleanup retry also falls back to the per-Space lookup when
    // the additive scan function is missing.
    sqlx::query("DROP FUNCTION neha_pending_worker_cleanups()")
        .execute(&fixture.admin)
        .await
        .expect("the additive Worker cleanup function is dropped");
    let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&fixture.pool, space_b)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO space_leases (space_id, owner_pod_id, fencing_token) \
         VALUES ($1, NULL, 3) \
         ON CONFLICT(space_id) DO UPDATE SET owner_pod_id = NULL, fencing_token = 3",
    )
    .bind(*space_b.as_uuid())
    .execute(tx.conn_mut())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO space_worker_cleanups (space_id, epoch, keep_data, created_at) \
         VALUES ($1, 3, true, 1) \
         ON CONFLICT(space_id) DO UPDATE SET epoch = 3, keep_data = true",
    )
    .bind(*space_b.as_uuid())
    .execute(tx.conn_mut())
    .await
    .unwrap();
    tx.commit().await.unwrap();
    fixture
        .hosting
        .retry_pending_worker_cleanups()
        .await
        .expect("the fallback Worker cleanup retry succeeds");
    let remaining: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_worker_cleanups WHERE space_id = $1")
            .bind(*space_b.as_uuid())
            .fetch_one(&fixture.admin)
            .await
            .unwrap();
    assert_eq!(
        remaining, 0,
        "the fallback retry clears the pool's pending Worker cleanup"
    );
    fixture.cleanup().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_slow_cold_wake_does_not_block_cluster_round_or_get_cancelled() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "slow-wake", &fixture.pool_a, "active")
        .await;
    {
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&fixture.pool, space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO space_next_wakeups (space_id, next_due_at) VALUES ($1, 1) \
             ON CONFLICT(space_id) DO UPDATE SET next_due_at = 1",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    let node = neha_record_sql::postgres::cluster::ClusterNode::start(
        fixture.control.clone(),
        "127.0.0.1:1".to_owned(),
        &fixture.pool_a,
    )
    .await
    .unwrap();
    let mut hosting = fixture.hosting;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_with_node_for_test(Role::Space, node);
        runtime.directory_drift.lock().unwrap().last_cluster_run = Some(std::time::Instant::now());
    });
    let (reached, release) = crate::runtime::test_support::pause_open_for_test(space);
    let mut rejoin = crate::runtime::ClusterRejoin::default();
    let scan = hosting.cluster_round(true, &mut rejoin);
    tokio::time::timeout(Duration::from_secs(1), scan)
        .await
        .expect("wake scanning never waits for a cold open")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), reached.notified())
        .await
        .expect("the cold wake activation started");
    release.notify_one();
    hosting.wait_for_background_wakes_for_test().await;
    assert!(
        hosting.spaces.read().await.contains_key(&space),
        "the slow wake still activates its Space"
    );
}

#[cfg(feature = "postgres")]
async fn seed_due_wakeup(pool: &sqlx::PgPool, space: Id) {
    let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(pool, space)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO space_next_wakeups (space_id, next_due_at) VALUES ($1, 1) \
         ON CONFLICT(space_id) DO UPDATE SET next_due_at = 1",
    )
    .bind(*space.as_uuid())
    .execute(tx.conn_mut())
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[cfg(feature = "postgres")]
async fn clear_due_wakeup(pool: &sqlx::PgPool, space: Id) {
    let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(pool, space)
        .await
        .unwrap();
    sqlx::query("DELETE FROM space_next_wakeups WHERE space_id = $1")
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_blocked_space_lookup_times_out_and_retries_after_recovery() {
    let Some(mut fixture) = PgFixture::open_isolated().await else {
        return;
    };
    let space = Id::new();
    let address = fixture
        .seed_space(space, "blocked-lookup", &fixture.pool_a, "active")
        .await;
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Space);
    });
    let hosting = Arc::clone(&fixture.hosting);
    let mut block = fixture.admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE host_spaces IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *block)
        .await
        .unwrap();
    tokio::time::pause();
    let hosting_task = Arc::clone(&hosting);
    let lookup_address = address.clone();
    let lookup = tokio::spawn(async move { hosting_task.open_runtime(&lookup_address).await });
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert!(!lookup.is_finished(), "the host-row read is blocked");
    tokio::time::advance(BACKGROUND_STEP_TIMEOUT).await;
    let result = lookup.await.expect("the lookup task");
    assert_eq!(
        result.err(),
        Some(StatusCode::SERVICE_UNAVAILABLE),
        "the blocked lookup times out"
    );
    tokio::time::resume();
    block.commit().await.unwrap();
    let runtime = tokio::time::timeout(Duration::from_secs(5), hosting.open_runtime(&address))
        .await
        .expect("the retry is bounded")
        .expect("the retry opens the Space");
    assert!(!runtime.is_closed());
    drop(runtime);
    drop(hosting);
    fixture.cleanup().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_fenced_rejoin_cancels_a_paused_wake_and_retries_next_scan() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "cancelled-wake", &fixture.pool_a, "active")
        .await;
    seed_due_wakeup(&fixture.pool, space).await;
    let node = neha_record_sql::postgres::cluster::ClusterNode::start(
        fixture.control.clone(),
        "127.0.0.1:1".to_owned(),
        &fixture.pool_a,
    )
    .await
    .unwrap();
    let old_pod = node.pod_id();
    let mut hosting = fixture.hosting;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement =
            SpacePlacement::cluster_with_node_for_test(Role::Space, Arc::clone(&node));
        runtime.directory_drift.lock().unwrap().last_cluster_run = Some(std::time::Instant::now());
    });
    let (reached, release) = crate::runtime::pause_before_publish_for_test(space);
    let mut rejoin = crate::runtime::ClusterRejoin::default();
    hosting.cluster_round(true, &mut rejoin).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the wake activation reaches its publish pause");
    node.expire_watchdog_for_test();
    hosting.cluster_round(false, &mut rejoin).await.unwrap();
    let current = hosting.placement.cluster_node().expect("the rejoined node");
    assert_ne!(current.pod_id(), old_pod);
    assert!(!current.is_fenced());
    assert!(hosting.background_wakes.lock().await.is_empty());
    assert_eq!(
        Arc::strong_count(&node),
        1,
        "the cancelled wake released its captured fenced generation"
    );
    release.notify_one();
    hosting.cluster_round(true, &mut rejoin).await.unwrap();
    hosting.wait_for_background_wakes_for_test().await;
    assert!(
        hosting.spaces.read().await.contains_key(&space),
        "the next scan retries the still-pending due wake"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn wake_activations_are_bounded_and_remaining_due_spaces_retry() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let max = crate::runtime::lifecycle::MAX_CONCURRENT_WAKES;
    let total = max + 2;
    let mut spaces = Vec::new();
    let mut pauses = Vec::new();
    for index in 0..total {
        let space = Id::new();
        fixture
            .seed_space(
                space,
                &format!("bounded-wake-{index}"),
                &fixture.pool_a,
                "active",
            )
            .await;
        seed_due_wakeup(&fixture.pool, space).await;
        let (reached, release) = crate::runtime::test_support::pause_open_for_test(space);
        pauses.push((space, reached, release));
        spaces.push(space);
    }
    let node = neha_record_sql::postgres::cluster::ClusterNode::start(
        fixture.control.clone(),
        "127.0.0.1:1".to_owned(),
        &fixture.pool_a,
    )
    .await
    .unwrap();
    let mut hosting = fixture.hosting;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_with_node_for_test(Role::Space, node);
        runtime.directory_drift.lock().unwrap().last_cluster_run = Some(std::time::Instant::now());
    });
    let mut rejoin = crate::runtime::ClusterRejoin::default();
    hosting.cluster_round(true, &mut rejoin).await.unwrap();
    let mut started = Vec::new();
    for (space, reached, _) in &pauses {
        if tokio::time::timeout(Duration::from_secs(1), reached.notified())
            .await
            .is_ok()
        {
            started.push(*space);
        }
    }
    assert_eq!(
        started.len(),
        max,
        "only the capped number of activations start"
    );
    assert_eq!(hosting.background_wakes.lock().await.len(), max);
    for (space, _, release) in &pauses {
        if started.contains(space) {
            release.notify_one();
        }
    }
    hosting.wait_for_background_wakes_for_test().await;
    for space in &started {
        assert!(hosting.spaces.read().await.contains_key(space));
        clear_due_wakeup(&fixture.pool, *space).await;
    }
    hosting.cluster_round(true, &mut rejoin).await.unwrap();
    let mut remaining = Vec::new();
    for (space, reached, _) in &pauses {
        if !started.contains(space) {
            tokio::time::timeout(Duration::from_secs(5), reached.notified())
                .await
                .expect("the remaining due wake starts on the next scan");
            remaining.push(*space);
        }
    }
    assert_eq!(remaining.len(), total - max);
    for (space, _, release) in &pauses {
        if remaining.contains(space) {
            release.notify_one();
        }
    }
    hosting.wait_for_background_wakes_for_test().await;
    let open = hosting.spaces.read().await;
    for space in &spaces {
        assert!(
            open.contains_key(space),
            "every due Space eventually activates"
        );
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn wake_budget_rotates_past_cancelled_due_spaces() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let max = crate::runtime::lifecycle::MAX_CONCURRENT_WAKES;
    let total = max + 2;
    let mut pauses = Vec::new();
    for index in 0..total {
        let space = Id::new();
        fixture
            .seed_space(
                space,
                &format!("rotating-wake-{index}"),
                &fixture.pool_a,
                "active",
            )
            .await;
        sqlx::query("UPDATE host_spaces SET created_at = $2 WHERE id = $1")
            .bind(space.to_string())
            .bind(100 + i64::try_from(index).unwrap())
            .execute(&fixture.admin)
            .await
            .unwrap();
        seed_due_wakeup(&fixture.pool, space).await;
        let (reached, release) = crate::runtime::test_support::pause_open_for_test(space);
        pauses.push((space, reached, release));
    }
    let node = neha_record_sql::postgres::cluster::ClusterNode::start(
        fixture.control.clone(),
        "127.0.0.1:1".to_owned(),
        &fixture.pool_a,
    )
    .await
    .unwrap();
    let mut hosting = fixture.hosting;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_with_node_for_test(Role::Space, node);
        runtime.directory_drift.lock().unwrap().last_cluster_run = Some(std::time::Instant::now());
    });
    let mut rejoin = crate::runtime::ClusterRejoin::default();
    hosting.cluster_round(true, &mut rejoin).await.unwrap();
    let wakes_after = hosting.background_wakes.lock().await.len();
    let mut started = Vec::new();
    for (space, reached, _) in &pauses {
        if tokio::time::timeout(Duration::from_secs(1), reached.notified())
            .await
            .is_ok()
        {
            started.push(*space);
        }
    }
    assert_eq!(
        started.len(),
        max,
        "only the capped activations start (wakes={wakes_after})"
    );
    // Cancel the first four activations as failed/wedged; their due rows stay.
    hosting.abort_all_background_wakes().await;
    assert!(hosting.background_wakes.lock().await.is_empty());
    let remaining: Vec<Id> = pauses
        .iter()
        .map(|(space, _, _)| *space)
        .filter(|space| !started.contains(space))
        .collect();
    assert_eq!(remaining.len(), total - max);
    hosting.cluster_round(true, &mut rejoin).await.unwrap();
    for space in &remaining {
        let (_, reached, _) = pauses.iter().find(|(id, _, _)| id == space).unwrap();
        tokio::time::timeout(Duration::from_secs(5), reached.notified())
            .await
            .expect("the rotation reaches a later due Space after failures");
    }
    // Release every pause: `open_runtime_for` is cancellation-safe, so the
    // earlier openings stay in flight until released when the next scan
    // wraps around and attaches to them.
    for (_, _, release) in &pauses {
        release.notify_one();
    }
    hosting.wait_for_background_wakes_for_test().await;
    let open = hosting.spaces.read().await;
    for space in &remaining {
        assert!(
            open.contains_key(space),
            "a later due Space activates after earlier slots fail"
        );
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn channel_cluster_pods_returns_only_nodes_in_this_pods_compute_pool() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let pod_a = uuid::Uuid::new_v4();
    let pod_b = uuid::Uuid::new_v4();
    fixture
        .seed_node(pod_a, "10.1.0.7:7337", &fixture.pool_a)
        .await;
    fixture
        .seed_node(pod_b, "10.1.0.7:7337", &fixture.pool_b)
        .await;
    let (pods, now) = crate::channel::cluster_pods(&fixture.hosting).await;
    assert_eq!(
        pods,
        vec![pod_a.to_string()],
        "a pool-b node on an overlapping address is excluded"
    );
    assert!(now.is_some());
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn compute_pool_lock_keys_isolate_pools_and_keep_the_default_key() {
    let Some(fixture) = PgFixture::open_isolated().await else {
        return;
    };
    let store = fixture.hosting.cp.store();
    // pool-a holds its lease; pool-b can run its maintenance concurrently.
    let pool_a = store
        .try_pool_maintenance_lock("pool-a")
        .await
        .unwrap()
        .expect("the pool-a lease");
    let pool_b = store.try_pool_maintenance_lock("pool-b").await.unwrap();
    assert!(
        pool_b.is_some(),
        "a different pool's maintenance lease runs concurrently"
    );
    drop(pool_b);
    for _ in 0..200 {
        if store
            .try_pool_maintenance_lock("pool-a")
            .await
            .unwrap()
            .is_none()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        store
            .try_pool_maintenance_lock("pool-a")
            .await
            .unwrap()
            .is_none(),
        "one runner per compute pool"
    );
    // A queued second connection may still observe pool-b's dropped lease; wait
    // for the rollback to land before asserting the default key.
    drop(pool_a);
    let mut default = None;
    for _ in 0..200 {
        if let Some(lock) = store.try_pool_maintenance_lock("default").await.unwrap() {
            default = Some(lock);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let _default = default.expect("the default pool lease is free after pool-a ends");
    assert!(
        store.try_maintenance_lock().await.unwrap().is_none(),
        "the default pool lease is the legacy Host maintenance key"
    );
    drop(_default);

    // The wake scanner keeps the legacy key for the default pool.
    let mut legacy = fixture.control.begin().await.unwrap();
    let legacy_acquired: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock(734_220_004, \
         hashtext(COALESCE(current_schema(), '')))",
    )
    .fetch_one(&mut *legacy)
    .await
    .unwrap();
    assert!(legacy_acquired);
    assert!(
        neha_record_sql::postgres::cluster::try_wake_scanner_lock(&fixture.pool, "default")
            .await
            .unwrap()
            .is_none(),
        "the default wake scanner keeps the N-1 lock key"
    );
    let other_pool =
        neha_record_sql::postgres::cluster::try_wake_scanner_lock(&fixture.pool, "pool-a")
            .await
            .unwrap();
    assert!(
        other_pool.is_some(),
        "another pool's wake scanner is independent of the default key"
    );
    drop(other_pool);
    legacy.rollback().await.unwrap();
    fixture.cleanup().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_wrong_pool_space_never_claims_a_lease_or_reaches_the_supervisor() {
    let Some(mut fixture) = PgFixture::open().await else {
        return;
    };
    let supervisor = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let node = neha_record_sql::postgres::cluster::ClusterNode::start(
        fixture.control.clone(),
        "127.0.0.1:7337".to_owned(),
        &fixture.pool_a,
    )
    .await
    .unwrap();
    let space = Id::new();
    let address = fixture
        .seed_space(space, "foreign-lease", &fixture.pool_b, "active")
        .await;
    let pool_a = fixture.pool_a.clone();
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_with_node_for_test(Role::Space, node);
        runtime.workers =
            neha_space::config::WorkerPlan::Supervisor(Box::new(WorkerConfig::for_test(
                &supervisor.base,
                "supervisor-secret",
                false,
                Duration::from_secs(60),
            )));
        runtime.compute_pool = pool_a.clone();
        runtime.local_compute_pools = vec![pool_a.clone()];
    });
    let response = send(
        &fixture.hosting,
        &format!("{address}.neha.test"),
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
    assert!(fixture.hosting.spaces.read().await.is_empty());
    for action in ["wake", "freeze"] {
        let path = format!("/internal/spaces/{space}/{action}");
        let response = send(
            &fixture.hosting,
            "neha.test",
            Method::POST,
            &path,
            true,
            "{\"epoch\":1}",
        )
        .await;
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
        assert!(
            response
                .headers()
                .get(neha::cluster::OWNER_ADDR_HEADER)
                .is_none()
        );
    }
    assert!(
        neha_record_sql::postgres::cluster::lease_for_test(&fixture.pool, space)
            .await
            .unwrap()
            .is_none(),
        "the wrong-pool guard refuses before a lease can be claimed"
    );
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
    #[cfg(feature = "postgres")]
    {
        hosting
            .wake_space(space)
            .await
            .expect("wake goes local without a configured Gateway URL");
        assert!(hosting.spaces.read().await.contains_key(&space));
    }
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
        let store = HostStore::open(directory.path()).await.unwrap();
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

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_least_loaded_creates_stay_balanced() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let owner = fixture.account().await;
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let suffix = &suffix[..8];
    let hosting = Arc::clone(&fixture.hosting);
    let mut tasks = tokio::task::JoinSet::new();
    for index in 0..6 {
        let hosting = Arc::clone(&hosting);
        let owner = owner.clone();
        let address = format!("balanced-{suffix}-{index}");
        tasks.spawn(async move {
            hosting
                .create_space(&owner, &format!("Concurrent {index}"), Some(&address))
                .await
                .unwrap()
                .compute_pool
        });
    }
    let mut assigned = Vec::new();
    while let Some(result) = tasks.join_next().await {
        assigned.push(result.unwrap());
    }
    let pool_a = assigned
        .iter()
        .filter(|pool| *pool == &fixture.pool_a)
        .count();
    let pool_b = assigned
        .iter()
        .filter(|pool| *pool == &fixture.pool_b)
        .count();
    assert_eq!(pool_a + pool_b, 6, "{assigned:?}");
    assert_eq!(
        (pool_a, pool_b),
        (3, 3),
        "concurrent creates must not all observe the same load and pile into one pool: {assigned:?}"
    );
    let spaces: Vec<_> = hosting
        .cp
        .store()
        .all_spaces()
        .await
        .unwrap()
        .into_iter()
        .filter(|space| space.owner_account_id == owner.id)
        .collect();
    assert_eq!(spaces.len(), 6);
    for space in spaces {
        assert!(
            space.compute_pool == fixture.pool_a || space.compute_pool == fixture.pool_b,
            "unexpected compute pool: {}",
            space.compute_pool
        );
    }
    fixture.cleanup().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn non_default_pool_allocation_waits_for_previous_space_pods() {
    let Some(mut fixture) = PgFixture::open_isolated().await else {
        return;
    };
    let owner = fixture.account().await;
    let current_pod = uuid::Uuid::new_v4();
    let old_pod = uuid::Uuid::new_v4();
    fixture
        .seed_node(current_pod, "10.0.0.1:7337", "pool-a")
        .await;
    fixture
        .seed_node_with_app_version(old_pod, "10.0.0.2:7337", "pool-a", None)
        .await;
    let before = fixture
        .hosting
        .cp
        .store()
        .all_space_rows()
        .await
        .unwrap()
        .len();
    let error = fixture
        .hosting
        .create_space(&owner, "Blocked", None)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, HostingError::ComputePoolUnavailable(message) if message.contains("previous Space Pods")),
        "an N-1 Space Pod blocks non-default pools: {error}"
    );
    assert_eq!(
        fixture
            .hosting
            .cp
            .store()
            .all_space_rows()
            .await
            .unwrap()
            .len(),
        before,
        "a refused non-default allocation writes no Space row"
    );
    // Default-only allocation stays available while old Pods drain (N-1).
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.compute_pools = vec!["default".to_owned()];
    });
    let default_space = fixture
        .hosting
        .create_space(&owner, "Default Compatible", None)
        .await
        .unwrap();
    assert_eq!(default_space.compute_pool, "default");

    // Once the old Pod is gone, non-default pools may take new Spaces.
    sqlx::query("DELETE FROM cluster_nodes WHERE pod_id = $1")
        .bind(old_pod)
        .execute(&fixture.admin)
        .await
        .unwrap();
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.compute_pools = vec!["default".to_owned(), "pool-b".to_owned()];
    });
    let next = fixture
        .hosting
        .create_space(&owner, "Pool B", None)
        .await
        .unwrap();
    assert_eq!(
        next.compute_pool, "pool-b",
        "lowest load wins once the N-1 Pod is gone (default 1, pool-b 0)"
    );
    let another = fixture
        .hosting
        .create_space(&owner, "Tie Break", None)
        .await
        .unwrap();
    assert_eq!(
        another.compute_pool, "default",
        "a tie goes to the earlier configured pool"
    );
    fixture.cleanup().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_captured_remote_owner_without_a_known_pool_is_never_dialled() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let mock = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let gateway = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .hosting
        .gateway_url
        .set(gateway.base.clone())
        .unwrap();
    let pod = uuid::Uuid::new_v4();
    let missing = Id::new();
    let result = fixture
        .hosting
        .deliver_control_to(
            control::ControlRequest::SessionRevoke {
                space_id: missing,
                account_id: fixture.account,
                session_id: Id::new(),
                stop_work: false,
            },
            control::Owner::Remote {
                pod_id: pod,
                address: mock.authority(),
            },
            true,
        )
        .await;
    assert!(result.is_err(), "a missing Host row fails closed");
    assert!(
        mock.calls().is_empty(),
        "a missing Host row must not fall back to a local direct dial"
    );
    assert!(gateway.calls().is_empty());
    assert_eq!(fixture.hosting.control_retries.lock().await.len(), 1);

    // Interleaving: the Owner was captured before the Host row vanished.
    let space = Id::new();
    fixture
        .seed_space(space, "vanished-owner", &fixture.pool_b, "active")
        .await;
    fixture
        .seed_node(pod, &mock.authority(), &fixture.pool_b)
        .await;
    fixture.set_owner(space, pod, 1).await;
    let captured = fixture.hosting.owner(space).await.unwrap();
    assert!(matches!(captured, control::Owner::Remote { .. }));
    sqlx::query("DELETE FROM host_spaces WHERE id = $1")
        .bind(space.to_string())
        .execute(&fixture.admin)
        .await
        .unwrap();
    let result = fixture
        .hosting
        .deliver_control_to(
            control::ControlRequest::Freeze {
                space_id: space,
                epoch: 2,
            },
            captured,
            true,
        )
        .await;
    assert!(result.is_err(), "a vanished Host row fails closed");
    assert!(
        mock.calls().is_empty(),
        "the captured remote address must not be dialled after the row vanished"
    );
    assert!(
        gateway.calls().is_empty(),
        "an unknown pool must not be assumed remote either"
    );

    // A malformed stored pool is refused the same way.
    let broken = Id::new();
    fixture
        .seed_space(broken, "broken-pool", &fixture.pool_b, "active")
        .await;
    sqlx::query("UPDATE host_spaces SET compute_pool = '' WHERE id = $1")
        .bind(broken.to_string())
        .execute(&fixture.admin)
        .await
        .unwrap();
    let result = fixture
        .hosting
        .deliver_control_to(
            control::ControlRequest::SessionRevoke {
                space_id: broken,
                account_id: fixture.account,
                session_id: Id::new(),
                stop_work: false,
            },
            control::Owner::Remote {
                pod_id: pod,
                address: mock.authority(),
            },
            false,
        )
        .await;
    assert!(result.is_err());
    assert!(mock.calls().is_empty());
    assert!(gateway.calls().is_empty());
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_gateway_url_path_prefix_fails_closed_instead_of_signing_a_prefixed_route() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "prefix-control", &fixture.pool_b, "active")
        .await;
    let pod = uuid::Uuid::new_v4();
    fixture
        .seed_node(pod, "10.9.9.9:9999", &fixture.pool_b)
        .await;
    fixture.set_owner(space, pod, 1).await;
    let gateway = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .hosting
        .gateway_url
        .set(format!("{}/edge", gateway.base))
        .unwrap();
    let request = control::ControlRequest::SessionRevoke {
        space_id: space,
        account_id: fixture.account,
        session_id: Id::new(),
        stop_work: false,
    };
    assert!(fixture.hosting.deliver_control(request).await.is_err());
    assert!(
        gateway.calls().is_empty(),
        "a Gateway path prefix is refused before any request is signed or sent"
    );
    assert_eq!(fixture.hosting.control_retries.lock().await.len(), 1);
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn channel_routing_refuses_an_unknown_pool_and_forwards_a_same_pool_owner() {
    let Some(mut fixture) = PgFixture::open().await else {
        return;
    };
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Space);
    });
    let space = Id::new();
    let pod = uuid::Uuid::new_v4();
    let mock = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .seed_node(pod, &mock.authority(), &fixture.pool_a)
        .await;
    fixture.set_owner(space, pod, 1).await;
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
    // No Host row: the pool is unknown, so the local owner address is not dialled.
    assert!(
        fixture
            .hosting
            .route_channel_inbound(space, inbound.clone())
            .await
            .is_err()
    );
    assert!(mock.calls().is_empty());
    // A same-pool Host row forwards the signed message to its Owner Pod.
    fixture
        .seed_space(space, "channel-pool", &fixture.pool_a, "active")
        .await;
    fixture
        .hosting
        .route_channel_inbound(space, inbound)
        .await
        .unwrap();
    let calls = mock.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].path,
        format!("/internal/spaces/{space}/channel-inbound")
    );
    assert!(calls[0].signature_valid);
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_host_store_read_failure_answers_503_on_subdomain_and_internal_entry() {
    let Some(mut fixture) = PgFixture::open_isolated().await else {
        return;
    };
    let space = Id::new();
    let address = fixture
        .seed_space(space, "db-outage", "pool-a", "active")
        .await;
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Space);
    });
    sqlx::query("ALTER TABLE host_spaces RENAME TO host_spaces_unavailable")
        .execute(&fixture.admin)
        .await
        .unwrap();
    let response = send(
        &fixture.hosting,
        &format!("{address}.neha.test"),
        Method::GET,
        "/",
        false,
        "",
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "a Host DB read failure on subdomain entry is retryable 503"
    );
    let path = format!("/internal/spaces/{space}/wake");
    let response = send(&fixture.hosting, "neha.test", Method::POST, &path, true, "").await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    sqlx::query("ALTER TABLE host_spaces_unavailable RENAME TO host_spaces")
        .execute(&fixture.admin)
        .await
        .unwrap();
    fixture.cleanup().await;
}

#[cfg(feature = "postgres")]
type ProvisionCall = (Id, String, String, String);

#[cfg(feature = "postgres")]
type ProvisionCalls = Arc<Mutex<Vec<ProvisionCall>>>;

#[cfg(feature = "postgres")]
struct RecordingBackend {
    calls: ProvisionCalls,
    subject: String,
    local_owner: Id,
}

#[cfg(feature = "postgres")]
impl SpaceBackend for RecordingBackend {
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
        let subject = self.subject.clone();
        let local_owner = self.local_owner;
        Box::pin(async move {
            Ok(OfflineDirectory {
                roles: vec![(local_owner, SpaceRole::Owner)],
                accounts: std::collections::HashMap::from([(subject, local_owner)]),
                roster_seq: None,
            })
        })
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
        space_id: Id,
        subject: &str,
        display_name: &str,
        compute_pool: &str,
    ) -> BoxFuture<'static, Result<(), SpaceBackendError>> {
        let calls = Arc::clone(&self.calls);
        let recorded = (
            space_id,
            subject.to_owned(),
            display_name.to_owned(),
            compute_pool.to_owned(),
        );
        Box::pin(async move {
            calls.lock().unwrap().push(recorded);
            Ok(())
        })
    }
}

/// A cold-provisioning backend that accepts any new Space, so a Host gate test
/// can create Spaces while the schema version rows are ahead of this build.
#[cfg(feature = "postgres")]
struct ColdOwnerBackend {
    key: [u8; 32],
    owner: Id,
}

#[cfg(feature = "postgres")]
impl SpaceBackend for ColdOwnerBackend {
    fn directory_available(
        &self,
        _space_id: Id,
    ) -> BoxFuture<'static, Result<bool, SpaceBackendError>> {
        Box::pin(async { Ok(true) })
    }

    fn read_directory(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<OfflineDirectory, SpaceBackendError>> {
        let subject = neha_host::store::pairwise_subject(&self.key, space_id, self.owner);
        let owner = self.owner;
        Box::pin(async move {
            Ok(OfflineDirectory {
                roles: vec![(owner, SpaceRole::Owner)],
                accounts: std::collections::HashMap::from([(subject, owner)]),
                roster_seq: None,
            })
        })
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
        Box::pin(async { Ok(()) })
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn cold_bootstrap_passes_the_spaces_durable_pool_to_the_backend() {
    let Some(mut fixture) = PgFixture::open().await else {
        return;
    };
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        // The Host process runs in the default pool while cold-provisioning a
        // pool-b Space for the other cluster.
        runtime.compute_pool = "default".to_owned();
        runtime.local_compute_pools = vec!["default".to_owned()];
    });
    let owner = fixture.account().await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let space_id = Id::new();
    let subject = fixture.hosting.cp.subject(space_id, owner.id);
    let backend = Arc::new(RecordingBackend {
        calls: Arc::clone(&calls),
        subject: subject.clone(),
        local_owner: Id::new(),
    });
    crate::runtime::with_control_plane_mut(&mut fixture.hosting, |cp| {
        cp.space_backend = backend;
    });
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let space = fixture
        .hosting
        .cp
        .store()
        .insert_space_in_pool(
            space_id,
            &format!("cold-pool-b-{}", &suffix[..8]),
            "Cold B",
            owner.id,
            &fixture.pool_b,
        )
        .await
        .unwrap();
    fixture
        .hosting
        .finish_cold_space(&space, &owner)
        .await
        .unwrap();
    let recorded = calls.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0, space_id);
    assert_eq!(recorded[0].1, subject);
    assert_eq!(recorded[0].2, owner.display_name);
    assert_eq!(
        recorded[0].3, fixture.pool_b,
        "the Space's durable pool is passed, never the Host process pool"
    );
    assert_eq!(
        fixture
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .unwrap()
            .unwrap()
            .status,
        SpaceStatus::Active
    );

    // A malformed stored pool fails closed before the backend is called.
    let invalid_id = Id::new();
    let invalid_address = format!("cold-invalid-{}", &suffix[..8]);
    sqlx::query(
        "INSERT INTO host_spaces \
         (id, address, name, owner_account_id, status, created_at, deleted_at, compute_pool) \
         VALUES ($1, $2, 'Cold Invalid', $3, 'creating', 1, NULL, '')",
    )
    .bind(invalid_id.to_string())
    .bind(&invalid_address)
    .bind(owner.id.to_string())
    .execute(&fixture.admin)
    .await
    .unwrap();
    let invalid = fixture
        .hosting
        .cp
        .store()
        .space(invalid_id)
        .await
        .unwrap()
        .unwrap();
    let error = fixture
        .hosting
        .finish_cold_space(&invalid, &owner)
        .await
        .unwrap_err();
    let rendered = error.to_string();
    assert!(
        !rendered.contains("compute_pool")
            && !rendered.contains("compute pool")
            && !rendered.contains("pool"),
        "the client-facing error must not echo internal pool state: {rendered}"
    );
    assert_eq!(
        calls.lock().unwrap().len(),
        1,
        "an invalid pool is refused before provisioning"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn non_default_pool_allocation_requires_the_finished_contract() {
    let Some(mut fixture) = PgFixture::open_isolated().await else {
        return;
    };
    let owner = fixture.account().await;
    // The Host compute-pool gate is under test, not the Space store's supported
    // schema window: a fake cold backend keeps this build from opening a store
    // at historical `compute_pools_space - 1` (45) once `SCHEMA_VERSION >= 48`.
    let backend = Arc::new(ColdOwnerBackend {
        key: fixture.hosting.cp.sealer().key_bytes(),
        owner: owner.id,
    });
    crate::runtime::with_control_plane_mut(&mut fixture.hosting, |cp| {
        cp.space_backend = backend;
    });
    let space_version = neha_record_sql::schema::SCHEMA_VERSION;
    let host_version = neha_host::HOST_SCHEMA_VERSION;
    // The test fixture starts fully contracted: the first allocation succeeds.
    let first = fixture
        .hosting
        .create_space(&owner, "Contracted", None)
        .await
        .unwrap();
    assert_eq!(first.compute_pool, "pool-a");

    let compute_pools_space = neha_record_sql::schema::COMPUTE_POOLS_SPACE_SCHEMA_VERSION;
    for (space_v, space_min, host_v, host_min) in [
        (
            space_version,
            compute_pools_space - 1,
            host_version,
            host_version,
        ),
        (
            compute_pools_space - 1,
            compute_pools_space - 1,
            host_version,
            host_version,
        ),
        (
            space_version,
            space_version,
            host_version,
            neha_host::COMPUTE_POOLS_HOST_SCHEMA_VERSION - 1,
        ),
    ] {
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $2")
            .bind(space_v)
            .bind(space_min)
            .execute(&fixture.admin)
            .await
            .unwrap();
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $2")
            .bind(host_v)
            .bind(host_min)
            .execute(&fixture.admin)
            .await
            .unwrap();
        let before = fixture
            .hosting
            .cp
            .store()
            .all_space_rows()
            .await
            .unwrap()
            .len();
        let error = fixture
            .hosting
            .create_space(&owner, "Uncontracted", None)
            .await
            .unwrap_err();
        assert!(
            matches!(&error, HostingError::ComputePoolUnavailable(reason) if reason.contains("contract")),
            "an incomplete contract blocks non-default allocation: {error}"
        );
        assert_eq!(
            fixture
                .hosting
                .cp
                .store()
                .all_space_rows()
                .await
                .unwrap()
                .len(),
            before,
            "a refused allocation writes no Space row"
        );
        // Default-only Pool allocation stays available during the rollout.
        crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
            runtime.compute_pools = vec!["default".to_owned()];
        });
        let default_space = fixture
            .hosting
            .create_space(&owner, "Default During Contract", None)
            .await
            .unwrap();
        assert_eq!(default_space.compute_pool, "default");
        crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
            runtime.compute_pools = vec!["pool-a".to_owned(), "pool-b".to_owned()];
        });
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(space_version)
            .execute(&fixture.admin)
            .await
            .unwrap();
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
            .bind(host_version)
            .execute(&fixture.admin)
            .await
            .unwrap();
    }
    // After the contract completes the non-default pool takes new Spaces.
    let next = fixture
        .hosting
        .create_space(&owner, "After Contract", None)
        .await
        .unwrap();
    assert!(matches!(next.compute_pool.as_str(), "pool-a" | "pool-b"));
    fixture.cleanup().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn non_default_pool_allocation_allows_same_schema_patch_coexistence() {
    let Some(mut fixture) = PgFixture::open_isolated().await else {
        return;
    };
    let owner = fixture.account().await;
    // The Host gate is under test, not the Space backend: a fake cold backend
    // keeps this build from opening a store whose historical schema contract is
    // outside the current N-2 Space reader window.
    let backend = Arc::new(ColdOwnerBackend {
        key: fixture.hosting.cp.sealer().key_bytes(),
        owner: owner.id,
    });
    crate::runtime::with_control_plane_mut(&mut fixture.hosting, |cp| {
        cp.space_backend = backend;
    });
    // Same-schema patch Pods coexist: the gate compares against schema 46/15.
    fixture.set_schema_contract((46, 46), (15, 15)).await;
    fixture
        .seed_node_with_app_version(
            uuid::Uuid::new_v4(),
            "10.0.1.1:7337",
            "pool-a",
            Some("2026.12.1-schema46"),
        )
        .await;
    fixture
        .seed_node_with_app_version(
            uuid::Uuid::new_v4(),
            "10.0.1.2:7337",
            "pool-a",
            Some("2026.12.2-schema46"),
        )
        .await;
    let patched = fixture
        .hosting
        .create_space(&owner, "Patched Pods", None)
        .await
        .expect("same-schema patch Pods may coexist");
    assert_eq!(patched.compute_pool, "pool-a");
    fixture.cleanup().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn non_default_pool_allocation_allows_future_schema_rollout() {
    let Some(mut fixture) = PgFixture::open_isolated().await else {
        return;
    };
    let owner = fixture.account().await;
    // The Host gate is under test, not the Space backend: a fake cold backend
    // keeps this build from opening a store whose schema is newer than it.
    let backend = Arc::new(ColdOwnerBackend {
        key: fixture.hosting.cp.sealer().key_bytes(),
        owner: owner.id,
    });
    crate::runtime::with_control_plane_mut(&mut fixture.hosting, |cp| {
        cp.space_backend = backend;
    });

    // A later schema rollout still allocates while schema 46 and 47 Pods mix.
    fixture.set_schema_contract((47, 46), (16, 15)).await;
    fixture
        .seed_node_with_app_version(
            uuid::Uuid::new_v4(),
            "10.0.1.1:7337",
            "pool-a",
            Some("2026.12.1-schema46"),
        )
        .await;
    fixture
        .seed_node_with_app_version(
            uuid::Uuid::new_v4(),
            "10.0.1.2:7337",
            "pool-a",
            Some("2026.12.2-schema47"),
        )
        .await;
    let rolled = fixture
        .hosting
        .create_space(&owner, "Rolled Pods", None)
        .await
        .expect("schema 46 and 47 Pods may coexist during a rollout");
    assert!(
        matches!(rolled.compute_pool.as_str(), "pool-a" | "pool-b"),
        "a new Space goes to a non-default pool: {}",
        rolled.compute_pool
    );
    fixture.cleanup().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn non_default_pool_allocation_refuses_old_or_unreadable_schema_state() {
    let Some(fixture) = PgFixture::open_isolated().await else {
        return;
    };
    let owner = fixture.account().await;
    fixture.set_schema_contract((46, 46), (15, 15)).await;
    for label in [
        None,
        Some("2026.12.0-schema45"),
        Some("-schema46"),
        Some("garbage"),
        Some("2026.12.1-schema0"),
    ] {
        sqlx::query("DELETE FROM cluster_nodes")
            .execute(&fixture.admin)
            .await
            .unwrap();
        fixture
            .seed_node_with_app_version(uuid::Uuid::new_v4(), "10.0.2.1:7337", "pool-a", label)
            .await;
        let before = fixture
            .hosting
            .cp
            .store()
            .all_space_rows()
            .await
            .unwrap()
            .len();
        let error = fixture
            .hosting
            .create_space(&owner, "Old Pod", None)
            .await
            .unwrap_err();
        assert_eq!(
            fixture
                .hosting
                .cp
                .store()
                .all_space_rows()
                .await
                .unwrap()
                .len(),
            before,
            "a refused allocation writes no half-reserved Space row for {label:?}"
        );
        assert!(
            matches!(&error, HostingError::ComputePoolUnavailable(reason)
                if reason.contains("previous Space Pods")),
            "a live Pod with {label:?} blocks non-default pools: {error}"
        );
        let (status, body) =
            neha_host::control_plane::routes::HostApiError::from(error).into_test_body();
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
    // An unfinished v45→v46 rollout still blocks non-default pools.
    sqlx::query("DELETE FROM cluster_nodes")
        .execute(&fixture.admin)
        .await
        .unwrap();
    for (space_contract, host_contract) in [((46, 45), (15, 15)), ((46, 46), (15, 14))] {
        fixture
            .set_schema_contract(space_contract, host_contract)
            .await;
        let before = fixture
            .hosting
            .cp
            .store()
            .all_space_rows()
            .await
            .unwrap()
            .len();
        let error = fixture
            .hosting
            .create_space(&owner, "Uncontracted", None)
            .await
            .unwrap_err();
        assert_eq!(
            fixture
                .hosting
                .cp
                .store()
                .all_space_rows()
                .await
                .unwrap()
                .len(),
            before,
            "a refused allocation writes no half-reserved Space row for \
             {space_contract:?}/{host_contract:?}"
        );
        assert!(
            matches!(&error, HostingError::ComputePoolUnavailable(reason)
                if reason.contains("contract")),
            "an incomplete schema contract blocks non-default pools: {error}"
        );
        let (status, body) =
            neha_host::control_plane::routes::HostApiError::from(error).into_test_body();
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
    fixture.cleanup().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn create_space_http_answers_generic_503_while_non_default_pools_wait() {
    let Some(mut fixture) = PgFixture::open_isolated().await else {
        return;
    };
    let owner = fixture.account().await;
    let old_pod = uuid::Uuid::new_v4();
    fixture
        .seed_node_with_app_version(old_pod, "10.0.0.2:7337", "pool-a", None)
        .await;
    let token = "pool-http-session";
    fixture
        .hosting
        .cp
        .store()
        .create_session(
            owner.id,
            "browser",
            "",
            &neha_host::store::hash_token(token),
        )
        .await
        .unwrap();
    let response = create_space_http(&fixture.hosting, token, "Blocked Http").await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bytes = axum::body::to_bytes(response.into_body(), 8192)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&bytes).to_lowercase();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        json["code"],
        serde_json::json!("space_creation_unavailable")
    );
    assert_eq!(
        json["message"],
        serde_json::json!("Space creation is temporarily unavailable; retry later")
    );
    for forbidden in [
        "compute_pool",
        "computepool",
        "pool",
        "contract",
        "pod",
        "previous",
    ] {
        assert!(
            !body.contains(forbidden),
            "the public 503 JSON must not expose {forbidden:?}: {body}"
        );
    }
    let spaces_after_refusal = fixture
        .hosting
        .cp
        .store()
        .all_space_rows()
        .await
        .unwrap()
        .len();
    assert_eq!(
        spaces_after_refusal, 0,
        "the refused HTTP create wrote no Space row"
    );

    // Default-only allocation still succeeds over HTTP while old Pods run.
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.compute_pools = vec!["default".to_owned()];
    });
    let response = create_space_http(&fixture.hosting, token, "Default Http").await;
    assert_eq!(response.status(), StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap(),
    )
    .unwrap();
    let created: Id = json["space"]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        fixture
            .hosting
            .cp
            .store()
            .space(created)
            .await
            .unwrap()
            .unwrap()
            .compute_pool,
        "default"
    );

    // Once the old Pod is gone, non-default allocation succeeds over HTTP.
    sqlx::query("DELETE FROM cluster_nodes WHERE pod_id = $1")
        .bind(old_pod)
        .execute(&fixture.admin)
        .await
        .unwrap();
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.compute_pools = vec!["default".to_owned(), "pool-b".to_owned()];
    });
    let response = create_space_http(&fixture.hosting, token, "Pool Http").await;
    assert_eq!(response.status(), StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap(),
    )
    .unwrap();
    let created: Id = json["space"]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        fixture
            .hosting
            .cp
            .store()
            .space(created)
            .await
            .unwrap()
            .unwrap()
            .compute_pool,
        "pool-b"
    );
    fixture.cleanup().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn a_host_role_label_outside_the_local_list_is_remote() {
    let Some(mut fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "host-label-remote", &fixture.pool_b, "active")
        .await;
    let pod = uuid::Uuid::new_v4();
    let pod_mock = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let gateway = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .seed_node(pod, &pod_mock.authority(), &fixture.pool_b)
        .await;
    fixture.set_owner(space, pod, 1).await;
    let pool_b = fixture.pool_b.clone();
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Host);
        runtime.compute_pool = pool_b.clone();
        runtime.local_compute_pools = vec!["default".to_owned()];
    });
    fixture
        .hosting
        .gateway_url
        .set(gateway.base.clone())
        .unwrap();
    assert_eq!(
        fixture.hosting.owner_address(space).await,
        None,
        "a stateless Host never names an owner Pod outside its local pools"
    );
    assert!(!fixture.hosting.compute_pool_is_local(&fixture.pool_b));
    let request = control::ControlRequest::SessionRevoke {
        space_id: space,
        account_id: fixture.account,
        session_id: Id::new(),
        stop_work: false,
    };
    assert_eq!(
        fixture.hosting.deliver_control(request).await.unwrap(),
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

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_space_pod_with_another_pool_in_its_local_list_still_answers_bare_421() {
    let Some(mut fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    let address = fixture
        .seed_space(space, "local-list-foreign", &fixture.pool_b, "active")
        .await;
    let pod = uuid::Uuid::new_v4();
    let pod_mock = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .seed_node(pod, &pod_mock.authority(), &fixture.pool_b)
        .await;
    fixture.set_owner(space, pod, 1).await;
    let pool_a = fixture.pool_a.clone();
    let pool_b = fixture.pool_b.clone();
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::Space);
        runtime.compute_pool = pool_a.clone();
        runtime.local_compute_pools = vec![pool_a.clone(), pool_b.clone()];
    });
    // The local list names pool-b, but this Space-hosting process only hosts
    // pool-a: the misrouted pool-b Space must get a bare 421.
    assert_eq!(
        fixture.hosting.owner_address(space).await,
        None,
        "a Space Pod never names another pool's owner even when it is locally reachable"
    );
    let response = send(
        &fixture.hosting,
        &format!("{address}.neha.test"),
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
    let response = send(&fixture.hosting, "neha.test", Method::POST, &path, true, "").await;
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
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_reservations_follow_one_lock_order() {
    let Some(fixture) = PgFixture::open_isolated().await else {
        return;
    };
    let owner = fixture.account().await;
    let hosting = Arc::clone(&fixture.hosting);
    let mut tasks = tokio::task::JoinSet::new();
    for index in 0..4 {
        let hosting = Arc::clone(&hosting);
        let owner = owner.clone();
        tasks.spawn(async move {
            if index % 2 == 0 {
                hosting
                    .cp
                    .spaces()
                    .reserve_space_in_pool(
                        Id::new(),
                        &format!("lock-order-a{index}"),
                        "Lock Order",
                        owner.id,
                        100,
                        Some(50),
                        "default",
                    )
                    .await
                    .map(|space| space.compute_pool)
            } else {
                hosting
                    .cp
                    .spaces()
                    .reserve_space_in_least_loaded_pool(
                        Id::new(),
                        &format!("lock-order-b{index}"),
                        "Lock Order",
                        owner.id,
                        100,
                        Some(50),
                        &["default".to_owned(), "pool-b".to_owned()],
                    )
                    .await
                    .map(|space| space.compute_pool)
            }
        });
    }
    let all = async {
        let mut completed = 0;
        while let Some(result) = tasks.join_next().await {
            result.unwrap().unwrap();
            completed += 1;
        }
        completed
    };
    let completed = tokio::time::timeout(Duration::from_secs(5), all)
        .await
        .expect("reservations take locks in one order without deadlocking");
    assert_eq!(completed, 4);
    assert_eq!(
        fixture
            .hosting
            .cp
            .store()
            .all_space_rows()
            .await
            .unwrap()
            .len(),
        4
    );
    fixture.cleanup().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_change_locks_never_starve_the_business_pool() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let (pool, _schema) = crate::postgres::test_pool_shared_host(&url).await.unwrap();
    let control = crate::postgres::control_pool_from(&pool).await.unwrap();
    let business = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(2))
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let store = HostStore::open_postgres_with_control(business.clone(), control.clone())
        .await
        .unwrap();
    let mut hosting = Hosting::for_test(local_config(directory.path(), true), store);
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let account = hosting
        .cp
        .store()
        .create_account(
            &format!("change-lock-owner-{}@example.com", &suffix[..8]),
            "Owner",
            "unused",
            false,
            10,
        )
        .await
        .unwrap();
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_for_test(Role::All);
    });
    crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
        cp.cluster_pool = Some(business.clone());
        cp.proxy = ProxyConfig::cluster_for_test(MOCK_SECRET, "127.0.0.1/32").unwrap();
    });
    let barrier = Arc::new(tokio::sync::Barrier::new(3));
    let space = Id::new();
    let mut tasks = tokio::task::JoinSet::new();
    for lock_space in [false, true] {
        let hosting = Arc::clone(&hosting);
        let barrier = Arc::clone(&barrier);
        tasks.spawn(async move {
            let _lock = if lock_space {
                hosting.cp.space_change_lock(space).await.unwrap()
            } else {
                hosting.cp.account_change_lock(account.id).await.unwrap()
            };
            barrier.wait().await;
            let loaded = hosting.cp.store().account(account.id).await;
            assert!(
                loaded.is_ok(),
                "a nested directory read must not starve behind the change locks: {loaded:?}"
            );
            barrier.wait().await;
        });
    }
    barrier.wait().await;
    barrier.wait().await;
    let joined = async {
        while let Some(result) = tasks.join_next().await {
            result.unwrap();
        }
    };
    tokio::time::timeout(Duration::from_secs(5), joined)
        .await
        .expect("both change locks and their nested reads finish without deadlocking");
    drop(hosting);
    business.close().await;
    control.close().await;
    pool.close().await;
}
