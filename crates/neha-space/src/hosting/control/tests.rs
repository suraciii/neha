use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use neha::id::Id;
use tokio::sync::Notify;
use uuid::Uuid;

use super::{ControlDelivery, ControlRequest, Owner};
use crate::config::Storage;
use crate::hosting::{Config, HostStore, Hosting};
use crate::postgres::cluster::ClusterNode;
use crate::proxy::ProxyConfig;
use crate::test_support::postgres as pg_test;

struct Fixture {
    _directory: tempfile::TempDir,
    hosting: Arc<Hosting>,
    pool: Arc<sqlx::PgPool>,
    admin: sqlx::PgPool,
    control: sqlx::PgPool,
    account: Id,
    space: Id,
}

impl Fixture {
    async fn open() -> Option<Self> {
        let url = std::env::var("NEHA_TEST_DATABASE_URL").ok()?;
        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open(directory.path()).await.unwrap();
        let account = store
            .create_account(
                "freeze@example.com",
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
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let (pool, schema) = pg_test::test_pool(&url).await.unwrap();
        let admin = pg_test::test_admin_pool(&url, &schema).await.unwrap();
        let control = pg_test::control_pool_from(&pool).await.unwrap();
        let state = Arc::get_mut(&mut hosting).unwrap();
        state.cluster_pool = Some((*pool).clone());
        state.proxy = ProxyConfig::cluster_for_test("control-test-secret", "127.0.0.1/32").unwrap();
        Some(Self {
            _directory: directory,
            hosting,
            pool,
            admin,
            control,
            account: account.id,
            space: Id::new(),
        })
    }

    fn account_freeze(&self) -> ControlRequest {
        ControlRequest::AccountFreeze {
            space_id: self.space,
            account_id: self.account,
        }
    }

    async fn set_owner(&self, pod: Uuid, address: &str, epoch: i64) {
        sqlx::query(
            "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining) \
             VALUES ($1, $2, now(), false) \
             ON CONFLICT(pod_id) DO UPDATE SET pod_addr = excluded.pod_addr, \
             last_heartbeat = now(), draining = false",
        )
        .bind(pod)
        .bind(address)
        .execute(&*self.pool)
        .await
        .unwrap();
        crate::postgres::space_query(
            self.space,
            "INSERT INTO space_leases (owner_pod_id, fencing_token) VALUES (?, ?) \
             ON CONFLICT(space_id) DO UPDATE SET owner_pod_id = excluded.owner_pod_id, \
             fencing_token = excluded.fencing_token",
        )
        .bind(pod)
        .bind(epoch)
        .execute(&*self.pool)
        .await
        .unwrap();
    }

    async fn set_cold(&self, epoch: i64) {
        crate::postgres::space_query(
            self.space,
            "INSERT INTO space_leases (owner_pod_id, fencing_token) VALUES (NULL, ?) \
             ON CONFLICT(space_id) DO UPDATE SET owner_pod_id = NULL, \
             fencing_token = excluded.fencing_token",
        )
        .bind(epoch)
        .execute(&*self.pool)
        .await
        .unwrap();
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
                        let _ = body;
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
}

#[tokio::test]
async fn cold_account_freeze_waits_for_activation() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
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
}

#[tokio::test]
async fn retry_preserves_controls_enqueued_while_it_waits() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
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
}

#[tokio::test]
async fn host_role_without_a_node_still_retries_controls() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    let owner = MockOwner::start(false).await;
    fixture
        .set_owner(Uuid::new_v4(), owner.authority(), 1)
        .await;
    fixture
        .hosting
        .enqueue_control(fixture.account_freeze(), None)
        .await;
    fixture.hosting.cluster_round(false).await.unwrap();
    assert_eq!(owner.state.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn non_cluster_account_freeze_without_a_runtime_is_a_noop() {
    let Some(mut fixture) = Fixture::open().await else {
        return;
    };
    Arc::get_mut(&mut fixture.hosting).unwrap().proxy = ProxyConfig::local_for_test();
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
    let node = ClusterNode::start(fixture.control.clone(), "127.0.0.1:1".to_owned())
        .await
        .unwrap();
    Arc::get_mut(&mut fixture.hosting).unwrap().cluster_node = Some(Arc::clone(&node));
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
    let Some(fixture) = Fixture::open().await else {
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
}

#[tokio::test]
async fn expired_worker_cleanup_controls_live_until_postgres_confirms_them() {
    let Some(fixture) = Fixture::open().await else {
        return;
    };
    fixture.set_cold(1).await;
    let mut transaction = fixture.pool.begin().await.unwrap();
    crate::postgres::cluster::record_worker_cleanup_in(&mut transaction, fixture.space, 1, true)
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
}
