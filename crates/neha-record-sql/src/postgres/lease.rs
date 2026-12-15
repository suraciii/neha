//! PostgreSQL single-writer lease over a Pod-level heartbeat.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha::id::Id;
use sqlx::postgres::{PgConnection, PgPool};
use uuid::Uuid;

use super::cluster::ClusterNode;
use crate::db::{ScopedPgTx, set_space_config};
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
    #[allow(dead_code)]
    #[must_use]
    pub fn space_id(&self) -> Id {
        self.inner.space_id
    }

    /// Returns the Pod that owns this lease.
    #[allow(dead_code)]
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
        if self.released.load(Ordering::SeqCst) {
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
pub fn stop_heartbeat_for_test(lease: &SpaceLease) {
    lease.inner.node.stop_heartbeat_for_test();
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
