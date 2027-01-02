//! PostgreSQL implementation of the Record storage seam.
//!
//! A per-Space cursor row serializes sequence allocation. The same transaction
//! writes commands, events, Vault values, and the durable wakeup index.

use std::collections::HashMap;
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::AtomicU32;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use futures_util::future::BoxFuture;
use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha::id::Id;
#[cfg(test)]
use neha::record::PageAccess;
use neha::seq::Seq;
use neha::time::Timestamp;
use sqlx::Row;
use sqlx::postgres::{PgConnection, PgPool};
use tokio::sync::{Mutex, Semaphore};

use crate::db::{DbExec, ScopedPgTx, begin_fenced, set_space_config};
use crate::postgres::{
    SPACE_TABLES,
    cluster::{self, ClusterNode},
    lease::SpaceLease,
    space_semaphore, verify_runtime_role, verify_schema_versions,
};
use crate::projection::ProjectionMetadata;
use neha_record::config::{RETENTION_DELETE_BATCH_SIZE, WorkspaceArchivePolicy};
use neha_record::state::ReplayState;
#[cfg(test)]
use neha_record::state::State;
#[cfg(test)]
use neha_record::state::wakeup::event_affects_wakeup;
use neha_record::store::PruneEventsReport;

use super::archive::WorkspaceArchiveRow;
#[cfg(test)]
use super::read::{AutomationBaselineRequest, HistoryRequest, MessageSearch};
use super::read::{ReadRequest, ReadResponse};
use super::rows::{
    BotCostTotals, ComputeUsageRecordRow, RunCostTotals, StoredMemberQuota, StoredQuotaPolicy,
    UsageRecordRow,
};
use super::shared::{
    PAGE_SIZE, StoreTx, common_archive_methods, common_channel_methods,
    common_deferred_wake_read_methods, common_process_methods, common_record_backend_methods,
    common_store_inherent_methods, common_usage_methods, corrupt, replay_events,
};
use super::sql_error::SqlError;
use neha_record::state::cold_read::{ColdReadBatch, ColdReadError, ColdReadRequest};

#[cfg(any(test, feature = "test-support"))]
use super::AppendResult;
use super::{
    AppendPlanner, AppendRequest, ArchiveStore, ChannelStore, CommandRecord, DeferredWakeStore,
    EventPage, MemberQuotaWrite, PlannedAppend, ProcessStore, Projection, QuotaPolicyWrite,
    RawEventPage, ReadBackend, ReasoningSummary, RecordBackend, Routing, RoutingIds, StoreError,
    StoreReader, StoredChannelConnection, StoredPushSubscription, StoredReasoning,
    StoredRunMetadata, StoredVaultValue, UsageLedger, WakeupContext, append, archive, auxiliary,
    background, billing, channel, deferred_wake, projection_metadata, reads,
};

#[cfg(test)]
const PG_MAX_BIND_PARAMETERS: usize = 65_535;
#[cfg(test)]
const PG_SEARCH_FIXED_PARAMETERS: usize = 5;
#[cfg(test)]
const PG_SEARCH_CHAT_CHUNK: usize = PG_MAX_BIND_PARAMETERS - PG_SEARCH_FIXED_PARAMETERS;

/// The PostgreSQL Record backend.
///
/// Record writes take `write_lock` before the Space semaphore. Identity writes
/// and cold-Space purge use the semaphore independently and never wait for this
/// lock, so they do not invert that order.
pub struct PostgresStore {
    pool: PgPool,
    space_id: Id,
    space_scope: String,
    /// Queues writers before they compete with readers for Space permits.
    write_lock: Mutex<()>,
    /// Keeps the Space's process-wide fairness semaphore alive for this store,
    /// so every read and write transaction reuses the same instance.
    semaphore: Arc<Semaphore>,
    lease: SpaceLease,
    closed: AtomicBool,
    /// Silent days before an eligible Workspace is archived; zero disables it.
    workspace_archive_idle_days: AtomicU64,
    /// False when `NEHA_WORKER_ALWAYS_ON` keeps every Worker awake.
    workspace_archive_enabled: AtomicBool,
    /// Per-statement row bound for keyset-paginated projection reads.
    read_batch_rows: Arc<std::sync::atomic::AtomicUsize>,
    /// Live projection context for refreshing the wakeup index after an
    /// archive ledger mutation; absent on a bare `Store`.
    wakeup_context: std::sync::Mutex<Option<WakeupContext>>,
    /// Last `space_next_wakeups` value committed on this lease; `None` forces
    /// the next planned commit to write so a freshly acquired lease never drops
    /// its initial persistence.
    last_persisted_wakeup: std::sync::Mutex<Option<Option<Timestamp>>>,
    /// Cached archive ledger rows that can contribute a wakeup deadline.
    ///
    /// The archive ledger is only mutated through this store and every such
    /// write invalidates the cache, so a steady-state append with archiving
    /// disabled (the default) pays no archive SQL at all. A row left in an
    /// in-flight `archiving`/`restoring` state still contributes its resume
    /// deadline.
    archive_wakeup_rows: std::sync::Mutex<Option<Vec<archive::ArchiveWakeupRow>>>,
    /// Cached earliest pending `deferred_wakes.due_at` for this Space.
    ///
    /// Follows the same commit discipline as `archive_wakeup_rows`: populated
    /// only after a write transaction commits, and invalidated on commit error
    /// and on every deferred-wake mutator serialized under `write_lock`.
    cached_deferred_wake_due: std::sync::Mutex<Option<Option<Timestamp>>>,
    #[cfg(test)]
    wakeup_write_count: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    archive_wakeup_reads: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    deferred_wake_wakeup_reads: std::sync::atomic::AtomicU64,
    #[cfg(any(test, feature = "test-support"))]
    refused_appends: std::sync::Mutex<Vec<String>>,
    #[cfg(any(test, feature = "test-support"))]
    refused_appends_before_commit: std::sync::Mutex<Vec<String>>,
    #[cfg(any(test, feature = "test-support"))]
    refused_push_saves: AtomicU32,
}

/// A reader that survives the writer and never releases its lease.
pub struct PostgresReader {
    pool: PgPool,
    space_id: Id,
    read_batch_rows: Arc<std::sync::atomic::AtomicUsize>,
    /// Keeps the Space's fairness semaphore alive while the reader outlives
    /// its writer store.
    _semaphore: Arc<Semaphore>,
}

impl PostgresReader {
    #[cfg(test)]
    fn new(pool: PgPool, space_id: Id) -> Self {
        Self {
            pool,
            space_id,
            read_batch_rows: Arc::new(std::sync::atomic::AtomicUsize::new(
                neha_record::store::read::READ_BATCH_ROWS,
            )),
            _semaphore: space_semaphore(space_id),
        }
    }
}

impl ReadBackend for PostgresReader {
    fn events_from(
        &self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'_, Result<EventPage, StoreError>> {
        Box::pin(async move {
            read_events(&self.pool, self.space_id, cursor, limit)
                .await
                .map_err(StoreError::from)
        })
    }

    fn total_file_bytes(&self) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            read_total_file_bytes(&self.pool, self.space_id)
                .await
                .map_err(StoreError::from)
        })
    }

    fn routing_for<'a>(
        &'a self,
        ids: &'a RoutingIds,
    ) -> BoxFuture<'a, Result<Routing, StoreError>> {
        Box::pin(async move {
            read_routing(&self.pool, self.space_id, ids)
                .await
                .map_err(StoreError::from)
        })
    }

    fn task_created_origin(
        &self,
        task: Id,
    ) -> BoxFuture<'_, Result<Option<neha_record::store::TaskCreatedOrigin>, StoreError>> {
        Box::pin(async move {
            read_task_created_origin(&self.pool, self.space_id, task)
                .await
                .map_err(StoreError::from)
        })
    }
    fn last_run_locale(
        &self,
        chat: Id,
        acting: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        Box::pin(async move {
            read_last_run_locale(&self.pool, self.space_id, chat, acting)
                .await
                .map_err(StoreError::from)
        })
    }

    fn projection_read(
        &self,
        request: ReadRequest,
    ) -> BoxFuture<'_, Result<ReadResponse, StoreError>> {
        let batch_rows = self.read_batch_rows.load(Ordering::Relaxed);
        Box::pin(async move {
            read_projection_snapshot_with_batch(&self.pool, self.space_id, request, batch_rows)
                .await
                .map_err(StoreError::from)
        })
    }

    fn read_cold(
        &self,
        request: ColdReadRequest,
    ) -> BoxFuture<'_, Result<ColdReadBatch, ColdReadError>> {
        Box::pin(read_cold(&self.pool, self.space_id, request))
    }
}

impl PostgresStore {
    /// Makes the next append matching `prefix` fail before the transaction starts.
    #[cfg(any(test, feature = "test-support"))]
    pub fn refuse_next_append_matching_for_test(&self, prefix: impl Into<String>) {
        self.refused_appends
            .lock()
            .expect("the refused-append list is not poisoned")
            .push(prefix.into());
    }

    /// Makes the next Push subscription save fail before commit.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_next_push_subscription_save_for_test(&self) {
        self.refused_push_saves.fetch_add(1, Ordering::SeqCst);
    }

    /// Writes one durable wakeup deadline under the lease, for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn set_next_wakeup_for_test(&self, at: Option<Timestamp>) -> Result<(), StoreError> {
        (async move {
            let _write = self.write_lock.lock().await;
            let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
            cluster::write_next_wakeup(&mut tx, at).await?;
            if let Err(error) = tx.commit().await {
                *self
                    .last_persisted_wakeup
                    .lock()
                    .expect("wakeup cache lock") = None;
                return Err(error.into());
            }
            *self
                .last_persisted_wakeup
                .lock()
                .expect("wakeup cache lock") = Some(at);
            Ok(())
        })
        .await
        .map_err(|error: SqlError| StoreError::from(error))
    }

    /// Simulates SIGKILL by stopping heartbeats without releasing the lease.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn simulate_crash_for_test(&self) {
        self.lease.suppress_drop_release_for_test();
        self.lease.node().stop_heartbeat_for_test().await;
    }
}

impl ReadBackend for PostgresStore {
    fn events_from(
        &self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'_, Result<EventPage, StoreError>> {
        Box::pin(async move {
            read_events(&self.pool, self.space_id, cursor, limit)
                .await
                .map_err(StoreError::from)
        })
    }

    fn total_file_bytes(&self) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            read_total_file_bytes(&self.pool, self.space_id)
                .await
                .map_err(StoreError::from)
        })
    }

    fn routing_for<'a>(
        &'a self,
        ids: &'a RoutingIds,
    ) -> BoxFuture<'a, Result<Routing, StoreError>> {
        Box::pin(async move {
            read_routing(&self.pool, self.space_id, ids)
                .await
                .map_err(StoreError::from)
        })
    }

    fn task_created_origin(
        &self,
        task: Id,
    ) -> BoxFuture<'_, Result<Option<neha_record::store::TaskCreatedOrigin>, StoreError>> {
        Box::pin(async move {
            read_task_created_origin(&self.pool, self.space_id, task)
                .await
                .map_err(StoreError::from)
        })
    }
    fn last_run_locale(
        &self,
        chat: Id,
        acting: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        Box::pin(async move {
            read_last_run_locale(&self.pool, self.space_id, chat, acting)
                .await
                .map_err(StoreError::from)
        })
    }

    fn projection_read(
        &self,
        request: ReadRequest,
    ) -> BoxFuture<'_, Result<ReadResponse, StoreError>> {
        let batch_rows = self.read_batch_rows.load(Ordering::Relaxed);
        Box::pin(async move {
            read_projection_snapshot_with_batch(&self.pool, self.space_id, request, batch_rows)
                .await
                .map_err(StoreError::from)
        })
    }

    fn read_cold(
        &self,
        request: ColdReadRequest,
    ) -> BoxFuture<'_, Result<ColdReadBatch, ColdReadError>> {
        Box::pin(read_cold(&self.pool, self.space_id, request))
    }
}

/// What [`PostgresStore::effective_wakeup`] computed inside a write transaction.
///
/// Cache misses are carried back to the caller so neither cache is populated
/// until `tx.commit()` succeeds.
struct EffectiveWakeup {
    effective: Option<Timestamp>,
    archive_rows: Option<Vec<archive::ArchiveWakeupRow>>,
    deferred_due: Option<Option<Timestamp>>,
}

/// What one archive ledger transaction observed and persisted, carried from
/// [`PostgresStore::refresh_archive_wakeup_in_tx`] to
/// [`PostgresStore::commit_archive_ledger`] so nothing is cached before commit.
#[derive(Default)]
struct ArchiveLedgerWakeup {
    /// The effective wakeup written to `space_next_wakeups`, when the value
    /// changed.
    wrote: Option<Option<Timestamp>>,
    /// Ledger rows read inside the transaction, when the cache missed.
    rows: Option<Vec<archive::ArchiveWakeupRow>>,
    /// Earliest pending deferred wake read inside the transaction, when the
    /// cache missed.
    deferred_due: Option<Option<Timestamp>>,
}

impl PostgresStore {
    common_store_inherent_methods!();

    /// Opens a Space and takes its PostgreSQL lease.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn open(pool: PgPool, space_id: Id) -> Result<Self, SqlError> {
        let control_pool = crate::postgres::control_pool_from(&pool)
            .await
            .map_err(|error| SqlError::Corrupt(error.to_string()))?;
        Self::open_postgres_with_control(pool, control_pool, space_id, None).await
    }

    /// Opens a Space with the process-wide isolated control pool.
    pub async fn open_postgres_with_control(
        pool: PgPool,
        control_pool: PgPool,
        space_id: Id,
        node: Option<Arc<ClusterNode>>,
    ) -> Result<Self, SqlError> {
        verify_runtime_role(&pool)
            .await
            .map_err(|error| SqlError::Corrupt(error.to_string()))?;
        verify_schema_versions(&pool)
            .await
            .map_err(|error| SqlError::Corrupt(error.to_string()))?;
        let node = if let Some(node) = node {
            node
        } else {
            let compute_pool = neha::compute_pool::parse_compute_pool_env(
                std::env::var_os("NEHA_COMPUTE_POOL").as_deref(),
            )
            .map_err(|error| SqlError::Corrupt(error.to_string()))?;
            ClusterNode::start(
                control_pool.clone(),
                std::env::var("NEHA_POD_ADDR").unwrap_or_default(),
                &compute_pool,
            )
            .await?
        };
        let lease = SpaceLease::acquire(control_pool, space_id, node).await?;
        let semaphore = space_semaphore(space_id);
        let opened = async {
            let space_scope = initialize_metadata(&pool, space_id, &lease).await?;
            Ok::<Self, SqlError>(Self {
                pool,
                space_id,
                space_scope,
                write_lock: Mutex::new(()),
                semaphore,
                lease: lease.clone(),
                closed: AtomicBool::new(false),
                workspace_archive_idle_days: AtomicU64::new(0),
                workspace_archive_enabled: AtomicBool::new(true),
                read_batch_rows: Arc::new(std::sync::atomic::AtomicUsize::new(
                    neha_record::store::read::READ_BATCH_ROWS,
                )),
                wakeup_context: std::sync::Mutex::new(None),
                last_persisted_wakeup: std::sync::Mutex::new(None),
                archive_wakeup_rows: std::sync::Mutex::new(None),
                cached_deferred_wake_due: std::sync::Mutex::new(None),
                #[cfg(test)]
                wakeup_write_count: std::sync::atomic::AtomicU64::new(0),
                #[cfg(test)]
                archive_wakeup_reads: std::sync::atomic::AtomicU64::new(0),
                #[cfg(test)]
                deferred_wake_wakeup_reads: std::sync::atomic::AtomicU64::new(0),
                #[cfg(any(test, feature = "test-support"))]
                refused_appends: std::sync::Mutex::new(Vec::new()),
                #[cfg(any(test, feature = "test-support"))]
                refused_appends_before_commit: std::sync::Mutex::new(Vec::new()),
                #[cfg(any(test, feature = "test-support"))]
                refused_push_saves: AtomicU32::new(0),
            })
        }
        .await;
        match opened {
            Ok(store) => Ok(store),
            Err(error) => {
                let _ = lease.release().await;
                Err(error)
            }
        }
    }

    /// Returns the stable scope bound into auxiliary-secret ciphertext.
    pub fn space_scope(&self) -> &str {
        &self.space_scope
    }

    /// Returns the shared Pod membership.
    pub fn cluster_node(&self) -> Arc<ClusterNode> {
        self.lease.node().clone()
    }

    /// Returns the exact lease shared with this Space's Identity backend.
    pub fn space_lease(&self) -> SpaceLease {
        self.lease.clone()
    }

    /// Returns how many `cluster::write_next_wakeup` writes committed via `append_planned`.
    #[cfg(test)]
    pub fn wakeup_write_count(&self) -> u64 {
        self.wakeup_write_count.load(Ordering::Relaxed)
    }

    /// Returns how many archive-ledger wakeup reads this store performed.
    #[cfg(test)]
    pub fn archive_wakeup_reads(&self) -> u64 {
        self.archive_wakeup_reads.load(Ordering::Relaxed)
    }

    /// Returns how many deferred-wake wakeup reads this store performed.
    #[cfg(test)]
    pub fn deferred_wake_wakeup_reads(&self) -> u64 {
        self.deferred_wake_wakeup_reads.load(Ordering::Relaxed)
    }

    fn cached_archive_wakeup_rows(&self) -> Option<Vec<archive::ArchiveWakeupRow>> {
        self.archive_wakeup_rows
            .lock()
            .expect("archive wakeup cache lock")
            .clone()
    }

    fn remember_archive_wakeup_rows(&self, rows: Vec<archive::ArchiveWakeupRow>) {
        *self
            .archive_wakeup_rows
            .lock()
            .expect("archive wakeup cache lock") = Some(rows);
    }

    fn invalidate_archive_wakeup_rows(&self) {
        *self
            .archive_wakeup_rows
            .lock()
            .expect("archive wakeup cache lock") = None;
    }

    fn cached_deferred_wake_due(&self) -> Option<Option<Timestamp>> {
        *self
            .cached_deferred_wake_due
            .lock()
            .expect("deferred wake cache lock")
    }

    fn remember_deferred_wake_due(&self, due: Option<Timestamp>) {
        *self
            .cached_deferred_wake_due
            .lock()
            .expect("deferred wake cache lock") = Some(due);
    }

    fn invalidate_deferred_wake_due(&self) {
        *self
            .cached_deferred_wake_due
            .lock()
            .expect("deferred wake cache lock") = None;
    }

    fn invalidate_wakeup_cache(&self) {
        *self
            .last_persisted_wakeup
            .lock()
            .expect("wakeup cache lock") = None;
    }

    /// Runs one deferred-wake mutator serialized under `write_lock`, invalidating
    /// `cached_deferred_wake_due` and `last_persisted_wakeup` whenever the
    /// mutation changed rows or the transaction commit failed.
    async fn serialized_deferred_wake_mutator<T, F, C>(
        &self,
        op: F,
        changed: C,
    ) -> Result<T, SqlError>
    where
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>>,
        C: FnOnce(&T) -> bool,
    {
        let _write = self.write_lock.lock().await;
        let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
        let value = op(tx.exec()).await?;
        let did_change = changed(&value);
        // `write_lock` serializes every `effective_wakeup` caller, so
        // invalidating before `commit().await` closes the window where dropping
        // this future mid-commit leaves stale cached wakeups behind.
        if did_change {
            self.invalidate_deferred_wake_due();
            self.invalidate_wakeup_cache();
        }
        if let Err(error) = tx.commit().await {
            if !did_change {
                self.invalidate_deferred_wake_due();
                self.invalidate_wakeup_cache();
            }
            return Err(error.into());
        }
        Ok(value)
    }

    /// Stores one sealed auxiliary secret, replacing its previous value.
    #[doc(hidden)]
    pub async fn put_secret(&self, name: String, ciphertext: Vec<u8>) -> Result<(), SqlError> {
        let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
        auxiliary::put_secret_at(
            &mut tx.exec(),
            &name,
            &ciphertext,
            Timestamp::now().as_microseconds(),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Stops this writer and releases its Space lease.
    pub async fn close(&self) -> Result<(), SqlError> {
        if self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let _write = self.write_lock.lock().await;
        if self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.close_without_checkpoint_locked().await
    }

    #[cfg(test)]
    pub async fn append(&self, request: AppendRequest) -> Result<AppendResult, SqlError> {
        Ok(self.append_inner(request, None).await?.result)
    }

    #[cfg(test)]
    pub async fn events_from(&self, cursor: Seq, limit: usize) -> Result<EventPage, SqlError> {
        read_events(&self.pool, self.space_id, cursor, limit).await
    }

    #[cfg(test)]
    pub async fn last_seq(&self) -> Result<Seq, SqlError> {
        let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
        let seq = auxiliary::read_last_seq(&mut tx.exec()).await?;
        tx.commit().await?;
        Ok(seq)
    }

    /// Overrides the per-statement keyset row bound for this store instance
    /// and its readers in tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_read_batch_rows_for_test(&self, rows: usize) {
        assert!(rows > 0, "read batch rows must be positive");
        self.read_batch_rows.store(rows, Ordering::Relaxed);
    }

    /// Makes the next append fail just before commit.
    #[cfg(any(test, feature = "test-support"))]
    pub fn refuse_next_append_before_commit_for_test(&self, prefix: impl Into<String>) {
        self.refused_appends_before_commit
            .lock()
            .expect("refused append list")
            .push(prefix.into());
    }

    /// Clears every credential that belongs to a deleted Space generation.
    ///
    /// Test-support entry point over [`auxiliary::invalidate_restored_credentials_in`];
    /// the caller owns the transaction and its fencing assertion.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn invalidate_restored_credentials_in(
        transaction: &mut PgConnection,
        space_id: Id,
    ) -> Result<(), SqlError> {
        let uuid = *space_id.as_uuid();
        set_space_config(transaction, uuid).await?;
        let mut exec = DbExec::Postgres {
            conn: transaction,
            space_id: Some(uuid),
        };
        auxiliary::invalidate_restored_credentials_in(&mut exec).await
    }

    /// Writes a due-now wakeup and releases the writer lease in one transaction.
    ///
    /// Used when the projection-verifying checkpoint failed: the old owner is
    /// still going away, so the next owner must not wait for the lease expiry
    /// or miss the wake. The projection continuity check is skipped because it
    /// is exactly what failed.
    pub async fn settle_handoff(&self, now: Timestamp) -> Result<(), SqlError> {
        let _write = self.write_lock.lock().await;
        if self.lease.node().is_fenced() {
            return Err(SqlError::AlreadyOwned);
        }
        let mut tx = ScopedPgTx::begin_space_tx(&self.pool, self.space_id).await?;
        // Release the lease first (locking `space_leases`) before touching
        // `space_next_wakeups`. A checkpoint that failed after already
        // releasing THIS lease is allowed to commit the due-now wakeup only if
        // the lease row is still unclaimed at this exact fencing token; if
        // another Pod or a fencing bump advanced the row, roll back and refuse
        // so a stale owner can never overwrite the new owner's wakeup index.
        match self.lease.release_in_transaction(tx.conn_mut()).await {
            Ok(()) => {}
            Err(SqlError::AlreadyOwned) => {
                let still_ours_released: Option<i32> = sqlx::query_scalar(
                    "SELECT 1 FROM space_leases \
                     WHERE space_id = $1 AND fencing_token = $2 \
                       AND owner_pod_id IS NULL AND owner_id IS NULL \
                     FOR UPDATE",
                )
                .bind(*self.space_id.as_uuid())
                .bind(i64::try_from(self.lease.fencing_token()).unwrap_or(i64::MAX))
                .fetch_optional(tx.conn_mut())
                .await?;
                if still_ours_released.is_none() {
                    return Err(SqlError::AlreadyOwned);
                }
            }
            Err(error) => return Err(error),
        }
        cluster::write_next_wakeup(&mut tx, Some(now)).await?;
        if let Err(error) = tx.commit().await {
            *self
                .last_persisted_wakeup
                .lock()
                .expect("wakeup cache lock") = None;
            return Err(error.into());
        }
        *self
            .last_persisted_wakeup
            .lock()
            .expect("wakeup cache lock") = Some(Some(now));
        // Both paths (`Ok(())` and `still_ours_released`) guarantee our lease
        // row is released in PostgreSQL; mark it released locally so Drop does
        // not spawn a redundant best-effort release that logs AlreadyOwned.
        self.lease.mark_released();
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Tier C write transaction: `begin_fenced` (`space_leases FOR SHARE`) plus
    /// `space_cursors FOR UPDATE` (called under `self.write_lock`).
    ///
    /// Strictly reserved for `append_inner` (via `append::append_in_tx`) and
    /// `close_projected_with`.
    async fn begin_fenced_write(&self) -> Result<(ScopedPgTx, Seq), SqlError> {
        let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
        let last = auxiliary::read_last_seq_for_update(&mut tx.exec()).await?;
        Ok((tx, last))
    }

    fn archive_policy(&self) -> WorkspaceArchivePolicy {
        WorkspaceArchivePolicy {
            idle_days: u32::try_from(self.workspace_archive_idle_days.load(Ordering::Acquire))
                .unwrap_or(u32::MAX),
            enabled: self.workspace_archive_enabled.load(Ordering::Acquire),
        }
    }

    async fn prune_events_inner(
        &self,
        retention_days: u32,
        min_keep_events: i64,
        now: Timestamp,
    ) -> Result<PruneEventsReport, SqlError> {
        if retention_days == 0 {
            let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
            let floor_seq = auxiliary::read_floor_seq(&mut tx.exec()).await?;
            tx.commit().await?;
            return Ok(PruneEventsReport {
                floor_seq,
                deleted_events: 0,
            });
        }
        let plan = {
            let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
            let plan = auxiliary::plan_event_prune_floor(
                &mut tx.exec(),
                retention_days,
                min_keep_events,
                now,
            )
            .await?;
            tx.commit().await?;
            plan
        };
        let batch_limit =
            i32::try_from(RETENTION_DELETE_BATCH_SIZE).expect("retention batch fits in i32");
        let space_uuid = *self.space_id.as_uuid();
        let mut floor_seq = plan.current_floor;
        let mut deleted_events = 0_u64;
        while floor_seq < plan.target_floor {
            let step_upper_i64 = plan.target_floor.as_i64().min(
                floor_seq
                    .as_i64()
                    .saturating_add(auxiliary::PRUNE_FLOOR_STEP),
            );
            let step_upper = Seq::from_i64(step_upper_i64)
                .ok_or_else(|| StoreError::Corrupt("computed floor_seq".to_owned()))?;
            let (safe_floor, hit_barrier) = {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let res = auxiliary::scan_prune_floor_step(
                    &mut tx.exec(),
                    floor_seq,
                    step_upper,
                    plan.cutoff_at,
                )
                .await?;
                tx.commit().await?;
                res
            };
            if safe_floor <= floor_seq {
                break;
            }
            let committed = {
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                let floor = auxiliary::commit_event_prune_floor(&mut tx.exec(), safe_floor).await?;
                tx.commit().await?;
                floor
            };
            if committed <= floor_seq {
                break;
            }
            floor_seq = committed;
            let target = floor_seq.as_i64();
            let deleted: i64 = {
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                let deleted: i64 = sqlx::query_scalar("SELECT neha_prune_space_events($1, $2, $3)")
                    .bind(space_uuid)
                    .bind(target)
                    .bind(batch_limit)
                    .fetch_one(tx.conn_mut())
                    .await?;
                tx.commit().await?;
                deleted
            };
            deleted_events =
                deleted_events.saturating_add(u64::try_from(deleted.max(0)).unwrap_or(0));
            if hit_barrier || committed < safe_floor {
                break;
            }
            tokio::task::yield_now().await;
        }
        if floor_seq > Seq::ZERO {
            let target = floor_seq.as_i64();
            loop {
                let deleted: i64 = {
                    let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                    let deleted: i64 =
                        sqlx::query_scalar("SELECT neha_prune_space_events($1, $2, $3)")
                            .bind(space_uuid)
                            .bind(target)
                            .bind(batch_limit)
                            .fetch_one(tx.conn_mut())
                            .await?;
                    tx.commit().await?;
                    deleted
                };
                deleted_events =
                    deleted_events.saturating_add(u64::try_from(deleted.max(0)).unwrap_or(0));
                if deleted < RETENTION_DELETE_BATCH_SIZE {
                    break;
                }
                tokio::task::yield_now().await;
            }
        }
        Ok(PruneEventsReport {
            floor_seq,
            deleted_events,
        })
    }

    async fn prune_expired_commands_inner(
        &self,
        ttl_days: u32,
        now: Timestamp,
    ) -> Result<u64, SqlError> {
        if ttl_days == 0 {
            return Ok(0);
        }
        let ttl_us = i64::from(ttl_days).saturating_mul(86_400_000_000);
        let cutoff_us = now.as_microseconds().saturating_sub(ttl_us);
        let mut deleted_total = 0_u64;
        loop {
            let batch_deleted = {
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                let floor_seq = auxiliary::read_floor_seq(&mut tx.exec()).await?;
                let deleted = auxiliary::prune_expired_commands_batch(
                    &mut tx.exec(),
                    cutoff_us,
                    floor_seq,
                    RETENTION_DELETE_BATCH_SIZE,
                )
                .await?;
                tx.commit().await?;
                deleted
            };
            deleted_total = deleted_total.saturating_add(batch_deleted);
            if batch_deleted < RETENTION_DELETE_BATCH_SIZE as u64 {
                break;
            }
            tokio::task::yield_now().await;
        }
        Ok(deleted_total)
    }

    /// Merges the earliest archive deadline into an authoritative wakeup.
    ///
    /// This is the single place the archive ledger joins `space_next_wakeups`.
    /// With archiving disabled (`idle_days == 0` or always-on), `active` rows
    /// contribute nothing but `archiving`/`restoring` rows still contribute
    /// their short resume deadline, so a policy switch or rolling restart
    /// never abandons an in-flight transfer. The default configuration with
    /// no in-flight row keeps the projection deadline byte for byte.
    /// Returns the effective wakeup and, when the archive cache was empty,
    /// the ledger rows the transaction read.
    ///
    /// The cache is never written here: a caller inside a write transaction
    /// must remember the rows only after its commit succeeds, so a cancelled
    /// or rolled-back transaction can never leave uncommitted rows cached.
    async fn effective_wakeup(
        &self,
        exec: &mut DbExec<'_>,
        base: Option<Timestamp>,
        now: Timestamp,
    ) -> Result<EffectiveWakeup, SqlError> {
        let policy = self.archive_policy();
        let (archive_due, archive_rows) = match self.cached_archive_wakeup_rows() {
            Some(rows) => (
                archive::earliest_archive_due_from_rows(&rows, policy, now),
                None,
            ),
            None => {
                let rows = archive::archive_wakeup_rows(exec).await?;
                #[cfg(test)]
                self.archive_wakeup_reads.fetch_add(1, Ordering::Relaxed);
                let due = archive::earliest_archive_due_from_rows(&rows, policy, now);
                (due, Some(rows))
            }
        };
        let (deferred_due, loaded_deferred_due) = match self.cached_deferred_wake_due() {
            Some(due) => (due, None),
            None => {
                let due = deferred_wake::earliest_deferred_wake_due_at(exec).await?;
                #[cfg(test)]
                self.deferred_wake_wakeup_reads
                    .fetch_add(1, Ordering::Relaxed);
                (due, Some(due))
            }
        };
        let effective = [base, archive_due, deferred_due]
            .into_iter()
            .flatten()
            .min();
        Ok(EffectiveWakeup {
            effective,
            archive_rows,
            deferred_due: loaded_deferred_due,
        })
    }

    fn wakeup_context(&self) -> Option<WakeupContext> {
        self.wakeup_context
            .lock()
            .expect("wakeup context lock")
            .clone()
    }

    /// Refreshes `space_next_wakeups` for one archive ledger mutation inside
    /// the ledger transaction.
    ///
    /// This is not a second wakeup implementation: it reads the projection's
    /// own deadline from the attached [`WakeupContext`] and runs the same
    /// [`Self::effective_wakeup`] calculation every event append uses.
    /// Without a live projection it writes nothing, and it skips the SQL write
    /// when the persisted value already equals the effective one. The caller
    /// holds the projection's write lock (when one is attached), so the base
    /// cannot be older than a just-committed event append. With archiving
    /// disabled an active row contributes nothing, but an `archiving` or
    /// `restoring` row still contributes its resume deadline.
    async fn refresh_archive_wakeup_in_tx(
        &self,
        tx: &mut ScopedPgTx,
        context: Option<&WakeupContext>,
        now: Timestamp,
    ) -> Result<ArchiveLedgerWakeup, SqlError> {
        // Every archive ledger mutation calls this hook. Invalidate before the
        // calculation below so it observes the rows this transaction changed;
        // the rows it read stay out of the cache until [`Self::commit_archive_ledger`]
        // sees the commit succeed.
        self.invalidate_archive_wakeup_rows();
        let refreshed: Result<ArchiveLedgerWakeup, SqlError> = async {
            let Some(context) = context else {
                return Ok(ArchiveLedgerWakeup::default());
            };
            let Some(base) = (context.base)(now) else {
                return Ok(ArchiveLedgerWakeup::default());
            };
            let wakeup = self.effective_wakeup(&mut tx.exec(), base, now).await?;
            let persisted = {
                let mut exec = tx.exec();
                persisted_wakeup_in_tx(&mut exec).await?
            };
            if persisted != wakeup.effective {
                cluster::write_next_wakeup(tx, wakeup.effective).await?;
            }
            Ok(ArchiveLedgerWakeup {
                wrote: Some(wakeup.effective),
                rows: wakeup.archive_rows,
                deferred_due: wakeup.deferred_due,
            })
        }
        .await;
        if refreshed.is_err() {
            // The mutation transaction will roll back; never leave its
            // uncommitted row shape in the wakeup cache.
            self.invalidate_archive_wakeup_rows();
        }
        refreshed
    }

    /// Commits one archive ledger transaction and keeps the wakeup cache in
    /// step with what the transaction actually persisted.
    async fn commit_archive_ledger(
        &self,
        tx: ScopedPgTx,
        wakeup: ArchiveLedgerWakeup,
    ) -> Result<(), SqlError> {
        if let Err(error) = tx.commit().await {
            self.invalidate_archive_wakeup_rows();
            self.invalidate_deferred_wake_due();
            self.invalidate_wakeup_cache();
            return Err(SqlError::CommitUnknown(format!(
                "PostgreSQL archive ledger COMMIT failed: {error}"
            )));
        }
        // Only rows read inside a committed transaction may enter the cache:
        // a cancelled or rolled-back future must leave it empty so the next
        // read observes the database's real state.
        if let Some(rows) = wakeup.rows {
            self.remember_archive_wakeup_rows(rows);
        }
        if let Some(due) = wakeup.deferred_due {
            self.remember_deferred_wake_due(due);
        }
        if let Some(value) = wakeup.wrote {
            *self
                .last_persisted_wakeup
                .lock()
                .expect("wakeup cache lock") = Some(value);
        }
        Ok(())
    }

    async fn append_inner(
        &self,
        request: AppendRequest,
        planner: Option<AppendPlanner>,
    ) -> Result<PlannedAppend, SqlError> {
        neha_record::store::append_rules::validate(&request)?;
        #[cfg(any(test, feature = "test-support"))]
        if let Ok(mut refused) = self.refused_appends.lock()
            && let Some(index) = refused
                .iter()
                .position(|prefix| request.fingerprint.starts_with(prefix.as_str()))
        {
            refused.remove(index);
            return Err(SqlError::Corrupt("a test refused this append".to_owned()));
        }
        let refuse_before_commit = self.take_refuse_before_commit(&request.fingerprint);

        let _write = self.write_lock.lock().await;
        let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
        let planned = append::append_in_tx(&mut tx.exec(), request, planner).await?;
        if planned.result.existing {
            tx.commit().await?;
            return Ok(planned);
        }

        let mut wrote_wakeup: Option<Option<Timestamp>> = None;
        let mut archive_rows = None;
        let mut deferred_due = None;
        if let Some(plan) = &planned.plan {
            // The archive due joins the one authoritative wakeup calculation
            // instead of writing `space_next_wakeups` behind the projection's
            // back. With archiving off this is the plan's own deadline.
            let base_wakeup = plan.next_wakeup_at();
            let wakeup = self
                .effective_wakeup(&mut tx.exec(), base_wakeup, Timestamp::now())
                .await?;
            let desired_wakeup = wakeup.effective;
            archive_rows = wakeup.archive_rows;
            deferred_due = wakeup.deferred_due;
            let should_write_wakeup = plan.wakeup_affected()
                || *self
                    .last_persisted_wakeup
                    .lock()
                    .expect("wakeup cache lock")
                    != Some(desired_wakeup);
            if should_write_wakeup {
                cluster::write_next_wakeup(&mut tx, desired_wakeup).await?;
                wrote_wakeup = Some(desired_wakeup);
            }
        }
        if refuse_before_commit {
            return Err(SqlError::Corrupt(
                "a test refused this append before commit".to_owned(),
            ));
        }
        if planned.plan.is_some() {
            if let Err(error) = tx.commit().await {
                self.invalidate_deferred_wake_due();
                self.invalidate_wakeup_cache();
                return Err(SqlError::CommitUnknown(format!(
                    "PostgreSQL COMMIT failed: {error}"
                )));
            }
            if let Some(rows) = archive_rows {
                self.remember_archive_wakeup_rows(rows);
            }
            if let Some(due) = deferred_due {
                self.remember_deferred_wake_due(due);
            }
            if let Some(persisted) = wrote_wakeup {
                *self
                    .last_persisted_wakeup
                    .lock()
                    .expect("wakeup cache lock") = Some(persisted);
                #[cfg(test)]
                self.wakeup_write_count.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            tx.commit().await?;
            if let Some(rows) = archive_rows {
                self.remember_archive_wakeup_rows(rows);
            }
            if let Some(due) = deferred_due {
                self.remember_deferred_wake_due(due);
            }
            self.invalidate_wakeup_cache();
        }
        neha_telemetry::metrics::observe_recorded_events(&planned.result.events);
        Ok(planned)
    }

    async fn close_projected_with(
        &self,
        seq: Seq,
        next_wakeup_at: Option<Timestamp>,
        release_lease: bool,
    ) -> Result<(), SqlError> {
        if self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let _write = self.write_lock.lock().await;
        if self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let (mut tx, last_seq) = self.begin_fenced_write().await?;
        if (seq > Seq::ZERO || last_seq > Seq::ZERO) && last_seq != seq {
            return Err(SqlError::FatalProjection(format!(
                "passivation cursor {seq} does not match last_seq {}",
                last_seq.as_i64()
            )));
        }
        // Passivation must keep an archive deadline alive: a cold Space with
        // no Automation or expiry would otherwise disappear from the wake
        // scanner before its silent Workspace is due.
        let wakeup = self
            .effective_wakeup(&mut tx.exec(), next_wakeup_at, Timestamp::now())
            .await?;
        cluster::write_next_wakeup(&mut tx, wakeup.effective).await?;
        if release_lease {
            self.lease.release_in_transaction(tx.conn_mut()).await?;
        }
        if let Err(error) = tx.commit().await {
            self.invalidate_deferred_wake_due();
            self.invalidate_wakeup_cache();
            return Err(error.into());
        }
        if let Some(rows) = wakeup.archive_rows {
            self.remember_archive_wakeup_rows(rows);
        }
        if let Some(due) = wakeup.deferred_due {
            self.remember_deferred_wake_due(due);
        }
        *self
            .last_persisted_wakeup
            .lock()
            .expect("wakeup cache lock") = Some(wakeup.effective);
        if release_lease {
            self.lease.mark_released();
            self.closed.store(true, Ordering::SeqCst);
            Ok(())
        } else {
            self.close_without_checkpoint_locked().await
        }
    }

    async fn close_without_checkpoint_locked(&self) -> Result<(), SqlError> {
        if self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.lease.release().await?;
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }
}

impl StoreTx for PostgresStore {
    fn read_op<'a, T, F>(&'a self, op: F) -> BoxFuture<'a, Result<T, SqlError>>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static,
    {
        Box::pin(async move {
            let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
            let value = op(tx.exec()).await?;
            tx.commit().await?;
            Ok(value)
        })
    }

    fn repeatable_read_op<'a, T, F>(&'a self, op: F) -> BoxFuture<'a, Result<T, SqlError>>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static,
    {
        Box::pin(async move {
            let mut tx = ScopedPgTx::begin_repeatable_read(&self.pool, self.space_id).await?;
            let value = op(tx.exec()).await?;
            tx.commit().await?;
            Ok(value)
        })
    }

    fn fenced_aux_write_op<'a, T, F>(&'a self, op: F) -> BoxFuture<'a, Result<T, SqlError>>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static,
    {
        Box::pin(async move {
            let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
            let value = op(tx.exec()).await?;
            tx.commit().await?;
            Ok(value)
        })
    }

    fn serialized_fenced_write_op<'a, T, F>(&'a self, op: F) -> BoxFuture<'a, Result<T, SqlError>>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static,
    {
        Box::pin(async move {
            let _write = self.write_lock.lock().await;
            let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
            let value = op(tx.exec()).await?;
            tx.commit().await?;
            Ok(value)
        })
    }
}

impl ArchiveStore for PostgresStore {
    common_archive_methods!();

    fn set_wakeup_context(&self, context: Option<WakeupContext>) {
        *self.wakeup_context.lock().expect("wakeup context lock") = context;
    }

    fn refresh_wakeup(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                // Startup refresh only matters while archiving is enabled: then an
                // active/in-flight row may add a deadline an offline migration or
                // an earlier policy-off process did not write. With the policy off
                // the default deployment keeps its projection-only wakeup and the
                // first planned append still performs the initial write.
                if !self.archive_policy().is_active() {
                    // Even with archiving off, an in-flight archiving/restoring
                    // row still contributes its resume deadline. Read the
                    // ledger once here so hot appends can skip the archive
                    // query until a ledger write invalidates the cache.
                    if self.wakeup_context().is_some() {
                        let _write = self.write_lock.lock().await;
                        let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                        let rows = archive::archive_wakeup_rows(&mut tx.exec()).await?;
                        #[cfg(test)]
                        self.archive_wakeup_reads.fetch_add(1, Ordering::Relaxed);
                        tx.commit().await?;
                        self.remember_archive_wakeup_rows(rows);
                    }
                    return Ok(());
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let Some(context) = context.as_ref() else {
                    return Ok(());
                };
                let now = Timestamp::now();
                let Some(base) = (context.base)(now) else {
                    return Ok(());
                };
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                let wakeup = self.effective_wakeup(&mut tx.exec(), base, now).await?;
                let persisted = {
                    let mut exec = tx.exec();
                    persisted_wakeup_in_tx(&mut exec).await?
                };
                if persisted != wakeup.effective {
                    cluster::write_next_wakeup(&mut tx, wakeup.effective).await?;
                }
                self.commit_archive_ledger(
                    tx,
                    ArchiveLedgerWakeup {
                        wrote: Some(wakeup.effective),
                        rows: wakeup.archive_rows,
                        deferred_due: wakeup.deferred_due,
                    },
                )
                .await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn upsert_workspace_archive(
        &self,
        row: WorkspaceArchiveRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                archive::upsert_workspace_archive(&mut tx.exec(), &row).await?;
                let wakeup = self
                    .refresh_archive_wakeup_in_tx(&mut tx, context.as_ref(), Timestamp::now())
                    .await?;
                self.commit_archive_ledger(tx, wakeup).await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Option<WorkspaceArchiveRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let row = archive::computer_workspace_archive(&mut tx.exec(), computer).await?;
                tx.commit().await?;
                Ok(row)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn computer_workspace_archives(
        &self,
    ) -> BoxFuture<'_, Result<Vec<WorkspaceArchiveRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let rows = archive::computer_workspace_archives(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(rows)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn record_workspace_awake(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                if !archive::tracking_active(self.archive_policy()) {
                    return Ok(());
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                archive::record_workspace_awake(&mut tx.exec(), computer, now).await?;
                let wakeup = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wakeup).await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn record_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                if !archive::tracking_active(self.archive_policy()) {
                    return Ok(());
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                archive::record_computer_unassigned(&mut tx.exec(), computer, now).await?;
                let wakeup = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wakeup).await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn clear_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                if !archive::tracking_active(self.archive_policy()) {
                    return Ok(());
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                archive::clear_computer_unassigned(&mut tx.exec(), computer, now).await?;
                let wakeup = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wakeup).await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn record_workspace_activity(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                if !archive::tracking_active(self.archive_policy()) {
                    return Ok(false);
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                let updated =
                    archive::record_workspace_activity(&mut tx.exec(), computer, now).await?;
                let wakeup = if updated {
                    self.refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?
                } else {
                    ArchiveLedgerWakeup::default()
                };
                self.commit_archive_ledger(tx, wakeup).await?;
                Ok(updated)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn begin_workspace_archive(
        &self,
        computer: Id,
        now: i64,
        object_key: String,
    ) -> BoxFuture<'_, Result<Option<i64>, StoreError>> {
        Box::pin(async move {
            (async move {
                archive::validate_object_key(&object_key)?;
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                let generation =
                    archive::begin_workspace_archive(&mut tx.exec(), computer, now, &object_key)
                        .await?;
                let wakeup = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wakeup).await?;
                Ok(generation)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn set_workspace_archive_upload<'a>(
        &'a self,
        computer: Id,
        generation: i64,
        object_key: &'a str,
        upload_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                archive::validate_object_key(object_key)?;
                archive::validate_upload_id(upload_id)?;
                let object_key = object_key.to_owned();
                let upload_id = upload_id.to_owned();
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                let changed = archive::set_workspace_archive_upload(
                    &mut tx.exec(),
                    computer,
                    generation,
                    &object_key,
                    &upload_id,
                )
                .await?;
                tx.commit().await?;
                Ok(changed)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn defer_workspace_archive(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                if !archive::tracking_active(self.archive_policy()) {
                    return Ok(false);
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                let updated =
                    archive::defer_workspace_archive(&mut tx.exec(), computer, now).await?;
                let wakeup = if updated {
                    self.refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?
                } else {
                    ArchiveLedgerWakeup::default()
                };
                self.commit_archive_ledger(tx, wakeup).await?;
                Ok(updated)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn complete_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        object_key: String,
        sha256: String,
        bytes: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                let changed = archive::complete_workspace_archive(
                    &mut tx.exec(),
                    computer,
                    generation,
                    &object_key,
                    &sha256,
                    bytes,
                    now,
                )
                .await?;
                let wakeup = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wakeup).await?;
                Ok(changed)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn fail_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                let changed =
                    archive::fail_workspace_archive(&mut tx.exec(), computer, generation, now)
                        .await?;
                let wakeup = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wakeup).await?;
                Ok(changed)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn begin_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                let changed =
                    archive::begin_workspace_restore(&mut tx.exec(), computer, now).await?;
                let wakeup = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wakeup).await?;
                Ok(changed)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn complete_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                let changed =
                    archive::complete_workspace_restore(&mut tx.exec(), computer, now).await?;
                let wakeup = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wakeup).await?;
                Ok(changed)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn fail_workspace_restore(
        &self,
        computer: Id,
        bump_generation: bool,
        now: i64,
    ) -> BoxFuture<'_, Result<Option<WorkspaceArchiveRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                let changed =
                    archive::fail_workspace_restore(&mut tx.exec(), computer, bump_generation, now)
                        .await?;
                let wakeup = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wakeup).await?;
                Ok(changed)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn delete_computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                let changed =
                    archive::delete_computer_workspace_archive(&mut tx.exec(), computer).await?;
                let wakeup = self
                    .refresh_archive_wakeup_in_tx(&mut tx, context.as_ref(), Timestamp::now())
                    .await?;
                self.commit_archive_ledger(tx, wakeup).await?;
                Ok(changed)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn settle_archived_reset(
        &self,
        computer: Id,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                let deleted =
                    archive::delete_computer_workspace_archive(&mut tx.exec(), computer).await?;
                // Missing commands return `UnclaimedCommand` and roll back the
                // ledger delete with the transaction; already-settled commands are
                // a harmless no-op.
                auxiliary::settle_command(&mut tx.exec(), command, &result).await?;
                let wakeup = self
                    .refresh_archive_wakeup_in_tx(&mut tx, context.as_ref(), Timestamp::now())
                    .await?;
                self.commit_archive_ledger(tx, wakeup).await?;
                Ok(deleted)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn earliest_archive_due_at(&self) -> BoxFuture<'_, Result<Option<Timestamp>, StoreError>> {
        Box::pin(async move {
            (async move {
                let policy = self.archive_policy();
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let due =
                    archive::earliest_archive_due(&mut tx.exec(), policy, Timestamp::now()).await?;
                tx.commit().await?;
                Ok(due)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }
}

impl ProcessStore for PostgresStore {
    common_process_methods!();
}

impl DeferredWakeStore for PostgresStore {
    common_deferred_wake_read_methods!();

    fn upsert_deferred_wake(
        &self,
        row: deferred_wake::DeferredWakeRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.serialized_deferred_wake_mutator(
                move |mut exec| {
                    Box::pin(
                        async move { deferred_wake::upsert_deferred_wake(&mut exec, &row).await },
                    )
                },
                |()| true,
            )
            .await
            .map_err(StoreError::from)
        })
    }

    fn claim_due_deferred_wake(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        expected_due_at: neha::time::Timestamp,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Option<deferred_wake::DeferredWakeRow>, StoreError>> {
        Box::pin(async move {
            self.serialized_deferred_wake_mutator(
                move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::claim_due_deferred_wake(
                            &mut exec,
                            bot,
                            chat,
                            thread,
                            expected_due_at,
                            now,
                        )
                        .await
                    })
                },
                Option::is_some,
            )
            .await
            .map_err(StoreError::from)
        })
    }

    fn restore_claimed_deferred_wake(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        expected_due_at: neha::time::Timestamp,
        claimed_at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.serialized_deferred_wake_mutator(
                move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::restore_claimed_deferred_wake(
                            &mut exec,
                            bot,
                            chat,
                            thread,
                            expected_due_at,
                            claimed_at,
                        )
                        .await
                    })
                },
                |restored| *restored,
            )
            .await
            .map_err(StoreError::from)
        })
    }

    fn cancel_pending_deferred_wakes(
        &self,
        chat: Id,
        thread: Option<Id>,
        bot: Option<Id>,
        exclude_origin_run: Option<Id>,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            self.serialized_deferred_wake_mutator(
                move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::cancel_pending_deferred_wakes(
                            &mut exec,
                            chat,
                            thread,
                            bot,
                            exclude_origin_run,
                            now,
                        )
                        .await
                    })
                },
                |count| *count > 0,
            )
            .await
            .map_err(StoreError::from)
        })
    }

    fn reset_deferred_wakes_for_scope(
        &self,
        chat: Id,
        thread: Option<Id>,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            self.serialized_deferred_wake_mutator(
                move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::reset_deferred_wakes_for_scope(&mut exec, chat, thread).await
                    })
                },
                |count| *count > 0,
            )
            .await
            .map_err(StoreError::from)
        })
    }

    fn delete_deferred_wakes_for_chat(&self, chat: Id) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            self.serialized_deferred_wake_mutator(
                move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::delete_deferred_wakes_for_chat(&mut exec, chat).await
                    })
                },
                |count| *count > 0,
            )
            .await
            .map_err(StoreError::from)
        })
    }

    fn delete_deferred_wakes_for_bot(&self, bot: Id) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            self.serialized_deferred_wake_mutator(
                move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::delete_deferred_wakes_for_bot(&mut exec, bot).await
                    })
                },
                |count| *count > 0,
            )
            .await
            .map_err(StoreError::from)
        })
    }

    fn delete_deferred_wakes_for_user(&self, user: Id) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            self.serialized_deferred_wake_mutator(
                move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::delete_deferred_wakes_for_user(&mut exec, user).await
                    })
                },
                |count| *count > 0,
            )
            .await
            .map_err(StoreError::from)
        })
    }
}

impl ChannelStore for PostgresStore {
    common_channel_methods!();
}

impl UsageLedger for PostgresStore {
    common_usage_methods!();
}

impl RecordBackend for PostgresStore {
    common_record_backend_methods!();

    fn replay<'a>(
        &'a self,
        projection: &'a mut dyn Projection,
    ) -> BoxFuture<'a, Result<Seq, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_repeatable_read(&self.pool, self.space_id).await?;
                let cursor = replay_events(&mut tx.exec(), projection).await?;
                tx.commit().await?;
                Ok(cursor)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn reader(&self) -> StoreReader {
        StoreReader::from_backend(Arc::new(PostgresReader {
            pool: self.pool.clone(),
            space_id: self.space_id,
            read_batch_rows: Arc::clone(&self.read_batch_rows),
            _semaphore: Arc::clone(&self.semaphore),
        }))
    }

    fn space_scope(&self) -> &str {
        self.space_scope()
    }

    fn save_push_subscriptions(
        &self,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                #[cfg(any(test, feature = "test-support"))]
                let refuse_before_commit = self.refused_push_saves.swap(0, Ordering::SeqCst) != 0;
                #[cfg(not(any(test, feature = "test-support")))]
                let refuse_before_commit = false;
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                auxiliary::save_push_subscriptions(&mut tx.exec(), &subscriptions).await?;
                if refuse_before_commit {
                    return Err(SqlError::Corrupt(
                        "a test refused this Push subscription save before commit".to_owned(),
                    ));
                }
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn prune_events(
        &self,
        retention_days: u32,
        min_keep_events: i64,
        now: Timestamp,
    ) -> BoxFuture<'_, Result<PruneEventsReport, StoreError>> {
        Box::pin(async move {
            self.prune_events_inner(retention_days, min_keep_events, now)
                .await
                .map_err(StoreError::from)
        })
    }

    fn prune_expired_commands(
        &self,
        ttl_days: u32,
        now: Timestamp,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            self.prune_expired_commands_inner(ttl_days, now)
                .await
                .map_err(StoreError::from)
        })
    }

    fn invalidate_restored_credentials(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
                auxiliary::invalidate_restored_credentials_in(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn record_bytes(&self) -> BoxFuture<'_, Result<Option<u64>, StoreError>> {
        Box::pin(async move {
            (async move {
                let bytes: i64 = sqlx::query_scalar("SELECT pg_database_size(current_database())")
                    .fetch_one(&self.pool)
                    .await?;
                Ok(u64::try_from(bytes).ok())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn close(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move { self.close().await.map_err(StoreError::from) })
    }

    fn close_projected<'a>(
        &'a self,
        seq: Seq,
        next_wakeup_at: Option<Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            self.close_projected_with(seq, next_wakeup_at, false)
                .await
                .map_err(StoreError::from)
        })
    }

    fn close_projected_releasing_lease<'a>(
        &'a self,
        seq: Seq,
        next_wakeup_at: Option<Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            self.close_projected_with(seq, next_wakeup_at, true)
                .await
                .map_err(StoreError::from)
        })
    }

    fn settle_handoff(&self, now: Timestamp) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move { self.settle_handoff(now).await.map_err(StoreError::from) })
    }

    #[cfg(any(test, feature = "test-support"))]
    fn release(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move { self.lease.release().await.map_err(StoreError::from) })
    }
}

async fn initialize_metadata(
    pool: &PgPool,
    space_id: Id,
    lease: &SpaceLease,
) -> Result<String, SqlError> {
    let mut tx = begin_fenced(pool, space_id, lease).await?;
    let space_uuid = *space_id.as_uuid();
    sqlx::query(
        "INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 0) ON CONFLICT DO NOTHING",
    )
    .bind(space_uuid)
    .execute(tx.conn_mut())
    .await?;
    sqlx::query(
        "INSERT INTO meta (space_id, key, value) VALUES ($1, 'space_scope', $2) \
         ON CONFLICT DO NOTHING",
    )
    .bind(space_uuid)
    .bind(space_id.to_string())
    .execute(tx.conn_mut())
    .await?;
    let scope: String =
        sqlx::query_scalar("SELECT value FROM meta WHERE space_id = $1 AND key = 'space_scope'")
            .bind(space_uuid)
            .fetch_one(tx.conn_mut())
            .await?;
    if scope != space_id.to_string() {
        return Err(corrupt(
            "the database belongs to a different Space identity",
        ));
    }
    let global_minimum: i64 = sqlx::query_scalar("SELECT min_reader_version FROM neha_schema")
        .fetch_one(tx.conn_mut())
        .await?;
    let supported = crate::schema::build_schema_version();
    let minimum: Option<String> = sqlx::query_scalar(
        "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
    )
    .bind(space_uuid)
    .fetch_optional(tx.conn_mut())
    .await?;
    match minimum {
        Some(value) => {
            let found: i64 = value
                .parse()
                .map_err(|_| crate::schema::SchemaError::InvalidMinReaderVersion)?;
            if found > supported {
                return Err(crate::schema::SchemaError::ReaderTooNew { found, supported }.into());
            }
        }
        None => {
            if neha_record::projection::projection_markers_retired(Some(global_minimum)) {
                let last_seq_raw: i64 =
                    sqlx::query_scalar("SELECT last_seq FROM space_cursors WHERE space_id = $1")
                        .bind(space_uuid)
                        .fetch_one(tx.conn_mut())
                        .await?;
                let last_seq = Seq::from_i64(last_seq_raw).ok_or_else(|| {
                    crate::schema::SchemaError::Refused(
                        "the saved last_seq is unreadable".to_owned(),
                    )
                })?;
                let rows: Vec<(String, String)> = sqlx::query_as(
                    "SELECT key, value FROM meta \
                     WHERE space_id = $1 \
                       AND key IN ('floor_seq', 'projection_seq', 'rebuild_cursor')",
                )
                .bind(space_uuid)
                .fetch_all(tx.conn_mut())
                .await?;
                let mut floor_seq_raw: Option<String> = None;
                let mut projection_seq_raw: Option<String> = None;
                let mut rebuild_cursor: Option<String> = None;
                for (key, value) in rows {
                    match key.as_str() {
                        "floor_seq" => floor_seq_raw = Some(value),
                        "projection_seq" => projection_seq_raw = Some(value),
                        "rebuild_cursor" => rebuild_cursor = Some(value),
                        _ => {}
                    }
                }
                crate::schema::verify_pre_retirement_trust_markers(
                    last_seq,
                    floor_seq_raw.as_deref(),
                    projection_seq_raw.as_deref(),
                    rebuild_cursor.as_deref(),
                )?;
            }
            sqlx::query(
                "INSERT INTO meta (space_id, key, value) VALUES ($1, 'min_reader_version', $2)",
            )
            .bind(space_uuid)
            .bind(global_minimum.to_string())
            .execute(tx.conn_mut())
            .await?;
        }
    }
    tx.commit().await?;
    Ok(scope)
}

/// Loads a leased Space projection with startup's strict physical-continuity
/// proof by replaying committed events from sequence zero.
#[cfg(any(test, feature = "test-support"))]
pub async fn load_projection(pool: &PgPool, space_id: Id) -> Result<(ReplayState, Seq), SqlError> {
    let mut tx = ScopedPgTx::begin_repeatable_read(pool, space_id).await?;
    let last = auxiliary::read_last_seq(&mut tx.exec()).await?;
    let floor_seq = auxiliary::read_floor_seq(&mut tx.exec()).await?;
    if floor_seq > Seq::ZERO {
        return Err(corrupt(format!(
            "cannot replay Space from seq0 after event pruning (floor_seq={})",
            floor_seq.as_i64()
        )));
    }
    let shape = sqlx::query(
        "SELECT COUNT(*) AS event_count, MIN(seq) AS min_seq, MAX(seq) AS max_seq \
         FROM events WHERE space_id = $1",
    )
    .bind(*space_id.as_uuid())
    .fetch_one(tx.conn_mut())
    .await?;
    projection_metadata::verify_event_continuity(
        last,
        floor_seq,
        shape.try_get("event_count")?,
        shape.try_get("min_seq")?,
        shape.try_get("max_seq")?,
    )?;
    let mut state = ReplayState::default();
    let mut cursor = Seq::ZERO;
    while cursor < last {
        let page = reads::read_raw_events_from(&mut tx.exec(), cursor, PAGE_SIZE).await?;
        if page.next <= cursor {
            return Err(corrupt("record replay made no progress"));
        }
        let next_cursor = page.next;
        let events = page.into_events_until(cursor, last)?;
        state.apply_batch(&events).map_err(SqlError::Corrupt)?;
        cursor = next_cursor;
    }
    if cursor != last {
        return Err(corrupt(format!(
            "record replay ended at {cursor:?}, expected last_seq {last:?}"
        )));
    }
    tx.commit().await?;
    state.prune_finished_replay_state();
    Ok((state, last))
}

/// Reads a cold Space projection from one consistent PostgreSQL snapshot.
/// Concurrent appends may commit after this snapshot; they are observed on the
/// next cold read rather than being misclassified as record corruption.
pub async fn read_projection_with_cursor(
    pool: &PgPool,
    space_id: Id,
) -> Result<(ReplayState, Seq), SqlError> {
    let mut tx = ScopedPgTx::begin_repeatable_read(pool, space_id).await?;
    let floor_seq = auxiliary::read_floor_seq(&mut tx.exec()).await?;
    if floor_seq > Seq::ZERO {
        return Err(corrupt(format!(
            "cannot replay Space from seq0 after event pruning (floor_seq={})",
            floor_seq.as_i64()
        )));
    }
    let mut state = ReplayState::default();
    let mut cursor = Seq::ZERO;
    loop {
        let page = reads::read_events_from(&mut tx.exec(), cursor, PAGE_SIZE).await?;
        state.apply_batch(&page.events).map_err(SqlError::Corrupt)?;
        if page.next <= cursor {
            break;
        }
        cursor = page.next;
    }
    tx.commit().await?;
    state.prune_finished_replay_state();
    Ok((state, cursor))
}

/// Runs full offline event-continuity and projection verification for one Space
/// inside a read-only repeatable-read PostgreSQL snapshot.
pub async fn verify_space(
    pool: &PgPool,
    space_id: Id,
) -> Result<projection_metadata::SpaceVerifyReport, SqlError> {
    verify_space_inner(pool, space_id, false).await
}

async fn verify_space_inner(
    pool: &PgPool,
    space_id: Id,
    allow_uninitialized: bool,
) -> Result<projection_metadata::SpaceVerifyReport, SqlError> {
    let mut tx = ScopedPgTx::begin_repeatable_read(pool, space_id).await?;
    let space_uuid = *space_id.as_uuid();
    let has_cursor: Option<i64> =
        sqlx::query_scalar("SELECT last_seq FROM space_cursors WHERE space_id = $1")
            .bind(space_uuid)
            .fetch_optional(tx.conn_mut())
            .await?;
    if has_cursor.is_none() {
        let has_rows: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM events WHERE space_id = $1) \
                 OR EXISTS(SELECT 1 FROM meta WHERE space_id = $1)",
        )
        .bind(space_uuid)
        .fetch_one(tx.conn_mut())
        .await?;
        tx.commit().await?;
        if has_rows {
            return Err(corrupt(format!(
                "Space {space_id} is missing its space_cursors row despite having events or meta rows"
            )));
        }
        if allow_uninitialized {
            return Ok(projection_metadata::SpaceVerifyReport {
                last_seq: 0,
                floor_seq: 0,
                event_count: 0,
                min_seq: None,
                max_seq: None,
                pruned_residue_count: 0,
                status: "uninitialized".to_owned(),
            });
        }
        return Err(corrupt(format!(
            "Space {space_id} has no space_cursors row (uninitialized or purged)"
        )));
    }
    let report = projection_metadata::verify_space_record(&mut tx.exec()).await?;
    tx.commit().await?;
    Ok(report)
}

/// Verifies either one specified Space or every Space registered in
/// `host_spaces` using an existing PostgreSQL pool.
///
/// Per-Space errors are returned alongside their Space IDs so a multi-Space
/// scan reports every failure rather than short-circuiting on the first one.
pub async fn verify_database_on_pool(
    pool: &PgPool,
    space: Option<Id>,
) -> Result<Vec<(Id, Result<projection_metadata::SpaceVerifyReport, SqlError>)>, SqlError> {
    let (spaces, allow_uninitialized) = if let Some(space_id) = space {
        (vec![space_id], false)
    } else {
        let mut conn = pool.acquire().await?;
        let has_host_spaces = crate::postgres::schema::table_exists(&mut conn, "host_spaces")
            .await
            .map_err(|error| SqlError::Corrupt(error.to_string()))?;
        drop(conn);
        if !has_host_spaces {
            return Err(SqlError::Corrupt(
                "host_spaces table not found; pass --space <SPACE_ID> to verify one Space"
                    .to_owned(),
            ));
        }
        let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM host_spaces ORDER BY id")
            .fetch_all(pool)
            .await?;
        let parsed = ids
            .into_iter()
            .map(|raw| {
                raw.parse::<Id>().map_err(|error| {
                    SqlError::Corrupt(format!(
                        "host_spaces contains invalid Space id {raw:?}: {error}"
                    ))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        (parsed, true)
    };
    let mut reports = Vec::with_capacity(spaces.len());
    for space_id in spaces {
        let outcome = verify_space_inner(pool, space_id, allow_uninitialized).await;
        reports.push((space_id, outcome));
    }
    Ok(reports)
}

/// Verifies either one specified Space or every Space registered in
/// `host_spaces` on a PostgreSQL deployment.
pub async fn verify_database(
    url: &str,
    space: Option<Id>,
) -> Result<Vec<(Id, Result<projection_metadata::SpaceVerifyReport, SqlError>)>, SqlError> {
    let pool = crate::postgres::build_pool(url, None)
        .await
        .map_err(|error| SqlError::Corrupt(format!("cannot connect to PostgreSQL: {error}")))?;
    let result = verify_database_on_pool(&pool, space).await;
    pool.close().await;
    result
}

/// Reads a cold Space projection without taking its writer lease.
pub async fn read_projection(pool: &PgPool, space_id: Id) -> Result<ReplayState, SqlError> {
    read_projection_with_cursor(pool, space_id)
        .await
        .map(|(state, _)| state)
}

const PURGE_BATCH_SIZE: i64 = RETENTION_DELETE_BATCH_SIZE;
const PURGE_BATCH_SIZE_I32: i32 = RETENTION_DELETE_BATCH_SIZE as i32;

/// Small control/metadata tables removed in the final fenced purge transaction
/// once every bulk data table has been drained.
const PURGE_FINAL_CONTROL_TABLES: [&str; 5] = [
    "meta",
    "space_cursors",
    "space_master_keys",
    "space_next_wakeups",
    "space_worker_cleanups",
];

async fn assert_purge_tombstone(
    tx: &mut ScopedPgTx,
    space_uuid: uuid::Uuid,
    purge_token: i64,
) -> Result<(), SqlError> {
    let still_tombstoned: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM space_leases \
         WHERE space_id = $1 AND owner_pod_id IS NULL \
           AND draining = true AND fencing_token = $2 \
         FOR SHARE",
    )
    .bind(space_uuid)
    .bind(purge_token)
    .fetch_optional(tx.conn_mut())
    .await?;
    if still_tombstoned.is_none() {
        return Err(SqlError::AlreadyOwned);
    }
    Ok(())
}

/// Removes every persistent row for one cold Space in bounded 5,000-row
/// transactions behind a committed `draining = true` fencing tombstone.
///
/// The `space_leases` fencing tombstone survives the purge so late fenced
/// writes from an expired owner can never resurrect rows; if the purge crashes
/// mid-way, retrying resumes cleanly and drains all remaining rows.
pub async fn purge(pool: &PgPool, space_id: Id) -> Result<(), SqlError> {
    let space_uuid = *space_id.as_uuid();

    // TX 1: verify no live owner, commit the draining fencing tombstone, and
    // snapshot any retired Space tables present in the active schema.
    let (purge_token, existing_retired) = {
        let mut tx = ScopedPgTx::begin_space_tx(pool, space_id).await?;
        let lease =
            sqlx::query("SELECT owner_pod_id FROM space_leases WHERE space_id = $1 FOR UPDATE")
                .bind(space_uuid)
                .fetch_optional(tx.conn_mut())
                .await?;
        if let Some(row) = lease {
            let owner: Option<uuid::Uuid> = row.try_get("owner_pod_id")?;
            if let Some(owner) = owner {
                let live: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT last_heartbeat >= now() - interval '{CLUSTER_LEASE_TTL_SECS} seconds' \
                     FROM cluster_nodes WHERE pod_id = $1",
                )))
                .bind(owner)
                .fetch_optional(tx.conn_mut())
                .await?;
                if live.unwrap_or(false) {
                    return Err(SqlError::AlreadyOwned);
                }
            }
        }
        let purge_token: i64 = sqlx::query_scalar(
            "INSERT INTO space_leases (space_id, fencing_token, draining) VALUES ($1, 1, true) \
             ON CONFLICT(space_id) DO UPDATE SET owner_id = NULL, owner_pod_id = NULL, \
             draining = true, heartbeat_at = NULL, \
             fencing_token = space_leases.fencing_token + 1 \
             RETURNING fencing_token",
        )
        .bind(space_uuid)
        .fetch_one(tx.conn_mut())
        .await?;
        let existing_retired =
            crate::postgres::existing_tables(tx.conn_mut(), &crate::postgres::RETIRED_SPACE_TABLES)
                .await
                .map_err(|error| SqlError::Corrupt(error.to_string()))?;
        tx.commit().await?;
        (purge_token, existing_retired)
    };

    // Phase 2: drain `events` in bounded batches via the SECURITY DEFINER guard.
    loop {
        let mut tx = ScopedPgTx::begin_space_tx(pool, space_id).await?;
        assert_purge_tombstone(&mut tx, space_uuid, purge_token).await?;
        let deleted: i64 = sqlx::query_scalar("SELECT neha_purge_space_events_batch($1, $2)")
            .bind(space_uuid)
            .bind(PURGE_BATCH_SIZE_I32)
            .fetch_one(tx.conn_mut())
            .await?;
        tx.commit().await?;
        if deleted < PURGE_BATCH_SIZE {
            break;
        }
        tokio::task::yield_now().await;
    }

    // Phase 3: drain all bulk Space tables and any existing retired tables in
    // bounded ctid batches, re-verifying the fencing tombstone per batch.
    let bulk_tables = purge_tables()
        .filter(|table| *table != "events" && !PURGE_FINAL_CONTROL_TABLES.contains(table))
        .chain(
            crate::postgres::RETIRED_SPACE_TABLES
                .iter()
                .copied()
                .filter(|table| existing_retired.iter().any(|name| name == table)),
        );
    for table in bulk_tables {
        let delete_sql = format!(
            "DELETE FROM {table} \
             WHERE space_id = $1 AND ctid IN ( \
               SELECT ctid FROM {table} WHERE space_id = $1 LIMIT $2 \
             )"
        );
        loop {
            let mut tx = ScopedPgTx::begin_space_tx(pool, space_id).await?;
            assert_purge_tombstone(&mut tx, space_uuid, purge_token).await?;
            let deleted = sqlx::query(sqlx::AssertSqlSafe(delete_sql.as_str()))
                .bind(space_uuid)
                .bind(PURGE_BATCH_SIZE)
                .execute(tx.conn_mut())
                .await?
                .rows_affected();
            tx.commit().await?;
            if deleted < PURGE_BATCH_SIZE as u64 {
                break;
            }
            tokio::task::yield_now().await;
        }
    }

    // Phase 4: remove the small control/metadata rows in one final fenced
    // transaction while leaving `space_leases` intact as the fencing tombstone.
    let mut tx = ScopedPgTx::begin_space_tx(pool, space_id).await?;
    assert_purge_tombstone(&mut tx, space_uuid, purge_token).await?;
    for table in PURGE_FINAL_CONTROL_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE space_id = $1"
        )))
        .bind(space_uuid)
        .execute(tx.conn_mut())
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub fn purge_tables() -> impl Iterator<Item = &'static str> {
    // The fencing tombstone is written before the purge and must survive it.
    SPACE_TABLES
        .iter()
        .copied()
        .filter(|table| *table != "space_leases")
}

async fn read_task_created_origin(
    pool: &PgPool,
    space_id: Id,
    task: Id,
) -> Result<Option<neha_record::store::TaskCreatedOrigin>, SqlError> {
    let mut tx = ScopedPgTx::begin_read(pool, space_id).await?;
    let origin = reads::read_task_created_origin(&mut tx.exec(), task).await?;
    tx.commit().await?;
    Ok(origin)
}

async fn read_last_run_locale(
    pool: &PgPool,
    space_id: Id,
    chat: Id,
    acting: Id,
) -> Result<Option<String>, SqlError> {
    let mut tx = ScopedPgTx::begin_read(pool, space_id).await?;
    let locale = reads::read_last_run_locale(&mut tx.exec(), chat, acting).await?;
    tx.commit().await?;
    Ok(locale)
}

async fn read_events(
    pool: &PgPool,
    space_id: Id,
    cursor: Seq,
    limit: usize,
) -> Result<EventPage, SqlError> {
    let mut tx = ScopedPgTx::begin_read(pool, space_id).await?;
    let page = reads::read_events_from(&mut tx.exec(), cursor, limit).await?;
    tx.commit().await?;
    Ok(page)
}

async fn read_total_file_bytes(pool: &PgPool, space_id: Id) -> Result<u64, SqlError> {
    let mut tx = ScopedPgTx::begin_read(pool, space_id).await?;
    let total = reads::total_file_bytes(&mut tx.exec()).await?;
    tx.commit().await?;
    Ok(total)
}

async fn read_routing(pool: &PgPool, space_id: Id, ids: &RoutingIds) -> Result<Routing, SqlError> {
    let mut tx = ScopedPgTx::begin_repeatable_read(pool, space_id).await?;
    let routing = reads::read_routing(&mut tx.exec(), ids).await?;
    tx.commit().await?;
    Ok(routing)
}

#[cfg(test)]
async fn read_projection_snapshot(
    pool: &PgPool,
    space_id: Id,
    request: ReadRequest,
) -> Result<ReadResponse, SqlError> {
    read_projection_snapshot_with_batch(
        pool,
        space_id,
        request,
        neha_record::store::read::READ_BATCH_ROWS,
    )
    .await
}

async fn read_projection_snapshot_with_batch(
    pool: &PgPool,
    space_id: Id,
    request: ReadRequest,
    batch_rows: usize,
) -> Result<ReadResponse, SqlError> {
    let mut tx = ScopedPgTx::begin_repeatable_read(pool, space_id).await?;
    let response =
        reads::read_projection_snapshot_with_batch(&mut tx.exec(), request, batch_rows).await?;
    tx.commit().await?;
    Ok(response)
}

async fn read_cold(
    pool: &PgPool,
    space_id: Id,
    request: ColdReadRequest,
) -> Result<ColdReadBatch, ColdReadError> {
    let mut tx = ScopedPgTx::begin_repeatable_read(pool, space_id)
        .await
        .map_err(|error| ColdReadError::Store(StoreError::Database(error.to_string())))?;
    let batch = reads::read_cold(&mut tx.exec(), request).await?;
    tx.commit()
        .await
        .map_err(|error| ColdReadError::Store(StoreError::Database(error.to_string())))?;
    Ok(batch)
}

/// Reads every physical record row, retaining unknown presentation kinds as
/// `None` so rebuild and migration can validate sequence continuity before
/// skipping them.
pub async fn read_raw_events_from(
    connection: &mut PgConnection,
    space_id: Id,
    cursor: Seq,
    limit: usize,
) -> Result<RawEventPage, SqlError> {
    let uuid = *space_id.as_uuid();
    set_space_config(connection, uuid).await?;
    let mut exec = DbExec::Postgres {
        conn: connection,
        space_id: Some(uuid),
    };
    reads::read_raw_events_from(&mut exec, cursor, limit).await
}

/// Rebuilds the target read models inside the offline migration's single
/// transaction. The normal entity/projection writers and CommitPlan pipeline
/// are the only source of cache rows; no source cache is copied.
pub async fn rebuild_projections_in_transaction(
    transaction: &mut PgConnection,
    space_id: Id,
) -> Result<(), SqlError> {
    let uuid = *space_id.as_uuid();
    set_space_config(transaction, uuid).await?;
    let mut exec = DbExec::Postgres {
        conn: transaction,
        space_id: Some(uuid),
    };
    projection_metadata::rebuild_projections_in_tx(&mut exec).await?;
    Ok(())
}

/// Rebuilds the schema 69 `bot_usage_totals` and `bot_usage_cost_totals`
/// summary tables inside the offline migration/import transaction.
///
/// `bot_usage_totals` is rebuilt from the copied `runs`; `bot_usage_cost_totals`
/// is rebuilt from `usage_records` (empty after an export/import, which strips
/// the billing ledger). Calling it after
/// [`rebuild_projections_in_transaction`] is idempotent: both helpers replace
/// the summary rows for this Space.
pub async fn rebuild_usage_totals_in_transaction(
    transaction: &mut PgConnection,
    space_id: Id,
) -> Result<(), SqlError> {
    let uuid = *space_id.as_uuid();
    set_space_config(transaction, uuid).await?;
    let mut exec = DbExec::Postgres {
        conn: transaction,
        space_id: Some(uuid),
    };
    projection_metadata::rebuild_usage_totals_in_tx(&mut exec).await?;
    Ok(())
}

fn timestamp_from_micros(now: i64) -> Timestamp {
    Timestamp::from_microseconds(now).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// Reads the Space's persisted wakeup inside an already scoped transaction.
async fn persisted_wakeup_in_tx(exec: &mut DbExec<'_>) -> Result<Option<Timestamp>, SqlError> {
    let mut q = exec.sql();
    q.push("SELECT next_due_at FROM space_next_wakeups")
        .where_space_only();
    match exec.fetch_optional(q).await? {
        Some(row) => Ok(Timestamp::from_microseconds(row.get_i64("next_due_at")?)),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod runtime_read_tests;
