//! Cluster membership, Pod liveness, and the Space wakeup index.
//!
//! PostgreSQL `now()` decides lease and heartbeat expiry. The monotonic clock
//! only decides when this Pod must self-fence after failed renewals.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::time::Timestamp;
use sqlx::Row;
use sqlx::postgres::{PgConnection, PgPool};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::db::{ScopedPgTx, set_space_config};
use crate::store::sql_error::SqlError as StoreError;

/// How often the single Pod membership row is renewed.
pub const HEARTBEAT: Duration = Duration::from_secs(3);
/// How long a Pod may go without a successful renewal before local self-fencing.
pub const WATCHDOG: Duration = Duration::from_secs(8);
/// How often the independent monotonic deadline task checks for self-fencing.
const WATCHDOG_TICK: Duration = Duration::from_millis(250);
/// How long one Pod renewal may wait for PostgreSQL before failing.
const RENEW_TIMEOUT: Duration = Duration::from_secs(2);
/// How long one Pod registration may wait for PostgreSQL before failing.
const REGISTER_TIMEOUT: Duration = Duration::from_secs(5);
/// The transaction-scoped advisory lock that elects one wakeup scanner.
pub use neha_sql::advisory_locks::WAKE_SCANNER_LOCK;

/// One running Pod's membership and heartbeat.
pub struct ClusterNode {
    pool: PgPool,
    pod_id: Uuid,
    pod_addr: String,
    compute_pool: String,
    last_send: std::sync::Mutex<tokio::time::Instant>,
    last_success: std::sync::Mutex<tokio::time::Instant>,
    fenced_signal: Notify,
    fenced: AtomicBool,
    draining: AtomicBool,
    heartbeat: std::sync::Mutex<Option<JoinHandle<()>>>,
    watchdog: std::sync::Mutex<Option<JoinHandle<()>>>,
    heartbeat_stop: tokio::sync::watch::Sender<bool>,
}

impl ClusterNode {
    /// Registers this Pod and starts its reserved-capacity heartbeat.
    pub async fn start(
        pool: PgPool,
        pod_addr: String,
        compute_pool: &str,
    ) -> Result<Arc<Self>, StoreError> {
        let pod_addr = Self::advertised_pod_addr(pod_addr)?;
        Self::start_with(pool, pod_addr, compute_pool, |node| {
            Box::pin(async move { node.renew().await })
        })
        .await
    }

    /// Registers an internal membership without reading `NEHA_POD_ADDR`.
    pub async fn start_without_override(
        pool: PgPool,
        pod_addr: String,
        compute_pool: &str,
    ) -> Result<Arc<Self>, StoreError> {
        Self::start_with(pool, pod_addr, compute_pool, |node| {
            Box::pin(async move { node.renew().await })
        })
        .await
    }

    async fn start_with<F>(
        pool: PgPool,
        pod_addr: String,
        compute_pool: &str,
        renewal: F,
    ) -> Result<Arc<Self>, StoreError>
    where
        F: Fn(Arc<Self>) -> BoxFuture<'static, Result<(), StoreError>> + Send + Sync + 'static,
    {
        if !neha::compute_pool::valid_compute_pool(compute_pool) {
            return Err(StoreError::Corrupt(format!(
                "invalid compute pool name {compute_pool:?}"
            )));
        }
        let compute_pool = compute_pool.to_owned();
        let pod_id = Uuid::new_v4();
        if crate::schema::build_schema_version() == crate::schema::SCHEMA_VERSION {
            tokio::time::timeout(
                REGISTER_TIMEOUT,
                sqlx::query(
                    "INSERT INTO cluster_nodes \
                     (pod_id, pod_addr, last_heartbeat, draining, app_version, compute_pool) \
                     VALUES ($1, $2, now(), false, $3, $4) \
                     ON CONFLICT(pod_id) DO UPDATE SET pod_addr = excluded.pod_addr, \
                     last_heartbeat = now(), draining = false, \
                     app_version = excluded.app_version, \
                     compute_pool = excluded.compute_pool",
                )
                .bind(pod_id)
                .bind(&pod_addr)
                .bind(crate::schema::schema_build_label())
                .bind(&compute_pool)
                .execute(&pool),
            )
            .await
            .map_err(|_| StoreError::Database(sqlx::Error::PoolTimedOut))??;
        } else {
            tokio::time::timeout(
                REGISTER_TIMEOUT,
                sqlx::query(
                    "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining) \
                     VALUES ($1, $2, now(), false) \
                     ON CONFLICT(pod_id) DO UPDATE SET pod_addr = excluded.pod_addr, \
                     last_heartbeat = now(), draining = false",
                )
                .bind(pod_id)
                .bind(&pod_addr)
                .execute(&pool),
            )
            .await
            .map_err(|_| StoreError::Database(sqlx::Error::PoolTimedOut))??;
        }
        // Start the watchdog window only after the row exists: a slow but
        // successful registration must not make the new identity born expired.
        let started_at = tokio::time::Instant::now();
        let node = Arc::new(Self {
            pool,
            pod_id,
            pod_addr,
            compute_pool,
            last_send: std::sync::Mutex::new(started_at),
            last_success: std::sync::Mutex::new(started_at),
            fenced_signal: Notify::new(),
            fenced: AtomicBool::new(false),
            draining: AtomicBool::new(false),
            heartbeat: std::sync::Mutex::new(None),
            watchdog: std::sync::Mutex::new(None),
            heartbeat_stop: tokio::sync::watch::channel(false).0,
        });
        Ok(Self::spawn_tasks(node, renewal))
    }

    /// Returns this Pod's advertised address, preferring the Operator override.
    fn advertised_pod_addr(fallback: String) -> Result<String, StoreError> {
        pod_addr_from_override(std::env::var_os("NEHA_POD_ADDR"), fallback)
    }

    fn spawn_tasks<F>(node: Arc<Self>, renewal: F) -> Arc<Self>
    where
        F: Fn(Arc<Self>) -> BoxFuture<'static, Result<(), StoreError>> + Send + Sync + 'static,
    {
        let heartbeat_node = Arc::downgrade(&node);
        let mut heartbeat_stop = node.heartbeat_stop.subscribe();
        let heartbeat = tokio::spawn(async move {
            let mut interval = tokio::time::interval(HEARTBEAT);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                if *heartbeat_stop.borrow() {
                    break;
                }
                tokio::select! {
                    biased;
                    _ = heartbeat_stop.wait_for(|stopped| *stopped) => break,
                    _ = interval.tick() => {}
                }
                let Some(node) = heartbeat_node.upgrade() else {
                    break;
                };
                if node.is_fenced() {
                    break;
                }
                if *heartbeat_stop.borrow() {
                    break;
                }
                *node.last_send.lock().expect("Pod heartbeat send clock") =
                    tokio::time::Instant::now();
                let fenced = node.fenced_signal.notified();
                tokio::pin!(fenced);
                tokio::select! {
                    biased;
                    _ = fenced => break,
                    result = renewal(Arc::clone(&node)) => {
                        if let Err(error) = result {
                            neha_telemetry::metrics::install().cluster_heartbeat_failed();
                            tracing::warn!(
                                target: "neha::cluster",
                                event = "cluster.heartbeat_failed",
                                error = %error,
                                "the Pod heartbeat did not renew"
                            );
                        }
                    }
                }
                if node.is_fenced() {
                    break;
                }
            }
        });
        *node.heartbeat.lock().expect("Pod heartbeat task") = Some(heartbeat);
        let watchdog_node = Arc::downgrade(&node);
        let watchdog = tokio::spawn(async move {
            let mut interval = tokio::time::interval(WATCHDOG_TICK);
            loop {
                interval.tick().await;
                let Some(node) = watchdog_node.upgrade() else {
                    break;
                };
                if node.check_watchdog() {
                    break;
                }
            }
        });
        *node.watchdog.lock().expect("Pod watchdog task") = Some(watchdog);
        node
    }

    /// Returns this Pod's stable identifier.
    #[must_use]
    pub fn pod_id(&self) -> Uuid {
        self.pod_id
    }

    /// Returns the advertised address this Pod registered with.
    #[must_use]
    pub fn pod_addr(&self) -> &str {
        &self.pod_addr
    }

    /// Returns the dedicated pool this Pod uses for membership heartbeats.
    #[must_use]
    pub fn heartbeat_pool(&self) -> PgPool {
        self.pool.clone()
    }

    /// Returns the compute pool this Pod serves.
    #[must_use]
    pub fn compute_pool(&self) -> &str {
        &self.compute_pool
    }

    /// Renews only the Pod row through its dedicated heartbeat pool.
    pub async fn renew(&self) -> Result<(), StoreError> {
        if self.is_fenced() {
            return Err(StoreError::AlreadyOwned);
        }
        let sent_at = tokio::time::Instant::now();
        *self.last_send.lock().expect("Pod heartbeat send clock") = sent_at;
        let renewed = tokio::time::timeout(
            RENEW_TIMEOUT,
            sqlx::query("UPDATE cluster_nodes SET last_heartbeat = now() WHERE pod_id = $1")
                .bind(self.pod_id)
                .execute(&self.pool),
        )
        .await
        .map_err(|_| StoreError::Database(sqlx::Error::PoolTimedOut))??;
        if renewed.rows_affected() != 1 {
            return Err(StoreError::AlreadyOwned);
        }
        let mut last_success = self.last_success.lock().expect("Pod heartbeat clock");
        *last_success = (*last_success).max(sent_at);
        Ok(())
    }

    /// Marks this Pod unavailable for new work before any Space is released.
    pub async fn drain(&self) -> Result<(), StoreError> {
        tokio::time::timeout(
            RENEW_TIMEOUT,
            sqlx::query("UPDATE cluster_nodes SET draining = true WHERE pod_id = $1")
                .bind(self.pod_id)
                .execute(&self.pool),
        )
        .await
        .map_err(|_| StoreError::Database(sqlx::Error::PoolTimedOut))??;
        self.draining.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Stops heartbeats and removes this Pod's row after every Space has unloaded.
    pub async fn leave(&self) -> Result<(), StoreError> {
        self.draining.store(true, Ordering::SeqCst);
        self.stop_tasks().await;
        tokio::time::timeout(
            RENEW_TIMEOUT,
            sqlx::query("DELETE FROM cluster_nodes WHERE pod_id = $1")
                .bind(self.pod_id)
                .execute(&self.pool),
        )
        .await
        .map_err(|_| StoreError::Database(sqlx::Error::PoolTimedOut))??;
        Ok(())
    }

    /// Returns whether this Pod stopped accepting new Spaces.
    #[must_use]
    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::SeqCst)
    }

    /// Returns whether the watchdog or a membership loss fenced this Pod.
    #[must_use]
    pub fn is_fenced(&self) -> bool {
        self.fenced.load(Ordering::SeqCst)
    }

    /// Self-fences after eight seconds without a successful renewal.
    pub fn check_watchdog(&self) -> bool {
        let now = tokio::time::Instant::now();
        let last_send = *self.last_send.lock().expect("Pod heartbeat send clock");
        let last_success = *self.last_success.lock().expect("Pod heartbeat clock");
        let since_last_send = now.duration_since(last_send);
        let since_last_success = now.duration_since(last_success);
        let expired = since_last_send >= WATCHDOG || since_last_success >= WATCHDOG;
        if expired && !self.fenced.swap(true, Ordering::SeqCst) {
            neha_telemetry::metrics::install().cluster_watchdog_fenced();
            tracing::error!(
                target: "neha::cluster",
                event = "cluster.watchdog_fenced",
                pod_id = %self.pod_id,
                since_last_send_ms =
                    u64::try_from(since_last_send.as_millis()).unwrap_or(u64::MAX),
                since_last_success_ms =
                    u64::try_from(since_last_success.as_millis()).unwrap_or(u64::MAX),
                "Pod self-fenced after heartbeat watchdog timeout"
            );
            self.fenced_signal.notify_one();
        }
        self.is_fenced()
    }

    /// Stops the heartbeat and watchdog tasks and waits for any in-flight
    /// renewal to finish on PostgreSQL before returning.
    async fn stop_tasks(&self) {
        self.heartbeat_stop.send_replace(true);
        let heartbeat = self.heartbeat.lock().expect("Pod heartbeat task").take();
        let watchdog = self.watchdog.lock().expect("Pod watchdog task").take();
        if let Some(watchdog) = &watchdog {
            watchdog.abort();
        }
        if let Some(heartbeat) = heartbeat {
            let _ = heartbeat.await;
        }
        if let Some(watchdog) = watchdog {
            let _ = watchdog.await;
        }
    }

    /// Stops the heartbeat and watchdog tasks and waits for any in-flight
    /// renewal to finish on PostgreSQL before returning, so no late renewal
    /// can race an expiry a test controls directly.
    #[cfg(any(test, feature = "test-support"))]
    #[allow(dead_code)]
    pub async fn stop_heartbeat_for_test(&self) {
        self.stop_tasks().await;
    }

    /// Makes the watchdog's monotonic deadline reachable without sleeping.
    #[cfg(any(test, feature = "test-support"))]
    #[allow(dead_code)]
    pub fn expire_watchdog_for_test(&self) {
        let past = tokio::time::Instant::now() - WATCHDOG;
        *self.last_send.lock().expect("Pod heartbeat send clock") = past;
        *self.last_success.lock().expect("Pod heartbeat clock") = past;
        self.check_watchdog();
    }
}

/// Resolves the advertised Pod address without trusting an unspecified bind.
fn pod_addr_from_override(
    configured: Option<std::ffi::OsString>,
    fallback: String,
) -> Result<String, StoreError> {
    let Some(configured) = configured else {
        return Ok(fallback);
    };
    let configured = configured
        .into_string()
        .map_err(|_| StoreError::Corrupt("NEHA_POD_ADDR is not UTF-8".to_owned()))?;
    let addr = configured
        .parse::<SocketAddr>()
        .map_err(|_| StoreError::Corrupt("NEHA_POD_ADDR must be an IP:port address".to_owned()))?;
    if neha::cluster::is_unspecified_ip(addr.ip()) || addr.port() == 0 {
        return Err(StoreError::Corrupt(
            "NEHA_POD_ADDR must name a reachable, non-unspecified IP:port address".to_owned(),
        ));
    }
    Ok(addr.to_string())
}

impl Drop for ClusterNode {
    fn drop(&mut self) {
        if let Some(heartbeat) = self.heartbeat.lock().expect("Pod heartbeat task").take() {
            heartbeat.abort();
        }
        if let Some(watchdog) = self.watchdog.lock().expect("Pod watchdog task").take() {
            watchdog.abort();
        }
    }
}

/// Writes the earliest Automation or Request expiry for one Space.
///
/// The transaction must already be Space-scoped: [`ScopedPgTx`] sets
/// `neha.space_id` once at begin, so this write reuses that transaction-local
/// configuration instead of issuing another `set_config` round trip.
pub async fn write_next_wakeup(
    transaction: &mut ScopedPgTx,
    next_due_at: Option<Timestamp>,
) -> Result<(), StoreError> {
    let space_uuid = *transaction.space_id().as_uuid();
    match next_due_at {
        Some(at) => {
            sqlx::query(
                "INSERT INTO space_next_wakeups (space_id, next_due_at) VALUES ($1, $2) \
                 ON CONFLICT(space_id) DO UPDATE SET next_due_at = excluded.next_due_at",
            )
            .bind(space_uuid)
            .bind(at.as_microseconds())
            .execute(transaction.conn_mut())
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM space_next_wakeups WHERE space_id = $1")
                .bind(space_uuid)
                .execute(transaction.conn_mut())
                .await?;
        }
    }
    Ok(())
}

/// Returns one Space's persisted wakeup deadline.
#[cfg(any(test, feature = "test-support"))]
pub async fn next_wakeup(pool: &PgPool, space_id: Id) -> Result<Option<Timestamp>, StoreError> {
    let mut tx = ScopedPgTx::begin_read(pool, space_id).await?;
    let due: Option<i64> =
        sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
            .bind(*space_id.as_uuid())
            .fetch_optional(tx.conn_mut())
            .await?;
    tx.commit().await?;
    Ok(due.and_then(Timestamp::from_microseconds))
}

/// Atomically invalidates every old owner and returns the new Supervisor epoch.
pub async fn bump_fencing_token(pool: &PgPool, space_id: Id) -> Result<u64, StoreError> {
    let mut transaction = pool.begin().await?;
    let token = bump_fencing_token_in(&mut transaction, space_id).await?;
    transaction.commit().await?;
    Ok(token)
}

/// Bumps the fencing epoch and durably records its Worker cleanup intent.
pub async fn bump_fencing_token_with_worker_cleanup(
    pool: &PgPool,
    space_id: Id,
    keep_data: bool,
) -> Result<u64, StoreError> {
    let mut transaction = pool.begin().await?;
    let token = bump_fencing_token_in(&mut transaction, space_id).await?;
    record_worker_cleanup_in(&mut transaction, space_id, token, keep_data).await?;
    transaction.commit().await?;
    Ok(token)
}

/// Performs the lease bump inside a caller-owned transaction.
pub async fn bump_fencing_token_in(
    transaction: &mut PgConnection,
    space_id: Id,
) -> Result<u64, StoreError> {
    let space_uuid = *space_id.as_uuid();
    set_space_config(transaction, space_uuid).await?;
    let token: i64 = sqlx::query_scalar(
        "INSERT INTO space_leases (space_id, fencing_token, draining) VALUES ($1, 1, true) \
         ON CONFLICT(space_id) DO UPDATE SET owner_id = NULL, owner_pod_id = NULL, \
         draining = true, heartbeat_at = NULL, \
         fencing_token = space_leases.fencing_token + 1 \
         RETURNING fencing_token",
    )
    .bind(space_uuid)
    .fetch_one(transaction)
    .await?;
    Ok(u64::try_from(token).unwrap_or(0))
}

/// Records the Worker cleanup that must follow one fencing epoch.
pub async fn record_worker_cleanup_in(
    transaction: &mut PgConnection,
    space_id: Id,
    epoch: u64,
    keep_data: bool,
) -> Result<(), StoreError> {
    let space_uuid = *space_id.as_uuid();
    set_space_config(transaction, space_uuid).await?;
    sqlx::query(
        "INSERT INTO space_worker_cleanups (space_id, epoch, keep_data, created_at) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT(space_id) DO UPDATE SET epoch = excluded.epoch, \
         keep_data = excluded.keep_data, created_at = excluded.created_at",
    )
    .bind(space_uuid)
    .bind(i64::try_from(epoch).unwrap_or(i64::MAX))
    .bind(keep_data)
    .bind(Timestamp::now().as_microseconds())
    .execute(transaction)
    .await?;
    Ok(())
}

/// Deletes one temporary Cluster node row with no remaining lease owners.
///
/// Cold provisioning removes the non-routable node it registered once the
/// temporary lease has drained.
pub async fn delete_cluster_node(pool: &PgPool, pod_id: Uuid) -> Result<(), StoreError> {
    sqlx::query("DELETE FROM cluster_nodes WHERE pod_id=$1")
        .bind(pod_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Confirms a Worker cleanup only for the epoch that produced it.
pub async fn clear_worker_cleanup(
    pool: &PgPool,
    space_id: Id,
    epoch: u64,
) -> Result<(), StoreError> {
    let mut tx = ScopedPgTx::begin_space_tx(pool, space_id).await?;
    sqlx::query("DELETE FROM space_worker_cleanups WHERE space_id = $1 AND epoch = $2")
        .bind(*space_id.as_uuid())
        .bind(i64::try_from(epoch).unwrap_or(i64::MAX))
        .execute(tx.conn_mut())
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Returns the current Worker cleanup intent, discarding a superseded epoch.
pub async fn pending_worker_cleanup(
    pool: &PgPool,
    space_id: Id,
) -> Result<Option<(u64, bool)>, StoreError> {
    let mut tx = ScopedPgTx::begin_read(pool, space_id).await?;
    let row = sqlx::query(
        "SELECT wc.epoch, wc.keep_data, sl.fencing_token AS current_epoch \
         FROM space_worker_cleanups wc \
         JOIN space_leases sl ON sl.space_id = wc.space_id \
         WHERE wc.space_id = $1 AND sl.space_id = $1",
    )
    .bind(*space_id.as_uuid())
    .fetch_optional(tx.conn_mut())
    .await?;
    tx.commit().await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let epoch: i64 = row.try_get("epoch")?;
    let current: i64 = row.try_get("current_epoch")?;
    let keep_data: bool = row.try_get("keep_data")?;
    if epoch != current {
        clear_worker_cleanup(pool, space_id, u64::try_from(epoch).unwrap_or(0)).await?;
        return Ok(None);
    }
    Ok(Some((u64::try_from(epoch).unwrap_or(0), keep_data)))
}

/// Takes the cross-process wake-scanner lock for one maintenance transaction.
///
/// The default pool keeps the historical key so an N-1 scanner and this build
/// stay mutually exclusive on `"default"`. Every other pool appends its name to
/// the schema key so pools scan independently.
pub async fn try_wake_scanner_lock(
    pool: &PgPool,
    compute_pool: &str,
) -> Result<Option<sqlx::Transaction<'static, sqlx::Postgres>>, StoreError> {
    if !neha::compute_pool::valid_compute_pool(compute_pool) {
        return Err(StoreError::Corrupt(format!(
            "invalid compute pool name {compute_pool:?}"
        )));
    }
    let mut transaction = pool.begin().await?;
    let elected: bool = if compute_pool == neha::compute_pool::DEFAULT_COMPUTE_POOL {
        sqlx::query_scalar(
            "SELECT pg_try_advisory_xact_lock($1, hashtext(COALESCE(current_schema(), '')))",
        )
        .bind(WAKE_SCANNER_LOCK)
        .fetch_one(&mut *transaction)
        .await?
    } else {
        sqlx::query_scalar(
            "SELECT pg_try_advisory_xact_lock($1, \
             hashtext(COALESCE(current_schema(), '') || ':' || $2))",
        )
        .bind(WAKE_SCANNER_LOCK)
        .bind(compute_pool)
        .fetch_one(&mut *transaction)
        .await?
    };
    Ok(elected.then_some(transaction))
}

/// Reads due Space identifiers without a live Owner inside an already elected
/// scanner transaction.
pub async fn due_wakeups_in(
    transaction: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    candidates: &[Id],
) -> Result<Vec<Id>, StoreError> {
    let sql = format!(
        "SELECT w.next_due_at FROM space_next_wakeups w \
         WHERE w.space_id = $1 \
           AND w.next_due_at <= (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT \
           AND NOT EXISTS ( \
               SELECT 1 FROM space_leases l \
               JOIN cluster_nodes n ON n.pod_id = l.owner_pod_id \
               WHERE l.space_id = $1 \
                 AND n.last_heartbeat >= now() - interval '{} seconds' \
           )",
        neha::cluster::CLUSTER_LEASE_TTL_SECS,
    );
    let mut due = Vec::new();
    for space_id in candidates {
        let space_uuid = *space_id.as_uuid();
        set_space_config(transaction, space_uuid).await?;
        let next: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(space_uuid)
            .fetch_optional(&mut **transaction)
            .await?;
        if next.is_some() {
            due.push(*space_id);
        }
    }
    Ok(due)
}

/// Reads a lease for failure-injection assertions.
#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub async fn lease_for_test(
    pool: &PgPool,
    space_id: Id,
) -> Result<Option<(Option<Uuid>, i64, bool)>, StoreError> {
    let mut tx = ScopedPgTx::begin_read(pool, space_id).await?;
    let row = sqlx::query(
        "SELECT owner_pod_id, fencing_token, draining FROM space_leases WHERE space_id = $1",
    )
    .bind(*space_id.as_uuid())
    .fetch_optional(tx.conn_mut())
    .await?;
    tx.commit().await?;
    row.map(|row| -> Result<_, sqlx::Error> {
        Ok((
            row.try_get("owner_pod_id")?,
            row.try_get("fencing_token")?,
            row.try_get("draining")?,
        ))
    })
    .transpose()
    .map_err(StoreError::Database)
}

/// Expires a Pod through PostgreSQL's clock for deterministic takeover tests.
#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub async fn expire_pod_for_test(pool: &PgPool, pod_id: Uuid) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE cluster_nodes SET last_heartbeat = now() - interval '16 seconds' WHERE pod_id = $1",
    )
    .bind(pod_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Takes the current fencing token without changing it.
#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub async fn fencing_token_for_test(pool: &PgPool, space_id: Id) -> Result<u64, StoreError> {
    let mut tx = ScopedPgTx::begin_read(pool, space_id).await?;
    let token: i64 =
        sqlx::query_scalar("SELECT fencing_token FROM space_leases WHERE space_id = $1")
            .bind(*space_id.as_uuid())
            .fetch_one(tx.conn_mut())
            .await?;
    tx.commit().await?;
    Ok(u64::try_from(token).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    async fn wait_for_blocked_renewal(admin: &PgPool, admin_pid: i32) {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let blocked: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pg_stat_activity \
                     WHERE wait_event_type = 'Lock' \
                       AND $1 = ANY(pg_blocking_pids(pid)) \
                       AND query LIKE 'UPDATE cluster_nodes SET last_heartbeat%')",
                )
                .bind(admin_pid)
                .fetch_one(admin)
                .await
                .unwrap();
                if blocked {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the renewal reaches the locked Pod row");
    }

    /// A fresh compute pool name isolates advisory-lock assertions when tests
    /// share one schema.
    fn unique_compute_pool() -> String {
        let suffix = Uuid::new_v4().simple().to_string();
        format!("pool-{}", &suffix[..8])
    }

    #[test]
    fn the_advertised_pod_address_overrides_the_listener_address() {
        assert_eq!(
            pod_addr_from_override(Some("10.42.0.8:7337".into()), "0.0.0.0:7337".into()).unwrap(),
            "10.42.0.8:7337"
        );
        assert_eq!(
            pod_addr_from_override(None, "127.0.0.1:7337".into()).unwrap(),
            "127.0.0.1:7337"
        );
        for value in [
            "0.0.0.0:7337",
            "[::]:7337",
            "[::ffff:0.0.0.0]:7337",
            "10.42.0.8:0",
            "pod.internal",
        ] {
            assert!(pod_addr_from_override(Some(value.into()), "127.0.0.1:7337".into()).is_err());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_independent_watchdog_fences_at_eight_seconds_during_a_hung_renewal() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://unused")
            .unwrap();
        let now = tokio::time::Instant::now();
        let node = Arc::new(ClusterNode {
            pool,
            pod_id: Uuid::new_v4(),
            pod_addr: "127.0.0.1:7337".to_owned(),
            compute_pool: "default".to_owned(),
            last_send: std::sync::Mutex::new(now),
            last_success: std::sync::Mutex::new(now),
            fenced_signal: Notify::new(),
            fenced: AtomicBool::new(false),
            draining: AtomicBool::new(false),
            heartbeat: std::sync::Mutex::new(None),
            watchdog: std::sync::Mutex::new(None),
            heartbeat_stop: tokio::sync::watch::channel(false).0,
        });
        let started = Arc::new(AtomicBool::new(false));
        let renewal_started = Arc::clone(&started);
        let node = ClusterNode::spawn_tasks(node, move |_| {
            renewal_started.store(true, Ordering::SeqCst);
            Box::pin(async { std::future::pending::<Result<(), StoreError>>().await })
        });
        for _ in 0..100 {
            if started.load(Ordering::SeqCst) {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(started.load(Ordering::SeqCst), "the renewal future started");
        assert!(!node.is_fenced());
        tokio::time::advance(WATCHDOG - Duration::from_millis(1)).await;
        assert!(!node.is_fenced());
        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(
            node.is_fenced(),
            "the watchdog fires at the eight-second boundary"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn stop_heartbeat_for_test_waits_for_an_in_flight_renewal_instead_of_aborting_it() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://unused")
            .unwrap();
        let now = tokio::time::Instant::now();
        let node = Arc::new(ClusterNode {
            pool,
            pod_id: Uuid::new_v4(),
            pod_addr: "127.0.0.1:7337".to_owned(),
            compute_pool: "default".to_owned(),
            last_send: std::sync::Mutex::new(now),
            last_success: std::sync::Mutex::new(now),
            fenced_signal: Notify::new(),
            fenced: AtomicBool::new(false),
            draining: AtomicBool::new(false),
            heartbeat: std::sync::Mutex::new(None),
            watchdog: std::sync::Mutex::new(None),
            heartbeat_stop: tokio::sync::watch::channel(false).0,
        });
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let finished = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));
        let node = ClusterNode::spawn_tasks(node, {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            let finished = Arc::clone(&finished);
            let calls = Arc::clone(&calls);
            move |_| {
                let started = Arc::clone(&started);
                let release = Arc::clone(&release);
                let finished = Arc::clone(&finished);
                let calls = Arc::clone(&calls);
                Box::pin(async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    started.notify_one();
                    release.notified().await;
                    finished.store(true, Ordering::SeqCst);
                    Ok(())
                })
            }
        });

        started.notified().await;
        let stopping = tokio::spawn({
            let node = Arc::clone(&node);
            async move {
                node.stop_heartbeat_for_test().await;
            }
        });
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(
            !stopping.is_finished(),
            "stop_heartbeat_for_test must wait for an in-flight renewal instead of aborting it"
        );
        release.notify_one();
        stopping.await.unwrap();
        assert!(
            finished.load(Ordering::SeqCst),
            "the in-flight renewal completed before stop_heartbeat_for_test returned"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_slow_renewal_ack_cannot_move_the_watchdog_deadline() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL slow-ack test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        // The barrier below is scoped to this transaction with pg_blocking_pids
        // (so another test's blocked heartbeat cannot satisfy it), and the test
        // keeps an isolated schema with an explicit drop.
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let compute_pool = unique_compute_pool();
        let node = ClusterNode::start((*pool).clone(), "127.0.0.1:7337".to_owned(), &compute_pool)
            .await
            .unwrap();
        node.stop_heartbeat_for_test().await;
        let mut lock = admin.begin().await.unwrap();
        let admin_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *lock)
            .await
            .unwrap();
        sqlx::query("SELECT pod_id FROM cluster_nodes WHERE pod_id = $1 FOR UPDATE")
            .bind(node.pod_id())
            .execute(&mut *lock)
            .await
            .unwrap();
        let renewing = tokio::spawn({
            let node = Arc::clone(&node);
            async move { node.renew().await }
        });
        wait_for_blocked_renewal(&admin, admin_pid).await;
        let sent_at = *node.last_send.lock().expect("Pod heartbeat send clock");

        // The acknowledgement arrives after one second, inside the two-second
        // renewal bound.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::time::resume();
        lock.commit().await.unwrap();
        renewing.await.unwrap().unwrap();
        assert_eq!(
            *node.last_success.lock().expect("Pod heartbeat clock"),
            sent_at,
            "a slow acknowledgement credits the send instant, not the ack instant"
        );

        // A fresh send (the next heartbeat tick) must not move the deadline
        // either: the success clock stays anchored to the earlier send.
        tokio::time::pause();
        let now = tokio::time::Instant::now();
        *node.last_send.lock().expect("Pod heartbeat send clock") = now;
        let deadline = sent_at + WATCHDOG;
        let remaining = deadline.saturating_duration_since(now);
        assert!(
            remaining > Duration::from_millis(1),
            "the acknowledgement completed before the watchdog deadline"
        );
        tokio::time::advance(remaining - Duration::from_millis(1)).await;
        assert!(
            !node.check_watchdog(),
            "the slow-ack watchdog deadline has not expired yet"
        );
        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(
            node.check_watchdog(),
            "a slow acknowledgement cannot move the send-time watchdog deadline"
        );
        tokio::time::resume();
        admin.close().await;
        drop(node);
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_renewal_times_out_at_two_seconds_instead_of_waiting_for_the_watchdog() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL renewal timeout test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let node = ClusterNode::start((*pool).clone(), "127.0.0.1:7337".to_owned(), "default")
            .await
            .unwrap();
        node.stop_heartbeat_for_test().await;
        let mut lock = admin.begin().await.unwrap();
        let admin_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *lock)
            .await
            .unwrap();
        sqlx::query("SELECT pod_id FROM cluster_nodes WHERE pod_id = $1 FOR UPDATE")
            .bind(node.pod_id())
            .execute(&mut *lock)
            .await
            .unwrap();
        let renewing = tokio::spawn({
            let node = Arc::clone(&node);
            async move { node.renew().await }
        });
        wait_for_blocked_renewal(&admin, admin_pid).await;
        let sent_at = *node.last_send.lock().expect("Pod heartbeat send clock");

        tokio::time::pause();
        let now = tokio::time::Instant::now();
        let deadline = sent_at + RENEW_TIMEOUT;
        assert!(
            now < deadline,
            "the renewal is still waiting for its timeout"
        );
        let remaining = deadline.duration_since(now);
        if remaining > Duration::from_millis(1) {
            tokio::time::advance(remaining - Duration::from_millis(1)).await;
        }
        assert!(
            !renewing.is_finished(),
            "a renewal waits for its whole two-second timeout"
        );
        tokio::time::advance(Duration::from_millis(1)).await;
        let error = renewing.await.unwrap().unwrap_err();
        assert!(
            matches!(error, StoreError::Database(sqlx::Error::PoolTimedOut)),
            "a hung renewal fails at its own bound: {error:?}"
        );
        assert!(
            !node.check_watchdog(),
            "the renewal timeout fires well before the eight-second watchdog"
        );
        tokio::time::resume();

        // Releasing the peer lock lets the next heartbeat renew normally, so a
        // timed-out statement does not leave the pool or peer locked up.
        lock.rollback().await.unwrap();
        node.renew().await.unwrap();
        admin.close().await;
        drop(node);
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_fenced_node_returns_immediately_and_sends_no_update() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL fenced renewal test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let node = ClusterNode::start((*pool).clone(), "127.0.0.1:7337".to_owned(), "default")
            .await
            .unwrap();
        node.stop_heartbeat_for_test().await;
        let before: (String, String) = sqlx::query_as(
            "SELECT last_heartbeat::text, xmin::text FROM cluster_nodes WHERE pod_id = $1",
        )
        .bind(node.pod_id())
        .fetch_one(&*pool)
        .await
        .unwrap();
        let mut lock = admin.begin().await.unwrap();
        sqlx::query("SELECT pod_id FROM cluster_nodes WHERE pod_id = $1 FOR UPDATE")
            .bind(node.pod_id())
            .execute(&mut *lock)
            .await
            .unwrap();

        node.expire_watchdog_for_test();
        assert!(node.is_fenced());
        let result = tokio::time::timeout(Duration::from_millis(100), node.renew())
            .await
            .expect("a fenced node must not wait on PostgreSQL")
            .unwrap_err();
        assert!(
            matches!(result, StoreError::AlreadyOwned),
            "a fenced renewal is refused as AlreadyOwned: {result:?}"
        );
        lock.rollback().await.unwrap();
        let after: (String, String) = sqlx::query_as(
            "SELECT last_heartbeat::text, xmin::text FROM cluster_nodes WHERE pod_id = $1",
        )
        .bind(node.pod_id())
        .fetch_one(&*pool)
        .await
        .unwrap();
        assert_eq!(
            after, before,
            "a fenced node must not UPDATE its membership row"
        );
        admin.close().await;
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_the_last_node_handle_stops_and_exits_the_background_tasks() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://unused")
            .unwrap();
        // Keep the pool's own maintenance task alive across the node drop so
        // the task count isolates only this node's background tasks.
        let _pool_keep = pool.clone();
        let now = tokio::time::Instant::now();
        let node = Arc::new(ClusterNode {
            pool,
            pod_id: Uuid::new_v4(),
            pod_addr: "127.0.0.1:7337".to_owned(),
            compute_pool: "default".to_owned(),
            last_send: std::sync::Mutex::new(now),
            last_success: std::sync::Mutex::new(now),
            fenced_signal: Notify::new(),
            fenced: AtomicBool::new(false),
            draining: AtomicBool::new(false),
            heartbeat: std::sync::Mutex::new(None),
            watchdog: std::sync::Mutex::new(None),
            heartbeat_stop: tokio::sync::watch::channel(false).0,
        });
        let tasks_before = tokio::runtime::Handle::current()
            .metrics()
            .num_alive_tasks();
        let renewals = Arc::new(AtomicUsize::new(0));
        let renewal_count = Arc::clone(&renewals);
        let node = ClusterNode::spawn_tasks(node, move |_| {
            renewal_count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        });
        let weak = Arc::downgrade(&node);

        tokio::task::yield_now().await;
        assert_eq!(
            renewals.load(Ordering::SeqCst),
            1,
            "the heartbeat ticks immediately"
        );
        tokio::time::advance(HEARTBEAT).await;
        tokio::task::yield_now().await;
        assert_eq!(
            renewals.load(Ordering::SeqCst),
            2,
            "the heartbeat renews every interval"
        );

        drop(node);
        assert!(
            weak.upgrade().is_none(),
            "no background task keeps a strong reference to the node"
        );
        tokio::time::advance(HEARTBEAT * 3).await;
        tokio::task::yield_now().await;
        assert_eq!(
            renewals.load(Ordering::SeqCst),
            2,
            "a dropped node stops renewing"
        );
        for _ in 0..10 {
            if tokio::runtime::Handle::current()
                .metrics()
                .num_alive_tasks()
                == tasks_before
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(
            tokio::runtime::Handle::current()
                .metrics()
                .num_alive_tasks(),
            tasks_before,
            "the heartbeat and watchdog tasks exited"
        );
    }

    #[tokio::test]
    async fn a_saturated_control_pool_does_not_starve_the_heartbeat_pool() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL heartbeat pool isolation test: \
                 NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let control = crate::postgres::control_pool_from(&pool).await.unwrap();
        let mut held = Vec::new();
        for _ in 0..neha_sql::postgres::CONTROL_POOL_MAX_CONNECTIONS {
            held.push(control.acquire().await.unwrap());
        }
        assert!(
            control.try_acquire().is_none(),
            "the control pool is saturated"
        );
        let heartbeat = neha_sql::postgres::heartbeat_pool_from(&pool)
            .await
            .unwrap();
        let node =
            ClusterNode::start_without_override(heartbeat, "127.0.0.1:7337".to_owned(), "default")
                .await
                .unwrap();
        node.stop_heartbeat_for_test().await;
        node.renew().await.unwrap();
        let renewed: bool = sqlx::query_scalar(
            "SELECT last_heartbeat >= now() - interval '1 second' \
             FROM cluster_nodes WHERE pod_id = $1",
        )
        .bind(node.pod_id())
        .fetch_one(&*pool)
        .await
        .unwrap();
        assert!(
            renewed,
            "the Pod heartbeat renews through its dedicated pool while control is saturated"
        );
        drop(held);
        drop(node);
        drop(control);
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn due_wakeups_in_skips_live_owned_spaces_and_returns_unowned_or_expired_ones() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL due_wakeups_in test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let unowned_space = Id::new();
        let owned_space = Id::new();
        let expired_space = Id::new();
        let past = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let scanner_pool = unique_compute_pool();

        let live_node = ClusterNode::start(
            (*pool).clone(),
            "127.0.0.1:7337".to_owned(),
            &unique_compute_pool(),
        )
        .await
        .unwrap();
        let owned_lease = crate::postgres::lease::SpaceLease::acquire(
            (*pool).clone(),
            owned_space,
            Arc::clone(&live_node),
        )
        .await
        .unwrap();

        let dead_node = ClusterNode::start(
            (*pool).clone(),
            "127.0.0.1:7338".to_owned(),
            &unique_compute_pool(),
        )
        .await
        .unwrap();
        let _expired_lease = crate::postgres::lease::SpaceLease::acquire(
            (*pool).clone(),
            expired_space,
            Arc::clone(&dead_node),
        )
        .await
        .unwrap();
        dead_node.stop_heartbeat_for_test().await;
        expire_pod_for_test(&pool, dead_node.pod_id())
            .await
            .unwrap();

        for space in [unowned_space, owned_space, expired_space] {
            let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
            write_next_wakeup(&mut tx, Some(past)).await.unwrap();
            tx.commit().await.unwrap();
        }

        let mut scanner = try_wake_scanner_lock(&pool, &scanner_pool)
            .await
            .unwrap()
            .unwrap();
        let due = due_wakeups_in(&mut scanner, &[unowned_space, owned_space, expired_space])
            .await
            .unwrap();
        scanner.commit().await.unwrap();
        assert_eq!(
            due,
            vec![unowned_space, expired_space],
            "a live-owned Space must not be spammed while unowned and expired Spaces stay due"
        );

        // Once the live owner releases its lease, the due wakeup becomes visible.
        owned_lease.release().await.unwrap();
        let mut scanner = try_wake_scanner_lock(&pool, &scanner_pool)
            .await
            .unwrap()
            .unwrap();
        let due_after_release = due_wakeups_in(&mut scanner, &[owned_space]).await.unwrap();
        scanner.commit().await.unwrap();
        assert_eq!(due_after_release, vec![owned_space]);
    }

    #[tokio::test]
    async fn a_current_schema_node_registers_its_compute_pool() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL compute pool test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let compute_pool = unique_compute_pool();
        let node = ClusterNode::start((*pool).clone(), "127.0.0.1:7337".to_owned(), &compute_pool)
            .await
            .unwrap();
        node.stop_heartbeat_for_test().await;
        let row: (String, Option<String>) =
            sqlx::query_as("SELECT compute_pool, app_version FROM cluster_nodes WHERE pod_id = $1")
                .bind(node.pod_id())
                .fetch_one(&*pool)
                .await
                .unwrap();
        assert_eq!(row.0, compute_pool);
        assert_eq!(
            row.1.as_deref(),
            Some(crate::schema::schema_build_label().as_str()),
            "a current build registers its app version"
        );
        assert_eq!(node.compute_pool(), compute_pool.as_str());
        assert!(
            ClusterNode::start((*pool).clone(), "127.0.0.1:7337".to_owned(), "Pool_A")
                .await
                .is_err(),
            "a malformed compute pool name is refused"
        );
    }

    #[tokio::test]
    async fn an_n_minus_one_build_node_omits_the_compute_pool() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL N-1 computer pool test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        #[cfg(not(feature = "test-support"))]
        {
            let _ = url;
            return;
        }
        #[cfg(feature = "test-support")]
        {
            let output =
                std::process::Command::new(std::env::current_exe().expect("the test binary"))
                    .args([
                        "postgres::cluster::tests::cluster_node_n_minus_one_probe_child",
                        "--exact",
                        "--nocapture",
                    ])
                    .env("NEHA_TEST_DATABASE_URL", &url)
                    .env(
                        "NEHA_TEST_SCHEMA_BUILD_VERSION",
                        (crate::schema::SCHEMA_VERSION - 1).to_string(),
                    )
                    .env("NEHA_TEST_CLUSTER_N_MINUS_ONE_CHILD", "1")
                    .output()
                    .unwrap();
            assert!(
                output.status.success(),
                "N-1 Cluster node probe failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[tokio::test]
    async fn cluster_node_n_minus_one_probe_child() {
        if std::env::var_os("NEHA_TEST_CLUSTER_N_MINUS_ONE_CHILD").is_none() {
            return;
        }
        let url = std::env::var("NEHA_TEST_DATABASE_URL").expect("the probe database URL");
        let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let compute_pool = unique_compute_pool();
        let node = ClusterNode::start((*pool).clone(), "127.0.0.1:7337".to_owned(), &compute_pool)
            .await
            .unwrap();
        node.stop_heartbeat_for_test().await;
        let row: (String, Option<String>) =
            sqlx::query_as("SELECT compute_pool, app_version FROM cluster_nodes WHERE pod_id = $1")
                .bind(node.pod_id())
                .fetch_one(&*pool)
                .await
                .unwrap();
        assert_eq!(
            row.0, "default",
            "an N-1 insert leaves the compute pool at the column default"
        );
        assert_eq!(row.1, None, "an N-1 insert omits app_version");
        assert_eq!(node.compute_pool(), compute_pool.as_str());
    }

    #[tokio::test]
    async fn wake_scanner_lock_keeps_the_default_key_and_isolates_other_pools() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL wake scanner lock test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let pool_a = unique_compute_pool();
        let pool_b = unique_compute_pool();

        // An N-1 scanner holds the historical default key.
        let mut legacy = pool.begin().await.unwrap();
        let held: bool = sqlx::query_scalar(
            "SELECT pg_try_advisory_xact_lock($1, hashtext(COALESCE(current_schema(), '')))",
        )
        .bind(WAKE_SCANNER_LOCK)
        .fetch_one(&mut *legacy)
        .await
        .unwrap();
        assert!(held);
        assert!(
            try_wake_scanner_lock(&pool, "default")
                .await
                .unwrap()
                .is_none(),
            "the default pool shares the legacy scanner lock key"
        );
        let pool_a_lock = try_wake_scanner_lock(&pool, &pool_a)
            .await
            .unwrap()
            .expect("a non-default pool uses its own lock key");
        assert!(
            try_wake_scanner_lock(&pool, &pool_a)
                .await
                .unwrap()
                .is_none(),
            "one pool has one scanner at a time"
        );
        let pool_b_lock = try_wake_scanner_lock(&pool, &pool_b)
            .await
            .unwrap()
            .expect("different pools scan independently");
        legacy.commit().await.unwrap();
        // Roll the scanner transactions back explicitly. Dropping a sqlx
        // transaction only queues its rollback on the returned pooled
        // connection, which runs asynchronously in the background; the
        // advisory lock can still be held when the next statement asks for it.
        pool_a_lock.rollback().await.unwrap();
        pool_b_lock.rollback().await.unwrap();

        // Holding the exact non-default key blocks only that pool.
        let mut manual = pool.begin().await.unwrap();
        let held: bool = sqlx::query_scalar(
            "SELECT pg_try_advisory_xact_lock($1, \
             hashtext(COALESCE(current_schema(), '') || ':' || $2))",
        )
        .bind(WAKE_SCANNER_LOCK)
        .bind(pool_a.as_str())
        .fetch_one(&mut *manual)
        .await
        .unwrap();
        assert!(held);
        assert!(
            try_wake_scanner_lock(&pool, &pool_a)
                .await
                .unwrap()
                .is_none(),
            "the non-default key is the schema-scoped pool name"
        );
        assert!(
            try_wake_scanner_lock(&pool, &pool_b)
                .await
                .unwrap()
                .is_some(),
            "another pool keeps its own lock"
        );
        assert!(
            try_wake_scanner_lock(&pool, "default")
                .await
                .unwrap()
                .is_some(),
            "the default pool uses its historical key"
        );
        manual.commit().await.unwrap();
        assert!(
            try_wake_scanner_lock(&pool, "Pool_A").await.is_err(),
            "a malformed pool name is refused"
        );
    }
}
