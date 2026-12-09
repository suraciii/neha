//! Real PostgreSQL 17 multi-runtime ownership and fencing tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::Response;
use axum::routing::post;
use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, StandingSchedule, StandingTrigger, StandingWorkAdded,
    StandingWorkFired,
};
use neha::role::Role;
use neha::time::Timestamp;
use neha_space::computer_link::AccessCapabilities;
use neha_space::home::Home;
use neha_space::server::test_support as server_test;
use neha_space::store::{MemberQuotaWrite, QuotaPolicyWrite, SecretWrite, VaultValueWrite};
use neha_space::test_support::expiry::{Clock, ManualClock};
use neha_space::test_support::postgres as pg_test;
use neha_space::workers::{WorkerConfig, WorkerRuntime};
use neha_space::{AppendRequest, SpaceServer, StoreError};
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions, PgRow};
use sqlx::{AssertSqlSafe, Connection as _, Row};
use tempfile::TempDir;
use tokio::sync::Mutex;
use tower::ServiceExt as _;

static SCANNER_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test(flavor = "multi_thread")]
async fn cluster_node_registration_uses_the_advertised_pod_address() {
    let Some(url) = std::env::var("NEHA_TEST_DATABASE_URL").ok() else {
        eprintln!("skipping Pod address registration test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "postgres_cluster::cluster_node_env_child",
            "--nocapture",
        ])
        .env("NEHA_TEST_DATABASE_URL", &url)
        .env("NEHA_TEST_CLUSTER_ADDR_CHILD", "1")
        .env("NEHA_POD_ADDR", "10.42.0.8:7337")
        .stdin(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Pod address child timed out"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(status.success(), "Pod address child failed: {status}");
}

#[tokio::test(flavor = "multi_thread")]
async fn cluster_node_env_child() {
    if std::env::var("NEHA_TEST_CLUSTER_ADDR_CHILD").as_deref() != Ok("1") {
        return;
    }
    let url = std::env::var("NEHA_TEST_DATABASE_URL").unwrap();
    let (pool, _schema) = pg_test::test_pool(&url).await.unwrap();
    let node = pg_test::ClusterNode::start((*pool).clone(), "0.0.0.0:7337".to_owned())
        .await
        .unwrap();
    let registered: String =
        sqlx::query_scalar("SELECT pod_addr FROM cluster_nodes WHERE pod_id=$1")
            .bind(node.pod_id())
            .fetch_one(&*pool)
            .await
            .unwrap();
    assert_eq!(registered, "10.42.0.8:7337");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gateway_role_reads_every_lease_but_cannot_read_space_events() {
    let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
        eprintln!("skipping PostgreSQL Gateway role test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let mut connection = sqlx::postgres::PgConnection::connect(&url).await.unwrap();
    let mut setup = connection.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(734_220_005)")
        .execute(&mut *setup)
        .await
        .unwrap();
    sqlx::query(
        "DO $$ BEGIN \
         IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_gateway') THEN \
         CREATE ROLE neha_gateway LOGIN PASSWORD 'neha_gateway'; \
         END IF; \
         END $$",
    )
    .execute(&mut *setup)
    .await
    .unwrap();
    setup.commit().await.unwrap();
    drop(connection);

    let (pool, schema) = pg_test::test_pool(&url).await.unwrap();
    let admin = pg_test::test_admin_pool(&url, &schema).await.unwrap();
    let spaces = [Id::new(), Id::new()];
    for space in spaces {
        let mut transaction = admin.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("INSERT INTO space_leases (space_id) VALUES ($1)")
            .bind(space.as_uuid())
            .execute(&mut *transaction)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
    }
    for (space, address, status, deleted_at) in [
        (spaces[0], "disabled", "disabled", None),
        (spaces[1], "deleted", "active", Some(1_i64)),
    ] {
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at, deleted_at) \
             VALUES ($1, $2, $2, 'owner', $3, 0, $4)",
        )
        .bind(space.to_string())
        .bind(address)
        .bind(status)
        .bind(deleted_at)
        .execute(&admin)
        .await
        .unwrap();
    }
    let options = url
        .parse::<PgConnectOptions>()
        .unwrap()
        .username("neha_gateway")
        .password("neha_gateway")
        .options([("search_path", format!("{schema},public"))]);
    let gateway = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await
        .unwrap();
    let leases: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_leases")
        .fetch_one(&gateway)
        .await
        .unwrap();
    assert_eq!(leases, 2, "the SELECT policy crosses Space scopes");
    let reads_events: bool =
        sqlx::query_scalar("SELECT has_table_privilege(current_user, 'events', 'SELECT')")
            .fetch_one(&gateway)
            .await
            .unwrap();
    assert!(!reads_events);
    assert!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM events")
            .fetch_one(&gateway)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("UPDATE space_leases SET draining = true")
            .execute(&gateway)
            .await
            .is_err()
    );
    let mut gateway_url = reqwest::Url::parse(&url).unwrap();
    gateway_url.set_username("neha_gateway").unwrap();
    gateway_url.set_password(Some("neha_gateway")).unwrap();
    gateway_url
        .query_pairs_mut()
        .append_pair("options", &format!("-csearch_path={schema},public"));
    let directory = neha_gateway::PostgresDirectory::connect(gateway_url.as_str())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO cluster_nodes(pod_id,pod_addr,last_heartbeat,draining) \
         VALUES ($1,'0.0.0.0:7337',now(),false)",
    )
    .bind(uuid::Uuid::new_v4())
    .execute(&admin)
    .await
    .unwrap();
    let snapshot = neha_gateway::ClusterDirectory::snapshot(&directory)
        .await
        .unwrap();
    assert!(snapshot.active.is_empty());
    assert_eq!(snapshot.by_id.len(), 2);
    assert!(!snapshot.by_id[&spaces[0]].active);
    assert!(!snapshot.by_id[&spaces[1]].active);
    assert!(snapshot.nodes.is_empty());
    drop(pool);
}

struct Fixture {
    _directory: TempDir,
    pool: Arc<PgPool>,
    admin: PgPool,
    space: Id,
    first: Arc<SpaceServer>,
}

impl Fixture {
    async fn open() -> Option<Self> {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!("skipping PostgreSQL Cluster test: NEHA_TEST_DATABASE_URL is not set");
            return None;
        };
        let directory = tempfile::tempdir().unwrap();
        let (pool, schema) = pg_test::test_pool(&url).await.unwrap();
        let admin = pg_test::test_admin_pool(&url, &schema).await.unwrap();
        let space = Id::new();
        let first = open_runtime(directory.path().join("first"), Arc::clone(&pool), space)
            .await
            .unwrap();
        Some(Self {
            _directory: directory,
            pool,
            admin,
            space,
            first,
        })
    }

    async fn second(&self) -> Arc<SpaceServer> {
        self.try_second().await.unwrap()
    }

    async fn try_second(&self) -> Result<Arc<SpaceServer>, neha_space::ServerError> {
        let root = self._directory.path().join("second");
        std::fs::create_dir_all(root.join("secrets")).unwrap();
        std::fs::copy(
            self._directory.path().join("first/secrets/master.key"),
            root.join("secrets/master.key"),
        )
        .unwrap();
        open_runtime(root, Arc::clone(&self.pool), self.space).await
    }

    async fn count(&self, table: &str) -> i64 {
        sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM {table} WHERE space_id = $1"
        )))
        .bind(self.space.as_uuid())
        .fetch_one(&self.admin)
        .await
        .unwrap()
    }
}

async fn open_runtime(
    root: impl AsRef<std::path::Path>,
    pool: Arc<PgPool>,
    space: Id,
) -> Result<Arc<SpaceServer>, neha_space::ServerError> {
    let control = pg_test::control_pool_from(&pool).await.unwrap();
    let home = Home::open(root.as_ref().to_path_buf()).unwrap();
    Ok(Arc::new(
        server_test::open_postgres(home, (*pool).clone(), control, space).await?,
    ))
}

fn event() -> EventDraft {
    EventDraft::new(
        EventKind::InvitationChanged,
        Author::User(Id::new()),
        serde_json::json!({}),
    )
}

async fn append(server: &SpaceServer, fingerprint: &str) -> Result<(), StoreError> {
    server_test::append_for_test(
        server,
        AppendRequest::new(Id::new(), fingerprint, vec![event()]),
    )
    .await
    .map(|_| ())
}

async fn pairing_code(server: &SpaceServer) -> String {
    server_test::identity(server)
        .begin_pairing("test", "/workspace", "token", "poll")
        .await
        .unwrap()
        .code
}

async fn row(admin: &PgPool, sql: &str, space: Id) -> PgRow {
    sqlx::query(AssertSqlSafe(sql.to_owned()))
        .bind(space.as_uuid())
        .fetch_one(admin)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_owner_is_fenced_from_every_write_and_supervisor_stop() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    let first = &fixture.first;
    let owner = server_test::identity(first)
        .create_delegated_account("neha-host", "test:owner", "Owner", Role::Owner)
        .await
        .unwrap();
    server_test::append_for_test(
        first,
        AppendRequest::new(
            Id::new(),
            "owner-record",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner.id),
                serde_json::json!({"display_name": "Owner", "is_admin": true}),
            )],
        ),
    )
    .await
    .unwrap();
    append(first, "before-takeover").await.unwrap();
    let first_token = server_test::fencing_token_for_test(first);
    let pairing = pairing_code(first).await;
    let pod = server_test::pod_id_for_test(first).unwrap();
    let counts = (
        fixture.count("events").await,
        fixture.count("accounts").await,
        fixture.count("computer_tokens").await,
        fixture.count("space_secrets").await,
        fixture.count("push_subscriptions").await,
        fixture.count("vault_values").await,
        fixture.count("space_snapshots").await,
        fixture.count("space_quota_policy").await,
        fixture.count("space_member_quotas").await,
    );

    // A fake Supervisor accepts only the newest epoch, like the K8s Supervisor.
    #[derive(Clone)]
    struct SupervisorState {
        accepted_epoch: Arc<AtomicU64>,
        calls: Arc<Mutex<Vec<(String, bool)>>>,
    }
    let state = SupervisorState {
        accepted_epoch: Arc::new(AtomicU64::new(0)),
        calls: Arc::new(Mutex::new(Vec::new())),
    };
    let accepted_epoch = Arc::clone(&state.accepted_epoch);
    let calls = Arc::clone(&state.calls);
    let app = Router::new()
        .route(
            "/v1/workers/{computer}/stop",
            post(
                |State(state): State<SupervisorState>,
                 headers: HeaderMap,
                 Path(computer): Path<String>| async move {
                    let _ = computer;
                    let supplied = headers
                        .get("x-neha-epoch")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_owned();
                    let accepted = supplied.parse::<u64>().ok()
                        == Some(state.accepted_epoch.load(Ordering::SeqCst));
                    state.calls.lock().await.push((supplied, accepted));
                    if accepted {
                        Response::builder()
                            .status(StatusCode::NO_CONTENT)
                            .body(Body::empty())
                            .unwrap()
                    } else {
                        Response::builder()
                            .status(StatusCode::CONFLICT)
                            .body(Body::from("epoch is stale"))
                            .unwrap()
                    }
                },
            ),
        )
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let supervisor = format!("http://{}", listener.local_addr().unwrap());
    let supervisor_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let old_workers = WorkerRuntime::new(WorkerConfig::for_test(
        &supervisor,
        "secret",
        false,
        Duration::from_secs(1),
    ))
    .unwrap();
    old_workers.set_epoch(first_token);

    server_test::stop_heartbeat_for_test(first);
    pg_test::expire_pod_for_test(&fixture.pool, pod)
        .await
        .unwrap();
    let second = fixture.second().await;
    let second_token = server_test::fencing_token_for_test(&second);
    assert!(second_token > first_token);
    accepted_epoch.store(second_token, Ordering::SeqCst);

    assert!(matches!(
        append(first, "stale-event").await,
        Err(StoreError::AlreadyOwned)
    ));
    assert!(matches!(
        server_test::store(first)
            .append(
                AppendRequest::new(Id::new(), "stale-vault", vec![event()],).with_vault_writes(
                    vec![VaultValueWrite::Upsert {
                        entry: Id::new(),
                        owner: owner.id,
                        sealed: Id::new(),
                        ciphertext: b"stale".to_vec(),
                    }]
                )
            )
            .await,
        Err(StoreError::AlreadyOwned)
    ));
    assert!(matches!(
        server_test::store(first)
            .append(
                AppendRequest::new(Id::new(), "stale-secret-append", vec![event()])
                    .with_secret_writes(vec![SecretWrite::Upsert {
                        name: "provider:stale-atomic".to_owned(),
                        ciphertext: b"stale".to_vec(),
                    }])
                    .with_quota_policy_write(QuotaPolicyWrite::ClearDefaultDeploymentModel {
                        updated_at: 1,
                        updated_by: Some(owner.id),
                    }),
            )
            .await,
        Err(StoreError::AlreadyOwned)
    ));
    assert!(matches!(
        server_test::store(first)
            .set_quota_policy_with_command(
                QuotaPolicyWrite::SetDefaultMonthlyLimit {
                    monthly_limit_micro_usd: Some(1_000),
                    updated_at: 1,
                    updated_by: Some(owner.id),
                },
                Id::new(),
                "stale-quota-policy",
                serde_json::json!({"ok": true}),
            )
            .await,
        Err(StoreError::AlreadyOwned)
    ));
    assert!(matches!(
        server_test::store(first)
            .set_member_quota_with_command(
                MemberQuotaWrite::Upsert(neha_space::billing::StoredMemberQuota {
                    user_id: owner.id,
                    mode: neha::surface::MemberQuotaMode::Unlimited,
                    monthly_limit_micro_usd: None,
                    updated_at: 1,
                    updated_by: owner.id,
                }),
                Id::new(),
                "stale-member-quota",
                serde_json::json!({"ok": true}),
            )
            .await,
        Err(StoreError::AlreadyOwned)
    ));
    assert!(matches!(
        server_test::identity(first)
            .create_delegated_account("neha-host", "test:mallory", "Mallory", Role::Member)
            .await,
        Err(neha_space::IdentityError::Fenced)
    ));
    assert!(matches!(
        server_test::identity(first)
            .set_role(owner.id, Role::Admin)
            .await,
        Err(neha_space::IdentityError::Fenced)
    ));
    assert!(matches!(
        server_test::identity(first)
            .create_delegated_account("neha-host", "test:other", "Other", Role::Member)
            .await,
        Err(neha_space::IdentityError::Fenced)
    ));
    assert!(matches!(
        server_test::identity(first)
            .record_computer_token(Id::new(), "stale-token")
            .await,
        Err(neha_space::IdentityError::Fenced)
    ));
    assert!(matches!(
        server_test::identity(first)
            .reserve_pairing(&pairing, owner.id, Id::new())
            .await,
        Err(neha_space::IdentityError::Fenced)
    ));
    assert!(matches!(
        server_test::put_secret_for_test(first, "provider:stale".to_owned(), b"stale".to_vec())
            .await,
        Err(StoreError::AlreadyOwned)
    ));
    assert!(matches!(
        server_test::save_push_for_test(first, Vec::new()).await,
        Err(StoreError::AlreadyOwned)
    ));
    assert!(matches!(
        server_test::prepare_passivation_for_test(first).await,
        Err(StoreError::AlreadyOwned)
    ));
    assert!(matches!(
        server_test::release_for_test(first).await,
        Err(StoreError::AlreadyOwned)
    ));
    let stop_error = old_workers.stop(Id::new()).await.unwrap_err();
    assert!(stop_error.contains("epoch is stale"), "{stop_error}");
    assert_eq!(calls.lock().await.len(), 1);
    assert!(
        !calls.lock().await[0].1,
        "the stale epoch must not stop a Worker"
    );

    assert_eq!(fixture.count("events").await, counts.0);
    assert_eq!(fixture.count("accounts").await, counts.1);
    assert_eq!(fixture.count("computer_tokens").await, counts.2);
    assert_eq!(fixture.count("space_secrets").await, counts.3);
    assert_eq!(fixture.count("push_subscriptions").await, counts.4);
    assert_eq!(fixture.count("vault_values").await, counts.5);
    assert_eq!(fixture.count("space_snapshots").await, counts.6);
    assert_eq!(fixture.count("space_quota_policy").await, counts.7);
    assert_eq!(fixture.count("space_member_quotas").await, counts.8);
    append(&second, "new-owner").await.unwrap();
    assert_eq!(fixture.count("events").await, counts.0 + 1);
    supervisor_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_draining_pod_is_not_preempted_until_it_expires() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    let first = &fixture.first;
    let pod = server_test::pod_id_for_test(first).unwrap();
    let before = server_test::fencing_token_for_test(first);
    server_test::drain_for_test(first).await.unwrap();
    server_test::stop_heartbeat_for_test(first);
    assert!(matches!(
        fixture.try_second().await,
        Err(neha_space::ServerError::Store(StoreError::AlreadyOwned))
    ));

    pg_test::expire_pod_for_test(&fixture.pool, pod)
        .await
        .unwrap();
    let second = fixture.second().await;
    assert!(server_test::fencing_token_for_test(&second) > before);
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_claim_fails_closed_after_the_watchdog_fences_the_owner() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    let code = pairing_code(&fixture.first).await;
    server_test::expire_watchdog_for_test(&fixture.first);
    assert!(matches!(
        server_test::identity(&fixture.first)
            .reserve_pairing(&code, Id::new(), Id::new())
            .await,
        Err(neha_space::IdentityError::Fenced)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_claim_fails_closed_after_the_owner_releases_the_lease() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    let code = pairing_code(&fixture.first).await;
    server_test::release_for_test(&fixture.first).await.unwrap();
    assert!(matches!(
        server_test::identity(&fixture.first)
            .reserve_pairing(&code, Id::new(), Id::new())
            .await,
        Err(neha_space::IdentityError::Fenced)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lifecycle_token_bump_fences_the_current_owner() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    let first = &fixture.first;
    let before = server_test::fencing_token_for_test(first);
    let bumped = pg_test::bump_fencing_token(&fixture.pool, fixture.space)
        .await
        .unwrap();
    assert!(bumped > before);
    assert!(matches!(
        append(first, "after-lifecycle-fence").await,
        Err(StoreError::AlreadyOwned)
    ));
    assert!(matches!(
        server_test::release_for_test(first).await,
        Err(StoreError::AlreadyOwned)
    ));
    let second = fixture.second().await;
    assert!(server_test::fencing_token_for_test(&second) > bumped);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_activation_releases_its_lease_for_the_next_attempt() {
    let Some(url) = std::env::var("NEHA_TEST_DATABASE_URL").ok() else {
        eprintln!("skipping PostgreSQL activation-cleanup test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let (pool, _schema) = pg_test::test_pool(&url).await.unwrap();
    let space = Id::new();
    server_test::fail_next_open_for_test(space);
    let error = server_test::open_postgres(
        Home::open(directory.path()).unwrap(),
        (*pool).clone(),
        pg_test::control_pool_from(&pool).await.unwrap(),
        space,
    )
    .await
    .err()
    .expect("the injected activation fails");
    assert!(error.to_string().contains("injected activation failure"));
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let lease = pg_test::lease_for_test(&pool, space).await.unwrap();
            if lease.is_none_or(|lease| lease.0.is_none()) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the failed activation releases its lease");
    let second = server_test::open_postgres(
        Home::open(directory.path()).unwrap(),
        (*pool).clone(),
        pg_test::control_pool_from(&pool).await.unwrap(),
        space,
    )
    .await
    .unwrap();
    server_test::release_for_test(&second).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn pod_heartbeats_do_not_update_space_leases() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    let first = &fixture.first;
    server_test::stop_heartbeat_for_test(first);
    let before = row(
        &fixture.admin,
        "SELECT n.last_heartbeat::text AS node_heartbeat, l.heartbeat_at::text AS lease_heartbeat \
         FROM cluster_nodes n JOIN space_leases l ON l.owner_pod_id = n.pod_id \
         WHERE n.pod_id = (SELECT owner_pod_id FROM space_leases WHERE space_id = $1)",
        fixture.space,
    )
    .await;
    server_test::renew_heartbeat_for_test(first).await.unwrap();
    let after = row(
        &fixture.admin,
        "SELECT n.last_heartbeat::text AS node_heartbeat, l.heartbeat_at::text AS lease_heartbeat \
         FROM cluster_nodes n JOIN space_leases l ON l.owner_pod_id = n.pod_id \
         WHERE n.pod_id = (SELECT owner_pod_id FROM space_leases WHERE space_id = $1)",
        fixture.space,
    )
    .await;
    let before_node: String = before.try_get("node_heartbeat").unwrap();
    let after_node: String = after.try_get("node_heartbeat").unwrap();
    let before_lease: String = before.try_get("lease_heartbeat").unwrap();
    let after_lease: String = after.try_get("lease_heartbeat").unwrap();
    assert_ne!(before_node, after_node);
    assert_eq!(before_lease, after_lease);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_watchdog_unloads_before_the_database_lease_expires() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    let first = &fixture.first;
    server_test::stop_heartbeat_for_test(first);
    server_test::expire_watchdog_for_test(first);
    assert!(server_test::fence_local_for_test(first).await);
    assert!(server_test::is_closed_for_test(first));
    assert!(matches!(
        append(first, "after-watchdog").await,
        Err(StoreError::AlreadyOwned)
    ));
    assert!(matches!(
        fixture.try_second().await,
        Err(neha_space::ServerError::Store(StoreError::AlreadyOwned))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn passivation_requires_no_clients_runs_workers_or_computers() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    let first = &fixture.first;
    let idle = Duration::ZERO;
    let long_idle = Duration::from_secs(3600);
    assert!(!server_test::passivation_due_for_test(first, long_idle));
    assert!(server_test::passivation_due_for_test(first, idle));

    server_test::set_ws_clients_for_test(first, 1);
    assert!(!server_test::passivation_due_for_test(first, idle));
    server_test::set_ws_clients_for_test(first, 0);
    assert!(!server_test::passivation_due_for_test(first, long_idle));
    assert!(server_test::passivation_due_for_test(first, idle));

    server_test::set_active_run_for_test(first);
    assert!(!server_test::passivation_due_for_test(first, idle));
    server_test::state(first).write().unwrap().runs.clear();
    assert!(!server_test::passivation_due_for_test(first, long_idle));
    assert!(server_test::passivation_due_for_test(first, idle));

    server_test::set_workers_running_for_test(first, 1);
    assert!(!server_test::passivation_due_for_test(first, idle));
    server_test::set_workers_running_for_test(first, 0);
    assert!(!server_test::passivation_due_for_test(first, long_idle));
    assert!(server_test::passivation_due_for_test(first, idle));

    let computer = Id::new();
    let (frames, _) = tokio::sync::mpsc::channel(1);
    let link = server_test::links(first).connect(computer, frames, AccessCapabilities::SUPPORTED);
    assert!(server_test::links(first).online(computer));
    assert!(!server_test::passivation_due_for_test(first, idle));
    server_test::links(first).disconnect(&link);
    assert!(!server_test::passivation_due_for_test(first, long_idle));
    assert!(server_test::passivation_due_for_test(first, idle));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cold_space_keeps_its_due_wakeup_for_the_elected_scanner() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    let first = &fixture.first;
    let due = Timestamp::now();
    server_test::set_next_wakeup_for_test(first, Some(due))
        .await
        .unwrap();
    assert_eq!(
        pg_test::next_wakeup(&fixture.pool, fixture.space)
            .await
            .unwrap()
            .unwrap(),
        due
    );

    let router: Router = first.router();
    let request = Request::builder()
        .method("POST")
        .uri(format!("/internal/spaces/{}/wake", fixture.space))
        .header("host", "localhost:7337")
        .body(Body::empty())
        .unwrap();
    let mut request = request;
    request.extensions_mut().insert(ConnectInfo(
        "127.0.0.1:1234".parse::<std::net::SocketAddr>().unwrap(),
    ));
    let response = router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let pod = server_test::pod_id_for_test(first).unwrap();
    server_test::stop_heartbeat_for_test(first);
    pg_test::expire_pod_for_test(&fixture.pool, pod)
        .await
        .unwrap();
    let second = fixture.second().await;
    let _scanner_serial = SCANNER_TEST_LOCK.lock().await;
    let mut scanner = pg_test::try_wake_scanner_lock(&fixture.pool)
        .await
        .unwrap()
        .unwrap();
    let due_spaces = pg_test::due_wakeups_in(&mut scanner, &[fixture.space])
        .await
        .unwrap();
    scanner.commit().await.unwrap();
    assert_eq!(due_spaces, vec![fixture.space]);
    server_test::wake_runtime_for_test(&second);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crashed_owner_wakes_its_due_standing_work_after_takeover() {
    let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
        eprintln!("skipping PostgreSQL cold-wake test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let (pool, _schema) = pg_test::test_pool(&url).await.unwrap();
    let space = Id::new();
    let clock = Arc::new(ManualClock::default());
    let due = clock.now();
    let control = pg_test::control_pool_from(&pool).await.unwrap();
    let first = Arc::new(
        server_test::open_postgres(
            Home::open(directory.path()).unwrap(),
            (*pool).clone(),
            control,
            space,
        )
        .await
        .unwrap(),
    );
    let owner = server_test::identity(&first)
        .create_delegated_account("neha-host", "test:owner", "Owner", Role::Owner)
        .await
        .unwrap();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let work = Id::new();
    for draft in [
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner.id),
            serde_json::json!({"display_name": "Owner", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner.id),
            serde_json::json!({
                "computer": computer,
                "owner": owner.id,
                "kind": "hosted",
                "workspace": "/tmp/workspace"
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner.id),
            serde_json::json!({
                "bot": bot,
                "owner": owner.id,
                "name": "Scout",
                "computer": computer,
                "chat": chat
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner.id),
            serde_json::json!({"chat": chat, "owner": owner.id, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            serde_json::to_value(StandingWorkAdded {
                work,
                bot,
                conversation: chat,
                creator: owner.id,
                name: "cold wake".to_owned(),
                trigger: StandingTrigger::Schedule(StandingSchedule {
                    at: Some(due),
                    ..Default::default()
                }),
                prompt: "run once".to_owned(),
                time_zone: "UTC".to_owned(),
            })
            .unwrap(),
        )
        .acting(owner.id),
    ] {
        server_test::append_for_test(
            &first,
            AppendRequest::new(Id::new(), "cold-wake-setup", vec![draft]).with_at(due),
        )
        .await
        .unwrap();
    }
    assert!(!server_test::passivation_due_for_test(
        &first,
        Duration::from_secs(3600)
    ));
    assert!(server_test::passivation_due_for_test(
        &first,
        Duration::ZERO
    ));
    assert_eq!(pg_test::next_wakeup(&pool, space).await.unwrap(), Some(due));

    let pod = server_test::pod_id_for_test(&first).unwrap();
    server_test::simulate_crash_for_test(&first);
    pg_test::expire_pod_for_test(&pool, pod).await.unwrap();
    drop(first);

    let control = pg_test::control_pool_from(&pool).await.unwrap();
    let second = Arc::new(
        server_test::open_postgres_with_clock(
            Home::open(directory.path()).unwrap(),
            (*pool).clone(),
            control,
            space,
            clock.clone(),
        )
        .await
        .unwrap(),
    );
    let _scanner_serial = SCANNER_TEST_LOCK.lock().await;
    let mut scanner = pg_test::try_wake_scanner_lock(&pool)
        .await
        .unwrap()
        .unwrap();
    let due_spaces = pg_test::due_wakeups_in(&mut scanner, &[space])
        .await
        .unwrap();
    scanner.commit().await.unwrap();
    assert_eq!(due_spaces, vec![space]);

    let standing = server_test::spawn_standing_for_test(Arc::clone(&second))
        .await
        .unwrap();
    let page = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let page = server_test::store(&second)
                .events_from(neha::seq::Seq::ZERO, 100)
                .await
                .unwrap();
            if page
                .events
                .iter()
                .any(|event| event.kind == EventKind::StandingWorkFired)
            {
                return page;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the cold Standing Work fires after activation");
    standing.abort();
    let fired_event = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::StandingWorkFired)
        .unwrap();
    let fired: StandingWorkFired = serde_json::from_value(fired_event.data.clone()).unwrap();
    assert_eq!(fired.work, work);
    assert_eq!(fired.scheduled_at, due);
    assert!(
        fired_event.at.as_microseconds() >= due.as_microseconds()
            && fired_event.at.as_microseconds() - due.as_microseconds() <= 1_000_000
    );
}
