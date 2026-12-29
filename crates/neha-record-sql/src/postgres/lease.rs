//! PostgreSQL single-writer lease over a Pod-level heartbeat.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha::id::Id;
use sqlx::postgres::{PgConnection, PgPool};
use uuid::Uuid;

use super::cluster::ClusterNode;
use crate::db::{DbTx, ScopedPgTx, set_space_config};
use crate::store::sql_error::SqlError as StoreError;

struct LeaseInner {
    control_pool: PgPool,
    space_id: Id,
    owner_pod_id: Uuid,
    fencing_token: i64,
    node: Arc<ClusterNode>,
    lost: AtomicBool,
    released: AtomicBool,
}

/// The process's ownership of one Space.
///
/// Clones share one monotonic fencing token. No per-Space heartbeat task exists:
/// liveness is one `cluster_nodes` update per Pod every three seconds.
#[derive(Clone)]
pub struct SpaceLease {
    inner: Arc<LeaseInner>,
}

impl SpaceLease {
    /// Atomically claims a free or expired Space lease.
    pub async fn acquire(
        control_pool: PgPool,
        space_id: Id,
        node: Arc<ClusterNode>,
    ) -> Result<Self, StoreError> {
        if node.is_fenced() || node.is_draining() {
            return Err(StoreError::AlreadyOwned);
        }
        let owner_id = Uuid::new_v4();
        let owner_pod_id = node.pod_id();
        let mut tx = ScopedPgTx::begin_control(&control_pool, space_id).await?;
        let sql = format!(
            "INSERT INTO space_leases \
             (space_id, owner_id, owner_pod_id, fencing_token, heartbeat_at, draining) \
             VALUES ($1, $2, $3, 1, now(), false) \
             ON CONFLICT(space_id) DO UPDATE SET \
                owner_id = excluded.owner_id, owner_pod_id = excluded.owner_pod_id, \
                fencing_token = space_leases.fencing_token + 1, \
                heartbeat_at = now(), draining = false \
             WHERE (space_leases.owner_pod_id IS NULL \
                    AND (space_leases.owner_id IS NULL \
                         OR space_leases.heartbeat_at < now() - interval '{CLUSTER_LEASE_TTL_SECS} seconds')) \
                 OR (space_leases.owner_pod_id IS NOT NULL AND NOT EXISTS ( \
                   SELECT 1 FROM cluster_nodes owner \
                  WHERE owner.pod_id = space_leases.owner_pod_id \
                    AND owner.last_heartbeat >= now() - interval '{CLUSTER_LEASE_TTL_SECS} seconds' \
                 )) \
             RETURNING fencing_token",
        );
        let fencing_token: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(*space_id.as_uuid())
            .bind(owner_id)
            .bind(owner_pod_id)
            .fetch_optional(tx.conn_mut())
            .await?;
        let Some(fencing_token) = fencing_token else {
            return Err(StoreError::AlreadyOwned);
        };
        // The watchdog may self-fence this Pod (or shutdown may start draining
        // it) while the acquire statement is in flight. Re-check before commit
        // so a fenced Pod never commits ownership; rolling back leaves the old
        // owner or expiry state untouched for recovery.
        if node.is_fenced() || node.is_draining() {
            let _ = tx.rollback().await;
            return Err(StoreError::AlreadyOwned);
        }
        tx.commit().await?;
        neha_telemetry::metrics::install().cluster_lease_acquired();
        Ok(Self {
            inner: Arc::new(LeaseInner {
                control_pool,
                space_id,
                owner_pod_id,
                fencing_token,
                node,
                lost: AtomicBool::new(false),
                released: AtomicBool::new(false),
            }),
        })
    }

    /// Returns the Space this lease protects.
    #[must_use]
    pub fn space_id(&self) -> Id {
        self.inner.space_id
    }

    /// Returns the Pod that owns this lease.
    #[must_use]
    pub fn owner_pod_id(&self) -> Uuid {
        self.inner.owner_pod_id
    }

    /// Returns the epoch sent to the Supervisor.
    #[must_use]
    pub fn fencing_token(&self) -> u64 {
        u64::try_from(self.inner.fencing_token).unwrap_or(0)
    }

    /// Returns the Pod membership shared by every Space on this process.
    #[must_use]
    pub fn node(&self) -> &Arc<ClusterNode> {
        &self.inner.node
    }

    /// Fails closed after a missed Pod heartbeat or a lease takeover.
    pub fn assert_live(&self) -> Result<(), StoreError> {
        if self.inner.lost.load(Ordering::SeqCst)
            || self.inner.released.load(Ordering::SeqCst)
            || self.inner.node.is_fenced()
        {
            return Err(StoreError::AlreadyOwned);
        }
        Ok(())
    }

    /// Pins this owner for one write transaction.
    pub async fn assert_owner(&self, connection: &mut PgConnection) -> Result<(), StoreError> {
        self.assert_live()?;
        let space_uuid = *self.inner.space_id.as_uuid();
        set_space_config(connection, space_uuid).await?;
        let owned: Option<i32> = sqlx::query_scalar(
            "SELECT 1 FROM space_leases \
             WHERE space_id = $1 AND owner_pod_id = $2 AND fencing_token = $3 FOR SHARE",
        )
        .bind(space_uuid)
        .bind(self.inner.owner_pod_id)
        .bind(self.inner.fencing_token)
        .fetch_optional(connection)
        .await?;
        if owned.is_none() {
            self.inner.lost.store(true, Ordering::SeqCst);
            neha_telemetry::metrics::install().cluster_lease_fenced();
            return Err(StoreError::AlreadyOwned);
        }
        Ok(())
    }

    /// Releases this owner without deleting the monotonic lease row.
    pub async fn release(&self) -> Result<(), StoreError> {
        self.assert_live()?;
        release_row(
            &self.inner.control_pool,
            self.inner.space_id,
            self.inner.owner_pod_id,
            self.inner.fencing_token,
        )
        .await?;
        self.mark_released();
        Ok(())
    }

    /// Releases this owner inside the caller's transaction.
    ///
    /// The caller commits this release and its checkpoint in one transaction,
    /// so a crash leaves both or neither. It must call [`Self::mark_released`]
    /// only after that commit.
    pub async fn release_in_transaction(
        &self,
        transaction: &mut PgConnection,
    ) -> Result<(), StoreError> {
        self.assert_live()?;
        release_row_in(
            transaction,
            self.inner.space_id,
            self.inner.owner_pod_id,
            self.inner.fencing_token,
        )
        .await
    }

    /// Records that a transaction released this lease and committed.
    pub fn mark_released(&self) {
        self.inner.released.store(true, Ordering::SeqCst);
        neha_telemetry::metrics::install().cluster_lease_released();
    }

    /// Suppresses the Drop safety net when a test simulates process death.
    #[cfg(any(test, feature = "test-support"))]
    pub fn suppress_drop_release_for_test(&self) {
        self.inner.released.store(true, Ordering::SeqCst);
    }
}

/// Releases one lease row without requiring a live local watchdog.
async fn release_row(
    control_pool: &PgPool,
    space_id: Id,
    owner_pod_id: Uuid,
    fencing_token: i64,
) -> Result<(), StoreError> {
    let mut tx = ScopedPgTx::begin_control(control_pool, space_id).await?;
    release_row_scoped(tx.conn_mut(), space_id, owner_pod_id, fencing_token).await?;
    tx.commit().await?;
    Ok(())
}

/// Writes one lease release inside the caller's transaction.
async fn release_row_in(
    transaction: &mut PgConnection,
    space_id: Id,
    owner_pod_id: Uuid,
    fencing_token: i64,
) -> Result<(), StoreError> {
    set_space_config(transaction, *space_id.as_uuid()).await?;
    release_row_scoped(transaction, space_id, owner_pod_id, fencing_token).await
}

async fn release_row_scoped(
    transaction: &mut PgConnection,
    space_id: Id,
    owner_pod_id: Uuid,
    fencing_token: i64,
) -> Result<(), StoreError> {
    let space_uuid = *space_id.as_uuid();
    let held: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM space_leases \
         WHERE space_id = $1 AND owner_pod_id = $2 AND fencing_token = $3 FOR SHARE",
    )
    .bind(space_uuid)
    .bind(owner_pod_id)
    .bind(fencing_token)
    .fetch_optional(&mut *transaction)
    .await?;
    if held.is_none() {
        return Err(StoreError::AlreadyOwned);
    }
    sqlx::query(
        "UPDATE space_leases SET owner_id = NULL, owner_pod_id = NULL, \
         heartbeat_at = NULL, draining = true \
         WHERE space_id = $1 AND owner_pod_id = $2 AND fencing_token = $3",
    )
    .bind(space_uuid)
    .bind(owner_pod_id)
    .bind(fencing_token)
    .execute(&mut *transaction)
    .await?;
    Ok(())
}

impl Drop for LeaseInner {
    fn drop(&mut self) {
        if self.released.load(Ordering::SeqCst)
            || self.lost.load(Ordering::SeqCst)
            || self.node.is_fenced()
        {
            return;
        }
        let space_id = self.space_id;
        let owner_pod_id = self.owner_pod_id;
        let fencing_token = self.fencing_token;
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            eprintln!(
                "neha: best-effort lease release skipped without a Tokio runtime: \
                 space_id={space_id} owner_pod_id={owner_pod_id} fencing_token={fencing_token}; \
                 PostgreSQL expiry remains the fallback"
            );
            return;
        };
        let control_pool = self.control_pool.clone();
        runtime.spawn(async move {
            if let Err(error) =
                release_row(&control_pool, space_id, owner_pod_id, fencing_token).await
            {
                tracing::warn!(
                    target: "neha::cluster",
                    event = "cluster.lease_release_failed",
                    space_id = %space_id,
                    owner_pod_id = %owner_pod_id,
                    fencing_token,
                    error = %error,
                    "best-effort lease release failed; PostgreSQL expiry remains the fallback"
                );
            }
        });
    }
}

/// Moves a lease's owning Pod past its expiry for a deterministic test.
#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub async fn expire_lease_for_test(pool: &PgPool, space_id: Id) -> Result<(), sqlx::Error> {
    let mut tx = ScopedPgTx::begin_space_tx(pool, space_id).await?;
    sqlx::query(
        "UPDATE cluster_nodes SET last_heartbeat = now() - interval '16 seconds' \
         WHERE pod_id = (SELECT owner_pod_id FROM space_leases WHERE space_id = $1)",
    )
    .bind(*space_id.as_uuid())
    .execute(tx.conn_mut())
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Stops renewal while a test controls expiry.
#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub async fn stop_heartbeat_for_test(lease: &SpaceLease) {
    lease.inner.node.stop_heartbeat_for_test().await;
}

/// Runs the Pod heartbeat through its reserved-capacity path.
#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub async fn renew_for_test(lease: &SpaceLease) -> Result<bool, sqlx::Error> {
    lease
        .inner
        .node
        .renew()
        .await
        .map_err(|error| match error {
            StoreError::Database(error) => error,
            other => sqlx::Error::Protocol(other.to_string()),
        })?;
    Ok(true)
}

/// Reads the current fencing token for assertions.
#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub async fn fencing_token_for_test(
    pool: &PgPool,
    space_id: Id,
) -> Result<Option<i64>, sqlx::Error> {
    super::cluster::fencing_token_for_test(pool, space_id)
        .await
        .map(|token| i64::try_from(token).ok())
        .map_err(|error| match error {
            StoreError::Database(error) => error,
            other => sqlx::Error::Protocol(other.to_string()),
        })
}

/// Opens a fenced Space-scoped PostgreSQL write transaction.
///
/// Asserts local lease liveness, acquires the per-Space fairness permit,
/// verifies the lease row in `space_leases` `FOR SHARE`, and configures
/// `neha.space_id` once for the entire transaction when the lease belongs to
/// another Space.
pub async fn begin_fenced(
    pool: &PgPool,
    space_id: Id,
    lease: &SpaceLease,
) -> Result<ScopedPgTx, StoreError> {
    lease.assert_live()?;
    let permit = super::space_semaphore(space_id)
        .acquire_owned()
        .await
        .map_err(|_| StoreError::Database(sqlx::Error::PoolClosed))?;
    let mut tx = pool.begin().await?;
    lease.assert_owner(&mut tx).await?;
    let uuid = *space_id.as_uuid();
    if lease.space_id() != space_id {
        set_space_config(&mut tx, uuid).await?;
    }
    Ok(ScopedPgTx::from_parts(tx, uuid, Some(permit)))
}

/// Starts a fenced, Space-scoped PostgreSQL transaction.
pub async fn begin_space_fenced(
    pool: &PgPool,
    space_id: Id,
    lease: &SpaceLease,
) -> Result<DbTx, StoreError> {
    Ok(DbTx::ScopedPostgres(
        begin_fenced(pool, space_id, lease).await?,
    ))
}

impl neha_record::ownership::OwnershipGuard for SpaceLease {
    fn assert_live(&self) -> Result<(), neha_record::store_error::StoreError> {
        SpaceLease::assert_live(self).map_err(Into::into)
    }

    fn fencing_token(&self) -> u64 {
        SpaceLease::fencing_token(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    async fn lease_owner(pool: &PgPool, space_id: Id) -> Option<Uuid> {
        let mut tx = ScopedPgTx::begin_read(pool, space_id).await.unwrap();
        let owner: Option<Uuid> = sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT owner_pod_id FROM space_leases WHERE space_id = $1",
        )
        .bind(*space_id.as_uuid())
        .fetch_optional(tx.conn_mut())
        .await
        .unwrap()
        .flatten();
        tx.commit().await.unwrap();
        owner
    }

    #[tokio::test]
    async fn dropping_a_fenced_or_lost_lease_leaves_the_lease_row_owned() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL lease drop test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let control_pool = crate::postgres::control_pool_from(&pool).await.unwrap();
        let heartbeat = neha_sql::postgres::heartbeat_pool_from(&pool)
            .await
            .unwrap();
        let node =
            ClusterNode::start_without_override(heartbeat, "127.0.0.1:7337".to_owned(), "default")
                .await
                .unwrap();
        node.stop_heartbeat_for_test().await;

        let released_space = Id::new();
        let released = SpaceLease::acquire(control_pool.clone(), released_space, Arc::clone(&node))
            .await
            .unwrap();
        let lost_space = Id::new();
        let lost = SpaceLease::acquire(control_pool.clone(), lost_space, Arc::clone(&node))
            .await
            .unwrap();
        let fenced_space = Id::new();
        let fenced = SpaceLease::acquire(control_pool.clone(), fenced_space, Arc::clone(&node))
            .await
            .unwrap();

        // Positive control: dropping an ordinary lease still spawns the
        // best-effort release.
        drop(released);
        tokio::time::timeout(Duration::from_secs(2), async {
            while lease_owner(&pool, released_space).await.is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("a normal drop still releases the lease row");

        lost.inner.lost.store(true, Ordering::SeqCst);
        let tasks_before = tokio::runtime::Handle::current()
            .metrics()
            .num_alive_tasks();
        drop(lost);
        assert_eq!(
            tokio::runtime::Handle::current()
                .metrics()
                .num_alive_tasks(),
            tasks_before,
            "a lost lease must not spawn a release task"
        );
        assert_eq!(
            lease_owner(&pool, lost_space).await,
            Some(node.pod_id()),
            "a lost lease row still belongs to the original Pod"
        );

        node.expire_watchdog_for_test();
        assert!(node.is_fenced());
        let tasks_before = tokio::runtime::Handle::current()
            .metrics()
            .num_alive_tasks();
        drop(fenced);
        assert_eq!(
            tokio::runtime::Handle::current()
                .metrics()
                .num_alive_tasks(),
            tasks_before,
            "a fenced lease must not spawn a release task"
        );
        assert_eq!(
            lease_owner(&pool, fenced_space).await,
            Some(node.pod_id()),
            "a fenced lease row still belongs to the original Pod"
        );
        drop(node);
        drop(control_pool);
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn acquire_rolls_back_when_the_pod_fences_while_the_lease_is_in_flight() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL lease fencing test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let control_pool = crate::postgres::control_pool_from(&pool).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let heartbeat = neha_sql::postgres::heartbeat_pool_from(&pool)
            .await
            .unwrap();
        let node =
            ClusterNode::start_without_override(heartbeat, "127.0.0.1:7337".to_owned(), "default")
                .await
                .unwrap();
        node.stop_heartbeat_for_test().await;

        // Hold a conflicting lock so `acquire` passes its entry guard and blocks
        // inside the acquire statement, then fence the Pod before it can commit.
        let mut block = admin.begin().await.unwrap();
        sqlx::query("LOCK TABLE space_leases IN SHARE MODE")
            .execute(&mut *block)
            .await
            .unwrap();
        let space_id = Id::new();
        let acquire = {
            let control_pool = control_pool.clone();
            let node = Arc::clone(&node);
            tokio::spawn(async move { SpaceLease::acquire(control_pool, space_id, node).await })
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let blocked: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pg_locks l \
                     JOIN pg_class c ON c.oid = l.relation \
                     JOIN pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname = current_schema() AND c.relname = 'space_leases' \
                       AND NOT l.granted)",
                )
                .fetch_one(&admin)
                .await
                .unwrap();
                if blocked {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the acquire statement is blocked on the lease table lock");
        node.expire_watchdog_for_test();
        assert!(node.is_fenced());
        block.rollback().await.unwrap();

        let result = acquire.await.unwrap();
        assert!(
            matches!(result, Err(StoreError::AlreadyOwned)),
            "a Pod that fenced while acquiring must not keep the lease"
        );
        assert_eq!(
            lease_owner(&pool, space_id).await,
            None,
            "the rolled-back acquire leaves no lease row for the fenced Pod"
        );

        drop(node);
        drop(control_pool);
        admin.close().await;
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }
}
