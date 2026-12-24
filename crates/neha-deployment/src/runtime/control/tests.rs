use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use neha::id::Id;
use serde_json::json;
use tokio::sync::Notify;
use uuid::Uuid;

use super::{ControlDelivery, ControlRequest, Owner};
use crate::Hosting;
use neha_host::{Config, HostStore, Mailer};
use neha_net::proxy::ProxyConfig;
use neha_record_sql::postgres::cluster::ClusterNode;
use neha_space::config::Storage;

struct Fixture {
    _directory: tempfile::TempDir,
    hosting: Arc<Hosting>,
    pool: Arc<sqlx::PgPool>,
    admin: sqlx::PgPool,
    control: sqlx::PgPool,
    account: Id,
    space: Id,
    cleanup: Option<(String, String)>,
}

impl Fixture {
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
        let account = store
            .create_account(
                &format!("freeze-{suffix}@example.com"),
                "Frozen",
                "unused-password-hash",
                false,
                1,
            )
            .await
            .unwrap();
        assert!(
            store
                .set_account_status(account.id, "disabled")
                .await
                .unwrap()
        );
        let mut hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "neha.test".to_owned(),
                origin: "https://neha.test".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        crate::runtime::with_runtime_mut(&mut hosting, |runtime| {
            runtime.placement =
                crate::runtime::SpacePlacement::cluster_for_test(neha_host::Role::All);
        });
        crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
            cp.cluster_pool = Some((*pool).clone());
            cp.proxy =
                ProxyConfig::cluster_for_test("control-test-secret", "127.0.0.1/32").unwrap();
        });
        Some(Self {
            _directory: directory,
            hosting,
            pool,
            admin,
            control,
            account: account.id,
            space: Id::new(),
            cleanup: (!shared).then_some((url, schema)),
        })
    }

    async fn cleanup(self) {
        let Fixture {
            hosting,
            pool,
            admin,
            control,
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

    fn account_freeze(&self) -> ControlRequest {
        ControlRequest::AccountFreeze {
            space_id: self.space,
            account_id: self.account,
        }
    }

    async fn set_owner(&self, pod: Uuid, address: &str, epoch: i64) {
        self.set_owner_for(self.space, pod, address, epoch).await;
    }

    async fn set_owner_for(&self, space: Id, pod: Uuid, address: &str, epoch: i64) {
        let label = neha_record_sql::schema::schema_build_label();
        sqlx::query(
            "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining, app_version) \
             VALUES ($1, $2, now(), false, $3) \
             ON CONFLICT(pod_id) DO UPDATE SET pod_addr = excluded.pod_addr, \
             last_heartbeat = now(), draining = false, app_version = excluded.app_version",
        )
        .bind(pod)
        .bind(address)
        .bind(&label)
        .execute(&*self.pool)
        .await
        .unwrap();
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

    async fn seed_space(&self, space: Id, address: &str, account: Id) {
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let address = format!("{address}-{}", &suffix[..8]);
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at, deleted_at) \
             VALUES ($1, $2, $2, $3, 'active', 1, NULL) \
             ON CONFLICT(id) DO UPDATE SET address = excluded.address, \
             owner_account_id = excluded.owner_account_id, status = 'active', deleted_at = NULL",
        )
        .bind(space.to_string())
        .bind(&address)
        .bind(account.to_string())
        .execute(&self.admin)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO space_members (space_id, account_id, role, created_at, left_at) \
             VALUES ($1, $2, 'owner', 1, NULL) \
             ON CONFLICT(space_id, account_id) DO NOTHING",
        )
        .bind(space.to_string())
        .bind(account.to_string())
        .execute(&self.admin)
        .await
        .unwrap();
    }

    async fn add_space_member(&self, space: Id, account: Id) {
        sqlx::query(
            "INSERT INTO space_members (space_id, account_id, role, created_at, left_at) \
             VALUES ($1, $2, 'member', 1, NULL) \
             ON CONFLICT(space_id, account_id) DO NOTHING",
        )
        .bind(space.to_string())
        .bind(account.to_string())
        .execute(&self.admin)
        .await
        .unwrap();
    }

    async fn set_cold(&self, epoch: i64) {
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&self.pool, self.space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO space_leases (space_id, owner_pod_id, fencing_token) \
             VALUES ($1, NULL, $2) \
             ON CONFLICT(space_id) DO UPDATE SET owner_pod_id = NULL, \
             fencing_token = excluded.fencing_token",
        )
        .bind(*self.space.as_uuid())
        .bind(epoch)
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn expire(&self, pod: Uuid) {
        sqlx::query("UPDATE cluster_nodes SET last_heartbeat = now() - interval '16 seconds' WHERE pod_id = $1")
            .bind(pod)
            .execute(&*self.pool)
            .await
            .unwrap();
    }
}

#[derive(Clone, Default)]
struct MockState {
    calls: Arc<Mutex<Vec<String>>>,
    bodies: Arc<Mutex<Vec<String>>>,
    reached: Arc<Notify>,
    release: Arc<Notify>,
    block: bool,
}

struct MockOwner {
    base: String,
    state: MockState,
    task: tokio::task::JoinHandle<()>,
}

impl MockOwner {
    async fn start(block: bool) -> Self {
        let state = MockState {
            block,
            ..MockState::default()
        };
        let app = Router::new()
            .route(
                "/internal/spaces/{space}/{action}",
                post(
                    |State(state): State<MockState>,
                     Path((space, action)): Path<(String, String)>,
                     body: String| async move {
                        state.bodies.lock().unwrap().push(body.clone());
                        state
                            .calls
                            .lock()
                            .unwrap()
                            .push(format!("{space}/{action}"));
                        state.reached.notify_one();
                        if state.block {
                            state.release.notified().await;
                        }
                        StatusCode::NO_CONTENT
                    },
                ),
            )
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { base, state, task }
    }

    fn authority(&self) -> &str {
        self.base.strip_prefix("http://").unwrap()
    }
}

impl Drop for MockOwner {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[tokio::test]
async fn retry_rediscovers_a_new_owner_after_the_old_pod_dies() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    fixture
        .seed_space(fixture.space, "control-space", fixture.account)
        .await;
    let owner = MockOwner::start(false).await;
    let dead = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let old_pod = Uuid::new_v4();
    let new_pod = Uuid::new_v4();
    fixture.set_owner(old_pod, &dead.to_string(), 1).await;
    assert!(
        fixture
            .hosting
            .deliver_control(fixture.account_freeze())
            .await
            .is_err()
    );
    assert_eq!(fixture.hosting.control_retries.lock().await.len(), 1);

    fixture.expire(old_pod).await;
    fixture.set_owner(new_pod, owner.authority(), 2).await;
    fixture.hosting.retry_control_round().await.unwrap();

    assert_eq!(owner.state.calls.lock().unwrap().len(), 1);
    assert!(fixture.hosting.control_retries.lock().await.is_empty());
    fixture.cleanup().await;
}

#[tokio::test]
async fn owner_lookup_treats_this_pods_previous_generation_as_unavailable() {
    let Some(mut fixture) = Fixture::open().await else {
        eprintln!(
            "skipping PostgreSQL owner-lookup self-generation test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let node = ClusterNode::start(
        fixture.control.clone(),
        "127.0.0.1:7337".to_owned(),
        "default",
    )
    .await
    .unwrap();
    let my_addr = node.pod_addr().to_owned();
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = crate::runtime::SpacePlacement::cluster_with_node_for_test(
            neha_host::Role::All,
            Arc::clone(&node),
        );
    });
    fixture.set_owner(Uuid::new_v4(), &my_addr, 1).await;
    let (owner, _) = fixture.hosting.owner_lookup(fixture.space).await.unwrap();
    assert!(
        matches!(owner, Owner::Unavailable),
        "an old generation on this Pod's address must not bounce back to itself"
    );
    // Another Pod's address stays a remote Owner.
    let remote_addr = "10.1.2.3:7337";
    fixture.set_owner(Uuid::new_v4(), remote_addr, 2).await;
    let (owner, _) = fixture.hosting.owner_lookup(fixture.space).await.unwrap();
    assert!(
        matches!(owner, Owner::Remote { ref address, .. } if address == remote_addr),
        "a different Pod's address is still remote"
    );
    drop(node);
    fixture.cleanup().await;
}

#[tokio::test]
async fn retry_requeues_a_failed_head_behind_budget_skipped_items() {
    let Some(mut fixture) = Fixture::open().await else {
        return;
    };
    fixture
        .seed_space(fixture.space, "control-space", fixture.account)
        .await;
    let owner = MockOwner::start(true).await;
    fixture
        .set_owner(Uuid::new_v4(), owner.authority(), 1)
        .await;
    let failed_head = fixture.account_freeze();
    let skipped_tail = ControlRequest::SessionRevoke {
        space_id: fixture.space,
        account_id: fixture.account,
        session_id: Id::new(),
        stop_work: false,
    };
    fixture
        .hosting
        .enqueue_control(failed_head.clone(), None)
        .await;
    fixture
        .hosting
        .enqueue_control(skipped_tail.clone(), None)
        .await;
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.control_retry_round_budget = Duration::from_millis(150);
    });

    // The head item blocks until the round budget expires; the tail item is
    // never tried and must return to the queue ahead of the failed head.
    fixture.hosting.retry_control_round().await.unwrap();
    {
        let queue = fixture.hosting.control_retries.lock().await;
        assert_eq!(queue.len(), 2);
        assert_eq!(
            queue[0].request, skipped_tail,
            "the untried item stays ahead of the timed-out head"
        );
        assert_eq!(queue[1].request, failed_head);
    }

    // The next round therefore attempts the skipped item first instead of
    // starving it behind the failing head again.
    fixture.hosting.retry_control_round().await.unwrap();
    let calls = owner.state.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2);
    assert!(
        calls[1].ends_with("/session-revoke"),
        "the previously skipped item is tried before the failed head: {calls:?}"
    );
    owner.state.release.notify_waiters();
    fixture.cleanup().await;
}

#[tokio::test]
async fn cold_account_freeze_waits_for_activation() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    fixture
        .seed_space(fixture.space, "control-space", fixture.account)
        .await;
    let owner = MockOwner::start(false).await;
    fixture.set_cold(9).await;
    assert_eq!(
        fixture
            .hosting
            .deliver_control(fixture.account_freeze())
            .await
            .unwrap(),
        ControlDelivery::Cold
    );
    assert_eq!(fixture.hosting.control_retries.lock().await.len(), 1);

    fixture
        .set_owner(Uuid::new_v4(), owner.authority(), 10)
        .await;
    fixture.hosting.retry_control_round().await.unwrap();
    assert_eq!(owner.state.calls.lock().unwrap().len(), 1);
    assert!(fixture.hosting.control_retries.lock().await.is_empty());
    fixture.cleanup().await;
}

#[tokio::test]
async fn retry_preserves_controls_enqueued_while_it_waits() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    fixture
        .seed_space(fixture.space, "control-space", fixture.account)
        .await;
    let owner = MockOwner::start(true).await;
    fixture
        .set_owner(Uuid::new_v4(), owner.authority(), 1)
        .await;
    let first = ControlRequest::SessionRevoke {
        space_id: fixture.space,
        account_id: fixture.account,
        session_id: Id::new(),
        stop_work: false,
    };
    let second = ControlRequest::SessionRevoke {
        space_id: fixture.space,
        account_id: fixture.account,
        session_id: Id::new(),
        stop_work: false,
    };
    fixture
        .hosting
        .enqueue_control(
            first,
            Some(Owner::Remote {
                pod_id: Uuid::new_v4(),
                address: owner.authority().to_owned(),
            }),
        )
        .await;
    let hosting = Arc::clone(&fixture.hosting);
    let retry = tokio::spawn(async move { hosting.retry_control_round().await });
    tokio::time::timeout(Duration::from_secs(5), owner.state.reached.notified())
        .await
        .unwrap();
    fixture.hosting.enqueue_control(second.clone(), None).await;
    owner.state.release.notify_one();
    retry.await.unwrap().unwrap();
    assert!(
        fixture
            .hosting
            .control_retries
            .lock()
            .await
            .iter()
            .any(|pending| pending.request == second)
    );
    fixture.cleanup().await;
}

#[tokio::test]
async fn a_blocked_control_retry_is_bounded_and_holds_no_cluster_lock() {
    let Some(mut fixture) = Fixture::open().await else {
        return;
    };
    fixture
        .seed_space(fixture.space, "control-space", fixture.account)
        .await;
    let owner = MockOwner::start(true).await;
    fixture
        .set_owner(Uuid::new_v4(), owner.authority(), 1)
        .await;
    fixture
        .hosting
        .enqueue_control(fixture.account_freeze(), None)
        .await;
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.control_retry_round_budget = Duration::from_millis(150);
    });
    let hosting = Arc::clone(&fixture.hosting);
    let retry = tokio::spawn(async move { hosting.retry_control_round().await });
    tokio::time::timeout(Duration::from_secs(5), owner.state.reached.notified())
        .await
        .expect("the retry reaches the blocked Owner Pod");
    // The retry queue is Pod-local memory: no cluster-wide advisory lock
    // transaction may be held while the HTTP retry waits.
    let mut transaction = fixture.pool.begin().await.unwrap();
    let elected: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock(734_220_101, \
         hashtext(COALESCE(current_schema(), '')))",
    )
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    assert!(
        elected,
        "a blocked control retry must not hold the cluster control lock"
    );
    transaction.rollback().await.unwrap();

    let result = tokio::time::timeout(Duration::from_secs(2), retry)
        .await
        .expect("the retry round is bounded by its budget")
        .expect("the retry task");
    result.unwrap();
    {
        let queue = fixture.hosting.control_retries.lock().await;
        assert_eq!(queue.len(), 1, "an unfinished control stays queued");
        assert_eq!(queue[0].attempts, 1);
    }
    owner.state.release.notify_one();
}

#[tokio::test]
async fn host_role_without_a_node_still_retries_controls() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    fixture
        .seed_space(fixture.space, "control-space", fixture.account)
        .await;
    let owner = MockOwner::start(false).await;
    fixture
        .set_owner(Uuid::new_v4(), owner.authority(), 1)
        .await;
    fixture
        .hosting
        .enqueue_control(fixture.account_freeze(), None)
        .await;
    fixture
        .hosting
        .cluster_round(false, &mut crate::runtime::ClusterRejoin::default())
        .await
        .unwrap();
    assert_eq!(owner.state.calls.lock().unwrap().len(), 1);
    fixture.cleanup().await;
}

#[tokio::test]
async fn non_cluster_account_freeze_without_a_runtime_is_a_noop() {
    let Some(mut fixture) = Fixture::open().await else {
        return;
    };
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = crate::runtime::SpacePlacement::in_process();
    });
    crate::runtime::with_control_plane_mut(&mut fixture.hosting, |cp| {
        cp.proxy = ProxyConfig::local_for_test();
    });
    assert_eq!(
        fixture
            .hosting
            .deliver_control(fixture.account_freeze())
            .await
            .unwrap(),
        ControlDelivery::Completed
    );
}

#[tokio::test]
async fn local_apply_failure_is_queued_with_its_target() {
    let Some(mut fixture) = Fixture::open().await else {
        return;
    };
    let node = ClusterNode::start(fixture.control.clone(), "127.0.0.1:1".to_owned(), "default")
        .await
        .unwrap();
    crate::runtime::with_runtime_mut(&mut fixture.hosting, |runtime| {
        runtime.placement = crate::runtime::SpacePlacement::cluster_with_node_for_test(
            neha_host::Role::All,
            Arc::clone(&node),
        );
    });
    fixture.set_owner(node.pod_id(), "127.0.0.1:1", 4).await;
    assert!(
        fixture
            .hosting
            .deliver_control(fixture.account_freeze())
            .await
            .is_err()
    );
    let queue = fixture.hosting.control_retries.lock().await;
    assert_eq!(queue.len(), 1);
    assert!(matches!(queue[0].target, Some(Owner::Local { epoch: 4 })));
}

#[tokio::test]
async fn owner_lookup_failure_keeps_the_retry_queue() {
    let Some(fixture) = Fixture::open_isolated().await else {
        return;
    };
    let request = ControlRequest::Freeze {
        space_id: fixture.space,
        epoch: 1,
    };
    fixture.hosting.enqueue_control(request, None).await;
    sqlx::query("ALTER TABLE space_leases RENAME TO space_leases_unavailable")
        .execute(&fixture.admin)
        .await
        .unwrap();
    fixture.hosting.retry_control_round().await.unwrap();
    assert_eq!(fixture.hosting.control_retries.lock().await.len(), 1);
    fixture.cleanup().await;
}

#[tokio::test]
async fn expired_worker_cleanup_controls_live_until_postgres_confirms_them() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    fixture.set_cold(1).await;
    let mut transaction = fixture.pool.begin().await.unwrap();
    neha_record_sql::postgres::cluster::record_worker_cleanup_in(
        &mut transaction,
        fixture.space,
        1,
        true,
    )
    .await
    .unwrap();
    transaction.commit().await.unwrap();
    fixture
        .hosting
        .enqueue_control(
            ControlRequest::Freeze {
                space_id: fixture.space,
                epoch: 1,
            },
            None,
        )
        .await;
    {
        let mut queue = fixture.hosting.control_retries.lock().await;
        queue[0].attempts = super::CONTROL_RETRY_MAX_ATTEMPTS;
        queue[0].expires_at = 0;
    }

    fixture.hosting.retry_control_round().await.unwrap();
    assert_eq!(fixture.hosting.control_retries.lock().await.len(), 1);

    sqlx::query("DELETE FROM space_worker_cleanups WHERE space_id = $1")
        .bind(fixture.space.as_uuid())
        .execute(&fixture.admin)
        .await
        .unwrap();
    fixture.hosting.retry_control_round().await.unwrap();
    assert!(fixture.hosting.control_retries.lock().await.is_empty());
    fixture.cleanup().await;
}

#[tokio::test]
async fn postgres_session_revocation_stays_committed_when_owner_lookup_fails() {
    let Some(fixture) = Fixture::open_isolated().await else {
        return;
    };
    let store = fixture.hosting.cp.store();
    let account = store
        .create_local_account("revocation-owner", "Owner", "hash", false, 1)
        .await
        .unwrap();
    let session = store
        .create_session(account.id, "browser", "", &[13; 32])
        .await
        .unwrap();
    let space = fixture.space;
    store
        .reserve_space(space, "revocation", "Revocation", account.id, 1, None)
        .await
        .unwrap();
    store.activate_space(space).await.unwrap();
    store
        .ensure_space_member(space, account.id, "owner")
        .await
        .unwrap();
    store
        .issue_space_session(space, account.id, session.id)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE space_leases RENAME TO space_leases_unavailable")
        .execute(&fixture.admin)
        .await
        .unwrap();

    let error = fixture
        .hosting
        .cp
        .revoke_session_for_account(account.id, session.id)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        neha_host::HostingError::NotificationPending
    ));
    assert!(!store.session_active(session.id).await.unwrap());
    assert_eq!(fixture.hosting.control_retries.lock().await.len(), 1);

    sqlx::query("ALTER TABLE space_leases_unavailable RENAME TO space_leases")
        .execute(&fixture.admin)
        .await
        .unwrap();
    let owner = MockOwner::start(false).await;
    fixture
        .set_owner(uuid::Uuid::new_v4(), owner.authority(), 1)
        .await;
    fixture.hosting.retry_control_round().await.unwrap();
    assert_eq!(
        owner.state.calls.lock().unwrap().as_slice(),
        [format!("{space}/session-revoke")]
    );
    assert!(fixture.hosting.control_retries.lock().await.is_empty());
    fixture.cleanup().await;
}

#[tokio::test]
async fn postgres_discovery_failure_commits_no_password_change() {
    let Some(fixture) = Fixture::open_isolated().await else {
        return;
    };
    let store = fixture.hosting.cp.store();
    let password_hash = neha_host::password::hash_password("current password").unwrap();
    let account = store
        .create_local_account("discovery-owner", "Owner", &password_hash, false, 1)
        .await
        .unwrap();
    let caller = store
        .create_session(account.id, "browser", "", &[14; 32])
        .await
        .unwrap();
    let other = store
        .create_session(account.id, "cli", "Other", &[15; 32])
        .await
        .unwrap();
    sqlx::query("ALTER TABLE space_members RENAME TO space_members_unavailable")
        .execute(&fixture.admin)
        .await
        .unwrap();

    let error = fixture
        .hosting
        .cp
        .change_password(
            account.id,
            caller.id,
            "current password",
            "replacement password",
        )
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        neha_host::HostingError::AccountDirectoryUnavailable(_)
    ));
    assert_eq!(
        store
            .account_password_hash(account.id)
            .await
            .unwrap()
            .as_deref(),
        Some(password_hash.as_str())
    );
    assert!(store.session_active(caller.id).await.unwrap());
    assert!(store.session_active(other.id).await.unwrap());
    assert!(fixture.hosting.control_retries.lock().await.is_empty());
    fixture.cleanup().await;
}

#[tokio::test]
async fn postgres_single_session_stop_retries_only_the_failed_space() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    let store = fixture.hosting.cp.store();
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let username = format!("stop-owner-{}", &suffix[..8]);
    let account = store
        .create_local_account(&username, "Owner", "hash", false, 1)
        .await
        .unwrap();
    let token_hash = neha_host::store::hash_token(&format!("stop-session-{}", &suffix[..8]));
    let session = store
        .create_session(account.id, "browser", "", &token_hash)
        .await
        .unwrap();
    let healthy = fixture.space;
    let failing = Id::new();
    fixture.seed_space(healthy, "healthy", account.id).await;
    fixture.seed_space(failing, "failing", account.id).await;
    let healthy_owner = MockOwner::start(false).await;
    fixture
        .set_owner_for(healthy, uuid::Uuid::new_v4(), healthy_owner.authority(), 1)
        .await;
    fixture
        .set_owner_for(failing, uuid::Uuid::new_v4(), "127.0.0.1:1", 1)
        .await;

    let error = fixture
        .hosting
        .cp
        .revoke_session_for_account(account.id, session.id)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        neha_host::HostingError::NotificationPending
    ));
    assert!(!store.session_active(session.id).await.unwrap());
    assert_eq!(
        healthy_owner.state.calls.lock().unwrap().as_slice(),
        [format!("{healthy}/session-revoke")]
    );
    assert!(
        healthy_owner
            .state
            .bodies
            .lock()
            .unwrap()
            .iter()
            .any(|body| {
                serde_json::from_str::<serde_json::Value>(body)
                    .map(|body| body["stop_work"] == json!(false))
                    .unwrap_or(false)
            })
    );
    assert_eq!(fixture.hosting.control_retries.lock().await.len(), 1);

    let failing_owner = MockOwner::start(false).await;
    fixture
        .set_owner_for(failing, uuid::Uuid::new_v4(), failing_owner.authority(), 2)
        .await;
    fixture.hosting.retry_control_round().await.unwrap();
    assert_eq!(
        failing_owner.state.calls.lock().unwrap().as_slice(),
        [format!("{failing}/session-revoke")]
    );
    assert_eq!(
        healthy_owner.state.calls.lock().unwrap().len(),
        1,
        "the healthy Space must not receive a duplicate stop"
    );
    assert!(fixture.hosting.control_retries.lock().await.is_empty());
    fixture.cleanup().await;
}

#[tokio::test]
async fn postgres_session_paths_set_stop_work_per_operation_for_every_space() {
    let Some(mut fixture) = Fixture::open().await else {
        return;
    };
    let store = fixture.hosting.cp.store();
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let suffix = &suffix[..8];
    let single = store
        .create_local_account(&format!("single-stop-{suffix}"), "Single", "hash", false, 1)
        .await
        .unwrap();
    let logout = store
        .create_local_account(&format!("logout-stop-{suffix}"), "Logout", "hash", false, 1)
        .await
        .unwrap();
    let reset_email = format!("reset-stop-{suffix}@example.com");
    let reset = store
        .create_account(&reset_email, "Reset", "hash", false, 1)
        .await
        .unwrap();
    let spaces = [fixture.space, Id::new()];
    for (index, space) in spaces.into_iter().enumerate() {
        fixture
            .seed_space(space, &format!("space-{index}"), single.id)
            .await;
        fixture.add_space_member(space, logout.id).await;
        fixture.add_space_member(space, reset.id).await;
    }
    let owners = [MockOwner::start(false).await, MockOwner::start(false).await];
    for (space, owner) in spaces.into_iter().zip(&owners) {
        fixture
            .set_owner_for(space, uuid::Uuid::new_v4(), owner.authority(), 1)
            .await;
    }

    let single_session = store
        .create_session(
            single.id,
            "browser",
            "",
            &neha_host::store::hash_token(&format!("single-session-{suffix}")),
        )
        .await
        .unwrap();
    fixture
        .hosting
        .cp
        .revoke_session_for_account(single.id, single_session.id)
        .await
        .unwrap();
    for owner in &owners {
        assert_eq!(owner.state.calls.lock().unwrap().len(), 1);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&owner.state.bodies.lock().unwrap()[0])
                .unwrap()["stop_work"],
            json!(false)
        );
    }

    let logout_session = store
        .create_session(
            logout.id,
            "browser",
            "",
            &neha_host::store::hash_token(&format!("logout-session-{suffix}")),
        )
        .await
        .unwrap();
    fixture
        .hosting
        .cp
        .revoke_all_sessions(logout.id, logout_session.id)
        .await
        .unwrap();
    for owner in &owners {
        assert_eq!(owner.state.calls.lock().unwrap().len(), 2);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&owner.state.bodies.lock().unwrap()[1])
                .unwrap()["stop_work"],
            json!(true)
        );
    }

    let verification = store
        .create_email_code("account", &reset_email, Duration::from_secs(60))
        .await
        .unwrap();
    store
        .verify_account_email(reset.id, &reset_email, &verification)
        .await
        .unwrap();
    let reset_code = store
        .create_email_code(
            &neha_host::store::reset_code_purpose(reset.id),
            &reset_email,
            Duration::from_secs(60),
        )
        .await
        .unwrap();
    store
        .create_session(
            reset.id,
            "browser",
            "",
            &neha_host::store::hash_token(&format!("reset-session-{suffix}")),
        )
        .await
        .unwrap();
    crate::runtime::with_control_plane_mut(&mut fixture.hosting, |cp| {
        cp.config.mailer = Some(Mailer::http(
            "http://127.0.0.1:1",
            None,
            "no-reply@neha.test",
        ));
    });
    fixture
        .hosting
        .cp
        .reset_password(&reset_email, &reset_code, "replacement password")
        .await
        .unwrap();
    for owner in &owners {
        assert_eq!(owner.state.calls.lock().unwrap().len(), 3);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&owner.state.bodies.lock().unwrap()[2])
                .unwrap()["stop_work"],
            json!(true)
        );
    }
}

#[tokio::test]
async fn postgres_compute_policy_changed_wakes_remote_skips_cold_and_drops_cold_retry() {
    let Some(mut fixture) = Fixture::open_isolated().await else {
        return;
    };
    crate::runtime::with_control_plane_mut(&mut fixture.hosting, |cp| {
        cp.config.multi_space = true;
        cp.policy = neha_space::config::DeploymentPolicy::resolve(
            neha_space::config::DeploymentMode::Cluster,
            true,
            Some("neha.test"),
            false,
            false,
            None,
        )
        .unwrap();
    });
    let store = fixture.hosting.cp.store();
    let operator = store
        .create_account(
            "compute-operator@example.com",
            "Operator",
            "unused-password-hash",
            true,
            5,
        )
        .await
        .unwrap();

    let remote_space = fixture.space;
    let cold_space = Id::new();
    let deleted_space = Id::new();
    fixture
        .seed_space(remote_space, "remote-compute", operator.id)
        .await;
    fixture
        .seed_space(cold_space, "cold-compute", operator.id)
        .await;
    fixture
        .seed_space(deleted_space, "deleted-compute", operator.id)
        .await;
    sqlx::query("UPDATE host_spaces SET status = 'deleted', deleted_at = 2 WHERE id = $1")
        .bind(deleted_space.to_string())
        .execute(&fixture.admin)
        .await
        .unwrap();

    let remote_owner = MockOwner::start(false).await;
    let deleted_owner = MockOwner::start(false).await;
    fixture
        .set_owner_for(remote_space, Uuid::new_v4(), remote_owner.authority(), 1)
        .await;
    fixture
        .set_owner_for(deleted_space, Uuid::new_v4(), deleted_owner.authority(), 1)
        .await;
    // Leave `cold_space` with no owner row (Owner::Cold).

    // Global billing pause notifies active remote Spaces, skips deleted Spaces,
    // and skips cold Spaces without queuing retries.
    fixture
        .hosting
        .cp
        .admin_update_billing_config(
            &operator,
            neha_host::control_plane::credits::AdminBillingConfigPatch {
                hosted_compute_paused: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        remote_owner.state.calls.lock().unwrap().as_slice(),
        [format!("{remote_space}/compute-policy-changed")]
    );
    assert!(
        deleted_owner.state.calls.lock().unwrap().is_empty(),
        "deleted Spaces must not receive compute policy wakes"
    );
    assert!(
        fixture.hosting.control_retries.lock().await.is_empty(),
        "cold Spaces must not enqueue compute policy retries"
    );

    // A transient remote failure enqueues a retry, and if the Space becomes cold
    // before the retry runs, the retry is dropped instead of looping.
    let dead = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let dead_pod = Uuid::new_v4();
    fixture
        .set_owner_for(remote_space, dead_pod, &dead.to_string(), 2)
        .await;
    fixture
        .hosting
        .cp
        .admin_set_space_credit_suspended(&operator, remote_space, true)
        .await
        .unwrap();
    assert_eq!(fixture.hosting.control_retries.lock().await.len(), 1);

    fixture.set_cold(3).await;
    fixture.hosting.retry_control_round().await.unwrap();
    assert!(
        fixture.hosting.control_retries.lock().await.is_empty(),
        "a Space that went cold must drop its pending compute policy retry"
    );

    // When a transiently unreachable remote Space moves to a live Owner,
    // retrying delivers the wake and clears the retry queue.
    fixture
        .set_owner_for(remote_space, dead_pod, &dead.to_string(), 4)
        .await;
    fixture
        .hosting
        .cp
        .admin_set_space_credit_suspended(&operator, remote_space, false)
        .await
        .unwrap();
    assert_eq!(fixture.hosting.control_retries.lock().await.len(), 1);

    fixture
        .set_owner_for(remote_space, Uuid::new_v4(), remote_owner.authority(), 5)
        .await;
    fixture.hosting.retry_control_round().await.unwrap();
    assert_eq!(
        remote_owner.state.calls.lock().unwrap().len(),
        2,
        "retry must deliver the wake once the remote Owner is reachable"
    );
    assert!(fixture.hosting.control_retries.lock().await.is_empty());
    fixture.cleanup().await;
}

#[tokio::test]
async fn member_provision_forwards_invitation_landing_fields_to_the_owner_pod() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    fixture
        .seed_space(fixture.space, "control-space", fixture.account)
        .await;
    let owner = MockOwner::start(false).await;
    fixture
        .set_owner(Uuid::new_v4(), owner.authority(), 1)
        .await;
    let invitation_id = Id::new();
    let board_id = Id::new();
    let entry = crate::runtime::membership::InvitationEntry {
        invitation_id: Some(invitation_id),
        landing_kind: Some("board"),
        landing_id: Some(board_id),
        inviter_subject: Some("inviter-subject"),
    };
    fixture
        .hosting
        .deliver_member_provision_once(fixture.space, fixture.account, "Member", Some(entry))
        .await
        .expect("the Owner pod accepted the provision");
    assert_eq!(
        owner.state.calls.lock().unwrap().as_slice(),
        [format!("{}/member-provision", fixture.space)]
    );
    let body: serde_json::Value = serde_json::from_str(
        owner
            .state
            .bodies
            .lock()
            .unwrap()
            .first()
            .expect("the provision body"),
    )
    .expect("JSON body");
    assert_eq!(
        body["invitation_id"],
        serde_json::json!(invitation_id.to_string())
    );
    assert_eq!(body["landing_kind"], serde_json::json!("board"));
    assert_eq!(body["landing_id"], serde_json::json!(board_id.to_string()));
    assert_eq!(
        body["inviter_subject"],
        serde_json::json!("inviter-subject")
    );
    fixture.cleanup().await;
}
