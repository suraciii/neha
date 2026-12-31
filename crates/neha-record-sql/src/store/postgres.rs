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
mod tests {
    use super::SqlError;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use crate::schema::SCHEMA_VERSION;
    use neha::record::{Author, EventDraft, EventKind};
    use neha::seq::Seq;
    use serde_json::json;
    use tokio::sync::Notify;
    use uuid::Uuid;

    use super::*;
    use crate::postgres::lease::{
        expire_lease_for_test, fencing_token_for_test, stop_heartbeat_for_test,
    };
    use crate::postgres::{drop_test_schema, test_admin_pool, test_pool, test_pool_shared_space};

    async fn open_record(pool: PgPool, space: Id) -> Arc<PostgresStore> {
        Arc::new(PostgresStore::open(pool, space).await.unwrap())
    }

    async fn persisted_wakeup(pool: &PgPool, space: Id) -> Option<Timestamp> {
        crate::postgres::cluster::next_wakeup(pool, space)
            .await
            .unwrap()
    }

    /// Appends a minimal valid Space with one far-future Automation.
    async fn append_standing_setup(
        record: &crate::store::ProjectedStore,
        owner: Id,
        computer: Id,
        bot: Id,
        chat: Id,
        work: Id,
        due: Timestamp,
    ) {
        record
            .append(AppendRequest::new(
                Id::new(),
                "archive-open:setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp/workspace"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        json!({
                            "work": work,
                            "bot": bot,
                            "conversation": chat,
                            "creator": owner,
                            "name": "Later",
                            "prompt": "check",
                            "trigger": {"kind": "schedule", "at": due},
                            "time_zone": "UTC",
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
    }

    async fn insert_standing_seed(
        pool: &PgPool,
        space: Id,
        work: Id,
        seed: &crate::store::read::automation_baseline_fixture::Seed,
    ) {
        let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
        if seed.legacy {
            sqlx::query(
                "INSERT INTO runs (\
                 space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
                 quiet, standing_work_id, standing_scheduled_at, status, seq, usage_seq, \
                 cwd_writable, usage_uncached_input, usage_cache_read, usage_cache_write, \
                 usage_output, usage_reasoning, usage_web_search_requests, steps_json, plan_json\
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'automation', $8, $9, $10, $11, \
                 $12, 0, 0, 0, 0, 0, 0, 0, 0, '[]', '[]')",
            )
            .bind(*space.as_uuid())
            .bind(seed.run.to_string())
            .bind(Id::new().to_string())
            .bind(Id::new().to_string())
            .bind(Id::new().to_string())
            .bind(Id::new().to_string())
            .bind(Id::new().to_string())
            .bind(seed.quiet)
            .bind(work.to_string())
            .bind(seed.scheduled_at)
            .bind(seed.status)
            .bind(seed.seq)
            .execute(tx.conn_mut())
            .await
            .unwrap();
        } else {
            sqlx::query(
                "INSERT INTO runs (\
                 space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
                 quiet, standing_work_id, standing_scheduled_at, standing_command, \
                 standing_interval, standing_generation, standing_manual, status, seq, \
                 usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                 usage_cache_write, usage_output, usage_reasoning, usage_web_search_requests, steps_json, \
                 plan_json\
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'automation', $8, $9, $10, $11, \
                 $12, $13, $14, $15, $16, 0, 0, 0, 0, 0, 0, 0, 0, '[]', '[]')",
            )
            .bind(*space.as_uuid())
            .bind(seed.run.to_string())
            .bind(Id::new().to_string())
            .bind(Id::new().to_string())
            .bind(Id::new().to_string())
            .bind(Id::new().to_string())
            .bind(Id::new().to_string())
            .bind(seed.quiet)
            .bind(work.to_string())
            .bind(seed.scheduled_at)
            .bind(seed.command)
            .bind(seed.interval)
            .bind(seed.generation)
            .bind(seed.manual)
            .bind(seed.status)
            .bind(seed.seq)
            .execute(tx.conn_mut())
            .await
            .unwrap();
        }
        for (index, shell_json) in seed.action_shells.iter().enumerate() {
            sqlx::query(
                "INSERT INTO run_actions (\
                 space_id, action_id, run_id, step, seq, tool, arguments_json, finished, status, \
                 output, shell_json, truncated, omitted_bytes\
                 ) VALUES ($1, $2, $3, $4, $5, 'shell', '{}', 1, 'succeeded', '', $6, 0, 0)",
            )
            .bind(*space.as_uuid())
            .bind(Id::new().to_string())
            .bind(seed.run.to_string())
            .bind(i32::try_from(index + 1).unwrap())
            .bind(seed.seq + i64::try_from(index).unwrap())
            .bind(shell_json.as_deref())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        }
        if let Some(outcome) = &seed.outcome_json {
            sqlx::query(
                "INSERT INTO standing_firings \
                 (space_id, work_id, scheduled_at, fired_at, outcome_json, run_id) \
                 VALUES ($1, $2, $3, 0, $4, $5)",
            )
            .bind(*space.as_uuid())
            .bind(work.to_string())
            .bind(seed.firing_scheduled_at)
            .bind(outcome)
            .bind(seed.firing_run_id.map(|id| id.to_string()))
            .execute(tx.conn_mut())
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
    }

    async fn insert_standing_fixture(
        pool: &PgPool,
        space: Id,
        fixture: &crate::store::read::automation_baseline_fixture::Fixture,
    ) {
        for seed in &fixture.seeds {
            insert_standing_seed(pool, space, fixture.work, seed).await;
        }
    }

    async fn automation_stdout(
        pool: &PgPool,
        space: Id,
        request: AutomationBaselineRequest,
    ) -> Option<String> {
        read_projection_snapshot(pool, space, ReadRequest::AutomationBaseline(request))
            .await
            .unwrap()
            .automation_baseline()
            .unwrap()
            .map(|shell| shell.stdout)
    }

    #[tokio::test]
    async fn postgres_standing_baseline_is_space_scoped_and_legacy_safe() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let other_space = Id::new();
        let fixture = crate::store::read::automation_baseline_fixture::contract_fixture();
        insert_standing_fixture(&pool, other_space, &fixture).await;
        assert_eq!(
            automation_stdout(&pool, space, fixture.request(100, false)).await,
            None,
            "another Space's baseline is invisible through the runtime RLS role"
        );

        for fixture in [
            crate::store::read::automation_baseline_fixture::legacy_fixture(),
            crate::store::read::automation_baseline_fixture::mixed_legacy_fixture(),
            crate::store::read::automation_baseline_fixture::malformed_fixture(false),
            crate::store::read::automation_baseline_fixture::malformed_fixture(true),
        ] {
            insert_standing_fixture(&pool, space, &fixture).await;
            assert_eq!(
                automation_stdout(&pool, space, fixture.request(100, false)).await,
                None
            );
        }
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_search_across_bind_chunks_keeps_global_order_and_limit() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let chats = (0..=PG_SEARCH_CHAT_CHUNK)
            .map(|_| Id::new())
            .collect::<Vec<_>>();
        let oldest = Id::new();
        let newest = Id::new();
        let middle = Id::new();
        let author = json!({"kind": "user", "id": Id::new()}).to_string();
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
        for (message, chat, seq) in [
            (oldest, chats[0], 10_i64),
            (newest, chats[PG_SEARCH_CHAT_CHUNK], 30_i64),
            (middle, chats[1], 20_i64),
        ] {
            sqlx::query(
                "INSERT INTO messages \
                 (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted) \
                 VALUES ($1, $2, $3, $4, 'needle', 'needle', 0, $5, '[]', '[]', 0, 0)",
            )
            .bind(*space.as_uuid())
            .bind(message.to_string())
            .bind(chat.to_string())
            .bind(&author)
            .bind(seq)
            .execute(tx.conn_mut())
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        let reader = PostgresReader::new((*pool).clone(), space);
        let response = reader
            .projection_read(ReadRequest::SearchMessages(MessageSearch {
                query: "needle".to_owned(),
                chats,
                files_only: false,
                since: None,
                until: None,
                before: None,
                limit: 2,
            }))
            .await
            .unwrap();
        let rows = response.search_messages().unwrap();
        assert_eq!(
            rows.iter().map(|row| row.id).collect::<Vec<_>>(),
            [newest, middle]
        );
        drop(reader);
        pool.close().await;
    }

    #[test]
    fn purge_deletes_the_shared_catalog_except_the_fencing_tombstone() {
        assert!(SPACE_TABLES.contains(&"space_leases"));
        let tables: Vec<_> = purge_tables().collect();
        assert_eq!(tables.len(), SPACE_TABLES.len() - 1);
        assert!(!tables.contains(&"space_leases"));
        assert!(tables.contains(&"space_next_wakeups"));
        for table in crate::schema::V37_TABLES {
            assert!(tables.contains(&table), "purge lost {table}");
        }
        for table in crate::schema::V38_TABLES {
            assert!(tables.contains(&table), "purge lost {table}");
        }
        for table in crate::schema::V38_PROJECTION_TABLES {
            assert!(tables.contains(&table), "purge lost {table}");
        }
    }

    fn event() -> EventDraft {
        EventDraft::new(
            EventKind::InvitationChanged,
            Author::User(Id::new()),
            json!({}),
        )
    }

    async fn append_events(store: &PostgresStore, count: usize) {
        for _ in 0..count {
            store
                .append(AppendRequest::new(
                    Id::new(),
                    "postgres:test",
                    vec![event()],
                ))
                .await
                .unwrap();
        }
    }

    async fn insert_routing_run(pool: &PgPool, space: Id, run: Id, chat: Id, title: Option<&str>) {
        let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
        sqlx::query(
            "INSERT INTO runs (\
                 space_id, run_id, chat_id, thread_id, bot_id, acting_id, command_id,\
                 message_id, origin, quiet, status, seq, usage_seq, cwd_writable,\
                 usage_uncached_input, usage_cache_read, usage_cache_write, usage_output,\
                 usage_reasoning, usage_web_search_requests, steps_json, plan_json, delivered,\
                 subagent_title\
              ) VALUES (\
                  $1, $2, $3, NULL, $4, $5, $6, $7, 'user', 0, 'running', 1, 0, 0,\
                  0, 0, 0, 0, 0, 0, '[]', '[]', 0, $8\
             )",
        )
        .bind(*space.as_uuid())
        .bind(run.to_string())
        .bind(chat.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(title)
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    #[tokio::test]
    async fn postgres_history_snapshot_is_repeatable_read_and_rls_scoped() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        use crate::store::ProjectedStore;
        use crate::store::read::{history_fixture_events, history_update_events};

        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let store = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let projected =
            ProjectedStore::open_with_clock(store, std::sync::Arc::new(crate::store::SystemClock))
                .await
                .unwrap();
        let (events, fixture) = history_fixture_events();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "history:fixture".to_owned(),
                events,
            ))
            .await
            .unwrap();
        let request = {
            let shared = projected.shared_state();
            let state = shared.read().unwrap();
            let mut request = HistoryRequest::for_run(
                state.runs.get(&fixture.run).expect("the fixture Run"),
                &state,
            );
            request.cutoff = Seq::from_i64(100).unwrap();
            request.include_subagent_catalog = true;
            request
        };

        let mut tx = ScopedPgTx::begin_repeatable_read(&pool, space)
            .await
            .unwrap();
        let hook_store = Arc::clone(&projected);
        let hook_fixture = fixture.clone();
        let mut hook = move || -> BoxFuture<'static, ()> {
            let store = Arc::clone(&hook_store);
            let fixture = hook_fixture.clone();
            Box::pin(async move {
                let (content, subagent) = history_update_events(&fixture);
                store
                    .append(AppendRequest::new(
                        Id::new(),
                        "history:update:content".to_owned(),
                        content,
                    ))
                    .await
                    .unwrap();
                store
                    .append(AppendRequest::new(
                        Id::new(),
                        "history:update:subagent".to_owned(),
                        subagent,
                    ))
                    .await
                    .unwrap();
            })
        };
        let snapshot = reads::read_history_snapshot(&mut tx.exec(), request.clone(), &mut hook)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        assert_eq!(snapshot.messages.len(), 1);
        assert_eq!(snapshot.messages[0].text, "before");
        assert!(snapshot.files.is_empty());
        assert!(snapshot.compactions.is_empty());
        assert_eq!(snapshot.runs.len(), 1);
        assert!(snapshot.run(fixture.child).is_none());

        let fresh = projected
            .record()
            .reader()
            .history_snapshot(request.clone())
            .await
            .unwrap();
        assert_eq!(fresh.messages.len(), 2);
        assert!(fresh.files.contains_key(&(fixture.file, fixture.chat)));
        assert_eq!(fresh.compactions.len(), 1);
        assert!(fresh.run(fixture.child).is_some());

        let wrong_space = PostgresReader::new((*pool).clone(), Id::new());
        assert!(
            wrong_space
                .projection_read(ReadRequest::HistorySnapshot(request))
                .await
                .is_err()
        );
        projected.checkpoint().await.unwrap();
    }

    #[tokio::test]
    async fn postgres_subagent_history_index_is_additive() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let before: i64 = sqlx::query_scalar("SELECT version FROM neha_schema")
            .fetch_one(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX runs_subagent_history")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX runs_history")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX runs_subagent_thread")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX runs_active_bot")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX runs_pending_delivery")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX runs_active_subagent")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX runs_standing_active")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX runs_standing_quiet")
            .execute(&admin)
            .await
            .unwrap();
        crate::postgres::initialize(&admin).await.unwrap();
        let after: i64 = sqlx::query_scalar("SELECT version FROM neha_schema")
            .fetch_one(&admin)
            .await
            .unwrap();
        assert_eq!(after, before);
        let definition: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() \
               AND indexname = 'runs_subagent_history'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(definition.contains("subagent, chat_id, bot_id, acting_id, seq DESC"));
        let history: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'runs_history'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(history.contains("COALESCE(started_seq, seq) DESC"));
        let thread: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'runs_subagent_thread'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(thread.contains("chat_id, thread_id, bot_id, acting_id, subagent, seq DESC"));
        for (index, predicate) in [
            ("runs_active_bot", "subagent IS NULL"),
            ("runs_pending_delivery", "delivered = 0"),
            ("runs_active_subagent", "subagent IS NOT NULL"),
            ("runs_standing_active", "standing_work"),
            ("runs_standing_quiet", "quiet = 1"),
        ] {
            let definition: String = sqlx::query_scalar(
                "SELECT indexdef FROM pg_indexes \
                 WHERE schemaname = current_schema() AND indexname = $1",
            )
            .bind(index)
            .fetch_one(&admin)
            .await
            .unwrap();
            assert!(
                definition.contains(predicate),
                "{index} keeps its partial predicate: {definition}"
            );
        }
        admin.close().await;
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    fn spawn_append(
        store: Arc<PostgresStore>,
        fingerprint: &'static str,
        waiting: Arc<AtomicUsize>,
        changed: Arc<Notify>,
    ) -> tokio::task::JoinHandle<Result<AppendResult, StoreError>> {
        tokio::spawn(async move {
            waiting.fetch_add(1, Ordering::SeqCst);
            changed.notify_one();
            store
                .append(AppendRequest::new(Id::new(), fingerprint, vec![event()]))
                .await
                .map_err(Into::into)
        })
    }

    async fn wait_for_writers(waiting: &AtomicUsize, changed: &Notify, expected: usize) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = changed.notified();
                if waiting.load(Ordering::SeqCst) >= expected {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("writers did not reach the write lock");
    }

    #[tokio::test]
    async fn event_reads_wait_for_the_space_fairness_permit() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL read fairness test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let store = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let semaphore = space_semaphore(space);
        let held = semaphore
            .clone()
            .acquire_many_owned(semaphore.available_permits() as u32)
            .await
            .unwrap();
        let mut reading = tokio::spawn({
            let store = store.clone();
            async move { store.events_from(Seq::ZERO, 1).await }
        });

        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut reading)
                .await
                .is_err(),
            "an event read must not bypass the per-Space semaphore"
        );
        drop(held);
        tokio::time::timeout(Duration::from_secs(2), reading)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn close_releases_the_lease_while_business_permits_are_saturated() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL close fairness test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let semaphore = space_semaphore(space);
        let held = semaphore
            .clone()
            .acquire_many_owned(semaphore.available_permits() as u32)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), store.close())
            .await
            .expect("close must not wait for a business permit")
            .unwrap();
        drop(held);
        let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
        let owner: Option<Uuid> =
            sqlx::query_scalar("SELECT owner_pod_id FROM space_leases WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
        tx.commit().await.unwrap();
        assert!(owner.is_none(), "close released the Space lease");
    }

    #[tokio::test]
    async fn routing_reads_requested_rows_and_is_rls_scoped() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL routing test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let other_space = Id::new();
        let run = Id::new();
        let chat = Id::new();
        let other_chat = Id::new();
        let approval = Id::new();
        let task = Id::new();
        let page = Id::new();
        let owner = Id::new();
        let group = Id::new();
        let other_owner = Id::new();
        let other_group = Id::new();
        insert_routing_run(&pool, space, run, chat, Some("Research")).await;
        insert_routing_run(&pool, other_space, run, other_chat, None).await;
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
        sqlx::query(
            "INSERT INTO approvals (\
                 space_id, approval_id, run_id, chat_id, bot_id, action_id, tool, summary,\
                 reason, expired, seq, handoff, card_json\
             ) VALUES ($1, $2, $3, $4, $5, $6, 'shell', 'summary', 'rule', 0, 1, 0, '{}')",
        )
        .bind(*space.as_uuid())
        .bind(approval.to_string())
        .bind(run.to_string())
        .bind(chat.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO tasks (\
                 space_id, task_id, group_id, root_message_id, thread_id, owner_id, state,\
                 created, changed_seq, tags_json, needs_json\
             ) VALUES ($1, $2, $3, $4, $5, $6, 'ready', 0, 1, '[]', '[]')",
        )
        .bind(*space.as_uuid())
        .bind(task.to_string())
        .bind(group.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(owner.to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO pages (\
                 space_id, page_id, chat_id, owner_id, bot_id, title, access, read_only,\
                 current_version, media_type, size, sha256, created, updated, seq\
             ) VALUES ($1, $2, $3, $4, $5, 'Page', $6, 1, 1, 'text/html', 1, $7, 0, 0, 1)",
        )
        .bind(*space.as_uuid())
        .bind(page.to_string())
        .bind(chat.to_string())
        .bind(owner.to_string())
        .bind(Id::new().to_string())
        .bind(serde_json::to_string(&PageAccess::Space).unwrap())
        .bind("a".repeat(64))
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let mut tx = ScopedPgTx::begin_space_tx(&pool, other_space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO approvals (\
                 space_id, approval_id, run_id, chat_id, bot_id, action_id, tool, summary,\
                 reason, expired, seq, handoff, card_json\
             ) VALUES ($1, $2, $3, $4, $5, $6, 'shell', 'summary', 'rule', 0, 1, 0, '{}')",
        )
        .bind(*other_space.as_uuid())
        .bind(approval.to_string())
        .bind(run.to_string())
        .bind(other_chat.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO tasks (\
                 space_id, task_id, group_id, root_message_id, thread_id, owner_id, state,\
                 created, changed_seq, tags_json, needs_json\
             ) VALUES ($1, $2, $3, $4, $5, $6, 'ready', 0, 1, '[]', '[]')",
        )
        .bind(*other_space.as_uuid())
        .bind(task.to_string())
        .bind(other_group.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(other_owner.to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO pages (\
                 space_id, page_id, chat_id, owner_id, bot_id, title, access, read_only,\
                 current_version, media_type, size, sha256, created, updated, seq\
             ) VALUES ($1, $2, $3, $4, $5, 'Page', $6, 0, 1, 'text/html', 1, $7, 0, 0, 1)",
        )
        .bind(*other_space.as_uuid())
        .bind(page.to_string())
        .bind(other_chat.to_string())
        .bind(other_owner.to_string())
        .bind(Id::new().to_string())
        .bind(serde_json::to_string(&PageAccess::OwnerOnly).unwrap())
        .bind("b".repeat(64))
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let ids = RoutingIds {
            runs: vec![run],
            approvals: vec![approval],
            tasks: vec![task],
            pages: vec![page],
            vault_requests: Vec::new(),
            messages: Vec::new(),
        };
        let reader = PostgresReader::new((*pool).clone(), space);
        let routing = reader.routing_for(&ids).await.unwrap();
        assert_eq!(routing.runs.len(), 1);
        assert_eq!(routing.runs[&run].chat, chat);
        assert_eq!(
            routing.runs[&run].subagent_title.as_deref(),
            Some("Research")
        );
        assert_eq!(routing.approvals[&approval].chat, chat);
        assert_eq!(routing.approvals[&approval].run, run);
        assert_eq!(routing.tasks[&task].group, group);
        assert_eq!(routing.pages[&page].owner, owner);
        assert_eq!(routing.pages[&page].access, PageAccess::Space);
        assert!(routing.pages[&page].read_only);

        let other = PostgresReader::new((*pool).clone(), other_space);
        let other = other.routing_for(&ids).await.unwrap();
        assert_eq!(other.runs.len(), 1);
        assert_eq!(other.runs[&run].chat, other_chat);
        assert_eq!(other.runs[&run].subagent_title, None);
        assert_eq!(other.approvals[&approval].chat, other_chat);
        assert_eq!(other.approvals[&approval].run, run);
        assert_eq!(other.tasks[&task].group, other_group);
        assert_eq!(other.pages[&page].owner, other_owner);
        assert_eq!(other.pages[&page].access, PageAccess::OwnerOnly);
        assert!(!other.pages[&page].read_only);
    }

    #[tokio::test]
    async fn passivation_verifies_projection_marker_and_releases_the_lease() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL passivation test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        for table in crate::postgres::RETIRED_SPACE_TABLES {
            let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(&*pool)
                .await
                .unwrap();
            assert!(
                !present,
                "fresh schema 39 baseline must not create retired {table}"
            );
        }

        let space = Id::new();
        let record = open_record((*pool).clone(), space).await;
        let store = crate::store::ProjectedStore::open_with_clock(
            record.clone(),
            std::sync::Arc::new(crate::store::SystemClock),
        )
        .await
        .unwrap();
        let user = Id::new();
        store
            .append(AppendRequest::new(
                Id::new(),
                "passivation:join".to_owned(),
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user),
                    serde_json::json!({ "display_name": "Ada", "is_admin": true }),
                )],
            ))
            .await
            .unwrap();
        store.prepare_passivation().await.unwrap();

        let lease = crate::postgres::cluster::lease_for_test(&pool, space)
            .await
            .unwrap()
            .unwrap();
        assert!(lease.0.is_none(), "passivation releases the writer lease");
    }

    #[tokio::test]
    async fn a_drain_checkpoint_commits_the_due_now_wakeup_and_lease_release_together() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL drain checkpoint test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = open_record((*pool).clone(), space).await;
        let due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();

        record
            .close_projected_releasing_lease(Seq::ZERO, Some(due))
            .await
            .unwrap();

        let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
        let wake: Option<i64> =
            sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_optional(tx.conn_mut())
                .await
                .unwrap();
        assert_eq!(
            wake,
            Some(due.as_microseconds()),
            "the due-now wakeup commits with the release"
        );
        let owner: Option<Uuid> =
            sqlx::query_scalar("SELECT owner_pod_id FROM space_leases WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
        assert!(
            owner.is_none(),
            "the handoff lease is released in the same transaction"
        );
        let draining: bool =
            sqlx::query_scalar("SELECT draining FROM space_leases WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
        tx.commit().await.unwrap();
        assert!(draining, "the released lease is marked draining");
    }

    #[tokio::test]
    async fn a_failed_drain_release_rolls_back_the_due_now_wakeup() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL drain rollback test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = open_record((*pool).clone(), space).await;
        // Steal the lease so the release check fails inside the checkpoint
        // transaction, after the wakeup write.
        {
            let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
            sqlx::query("UPDATE space_leases SET owner_pod_id = NULL WHERE space_id = $1")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        let due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();

        let error = record
            .close_projected_releasing_lease(Seq::ZERO, Some(due))
            .await
            .unwrap_err();

        assert!(
            matches!(error, StoreError::AlreadyOwned),
            "a lost lease refuses the release: {error:?}"
        );
        let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
        let wake: Option<i64> =
            sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_optional(tx.conn_mut())
                .await
                .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            wake, None,
            "the wakeup rolls back with the failed release, so neither lands"
        );
    }

    #[tokio::test]
    async fn a_failed_checkpoint_settles_the_due_now_wakeup_and_release_together() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL drain settle test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = open_record((*pool).clone(), space).await;
        let due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        // A cursor that does not match the record fails the projection check.
        let mismatched = Seq::from_i64(99).unwrap();
        let error = record
            .close_projected_releasing_lease(mismatched, Some(due))
            .await
            .unwrap_err();
        assert!(
            matches!(error, StoreError::FatalProjection(_)),
            "the checkpoint refuses the mismatch: {error:?}"
        );

        // The settle path skips the check that failed and commits the wakeup
        // and the lease release in one transaction.
        record.settle_handoff(due).await.unwrap();

        let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
        let wake: Option<i64> =
            sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_optional(tx.conn_mut())
                .await
                .unwrap();
        assert_eq!(
            wake,
            Some(due.as_microseconds()),
            "the settle writes the due-now wakeup"
        );
        let owner: Option<Uuid> =
            sqlx::query_scalar("SELECT owner_pod_id FROM space_leases WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
        assert!(owner.is_none(), "the settle releases the lease");
        let draining: bool =
            sqlx::query_scalar("SELECT draining FROM space_leases WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
        tx.commit().await.unwrap();
        assert!(draining, "the released lease is marked draining");
    }

    #[tokio::test]
    async fn injected_clock_sets_the_settle_handoff_wakeup() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL injected-clock settle test: \
                 NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = open_record((*pool).clone(), space).await;
        let manual = Arc::new(neha_record::clock::ManualClock::default());
        let due = neha_record::clock::Clock::now(manual.as_ref());
        let clock: Arc<dyn neha_record::clock::Clock> = manual;
        let projected = crate::store::ProjectedStore::open_with_clock(record, clock)
            .await
            .unwrap();
        projected.settle_handoff().await.unwrap();

        let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
        let wake: Option<i64> =
            sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_optional(tx.conn_mut())
                .await
                .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            wake,
            Some(due.as_microseconds()),
            "settle_handoff publishes the wakeup at the injected clock instant"
        );
    }

    #[tokio::test]
    async fn a_settle_after_the_store_closed_still_writes_the_due_now_wakeup() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL drain settle-after-close test: \
                 NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = open_record((*pool).clone(), space).await;
        // An ordinary checkpoint closes the store and releases the lease. A
        // drain failure discovered afterwards must still publish the wakeup:
        // the settle cannot treat the already-released lease as "nothing to do".
        record.close_projected(Seq::ZERO, None).await.unwrap();
        let due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();

        record.settle_handoff(due).await.unwrap();

        let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
        let wake: Option<i64> =
            sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_optional(tx.conn_mut())
                .await
                .unwrap();
        assert_eq!(
            wake,
            Some(due.as_microseconds()),
            "the settle writes the wakeup even after the lease was released"
        );
        let owner: Option<Uuid> =
            sqlx::query_scalar("SELECT owner_pod_id FROM space_leases WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
        assert!(owner.is_none(), "the lease stays released");
        let draining: bool =
            sqlx::query_scalar("SELECT draining FROM space_leases WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
        tx.commit().await.unwrap();
        assert!(draining, "the released lease is marked draining");
    }

    #[tokio::test]
    async fn settle_handoff_refuses_to_overwrite_wakeup_after_another_owner_took_over() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL fenced settle_handoff test: \
                 NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let first = PostgresStore::open((*pool).clone(), space).await.unwrap();

        // Expire the first owner so a second owner takes over with a newer
        // fencing token and writes its own future wakeup.
        stop_heartbeat_for_test(&first.lease).await;
        expire_lease_for_test(&pool, space).await.unwrap();
        let second = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let new_owner_due = Timestamp::from_microseconds(1_900_000_000_000_000).unwrap();
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
        cluster::write_next_wakeup(&mut tx, Some(new_owner_due))
            .await
            .unwrap();
        tx.commit().await.unwrap();

        // A stale owner settling a failed handoff must be rejected and must
        // leave both the new owner's lease and its wakeup untouched.
        let stale_due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let error = first.settle_handoff(stale_due).await.unwrap_err();
        assert!(
            matches!(error, SqlError::AlreadyOwned),
            "stale owner settle must fail with AlreadyOwned: {error:?}"
        );
        let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
        let wake: Option<i64> =
            sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_optional(tx.conn_mut())
                .await
                .unwrap();
        assert_eq!(
            wake,
            Some(new_owner_due.as_microseconds()),
            "stale settle must not overwrite the new owner's wakeup"
        );
        let owner: Option<Uuid> =
            sqlx::query_scalar("SELECT owner_pod_id FROM space_leases WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            owner,
            Some(second.lease.owner_pod_id()),
            "stale settle must not disturb the new owner's lease"
        );
    }

    #[tokio::test]
    async fn purge_refuses_a_live_draining_owner_and_accepts_an_expired_one() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL draining purge test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        store.lease.node().drain().await.unwrap();
        assert!(matches!(
            purge(&pool, space).await,
            Err(SqlError::AlreadyOwned)
        ));

        stop_heartbeat_for_test(&store.lease).await;
        expire_lease_for_test(&pool, space).await.unwrap();
        purge(&pool, space).await.unwrap();
    }

    #[tokio::test]
    async fn runtime_role_cannot_rewrite_or_forget_the_event_log() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL event tamper test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = PostgresStore::open((*pool).clone(), space).await.unwrap();
        record
            .append(AppendRequest::new(Id::new(), "tamper:seed", vec![event()]))
            .await
            .unwrap();

        let (update, delete): (bool, bool) = sqlx::query_as(
            "SELECT has_table_privilege('neha_runtime', 'events', 'UPDATE'), \
                    has_table_privilege('neha_runtime', 'events', 'DELETE')",
        )
        .fetch_one(&*pool)
        .await
        .unwrap();
        assert!(!update, "neha_runtime must not hold UPDATE on events");
        assert!(!delete, "neha_runtime must not hold DELETE on events");

        for statement in [
            "UPDATE events SET data = '{}' WHERE space_id = $1 AND seq = 1",
            "DELETE FROM events WHERE space_id = $1 AND seq = 1",
        ] {
            let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
            let error = sqlx::query(sqlx::AssertSqlSafe(statement))
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .expect_err("the runtime role must be refused");
            assert!(
                error.to_string().contains("permission denied"),
                "unexpected error for {statement}: {error}"
            );
        }

        // The refused writes changed nothing: the append alone is in the log.
        let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
        let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(events, 1);
        record.close().await.unwrap();
    }

    #[tokio::test]
    async fn event_delete_guard_is_executable_only_by_the_owner_and_runtime_role() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL guard ACL test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        for signature in crate::postgres::schema::EVENT_DELETE_GUARD_SIGNATURES {
            let grantees: Vec<String> = sqlx::query_scalar(
                "SELECT DISTINCT CASE WHEN a.grantee = 0 \
                                       THEN 'PUBLIC' ELSE pg_get_userbyid(a.grantee) END \
                 FROM pg_proc p, \
                      aclexplode(COALESCE(p.proacl, acldefault('f', p.proowner))) a \
                 WHERE p.oid = to_regprocedure(quote_ident(current_schema()) || '.' || $1) \
                   AND a.privilege_type = 'EXECUTE'",
            )
            .bind(signature)
            .fetch_all(&*pool)
            .await
            .unwrap();
            assert!(
                !grantees.iter().any(|grantee| grantee == "PUBLIC"),
                "PUBLIC must not execute {signature}: {grantees:?}"
            );
            assert!(
                grantees.iter().any(|grantee| grantee == "neha_runtime"),
                "the runtime role must execute {signature}: {grantees:?}"
            );
            let runtime_can: bool = sqlx::query_scalar(
                "SELECT has_function_privilege(\
                    'neha_runtime', \
                    to_regprocedure(quote_ident(current_schema()) || '.' || $1), \
                    'EXECUTE')",
            )
            .bind(signature)
            .fetch_one(&*pool)
            .await
            .unwrap();
            assert!(runtime_can, "neha_runtime must execute {signature}");
        }
        // The Gateway and catalog-reader roles are DBA-created in production.
        // Create them in their production shape with their production catalog
        // grants, then prove neither can execute the guard. A missing role must
        // fail this test instead of silently skipping the assertion. The test
        // passwords match the other PostgreSQL fixtures so a reused database
        // converges on the same shared roles.
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let active_schema = crate::postgres::test_schema_name(&schema);
        let gateway_role_lock = neha_sql::advisory_locks::TEST_GATEWAY_ROLE_LOCK;
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "DO $neha$ BEGIN \
               PERFORM pg_advisory_xact_lock({gateway_role_lock}); \
               IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_gateway') THEN \
                 CREATE ROLE neha_gateway LOGIN PASSWORD 'neha_gateway' NOSUPERUSER NOBYPASSRLS; \
               ELSE \
                 ALTER ROLE neha_gateway LOGIN PASSWORD 'neha_gateway' NOSUPERUSER NOBYPASSRLS; \
               END IF; \
               IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_migrate_reader') THEN \
                 CREATE ROLE neha_migrate_reader LOGIN PASSWORD 'neha_migrate' NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE; \
               ELSE \
                 ALTER ROLE neha_migrate_reader LOGIN PASSWORD 'neha_migrate' NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE; \
               END IF; \
             END $neha$;\n\
             GRANT USAGE ON SCHEMA {active_schema} TO neha_gateway, neha_migrate_reader;\n\
             GRANT SELECT ON {active_schema}.cluster_nodes, {active_schema}.space_leases TO neha_gateway;\n\
             GRANT SELECT ON {active_schema}.space_cursors, {active_schema}.space_leases, \
                {active_schema}.space_master_keys, {active_schema}.space_next_wakeups \
                TO neha_migrate_reader;"
        )))
        .execute(&admin)
        .await
        .unwrap();
        for (role, table) in [
            ("neha_gateway", "space_leases"),
            ("neha_migrate_reader", "space_cursors"),
        ] {
            let granted: bool = sqlx::query_scalar("SELECT has_table_privilege($1, $2, 'SELECT')")
                .bind(role)
                .bind(format!("{active_schema}.{table}"))
                .fetch_one(&*pool)
                .await
                .unwrap();
            assert!(
                granted,
                "{role} must hold its production catalog grant on {table}"
            );
        }
        for role in ["neha_gateway", "neha_migrate_reader"] {
            for signature in crate::postgres::schema::EVENT_DELETE_GUARD_SIGNATURES {
                let can: bool = sqlx::query_scalar(
                    "SELECT has_function_privilege($1, p.oid, 'EXECUTE') \
                     FROM pg_proc p \
                     WHERE p.oid = to_regprocedure( \
                         quote_ident(current_schema()) || '.' || $2)",
                )
                .bind(role)
                .bind(signature)
                .fetch_one(&*pool)
                .await
                .unwrap();
                assert!(!can, "{role} must not execute {signature}");
            }
        }
        admin.close().await;
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn schema_verification_requires_the_event_delete_guard() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL guard presence test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_GUARD_REPAIR_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            // The owner repair path restores the runtime EXECUTE grant only
            // with the production runtime role configured; run it in a child
            // so the environment is not process-global.
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "schema_verification_requires_the_event_delete_guard",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", &url)
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .env_remove("NEHA_PG_GATEWAY_ROLE")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "guard repair child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        sqlx::query("DROP FUNCTION neha_purge_space_events(UUID)")
            .execute(&admin)
            .await
            .unwrap();
        let error = crate::postgres::verify_schema_versions(&pool)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("event-delete guard"), "{error}");
        crate::postgres::initialize(&admin).await.unwrap();
        crate::postgres::verify_schema_versions(&pool)
            .await
            .unwrap();
        admin.close().await;
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn event_delete_guard_requires_a_draining_or_migration_scope() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL event guard test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = PostgresStore::open((*pool).clone(), space).await.unwrap();
        record
            .append(AppendRequest::new(Id::new(), "guard:seed", vec![event()]))
            .await
            .unwrap();

        let refused = {
            let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
            sqlx::query("SELECT neha_purge_space_events($1)")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
        };
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.to_string().contains("not draining")),
            "a live Space must refuse the guard: {refused:?}"
        );

        // On fresh schema 57+, the legacy `neha.migration_resume` GUC bypass is
        // removed: a non-draining Space must refuse the purge guard even when
        // the runtime connection sets that GUC.
        let guc_refused = {
            let mut transaction = pool.begin().await.unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(space.to_string())
                .execute(&mut *transaction)
                .await
                .unwrap();
            sqlx::query("SELECT set_config('neha.migration_resume', 'events', true)")
                .execute(&mut *transaction)
                .await
                .unwrap();
            sqlx::query("SELECT neha_purge_space_events($1::uuid)")
                .bind(*space.as_uuid())
                .execute(&mut *transaction)
                .await
        };
        assert!(
            guc_refused
                .as_ref()
                .is_err_and(|error| error.to_string().contains("not draining")),
            "a non-draining Space must reject neha.migration_resume on schema 57+: {guc_refused:?}"
        );

        let guc_batch_refused = {
            let mut transaction = pool.begin().await.unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(space.to_string())
                .execute(&mut *transaction)
                .await
                .unwrap();
            sqlx::query("SELECT set_config('neha.migration_resume', 'events', true)")
                .execute(&mut *transaction)
                .await
                .unwrap();
            sqlx::query("SELECT neha_purge_space_events_batch($1::uuid, 100)")
                .bind(*space.as_uuid())
                .execute(&mut *transaction)
                .await
        };
        assert!(
            guc_batch_refused
                .as_ref()
                .is_err_and(|error| error.to_string().contains("not draining")),
            "a non-draining Space must reject neha.migration_resume on batch guard: {guc_batch_refused:?}"
        );

        // Marking the lease draining allows the SECURITY DEFINER purge guard.
        {
            let mut drain_tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
            let updated =
                sqlx::query("UPDATE space_leases SET draining = true WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .execute(drain_tx.conn_mut())
                    .await
                    .unwrap();
            assert_eq!(updated.rows_affected(), 1);
            drain_tx.commit().await.unwrap();
        }
        let mut transaction = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("SELECT neha_purge_space_events($1::uuid)")
            .bind(*space.as_uuid())
            .execute(&mut *transaction)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
        let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(events, 0);
        record.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_second_writer_is_refused_until_the_lease_expires() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL lease test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let first = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let before = fencing_token_for_test(&pool, space).await.unwrap();
        assert!(matches!(
            PostgresStore::open((*pool).clone(), space).await,
            Err(SqlError::AlreadyOwned)
        ));

        stop_heartbeat_for_test(&first.lease).await;
        expire_lease_for_test(&pool, space).await.unwrap();
        let second = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let after = fencing_token_for_test(&pool, space).await.unwrap();
        assert_eq!(after, before.map(|token| token + 1));
        assert!(matches!(
            first
                .append(AppendRequest::new(Id::new(), "stale", vec![event()]))
                .await,
            Err(SqlError::AlreadyOwned)
        ));
        second.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_fresh_legacy_lease_is_not_taken_over_during_a_rolling_upgrade() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL mixed-version lease test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        {
            let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
            sqlx::query(
                "INSERT INTO space_leases (space_id, owner_id, fencing_token, heartbeat_at) \
                 VALUES ($1, $2, 1, now())",
            )
            .bind(*space.as_uuid())
            .bind(uuid::Uuid::new_v4())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        assert!(matches!(
            PostgresStore::open((*pool).clone(), space).await,
            Err(SqlError::AlreadyOwned)
        ));
        {
            let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
            sqlx::query(
                "UPDATE space_leases SET heartbeat_at = now() - interval '16 seconds' \
                 WHERE space_id = $1",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        assert_eq!(fencing_token_for_test(&pool, space).await.unwrap(), Some(2));
        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn automation_changes_update_the_wakeup_index_in_the_same_transaction() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL wakeup test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let user = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let work = Id::new();
        let mut state = State::default();
        state.users.insert(
            user,
            neha_record::state::UserView {
                id: user,
                display_name: "Ada".to_owned(),
                role: neha::role::Role::Member,
                authenticator: false,
            },
        );
        state.bots.insert(
            bot,
            neha_record::state::BotView {
                working_dir: None,
                description: None,
                id: bot,
                owner: user,
                owner_memory_count: None,
                uses_personal_model: None,
                access: neha::record::BotAccess::OwnerOnly,
                manage_bots: false,
                name: "Scout".to_owned(),
                computer: Id::new(),
                chat,
                starter_prompts: Vec::new(),
                created: Timestamp::UNIX_EPOCH,
                full_access: false,
                grants: Vec::new(),
                read_grants: Vec::new(),
                thinking: None,
                model: None,
                model_name: None,
                skills: Vec::new(),
                mcps: Vec::new(),
                picture: None,
                response_mode: neha::surface::BotResponseMode::Mentions,
                usage: Default::default(),

                instructions: None,
                computer_access: Default::default(),
                granted_computers: Vec::new(),
            },
        );
        state.chats.insert(
            chat,
            neha_record::state::ChatView {
                id: chat,
                owner: user,
                bot,
                status: neha_record::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
                last_message_preview: None,
            },
        );
        let store = crate::store::ProjectedStore::from_state_with_clock(
            Arc::new(record),
            state,
            Seq::ZERO,
            std::sync::Arc::new(crate::store::SystemClock),
        )
        .unwrap();
        let now = Timestamp::now();
        let day = 86_400_000_000;
        let due = Timestamp::from_microseconds(now.as_microseconds() + 2 * day).unwrap();
        let scheduled_at =
            Timestamp::from_microseconds(now.as_microseconds() - 60 * 60 * 1_000_000).unwrap();
        let stale = Timestamp::from_microseconds(scheduled_at.as_microseconds() + day).unwrap();
        let added = neha::record::AutomationAdded {
            work,
            bot,
            conversation: chat,
            creator: user,
            name: "daily".to_owned(),
            trigger: neha::record::AutomationTrigger::Schedule(neha::record::AutomationSchedule {
                at: Some(due),
                ..Default::default()
            }),
            prompt: "do the work".to_owned(),
            time_zone: "UTC".to_owned(),
        };
        store
            .append(AppendRequest::new(
                Id::new(),
                "wakeup:add",
                vec![
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        serde_json::to_value(added).unwrap(),
                    )
                    .acting(user),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(cluster::next_wakeup(&pool, space).await.unwrap(), Some(due));

        let run = Id::new();
        let command = Id::new();
        let message = Id::new();
        let queued = neha::record::RunQueued {
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            run,
            chat,
            bot,
            command,
            message,
            settles_command: true,
            allow_silent: false,
            origin: neha::record::RunOrigin::Automation,
            automation: Some(work),
            origin_automation: None,
            quiet: false,
            automation_command: None,
            automation_interval: None,
            automation_generation: None,
            automation_scheduled_at: Some(scheduled_at),
            automation_manual: false,
            automation_instruction: None,
            session_time_zone: None,
            locale: None,
            external_taint: None,
        };
        store
            .append(AppendRequest::new(
                Id::new(),
                "wakeup:queue-automation-run",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        serde_json::to_value(queued).unwrap(),
                    )
                    .acting(user),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(
            cluster::next_wakeup(&pool, space).await.unwrap(),
            Some(stale)
        );

        store
            .append(AppendRequest::new(
                Id::new(),
                "wakeup:start-automation-run",
                vec![
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        serde_json::json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": command,
                            "message": message
                        }),
                    )
                    .acting(user),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(cluster::next_wakeup(&pool, space).await.unwrap(), Some(due));

        store
            .append(AppendRequest::new(
                Id::new(),
                "wakeup:remove",
                vec![
                    EventDraft::new(
                        EventKind::AutomationRemoved,
                        Author::Bot(bot),
                        serde_json::to_value(neha::record::AutomationRemoved { work }).unwrap(),
                    )
                    .acting(user),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(cluster::next_wakeup(&pool, space).await.unwrap(), None);
        store.checkpoint().await.unwrap();
    }

    #[test]
    fn every_projection_change_refreshes_the_wakeup_index() {
        for kind in [
            EventKind::AutomationAdded,
            EventKind::AutomationUpdated,
            EventKind::AutomationRemoved,
            EventKind::AutomationFired,
            EventKind::AutomationFingerprint,
            EventKind::AutomationAutoPaused,
            EventKind::AutomationStopped,
            EventKind::BotDeleted,
            EventKind::GroupDeleted,
            EventKind::GroupMemberRemoved,
            EventKind::GroupGrantRevoked,
            EventKind::UserRemoved,
            EventKind::SpaceUpdated,
            EventKind::ApprovalRequested,
            EventKind::ApprovalDecided,
            EventKind::ApprovalExpired,
            EventKind::VaultRequested,
            EventKind::VaultSaved,
            EventKind::VaultDeclined,
            EventKind::VaultAnswered,
            EventKind::CredentialExpired,
            EventKind::QuestionRequested,
            EventKind::QuestionDecided,
            EventKind::QuestionExpired,
            EventKind::RunQueued,
            EventKind::RunStarted,
            EventKind::RunWaiting,
            EventKind::RunResumed,
            EventKind::RunFinished,
        ] {
            assert!(
                event_affects_wakeup(kind),
                "{kind:?} must refresh the wakeup index"
            );
        }
    }

    #[tokio::test]
    async fn two_spaces_keep_independent_cursor_prefixes() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL isolation test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let first_space = Id::new();
        let second_space = Id::new();
        let first = PostgresStore::open((*pool).clone(), first_space)
            .await
            .unwrap();
        let second = PostgresStore::open((*pool).clone(), second_space)
            .await
            .unwrap();
        tokio::join!(append_events(&first, 40), append_events(&second, 55));
        let first_page = first.events_from(Seq::ZERO, 100).await.unwrap();
        let second_page = second.events_from(Seq::ZERO, 100).await.unwrap();
        assert_eq!(first_page.events.len(), 40);
        assert_eq!(second_page.events.len(), 55);
        assert_eq!(first_page.next, Seq::from_i64(40).unwrap());
        assert_eq!(second_page.next, Seq::from_i64(55).unwrap());
        first.close().await.unwrap();
        second.close().await.unwrap();
    }

    #[tokio::test]
    async fn an_independent_reader_sees_only_committed_cursor_prefixes() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL cursor visibility test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let reader = store.reader();
        assert!(
            reader
                .events_from(Seq::ZERO, 10)
                .await
                .unwrap()
                .events
                .is_empty()
        );
        store
            .append(AppendRequest::new(
                Id::new(),
                "cursor:commit",
                vec![event()],
            ))
            .await
            .unwrap();
        assert_eq!(
            reader
                .events_from(Seq::ZERO, 10)
                .await
                .unwrap()
                .events
                .len(),
            1
        );
        store.refuse_next_append_before_commit_for_test("cursor:rollback");
        assert!(
            store
                .append(AppendRequest::new(
                    Id::new(),
                    "cursor:rollback",
                    vec![event()]
                ))
                .await
                .is_err()
        );
        let page = reader.events_from(Seq::ZERO, 10).await.unwrap();
        assert_eq!(page.events.len(), 1);
        assert_eq!(page.next, Seq::from_i64(1).unwrap());
        tokio::time::timeout(
            Duration::from_secs(5),
            store.append(AppendRequest::new(
                Id::new(),
                "cursor:after-rollback",
                vec![event()],
            )),
        )
        .await
        .expect("a rolled-back append must release the write lock")
        .unwrap();
        let page = reader.events_from(Seq::ZERO, 10).await.unwrap();
        assert_eq!(page.events.len(), 2);
        assert_eq!(page.next, Seq::from_i64(2).unwrap());
        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn queued_writers_leave_reader_permits_available_and_commit_in_call_order() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL writer-order test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let store = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let reader = store.reader();
        let lease = fencing_token_for_test(&pool, space).await.unwrap();
        let permits = store.semaphore.available_permits();
        let waiting = Arc::new(AtomicUsize::new(0));
        let changed = Arc::new(Notify::new());

        let write = store.write_lock.lock().await;
        let first = spawn_append(
            store.clone(),
            "writer-order:first",
            waiting.clone(),
            changed.clone(),
        );
        wait_for_writers(&waiting, &changed, 1).await;
        tokio::task::yield_now().await;
        let second = spawn_append(
            store.clone(),
            "writer-order:second",
            waiting.clone(),
            changed.clone(),
        );
        wait_for_writers(&waiting, &changed, 2).await;
        tokio::task::yield_now().await;

        assert!(
            !first.is_finished(),
            "the first writer must wait for write_lock"
        );
        assert!(
            !second.is_finished(),
            "the second writer must wait for write_lock"
        );
        assert_eq!(
            store.semaphore.available_permits(),
            permits,
            "writers queued on write_lock must not consume reader permits"
        );
        let count: i64 = tokio::time::timeout(Duration::from_secs(5), async {
            let mut tx = ScopedPgTx::begin_read(&pool, space).await?;
            let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_one(tx.conn_mut())
                .await?;
            tx.commit().await?;
            Ok::<_, sqlx::Error>(count)
        })
        .await
        .expect("a reader must not wait for queued writers")
        .unwrap();
        assert_eq!(count, 0);

        drop(write);
        let first = first.await.unwrap().unwrap();
        let second = second.await.unwrap().unwrap();
        assert!(!first.existing);
        assert!(!second.existing);
        assert_eq!(first.events[0].seq, Seq::from_i64(1).unwrap());
        assert_eq!(second.events[0].seq, Seq::from_i64(2).unwrap());
        assert_eq!(store.last_seq().await.unwrap(), Seq::from_i64(2).unwrap());
        assert_eq!(fencing_token_for_test(&pool, space).await.unwrap(), lease);
        let page = reader.events_from(Seq::ZERO, 10).await.unwrap();
        assert_eq!(page.events.len(), 2);
        assert_eq!(page.next, Seq::from_i64(2).unwrap());
        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn cancelling_a_queued_append_leaves_the_record_unchanged() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL writer-cancellation test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let store = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let reader = store.reader();
        let waiting = Arc::new(AtomicUsize::new(0));
        let changed = Arc::new(Notify::new());

        let write = store.write_lock.lock().await;
        let cancelled = spawn_append(
            store.clone(),
            "writer:cancelled",
            waiting.clone(),
            changed.clone(),
        );
        wait_for_writers(&waiting, &changed, 1).await;
        tokio::task::yield_now().await;
        cancelled.abort();
        assert!(
            matches!(cancelled.await, Err(error) if error.is_cancelled()),
            "a queued append must be cancellable before it takes a permit"
        );
        assert_eq!(store.last_seq().await.unwrap(), Seq::ZERO);
        assert!(
            reader
                .events_from(Seq::ZERO, 10)
                .await
                .unwrap()
                .events
                .is_empty()
        );

        drop(write);
        store
            .append(AppendRequest::new(
                Id::new(),
                "writer:after-cancel",
                vec![event()],
            ))
            .await
            .unwrap();
        assert_eq!(store.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());
        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_newer_minimum_reader_version_refuses_the_open() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL reader-version test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        store.close().await.unwrap();
        {
            let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
            sqlx::query(
                "UPDATE meta SET value = $2 WHERE space_id = $1 AND key = 'min_reader_version'",
            )
            .bind(*space.as_uuid())
            .bind((SCHEMA_VERSION + 1).to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        assert!(matches!(
            PostgresStore::open((*pool).clone(), space).await,
            Err(SqlError::Schema(message))
                if message
                    == crate::schema::SchemaError::ReaderTooNew {
                        found: SCHEMA_VERSION + 1,
                        supported: SCHEMA_VERSION,
                    }
                    .to_string()
        ));
        let failed_activation = crate::postgres::cluster::lease_for_test(&pool, space)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            failed_activation.0, None,
            "a failed activation releases its lease"
        );
        {
            let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
            sqlx::query(
                "UPDATE meta SET value = $2 WHERE space_id = $1 AND key = 'min_reader_version'",
            )
            .bind(*space.as_uuid())
            .bind(SCHEMA_VERSION.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        let reopened = PostgresStore::open((*pool).clone(), space).await.unwrap();
        reopened.close().await.unwrap();
    }

    #[tokio::test]
    async fn archive_due_joins_append_refused_rebuild_and_passivation_wakeups() {
        use neha::record::{Author, EventDraft, EventKind};
        use neha::time::Timestamp;

        use crate::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};
        use crate::store::{AppendRequest, ProjectedStore};

        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL archive wakeup test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = open_record((*pool).clone(), space).await;
        record.set_workspace_archive_idle_days(7);

        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let work = Id::new();
        let day = 86_400_000_000_i64;
        let hour = 3_600_000_000_i64;
        let now = Timestamp::now().as_microseconds();
        let automation_due = now + hour;
        let archive_due = now + 2 * hour;
        record
            .upsert_workspace_archive(WorkspaceArchiveRow {
                multipart_upload_id: None,
                computer_id: computer,
                state: WorkspaceArchiveState::Active,
                last_awake_at: archive_due - 7 * day,
                unassigned_since: None,
                archive_generation: 0,
                object_key: None,
                sha256: None,
                bytes: None,
                updated_at: now,
            })
            .await
            .unwrap();
        let projected = ProjectedStore::open_with_clock(
            record.clone(),
            std::sync::Arc::new(crate::store::SystemClock),
        )
        .await
        .unwrap();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "archive-wakeup:setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "local", "workspace": "/tmp"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        json!({
                            "work": work,
                            "bot": bot,
                            "conversation": chat,
                            "creator": owner,
                            "name": "Later",
                            "prompt": "check",
                            "trigger": {"kind": "schedule", "at": Timestamp::from_microseconds(automation_due).unwrap()},
                            "time_zone": "UTC",
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
        // `append_inner` keeps the earlier projection deadline.
        assert_eq!(
            crate::postgres::cluster::next_wakeup(&pool, space)
                .await
                .unwrap(),
            Some(Timestamp::from_microseconds(automation_due).unwrap())
        );

        // Removing the last Bot accelerates the archive deadline before the
        // Automation one; a non-wakeup commit still refreshes the index.
        let unassigned = now + 5_000_000;
        record
            .record_computer_unassigned(computer, unassigned)
            .await
            .unwrap();
        assert_eq!(
            record.earliest_archive_due_at().await.unwrap(),
            Some(Timestamp::from_microseconds(unassigned).unwrap())
        );
        projected
            .append(AppendRequest::new(
                Id::new(),
                "archive-wakeup:message".to_owned(),
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": Id::new(), "chat": chat, "text": "still quiet"}),
                )],
            ))
            .await
            .unwrap();
        assert_eq!(
            crate::postgres::cluster::next_wakeup(&pool, space)
                .await
                .unwrap(),
            Some(Timestamp::from_microseconds(unassigned).unwrap()),
            "append_inner must include the archive deadline"
        );
        drop(projected);

        // Passivating the cold Space must keep the archive deadline alive.
        let projected = ProjectedStore::open_with_clock(
            record.clone(),
            std::sync::Arc::new(crate::store::SystemClock),
        )
        .await
        .unwrap();
        projected.prepare_passivation().await.unwrap();
        assert_eq!(
            crate::postgres::cluster::next_wakeup(&pool, space)
                .await
                .unwrap(),
            Some(Timestamp::from_microseconds(unassigned).unwrap()),
            "close_projected_with must merge the archive deadline on passivation"
        );
        let lease = crate::postgres::cluster::lease_for_test(&pool, space)
            .await
            .unwrap()
            .unwrap();
        assert!(lease.0.is_none(), "passivation releases the writer lease");
    }

    #[tokio::test]
    async fn archive_due_schedules_a_cold_space_with_no_projection_wakeup() {
        use crate::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};

        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL cold archive wakeup test: \
                 NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = open_record((*pool).clone(), space).await;
        record.set_workspace_archive_idle_days(7);
        let computer = Id::new();
        let due =
            Timestamp::from_microseconds(Timestamp::now().as_microseconds() + 60_000_000).unwrap();
        record
            .upsert_workspace_archive(WorkspaceArchiveRow {
                multipart_upload_id: None,
                computer_id: computer,
                state: WorkspaceArchiveState::Active,
                last_awake_at: due.as_microseconds() - 7 * 86_400_000_000,
                unassigned_since: None,
                archive_generation: 0,
                object_key: None,
                sha256: None,
                bytes: None,
                updated_at: Timestamp::now().as_microseconds(),
            })
            .await
            .unwrap();
        // A cold Space has no Automation or expiry deadline of its own.
        record
            .close_projected_releasing_lease(Seq::ZERO, None)
            .await
            .unwrap();
        assert_eq!(
            crate::postgres::cluster::next_wakeup(&pool, space)
                .await
                .unwrap(),
            Some(due),
            "the archive deadline alone keeps a cold Space on the scanner"
        );
    }

    #[tokio::test]
    async fn ledger_mutations_refresh_the_authoritative_wakeup() {
        use crate::store::ProjectedStore;

        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL archive-ledger wakeup refresh test: \
                 NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = open_record((*pool).clone(), space).await;
        record.set_workspace_archive_idle_days(7);
        let projected = ProjectedStore::open_with_clock(
            record.clone(),
            std::sync::Arc::new(crate::store::SystemClock),
        )
        .await
        .unwrap();
        let archives = projected.archives();
        let day = 86_400_000_000_i64;
        let resume = crate::store::archive::ARCHIVE_RESUME_MICROS;
        let computer = Id::new();
        let now0 = Timestamp::now().as_microseconds();
        async fn wakeup(pool: &PgPool, space: Id) -> Option<Timestamp> {
            crate::postgres::cluster::next_wakeup(pool, space)
                .await
                .unwrap()
        }

        // A wake writes the idle deadline without waiting for an event.
        archives
            .record_workspace_awake(computer, now0)
            .await
            .unwrap();
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(now0 + 7 * day).unwrap())
        );
        // Unassignment accelerates the deadline immediately; clearing it
        // returns to the idle window.
        let unassigned = now0 + 5_000_000;
        archives
            .record_computer_unassigned(computer, unassigned)
            .await
            .unwrap();
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(unassigned).unwrap()),
            "unassigned acceleration reaches space_next_wakeups without an event"
        );
        archives
            .clear_computer_unassigned(computer, now0 + 6_000_000)
            .await
            .unwrap();
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(now0 + 7 * day).unwrap())
        );
        // Activity refreshes active due without clearing a concurrent
        // unassign shortcut; the min formula still picks the earlier one.
        let far_unassigned = now0 + 30 * day;
        archives
            .record_computer_unassigned(computer, far_unassigned)
            .await
            .unwrap();
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(now0 + 7 * day).unwrap())
        );
        let active_at = now0 + 6_200_000;
        assert!(
            archives
                .record_workspace_activity(computer, active_at)
                .await
                .unwrap()
        );
        let active_row = archives
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(active_row.unassigned_since, Some(far_unassigned));
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(active_at + 7 * day).unwrap()),
            "activity preserves unassigned_since and refreshes the active idle deadline"
        );
        // Deferral advances the persistent idle clock and refreshes wakeups.
        let deferred = now0 + 6_500_000;
        assert!(
            archives
                .defer_workspace_archive(computer, deferred)
                .await
                .unwrap()
        );
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(deferred + 7 * day).unwrap()),
            "defer moves the wakeup index to the next idle window"
        );

        // An archive start publishes the short in-flight resume deadline.
        let begin = now0 + 7_000_000;
        let first_key = "spaces/s/workspaces/c/gen-1-nonce.tar.gz";
        let generation = archives
            .begin_workspace_archive(computer, begin, first_key.to_owned())
            .await
            .unwrap()
            .expect("the active row starts archiving");
        assert_eq!(generation, 1);
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(begin + resume).unwrap())
        );
        // Defer only applies to active rows, so the in-flight resume deadline
        // is unchanged while the transfer runs.
        assert!(
            !archives
                .defer_workspace_archive(computer, begin + 1)
                .await
                .unwrap()
        );
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(begin + resume).unwrap())
        );

        // A failed archive persists the idle clock from the failure instant
        // and immediately refreshes the wakeup index to that later deadline.
        let fail = now0 + 8_000_000;
        assert!(
            archives
                .fail_workspace_archive(computer, generation, fail)
                .await
                .unwrap()
        );
        let failed = archives
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(failed.last_awake_at, fail);
        assert_eq!(failed.unassigned_since, None);
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(fail + 7 * day).unwrap()),
            "a failed archive is not retried until the idle window elapses"
        );

        // A verified archive removes the wakeup entirely; a restore start
        // publishes a resume deadline and its completion restores the idle one.
        let begin_second = now0 + 9_000_000;
        let second_key = "spaces/s/workspaces/c/gen-2-nonce.tar.gz";
        let generation = archives
            .begin_workspace_archive(computer, begin_second, second_key.to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(generation, 2);
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(begin_second + resume).unwrap())
        );
        let completed = now0 + 10_000_000;
        assert!(
            !archives
                .complete_workspace_archive(
                    computer,
                    generation,
                    "spaces/s/workspaces/c/gen-2-wrong.tar.gz".into(),
                    "digest".into(),
                    64,
                    completed,
                )
                .await
                .unwrap(),
            "a different pending object key cannot complete the archive"
        );
        assert!(
            archives
                .complete_workspace_archive(
                    computer,
                    generation,
                    second_key.into(),
                    "digest".into(),
                    64,
                    completed,
                )
                .await
                .unwrap()
        );
        assert_eq!(
            wakeup(&pool, space).await,
            None,
            "an archived row schedules no wakeup"
        );

        let restore = now0 + 11_000_000;
        assert!(
            archives
                .begin_workspace_restore(computer, restore)
                .await
                .unwrap()
        );
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(restore + resume).unwrap())
        );
        let restored = now0 + 12_000_000;
        assert!(
            archives
                .complete_workspace_restore(computer, restored)
                .await
                .unwrap()
        );
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(restored + 7 * day).unwrap())
        );

        // Deleting the row returns the Space to its projection-only deadline.
        assert!(
            archives
                .delete_computer_workspace_archive(computer)
                .await
                .unwrap()
        );
        assert_eq!(wakeup(&pool, space).await, None);
        assert!(
            !archives
                .delete_computer_workspace_archive(computer)
                .await
                .unwrap()
        );

        // Archiving disabled means tracking writes are no-ops and no wakeup is
        // written; enabling it again lets the next wake create the row.
        record.set_workspace_archive_idle_days(0);
        archives
            .record_workspace_awake(computer, now0 + 13_000_000)
            .await
            .unwrap();
        assert_eq!(
            archives.computer_workspace_archive(computer).await.unwrap(),
            None
        );
        assert_eq!(wakeup(&pool, space).await, None);
        record.set_workspace_archive_idle_days(7);
        archives
            .record_workspace_awake(computer, now0 + 14_000_000)
            .await
            .unwrap();
        assert_eq!(
            archives
                .computer_workspace_archive(computer)
                .await
                .unwrap()
                .unwrap()
                .last_awake_at,
            now0 + 14_000_000
        );
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(now0 + 14_000_000 + 7 * day).unwrap())
        );
    }

    #[tokio::test]
    async fn in_flight_archive_passivation_publishes_a_resume_deadline() {
        use crate::store::ProjectedStore;

        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL in-flight archive passivation test: \
                 NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = open_record((*pool).clone(), space).await;
        record.set_workspace_archive_idle_days(7);
        let projected = ProjectedStore::open_with_clock(
            record.clone(),
            std::sync::Arc::new(crate::store::SystemClock),
        )
        .await
        .unwrap();
        let resume = crate::store::archive::ARCHIVE_RESUME_MICROS;
        let computer = Id::new();
        let start = Timestamp::now();
        projected
            .archives()
            .record_workspace_awake(computer, start.as_microseconds())
            .await
            .unwrap();
        projected
            .archives()
            .begin_workspace_archive(
                computer,
                start.as_microseconds() + 1_000_000,
                "spaces/s/workspaces/c/gen-1-nonce.tar.gz".to_owned(),
            )
            .await
            .unwrap()
            .expect("the active row starts archiving");

        let before = Timestamp::now();
        projected.prepare_passivation().await.unwrap();
        let after = Timestamp::now();
        let due = crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap()
            .expect("passivation writes the in-flight resume wakeup");
        assert!(
            due.as_microseconds() >= before.as_microseconds() + resume,
            "the resume deadline must be at least {resume} us after the passivation instant: {due:?}"
        );
        assert!(
            due.as_microseconds() <= after.as_microseconds() + resume,
            "the resume deadline must be anchored to the wake instant: {due:?}"
        );
        assert!(
            due.as_microseconds() >= start.as_microseconds() + resume,
            "the deadline must not reuse the expired active deadline"
        );
    }

    #[tokio::test]
    async fn in_flight_restore_passivation_publishes_a_resume_deadline() {
        use crate::store::ProjectedStore;
        use crate::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};

        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL in-flight restore passivation test: \
                 NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = open_record((*pool).clone(), space).await;
        record.set_workspace_archive_idle_days(7);
        let projected = ProjectedStore::open_with_clock(
            record.clone(),
            std::sync::Arc::new(crate::store::SystemClock),
        )
        .await
        .unwrap();
        let resume = crate::store::archive::ARCHIVE_RESUME_MICROS;
        let computer = Id::new();
        record
            .upsert_workspace_archive(WorkspaceArchiveRow {
                multipart_upload_id: None,
                computer_id: computer,
                state: WorkspaceArchiveState::Archived,
                last_awake_at: 1_000,
                unassigned_since: None,
                archive_generation: 1,
                object_key: Some("gen-1.tar.gz".to_owned()),
                sha256: Some("digest".to_owned()),
                bytes: Some(64),
                updated_at: 1_000,
            })
            .await
            .unwrap();
        assert_eq!(
            crate::postgres::cluster::next_wakeup(&pool, space)
                .await
                .unwrap(),
            None,
            "an archived row alone schedules no wakeup"
        );
        let start = Timestamp::now();
        assert!(
            projected
                .archives()
                .begin_workspace_restore(computer, start.as_microseconds())
                .await
                .unwrap()
        );
        assert_eq!(
            crate::postgres::cluster::next_wakeup(&pool, space)
                .await
                .unwrap(),
            Some(Timestamp::from_microseconds(start.as_microseconds() + resume).unwrap()),
            "a restore start refreshes the wakeup immediately"
        );

        let before = Timestamp::now();
        projected.prepare_passivation().await.unwrap();
        let after = Timestamp::now();
        let due = crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap()
            .expect("passivation keeps the in-flight restore wakeup");
        assert!(
            due.as_microseconds() >= before.as_microseconds() + resume,
            "the resume deadline must be at least {resume} us after the passivation instant: {due:?}"
        );
        assert!(
            due.as_microseconds() <= after.as_microseconds() + resume,
            "the resume deadline must be anchored to the wake instant: {due:?}"
        );
    }

    #[tokio::test]
    async fn projected_open_refreshes_a_missing_archive_deadline() {
        use crate::store::ProjectedStore;
        use crate::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};

        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL projected-open archive refresh test: \
                 NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = open_record((*pool).clone(), space).await;
        // Archiving is disabled to open with no archive deadline, as after a
        // migration into a target older than schema 45.
        record.set_workspace_archive_idle_days(0);
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let work = Id::new();
        let automation_due = Timestamp::from_microseconds(4_102_444_800_000_000).unwrap();
        let projected = ProjectedStore::open_with_clock(
            record.clone(),
            std::sync::Arc::new(crate::store::SystemClock),
        )
        .await
        .unwrap();
        append_standing_setup(
            projected.as_ref(),
            owner,
            computer,
            bot,
            chat,
            work,
            automation_due,
        )
        .await;
        assert_eq!(
            persisted_wakeup(&pool, space).await,
            Some(automation_due),
            "with archiving off the projection-only deadline is written"
        );

        let day = 86_400_000_000_i64;
        let archive_due =
            Timestamp::from_microseconds(Timestamp::now().as_microseconds() + 120_000_000).unwrap();
        record
            .upsert_workspace_archive(WorkspaceArchiveRow {
                multipart_upload_id: None,
                computer_id: computer,
                state: WorkspaceArchiveState::Active,
                last_awake_at: archive_due.as_microseconds() - 7 * day,
                unassigned_since: None,
                archive_generation: 0,
                object_key: None,
                sha256: None,
                bytes: None,
                updated_at: Timestamp::now().as_microseconds(),
            })
            .await
            .unwrap();
        assert_eq!(
            persisted_wakeup(&pool, space).await,
            Some(automation_due),
            "an active row contributes nothing while archiving is disabled"
        );
        projected.prepare_passivation().await.unwrap();
        assert_eq!(
            persisted_wakeup(&pool, space).await,
            Some(automation_due),
            "passivation keeps the projection-only deadline while archiving is off"
        );
        drop(projected);
        drop(record);

        // With archiving enabled, a new owner opens the same trusted
        // projection; the one-time open refresh installs the ledger's archive
        // deadline without waiting for an event.
        let record = open_record((*pool).clone(), space).await;
        record.set_workspace_archive_idle_days(7);
        let _projected = ProjectedStore::open_with_clock(
            record.clone(),
            std::sync::Arc::new(crate::store::SystemClock),
        )
        .await
        .unwrap();
        assert_eq!(
            persisted_wakeup(&pool, space).await,
            Some(archive_due),
            "ProjectedStore::open refreshes the archive deadline"
        );
    }

    #[tokio::test]
    async fn policy_off_keeps_in_flight_resume_deadlines_and_converges() {
        use crate::store::ProjectedStore;
        use crate::store::archive::{
            ARCHIVE_RESUME_MICROS, WorkspaceArchiveRow, WorkspaceArchiveState,
        };

        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL policy-off in-flight archive test: \
                 NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        // One shared Space schema serves all eight policy and transfer cases;
        // each case isolates its rows under a fresh random space_id.
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        for (label, idle_days, enabled) in [("idle-zero", 0_u32, true), ("always-on", 7_u32, false)]
        {
            for restore in [false, true] {
                let space = Id::new();
                let record = open_record((*pool).clone(), space).await;
                record.set_workspace_archive_idle_days(idle_days);
                record.set_workspace_archive_enabled(enabled);
                let projected = ProjectedStore::open_with_clock(
                    record.clone(),
                    std::sync::Arc::new(crate::store::SystemClock),
                )
                .await
                .unwrap();
                let computer = Id::new();
                let now = Timestamp::now();
                if restore {
                    record
                        .upsert_workspace_archive(WorkspaceArchiveRow {
                            multipart_upload_id: None,
                            computer_id: computer,
                            state: WorkspaceArchiveState::Archived,
                            last_awake_at: 1_000,
                            unassigned_since: None,
                            archive_generation: 1,
                            object_key: Some("gen-1.tar.gz".to_owned()),
                            sha256: Some("digest".to_owned()),
                            bytes: Some(64),
                            updated_at: 1_000,
                        })
                        .await
                        .unwrap();
                    assert_eq!(
                        persisted_wakeup(&pool, space).await,
                        None,
                        "{label}: archived schedules no wakeup"
                    );
                    assert!(
                        projected
                            .archives()
                            .begin_workspace_restore(computer, now.as_microseconds())
                            .await
                            .unwrap()
                    );
                } else {
                    record
                        .upsert_workspace_archive(WorkspaceArchiveRow {
                            multipart_upload_id: None,
                            computer_id: computer,
                            state: WorkspaceArchiveState::Active,
                            last_awake_at: now.as_microseconds(),
                            unassigned_since: None,
                            archive_generation: 0,
                            object_key: None,
                            sha256: None,
                            bytes: None,
                            updated_at: now.as_microseconds(),
                        })
                        .await
                        .unwrap();
                    assert_eq!(
                        persisted_wakeup(&pool, space).await,
                        None,
                        "{label}: an active row contributes no due while archiving is off"
                    );
                    assert!(
                        projected
                            .archives()
                            .begin_workspace_archive(
                                computer,
                                now.as_microseconds(),
                                "spaces/s/workspaces/c/gen-1-nonce.tar.gz".to_owned(),
                            )
                            .await
                            .unwrap()
                            .is_some()
                    );
                }
                assert_eq!(
                    persisted_wakeup(&pool, space).await,
                    Some(
                        Timestamp::from_microseconds(now.as_microseconds() + ARCHIVE_RESUME_MICROS)
                            .unwrap()
                    ),
                    "{label}: a transition schedules the in-flight resume deadline even with policy off"
                );

                let before = Timestamp::now();
                projected.prepare_passivation().await.unwrap();
                let after = Timestamp::now();
                let due = persisted_wakeup(&pool, space)
                    .await
                    .expect("{label}: passivation keeps the in-flight resume deadline");
                assert!(
                    due.as_microseconds() >= before.as_microseconds() + ARCHIVE_RESUME_MICROS,
                    "{label}: resume deadline {due:?} predates the passivation instant"
                );
                assert!(
                    due.as_microseconds() <= after.as_microseconds() + ARCHIVE_RESUME_MICROS,
                    "{label}: resume deadline {due:?} is not anchored to the passivation instant"
                );
                drop(projected);
                drop(record);

                // A restarted owner re-derives the in-flight resume deadline at
                // open even while archiving is disabled, then completion
                // clears it so the transfer converges instead of sticking.
                let record = open_record((*pool).clone(), space).await;
                record.set_workspace_archive_idle_days(idle_days);
                record.set_workspace_archive_enabled(enabled);
                let projected = ProjectedStore::open_with_clock(
                    record.clone(),
                    std::sync::Arc::new(crate::store::SystemClock),
                )
                .await
                .unwrap();
                let after_open = Timestamp::now();
                let reopened = persisted_wakeup(&pool, space)
                    .await
                    .expect("{label}: open keeps the in-flight resume deadline");
                assert!(
                    reopened.as_microseconds() >= before.as_microseconds() + ARCHIVE_RESUME_MICROS
                        && reopened.as_microseconds()
                            <= after_open.as_microseconds() + ARCHIVE_RESUME_MICROS,
                    "{label}: reopened resume deadline {reopened:?} is not a valid in-flight deadline"
                );
                let done = Timestamp::now().as_microseconds();
                if restore {
                    assert!(
                        projected
                            .archives()
                            .complete_workspace_restore(computer, done)
                            .await
                            .unwrap()
                    );
                    assert_eq!(
                        projected
                            .archives()
                            .computer_workspace_archive(computer)
                            .await
                            .unwrap()
                            .unwrap()
                            .state,
                        WorkspaceArchiveState::Active
                    );
                } else {
                    let generation = projected
                        .archives()
                        .computer_workspace_archive(computer)
                        .await
                        .unwrap()
                        .unwrap()
                        .archive_generation;
                    assert!(
                        projected
                            .archives()
                            .complete_workspace_archive(
                                computer,
                                generation,
                                "spaces/s/workspaces/c/gen-1-nonce.tar.gz".into(),
                                "digest".into(),
                                64,
                                done,
                            )
                            .await
                            .unwrap()
                    );
                }
                assert_eq!(
                    persisted_wakeup(&pool, space).await,
                    None,
                    "{label}: completing the transfer clears the resume wakeup"
                );
            }
        }
    }

    #[tokio::test]
    async fn postgres_notification_and_metrics_reads_are_space_scoped() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL projection read test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();

        let first = Id::new();
        let second = Id::new();
        let run = Id::new();
        let old_run = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let message = Id::new();
        for (space, name, status, seq, user) in [
            (first, "First", "queued", 10_i64, Id::new()),
            (second, "Second", "running", 20_i64, Id::new()),
        ] {
            let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
            sqlx::query(
                "INSERT INTO bots (\
                     space_id, bot_id, owner_id, access_json, manage_bots, name, computer_id, \
                     chat_id, created, full_access, grants_json, read_grants_json, \
                     computer_access_json, skills_json, mcps_json, response_mode\
                 ) VALUES ($1, $2, $3, '{\"kind\":\"owner_only\"}', 0, $4, $5, $6, 0, 0, \
                           '[]', '[]', '{}', '[]', '[]', 'mentions')",
            )
            .bind(*space.as_uuid())
            .bind(bot.to_string())
            .bind(user.to_string())
            .bind(name)
            .bind(Id::new().to_string())
            .bind(chat.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO messages (\
                     space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                     runs_json, mentions_json, all_bots, compacted\
                 ) VALUES ($1, $2, $3, $4, 'hello', 'hello', 0, 1, '[]', '[]', 0, 0)",
            )
            .bind(*space.as_uuid())
            .bind(message.to_string())
            .bind(chat.to_string())
            .bind(json!({"kind": "user", "id": user}).to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO runs (\
                     space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                     origin, quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
                     usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
                     usage_web_search_requests, \
                     steps_json, plan_json, delivered\
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'user', 0, $8, $9, 0, 0, \
                    0, 0, 0, 0, 0, 0, '[]', '[]', 0)",
            )
            .bind(*space.as_uuid())
            .bind(run.to_string())
            .bind(chat.to_string())
            .bind(bot.to_string())
            .bind(user.to_string())
            .bind(Id::new().to_string())
            .bind(message.to_string())
            .bind(status)
            .bind(seq)
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        {
            let mut tx = ScopedPgTx::begin_space_tx(&pool, first).await.unwrap();
            sqlx::query(
                "INSERT INTO runs (\
                     space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                     origin, quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
                     usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
                     usage_web_search_requests, \
                     steps_json, plan_json, delivered\
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'user', 0, 'failed', 5, 0, 0, \
                    0, 0, 0, 0, 0, 0, '[]', '[]', 0)",
            )
            .bind(*first.as_uuid())
            .bind(old_run.to_string())
            .bind(chat.to_string())
            .bind(bot.to_string())
            .bind(Id::new().to_string())
            .bind(Id::new().to_string())
            .bind(message.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO approvals (\
                     space_id, approval_id, run_id, chat_id, bot_id, action_id, tool, summary, \
                     reason, decided, expired, seq, handoff, card_json\
                 ) VALUES ($1, $2, $3, $4, $5, $6, 'shell', 'summary', 'rule', NULL, 0, 1, 0, '{}')",
            )
            .bind(*first.as_uuid())
            .bind(Id::new().to_string())
            .bind(run.to_string())
            .bind(chat.to_string())
            .bind(bot.to_string())
            .bind(Id::new().to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        let request = || {
            ReadRequest::PushNotifications(super::super::read::PushNotificationRequest {
                runs: vec![run, old_run],
                ..Default::default()
            })
        };
        let first_reader = PostgresReader::new((*pool).clone(), first);
        let first_push = first_reader
            .projection_read(request())
            .await
            .unwrap()
            .push_notifications()
            .unwrap();
        assert_eq!(first_push.runs.len(), 2);
        assert_eq!(first_push.bot_names[&bot], "First");
        assert_eq!(first_push.messages[&message].chat, chat);
        let second_reader = PostgresReader::new((*pool).clone(), second);
        let second_push = second_reader
            .projection_read(request())
            .await
            .unwrap()
            .push_notifications()
            .unwrap();
        assert_eq!(second_push.runs.len(), 1);
        assert_eq!(second_push.bot_names[&bot], "Second");

        let first_metrics = first_reader
            .projection_read(ReadRequest::Metrics)
            .await
            .unwrap()
            .metrics()
            .unwrap();
        assert_eq!(
            (
                first_metrics.queued,
                first_metrics.running,
                first_metrics.waiting
            ),
            (1, 0, 0)
        );
        assert_eq!(first_metrics.approvals_pending, 1);
        assert_eq!(first_metrics.recent_runs[0].id, run);
        assert_eq!(first_metrics.recent_runs[1].id, old_run);
        let second_metrics = second_reader
            .projection_read(ReadRequest::Metrics)
            .await
            .unwrap()
            .metrics()
            .unwrap();
        assert_eq!(
            (
                second_metrics.queued,
                second_metrics.running,
                second_metrics.waiting
            ),
            (0, 1, 0)
        );
        assert_eq!(second_metrics.approvals_pending, 0);
        assert_eq!(second_metrics.recent_runs.len(), 1);
        assert_eq!(second_metrics.recent_runs[0].id, run);
        pool.close().await;
    }

    #[tokio::test]
    async fn archive_tracking_and_begin_enforce_the_shared_invariants_directly() {
        use crate::store::archive::WorkspaceArchiveState;

        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL workspace-archive invariant test: \
                 NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let record = open_record((*pool).clone(), space).await;
        let computer = Id::new();

        // The default policy is inactive: the three tracking writers are
        // no-ops and create no archive row.
        record
            .record_workspace_awake(computer, 1_000)
            .await
            .unwrap();
        record
            .record_computer_unassigned(computer, 2_000)
            .await
            .unwrap();
        record
            .clear_computer_unassigned(computer, 3_000)
            .await
            .unwrap();
        assert_eq!(
            record.computer_workspace_archive(computer).await.unwrap(),
            None,
            "an inactive policy writes no archive row"
        );

        // An active policy records tracking writes normally.
        record.set_workspace_archive_idle_days(7);
        record
            .record_workspace_awake(computer, 4_000)
            .await
            .unwrap();
        let row = record
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .expect("an active policy records the wake");
        assert_eq!(row.state, WorkspaceArchiveState::Active);
        assert_eq!(row.last_awake_at, 4_000);
        assert_eq!(row.unassigned_since, None);
        assert_eq!(row.updated_at, 4_000);

        record
            .record_computer_unassigned(computer, 5_000)
            .await
            .unwrap();
        let row = record
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.unassigned_since, Some(5_000));
        assert_eq!(row.updated_at, 5_000);

        record
            .clear_computer_unassigned(computer, 6_000)
            .await
            .unwrap();
        let cleared = record
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cleared.unassigned_since, None);
        assert_eq!(cleared.updated_at, 6_000);

        // The always-on switch disables tracking writes again.
        record.set_workspace_archive_enabled(false);
        record
            .record_workspace_awake(computer, 7_000)
            .await
            .unwrap();
        record
            .record_computer_unassigned(computer, 8_000)
            .await
            .unwrap();
        record
            .clear_computer_unassigned(computer, 9_000)
            .await
            .unwrap();
        assert_eq!(
            record
                .computer_workspace_archive(computer)
                .await
                .unwrap()
                .unwrap(),
            cleared,
            "an inactive policy leaves the archive row untouched"
        );
        record.set_workspace_archive_enabled(true);

        // An empty pending key is refused before touching the row, while a
        // valid key still starts the archive transition.
        let error = record
            .begin_workspace_archive(computer, 10_000, String::new())
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            StoreError::Corrupt(ref message)
                if message == "a Workspace archive object key must not be empty"
        ));
        assert_eq!(
            record
                .computer_workspace_archive(computer)
                .await
                .unwrap()
                .unwrap(),
            cleared,
            "an empty key never transitions the archive row"
        );

        let key = "spaces/s/workspaces/c/gen-1-nonce.tar.gz";
        assert_eq!(
            record
                .begin_workspace_archive(computer, 11_000, key.to_owned())
                .await
                .unwrap(),
            Some(1)
        );
        let row = record
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.state, WorkspaceArchiveState::Archiving);
        assert_eq!(row.archive_generation, 1);
        assert_eq!(row.object_key.as_deref(), Some(key));
        record.close().await.unwrap();
    }

    #[tokio::test]
    async fn fenced_aux_writes_decouple_from_cursor_lock_fence_on_takeover_and_avoid_close_deadlock()
     {
        use neha::usage::{PricingStatus, ProviderScope, Usage, UsageCallKind};
        use neha_record::store::RecordBackend as _;

        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL Tier-A fencing test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let user = Id::new();
        let provider = Id::new();
        let sample_usage = |key: &str| UsageRecordRow {
            id: Id::new(),
            idempotency_key: key.to_owned(),
            created_at: 1_700_000_000_000_000,
            month_key: "2026-12".to_owned(),
            day_key: "2026-12-21".to_owned(),
            acting_user_id: user,
            bot_id: None,
            bot_name: None,
            run_id: None,
            call_kind: UsageCallKind::Chat,
            provider_scope: ProviderScope::Space,
            provider_id: provider,
            provider_name: "test-provider".to_owned(),
            model_name: "test-model".to_owned(),
            usage: Usage {
                uncached_input: 10,
                cache_read: 0,
                cache_write: 0,
                output: 5,
                reasoning: 0,
                web_search_requests: 0,
            },
            cost_micro_usd: 100,
            cache_savings_micro_usd: 0,
            pricing_status: PricingStatus::Priced,
            deployment_synced: false,
        };
        let sample_connection = || StoredChannelConnection {
            id: Id::new(),
            user_id: user,
            channel_kind: "weixin".to_owned(),
            target_bot_id: None,
            external_bot_id: "ext-bot".to_owned(),
            external_user_id: "ext-user".to_owned(),
            base_url: "https://channel.example".to_owned(),
            sync_cursor: String::new(),
            last_context_token: String::new(),
            last_inbound_at: None,
            sync_mode: "smart".to_owned(),
            status: "active".to_owned(),
            token_generation: 1,
            paused_until: None,
            last_error: None,
            poller_pod_id: None,
            poller_lease_until: None,
            created_at: 1_700_000_000_000_000,
            updated_at: 1_700_000_000_000_000,
        };

        // (a) Tier-A `fenced_aux_write_op` (`record_usage` & `update_channel_status`)
        // completes concurrently while another transaction holds `space_cursors FOR UPDATE`
        // AND while `store.write_lock` is held.
        {
            let space = Id::new();
            let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
            let conn = sample_connection();
            store.save_channel_connection(conn.clone()).await.unwrap();

            let held_write_lock = store.write_lock.lock().await;
            let mut cursor_tx = ScopedPgTx::begin_control(&pool, space).await.unwrap();
            let _locked_seq = auxiliary::read_last_seq_for_update(&mut cursor_tx.exec())
                .await
                .unwrap();

            tokio::time::timeout(
                Duration::from_secs(5),
                store.record_usage(sample_usage("concurrent-usage")),
            )
            .await
            .expect("record_usage must not block on write_lock or space_cursors FOR UPDATE")
            .unwrap();
            let updated = tokio::time::timeout(
                Duration::from_secs(5),
                store.update_channel_status(
                    conn.id,
                    conn.token_generation,
                    "paused".to_owned(),
                    Some("rate-limited".to_owned()),
                    None,
                ),
            )
            .await
            .expect(
                "update_channel_status must not block on write_lock or space_cursors FOR UPDATE",
            )
            .unwrap();
            assert!(updated);

            let conv = Id::new();
            let thread = Id::new();
            let at = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
            let baseline = tokio::time::timeout(
                Duration::from_secs(5),
                store.ensure_read_baseline(user, Seq::from_i64(5).unwrap(), at),
            )
            .await
            .expect("ensure_read_baseline must not block on write_lock or space_cursors FOR UPDATE")
            .unwrap();
            assert_eq!(baseline, Seq::from_i64(5).unwrap());
            let marked = tokio::time::timeout(
                Duration::from_secs(5),
                store.set_read_watermark(user, conv, None, Seq::from_i64(10).unwrap(), at),
            )
            .await
            .expect("set_read_watermark must not block on write_lock or space_cursors FOR UPDATE")
            .unwrap();
            assert_eq!(marked.read_seq, Seq::from_i64(10).unwrap());
            let manual = tokio::time::timeout(
                Duration::from_secs(5),
                store.set_manual_unread(user, conv, None, true, at),
            )
            .await
            .expect("set_manual_unread must not block on write_lock or space_cursors FOR UPDATE")
            .unwrap();
            assert!(manual.manual_unread);
            let batch = tokio::time::timeout(
                Duration::from_secs(5),
                store.set_read_watermarks_batch(
                    user,
                    conv,
                    vec![(thread, Seq::from_i64(12).unwrap())],
                    at,
                ),
            )
            .await
            .expect(
                "set_read_watermarks_batch must not block on write_lock or space_cursors FOR UPDATE",
            )
            .unwrap();
            assert_eq!(batch.len(), 1);

            drop(held_write_lock);
            cursor_tx.rollback().await.unwrap();

            let usage = store.usage_records(Some(user), None, false).await.unwrap();
            assert_eq!(usage.len(), 1);
            assert_eq!(usage[0].idempotency_key, "concurrent-usage");
            let loaded_conn = store
                .channel_connection(conn.id)
                .await
                .unwrap()
                .expect("channel connection persists");
            assert_eq!(loaded_conn.status, "paused");
            assert_eq!(loaded_conn.last_error.as_deref(), Some("rate-limited"));
            store.close().await.unwrap();
        }

        // (b) Both `update_channel_status` and `record_usage` fail closed with
        // `AlreadyOwned` when the SpaceLease is stolen/fenced.
        {
            let space_ch = Id::new();
            let stale_ch = PostgresStore::open((*pool).clone(), space_ch)
                .await
                .unwrap();
            let conn = sample_connection();
            stale_ch
                .save_channel_connection(conn.clone())
                .await
                .unwrap();
            stop_heartbeat_for_test(&stale_ch.lease).await;
            expire_lease_for_test(&pool, space_ch).await.unwrap();
            let owner_ch = PostgresStore::open((*pool).clone(), space_ch)
                .await
                .unwrap();

            let err = stale_ch
                .update_channel_status(
                    conn.id,
                    conn.token_generation,
                    "paused".to_owned(),
                    Some("stale".to_owned()),
                    None,
                )
                .await
                .unwrap_err();
            assert!(
                matches!(err, StoreError::AlreadyOwned),
                "fenced update_channel_status must fail closed with AlreadyOwned: {err:?}"
            );
            let current = owner_ch
                .channel_connection(conn.id)
                .await
                .unwrap()
                .expect("channel connection survives");
            assert_eq!(current.status, "active");
            owner_ch.close().await.unwrap();

            let space_usage = Id::new();
            let stale_usage = PostgresStore::open((*pool).clone(), space_usage)
                .await
                .unwrap();
            stop_heartbeat_for_test(&stale_usage.lease).await;
            expire_lease_for_test(&pool, space_usage).await.unwrap();
            let owner_usage = PostgresStore::open((*pool).clone(), space_usage)
                .await
                .unwrap();

            let err = stale_usage
                .record_usage(sample_usage("stale-usage"))
                .await
                .unwrap_err();
            assert!(
                matches!(err, StoreError::AlreadyOwned),
                "fenced record_usage must fail closed with AlreadyOwned: {err:?}"
            );
            assert!(
                owner_usage
                    .usage_records(Some(user), None, false)
                    .await
                    .unwrap()
                    .is_empty(),
                "fenced record_usage must not persist any row"
            );
            let at = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
            let err = stale_usage
                .set_read_watermark(user, Id::new(), None, Seq::from_i64(9).unwrap(), at)
                .await
                .unwrap_err();
            assert!(
                matches!(err, StoreError::AlreadyOwned),
                "fenced set_read_watermark must fail closed with AlreadyOwned: {err:?}"
            );
            assert!(
                owner_usage
                    .reader()
                    .read_watermarks(user)
                    .await
                    .unwrap()
                    .is_empty(),
                "fenced set_read_watermark must not persist any row"
            );
            owner_usage.close().await.unwrap();
        }

        // (c) Concurrent `record_usage` & `update_channel_status` alongside
        // `close_projected_with(..., release_lease=true)` complete without
        // deadlock (`40P01`) or timeout.
        {
            let control_pool = crate::postgres::control_pool_from(&pool).await.unwrap();
            let compute_pool = neha::compute_pool::parse_compute_pool_env(
                std::env::var_os("NEHA_COMPUTE_POOL").as_deref(),
            )
            .unwrap();
            let node = ClusterNode::start(control_pool.clone(), String::new(), &compute_pool)
                .await
                .unwrap();
            let due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();

            for i in 0..5 {
                let space = Id::new();
                let store = Arc::new(
                    PostgresStore::open_postgres_with_control(
                        (*pool).clone(),
                        control_pool.clone(),
                        space,
                        Some(node.clone()),
                    )
                    .await
                    .unwrap(),
                );
                let conn = sample_connection();
                store.save_channel_connection(conn.clone()).await.unwrap();

                let barrier = Arc::new(tokio::sync::Barrier::new(3));
                let usage_fut = {
                    let store = Arc::clone(&store);
                    let barrier = Arc::clone(&barrier);
                    let row = sample_usage(&format!("close-race-{i}"));
                    async move {
                        barrier.wait().await;
                        store.record_usage(row).await
                    }
                };
                let status_fut = {
                    let store = Arc::clone(&store);
                    let barrier = Arc::clone(&barrier);
                    let conn_id = conn.id;
                    let generation = conn.token_generation;
                    async move {
                        barrier.wait().await;
                        store
                            .update_channel_status(
                                conn_id,
                                generation,
                                "paused".to_owned(),
                                Some("closing".to_owned()),
                                None,
                            )
                            .await
                    }
                };
                let close_fut = {
                    let store = Arc::clone(&store);
                    let barrier = Arc::clone(&barrier);
                    async move {
                        barrier.wait().await;
                        store.close_projected_with(Seq::ZERO, Some(due), true).await
                    }
                };

                let (usage_res, status_res, close_res) =
                    tokio::time::timeout(Duration::from_secs(10), async {
                        tokio::join!(usage_fut, status_fut, close_fut)
                    })
                    .await
                    .expect("concurrent Tier-A writes and close_projected_with must not deadlock");

                close_res.expect("close_projected_with must commit cleanly");
                assert!(
                    matches!(usage_res, Ok(()) | Err(StoreError::AlreadyOwned)),
                    "record_usage must either commit or fence cleanly, got {usage_res:?}"
                );
                assert!(
                    matches!(status_res, Ok(true) | Err(StoreError::AlreadyOwned)),
                    "update_channel_status must either commit or fence cleanly, got {status_res:?}"
                );
                assert_eq!(persisted_wakeup(&pool, space).await, Some(due));
            }
            drop(node);
            control_pool.close().await;
        }
    }
}

#[cfg(test)]
mod runtime_read_tests {
    use neha::id::Id;
    use serde_json::json;

    use sqlx::{PgPool, Row as _};

    use neha::seq::Seq;

    use super::read_projection_snapshot;
    use crate::db::ScopedPgTx;
    use crate::postgres::{drop_test_schema, test_pool, test_pool_shared_space};
    use crate::store::read::{
        DeliveryContextQuery, LaneRunQuery, PendingDeliveryQuery, QueuePlaceQuery, ReadRequest,
    };

    #[allow(clippy::too_many_arguments)]
    async fn insert_run(
        pool: &PgPool,
        space: Id,
        run: Id,
        chat: Id,
        thread: Option<Id>,
        bot: Id,
        acting: Id,
        status: &str,
        subagent: bool,
        delivered: bool,
        seq: i64,
    ) {
        let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
        sqlx::query(
            "INSERT INTO runs (\
                 space_id, run_id, chat_id, thread_id, bot_id, acting_id, command_id, \
                 message_id, origin, quiet, status, seq, usage_seq, cwd_writable, \
                 usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
                 usage_reasoning, usage_web_search_requests, steps_json, plan_json, subagent, delivered\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 0, $10, $11, 0, 0, \
                        0, 0, 0, 0, 0, 0, '[]', '[]', $12, $13)",
        )
        .bind(*space.as_uuid())
        .bind(run.to_string())
        .bind(chat.to_string())
        .bind(thread.map(|thread| thread.to_string()))
        .bind(bot.to_string())
        .bind(acting.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(if subagent { "subagent" } else { "user" })
        .bind(status)
        .bind(seq)
        .bind(subagent.then(|| Id::new().to_string()))
        .bind(i64::from(delivered))
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn insert_task(
        pool: &PgPool,
        space: Id,
        task: Id,
        group: Id,
        state: &str,
        active_run: Option<Id>,
        needs: &[Id],
    ) {
        let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
        sqlx::query(
            "INSERT INTO tasks (\
                 space_id, task_id, group_id, root_message_id, thread_id, owner_id, state, \
                 active_run_id, created, changed_seq, tags_json, needs_json\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, 1, '[]', $9)",
        )
        .bind(*space.as_uuid())
        .bind(task.to_string())
        .bind(group.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(state)
        .bind(active_run.map(|run| run.to_string()))
        .bind(json!(needs.iter().map(Id::to_string).collect::<Vec<_>>()).to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn insert_question(
        pool: &PgPool,
        space: Id,
        question: Id,
        chat: Id,
        pending: bool,
        seq: i64,
    ) {
        let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
        sqlx::query(
            "INSERT INTO questions (\
                 space_id, question_id, message_id, run_id, chat_id, bot_id, acting_id, step, \
                 call, input_json, decision_json, expired, closed, seq\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, 0, 'call', '{}', $8, 0, 0, $9)",
        )
        .bind(*space.as_uuid())
        .bind(question.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(chat.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind((!pending).then(|| json!({"kind": "answered", "text": "yes"}).to_string()))
        .bind(seq)
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    #[tokio::test]
    async fn runtime_projection_reads_are_space_scoped() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let (space, other_space) = (Id::new(), Id::new());
        let (chat, thread) = (Id::new(), Id::new());
        let (bot, acting) = (Id::new(), Id::new());
        let (run, other_run) = (Id::new(), Id::new());

        insert_run(
            &pool,
            space,
            run,
            chat,
            Some(thread),
            bot,
            acting,
            "succeeded",
            true,
            false,
            1,
        )
        .await;
        insert_run(
            &pool,
            other_space,
            other_run,
            chat,
            Some(thread),
            bot,
            acting,
            "succeeded",
            true,
            false,
            2,
        )
        .await;
        let scoped = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::PendingDeliveries(PendingDeliveryQuery {
                bot,
                chat: None,
                acting: None,
                cancelled: true,
            }),
        )
        .await
        .unwrap()
        .pending_deliveries()
        .unwrap();
        assert_eq!(scoped.iter().map(|run| run.id).collect::<Vec<_>>(), [run]);
        let other = read_projection_snapshot(
            &pool,
            other_space,
            ReadRequest::PendingDeliveries(PendingDeliveryQuery {
                bot,
                chat: None,
                acting: None,
                cancelled: true,
            }),
        )
        .await
        .unwrap()
        .pending_deliveries()
        .unwrap();
        assert_eq!(
            other.iter().map(|run| run.id).collect::<Vec<_>>(),
            [other_run]
        );

        // One spawn and one ordinary running Run hold the queue; the finished
        // Subagent does not.
        insert_run(
            &pool,
            space,
            Id::new(),
            chat,
            None,
            bot,
            acting,
            "running",
            false,
            false,
            3,
        )
        .await;
        insert_run(
            &pool,
            other_space,
            Id::new(),
            chat,
            None,
            bot,
            acting,
            "running",
            false,
            false,
            4,
        )
        .await;
        for (space, expected) in [(space, 1_u64), (other_space, 1_u64)] {
            assert_eq!(
                read_projection_snapshot(&pool, space, ReadRequest::ActiveRunCount { bot })
                    .await
                    .unwrap()
                    .active_run_count()
                    .unwrap(),
                expected
            );
        }

        let (pending, answered) = (Id::new(), Id::new());
        insert_question(&pool, space, pending, chat, true, 1).await;
        insert_question(&pool, space, answered, chat, false, 2).await;
        insert_question(&pool, other_space, Id::new(), chat, true, 3).await;
        assert_eq!(
            read_projection_snapshot(&pool, space, ReadRequest::PendingQuestionIds { chat })
                .await
                .unwrap()
                .pending_question_ids()
                .unwrap(),
            [pending]
        );
        let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
        // Tiny fixtures do not yield natural index plans; the forced plan
        // proves the pending-Question index is available and used.
        sqlx::query("SET LOCAL enable_seqscan = off")
            .execute(tx.conn_mut())
            .await
            .unwrap();
        let plan: Vec<String> = sqlx::query(
            "EXPLAIN (FORMAT TEXT) SELECT question_id FROM questions \
             WHERE space_id = $1 AND chat_id = $2 AND decision_json IS NULL \
               AND expired = 0 AND closed = 0",
        )
        .bind(*space.as_uuid())
        .bind(chat.to_string())
        .fetch_all(tx.conn_mut())
        .await
        .unwrap()
        .iter()
        .map(|row| row.get::<String, _>("QUERY PLAN"))
        .collect();
        assert!(plan.join("\n").contains("questions_pending"), "{plan:?}");
        tx.rollback().await.unwrap();

        pool.close().await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_scope_run(
        pool: &PgPool,
        space: Id,
        run: Id,
        chat: Id,
        thread: Option<Id>,
        bot: Id,
        acting: Id,
        origin: &str,
        status: &str,
        message: Id,
        seq: i64,
    ) {
        let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
        sqlx::query(
            "INSERT INTO runs (\
                 space_id, run_id, chat_id, thread_id, bot_id, acting_id, command_id, message_id, \
                 origin, quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
                 usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
                 usage_web_search_requests, \
                 steps_json, plan_json, delivered\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 0, $10, $11, 0, 0, 0, 0, 0, 0, 0, 0, \
                       '[]', '[]', 0)",
        )
        .bind(*space.as_uuid())
        .bind(run.to_string())
        .bind(chat.to_string())
        .bind(thread.map(|thread| thread.to_string()))
        .bind(bot.to_string())
        .bind(acting.to_string())
        .bind(Id::new().to_string())
        .bind(message.to_string())
        .bind(origin)
        .bind(status)
        .bind(seq)
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_scope_cursor(
        pool: &PgPool,
        space: Id,
        chat: Id,
        message: Id,
        seq: i64,
        thread: Option<Id>,
        bot: Option<Id>,
    ) {
        let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
        sqlx::query(
            "INSERT INTO messages \
             (space_id, message_id, chat_id, thread_id, author, text, text_folded, at, seq, \
              runs_json, mentions_json, all_bots, compacted, bot_id) \
             VALUES ($1, $2, $3, $4, '{}', '', '', 0, $5, '[]', '[]', 0, 0, $6)",
        )
        .bind(*space.as_uuid())
        .bind(message.to_string())
        .bind(chat.to_string())
        .bind(thread.map(|thread| thread.to_string()))
        .bind(seq)
        .bind(bot.map(|bot| bot.to_string()))
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    #[tokio::test]
    async fn the_queue_reads_are_space_scoped() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        // An isolated schema keeps the planner's index choice deterministic:
        // on the shared schema, rows from other tests and autovacuum stats
        // can skew planner index costs across `messages` indexes.
        let (pool, schema) = test_pool(&url).await.unwrap();
        let (space, other_space) = (Id::new(), Id::new());
        let (chat, bot, acting, thread, other_thread) =
            (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        let (queued, earlier, running, delivery_after, delivery_before) =
            (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        // User Message at seq 10, followed by a Bot Message at seq 20 whose
        // `bot_id` must not reset the human cursor.
        insert_scope_cursor(&pool, space, chat, Id::new(), 10, Some(thread), None).await;
        insert_scope_cursor(&pool, space, chat, Id::new(), 20, Some(thread), Some(bot)).await;
        for (run, origin, status, seq) in [
            (running, "user", "running", 5),
            (delivery_before, "subagent_delivery", "succeeded", 8),
            (earlier, "user", "queued", 10),
            (queued, "user", "queued", 20),
            (delivery_after, "subagent_delivery", "queued", 25),
        ] {
            let message = Id::new();
            insert_scope_cursor(&pool, space, chat, message, seq, Some(thread), Some(bot)).await;
            insert_scope_run(
                &pool,
                space,
                run,
                chat,
                Some(thread),
                bot,
                acting,
                origin,
                status,
                message,
                seq,
            )
            .await;
        }
        // A Subagent lane with both an active running Run and a queued follow-up.
        let subagent = Id::new();
        let (sub_running, sub_queued) = (Id::new(), Id::new());
        for (run, status, seq) in [(sub_running, "running", 12), (sub_queued, "queued", 14)] {
            insert_scope_run(
                &pool,
                space,
                run,
                chat,
                None,
                bot,
                acting,
                "subagent",
                status,
                Id::new(),
                seq,
            )
            .await;
            let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
            sqlx::query("UPDATE runs SET subagent = $2 WHERE space_id = $1 AND run_id = $3")
                .bind(*space.as_uuid())
                .bind(subagent.to_string())
                .bind(run.to_string())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        // A Board Task bound to `running`.
        let task = Id::new();
        insert_task(&pool, space, task, chat, "claimed", Some(running), &[]).await;

        // A whole foreign Space holds an earlier queued Run, a delivery, a
        // Subagent Run, and a Task bound to the same Run ID.
        let (foreign_queued, foreign_delivery) = (Id::new(), Id::new());
        for (run, origin, seq) in [
            (foreign_queued, "user", 0),
            (foreign_delivery, "subagent_delivery", 30),
        ] {
            let message = Id::new();
            insert_scope_cursor(
                &pool,
                other_space,
                chat,
                message,
                seq,
                Some(thread),
                Some(bot),
            )
            .await;
            insert_scope_run(
                &pool,
                other_space,
                run,
                chat,
                Some(thread),
                bot,
                acting,
                origin,
                "queued",
                message,
                seq,
            )
            .await;
        }
        insert_task(
            &pool,
            other_space,
            Id::new(),
            chat,
            "claimed",
            Some(queued),
            &[],
        )
        .await;

        let lane = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::LaneRuns(LaneRunQuery {
                bot,
                chat: Some(chat),
                thread: Some(thread),
                subagent: None,
            }),
        )
        .await
        .unwrap()
        .lane_runs()
        .unwrap();
        assert_eq!(lane.queued, Some(earlier));
        assert!(lane.active_run.is_none());
        let other_lane = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::LaneRuns(LaneRunQuery {
                bot,
                chat: Some(chat),
                thread: Some(other_thread),
                subagent: None,
            }),
        )
        .await
        .unwrap()
        .lane_runs()
        .unwrap();
        assert_eq!(other_lane.queued, None);

        let sub_lane = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::LaneRuns(LaneRunQuery {
                bot,
                chat: None,
                thread: None,
                subagent: Some(subagent),
            }),
        )
        .await
        .unwrap()
        .lane_runs()
        .unwrap();
        assert_eq!(sub_lane.queued, Some(sub_queued));
        assert_eq!(sub_lane.active_run, Some(sub_running));

        let active_subs =
            read_projection_snapshot(&pool, space, ReadRequest::ActiveSubagentRuns { bot })
                .await
                .unwrap()
                .active_subagent_runs()
                .unwrap();
        assert_eq!(
            active_subs
                .iter()
                .map(|entry| (entry.run, entry.subagent))
                .collect::<Vec<_>>(),
            vec![(sub_running, subagent), (sub_queued, subagent)]
        );
        assert!(
            read_projection_snapshot(&pool, other_space, ReadRequest::ActiveSubagentRuns { bot })
                .await
                .unwrap()
                .active_subagent_runs()
                .unwrap()
                .is_empty()
        );

        let place = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::QueuePlace(QueuePlaceQuery {
                bot,
                chat,
                thread: Some(thread),
                before: Seq::from_i64(20).unwrap(),
            }),
        )
        .await
        .unwrap()
        .queue_place()
        .unwrap();
        assert_eq!(
            place, 3,
            "running(5) and earlier queued(10) precede seq 20; foreign(0) is invisible"
        );

        assert_eq!(
            read_projection_snapshot(&pool, space, ReadRequest::ActiveTaskForRun { run: running })
                .await
                .unwrap()
                .active_task_for_run()
                .unwrap(),
            Some(task)
        );
        assert_eq!(
            read_projection_snapshot(&pool, space, ReadRequest::ActiveTaskForRun { run: queued })
                .await
                .unwrap()
                .active_task_for_run()
                .unwrap(),
            None,
            "foreign Space Task bound to `queued` is invisible"
        );

        let context = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::DeliveryContext(DeliveryContextQuery {
                bot,
                chat,
                acting,
                thread: Some(thread),
                since: None,
                include_budget: true,
                claim_deliveries_only: false,
            }),
        )
        .await
        .unwrap()
        .delivery_context()
        .unwrap();
        let mut active = context.active_runs.clone();
        active.sort_unstable();
        let mut expected_active = vec![running, earlier, queued, delivery_after];
        expected_active.sort_unstable();
        assert_eq!(active, expected_active);
        assert_eq!(
            context.deliveries_since_user, 1,
            "only this Space's delivery at 25 after User cursor at 10 counts"
        );
        // A Task's claim cursor bounds the count too, and never hides the
        // User Message that resets it: the later cursor is where it starts.
        // A later human cursor at 40 and one more delivery at 42 decide it.
        insert_scope_cursor(&pool, space, chat, Id::new(), 40, Some(thread), None).await;
        let late_anchor = Id::new();
        insert_scope_cursor(&pool, space, chat, late_anchor, 42, Some(thread), Some(bot)).await;
        insert_scope_run(
            &pool,
            space,
            Id::new(),
            chat,
            Some(thread),
            bot,
            acting,
            "subagent_delivery",
            "succeeded",
            late_anchor,
            42,
        )
        .await;
        for (since, expected) in [(Some(25), 1), (Some(43), 0), (None, 1)] {
            let claimed = read_projection_snapshot(
                &pool,
                space,
                ReadRequest::DeliveryContext(DeliveryContextQuery {
                    bot,
                    chat,
                    acting,
                    thread: Some(thread),
                    since: since.and_then(Seq::from_i64),
                    include_budget: true,
                    claim_deliveries_only: false,
                }),
            )
            .await
            .unwrap()
            .delivery_context()
            .unwrap();
            assert_eq!(
                claimed.deliveries_since_user, expected,
                "a claim opened at {since:?} counts the deliveries after the later cursor"
            );
        }
        let other_thread_ctx = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::DeliveryContext(DeliveryContextQuery {
                bot,
                chat,
                acting,
                thread: Some(other_thread),
                since: None,
                include_budget: true,
                claim_deliveries_only: false,
            }),
        )
        .await
        .unwrap()
        .delivery_context()
        .unwrap();
        assert_eq!(other_thread_ctx.deliveries_since_user, 0);
        assert!(other_thread_ctx.active_runs.is_empty());
        // Private-line delivery with missing anchor cursor counts only for
        // `thread: None`.
        insert_scope_run(
            &pool,
            space,
            Id::new(),
            chat,
            None,
            bot,
            acting,
            "subagent_delivery",
            "succeeded",
            Id::new(),
            28,
        )
        .await;
        let private_ctx = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::DeliveryContext(DeliveryContextQuery {
                bot,
                chat,
                acting,
                thread: None,
                since: None,
                include_budget: true,
                claim_deliveries_only: false,
            }),
        )
        .await
        .unwrap()
        .delivery_context()
        .unwrap();
        assert_eq!(private_ctx.deliveries_since_user, 1);

        // Verify the non-partial runtime indexes exist with their expected keys
        // in `pg_indexes` (under the non-owner runtime role, `ANALYZE` is a
        // no-op so PG may break ties between unanalyzed `space_id`-leading
        // non-partial indexes by OID), and prove every partial / cursor index
        // is chosen by `EXPLAIN`.
        for (index, columns) in [
            ("tasks_active_run", "(space_id, active_run_id)"),
            ("runs_chat_seq", "(space_id, chat_id, seq DESC)"),
        ] {
            let def: String = sqlx::query_scalar(
                "SELECT indexdef FROM pg_indexes \
                 WHERE schemaname = current_schema() AND indexname = $1",
            )
            .bind(index)
            .fetch_one(&*pool)
            .await
            .unwrap();
            assert!(def.contains(columns), "expected {columns} in {def}");
        }

        let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
        sqlx::query("SET LOCAL enable_seqscan = off")
            .execute(tx.conn_mut())
            .await
            .unwrap();
        for (sql, expected_index) in [
            (
                "EXPLAIN (FORMAT TEXT) SELECT run_id FROM runs \
                 WHERE space_id = $1 AND bot_id = $2 AND subagent = $3 \
                   AND subagent IS NOT NULL \
                   AND status IN ('queued', 'running', 'waiting') AND status = 'queued' \
                 ORDER BY seq ASC LIMIT 1",
                "runs_active_subagent",
            ),
            (
                "EXPLAIN (FORMAT TEXT) SELECT COUNT(*) FROM runs \
                 WHERE space_id = $1 AND bot_id = $2 AND subagent IS NULL \
                   AND status IN ('queued', 'running') AND seq < 20",
                "runs_active_bot",
            ),
            (
                "EXPLAIN (FORMAT TEXT) SELECT COALESCE(MAX(seq), 0) FROM messages \
                 WHERE space_id = $1 AND chat_id = $2 AND thread_id = $3 AND bot_id IS NULL",
                "messages_chat_thread_seq",
            ),
        ] {
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(*space.as_uuid())
                .bind(bot.to_string());
            if sql.contains("$3") {
                query = query.bind(thread.to_string());
            }
            let plan: Vec<String> = query
                .fetch_all(tx.conn_mut())
                .await
                .unwrap()
                .iter()
                .map(|row| row.get::<String, _>("QUERY PLAN"))
                .collect();
            assert!(
                plan.join("\n").contains(expected_index),
                "expected {expected_index} in plan for `{sql}`: {plan:?}"
            );
        }
        tx.rollback().await.unwrap();

        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn the_standing_steer_and_compaction_reads_are_space_scoped() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let (space, other_space) = (Id::new(), Id::new());
        let (chat, bot, acting, work) = (Id::new(), Id::new(), Id::new(), Id::new());
        let t1 = neha::time::Timestamp::from_microseconds(1_000_000).unwrap();
        let t2 = neha::time::Timestamp::from_microseconds(2_000_000).unwrap();

        // Steer Message + chat-scoped File in `space` vs foreign `other_space`.
        let (steer_msg, shared_file) = (Id::new(), Id::new());
        let author = serde_json::to_string(&neha::record::Author::User(acting)).unwrap();
        for (target_space, file_name) in [(space, "ours.txt"), (other_space, "theirs.txt")] {
            let mut tx = ScopedPgTx::begin_space_tx(&pool, target_space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO file_scopes \
                 (space_id, chat_id, file_id, name, name_folded, media_type, size, sha256, \
                  author, at, seq) \
                 VALUES ($1, $2, $3, $4, $5, 'text/plain', 10, 'abc', $6, 0, 1)",
            )
            .bind(*target_space.as_uuid())
            .bind(chat.to_string())
            .bind(shared_file.to_string())
            .bind(file_name)
            .bind(file_name)
            .bind(&author)
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO messages \
                 (space_id, message_id, chat_id, thread_id, author, text, text_folded, file_id, \
                  at, seq, runs_json, mentions_json, all_bots, compacted) \
                 VALUES ($1, $2, $3, NULL, $4, 'steer', 'steer', $5, 0, 10, '[]', '[]', 0, 0)",
            )
            .bind(*target_space.as_uuid())
            .bind(steer_msg.to_string())
            .bind(chat.to_string())
            .bind(&author)
            .bind(shared_file.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        let steers = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::SteerMessages {
                chat,
                message_ids: vec![steer_msg],
            },
        )
        .await
        .unwrap()
        .steer_messages()
        .unwrap();
        assert!(
            steers
                .model_text(&steers.messages[&steer_msg])
                .contains("name=\"ours.txt\"")
        );

        // Standing active run + quiet unfired check in `space`, plus foreign rows.
        let (active_run, unfired_check, foreign_active) = (Id::new(), Id::new(), Id::new());
        for (target_space, run, quiet, status, at, seq) in [
            (space, active_run, 0, "queued", t1.as_microseconds(), 1),
            (
                space,
                unfired_check,
                1,
                "succeeded",
                t2.as_microseconds(),
                2,
            ),
            (
                other_space,
                foreign_active,
                0,
                "queued",
                t1.as_microseconds(),
                1,
            ),
        ] {
            let mut tx = ScopedPgTx::begin_space_tx(&pool, target_space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO runs (\
                     space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                     origin, standing_work_id, quiet, standing_scheduled_at, status, seq, \
                     usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                     usage_cache_write, usage_output, usage_reasoning, usage_web_search_requests, steps_json, \
                     plan_json, delivered\
                 ) VALUES ($1, $2, $3, $4, $5, 'cmd', 'm', 'automation', $6, $7, $8, $9, $10, \
                            0, 0, 0, 0, 0, 0, 0, 0, '[]', '[]', 0)",
            )
            .bind(*target_space.as_uuid())
            .bind(run.to_string())
            .bind(chat.to_string())
            .bind(bot.to_string())
            .bind(acting.to_string())
            .bind(work.to_string())
            .bind(quiet)
            .bind(at)
            .bind(status)
            .bind(seq)
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        assert_eq!(
            read_projection_snapshot(
                &pool,
                space,
                ReadRequest::AutomationActiveRuns { work: Some(work) }
            )
            .await
            .unwrap()
            .automation_active_runs()
            .unwrap(),
            [active_run]
        );
        let occ = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::AutomationOccurrence {
                work,
                scheduled_at: t2,
            },
        )
        .await
        .unwrap()
        .automation_occurrence()
        .unwrap();
        assert!(occ.firing.is_none());
        assert_eq!(occ.check_run, Some(unfired_check));
        let handled = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::AutomationHandledOccurrences {
                work,
                from: t1,
                until: Some(t2),
            },
        )
        .await
        .unwrap()
        .automation_handled_occurrences()
        .unwrap();
        assert!(handled.contains(&t2));
        assert!(!handled.contains(&t1));
        assert_eq!(
            read_projection_snapshot(&pool, space, ReadRequest::AutomationUnfiredChecks)
                .await
                .unwrap()
                .automation_unfired_checks()
                .unwrap(),
            [unfired_check]
        );

        // Compaction-first HistorySnapshot skips compacted rows < up_to_seq.
        let (compacted_msg, boundary_msg, live_msg, hist_run) =
            (Id::new(), Id::new(), Id::new(), Id::new());
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
        for (id, seq) in [(compacted_msg, 1i64), (boundary_msg, 2), (live_msg, 3)] {
            sqlx::query(
                "INSERT INTO messages \
                 (space_id, message_id, chat_id, thread_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted) \
                 VALUES ($1, $2, $3, NULL, $4, 'm', 'm', $5, $6, '[]', '[]', 0, 0)",
            )
            .bind(*space.as_uuid())
            .bind(id.to_string())
            .bind(chat.to_string())
            .bind(&author)
            .bind(seq * 1_000_000)
            .bind(seq)
            .execute(tx.conn_mut())
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO compactions \
             (space_id, chat_id, thread_id, thread_key, bot_id, up_to_seq, summary, seq) \
             VALUES ($1, $2, NULL, '', $3, 2, 'sum', 2)",
        )
        .bind(*space.as_uuid())
        .bind(chat.to_string())
        .bind(bot.to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
        insert_scope_run(
            &pool, space, hist_run, chat, None, bot, acting, "user", "running", live_msg, 3,
        )
        .await;
        let snapshot = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::HistorySnapshot(crate::store::read::HistoryRequest {
                run: hist_run,
                chat,
                thread: None,
                group: false,
                bot,
                acting,
                after: Seq::ZERO,
                cutoff: Seq::from_i64(3).unwrap(),
                run_seq: Seq::from_i64(3).unwrap(),
                subagent: None,
                message_ids: Vec::new(),
                run_ids: Vec::new(),
                include_subagent_catalog: false,
            }),
        )
        .await
        .unwrap()
        .history_snapshot()
        .unwrap();
        assert!(snapshot.message(compacted_msg).is_none());
        assert!(snapshot.message(boundary_msg).is_some());
        assert!(snapshot.message(live_msg).is_some());

        // Forced plans prove both Automation partial indexes satisfy `ORDER BY seq`
        // directly on PG regardless of shared-schema table statistics.
        let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
        sqlx::query("SET LOCAL enable_seqscan = off")
            .execute(tx.conn_mut())
            .await
            .unwrap();
        sqlx::query("SET LOCAL enable_sort = off")
            .execute(tx.conn_mut())
            .await
            .unwrap();
        for (sql, expected_index) in [
            (
                "EXPLAIN (FORMAT TEXT) SELECT run_id FROM runs \
                 WHERE space_id = $1 AND origin IN ('automation', 'standing_work') \
                   AND status IN ('queued', 'running', 'waiting') \
                   AND standing_work_id = $2 ORDER BY seq ASC",
                "runs_standing_active",
            ),
            (
                "EXPLAIN (FORMAT TEXT) SELECT run_id FROM runs \
                 WHERE space_id = $1 AND quiet = 1 AND standing_work_id = $2 \
                   AND standing_scheduled_at = 100 ORDER BY seq ASC LIMIT 1",
                "runs_standing_quiet",
            ),
        ] {
            let plan: Vec<String> = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(*space.as_uuid())
                .bind(work.to_string())
                .fetch_all(tx.conn_mut())
                .await
                .unwrap()
                .iter()
                .map(|row| row.get::<String, _>("QUERY PLAN"))
                .collect();
            assert!(
                plan.join("\n").contains(expected_index),
                "expected {expected_index} in plan for `{sql}`: {plan:?}"
            );
        }
        tx.rollback().await.unwrap();
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_non_wakeup_commits_skip_redundant_next_wakeup_writes() {
        use std::sync::Arc;

        use neha::record::{Author, EventDraft, EventKind};
        use neha::time::Timestamp;

        use super::PostgresStore;
        use crate::store::{AppendRequest, ProjectedStore};

        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL wakeup skip test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let pg = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let projected = ProjectedStore::open_with_clock(
            pg.clone(),
            std::sync::Arc::new(crate::store::SystemClock),
        )
        .await
        .unwrap();

        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let msg = Id::new();
        let run = Id::new();
        let action = Id::new();

        // First commit after lease acquire MUST write space_next_wakeups even though
        // UserJoined/ComputerCreated/BotCreated/ChatCreated do not change the deadline.
        projected
            .append(AppendRequest::new(
                Id::new(),
                "wakeup:setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "local", "workspace": "/tmp"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(
            pg.wakeup_write_count(),
            1,
            "first planned commit on a fresh lease must persist space_next_wakeups"
        );

        // Non-wakeup MessageAdded commits with unchanged next_wakeup_at skip the SQL write.
        projected
            .append(AppendRequest::new(
                Id::new(),
                "wakeup:msg1".to_owned(),
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": msg, "chat": chat, "text": "hello"}),
                )],
            ))
            .await
            .unwrap();
        assert_eq!(
            pg.wakeup_write_count(),
            1,
            "non-wakeup MessageAdded with unchanged next_wakeup_at must skip write_next_wakeup"
        );

        // Wakeup-affecting RunQueued + RunStarted writes space_next_wakeups.
        projected
            .append(AppendRequest::new(
                Id::new(),
                "wakeup:run".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({"run": run, "chat": chat, "bot": bot, "command": run, "message": msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": run, "chat": chat, "bot": bot, "command": run, "message": msg}),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
        let after_run_start = pg.wakeup_write_count();
        assert_eq!(after_run_start, 2);

        // ActionStarted, ActionFinished, RunReply, RunStep all skip write_next_wakeup!
        for (key, draft) in [
            (
                "wakeup:action-start",
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({"run": run, "action": action, "step": 1, "tool": "shell", "arguments": {"command": "echo hi"}}),
                )
                .acting(owner),
            ),
            (
                "wakeup:action-finish",
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({"run": run, "action": action, "step": 1, "tool": "shell", "status": "succeeded", "output": "hi"}),
                )
                .acting(owner),
            ),
            (
                "wakeup:run-reply",
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({"run": run, "step": 1, "content": "done", "calls": []}),
                )
                .acting(owner),
            ),
            (
                "wakeup:run-step",
                EventDraft::new(
                    EventKind::RunStep,
                    Author::Bot(bot),
                    json!({"run": run, "step": 1, "tool_calls": 1}),
                )
                .acting(owner),
            ),
        ] {
            projected
                .append(AppendRequest::new(Id::new(), key.to_owned(), vec![draft]))
                .await
                .unwrap();
        }
        assert_eq!(
            pg.wakeup_write_count(),
            after_run_start,
            "ActionStarted/ActionFinished/RunReply/RunStep must skip redundant space_next_wakeups writes"
        );

        // Adding a scheduled Automation writes the new deadline to PostgreSQL.
        let due = Timestamp::from_microseconds(Timestamp::now().as_microseconds() + 3_600_000_000)
            .unwrap();
        let work = Id::new();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "wakeup:standing".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        json!({
                            "work": work,
                            "bot": bot,
                            "conversation": chat,
                            "creator": owner,
                            "name": "Later",
                            "prompt": "check",
                            "trigger": {"kind": "schedule", "at": due},
                            "time_zone": "UTC",
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(pg.wakeup_write_count(), after_run_start + 1);
        let persisted = crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap();
        assert_eq!(persisted, Some(due));

        // A subsequent non-wakeup commit while a deadline IS scheduled still skips the write.
        projected
            .append(AppendRequest::new(
                Id::new(),
                "wakeup:msg2".to_owned(),
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": Id::new(), "chat": chat, "text": "still quiet"}),
                )],
            ))
            .await
            .unwrap();
        assert_eq!(pg.wakeup_write_count(), after_run_start + 1);

        projected.checkpoint().await.unwrap();
        drop(projected);
        pool.close().await;
    }

    #[tokio::test]
    async fn archive_wakeup_rows_are_cached_and_invalidated_by_ledger_writes() {
        use std::sync::Arc;

        use neha::record::{Author, EventDraft, EventKind};
        use neha::time::Timestamp;

        use super::PostgresStore;
        use crate::store::archive::{
            ARCHIVE_RESUME_MICROS, WorkspaceArchiveRow, WorkspaceArchiveState,
        };
        use crate::store::{AppendRequest, ArchiveStore, ProjectedStore};

        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL archive wakeup cache test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let pg = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let projected = ProjectedStore::open_with_clock(
            pg.clone(),
            std::sync::Arc::new(crate::store::SystemClock),
        )
        .await
        .unwrap();
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let now = Timestamp::now().as_microseconds();
        let day = 86_400_000_000_i64;

        // Opening primed the empty archive cache with one read. Hot appends
        // with the default disabled policy must not query the archive ledger.
        let after_open = pg.archive_wakeup_reads();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "archive-cache:setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(pg.archive_wakeup_reads(), after_open);

        // A ledger write invalidates the cache and re-primes it once. The
        // active row contributes nothing while archiving is disabled.
        pg.upsert_workspace_archive(WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: computer,
            state: WorkspaceArchiveState::Active,
            last_awake_at: now,
            unassigned_since: None,
            archive_generation: 0,
            object_key: None,
            sha256: None,
            bytes: None,
            updated_at: now,
        })
        .await
        .unwrap();
        let after_active = pg.archive_wakeup_reads();
        assert!(
            after_active > after_open,
            "the ledger write must refresh the cache"
        );
        projected
            .append(AppendRequest::new(
                Id::new(),
                "archive-cache:message-1".to_owned(),
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": Id::new(), "chat": chat, "text": "quiet"}),
                )],
            ))
            .await
            .unwrap();
        assert_eq!(
            pg.archive_wakeup_reads(),
            after_active,
            "a hot append reuses the cached archive rows"
        );

        // Enabling archiving uses the cached row without another ledger read
        // and publishes its idle deadline.
        pg.set_workspace_archive_idle_days(7);
        projected
            .append(AppendRequest::new(
                Id::new(),
                "archive-cache:message-2".to_owned(),
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": Id::new(), "chat": chat, "text": "still quiet"}),
                )],
            ))
            .await
            .unwrap();
        assert_eq!(pg.archive_wakeup_reads(), after_active);
        assert_eq!(
            crate::postgres::cluster::next_wakeup(&pool, space)
                .await
                .unwrap(),
            Some(Timestamp::from_microseconds(now + 7 * day).unwrap())
        );

        // Turning archiving off still keeps an in-flight transfer's resume
        // deadline alive, even though the active row contributes nothing.
        pg.set_workspace_archive_idle_days(0);
        let in_flight = Id::new();
        pg.upsert_workspace_archive(WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: in_flight,
            state: WorkspaceArchiveState::Archiving,
            last_awake_at: now,
            unassigned_since: None,
            archive_generation: 1,
            object_key: Some("archives/in-flight.tar.gz".to_owned()),
            sha256: None,
            bytes: None,
            updated_at: now,
        })
        .await
        .unwrap();
        let after_in_flight = pg.archive_wakeup_reads();
        assert!(after_in_flight > after_active);
        let resumed = crate::postgres::cluster::next_wakeup(&pool, space)
            .await
            .unwrap()
            .expect("an in-flight transfer keeps a resume deadline");
        assert!(
            resumed.as_microseconds() >= now + ARCHIVE_RESUME_MICROS,
            "the resume deadline is at least now + {ARCHIVE_RESUME_MICROS}us"
        );
        projected
            .append(AppendRequest::new(
                Id::new(),
                "archive-cache:message-3".to_owned(),
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": Id::new(), "chat": chat, "text": "still awake"}),
                )],
            ))
            .await
            .unwrap();
        assert_eq!(
            pg.archive_wakeup_reads(),
            after_in_flight,
            "in-flight rows are served from the cache too"
        );
        assert!(
            crate::postgres::cluster::next_wakeup(&pool, space)
                .await
                .unwrap()
                .is_some(),
            "the resume deadline survives the hot append"
        );

        drop(projected);
        pool.close().await;
    }

    #[tokio::test]
    async fn uncommitted_archive_ledger_refresh_keeps_the_wakeup_cache_empty() {
        use std::sync::Arc;

        use neha::time::Timestamp;

        use super::PostgresStore;
        use crate::db::begin_fenced;
        use crate::store::archive::{
            self, ARCHIVE_RESUME_MICROS, WorkspaceArchiveRow, WorkspaceArchiveState,
        };
        use crate::store::{ArchiveStore, WakeupContext};

        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL uncommitted archive wakeup cache test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let pg = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let now = Timestamp::now().as_microseconds();
        // Attach a projection context so every ledger mutation recomputes the
        // effective wakeup. The projection base is empty: only archive rows
        // contribute a deadline.
        pg.set_wakeup_context(Some(WakeupContext {
            write_lock: Arc::new(tokio::sync::Mutex::new(())),
            base: Arc::new(|_| Some(None)),
        }));
        let active = |computer: Id, awake: i64| WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: computer,
            state: WorkspaceArchiveState::Active,
            last_awake_at: awake,
            unassigned_since: None,
            archive_generation: 0,
            object_key: None,
            sha256: None,
            bytes: None,
            updated_at: awake,
        };

        // A committed ledger write primes the cache with its committed rows.
        pg.upsert_workspace_archive(active(Id::new(), now))
            .await
            .unwrap();
        assert!(
            pg.cached_archive_wakeup_rows().is_some(),
            "a committed ledger write primes the wakeup cache"
        );
        let primed_reads = pg.archive_wakeup_reads();

        // A ledger transaction writes an in-flight row and refreshes the
        // wakeup, then is dropped before commit. It scheduled a resume
        // deadline in the transaction, but neither that write nor its row may
        // survive the rollback.
        let rolled_back = Id::new();
        let mut tx = begin_fenced(&pool, space, &pg.lease).await.unwrap();
        archive::upsert_workspace_archive(
            &mut tx.exec(),
            &WorkspaceArchiveRow {
                multipart_upload_id: None,
                computer_id: rolled_back,
                state: WorkspaceArchiveState::Archiving,
                last_awake_at: now,
                unassigned_since: None,
                archive_generation: 1,
                object_key: Some("archives/uncommitted.tar.gz".to_owned()),
                sha256: None,
                bytes: None,
                updated_at: now,
            },
        )
        .await
        .unwrap();
        let context = pg.wakeup_context();
        let wakeup = pg
            .refresh_archive_wakeup_in_tx(&mut tx, context.as_ref(), Timestamp::now())
            .await
            .unwrap();
        assert!(
            wakeup
                .wrote
                .flatten()
                .is_some_and(|due| due.as_microseconds() >= now + ARCHIVE_RESUME_MICROS),
            "the transaction would have scheduled the in-flight resume deadline"
        );
        assert!(
            wakeup.rows.is_some(),
            "the refresh read the ledger rows inside the transaction"
        );
        assert!(
            pg.archive_wakeup_reads() > primed_reads,
            "the in-flight refresh read the ledger"
        );
        drop(tx);
        assert!(
            pg.cached_archive_wakeup_rows().is_none(),
            "an uncommitted refresh must not leave its rows in the wakeup cache"
        );
        assert_eq!(
            crate::postgres::cluster::next_wakeup(&pool, space)
                .await
                .unwrap(),
            None,
            "the rolled-back transaction persisted no deadline"
        );

        // The next committed ledger write re-reads the database and caches
        // only the real committed rows.
        let reads_before = pg.archive_wakeup_reads();
        pg.upsert_workspace_archive(active(Id::new(), now))
            .await
            .unwrap();
        assert_eq!(
            pg.archive_wakeup_reads(),
            reads_before + 1,
            "the next write re-reads the ledger once"
        );
        let cached = pg
            .cached_archive_wakeup_rows()
            .expect("the committed write primed the cache again");
        assert_eq!(
            cached.len(),
            2,
            "only the two committed Active rows are cached: {cached:?}"
        );
        assert!(
            !format!("{cached:?}").contains("Archiving"),
            "the rolled-back in-flight row never entered the cache: {cached:?}"
        );

        drop(pg);
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_nul_bytes_in_projected_text_and_reasoning_persist_without_0x00_error() {
        use std::sync::Arc;

        use neha::record::{Author, EventDraft, EventKind};

        use super::PostgresStore;
        use crate::store::{AppendRequest, ProjectedStore, RecordBackend};

        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let pg = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let projected = ProjectedStore::open_with_clock(
            pg.clone(),
            std::sync::Arc::new(crate::store::SystemClock),
        )
        .await
        .unwrap();

        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let msg = Id::new();
        let run = Id::new();
        let action = Id::new();

        // Simulate legacy events or pasted text containing embedded NUL bytes (`\0`).
        // PostgreSQL TEXT columns reject 0x00, so projection writes replace NUL with
        // U+FFFD and reasoning writes replace NUL with a 1-byte space rather than
        // aborting the transaction.
        let setup_commit = projected
            .append(AppendRequest::new(
                Id::new(),
                "nul:setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "local", "workspace": "/tmp"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": msg, "chat": chat, "text": "paste\0here"}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({"run": run, "chat": chat, "bot": bot, "command": run, "message": msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": run, "chat": chat, "bot": bot, "command": run, "message": msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": run, "action": action, "step": 1, "tool": "shell", "arguments": {"command": "head -60 /bin/ls"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "action": action,
                            "step": 1,
                            "tool": "shell",
                            "status": "succeeded",
                            "output": "exit code: 0\nstdout:\n\x7fELF\x00\x00done",
                            "error": "warn\x00note",
                            "truncated": false,
                            "omitted_bytes": 0,
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();

        let msg_seq = setup_commit
            .events
            .iter()
            .find(|event| event.kind == EventKind::MessageAdded)
            .expect("MessageAdded event recorded")
            .seq;
        let reasoning = neha_record::store::ReasoningRow {
            text: Some("think\0step".to_owned()),
            preview: "think\0step".to_owned(),
            text_bytes: "think\0step".len() as u64,
            omitted_bytes: 0,
            redacted: false,
        };
        projected
            .append(
                AppendRequest::new(
                    Id::new(),
                    "nul:reasoning-and-compaction".to_owned(),
                    vec![
                        EventDraft::new(
                            EventKind::RunReply,
                            Author::Bot(bot),
                            json!({"run": run, "step": 1, "content": "done\0ok", "calls": []}),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::ChatCompacted,
                            Author::Bot(bot),
                            json!({
                                "chat": chat,
                                "thread": null,
                                "bot": bot,
                                "up_to_seq": msg_seq,
                                "summary": "compact\0summary",
                            }),
                        )
                        .acting(owner),
                    ],
                )
                .with_reasoning(neha_record::store::ReasoningWrite {
                    run,
                    step: 1,
                    row: Some(reasoning),
                }),
            )
            .await
            .unwrap();

        let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
            .await
            .unwrap();
        let (stored_output, stored_error): (String, Option<String>) = sqlx::query_as(
            "SELECT output, error FROM run_actions WHERE space_id = $1 AND action_id = $2",
        )
        .bind(*space.as_uuid())
        .bind(action.to_string())
        .fetch_one(tx.conn_mut())
        .await
        .unwrap();
        assert_eq!(
            stored_output,
            "exit code: 0\nstdout:\n\x7fELF\u{FFFD}\u{FFFD}done"
        );
        assert_eq!(stored_error.as_deref(), Some("warn\u{FFFD}note"));

        let (stored_message, stored_compacted_summary): (String, Option<String>) = sqlx::query_as(
            "SELECT text, compacted_summary FROM messages WHERE space_id = $1 AND message_id = $2",
        )
        .bind(*space.as_uuid())
        .bind(msg.to_string())
        .fetch_one(tx.conn_mut())
        .await
        .unwrap();
        assert_eq!(stored_message, "paste\u{FFFD}here");
        assert_eq!(
            stored_compacted_summary.as_deref(),
            Some("compact\u{FFFD}summary")
        );
        tx.commit().await.unwrap();

        let stored_reasoning = pg.reasoning(run, 1).await.unwrap().unwrap();
        assert_eq!(stored_reasoning.row.text.as_deref(), Some("think step"));
        assert_eq!(stored_reasoning.row.preview, "think step");

        projected.checkpoint().await.unwrap();
        drop(projected);
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_open_refuses_lagging_pre_78_space_without_min_reader_version() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();

        // Seed a pre-78 Space that has advanced events (`last_seq = 5`),
        // lagging `projection_seq = 2`, and no per-Space `min_reader_version`
        // row while `neha_schema.min_reader_version` is already >= 78.
        let mut tx = crate::db::ScopedPgTx::begin_space_tx(&pool, space)
            .await
            .unwrap();
        sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 5)")
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        sqlx::query("INSERT INTO meta (space_id, key, value) VALUES ($1, 'projection_seq', '2')")
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let err = super::PostgresStore::open((*pool).clone(), space)
            .await
            .err();
        assert!(
            matches!(err, Some(crate::store::SqlError::Refused(_))),
            "opening a lagging pre-78 Space must refuse before inserting min_reader_version: {err:?}"
        );

        // Verify min_reader_version was NOT written by the refused open.
        let mut tx = crate::db::ScopedPgTx::begin_read(&pool, space)
            .await
            .unwrap();
        let stored_min: Option<String> = sqlx::query_scalar(
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(*space.as_uuid())
        .fetch_optional(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(stored_min, None);
    }

    #[tokio::test]
    async fn deferred_wake_due_is_cached_and_invalidated_by_mutators() {
        use std::sync::Arc;

        use neha::record::{Author, EventDraft, EventKind};
        use neha::time::Timestamp;
        use neha_record::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};

        use super::PostgresStore;
        use crate::store::{AppendRequest, DeferredWakeStore, ProjectedStore};

        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL deferred wake cache test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let pg = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let projected = ProjectedStore::open_with_clock(
            pg.clone(),
            std::sync::Arc::new(crate::store::SystemClock),
        )
        .await
        .unwrap();
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();

        // First planned append misses the deferred-wake cache once and caches `None`.
        projected
            .append(AppendRequest::new(
                Id::new(),
                "dw-cache:setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                ],
            ))
            .await
            .unwrap();
        let after_first = pg.deferred_wake_wakeup_reads();
        assert_eq!(after_first, 1);

        // Subsequent appends hit the cached `None` without querying `deferred_wakes`.
        projected
            .append(AppendRequest::new(
                Id::new(),
                "dw-cache:msg1".to_owned(),
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": Id::new(), "chat": chat, "text": "hi"}),
                )],
            ))
            .await
            .unwrap();
        assert_eq!(pg.deferred_wake_wakeup_reads(), after_first);

        // Upserting a pending deferred wake invalidates both caches and nudges
        // `space_next_wakeups`.
        let now = Timestamp::now();
        let due = Timestamp::from_microseconds(now.as_microseconds() + 120_000_000).unwrap();
        pg.upsert_deferred_wake(DeferredWakeRow {
            bot_id: bot,
            chat_id: chat,
            thread_id: None,
            acting_user_id: owner,
            origin_run_id: Id::new(),
            origin_message_id: Id::new(),
            origin_automation_id: None,
            origin_attended: true,
            externally_tainted: false,
            reason: "check build".to_owned(),
            due_at: Some(due),
            consecutive_wakes: 0,
            status: DeferredWakeStatus::Pending,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
        assert_eq!(
            crate::postgres::cluster::next_wakeup(&pool, space)
                .await
                .unwrap(),
            Some(due)
        );
        assert!(pg.cached_deferred_wake_due().is_none());

        // Next append reloads the cache once (`Some(due)`), then caches it.
        projected
            .append(AppendRequest::new(
                Id::new(),
                "dw-cache:msg2".to_owned(),
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": Id::new(), "chat": chat, "text": "waiting"}),
                )],
            ))
            .await
            .unwrap();
        assert_eq!(pg.deferred_wake_wakeup_reads(), after_first + 1);
        assert_eq!(pg.cached_deferred_wake_due(), Some(Some(due)));

        // Cancelling invalidates both caches so the next append clears stale
        // `space_next_wakeups`.
        let cancelled = pg
            .cancel_pending_deferred_wakes(chat, None, Some(bot), None, now)
            .await
            .unwrap();
        assert_eq!(cancelled, 1);
        assert!(pg.cached_deferred_wake_due().is_none());

        projected
            .append(AppendRequest::new(
                Id::new(),
                "dw-cache:msg3".to_owned(),
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": Id::new(), "chat": chat, "text": "cancelled"}),
                )],
            ))
            .await
            .unwrap();
        assert_eq!(pg.deferred_wake_wakeup_reads(), after_first + 2);
        assert_eq!(
            crate::postgres::cluster::next_wakeup(&pool, space)
                .await
                .unwrap(),
            None
        );

        projected.checkpoint().await.unwrap();
        drop(projected);
        pool.close().await;
    }
}
