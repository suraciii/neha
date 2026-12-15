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
use neha::cluster::GatewaySignature;
use neha::id::Id;
use neha_space::config::Storage;
use neha_space::proxy::ProxyConfig;
use neha_space::workers::WorkerConfig;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tower::ServiceExt as _;

use super::*;
use crate::store::HostStore;

/// The Gateway secret the test fixtures and mock servers share.
const MOCK_SECRET: &str = "pool-test-secret";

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
            signer: Arc::new(GatewaySignature::new(MOCK_SECRET.as_bytes().to_vec())),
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

async fn create_owner(hosting: &Hosting, email: &str) -> crate::store::HostAccount {
    hosting
        .cp
        .store
        .create_account(email, "Owner", "unused", true, 10)
        .await
        .unwrap()
}

/// Builds a Cluster Space Pod fixture whose Supervisor is a mock server.
async fn cluster_space_hosting(
    multi_space: bool,
    compute_pool: &str,
    supervisor_url: &str,
) -> (tempfile::TempDir, Arc<Hosting>, crate::store::HostAccount) {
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

// -------------------------------------------------------------------------
// Space assignment and transparency
// -------------------------------------------------------------------------

#[tokio::test]
async fn host_space_responses_never_expose_the_compute_pool_and_read_absent_as_default() {
    let (_directory, hosting) = local_hosting(true).await;
    let owner = create_owner(&hosting, "wire-owner@example.com").await;
    let space = hosting
        .cp
        .store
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
    let decoded: crate::store::HostSpace = serde_json::from_value(raw).unwrap();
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
            .store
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
            .store
            .space(space.id)
            .await
            .unwrap()
            .unwrap()
            .compute_pool,
        "default"
    );
    assert!(hosting.spaces.lock().await.contains_key(&space.id));
}

#[tokio::test]
async fn reconcile_opens_only_creating_spaces_in_this_compute_pool() {
    let (_directory, mut hosting) = local_hosting(true).await;
    let owner = create_owner(&hosting, "reconcile-owner@example.com").await;
    let pool_a = Id::new();
    let pool_b = Id::new();
    hosting
        .cp
        .store
        .insert_space_in_pool(pool_a, "reconcile-a", "A", owner.id, "pool-a")
        .await
        .unwrap();
    hosting
        .cp
        .store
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
            .store
            .space(pool_a)
            .await
            .unwrap()
            .unwrap()
            .status,
        "active",
        "a pool-a creating Space is finished and activated"
    );
    assert_eq!(
        hosting
            .cp
            .store
            .space(pool_b)
            .await
            .unwrap()
            .unwrap()
            .status,
        "creating",
        "a pool-b creating Space is left for the pool-b Pods"
    );
    assert!(hosting.spaces.lock().await.contains_key(&pool_a));
    assert!(!hosting.spaces.lock().await.contains_key(&pool_b));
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
            .store
            .insert_space_in_pool(id, address, name, owner.id, pool)
            .await
            .unwrap();
        hosting.cp.store.activate_space(id).await.unwrap();
        hosting
            .cp
            .store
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
        hosting.cp.store.space(pool_a).await.unwrap().is_none(),
        "the expired pool-a Space row is purged"
    );
    let kept = hosting
        .cp
        .store
        .space(pool_b)
        .await
        .unwrap()
        .expect("the expired pool-b Space row must remain");
    assert_eq!(kept.status, "deleted");
    assert_eq!(kept.compute_pool, "pool-b");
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
        .store
        .insert_space_in_pool(space, "foreign-pool", "Foreign", owner.id, "pool-b")
        .await
        .unwrap();
    hosting.cp.store.activate_space(space).await.unwrap();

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
    assert!(hosting.spaces.lock().await.is_empty());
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
        .store
        .insert_space_in_pool(space, "default", "Default", owner.id, "pool-b")
        .await
        .unwrap();
    hosting.cp.store.activate_space(space).await.unwrap();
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
    assert!(hosting.spaces.lock().await.is_empty());
    assert!(supervisor.calls().is_empty());
}

#[tokio::test]
async fn a_same_pool_space_opens_and_wakes_normally() {
    let supervisor = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let (_directory, hosting, owner) =
        cluster_space_hosting(true, "pool-a", &supervisor.base).await;
    let space = Id::new();
    hosting
        .cp
        .store
        .insert_space_in_pool(space, "same-pool", "Same", owner.id, "pool-a")
        .await
        .unwrap();
    hosting.cp.store.activate_space(space).await.unwrap();
    let path = format!("/internal/spaces/{space}/wake");
    let response = send(&hosting, "neha.example.com", Method::POST, &path, true, "").await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(hosting.spaces.lock().await.contains_key(&space));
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
}

#[cfg(feature = "postgres")]
impl PgFixture {
    async fn open() -> Option<Self> {
        let url = neha_space::postgres::test_database_url()?;
        let directory = tempfile::tempdir().unwrap();
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let control = crate::postgres::control_pool_from(&pool).await.unwrap();
        let store = HostStore::open_postgres_with_control((*pool).clone(), control.clone())
            .await
            .unwrap();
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
            .store
            .create_account("pool-owner@example.com", "Owner", "unused", false, 100)
            .await
            .unwrap();
        let backend: Arc<dyn neha_space::space_backend::SpaceBackend> =
            Arc::new(neha_space::space_backend::postgres::PgSpaceBackend::new(
                (*pool).clone(),
                control.clone(),
            ));
        crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
            runtime.placement = SpacePlacement::cluster_for_test(Role::Host);
            runtime.compute_pool = "pool-a".to_owned();
            runtime.compute_pools = vec!["pool-a".to_owned(), "pool-b".to_owned()];
            runtime.local_compute_pools = vec!["pool-a".to_owned()];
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
        })
    }

    async fn account(&self) -> crate::store::HostAccount {
        self.hosting
            .cp
            .store
            .account(self.account)
            .await
            .unwrap()
            .unwrap()
    }

    async fn seed_space(&self, id: Id, address: &str, compute_pool: &str, status: &str) {
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at, deleted_at, compute_pool) \
             VALUES ($1, $2, $2, $3, $4, 1, NULL, $5)",
        )
        .bind(id.to_string())
        .bind(address)
        .bind(self.account.to_string())
        .bind(status)
        .bind(compute_pool)
        .execute(&self.admin)
        .await
        .unwrap();
    }

    async fn seed_node(&self, pod: uuid::Uuid, addr: &str, compute_pool: &str) {
        sqlx::query(
            "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining, compute_pool) \
             VALUES ($1, $2, now(), false, $3) \
             ON CONFLICT(pod_id) DO UPDATE SET pod_addr = excluded.pod_addr, \
             last_heartbeat = now(), draining = false, compute_pool = excluded.compute_pool",
        )
        .bind(pod)
        .bind(addr)
        .bind(compute_pool)
        .execute(&self.admin)
        .await
        .unwrap();
    }

    async fn set_owner(&self, space: Id, pod: uuid::Uuid, epoch: i64) {
        let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&self.pool, space)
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
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let owner = fixture.account().await;
    let mut assigned = Vec::new();
    for name in ["One", "Two", "Three", "Four"] {
        let space = fixture
            .hosting
            .create_space(&owner, name, None)
            .await
            .unwrap();
        let stored = fixture
            .hosting
            .cp
            .store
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
        ["pool-a", "pool-b", "pool-a", "pool-b"],
        "equal loads rotate through the configured pool list"
    );

    // A heavier pool-a sends the next Space to the loaded-less pool-b.
    fixture
        .hosting
        .cp
        .store
        .insert_space_in_pool(Id::new(), "extra-a", "Extra", owner.id, "pool-a")
        .await
        .unwrap();
    let next = fixture
        .hosting
        .create_space(&owner, "Five", None)
        .await
        .unwrap();
    assert_eq!(next.compute_pool, "pool-b");

    // Removing a pool stops new assignments; existing Spaces in it stay put.
    let mut hosting = fixture.hosting;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.compute_pools = vec!["pool-a".to_owned()];
    });
    let last = hosting.create_space(&owner, "Six", None).await.unwrap();
    assert_eq!(last.compute_pool, "pool-a");
    let existing_pool_b = hosting
        .cp
        .store
        .all_spaces()
        .await
        .unwrap()
        .into_iter()
        .filter(|space| space.compute_pool == "pool-b")
        .count();
    assert_eq!(
        existing_pool_b, 3,
        "existing pool-b Spaces are untouched when the pool stops taking new ones"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_local_pool_control_is_posted_directly_to_the_owner_pod() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "local-control", "pool-a", "active")
        .await;
    let pod = uuid::Uuid::new_v4();
    let mock = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture.seed_node(pod, &mock.authority(), "pool-a").await;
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
        .seed_space(space, "foreign-owner", "pool-b", "active")
        .await;
    let pod = uuid::Uuid::new_v4();
    let mock = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture.seed_node(pod, &mock.authority(), "pool-b").await;
    fixture.set_owner(space, pod, 1).await;
    assert_eq!(
        fixture.hosting.owner_address(space).await,
        None,
        "a pool-a Pod never names a pool-b owner address"
    );
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.compute_pool = "pool-b".to_owned();
        runtime.local_compute_pools = vec!["pool-b".to_owned()];
    });
    assert_eq!(
        fixture.hosting.owner_address(space).await.as_deref(),
        Some(mock.authority().as_str())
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
        .seed_space(space, "remote-control", "pool-b", "active")
        .await;
    let pod = uuid::Uuid::new_v4();
    fixture.seed_node(pod, "10.9.9.9:9999", "pool-b").await;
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
        format!("/edge/internal/spaces/{space}/session-revoke"),
        "the Gateway base path prefix is preserved"
    );
    assert_eq!(
        calls[0].query.as_deref(),
        Some(format!("target_pod={pod}").as_str())
    );
    assert!(calls[0].signature_valid);
    let signer = GatewaySignature::new(MOCK_SECRET.as_bytes().to_vec());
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
        .seed_space(space, "fenced-remote", "pool-b", "disabled")
        .await;
    let pod = uuid::Uuid::new_v4();
    fixture.seed_node(pod, "10.9.9.9:9999", "pool-b").await;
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
    let lease = neha_space::postgres::cluster::lease_for_test(&fixture.pool, space)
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
        .seed_space(space, "dead-owner", "pool-b", "active")
        .await;
    let pod = uuid::Uuid::new_v4();
    fixture.seed_node(pod, "10.9.9.9:9999", "pool-b").await;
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
        .seed_space(space, "remote-failure", "pool-b", "active")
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
        .seed_space(space, "slow-gateway", "pool-b", "active")
        .await;
    let pod = uuid::Uuid::new_v4();
    fixture.seed_node(pod, "10.9.9.9:9999", "pool-b").await;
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
async fn remote_pool_wake_stop_workers_and_unfreeze_go_through_the_gateway() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let space = Id::new();
    fixture
        .seed_space(space, "remote-ops", "pool-b", "active")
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
        .seed_space(space, "local-stop", "pool-a", "active")
        .await;
    let pod_a = uuid::Uuid::new_v4();
    let pod_b = uuid::Uuid::new_v4();
    let mock_a = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let mock_b = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    fixture
        .seed_node(pod_a, &mock_a.authority(), "pool-a")
        .await;
    fixture
        .seed_node(pod_b, &mock_b.authority(), "pool-b")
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
        .seed_space(pool_a, "cleanup-a", "pool-a", "disabled")
        .await;
    fixture
        .seed_space(pool_b, "cleanup-b", "pool-b", "disabled")
        .await;
    for space in [pool_a, pool_b] {
        let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&fixture.pool, space)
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
        let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&fixture.pool, space)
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
        .seed_space(pool_a, "member-a", "pool-a", "active")
        .await;
    fixture
        .seed_space(pool_b, "member-b", "pool-b", "active")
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
        .seed_node(pod_a, &mock_a.authority(), "pool-a")
        .await;
    fixture
        .seed_node(pod_b, &mock_b.authority(), "pool-b")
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
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let pool_a = Id::new();
    let pool_b = Id::new();
    fixture
        .seed_space(pool_a, "wake-a", "pool-a", "active")
        .await;
    fixture
        .seed_space(pool_b, "wake-b", "pool-b", "active")
        .await;
    for space in [pool_a, pool_b] {
        let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&fixture.pool, space)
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
    let node = neha_space::postgres::cluster::ClusterNode::start(
        fixture.control.clone(),
        "127.0.0.1:1".to_owned(),
        "pool-a",
    )
    .await
    .unwrap();
    let mut hosting = fixture.hosting;
    crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_with_node_for_test(Role::Space, node);
        runtime.directory_drift.lock().unwrap().last_cluster_run = Some(std::time::Instant::now());
    });
    hosting.cluster_round(true).await.unwrap();
    let calls = gateway.calls();
    assert_eq!(calls.len(), 1, "only the due pool-a Space is woken");
    assert_eq!(calls[0].path, format!("/internal/spaces/{pool_a}/wake"));
    assert!(calls[0].signature_valid);
    assert_eq!(
        neha_space::postgres::cluster::next_wakeup(&fixture.pool, pool_b)
            .await
            .unwrap(),
        Some(neha::time::Timestamp::from_microseconds(1).unwrap()),
        "the pool-b wakeup is left for the pool-b scanner"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn channel_cluster_pods_returns_only_nodes_in_this_pods_compute_pool() {
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let pod_a = uuid::Uuid::new_v4();
    let pod_b = uuid::Uuid::new_v4();
    fixture.seed_node(pod_a, "10.1.0.7:7337", "pool-a").await;
    fixture.seed_node(pod_b, "10.1.0.7:7337", "pool-b").await;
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
    let Some(fixture) = PgFixture::open().await else {
        return;
    };
    let store = &fixture.hosting.cp.store;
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
        neha_space::postgres::cluster::try_wake_scanner_lock(&fixture.pool, "default")
            .await
            .unwrap()
            .is_none(),
        "the default wake scanner keeps the N-1 lock key"
    );
    let other_pool = neha_space::postgres::cluster::try_wake_scanner_lock(&fixture.pool, "pool-a")
        .await
        .unwrap();
    assert!(
        other_pool.is_some(),
        "another pool's wake scanner is independent of the default key"
    );
    drop(other_pool);
    legacy.rollback().await.unwrap();
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn a_wrong_pool_space_never_claims_a_lease_or_reaches_the_supervisor() {
    let Some(mut fixture) = PgFixture::open().await else {
        return;
    };
    let supervisor = MockInternal::start(|_, _| StatusCode::NO_CONTENT).await;
    let node = neha_space::postgres::cluster::ClusterNode::start(
        fixture.control.clone(),
        "127.0.0.1:7337".to_owned(),
        "pool-a",
    )
    .await
    .unwrap();
    let space = Id::new();
    fixture
        .seed_space(space, "foreign-lease", "pool-b", "active")
        .await;
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = SpacePlacement::cluster_with_node_for_test(Role::Space, node);
        runtime.workers =
            neha_space::config::WorkerPlan::Supervisor(Box::new(WorkerConfig::for_test(
                &supervisor.base,
                "supervisor-secret",
                false,
                Duration::from_secs(60),
            )));
        runtime.compute_pool = "pool-a".to_owned();
        runtime.local_compute_pools = vec!["pool-a".to_owned()];
    });
    let response = send(
        &fixture.hosting,
        "foreign-lease.neha.test",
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
    assert!(fixture.hosting.spaces.lock().await.is_empty());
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
        neha_space::postgres::cluster::lease_for_test(&fixture.pool, space)
            .await
            .unwrap()
            .is_none(),
        "the wrong-pool guard refuses before a lease can be claimed"
    );
    assert!(supervisor.calls().is_empty());
}
