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
use tokio::sync::Mutex;
#[cfg(test)]
use tokio::sync::Semaphore;

use crate::db::{DbExec, ScopedPgTx, begin_fenced, set_space_config};
use crate::entities::DualWriteOptions;
use crate::postgres::cluster::{self, ClusterNode};
use crate::postgres::lease::SpaceLease;
#[cfg(test)]
use crate::postgres::space_semaphore;
use crate::postgres::{SPACE_TABLES, verify_runtime_role, verify_schema_versions};
use crate::projection::ProjectionMetadata;
use crate::schema::{
    BACKGROUND_PROCESSES_SCHEMA_VERSION, COMMAND_TTL_SCHEMA_VERSION,
    CONFIG_ENTITIES_SOT_SCHEMA_VERSION, CORE_ENTITIES_SOT_SCHEMA_VERSION,
    EVENT_RETENTION_SCHEMA_VERSION, LARGE_COLLECTIONS_SOT_SCHEMA_VERSION,
    RUN_ACTIONS_SOT_SCHEMA_VERSION, WORKSPACE_ARCHIVES_SCHEMA_VERSION,
};
use neha_record::commit::CommitPlan;
use neha_record::config::{RETENTION_DELETE_BATCH_SIZE, WorkspaceArchivePolicy};
use neha_record::ownership::OwnershipGuard;
#[cfg(test)]
use neha_record::state::wakeup::event_affects_wakeup;
use neha_record::state::{State, WakeupState};
use neha_record::store::PruneEventsReport;

use super::archive::WorkspaceArchiveRow;
use super::preload::{PreloadBatch, PreloadError, PreloadRequest};
#[cfg(test)]
use super::read::{HistoryRequest, MessageSearch, StandingBaselineRequest};
use super::read::{ReadRequest, ReadResponse};
use super::rows::{
    BotCostTotals, ComputeUsageRecordRow, RunCostTotals, StoredMemberQuota, StoredQuotaPolicy,
    UsageRecordRow,
};
use super::sql_error::SqlError;

use super::{
    AppendPlanner, AppendRequest, AppendResult, CommandRecord, EventPage, MemberQuotaWrite,
    PlannedAppend, Projection, QuotaPolicyWrite, RawEventPage, ReadBackend, ReasoningSummary,
    RecordBackend, Routing, RoutingIds, StoreError, StoreReader, StoredChannelConnection,
    StoredPushSubscription, StoredReasoning, StoredRunMetadata, StoredSecret, StoredVaultValue,
    WakeupContext, append, archive, auxiliary, background, billing, channel, projection_metadata,
    reads,
};

const PAGE_SIZE: usize = 256;

/// The one-way mixed-version gate for background process persistence.
///
/// A Pod that opens a Space while `min_reader_version` is below schema 44 must
/// not record background processes: a reader older than
/// [`BACKGROUND_PROCESSES_SCHEMA_VERSION`] cannot project the `ProcessEvent`
/// Run origin those processes wake. The gate is observed lazily and latches
/// open once the fixed baseline is observed, so the steady state performs no
/// extra query.
#[derive(Debug, Default)]
struct BackgroundProcessesReady(AtomicBool);

impl BackgroundProcessesReady {
    fn is_open(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn open(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Latches `ready` open and returns the resulting gate value.
    fn observe(&self, ready: bool) -> bool {
        if ready {
            self.open();
        }
        self.is_open()
    }
}

/// The one-way mixed-version gate for Workspace archive persistence.
///
/// A Pod that opens a Space while `min_reader_version` is below schema 45 must
/// not create archive rows or publish an archive deadline into
/// `space_next_wakeups`: a reader older than
/// [`WORKSPACE_ARCHIVES_SCHEMA_VERSION`] cannot understand the table and would
/// overwrite the wakeup with its own projection-only deadline. A schema 45
/// reader already preserves archive wakeups, so the gate stays open during the
/// v45 to v46 rollout. It is observed lazily and latches open once the fixed
/// baseline is observed, so the steady state performs no extra query.
#[derive(Debug, Default)]
struct WorkspaceArchivesReady(AtomicBool);

impl WorkspaceArchivesReady {
    fn is_open(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn open(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Latches `ready` open and returns the resulting gate value.
    fn observe(&self, ready: bool) -> bool {
        if ready {
            self.open();
        }
        self.is_open()
    }
}

/// One-way mixed-version gate for bounded `events` retention pruning (`>= 47`).
#[derive(Debug, Default)]
struct EventRetentionReady(AtomicBool);

impl EventRetentionReady {
    fn is_open(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn observe(&self, ready: bool) -> bool {
        if ready {
            self.0.store(true, Ordering::Release);
        }
        self.is_open()
    }
}

/// One-way mixed-version gate for `commands` 7-day TTL pruning (`>= 48`).
#[derive(Debug, Default)]
struct CommandTtlReady(AtomicBool);

impl CommandTtlReady {
    fn is_open(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn observe(&self, ready: bool) -> bool {
        if ready {
            self.0.store(true, Ordering::Release);
        }
        self.is_open()
    }
}

/// One-way mixed-version gate for stopping `proj_runs.actions_json` writes (`>= 49`).
#[derive(Debug, Default)]
struct RunActionsSotReady(AtomicBool);

impl RunActionsSotReady {
    fn is_open(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn observe(&self, ready: bool) -> bool {
        if ready {
            self.0.store(true, Ordering::Release);
        }
        self.is_open()
    }

    async fn check(&self, pool: &PgPool) -> Result<bool, SqlError> {
        if self.is_open() {
            return Ok(true);
        }
        let minimum: Option<Option<i64>> =
            sqlx::query_scalar("SELECT min_reader_version FROM neha_schema")
                .fetch_optional(pool)
                .await?;
        Ok(self.observe(
            minimum
                .flatten()
                .is_some_and(|minimum| minimum >= RUN_ACTIONS_SOT_SCHEMA_VERSION),
        ))
    }
}

/// One-way mixed-version gate for stopping dual-write of `memory`,
/// `vault_request`, and `vault_use` into `space_entities` (`>= 50`).
#[derive(Debug, Default)]
struct LargeCollectionsSotReady(AtomicBool);

impl LargeCollectionsSotReady {
    fn is_open(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn observe(&self, ready: bool) -> bool {
        if ready {
            self.0.store(true, Ordering::Release);
        }
        self.is_open()
    }

    async fn check(&self, pool: &PgPool) -> Result<bool, SqlError> {
        if self.is_open() {
            return Ok(true);
        }
        let minimum: Option<Option<i64>> =
            sqlx::query_scalar("SELECT min_reader_version FROM neha_schema")
                .fetch_optional(pool)
                .await?;
        Ok(self.observe(
            minimum
                .flatten()
                .is_some_and(|minimum| minimum >= LARGE_COLLECTIONS_SOT_SCHEMA_VERSION),
        ))
    }

    async fn check_in_tx(&self, conn: &mut sqlx::PgConnection) -> Result<bool, SqlError> {
        if self.is_open() {
            return Ok(true);
        }
        let minimum: Option<Option<i64>> = sqlx::query_scalar(
            "SELECT COALESCE(min_reader_version, version) FROM neha_schema LIMIT 1",
        )
        .fetch_optional(&mut *conn)
        .await?;
        Ok(self.observe(
            minimum
                .flatten()
                .is_some_and(|minimum| minimum >= LARGE_COLLECTIONS_SOT_SCHEMA_VERSION),
        ))
    }
}

/// One-way mixed-version gate for stopping dual-write of Batch 1 core runtime
/// entities (`bot`, `computer`, `computer_grant`, `chat`, `group`, `board`,
/// `standing_work`) into `space_entities` (`>= 51`).
#[derive(Debug, Default)]
struct CoreEntitiesSotReady(AtomicBool);

impl CoreEntitiesSotReady {
    fn is_open(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn observe(&self, ready: bool) -> bool {
        if ready {
            self.0.store(true, Ordering::Release);
        }
        self.is_open()
    }

    async fn check(&self, pool: &PgPool) -> Result<bool, SqlError> {
        if self.is_open() {
            return Ok(true);
        }
        let minimum: Option<Option<i64>> =
            sqlx::query_scalar("SELECT min_reader_version FROM neha_schema")
                .fetch_optional(pool)
                .await?;
        Ok(self.observe(
            minimum
                .flatten()
                .is_some_and(|minimum| minimum >= CORE_ENTITIES_SOT_SCHEMA_VERSION),
        ))
    }

    async fn check_in_tx(&self, conn: &mut sqlx::PgConnection) -> Result<bool, SqlError> {
        if self.is_open() {
            return Ok(true);
        }
        let minimum: Option<Option<i64>> = sqlx::query_scalar(
            "SELECT COALESCE(min_reader_version, version) FROM neha_schema LIMIT 1",
        )
        .fetch_optional(&mut *conn)
        .await?;
        Ok(self.observe(
            minimum
                .flatten()
                .is_some_and(|minimum| minimum >= CORE_ENTITIES_SOT_SCHEMA_VERSION),
        ))
    }
}

/// One-way mixed-version gate for stopping dual-write of Batch 2 entities (all
/// remaining 31 entity kinds) into `space_entities` (`>= 52`).
#[derive(Debug, Default)]
struct ConfigEntitiesSotReady(AtomicBool);

impl ConfigEntitiesSotReady {
    fn is_open(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn observe(&self, ready: bool) -> bool {
        if ready {
            self.0.store(true, Ordering::Release);
        }
        self.is_open()
    }

    async fn check(&self, pool: &PgPool) -> Result<bool, SqlError> {
        if self.is_open() {
            return Ok(true);
        }
        let minimum: Option<Option<i64>> =
            sqlx::query_scalar("SELECT min_reader_version FROM neha_schema")
                .fetch_optional(pool)
                .await?;
        Ok(self.observe(
            minimum
                .flatten()
                .is_some_and(|minimum| minimum >= CONFIG_ENTITIES_SOT_SCHEMA_VERSION),
        ))
    }

    async fn check_in_tx(&self, conn: &mut sqlx::PgConnection) -> Result<bool, SqlError> {
        if self.is_open() {
            return Ok(true);
        }
        let minimum: Option<Option<i64>> = sqlx::query_scalar(
            "SELECT COALESCE(min_reader_version, version) FROM neha_schema LIMIT 1",
        )
        .fetch_optional(&mut *conn)
        .await?;
        Ok(self.observe(
            minimum
                .flatten()
                .is_some_and(|minimum| minimum >= CONFIG_ENTITIES_SOT_SCHEMA_VERSION),
        ))
    }
}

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
    #[cfg(test)]
    semaphore: Arc<Semaphore>,
    lease: SpaceLease,
    closed: AtomicBool,
    /// Latches the mixed-version background-process gate open for this Pod.
    background_processes_ready: BackgroundProcessesReady,
    /// Latches the mixed-version Workspace archive gate open for this Pod.
    workspace_archives_ready: WorkspaceArchivesReady,
    /// Latches the mixed-version `events` retention gate open (`>= 47`).
    event_retention_ready: EventRetentionReady,
    /// Latches the mixed-version `commands` TTL gate open (`>= 48`).
    command_ttl_ready: CommandTtlReady,
    /// Latches the mixed-version schema 49 gate open (`>= 49`).
    run_actions_sot_ready: RunActionsSotReady,
    /// Latches the mixed-version schema 50 gate open (`>= 50`) for stopping
    /// dual-write of `memory`/`vault_request`/`vault_use` into `space_entities`.
    large_collections_sot_ready: LargeCollectionsSotReady,
    /// Latches the mixed-version schema 51 gate open (`>= 51`) for stopping
    /// dual-write of Batch 1 core runtime entities into `space_entities`.
    core_entities_sot_ready: CoreEntitiesSotReady,
    /// Latches the mixed-version schema 52 gate open (`>= 52`) for stopping
    /// dual-write of Batch 2 config/active-run entities into `space_entities`.
    config_entities_sot_ready: ConfigEntitiesSotReady,
    /// Silent days before an eligible Workspace is archived; zero disables it.
    workspace_archive_idle_days: AtomicU64,
    /// False when `NEHA_WORKER_ALWAYS_ON` keeps every Worker awake.
    workspace_archive_enabled: AtomicBool,
    /// Live projection context for refreshing the wakeup index after an
    /// archive ledger mutation; absent on a bare `Store`.
    wakeup_context: std::sync::Mutex<Option<WakeupContext>>,
    /// Last `space_next_wakeups` value committed on this lease; `None` forces
    /// the next planned commit to write so a freshly acquired lease never drops
    /// its initial persistence.
    last_persisted_wakeup: std::sync::Mutex<Option<Option<Timestamp>>>,
    #[cfg(test)]
    wakeup_write_count: std::sync::atomic::AtomicU64,
    #[cfg(any(test, feature = "test-support"))]
    refused_appends: std::sync::Mutex<Vec<String>>,
    #[cfg(any(test, feature = "test-support"))]
    refused_appends_before_commit: std::sync::Mutex<Vec<String>>,
    #[cfg(any(test, feature = "test-support"))]
    refused_push_saves: AtomicU32,
    /// Raw fixtures bypass the production marker gate unless a test explicitly
    /// enforces it. Production builds have no such bypass.
    #[cfg(any(test, feature = "test-support"))]
    marker_guard_bypass: AtomicBool,
}

/// A reader that survives the writer and never releases its lease.
pub struct PostgresReader {
    pool: PgPool,
    space_id: Id,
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

    fn standing_prompt_source(
        &self,
        work: Id,
    ) -> BoxFuture<'_, Result<Option<(String, Id)>, StoreError>> {
        Box::pin(async move {
            read_standing_prompt_source(&self.pool, self.space_id, work)
                .await
                .map_err(StoreError::from)
        })
    }

    fn projection_read(
        &self,
        request: ReadRequest,
    ) -> BoxFuture<'_, Result<ReadResponse, StoreError>> {
        Box::pin(async move {
            read_projection_snapshot(&self.pool, self.space_id, request)
                .await
                .map_err(StoreError::from)
        })
    }

    fn preload(
        &self,
        request: PreloadRequest,
    ) -> BoxFuture<'_, Result<PreloadBatch, PreloadError>> {
        Box::pin(read_preload(&self.pool, self.space_id, request))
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

    fn standing_prompt_source(
        &self,
        work: Id,
    ) -> BoxFuture<'_, Result<Option<(String, Id)>, StoreError>> {
        Box::pin(async move {
            read_standing_prompt_source(&self.pool, self.space_id, work)
                .await
                .map_err(StoreError::from)
        })
    }

    fn projection_read(
        &self,
        request: ReadRequest,
    ) -> BoxFuture<'_, Result<ReadResponse, StoreError>> {
        Box::pin(async move {
            read_projection_snapshot(&self.pool, self.space_id, request)
                .await
                .map_err(StoreError::from)
        })
    }

    fn preload(
        &self,
        request: PreloadRequest,
    ) -> BoxFuture<'_, Result<PreloadBatch, PreloadError>> {
        Box::pin(read_preload(&self.pool, self.space_id, request))
    }
}

impl PostgresStore {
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
            let compute_pool = neha::compute_pool::compute_pool_from_env()
                .map_err(|error| SqlError::Corrupt(error.to_string()))?;
            ClusterNode::start(
                control_pool.clone(),
                std::env::var("NEHA_POD_ADDR").unwrap_or_default(),
                &compute_pool,
            )
            .await?
        };
        let lease = SpaceLease::acquire(control_pool, space_id, node).await?;
        let opened = async {
            let space_scope = initialize_metadata(&pool, space_id, &lease).await?;
            Ok::<Self, SqlError>(Self {
                pool,
                space_id,
                space_scope,
                write_lock: Mutex::new(()),
                #[cfg(test)]
                semaphore: space_semaphore(space_id),
                lease: lease.clone(),
                closed: AtomicBool::new(false),
                background_processes_ready: BackgroundProcessesReady::default(),
                workspace_archives_ready: WorkspaceArchivesReady::default(),
                event_retention_ready: EventRetentionReady::default(),
                command_ttl_ready: CommandTtlReady::default(),
                run_actions_sot_ready: RunActionsSotReady::default(),
                large_collections_sot_ready: LargeCollectionsSotReady::default(),
                core_entities_sot_ready: CoreEntitiesSotReady::default(),
                config_entities_sot_ready: ConfigEntitiesSotReady::default(),
                workspace_archive_idle_days: AtomicU64::new(0),
                workspace_archive_enabled: AtomicBool::new(true),
                wakeup_context: std::sync::Mutex::new(None),
                last_persisted_wakeup: std::sync::Mutex::new(None),
                #[cfg(test)]
                wakeup_write_count: std::sync::atomic::AtomicU64::new(0),
                #[cfg(any(test, feature = "test-support"))]
                refused_appends: std::sync::Mutex::new(Vec::new()),
                #[cfg(any(test, feature = "test-support"))]
                refused_appends_before_commit: std::sync::Mutex::new(Vec::new()),
                #[cfg(any(test, feature = "test-support"))]
                refused_push_saves: AtomicU32::new(0),
                #[cfg(any(test, feature = "test-support"))]
                marker_guard_bypass: AtomicBool::new(true),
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

    /// Stores one sealed auxiliary secret, replacing its previous value.
    #[doc(hidden)]
    pub async fn put_secret(&self, name: String, ciphertext: Vec<u8>) -> Result<(), SqlError> {
        let _write = self.write_lock.lock().await;
        let (mut tx, _) = self.begin_fenced_write().await?;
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
    /// is exactly what failed; a new owner rebuilds the projection.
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
        cluster::write_next_wakeup(tx.conn_mut(), self.space_id, Some(now)).await?;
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

    async fn begin_fenced_write(&self) -> Result<(ScopedPgTx, Seq), SqlError> {
        let mut tx = begin_fenced(&self.pool, self.space_id, &self.lease).await?;
        let last = auxiliary::read_last_seq_for_update(&mut tx.exec()).await?;
        Ok((tx, last))
    }

    fn marker_enforced(&self) -> bool {
        #[cfg(not(any(test, feature = "test-support")))]
        {
            true
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            !self.marker_guard_bypass.load(Ordering::SeqCst)
        }
    }

    fn archive_policy(&self) -> WorkspaceArchivePolicy {
        WorkspaceArchivePolicy {
            idle_days: u32::try_from(self.workspace_archive_idle_days.load(Ordering::Acquire))
                .unwrap_or(u32::MAX),
            enabled: self.workspace_archive_enabled.load(Ordering::Acquire),
        }
    }

    /// Reads the schema 47 event-retention gate from the pool without taking
    /// the Space semaphore.
    async fn event_retention_gate(&self) -> Result<bool, SqlError> {
        if self.event_retention_ready.is_open() {
            return Ok(true);
        }
        let minimum: Option<Option<i64>> =
            sqlx::query_scalar("SELECT min_reader_version FROM neha_schema")
                .fetch_optional(&self.pool)
                .await?;
        Ok(self.event_retention_ready.observe(
            minimum
                .flatten()
                .is_some_and(|minimum| minimum >= EVENT_RETENTION_SCHEMA_VERSION),
        ))
    }

    /// Reads the schema 48 command-TTL gate from the pool without taking the
    /// Space semaphore.
    async fn command_ttl_gate(&self) -> Result<bool, SqlError> {
        if self.command_ttl_ready.is_open() {
            return Ok(true);
        }
        let minimum: Option<Option<i64>> =
            sqlx::query_scalar("SELECT min_reader_version FROM neha_schema")
                .fetch_optional(&self.pool)
                .await?;
        Ok(self.command_ttl_ready.observe(
            minimum
                .flatten()
                .is_some_and(|minimum| minimum >= COMMAND_TTL_SCHEMA_VERSION),
        ))
    }

    async fn prune_events_inner(
        &self,
        retention_days: u32,
        min_keep_events: i64,
        now: Timestamp,
    ) -> Result<PruneEventsReport, SqlError> {
        if retention_days == 0 || !self.event_retention_gate().await? {
            let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
            let floor_seq = auxiliary::read_floor_seq(&mut tx.exec()).await?;
            tx.commit().await?;
            return Ok(PruneEventsReport {
                floor_seq,
                deleted_events: 0,
            });
        }
        let target_floor = {
            let _write = self.write_lock.lock().await;
            let (mut tx, _) = self.begin_fenced_write().await?;
            let floor = auxiliary::advance_event_prune_floor(
                &mut tx.exec(),
                retention_days,
                min_keep_events,
                now,
            )
            .await?;
            tx.commit().await?;
            floor
        };
        if target_floor == Seq::ZERO {
            return Ok(PruneEventsReport {
                floor_seq: Seq::ZERO,
                deleted_events: 0,
            });
        }
        let batch_limit =
            i32::try_from(RETENTION_DELETE_BATCH_SIZE).expect("retention batch fits in i32");
        let space_uuid = *self.space_id.as_uuid();
        let target = target_floor.as_i64();
        let mut deleted_events = 0_u64;
        loop {
            let deleted: i64 = {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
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
            if deleted < RETENTION_DELETE_BATCH_SIZE {
                break;
            }
            tokio::task::yield_now().await;
        }
        Ok(PruneEventsReport {
            floor_seq: target_floor,
            deleted_events,
        })
    }

    async fn prune_expired_commands_inner(
        &self,
        ttl_days: u32,
        now: Timestamp,
    ) -> Result<u64, SqlError> {
        if ttl_days == 0 || !self.command_ttl_gate().await? {
            return Ok(0);
        }
        let ttl_us = i64::from(ttl_days).saturating_mul(86_400_000_000);
        let cutoff_us = now.as_microseconds().saturating_sub(ttl_us);
        let mut deleted_total = 0_u64;
        loop {
            let batch_deleted = {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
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

    /// Reads the schema 45 archive-baseline gate from the pool without taking
    /// the Space semaphore, the same safe path `background_processes_ready`
    /// uses.
    async fn archive_gate(&self) -> Result<bool, SqlError> {
        if self.workspace_archives_ready.is_open() {
            return Ok(true);
        }
        let minimum: Option<Option<i64>> =
            sqlx::query_scalar("SELECT min_reader_version FROM neha_schema")
                .fetch_optional(&self.pool)
                .await?;
        // A missing version row or minimum is pre-baseline data: fail closed
        // instead of publishing an archive wake an older reader cannot preserve.
        Ok(self.workspace_archives_ready.observe(
            minimum
                .flatten()
                .is_some_and(|minimum| minimum >= WORKSPACE_ARCHIVES_SCHEMA_VERSION),
        ))
    }

    /// Reads the same gate inside a transaction that already holds the Space
    /// scope, so a wakeup aggregation and its archive query share one snapshot.
    async fn archive_gate_in(&self, exec: &mut DbExec<'_>) -> Result<bool, SqlError> {
        if self.workspace_archives_ready.is_open() {
            return Ok(true);
        }
        let (connection, _) = exec
            .pg_conn_mut()
            .expect("the PostgreSQL store always executes against PostgreSQL");
        let minimum: Option<Option<i64>> =
            sqlx::query_scalar("SELECT min_reader_version FROM neha_schema")
                .fetch_optional(&mut *connection)
                .await?;
        Ok(self.workspace_archives_ready.observe(
            minimum
                .flatten()
                .is_some_and(|minimum| minimum >= WORKSPACE_ARCHIVES_SCHEMA_VERSION),
        ))
    }

    /// Merges the earliest archive deadline into an authoritative wakeup.
    ///
    /// This is the single place the archive ledger joins `space_next_wakeups`.
    /// Before the schema 45 gate opens it returns the projection deadline
    /// unchanged and never reads the ledger, so a schema older than 45 cannot
    /// schedule an archive wake. With the gate open and
    /// archiving disabled (`idle_days == 0` or always-on), `active` rows
    /// contribute nothing but `archiving`/`restoring` rows still contribute
    /// their short resume deadline, so a policy switch or rolling restart
    /// never abandons an in-flight transfer. The default configuration with
    /// no in-flight row keeps the projection deadline byte for byte.
    async fn effective_wakeup(
        &self,
        exec: &mut DbExec<'_>,
        base: Option<Timestamp>,
        now: Timestamp,
    ) -> Result<Option<Timestamp>, SqlError> {
        let policy = self.archive_policy();
        if !self.archive_gate_in(exec).await? {
            return Ok(base);
        }
        let archive_due = archive::earliest_archive_due(exec, policy, now).await?;
        Ok(match (base, archive_due) {
            (Some(base), Some(archive)) => Some(base.min(archive)),
            (Some(base), None) => Some(base),
            (None, Some(archive)) => Some(archive),
            (None, None) => None,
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
    ) -> Result<Option<Option<Timestamp>>, SqlError> {
        let Some(context) = context else {
            return Ok(None);
        };
        let Some(base) = (context.base)(now) else {
            return Ok(None);
        };
        let effective = self.effective_wakeup(&mut tx.exec(), base, now).await?;
        let persisted = {
            let mut exec = tx.exec();
            persisted_wakeup_in_tx(&mut exec).await?
        };
        if persisted != effective {
            cluster::write_next_wakeup(tx.conn_mut(), self.space_id, effective).await?;
        }
        Ok(Some(effective))
    }

    /// Commits one archive ledger transaction and keeps the wakeup cache in
    /// step with the value it persisted.
    async fn commit_archive_ledger(
        &self,
        tx: ScopedPgTx,
        wrote_wakeup: Option<Option<Timestamp>>,
    ) -> Result<(), SqlError> {
        if let Err(error) = tx.commit().await {
            *self
                .last_persisted_wakeup
                .lock()
                .expect("wakeup cache lock") = None;
            return Err(SqlError::CommitUnknown(format!(
                "PostgreSQL archive ledger COMMIT failed: {error}"
            )));
        }
        if let Some(value) = wrote_wakeup {
            *self
                .last_persisted_wakeup
                .lock()
                .expect("wakeup cache lock") = Some(value);
        }
        Ok(())
    }

    #[cfg_attr(not(any(test, feature = "test-support")), allow(unused_variables))]
    fn take_refuse_before_commit(&self, fingerprint: &str) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if let Ok(mut refused) = self.refused_appends_before_commit.lock() {
            return refused
                .iter()
                .position(|prefix| fingerprint.starts_with(prefix.as_str()))
                .map(|index| refused.remove(index))
                .is_some();
        }
        false
    }

    async fn append_inner(
        &self,
        request: AppendRequest,
        planner: Option<AppendPlanner>,
    ) -> Result<PlannedAppend, SqlError> {
        super::append_rules::validate(&request)?;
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
        let planned =
            append::append_in_tx(&mut tx.exec(), request, planner, self.marker_enforced()).await?;
        if planned.result.existing {
            tx.commit().await?;
            return Ok(planned);
        }
        if planned.plan.is_some() {
            if !self
                .large_collections_sot_ready
                .check_in_tx(tx.conn_mut())
                .await?
            {
                projection_metadata::write_v50_tables_seq(&mut tx.exec(), planned.result.last_seq)
                    .await?;
            }
            if !self
                .core_entities_sot_ready
                .check_in_tx(tx.conn_mut())
                .await?
            {
                projection_metadata::write_v51_tables_seq(&mut tx.exec(), planned.result.last_seq)
                    .await?;
            }
            if !self
                .config_entities_sot_ready
                .check_in_tx(tx.conn_mut())
                .await?
            {
                projection_metadata::write_v52_tables_seq(&mut tx.exec(), planned.result.last_seq)
                    .await?;
            }
        }

        let mut wrote_wakeup: Option<Option<Timestamp>> = None;
        if let Some(plan) = &planned.plan {
            // The archive due joins the one authoritative wakeup calculation
            // instead of writing `space_next_wakeups` behind the projection's
            // back. With archiving off this is the plan's own deadline.
            let base_wakeup = plan.next_wakeup_at();
            let desired_wakeup = self
                .effective_wakeup(&mut tx.exec(), base_wakeup, Timestamp::now())
                .await?;
            let should_write_wakeup = plan.wakeup_affected()
                || *self
                    .last_persisted_wakeup
                    .lock()
                    .expect("wakeup cache lock")
                    != Some(desired_wakeup);
            if should_write_wakeup {
                cluster::write_next_wakeup(tx.conn_mut(), self.space_id, desired_wakeup).await?;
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
                *self
                    .last_persisted_wakeup
                    .lock()
                    .expect("wakeup cache lock") = None;
                return Err(SqlError::CommitUnknown(format!(
                    "PostgreSQL COMMIT failed: {error}"
                )));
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
            *self
                .last_persisted_wakeup
                .lock()
                .expect("wakeup cache lock") = None;
        }
        neha_telemetry::metrics::observe_recorded_events(&planned.result.events);
        Ok(planned)
    }

    async fn reset_projections_batched_inner(&self) -> Result<(), SqlError> {
        let (mut tx, _) = self.begin_fenced_write().await?;
        crate::projection::writer::invalidate_marker(&mut tx.exec()).await?;
        auxiliary::clear_rebuild_cursor(&mut tx.exec()).await?;
        tx.commit().await.map_err(|error| {
            SqlError::CommitUnknown(format!("PostgreSQL rebuild invalidation failed: {error}"))
        })?;
        *self
            .last_persisted_wakeup
            .lock()
            .expect("wakeup cache lock") = None;

        for table in std::iter::once("space_entities").chain(
            crate::projection::ProjectionTable::ALL
                .iter()
                .map(|t| t.name()),
        ) {
            loop {
                let (mut tx, _) = self.begin_fenced_write().await?;
                let deleted = projection_metadata::delete_projection_table_batch(
                    &mut tx.exec(),
                    table,
                    projection_metadata::REBUILD_DELETE_BATCH_SIZE,
                )
                .await?;
                tx.commit().await.map_err(|error| {
                    SqlError::CommitUnknown(format!(
                        "PostgreSQL rebuild reset of {table} failed: {error}"
                    ))
                })?;
                if deleted == 0 {
                    break;
                }
            }
        }

        let (mut tx, _) = self.begin_fenced_write().await?;
        auxiliary::write_rebuild_cursor(&mut tx.exec(), Seq::ZERO).await?;
        tx.commit().await.map_err(|error| {
            SqlError::CommitUnknown(format!("PostgreSQL rebuild cursor init failed: {error}"))
        })?;
        Ok(())
    }

    async fn rebuild_projections_inner(&self) -> Result<(State, Seq), SqlError> {
        let _write = self.write_lock.lock().await;
        let (last, resume) = {
            let (mut tx, last) = self.begin_fenced_write().await?;
            let floor_seq = auxiliary::read_floor_seq(&mut tx.exec()).await?;
            if floor_seq > Seq::ZERO {
                return Err(corrupt(format!(
                    "cannot rebuild projections from seq0 after event pruning (floor_seq={})",
                    floor_seq.as_i64()
                )));
            }
            let resume = auxiliary::read_rebuild_cursor(&mut tx.exec()).await?;
            tx.commit().await?;
            (last, resume)
        };

        let (mut state, mut wakeup, mut cursor, mut applied_seq) = match resume {
            Some(seq) if seq == Seq::ZERO => {
                let state = State::default();
                let wakeup = WakeupState::from_state(&state).map_err(SqlError::Corrupt)?;
                (state, wakeup, Seq::ZERO, Seq::ZERO)
            }
            Some(seq) if seq <= last => {
                let hydrated = {
                    let mut read_tx =
                        ScopedPgTx::begin_repeatable_read(&self.pool, self.space_id).await?;
                    let hydrated =
                        projection_metadata::hydrate_resume_state(&mut read_tx.exec(), seq).await?;
                    read_tx.commit().await?;
                    hydrated
                };
                if let Some((state, wakeup)) = hydrated {
                    (state, wakeup, seq, seq)
                } else {
                    self.reset_projections_batched_inner().await?;
                    let state = State::default();
                    let wakeup = WakeupState::from_state(&state).map_err(SqlError::Corrupt)?;
                    (state, wakeup, Seq::ZERO, Seq::ZERO)
                }
            }
            _ => {
                self.reset_projections_batched_inner().await?;
                let state = State::default();
                let wakeup = WakeupState::from_state(&state).map_err(SqlError::Corrupt)?;
                (state, wakeup, Seq::ZERO, Seq::ZERO)
            }
        };

        let omit_run_actions_json = self.run_actions_sot_ready.check(&self.pool).await?;
        let dual_write = DualWriteOptions {
            large_collections: !self.large_collections_sot_ready.check(&self.pool).await?,
            core_entities: !self.core_entities_sot_ready.check(&self.pool).await?,
            config_entities: !self.config_entities_sot_ready.check(&self.pool).await?,
        };
        while cursor < last {
            let page = {
                let mut read_tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let page = reads::read_raw_events_from(
                    &mut read_tx.exec(),
                    cursor,
                    projection_metadata::REBUILD_PAGE_SIZE,
                )
                .await?;
                read_tx.commit().await?;
                page
            };
            if page.next <= cursor {
                return Err(corrupt("projection replay made no progress"));
            }
            let next_cursor = page.next;
            let events = page.into_events_until(cursor, last)?;
            cursor = next_cursor;
            if events.is_empty() {
                continue;
            }
            let next = events.last().expect("nonempty event page").seq;
            let preload_req = PreloadRequest::for_events(&state, applied_seq, &events);
            let preload = if preload_req.needs_projection_read() {
                let mut read_tx =
                    ScopedPgTx::begin_repeatable_read(&self.pool, self.space_id).await?;
                let batch = reads::read_preload_unchecked(&mut read_tx.exec(), preload_req).await?;
                read_tx.commit().await?;
                batch
            } else {
                PreloadBatch::empty_for_request(applied_seq, preload_req)
            };
            let plan = CommitPlan::build_replay_with_options(
                &state,
                applied_seq,
                events,
                &wakeup,
                Timestamp::now(),
                Some(preload),
                omit_run_actions_json,
                dual_write,
            )
            .map_err(|error| SqlError::Corrupt(format!("projection replay failed: {error}")))?;
            let (mut tx, _) = self.begin_fenced_write().await?;
            projection_metadata::write_rebuild_batch(&mut tx.exec(), &plan).await?;
            auxiliary::write_rebuild_cursor(&mut tx.exec(), cursor).await?;
            tx.commit().await.map_err(|error| {
                SqlError::CommitUnknown(format!("PostgreSQL rebuild batch failed: {error}"))
            })?;
            plan.apply(applied_seq, &mut state, &mut wakeup)
                .map_err(|error| SqlError::FatalProjection(error.to_string()))?;
            state.evict_cold_history();
            applied_seq = next;
        }
        if cursor != last {
            return Err(corrupt(format!(
                "projection replay ended at {cursor:?}, expected last_seq {last:?}"
            )));
        }

        let (mut tx, _) = self.begin_fenced_write().await?;
        projection_metadata::finalize_rebuild_in_tx(
            &mut tx.exec(),
            &state,
            applied_seq,
            last,
            dual_write.config_entities,
        )
        .await?;
        if dual_write.large_collections {
            projection_metadata::write_v50_tables_seq(&mut tx.exec(), last).await?;
        }
        if dual_write.core_entities {
            projection_metadata::write_v51_tables_seq(&mut tx.exec(), last).await?;
        }
        if dual_write.config_entities {
            projection_metadata::write_v52_tables_seq(&mut tx.exec(), last).await?;
        }
        let now = Timestamp::now();
        let base_wakeup = wakeup.next_wakeup_at(&state, now);
        // Restore the archive deadline here alongside the replayed projection
        // deadline so a rebuild never drops a pending archive.
        let next_wakeup = self
            .effective_wakeup(&mut tx.exec(), base_wakeup, now)
            .await?;
        cluster::write_next_wakeup(tx.conn_mut(), self.space_id, next_wakeup).await?;
        if let Err(error) = tx.commit().await {
            *self
                .last_persisted_wakeup
                .lock()
                .expect("wakeup cache lock") = None;
            return Err(SqlError::CommitUnknown(format!(
                "PostgreSQL rebuild marker failed: {error}"
            )));
        }
        *self
            .last_persisted_wakeup
            .lock()
            .expect("wakeup cache lock") = Some(next_wakeup);
        Ok((state, last))
    }

    async fn catch_up_projections_inner(
        &self,
        mut state: State,
        from_seq: Seq,
    ) -> Result<(State, Seq), SqlError> {
        let _write = self.write_lock.lock().await;
        let last = {
            let (mut tx, last) = self.begin_fenced_write().await?;
            let floor_seq = auxiliary::read_floor_seq(&mut tx.exec()).await?;
            if floor_seq > from_seq || from_seq > last {
                return Err(corrupt(format!(
                    "cannot catch up projections from {from_seq:?} (floor_seq={floor_seq:?}, last_seq={last:?})"
                )));
            }
            if auxiliary::read_rebuild_cursor(&mut tx.exec())
                .await?
                .is_some()
            {
                return Err(corrupt(
                    "cannot catch up projections while an unfinished rebuild_cursor is present",
                ));
            }
            let mut marker_q = tx.exec().sql();
            marker_q
                .push("SELECT key, value FROM meta WHERE ")
                .where_space()
                .push("key IN ('projection_seq', 'hot_state_manifest_version')");
            let mut stored_seq = None;
            let mut stored_manifest = None;
            for row in tx.exec().fetch_all(marker_q).await? {
                let key = row.get_str("key")?;
                let value = row.get_str("value")?;
                match key.as_str() {
                    "projection_seq" => stored_seq = Some(value),
                    "hot_state_manifest_version" => stored_manifest = Some(value),
                    _ => {}
                }
            }
            crate::projection::validate_append_marker(
                stored_seq.as_deref(),
                stored_manifest.as_deref(),
                from_seq,
            )
            .map_err(SqlError::Corrupt)?;
            tx.commit().await?;
            last
        };

        let mut wakeup = {
            let wakeup_request =
                neha_record::store::read::WakeupHydrationRequest::from_hot_state(&state);
            let mut read_tx = ScopedPgTx::begin_repeatable_read(&self.pool, self.space_id).await?;
            let wakeup_data =
                reads::read_wakeup_hydration(&mut read_tx.exec(), wakeup_request).await?;
            read_tx.commit().await?;
            WakeupState::from_hot_and_projections(&state, &wakeup_data)
                .map_err(SqlError::Corrupt)?
        };

        let omit_run_actions_json = self.run_actions_sot_ready.check(&self.pool).await?;
        let dual_write = DualWriteOptions {
            large_collections: !self.large_collections_sot_ready.check(&self.pool).await?,
            core_entities: !self.core_entities_sot_ready.check(&self.pool).await?,
            config_entities: !self.config_entities_sot_ready.check(&self.pool).await?,
        };
        let mut cursor = from_seq;
        let mut applied_seq = from_seq;
        let mut marked_seq = from_seq;
        while cursor < last {
            let page = {
                let mut read_tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let page = reads::read_raw_events_from(
                    &mut read_tx.exec(),
                    cursor,
                    projection_metadata::REBUILD_PAGE_SIZE,
                )
                .await?;
                read_tx.commit().await?;
                page
            };
            if page.next <= cursor {
                return Err(corrupt("projection catch-up made no progress"));
            }
            let next_cursor = page.next;
            let events = page.into_events_until(cursor, last)?;
            cursor = next_cursor;
            if events.is_empty() {
                continue;
            }
            let next = events.last().expect("nonempty event page").seq;
            let preload_req = PreloadRequest::for_events(&state, applied_seq, &events);
            let preload = if preload_req.needs_projection_read() {
                let mut read_tx =
                    ScopedPgTx::begin_repeatable_read(&self.pool, self.space_id).await?;
                let batch = reads::read_preload_unchecked(&mut read_tx.exec(), preload_req).await?;
                read_tx.commit().await?;
                batch
            } else {
                PreloadBatch::empty_for_request(applied_seq, preload_req)
            };
            let plan = CommitPlan::build_replay_with_options(
                &state,
                applied_seq,
                events,
                &wakeup,
                Timestamp::now(),
                Some(preload),
                omit_run_actions_json,
                dual_write,
            )
            .map_err(|error| SqlError::Corrupt(format!("projection catch-up failed: {error}")))?;
            let (mut tx, _) = self.begin_fenced_write().await?;
            projection_metadata::write_rebuild_batch(&mut tx.exec(), &plan).await?;
            crate::projection::writer::write_marker(&mut tx.exec(), cursor).await?;
            crate::projection::writer::write_used_bot_workspace_dirs(
                &mut tx.exec(),
                plan.used_bot_workspace_dirs(),
            )
            .await?;
            if dual_write.large_collections {
                projection_metadata::write_v50_tables_seq(&mut tx.exec(), cursor).await?;
            }
            if dual_write.core_entities {
                projection_metadata::write_v51_tables_seq(&mut tx.exec(), cursor).await?;
            }
            if dual_write.config_entities {
                projection_metadata::write_v52_tables_seq(&mut tx.exec(), cursor).await?;
            }
            tx.commit().await.map_err(|error| {
                SqlError::CommitUnknown(format!("PostgreSQL catch-up batch failed: {error}"))
            })?;
            marked_seq = cursor;
            plan.apply(applied_seq, &mut state, &mut wakeup)
                .map_err(|error| SqlError::FatalProjection(error.to_string()))?;
            state.evict_cold_history();
            applied_seq = next;
        }
        if cursor != last {
            return Err(corrupt(format!(
                "projection catch-up ended at {cursor:?}, expected last_seq {last:?}"
            )));
        }

        let (mut tx, _) = self.begin_fenced_write().await?;
        if marked_seq < last {
            crate::projection::writer::write_marker(&mut tx.exec(), last).await?;
            crate::projection::writer::write_used_bot_workspace_dirs(
                &mut tx.exec(),
                &state.used_bot_workspace_dirs,
            )
            .await?;
            if dual_write.large_collections {
                projection_metadata::write_v50_tables_seq(&mut tx.exec(), last).await?;
            }
            if dual_write.core_entities {
                projection_metadata::write_v51_tables_seq(&mut tx.exec(), last).await?;
            }
            if dual_write.config_entities {
                projection_metadata::write_v52_tables_seq(&mut tx.exec(), last).await?;
            }
        }
        let now = Timestamp::now();
        let base_wakeup = wakeup.next_wakeup_at(&state, now);
        let next_wakeup = self
            .effective_wakeup(&mut tx.exec(), base_wakeup, now)
            .await?;
        cluster::write_next_wakeup(tx.conn_mut(), self.space_id, next_wakeup).await?;
        if let Err(error) = tx.commit().await {
            *self
                .last_persisted_wakeup
                .lock()
                .expect("wakeup cache lock") = None;
            return Err(SqlError::CommitUnknown(format!(
                "PostgreSQL catch-up marker failed: {error}"
            )));
        }
        *self
            .last_persisted_wakeup
            .lock()
            .expect("wakeup cache lock") = Some(next_wakeup);
        Ok((state, last))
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
        if seq > Seq::ZERO || last_seq > Seq::ZERO {
            if last_seq != seq {
                return Err(SqlError::FatalProjection(format!(
                    "passivation cursor {seq} does not match last_seq {}",
                    last_seq.as_i64()
                )));
            }
            let projection_seq: Option<i64> = sqlx::query_scalar::<_, String>(
                "SELECT value FROM meta WHERE space_id = $1 AND key = 'projection_seq'",
            )
            .bind(*self.space_id.as_uuid())
            .fetch_optional(tx.conn_mut())
            .await?
            .and_then(|value| value.parse::<i64>().ok());
            if projection_seq != Some(last_seq.as_i64()) {
                return Err(SqlError::FatalProjection(format!(
                    "passivation projection_seq {projection_seq:?} does not match last_seq {}",
                    last_seq.as_i64()
                )));
            }
        }
        // Passivation must keep an archive deadline alive: a cold Space with
        // no Standing Work or expiry would otherwise disappear from the wake
        // scanner before its silent Workspace is due.
        let effective_wakeup = self
            .effective_wakeup(&mut tx.exec(), next_wakeup_at, Timestamp::now())
            .await?;
        cluster::write_next_wakeup(tx.conn_mut(), self.space_id, effective_wakeup).await?;
        if release_lease {
            self.lease.release_in_transaction(tx.conn_mut()).await?;
        }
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
            .expect("wakeup cache lock") = Some(effective_wakeup);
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

    /// During a schema 49 -> 50 rolling upgrade (`min_reader_version < 50`), an
    /// N-1 Pod writes `memory`/`vault_request`/`vault_use` only to
    /// `space_entities` and does not advance `meta.v50_tables_seq`. When a
    /// schema 50 Pod subsequently acquires the Space lease, reconcile the three
    /// canonical tables from `space_entities` before hydrating Hot state.
    async fn reconcile_v50_tables_if_lagging(&self) -> Result<(), SqlError> {
        if self.large_collections_sot_ready.check(&self.pool).await? {
            return Ok(());
        }
        let read_lagging = async {
            let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
            let rows: Vec<(String, String)> = sqlx::query_as(
                "SELECT key, value FROM meta \
                 WHERE space_id = $1 AND key IN ('projection_seq', 'v50_tables_seq')",
            )
            .bind(*self.space_id.as_uuid())
            .fetch_all(tx.conn_mut())
            .await?;
            tx.commit().await?;
            let mut proj = None;
            let mut v50 = None;
            for (k, v) in rows {
                if k == "projection_seq" {
                    proj = Some(v);
                } else if k == "v50_tables_seq" {
                    v50 = Some(v);
                }
            }
            Ok::<bool, SqlError>(proj.is_some() && proj != v50)
        }
        .await?;
        if !read_lagging {
            return Ok(());
        }
        let _write = self.write_lock.lock().await;
        let (mut tx, _) = self.begin_fenced_write().await?;
        // Re-check `neha_schema.min_reader_version` AFTER taking
        // `space_cursors FOR UPDATE` so a concurrent `--contract` drain that
        // already committed `min_reader_version = 50` and drained retired
        // `space_entities` rows can never race with reconcile and wipe
        // canonical v50 tables.
        if self
            .large_collections_sot_ready
            .check_in_tx(tx.conn_mut())
            .await?
        {
            tx.commit().await?;
            return Ok(());
        }
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT key, value FROM meta \
             WHERE space_id = $1 AND key IN ('projection_seq', 'v50_tables_seq')",
        )
        .bind(*self.space_id.as_uuid())
        .fetch_all(tx.conn_mut())
        .await?;
        let mut proj = None;
        let mut v50 = None;
        for (k, v) in rows {
            if k == "projection_seq" {
                proj = Some(v);
            } else if k == "v50_tables_seq" {
                v50 = Some(v);
            }
        }
        if let Some(proj_seq) = proj
            && v50.as_deref() != Some(proj_seq.as_str())
        {
            crate::postgres::schema::reconcile_v50_tables_in_tx(
                tx.conn_mut(),
                *self.space_id.as_uuid(),
                &proj_seq,
            )
            .await
            .map_err(|error| SqlError::Corrupt(error.to_string()))?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// During a schema 49/50 -> 51 rolling upgrade (`min_reader_version < 51`),
    /// an N-1 or N-2 Pod writes Batch 1 core runtime entities only to
    /// `space_entities` and does not advance `meta.v51_tables_seq`. When a
    /// schema 51 Pod subsequently acquires the Space lease, reconcile the 9
    /// canonical tables from `space_entities` before hydrating Hot state.
    async fn reconcile_v51_tables_if_lagging(&self) -> Result<(), SqlError> {
        if self.core_entities_sot_ready.check(&self.pool).await? {
            return Ok(());
        }
        let read_lagging = async {
            let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
            let rows: Vec<(String, String)> = sqlx::query_as(
                "SELECT key, value FROM meta \
                 WHERE space_id = $1 AND key IN ('projection_seq', 'v51_tables_seq')",
            )
            .bind(*self.space_id.as_uuid())
            .fetch_all(tx.conn_mut())
            .await?;
            tx.commit().await?;
            let mut proj = None;
            let mut v51 = None;
            for (k, v) in rows {
                if k == "projection_seq" {
                    proj = Some(v);
                } else if k == "v51_tables_seq" {
                    v51 = Some(v);
                }
            }
            Ok::<bool, SqlError>(proj.is_some() && proj != v51)
        }
        .await?;
        if !read_lagging {
            return Ok(());
        }
        let _write = self.write_lock.lock().await;
        let (mut tx, _) = self.begin_fenced_write().await?;
        // Re-check `neha_schema.min_reader_version` AFTER taking
        // `space_cursors FOR UPDATE` so a concurrent `--contract` drain that
        // already committed `min_reader_version = 51` and drained retired
        // `space_entities` rows can never race with reconcile and wipe
        // canonical Batch 1 tables.
        if self
            .core_entities_sot_ready
            .check_in_tx(tx.conn_mut())
            .await?
        {
            tx.commit().await?;
            return Ok(());
        }
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT key, value FROM meta \
             WHERE space_id = $1 AND key IN ('projection_seq', 'v51_tables_seq')",
        )
        .bind(*self.space_id.as_uuid())
        .fetch_all(tx.conn_mut())
        .await?;
        let mut proj = None;
        let mut v51 = None;
        for (k, v) in rows {
            if k == "projection_seq" {
                proj = Some(v);
            } else if k == "v51_tables_seq" {
                v51 = Some(v);
            }
        }
        if let Some(proj_seq) = proj
            && v51.as_deref() != Some(proj_seq.as_str())
        {
            crate::postgres::schema::reconcile_v51_tables_in_tx(
                tx.conn_mut(),
                *self.space_id.as_uuid(),
                &proj_seq,
            )
            .await
            .map_err(|error| SqlError::Corrupt(error.to_string()))?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// During a schema 50/51 -> 52 rolling upgrade (`min_reader_version < 52`),
    /// an N-1 or N-2 Pod writes Batch 2 entities only to `space_entities` and
    /// does not advance `meta.v52_tables_seq`. When a schema 52 Pod subsequently
    /// acquires the Space lease, reconcile the 18 canonical tables (plus
    /// pending/active `proj_questions` columns) from `space_entities` before
    /// hydrating Hot state.
    async fn reconcile_v52_tables_if_lagging(&self) -> Result<(), SqlError> {
        if self.config_entities_sot_ready.check(&self.pool).await? {
            return Ok(());
        }
        let read_lagging = async {
            let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
            let rows: Vec<(String, String)> = sqlx::query_as(
                "SELECT key, value FROM meta \
                 WHERE space_id = $1 AND key IN ('projection_seq', 'v52_tables_seq')",
            )
            .bind(*self.space_id.as_uuid())
            .fetch_all(tx.conn_mut())
            .await?;
            tx.commit().await?;
            let mut proj = None;
            let mut v52 = None;
            for (k, v) in rows {
                if k == "projection_seq" {
                    proj = Some(v);
                } else if k == "v52_tables_seq" {
                    v52 = Some(v);
                }
            }
            Ok::<bool, SqlError>(proj.is_some() && proj != v52)
        }
        .await?;
        if !read_lagging {
            return Ok(());
        }
        let _write = self.write_lock.lock().await;
        let (mut tx, _) = self.begin_fenced_write().await?;
        // Re-check `neha_schema.min_reader_version` AFTER taking
        // `space_cursors FOR UPDATE` so a concurrent `--contract` drain that
        // already committed `min_reader_version = 52` and drained retired
        // `space_entities` rows can never race with reconcile and wipe
        // canonical Batch 2 tables.
        if self
            .config_entities_sot_ready
            .check_in_tx(tx.conn_mut())
            .await?
        {
            tx.commit().await?;
            return Ok(());
        }
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT key, value FROM meta \
             WHERE space_id = $1 AND key IN ('projection_seq', 'v52_tables_seq')",
        )
        .bind(*self.space_id.as_uuid())
        .fetch_all(tx.conn_mut())
        .await?;
        let mut proj = None;
        let mut v52 = None;
        for (k, v) in rows {
            if k == "projection_seq" {
                proj = Some(v);
            } else if k == "v52_tables_seq" {
                v52 = Some(v);
            }
        }
        if let Some(proj_seq) = proj
            && v52.as_deref() != Some(proj_seq.as_str())
        {
            Box::pin(crate::postgres::schema::reconcile_v52_tables_in_tx(
                tx.conn_mut(),
                *self.space_id.as_uuid(),
                &proj_seq,
            ))
            .await
            .map_err(|error| SqlError::Corrupt(error.to_string()))?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Sets the Workspace archive idle-days policy.
    pub fn set_workspace_archive_idle_days(&self, idle_days: u32) {
        let mut policy = <Self as RecordBackend>::workspace_archive_policy(self);
        policy.idle_days = idle_days;
        <Self as RecordBackend>::set_workspace_archive_policy(self, policy);
    }

    /// Enables or disables Workspace archiving.
    pub fn set_workspace_archive_enabled(&self, enabled: bool) {
        let mut policy = <Self as RecordBackend>::workspace_archive_policy(self);
        policy.enabled = enabled;
        <Self as RecordBackend>::set_workspace_archive_policy(self, policy);
    }
}

impl RecordBackend for PostgresStore {
    fn reader(&self) -> StoreReader {
        StoreReader::from_backend(Arc::new(PostgresReader {
            pool: self.pool.clone(),
            space_id: self.space_id,
        }))
    }

    fn space_scope(&self) -> &str {
        self.space_scope()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn build_schema_version(&self) -> i64 {
        crate::schema::build_schema_version()
    }

    fn ownership_guard(&self) -> Option<Arc<dyn OwnershipGuard>> {
        Some(Arc::new(self.lease.clone()))
    }

    fn put_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.put_secret(name, ciphertext)
                .await
                .map_err(StoreError::from)
        })
    }

    fn replace_secret<'a>(
        &'a self,
        name: &'a str,
        expected: &'a [u8],
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let replaced =
                    auxiliary::replace_secret(&mut tx.exec(), name, expected, &ciphertext).await?;
                tx.commit().await?;
                Ok(replaced)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn secret<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let value = auxiliary::secret(&mut tx.exec(), name).await?;
                tx.commit().await?;
                Ok(value)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn secrets_for<'a>(
        &'a self,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<HashMap<String, Vec<u8>>, StoreError>> {
        Box::pin(async move {
            if names.is_empty() {
                return Ok(HashMap::new());
            }
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let value = auxiliary::secrets_for(&mut tx.exec(), names).await?;
                tx.commit().await?;
                Ok(value)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn master_key<'a>(
        &'a self,
        space_scope: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        Box::pin(async move {
            (async move {
                if space_scope != self.space_scope() {
                    return Err(corrupt(
                        "the master-key scope does not belong to this Space",
                    ));
                }
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let value = auxiliary::master_key(&mut tx.exec(), space_scope).await?;
                tx.commit().await?;
                Ok(value)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn get_or_create_master_key(
        &self,
        space_scope: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        Box::pin(async move {
            (async move {
                if space_scope != self.space_scope() {
                    return Err(corrupt(
                        "the master-key scope does not belong to this Space",
                    ));
                }
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let value =
                    auxiliary::get_or_create_master_key(&mut tx.exec(), &space_scope, &ciphertext)
                        .await?;
                tx.commit().await?;
                Ok(value)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn has_encrypted_rows(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let value = auxiliary::has_encrypted_rows(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(value)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn legacy_import_done(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let value = auxiliary::legacy_import_done(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(value)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn get_or_create_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let value =
                    auxiliary::get_or_create_secret(&mut tx.exec(), &name, &ciphertext).await?;
                tx.commit().await?;
                Ok(value)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn delete_secret(&self, name: String) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                auxiliary::delete_secret(&mut tx.exec(), &name).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    fn delete_secrets(&self, prefix: String) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                auxiliary::delete_secrets(&mut tx.exec(), &prefix).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn channel_connections(
        &self,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelConnection>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let rows = channel::channel_connections(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(rows)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn channel_connection(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<StoredChannelConnection>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let row = channel::channel_connection(&mut tx.exec(), id).await?;
                tx.commit().await?;
                Ok(row)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn save_channel_connection(
        &self,
        connection: StoredChannelConnection,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                channel::save_channel_connection(&mut tx.exec(), &connection).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn delete_channel_connection(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                channel::delete_channel_connection(&mut tx.exec(), id).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn claim_channel_connection<'a>(
        &'a self,
        id: Id,
        generation: i64,
        pod_id: &'a str,
        lease_us: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let mut tx = ScopedPgTx::begin_space_tx(&self.pool, self.space_id).await?;
                let claimed = channel::claim_channel_connection(
                    &mut tx.exec(),
                    id,
                    generation,
                    pod_id,
                    lease_us,
                )
                .await?;
                tx.commit().await?;
                Ok(claimed)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn release_channel_poll<'a>(
        &'a self,
        id: Id,
        pod_id: &'a str,
        generation: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let released =
                    channel::release_channel_poll(&mut tx.exec(), id, pod_id, generation).await?;
                tx.commit().await?;
                Ok(released)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn update_channel_cursor(
        &self,
        id: Id,
        generation: i64,
        pod_id: String,
        cursor: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_space_tx(&self.pool, self.space_id).await?;
                let updated = channel::update_channel_cursor(
                    &mut tx.exec(),
                    id,
                    generation,
                    &pod_id,
                    &cursor,
                )
                .await?;
                tx.commit().await?;
                Ok(updated)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn resume_channel_inbound(
        &self,
        id: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_space_tx(&self.pool, self.space_id).await?;
                let resumed =
                    channel::resume_channel_inbound(&mut tx.exec(), id, generation, now).await?;
                tx.commit().await?;
                Ok(resumed)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn update_channel_status(
        &self,
        id: Id,
        generation: i64,
        status: String,
        last_error: Option<String>,
        paused_until: Option<i64>,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_space_tx(&self.pool, self.space_id).await?;
                let updated = channel::update_channel_status(
                    &mut tx.exec(),
                    id,
                    generation,
                    &status,
                    last_error.as_deref(),
                    paused_until,
                )
                .await?;
                tx.commit().await?;
                Ok(updated)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn update_channel_settings(
        &self,
        id: Id,
        target: Option<Option<Id>>,
        sync_mode: Option<String>,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_space_tx(&self.pool, self.space_id).await?;
                let updated = channel::update_channel_settings(
                    &mut tx.exec(),
                    id,
                    target,
                    sync_mode.as_deref(),
                )
                .await?;
                tx.commit().await?;
                Ok(updated)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn record_channel_inbound(
        &self,
        id: Id,
        context_token: String,
        last_inbound_at: i64,
        updated_at: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_space_tx(&self.pool, self.space_id).await?;
                let written = channel::record_channel_inbound(
                    &mut tx.exec(),
                    id,
                    &context_token,
                    last_inbound_at,
                    updated_at,
                )
                .await?;
                tx.commit().await?;
                Ok(written)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn channel_inbound_seen(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let seen =
                    channel::channel_inbound_seen(&mut tx.exec(), connection, &message_id).await?;
                tx.commit().await?;
                Ok(seen)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn save_channel_connection_with_secret(
        &self,
        row: StoredChannelConnection,
        secret_name: String,
        sealed: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                channel::save_channel_connection_with_secret(
                    &mut tx.exec(),
                    &row,
                    &secret_name,
                    &sealed,
                )
                .await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn delete_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                channel::delete_channel_connection_with_secret(&mut tx.exec(), id, &secret_name)
                    .await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let tag =
                    channel::channel_approval_tag(&mut tx.exec(), connection, approval).await?;
                tx.commit().await?;
                Ok(tag)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn record_channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
        tag: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_space_tx(&self.pool, self.space_id).await?;
                channel::record_channel_approval_tag(
                    &mut tx.exec(),
                    connection,
                    approval,
                    &tag,
                    created_at,
                )
                .await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn channel_approval_for_tag(
        &self,
        connection: Id,
        tag: String,
    ) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let approval =
                    channel::channel_approval_for_tag(&mut tx.exec(), connection, &tag).await?;
                tx.commit().await?;
                Ok(approval)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn begin_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<neha_record::store::InboundClaim, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_space_tx(&self.pool, self.space_id).await?;
                let claimed = channel::begin_channel_inbound(
                    &mut tx.exec(),
                    connection,
                    &message_id,
                    created_at,
                )
                .await?;
                tx.commit().await?;
                Ok(claimed)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn mark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        action: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_space_tx(&self.pool, self.space_id).await?;
                channel::mark_channel_inbound(
                    &mut tx.exec(),
                    connection,
                    &message_id,
                    &action,
                    created_at,
                )
                .await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn unmark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_space_tx(&self.pool, self.space_id).await?;
                channel::unmark_channel_inbound(&mut tx.exec(), connection, &message_id).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn delete_channel_inbound(&self, connection: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_space_tx(&self.pool, self.space_id).await?;
                channel::delete_channel_inbound(&mut tx.exec(), connection).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let origin = channel::channel_run_origin(&mut tx.exec(), run).await?;
                tx.commit().await?;
                Ok(origin)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn record_channel_run_origin(
        &self,
        run: Id,
        connection: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                channel::record_channel_run_origin(&mut tx.exec(), run, connection).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn delete_channel_run_origins(&self, connection: Id) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let deleted =
                    channel::delete_channel_run_origins(&mut tx.exec(), connection).await?;
                tx.commit().await?;
                Ok(deleted)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn delete_channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                channel::delete_channel_run_origin(&mut tx.exec(), run).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn delete_channel_connections_for_user(
        &self,
        user: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let removed =
                    channel::delete_channel_connections_for_user(&mut tx.exec(), user).await?;
                tx.commit().await?;
                Ok(removed)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn background_processes_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                if self.background_processes_ready.is_open() {
                    return Ok(true);
                }
                // `neha_schema` is rollout metadata, not tenant data: it carries
                // no RLS scope and the runtime role may read it. Read it straight
                // from the pool so a caller that already holds a Space-scoped
                // transaction cannot deadlock on the fairness semaphore.
                let minimum: Option<Option<i64>> =
                    sqlx::query_scalar("SELECT min_reader_version FROM neha_schema")
                        .fetch_optional(&self.pool)
                        .await?;
                // A missing version row or minimum is pre-baseline data: fail
                // closed instead of admitting a wake an older reader cannot project.
                Ok(self.background_processes_ready.observe(
                    minimum
                        .flatten()
                        .is_some_and(|minimum| minimum >= BACKGROUND_PROCESSES_SCHEMA_VERSION),
                ))
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn insert_background_process(
        &self,
        row: background::BackgroundProcessRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                background::insert_background_process(&mut tx.exec(), &row).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<Option<background::BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let row =
                    background::background_process(&mut tx.exec(), computer, &session).await?;
                tx.commit().await?;
                Ok(row)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn background_processes_for_owner(
        &self,
        bot: Id,
        owner_key: String,
    ) -> BoxFuture<'_, Result<Vec<background::BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let rows =
                    background::background_processes_for_owner(&mut tx.exec(), bot, &owner_key)
                        .await?;
                tx.commit().await?;
                Ok(rows)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn background_processes_for_bot(
        &self,
        bot: Id,
    ) -> BoxFuture<'_, Result<Vec<background::BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let rows = background::background_processes_for_bot(&mut tx.exec(), bot).await?;
                tx.commit().await?;
                Ok(rows)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn background_processes_for_computer(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Vec<background::BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let rows =
                    background::background_processes_for_computer(&mut tx.exec(), computer).await?;
                tx.commit().await?;
                Ok(rows)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn background_processes_all(
        &self,
    ) -> BoxFuture<'_, Result<Vec<background::BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let rows = background::background_processes_all(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(rows)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn mark_background_process_exited(
        &self,
        computer: Id,
        session: String,
        exit_code: Option<i32>,
        exited_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                background::mark_background_process_exited(
                    &mut tx.exec(),
                    computer,
                    &session,
                    exit_code,
                    exited_at,
                )
                .await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn update_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: Option<u64>,
        watch_idle_secs: Option<u32>,
        watch_max_secs: Option<u32>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                background::update_background_process_watch(
                    &mut tx.exec(),
                    computer,
                    &session,
                    watch_id,
                    watch_idle_secs,
                    watch_max_secs,
                )
                .await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn bump_background_process_auto_wakes(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<u32, StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let wakes = background::bump_background_process_auto_wakes(
                    &mut tx.exec(),
                    computer,
                    &session,
                )
                .await?;
                tx.commit().await?;
                Ok(wakes)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn clear_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: u64,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let changed = background::clear_background_process_watch(
                    &mut tx.exec(),
                    computer,
                    &session,
                    watch_id,
                )
                .await?;
                tx.commit().await?;
                Ok(changed)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn reset_background_process_auto_wakes(
        &self,
        owner_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let changed =
                    background::reset_background_process_auto_wakes(&mut tx.exec(), &owner_key)
                        .await?;
                tx.commit().await?;
                Ok(changed)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn delete_background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                background::delete_background_process(&mut tx.exec(), computer, &session).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn workspace_archives_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move { self.archive_gate().await })
                .await
                .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn run_actions_sot_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.run_actions_sot_ready
                .check(&self.pool)
                .await
                .map_err(StoreError::from)
        })
    }

    fn large_collections_sot_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.large_collections_sot_ready
                .check(&self.pool)
                .await
                .map_err(StoreError::from)
        })
    }

    fn core_entities_sot_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.core_entities_sot_ready
                .check(&self.pool)
                .await
                .map_err(StoreError::from)
        })
    }

    fn config_entities_sot_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.config_entities_sot_ready
                .check(&self.pool)
                .await
                .map_err(StoreError::from)
        })
    }

    fn set_workspace_archive_policy(&self, policy: WorkspaceArchivePolicy) {
        self.workspace_archive_idle_days
            .store(u64::from(policy.idle_days), Ordering::Release);
        self.workspace_archive_enabled
            .store(policy.enabled, Ordering::Release);
    }

    fn workspace_archive_policy(&self) -> WorkspaceArchivePolicy {
        self.archive_policy()
    }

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
                if !self.archive_policy().is_active() || !self.archive_gate().await? {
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
                let (mut tx, _) = self.begin_fenced_write().await?;
                let effective = self.effective_wakeup(&mut tx.exec(), base, now).await?;
                let persisted = {
                    let mut exec = tx.exec();
                    persisted_wakeup_in_tx(&mut exec).await?
                };
                if persisted != effective {
                    cluster::write_next_wakeup(tx.conn_mut(), self.space_id, effective).await?;
                }
                self.commit_archive_ledger(tx, Some(effective)).await?;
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
                if !self.archive_gate().await? {
                    return Ok(());
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                archive::upsert_workspace_archive(&mut tx.exec(), &row).await?;
                let wrote = self
                    .refresh_archive_wakeup_in_tx(&mut tx, context.as_ref(), Timestamp::now())
                    .await?;
                self.commit_archive_ledger(tx, wrote).await?;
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
                if !self.archive_gate().await? {
                    return Ok(None);
                }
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
                if !self.archive_gate().await? {
                    return Ok(Vec::new());
                }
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
                if !self.archive_gate().await? {
                    return Ok(());
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                archive::record_workspace_awake(&mut tx.exec(), computer, now).await?;
                let wrote = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wrote).await?;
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
                if !self.archive_gate().await? {
                    return Ok(());
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                archive::record_computer_unassigned(&mut tx.exec(), computer, now).await?;
                let wrote = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wrote).await?;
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
                if !self.archive_gate().await? {
                    return Ok(());
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                archive::clear_computer_unassigned(&mut tx.exec(), computer, now).await?;
                let wrote = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wrote).await?;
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
                if !archive::tracking_active(self.archive_policy()) || !self.archive_gate().await? {
                    return Ok(false);
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let updated =
                    archive::record_workspace_activity(&mut tx.exec(), computer, now).await?;
                let wrote = if updated {
                    self.refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?
                } else {
                    None
                };
                self.commit_archive_ledger(tx, wrote).await?;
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
                if !self.archive_gate().await? {
                    return Ok(None);
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let generation =
                    archive::begin_workspace_archive(&mut tx.exec(), computer, now, &object_key)
                        .await?;
                let wrote = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wrote).await?;
                Ok(generation)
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
                if !archive::tracking_active(self.archive_policy()) || !self.archive_gate().await? {
                    return Ok(false);
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let updated =
                    archive::defer_workspace_archive(&mut tx.exec(), computer, now).await?;
                let wrote = if updated {
                    self.refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?
                } else {
                    None
                };
                self.commit_archive_ledger(tx, wrote).await?;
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
                if !self.archive_gate().await? {
                    return Ok(false);
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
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
                let wrote = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wrote).await?;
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
                if !self.archive_gate().await? {
                    return Ok(false);
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let changed =
                    archive::fail_workspace_archive(&mut tx.exec(), computer, generation, now)
                        .await?;
                let wrote = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wrote).await?;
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
                if !self.archive_gate().await? {
                    return Ok(false);
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let changed =
                    archive::begin_workspace_restore(&mut tx.exec(), computer, now).await?;
                let wrote = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wrote).await?;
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
                if !self.archive_gate().await? {
                    return Ok(false);
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let changed =
                    archive::complete_workspace_restore(&mut tx.exec(), computer, now).await?;
                let wrote = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wrote).await?;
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
                if !self.archive_gate().await? {
                    return Ok(None);
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let changed =
                    archive::fail_workspace_restore(&mut tx.exec(), computer, bump_generation, now)
                        .await?;
                let wrote = self
                    .refresh_archive_wakeup_in_tx(
                        &mut tx,
                        context.as_ref(),
                        timestamp_from_micros(now),
                    )
                    .await?;
                self.commit_archive_ledger(tx, wrote).await?;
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
                if !self.archive_gate().await? {
                    return Ok(false);
                }
                let context = self.wakeup_context();
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let changed =
                    archive::delete_computer_workspace_archive(&mut tx.exec(), computer).await?;
                let wrote = self
                    .refresh_archive_wakeup_in_tx(&mut tx, context.as_ref(), Timestamp::now())
                    .await?;
                self.commit_archive_ledger(tx, wrote).await?;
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
                let gate = self.archive_gate().await?;
                let context = if gate { self.wakeup_context() } else { None };
                let _projected = match &context {
                    Some(context) => Some(context.write_lock.lock().await),
                    None => None,
                };
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let deleted = if gate {
                    archive::delete_computer_workspace_archive(&mut tx.exec(), computer).await?
                } else {
                    false
                };
                // Missing commands return `UnclaimedCommand` and roll back the
                // ledger delete with the transaction; already-settled commands are
                // a harmless no-op.
                auxiliary::settle_command(&mut tx.exec(), command, &result).await?;
                let wrote = if gate {
                    self.refresh_archive_wakeup_in_tx(&mut tx, context.as_ref(), Timestamp::now())
                        .await?
                } else {
                    None
                };
                self.commit_archive_ledger(tx, wrote).await?;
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
                if !self.archive_gate().await? {
                    return Ok(None);
                }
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

    fn push_subscriptions(&self) -> BoxFuture<'_, Result<Vec<StoredPushSubscription>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let rows = auxiliary::push_subscriptions(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(rows)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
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
                let (mut tx, _) = self.begin_fenced_write().await?;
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

    #[cfg(any(test, feature = "test-support"))]
    fn fail_next_push_subscription_save_for_test(&self) {
        self.refused_push_saves.fetch_add(1, Ordering::SeqCst);
    }

    fn import_legacy_state(
        &self,
        secrets: Vec<StoredSecret>,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                auxiliary::import_legacy_state(&mut tx.exec(), &secrets, &subscriptions).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    fn refuse_next_append_matching_for_test(&self, prefix: String) {
        self.refused_appends
            .lock()
            .expect("refused append list")
            .push(prefix);
    }

    fn append(&self, request: AppendRequest) -> BoxFuture<'_, Result<AppendResult, StoreError>> {
        Box::pin(async move {
            (async move { Ok(self.append_inner(request, None).await?.result) })
                .await
                .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn append_planned(
        &self,
        request: AppendRequest,
        planner: AppendPlanner,
    ) -> BoxFuture<'_, Result<PlannedAppend, StoreError>> {
        Box::pin(async move {
            self.append_inner(request, Some(planner))
                .await
                .map_err(StoreError::from)
        })
    }

    fn last_seq(&self) -> BoxFuture<'_, Result<Seq, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let seq = auxiliary::read_last_seq(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(seq)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn projection_metadata(&self) -> BoxFuture<'_, Result<ProjectionMetadata, StoreError>> {
        Box::pin(async move {
            (async move {
                self.reconcile_v50_tables_if_lagging().await?;
                self.reconcile_v51_tables_if_lagging().await?;
                self.reconcile_v52_tables_if_lagging().await?;
                let mut tx = ScopedPgTx::begin_repeatable_read(&self.pool, self.space_id).await?;
                let metadata =
                    projection_metadata::read_projection_metadata(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(metadata)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn rebuild_projections(&self) -> BoxFuture<'_, Result<(State, Seq), StoreError>> {
        Box::pin(async move {
            self.rebuild_projections_inner()
                .await
                .map_err(StoreError::from)
        })
    }

    fn catch_up_projections(
        &self,
        state: State,
        from_seq: Seq,
    ) -> BoxFuture<'_, Result<(State, Seq), StoreError>> {
        Box::pin(async move {
            self.catch_up_projections_inner(state, from_seq)
                .await
                .map_err(StoreError::from)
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

    fn replay<'a>(
        &'a self,
        projection: &'a mut dyn Projection,
    ) -> BoxFuture<'a, Result<Seq, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_repeatable_read(&self.pool, self.space_id).await?;
                let floor_seq = auxiliary::read_floor_seq(&mut tx.exec()).await?;
                if floor_seq > Seq::ZERO {
                    return Err(corrupt(format!(
                        "cannot replay Space from seq0 after event pruning (floor_seq={})",
                        floor_seq.as_i64()
                    )));
                }
                let mut cursor = Seq::ZERO;
                loop {
                    let page = reads::read_events_from(&mut tx.exec(), cursor, PAGE_SIZE).await?;
                    for event in &page.events {
                        projection.apply(event).map_err(SqlError::Corrupt)?;
                    }
                    if page.next <= cursor {
                        break;
                    }
                    cursor = page.next;
                }
                tx.commit().await?;
                Ok(cursor)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn command(&self, command: Id) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let record = auxiliary::command(&mut tx.exec(), command).await?;
                tx.commit().await?;
                Ok(record)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn vault_values_for<'a>(
        &'a self,
        entries: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredVaultValue>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let values = auxiliary::vault_values_for(&mut tx.exec(), entries).await?;
                tx.commit().await?;
                Ok(values)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn record_command_result(
        &self,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                auxiliary::record_command_result(&mut tx.exec(), command, &fingerprint, &result)
                    .await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn continuation(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<neha::Continuation>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let value = auxiliary::continuation(&mut tx.exec(), run, step).await?;
                tx.commit().await?;
                Ok(value)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn reasoning(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<StoredReasoning>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let value = auxiliary::reasoning(&mut tx.exec(), run, step).await?;
                tx.commit().await?;
                Ok(value)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn reasoning_summaries<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, ReasoningSummary>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let value = auxiliary::reasoning_summaries(&mut tx.exec(), run, steps).await?;
                tx.commit().await?;
                Ok(value)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn reasoning_texts<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, String>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let value = auxiliary::reasoning_texts(&mut tx.exec(), run, steps).await?;
                tx.commit().await?;
                Ok(value)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn run_metadata<'a>(
        &'a self,
        runs: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredRunMetadata>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let value = auxiliary::run_metadata(&mut tx.exec(), runs).await?;
                tx.commit().await?;
                Ok(value)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn record_usage(&self, row: UsageRecordRow) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                billing::record_usage(&mut tx.exec(), &row).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn usage_records(
        &self,
        acting_user: Option<Id>,
        since_micros: Option<i64>,
        exclude_personal: bool,
    ) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let rows = billing::usage_records(
                    &mut tx.exec(),
                    acting_user,
                    since_micros,
                    exclude_personal,
                )
                .await?;
                tx.commit().await?;
                Ok(rows)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn member_month_space_spend(
        &self,
        user: Id,
        month_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let spend =
                    billing::member_month_space_spend(&mut tx.exec(), user, &month_key).await?;
                tx.commit().await?;
                Ok(spend)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn all_members_month_space_spend(
        &self,
        month_key: String,
    ) -> BoxFuture<'_, Result<HashMap<Id, u64>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let totals =
                    billing::all_members_month_space_spend(&mut tx.exec(), &month_key).await?;
                tx.commit().await?;
                Ok(totals)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn run_costs(
        &self,
        runs: Vec<Id>,
    ) -> BoxFuture<'_, Result<HashMap<Id, RunCostTotals>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let totals = billing::run_costs(&mut tx.exec(), &runs).await?;
                tx.commit().await?;
                Ok(totals)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn bot_usage_costs(
        &self,
        acting_user: Id,
        bot: Option<Id>,
        now_micros: i64,
    ) -> BoxFuture<'_, Result<HashMap<Id, BotCostTotals>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let totals =
                    billing::bot_usage_costs(&mut tx.exec(), acting_user, bot, now_micros).await?;
                tx.commit().await?;
                Ok(totals)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn quota_policy(&self) -> BoxFuture<'_, Result<StoredQuotaPolicy, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let policy = billing::quota_policy(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(policy)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    fn set_quota_policy(&self, policy: StoredQuotaPolicy) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                billing::set_quota_policy(&mut tx.exec(), &policy).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn set_quota_policy_with_command(
        &self,
        write: QuotaPolicyWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        Box::pin(async move {
            (async move {
                let refuse_before_commit = self.take_refuse_before_commit(&fingerprint);
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                if let Some(record) = billing::set_quota_policy_with_command(
                    &mut tx.exec(),
                    &write,
                    command,
                    &fingerprint,
                    &result,
                )
                .await?
                {
                    tx.commit().await?;
                    return Ok(Some(record));
                }
                if refuse_before_commit {
                    return Err(SqlError::Corrupt(
                        "a test refused this append before commit".to_owned(),
                    ));
                }
                tx.commit().await?;
                Ok(None)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn member_quotas(&self) -> BoxFuture<'_, Result<Vec<StoredMemberQuota>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let rows = billing::member_quotas(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(rows)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    fn set_member_quota(&self, quota: StoredMemberQuota) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                billing::set_member_quota(&mut tx.exec(), &quota).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    fn delete_member_quota(&self, user: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                billing::delete_member_quota(&mut tx.exec(), user).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn set_member_quota_with_command(
        &self,
        write: MemberQuotaWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        Box::pin(async move {
            (async move {
                let refuse_before_commit = self.take_refuse_before_commit(&fingerprint);
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                if let Some(record) = billing::set_member_quota_with_command(
                    &mut tx.exec(),
                    &write,
                    command,
                    &fingerprint,
                    &result,
                )
                .await?
                {
                    tx.commit().await?;
                    return Ok(Some(record));
                }
                if refuse_before_commit {
                    return Err(SqlError::Corrupt(
                        "a test refused this append before commit".to_owned(),
                    ));
                }
                tx.commit().await?;
                Ok(None)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn unsynced_deployment_usage(&self) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let rows = billing::unsynced_deployment_usage(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(rows)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn unsynced_deployment_pending(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let pending = billing::unsynced_deployment_pending(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(pending)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn unsynced_deployment_spend_micro_usd(&self) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let total = billing::unsynced_deployment_spend_micro_usd(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(total)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn mark_deployment_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                billing::mark_deployment_usage_synced(&mut tx.exec(), id).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn record_compute_usage(
        &self,
        row: ComputeUsageRecordRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                billing::record_compute_usage(&mut tx.exec(), &row).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn compute_usage_records(
        &self,
        since: Option<i64>,
        owner: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let rows = billing::compute_usage_records(&mut tx.exec(), since, owner).await?;
                tx.commit().await?;
                Ok(rows)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn unsynced_compute_usage(
        &self,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut tx = ScopedPgTx::begin_read(&self.pool, self.space_id).await?;
                let rows = billing::unsynced_compute_usage(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(rows)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn mark_compute_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                billing::mark_compute_usage_synced(&mut tx.exec(), id).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn claim_command(
        &self,
        command: Id,
        fingerprint: String,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                let existing =
                    auxiliary::claim_command(&mut tx.exec(), command, &fingerprint).await?;
                tx.commit().await?;
                Ok(existing)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn settle_command(
        &self,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                auxiliary::settle_command(&mut tx.exec(), command, &result).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn invalidate_restored_credentials(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                auxiliary::invalidate_restored_credentials_in(&mut tx.exec()).await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    fn refuse_next_append_before_commit_for_test(&self, prefix: String) {
        self.refuse_next_append_before_commit_for_test(prefix);
    }

    #[cfg(any(test, feature = "test-support"))]
    fn enforce_projection_marker_guard_for_test(&self) {
        self.marker_guard_bypass.store(false, Ordering::SeqCst);
    }

    #[cfg(any(test, feature = "test-support"))]
    fn set_min_reader_version(&self, version: i64) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                auxiliary::set_min_reader_version(&mut tx.exec(), version).await?;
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

    #[cfg(any(test, feature = "test-support"))]
    fn set_next_wakeup_for_test(
        &self,
        at: Option<Timestamp>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                let _write = self.write_lock.lock().await;
                let (mut tx, _) = self.begin_fenced_write().await?;
                cluster::write_next_wakeup(tx.conn_mut(), self.space_id, at).await?;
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
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    fn simulate_crash_for_test(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.lease.suppress_drop_release_for_test();
            self.lease.node().stop_heartbeat_for_test().await;
        })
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
pub async fn load_projection(pool: &PgPool, space_id: Id) -> Result<(State, Seq), SqlError> {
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
    let mut state = State::default();
    let mut cursor = Seq::ZERO;
    while cursor < last {
        let page = reads::read_raw_events_from(&mut tx.exec(), cursor, PAGE_SIZE).await?;
        if page.next <= cursor {
            return Err(corrupt("record replay made no progress"));
        }
        let next_cursor = page.next;
        let events = page.into_events_until(cursor, last)?;
        for event in &events {
            state.apply(event).map_err(SqlError::Corrupt)?;
        }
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
) -> Result<(State, Seq), SqlError> {
    let mut tx = ScopedPgTx::begin_repeatable_read(pool, space_id).await?;
    let floor_seq = auxiliary::read_floor_seq(&mut tx.exec()).await?;
    if floor_seq > Seq::ZERO {
        return Err(corrupt(format!(
            "cannot replay Space from seq0 after event pruning (floor_seq={})",
            floor_seq.as_i64()
        )));
    }
    let mut state = State::default();
    let mut cursor = Seq::ZERO;
    loop {
        let page = reads::read_events_from(&mut tx.exec(), cursor, PAGE_SIZE).await?;
        for event in &page.events {
            state.apply(event).map_err(SqlError::Corrupt)?;
        }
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
                projection_seq: None,
                manifest_version: None,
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
pub async fn read_projection(pool: &PgPool, space_id: Id) -> Result<State, SqlError> {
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

async fn read_standing_prompt_source(
    pool: &PgPool,
    space_id: Id,
    work: Id,
) -> Result<Option<(String, Id)>, SqlError> {
    let mut tx = ScopedPgTx::begin_read(pool, space_id).await?;
    let prompt = reads::read_standing_prompt_source(&mut tx.exec(), work).await?;
    tx.commit().await?;
    Ok(prompt)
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

async fn read_routing(pool: &PgPool, space_id: Id, ids: &RoutingIds) -> Result<Routing, SqlError> {
    let mut tx = ScopedPgTx::begin_repeatable_read(pool, space_id).await?;
    let routing = reads::read_routing(&mut tx.exec(), ids).await?;
    tx.commit().await?;
    Ok(routing)
}

async fn read_projection_snapshot(
    pool: &PgPool,
    space_id: Id,
    request: ReadRequest,
) -> Result<ReadResponse, SqlError> {
    let mut tx = ScopedPgTx::begin_repeatable_read(pool, space_id).await?;
    let response = reads::read_projection_snapshot(&mut tx.exec(), request).await?;
    tx.commit().await?;
    Ok(response)
}

async fn read_preload(
    pool: &PgPool,
    space_id: Id,
    request: PreloadRequest,
) -> Result<PreloadBatch, PreloadError> {
    let mut tx = ScopedPgTx::begin_repeatable_read(pool, space_id)
        .await
        .map_err(|error| PreloadError::Store(StoreError::Database(error.to_string())))?;
    let batch = reads::read_preload(&mut tx.exec(), request).await?;
    tx.commit()
        .await
        .map_err(|error| PreloadError::Store(StoreError::Database(error.to_string())))?;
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
    omit_run_actions_json: bool,
    dual_write: DualWriteOptions,
) -> Result<(), SqlError> {
    let uuid = *space_id.as_uuid();
    set_space_config(transaction, uuid).await?;
    let mut exec = DbExec::Postgres {
        conn: transaction,
        space_id: Some(uuid),
    };
    projection_metadata::rebuild_projections_in_tx(&mut exec, omit_run_actions_json, dual_write)
        .await?;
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

fn corrupt(reason: impl Into<String>) -> SqlError {
    SqlError::Corrupt(reason.into())
}

#[cfg(test)]
mod tests {
    use super::SqlError;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use crate::schema::{
        BACKGROUND_PROCESSES_SCHEMA_VERSION, SCHEMA_VERSION, WORKSPACE_ARCHIVES_SCHEMA_VERSION,
    };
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

    /// Appends a minimal valid Space with one far-future Standing Work.
    async fn append_standing_setup(
        record: &dyn crate::store::RecordBackend,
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
                        EventKind::StandingWorkAdded,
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
        seed: &crate::store::read::standing_baseline_fixture::Seed,
    ) {
        let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
        if seed.legacy {
            sqlx::query(
                "INSERT INTO proj_runs (\
                 space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
                 quiet, standing_work_id, standing_scheduled_at, status, seq, usage_seq, \
                 cwd_writable, usage_uncached_input, usage_cache_read, usage_cache_write, \
                 usage_output, usage_reasoning, steps_json, actions_json, plan_json\
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'standing_work', $8, $9, $10, $11, \
                 $12, 0, 0, 0, 0, 0, 0, 0, '[]', '[]', '[]')",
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
                "INSERT INTO proj_runs (\
                 space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
                 quiet, standing_work_id, standing_scheduled_at, standing_command, \
                 standing_interval, standing_generation, standing_manual, status, seq, \
                 usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                 usage_cache_write, usage_output, usage_reasoning, steps_json, actions_json, \
                 plan_json\
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'standing_work', $8, $9, $10, $11, \
                 $12, $13, $14, $15, $16, 0, 0, 0, 0, 0, 0, 0, '[]', '[]', '[]')",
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
                "INSERT INTO proj_run_actions (\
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
                "INSERT INTO proj_standing_firings \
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
        fixture: &crate::store::read::standing_baseline_fixture::Fixture,
    ) {
        for seed in &fixture.seeds {
            insert_standing_seed(pool, space, fixture.work, seed).await;
        }
    }

    async fn standing_stdout(
        pool: &PgPool,
        space: Id,
        request: StandingBaselineRequest,
    ) -> Option<String> {
        read_projection_snapshot(pool, space, ReadRequest::StandingBaseline(request))
            .await
            .unwrap()
            .standing_baseline()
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
        let fixture = crate::store::read::standing_baseline_fixture::contract_fixture();
        insert_standing_fixture(&pool, other_space, &fixture).await;
        assert_eq!(
            standing_stdout(&pool, space, fixture.request(100, false)).await,
            None,
            "another Space's baseline is invisible through the runtime RLS role"
        );

        for fixture in [
            crate::store::read::standing_baseline_fixture::legacy_fixture(),
            crate::store::read::standing_baseline_fixture::mixed_legacy_fixture(),
            crate::store::read::standing_baseline_fixture::malformed_fixture(false),
            crate::store::read::standing_baseline_fixture::malformed_fixture(true),
        ] {
            insert_standing_fixture(&pool, space, &fixture).await;
            assert_eq!(
                standing_stdout(&pool, space, fixture.request(100, false)).await,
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
                "INSERT INTO proj_messages \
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
        let reader = PostgresReader {
            pool: (*pool).clone(),
            space_id: space,
        };
        let response = reader
            .projection_read(ReadRequest::SearchMessages(MessageSearch {
                query: "needle".to_owned(),
                chats,
                files_only: false,
                since: None,
                until: None,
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
            "INSERT INTO proj_runs (\
                 space_id, run_id, chat_id, thread_id, bot_id, acting_id, command_id,\
                 message_id, origin, quiet, status, seq, usage_seq, cwd_writable,\
                 usage_uncached_input, usage_cache_read, usage_cache_write, usage_output,\
                 usage_reasoning, steps_json, actions_json, plan_json, delivered,\
                 subagent_title\
             ) VALUES (\
                 $1, $2, $3, NULL, $4, $5, $6, $7, 'user', 0, 'running', 1, 0, 0,\
                 0, 0, 0, 0, 0, '[]', '[]', '[]', 0, $8\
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
        let projected = ProjectedStore::open(store).await.unwrap();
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

        let wrong_space = PostgresReader {
            pool: (*pool).clone(),
            space_id: Id::new(),
        };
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
        sqlx::query("DROP INDEX proj_runs_subagent_history")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX proj_runs_history")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX proj_runs_subagent_thread")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX proj_runs_active_bot")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX proj_runs_pending_delivery")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX proj_runs_active_subagent")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX proj_runs_standing_active")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX proj_runs_standing_quiet")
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
               AND indexname = 'proj_runs_subagent_history'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(definition.contains("subagent, chat_id, bot_id, acting_id, seq DESC"));
        let history: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'proj_runs_history'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(history.contains("COALESCE(started_seq, seq) DESC"));
        let thread: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'proj_runs_subagent_thread'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(thread.contains("chat_id, thread_id, bot_id, acting_id, subagent, seq DESC"));
        for (index, predicate) in [
            ("proj_runs_active_bot", "subagent IS NULL"),
            ("proj_runs_pending_delivery", "delivered = 0"),
            ("proj_runs_active_subagent", "subagent IS NOT NULL"),
            ("proj_runs_standing_active", "origin = 'standing_work'"),
            ("proj_runs_standing_quiet", "quiet = 1"),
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
            "INSERT INTO proj_approvals (\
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
            "INSERT INTO proj_tasks (\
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
            "INSERT INTO proj_pages (\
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
            "INSERT INTO proj_approvals (\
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
            "INSERT INTO proj_tasks (\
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
            "INSERT INTO proj_pages (\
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
        };
        let reader = PostgresReader {
            pool: (*pool).clone(),
            space_id: space,
        };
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

        let other = PostgresReader {
            pool: (*pool).clone(),
            space_id: other_space,
        };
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
        let store = crate::store::ProjectedStore::open(record.clone())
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
        cluster::write_next_wakeup(tx.conn_mut(), space, Some(new_owner_due))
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
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "DO $neha$ BEGIN \
               PERFORM pg_advisory_xact_lock(734_220_005); \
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
             GRANT USAGE ON SCHEMA {schema} TO neha_gateway, neha_migrate_reader;\n\
             GRANT SELECT ON {schema}.cluster_nodes, {schema}.space_leases TO neha_gateway;\n\
             GRANT SELECT ON {schema}.space_cursors, {schema}.space_leases, \
                {schema}.space_master_keys, {schema}.space_next_wakeups \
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
                .bind(format!("{schema}.{table}"))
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

        // A migration-resume transaction scope is the offline path's proof.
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
    async fn standing_work_changes_update_the_wakeup_index_in_the_same_transaction() {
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
                workspace_dir: None,
                description: None,
                id: bot,
                owner: user,
                access: neha::record::BotAccess::OwnerOnly,
                manage_bots: false,
                name: "Scout".to_owned(),
                computer: Id::new(),
                chat,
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
        let store =
            crate::store::ProjectedStore::from_state(Arc::new(record), state, Seq::ZERO).unwrap();
        let now = Timestamp::now();
        let day = 86_400_000_000;
        let due = Timestamp::from_microseconds(now.as_microseconds() + 2 * day).unwrap();
        let scheduled_at =
            Timestamp::from_microseconds(now.as_microseconds() - 60 * 60 * 1_000_000).unwrap();
        let stale = Timestamp::from_microseconds(scheduled_at.as_microseconds() + day).unwrap();
        let added = neha::record::StandingWorkAdded {
            work,
            bot,
            conversation: chat,
            creator: user,
            name: "daily".to_owned(),
            trigger: neha::record::StandingTrigger::Schedule(neha::record::StandingSchedule {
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
                        EventKind::StandingWorkAdded,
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
            origin: neha::record::RunOrigin::StandingWork,
            standing_work: Some(work),
            quiet: false,
            standing_command: None,
            standing_interval: None,
            standing_generation: None,
            standing_scheduled_at: Some(scheduled_at),
            standing_manual: false,
            standing_instruction: None,
            session_time_zone: None,
        };
        store
            .append(AppendRequest::new(
                Id::new(),
                "wakeup:queue-standing-run",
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
                "wakeup:start-standing-run",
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
                        EventKind::StandingWorkRemoved,
                        Author::Bot(bot),
                        serde_json::to_value(neha::record::StandingWorkRemoved { work }).unwrap(),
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
            EventKind::StandingWorkAdded,
            EventKind::StandingWorkUpdated,
            EventKind::StandingWorkRemoved,
            EventKind::StandingWorkFired,
            EventKind::StandingWorkFingerprint,
            EventKind::StandingWorkAutoPaused,
            EventKind::StandingWorkStopped,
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

    #[test]
    fn the_background_processes_gate_latches_open_and_never_closes() {
        let gate = BackgroundProcessesReady::default();
        assert!(!gate.is_open());
        assert!(
            !gate.observe(false),
            "a pre-baseline answer keeps the gate closed"
        );
        assert!(gate.observe(true), "the fixed baseline opens the gate");
        assert!(
            gate.observe(false),
            "an opened gate never closes again, so the steady state skips the query"
        );
        assert!(gate.is_open());
    }

    #[test]
    fn the_workspace_archives_gate_latches_open_and_never_closes() {
        let gate = WorkspaceArchivesReady::default();
        assert!(!gate.is_open());
        assert!(
            !gate.observe(false),
            "a pre-baseline answer keeps the archive gate closed"
        );
        assert!(gate.observe(true), "the fixed baseline opens the gate");
        assert!(
            gate.observe(false),
            "an opened gate never closes again, so the steady state skips the query"
        );
        assert!(gate.is_open());
    }

    #[tokio::test]
    async fn workspace_archives_open_at_the_fixed_schema_45_baseline() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL workspace-archive readiness test: \
                 NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        // This case mutates `neha_schema`, so it needs a schema of its own.
        let (pool, schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        // This build writes schema 47, but archive persistence is gated on the
        // fixed schema 45 baseline: a reader below 45 cannot preserve an
        // archive wakeup.
        // Open on the supported baseline, then lower `min_reader_version` below
        // the fixed schema 45 gate to prove archive writes stay skipped until
        // the gate opens (mirroring the fixed schema 44 background-process test).
        let record = open_record((*pool).clone(), space).await;
        sqlx::query("UPDATE neha_schema SET min_reader_version = $1")
            .bind(WORKSPACE_ARCHIVES_SCHEMA_VERSION - 1)
            .execute(&*pool)
            .await
            .unwrap();
        record.set_workspace_archive_idle_days(7);
        assert!(
            !record.workspace_archives_ready().await.unwrap(),
            "a reader below schema 45 is not ready for archive wakeups"
        );
        let computer = Id::new();
        let now = Timestamp::now().as_microseconds();
        record.record_workspace_awake(computer, now).await.unwrap();
        record
            .record_computer_unassigned(computer, now)
            .await
            .unwrap();
        assert_eq!(
            record.computer_workspace_archive(computer).await.unwrap(),
            None,
            "archive writes are silently skipped before the gate opens"
        );
        assert_eq!(
            record.earliest_archive_due_at().await.unwrap(),
            None,
            "archive wakeups are silently skipped before the fixed baseline"
        );
        // The fixed schema 45 baseline raises the minimum reader version; the
        // gate latches open during the v45 to v46 rolling upgrade even though
        // this build writes schema 46.
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(WORKSPACE_ARCHIVES_SCHEMA_VERSION)
            .execute(&*pool)
            .await
            .unwrap();
        assert!(
            record.workspace_archives_ready().await.unwrap(),
            "min_reader_version 45 opens the archive gate under SCHEMA_VERSION 46"
        );
        record.record_workspace_awake(computer, now).await.unwrap();
        record
            .record_computer_unassigned(computer, now)
            .await
            .unwrap();
        let row = record
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .expect("the archive row is written once the gate opens");
        assert_eq!(
            row.state,
            crate::store::archive::WorkspaceArchiveState::Active
        );
        assert_eq!(row.unassigned_since, Some(now));
        assert_eq!(
            record.earliest_archive_due_at().await.unwrap(),
            Some(Timestamp::from_microseconds(now).unwrap())
        );
        // Lowering the stored value again must not close the latched gate.
        sqlx::query("UPDATE neha_schema SET min_reader_version = $1")
            .bind(WORKSPACE_ARCHIVES_SCHEMA_VERSION - 1)
            .execute(&*pool)
            .await
            .unwrap();
        assert!(record.workspace_archives_ready().await.unwrap());
        record.close().await.unwrap();
        drop(record);
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn archive_due_joins_append_rebuild_and_passivation_wakeups() {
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
        let standing_due = now + hour;
        let archive_due = now + 2 * hour;
        record
            .upsert_workspace_archive(WorkspaceArchiveRow {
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
        let projected = ProjectedStore::open(record.clone()).await.unwrap();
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
                        EventKind::StandingWorkAdded,
                        Author::Bot(bot),
                        json!({
                            "work": work,
                            "bot": bot,
                            "conversation": chat,
                            "creator": owner,
                            "name": "Later",
                            "prompt": "check",
                            "trigger": {"kind": "schedule", "at": Timestamp::from_microseconds(standing_due).unwrap()},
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
            Some(Timestamp::from_microseconds(standing_due).unwrap())
        );

        // Removing the last Bot accelerates the archive deadline before the
        // Standing Work one; a non-wakeup commit still refreshes the index.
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

        // Rebuilding the projection resets the wakeup index and restores the
        // archive deadline on the single write path.
        record.rebuild_projections().await.unwrap();
        assert_eq!(
            crate::postgres::cluster::next_wakeup(&pool, space)
                .await
                .unwrap(),
            Some(Timestamp::from_microseconds(unassigned).unwrap()),
            "rebuild_projections_inner must restore the archive deadline"
        );

        // Passivating the cold Space must keep the archive deadline alive.
        let projected = ProjectedStore::open(record.clone()).await.unwrap();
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
        // A cold Space has no Standing Work or expiry deadline of its own.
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
        let projected = ProjectedStore::open(record.clone()).await.unwrap();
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
        projected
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
        projected
            .record_computer_unassigned(computer, unassigned)
            .await
            .unwrap();
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(unassigned).unwrap()),
            "unassigned acceleration reaches space_next_wakeups without an event"
        );
        projected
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
        projected
            .record_computer_unassigned(computer, far_unassigned)
            .await
            .unwrap();
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(now0 + 7 * day).unwrap())
        );
        let active_at = now0 + 6_200_000;
        assert!(
            projected
                .record_workspace_activity(computer, active_at)
                .await
                .unwrap()
        );
        let active_row = projected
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
            projected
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
        let generation = projected
            .begin_workspace_archive(computer, begin, first_key)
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
            !projected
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
            projected
                .fail_workspace_archive(computer, generation, fail)
                .await
                .unwrap()
        );
        let failed = projected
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
        let generation = projected
            .begin_workspace_archive(computer, begin_second, second_key)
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
            !projected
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
            projected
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
            projected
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
            projected
                .complete_workspace_restore(computer, restored)
                .await
                .unwrap()
        );
        assert_eq!(
            wakeup(&pool, space).await,
            Some(Timestamp::from_microseconds(restored + 7 * day).unwrap())
        );

        // Deleting the row returns the Space to its projection-only deadline.
        projected
            .delete_computer_workspace_archive(computer)
            .await
            .unwrap();
        assert_eq!(wakeup(&pool, space).await, None);

        // Archiving disabled means tracking writes are no-ops and no wakeup is
        // written; enabling it again lets the next wake create the row.
        record.set_workspace_archive_idle_days(0);
        projected
            .record_workspace_awake(computer, now0 + 13_000_000)
            .await
            .unwrap();
        assert_eq!(
            projected
                .computer_workspace_archive(computer)
                .await
                .unwrap(),
            None
        );
        assert_eq!(wakeup(&pool, space).await, None);
        record.set_workspace_archive_idle_days(7);
        projected
            .record_workspace_awake(computer, now0 + 14_000_000)
            .await
            .unwrap();
        assert_eq!(
            projected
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
        let projected = ProjectedStore::open(record.clone()).await.unwrap();
        let resume = crate::store::archive::ARCHIVE_RESUME_MICROS;
        let computer = Id::new();
        let start = Timestamp::now();
        projected
            .record_workspace_awake(computer, start.as_microseconds())
            .await
            .unwrap();
        projected
            .begin_workspace_archive(
                computer,
                start.as_microseconds() + 1_000_000,
                "spaces/s/workspaces/c/gen-1-nonce.tar.gz",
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
        let projected = ProjectedStore::open(record.clone()).await.unwrap();
        let resume = crate::store::archive::ARCHIVE_RESUME_MICROS;
        let computer = Id::new();
        record
            .upsert_workspace_archive(WorkspaceArchiveRow {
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
        let standing_due = Timestamp::from_microseconds(4_102_444_800_000_000).unwrap();
        append_standing_setup(
            record.as_ref(),
            owner,
            computer,
            bot,
            chat,
            work,
            standing_due,
        )
        .await;
        let projected = ProjectedStore::open(record.clone()).await.unwrap();
        assert_eq!(
            persisted_wakeup(&pool, space).await,
            Some(standing_due),
            "with archiving off the projection-only deadline is written"
        );

        let day = 86_400_000_000_i64;
        let archive_due =
            Timestamp::from_microseconds(Timestamp::now().as_microseconds() + 120_000_000).unwrap();
        record
            .upsert_workspace_archive(WorkspaceArchiveRow {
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
            Some(standing_due),
            "an active row contributes nothing while archiving is disabled"
        );
        projected.prepare_passivation().await.unwrap();
        assert_eq!(
            persisted_wakeup(&pool, space).await,
            Some(standing_due),
            "passivation keeps the projection-only deadline while archiving is off"
        );
        drop(projected);
        drop(record);

        // With archiving enabled, a new owner opens the same trusted
        // projection; the one-time open refresh installs the ledger's archive
        // deadline without waiting for an event.
        let record = open_record((*pool).clone(), space).await;
        record.set_workspace_archive_idle_days(7);
        let _projected = ProjectedStore::open(record.clone()).await.unwrap();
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
                let projected = ProjectedStore::open(record.clone()).await.unwrap();
                let computer = Id::new();
                let now = Timestamp::now();
                if restore {
                    record
                        .upsert_workspace_archive(WorkspaceArchiveRow {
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
                            .begin_workspace_restore(computer, now.as_microseconds())
                            .await
                            .unwrap()
                    );
                } else {
                    record
                        .upsert_workspace_archive(WorkspaceArchiveRow {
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
                            .begin_workspace_archive(
                                computer,
                                now.as_microseconds(),
                                "spaces/s/workspaces/c/gen-1-nonce.tar.gz",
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
                let projected = ProjectedStore::open(record.clone()).await.unwrap();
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
                            .complete_workspace_restore(computer, done)
                            .await
                            .unwrap()
                    );
                    assert_eq!(
                        projected
                            .computer_workspace_archive(computer)
                            .await
                            .unwrap()
                            .unwrap()
                            .state,
                        WorkspaceArchiveState::Active
                    );
                } else {
                    let generation = projected
                        .computer_workspace_archive(computer)
                        .await
                        .unwrap()
                        .unwrap()
                        .archive_generation;
                    assert!(
                        projected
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
    async fn background_processes_readiness_latches_at_the_fixed_schema_44_baseline() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL background-readiness test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        // This case mutates `neha_schema`, so it needs a schema of its own:
        // the shared Space schema documents that its schema-global rows are
        // read-only for the tests that share it.
        let (pool, schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let set_minimum_reader = |pool: &PgPool, minimum: i64| {
            let pool = pool.clone();
            async move {
                let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
                sqlx::query("UPDATE neha_schema SET min_reader_version = $1")
                    .bind(minimum)
                    .execute(tx.conn_mut())
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
            }
        };
        // A reader below the fixed baseline must not receive persisted
        // background processes, because it cannot project their wakes.
        set_minimum_reader(&pool, BACKGROUND_PROCESSES_SCHEMA_VERSION - 1).await;
        assert!(!store.background_processes_ready().await.unwrap());
        // The fixed schema 44 baseline opens the gate under SCHEMA_VERSION 46,
        // and lowering the stored value again must not close it.
        set_minimum_reader(&pool, BACKGROUND_PROCESSES_SCHEMA_VERSION).await;
        assert!(
            store.background_processes_ready().await.unwrap(),
            "min_reader_version 44 opens the background-process gate under SCHEMA_VERSION 46"
        );
        set_minimum_reader(&pool, BACKGROUND_PROCESSES_SCHEMA_VERSION - 1).await;
        assert!(store.background_processes_ready().await.unwrap());
        store.close().await.unwrap();
        drop(store);
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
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
                "INSERT INTO proj_messages (\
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
                "INSERT INTO proj_runs (\
                     space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                     origin, quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
                     usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
                     steps_json, actions_json, plan_json, delivered\
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'user', 0, $8, $9, 0, 0, \
                   0, 0, 0, 0, 0, '[]', '[]', '[]', 0)",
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
                "INSERT INTO proj_runs (\
                     space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                     origin, quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
                     usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
                     steps_json, actions_json, plan_json, delivered\
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'user', 0, 'failed', 5, 0, 0, \
                   0, 0, 0, 0, 0, '[]', '[]', '[]', 0)",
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
                "INSERT INTO proj_approvals (\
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
        let first_reader = PostgresReader {
            pool: (*pool).clone(),
            space_id: first,
        };
        let first_push = first_reader
            .projection_read(request())
            .await
            .unwrap()
            .push_notifications()
            .unwrap();
        assert_eq!(first_push.runs.len(), 2);
        assert_eq!(first_push.bot_names[&bot], "First");
        assert_eq!(first_push.messages[&message].chat, chat);
        let second_reader = PostgresReader {
            pool: (*pool).clone(),
            space_id: second,
        };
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
            "INSERT INTO proj_runs (\
                 space_id, run_id, chat_id, thread_id, bot_id, acting_id, command_id, \
                 message_id, origin, quiet, status, seq, usage_seq, cwd_writable, \
                 usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
                 usage_reasoning, steps_json, actions_json, plan_json, subagent, delivered\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 0, $10, $11, 0, 0, \
                       0, 0, 0, 0, 0, '[]', '[]', '[]', $12, $13)",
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
            "INSERT INTO proj_tasks (\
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
            "INSERT INTO proj_questions (\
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

        let (task, group) = (Id::new(), Id::new());
        let (completed, waiting) = (Id::new(), Id::new());
        insert_task(&pool, space, task, group, "running", Some(run), &[]).await;
        insert_task(&pool, space, completed, group, "completed", None, &[]).await;
        insert_task(
            &pool,
            space,
            waiting,
            group,
            "waiting",
            None,
            &[task, completed],
        )
        .await;
        // A dependent whose other need is still waiting is not readied.
        insert_task(
            &pool,
            space,
            Id::new(),
            group,
            "waiting",
            None,
            &[task, Id::new()],
        )
        .await;
        let ids = read_projection_snapshot(&pool, space, ReadRequest::CompletionTasks { run })
            .await
            .unwrap()
            .completion_tasks()
            .unwrap();
        assert_eq!(ids.active, Some(task));
        assert_eq!(ids.dependents, [waiting]);
        // The same Run identifier is not visible from the other Space.
        let foreign =
            read_projection_snapshot(&pool, other_space, ReadRequest::CompletionTasks { run })
                .await
                .unwrap()
                .completion_tasks()
                .unwrap();
        assert_eq!(foreign.active, None);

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
            "EXPLAIN (FORMAT TEXT) SELECT question_id FROM proj_questions \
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
        assert!(
            plan.join("\n").contains("proj_questions_pending"),
            "{plan:?}"
        );
        tx.rollback().await.unwrap();

        pool.close().await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_scope_run(
        pool: &PgPool,
        space: Id,
        run: Id,
        chat: Id,
        bot: Id,
        acting: Id,
        origin: &str,
        status: &str,
        message: Id,
        seq: i64,
    ) {
        let mut tx = ScopedPgTx::begin_space_tx(pool, space).await.unwrap();
        sqlx::query(
            "INSERT INTO proj_runs (\
                 space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                 origin, quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
                 usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
                 steps_json, actions_json, plan_json, delivered\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 0, $9, $10, 0, 0, 0, 0, 0, 0, 0, \
                       '[]', '[]', '[]', 0)",
        )
        .bind(*space.as_uuid())
        .bind(run.to_string())
        .bind(chat.to_string())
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
            "INSERT INTO proj_messages \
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
        // make `proj_message_cursors_chat_seq` cheaper than the thread index.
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
                &pool, space, run, chat, bot, acting, origin, status, message, seq,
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
                bot,
                acting,
                "subagent",
                status,
                Id::new(),
                seq,
            )
            .await;
            let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
            sqlx::query("UPDATE proj_runs SET subagent = $2 WHERE space_id = $1 AND run_id = $3")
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
                subagent: None,
            }),
        )
        .await
        .unwrap()
        .lane_runs()
        .unwrap();
        assert_eq!(lane.queued, Some(earlier));
        assert!(lane.active_run.is_none());

        let sub_lane = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::LaneRuns(LaneRunQuery {
                bot,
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
        // Private-line delivery with missing anchor cursor counts only for
        // `thread: None`.
        insert_scope_run(
            &pool,
            space,
            Id::new(),
            chat,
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
            ("proj_tasks_active_run", "(space_id, active_run_id)"),
            ("proj_runs_chat_seq", "(space_id, chat_id, seq DESC)"),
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
                "EXPLAIN (FORMAT TEXT) SELECT run_id FROM proj_runs \
                 WHERE space_id = $1 AND bot_id = $2 AND subagent = $3 \
                   AND subagent IS NOT NULL \
                   AND status IN ('queued', 'running', 'waiting') AND status = 'queued' \
                 ORDER BY seq ASC LIMIT 1",
                "proj_runs_active_subagent",
            ),
            (
                "EXPLAIN (FORMAT TEXT) SELECT COUNT(*) FROM proj_runs \
                 WHERE space_id = $1 AND bot_id = $2 AND subagent IS NULL \
                   AND status IN ('queued', 'running') AND seq < 20",
                "proj_runs_active_bot",
            ),
            (
                "EXPLAIN (FORMAT TEXT) SELECT COALESCE(MAX(seq), 0) FROM proj_messages \
                 WHERE space_id = $1 AND chat_id = $2 AND thread_id = $3 AND bot_id IS NULL",
                "proj_messages_chat_thread_seq",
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
                "INSERT INTO proj_file_scopes \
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
                "INSERT INTO proj_messages \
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
                "INSERT INTO proj_runs (\
                     space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                     origin, standing_work_id, quiet, standing_scheduled_at, status, seq, \
                     usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                     usage_cache_write, usage_output, usage_reasoning, steps_json, actions_json, \
                     plan_json, delivered\
                 ) VALUES ($1, $2, $3, $4, $5, 'cmd', 'm', 'standing_work', $6, $7, $8, $9, $10, \
                           0, 0, 0, 0, 0, 0, 0, '[]', '[]', '[]', 0)",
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
                ReadRequest::StandingActiveRuns { work: Some(work) }
            )
            .await
            .unwrap()
            .standing_active_runs()
            .unwrap(),
            [active_run]
        );
        let occ = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::StandingOccurrence {
                work,
                scheduled_at: t2,
            },
        )
        .await
        .unwrap()
        .standing_occurrence()
        .unwrap();
        assert!(occ.firing.is_none());
        assert_eq!(occ.check_run, Some(unfired_check));
        let handled = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::StandingHandledOccurrences {
                work,
                from: t1,
                until: Some(t2),
            },
        )
        .await
        .unwrap()
        .standing_handled_occurrences()
        .unwrap();
        assert!(handled.contains(&t2));
        assert!(!handled.contains(&t1));
        assert_eq!(
            read_projection_snapshot(&pool, space, ReadRequest::StandingUnfiredChecks)
                .await
                .unwrap()
                .standing_unfired_checks()
                .unwrap(),
            [unfired_check]
        );

        // Compaction-first HistorySnapshot skips compacted rows < up_to_seq.
        let (compacted_msg, boundary_msg, live_msg, hist_run) =
            (Id::new(), Id::new(), Id::new(), Id::new());
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space).await.unwrap();
        for (id, seq) in [(compacted_msg, 1i64), (boundary_msg, 2), (live_msg, 3)] {
            sqlx::query(
                "INSERT INTO proj_messages \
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
            "INSERT INTO proj_compactions \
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
            &pool, space, hist_run, chat, bot, acting, "user", "running", live_msg, 3,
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

        // Forced plans prove both Standing Work partial indexes are chosen on PG.
        let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
        sqlx::query("SET LOCAL enable_seqscan = off")
            .execute(tx.conn_mut())
            .await
            .unwrap();
        for (sql, expected_index) in [
            (
                "EXPLAIN (FORMAT TEXT) SELECT run_id FROM proj_runs \
                 WHERE space_id = $1 AND origin = 'standing_work' \
                   AND status IN ('queued', 'running', 'waiting') \
                   AND standing_work_id = $2 ORDER BY seq ASC",
                "proj_runs_standing_active",
            ),
            (
                "EXPLAIN (FORMAT TEXT) SELECT run_id FROM proj_runs \
                 WHERE space_id = $1 AND quiet = 1 AND standing_work_id = $2 \
                   AND standing_scheduled_at = 100 ORDER BY seq ASC LIMIT 1",
                "proj_runs_standing_quiet",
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
        let projected = ProjectedStore::open(pg.clone()).await.unwrap();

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

        // Adding a scheduled Standing Work writes the new deadline to PostgreSQL.
        let due = Timestamp::from_microseconds(Timestamp::now().as_microseconds() + 3_600_000_000)
            .unwrap();
        let work = Id::new();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "wakeup:standing".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::StandingWorkAdded,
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
    async fn v51_rolling_upgrade_gates_core_entities_dual_write_on_min_reader_version() {
        use std::sync::Arc;

        use neha::record::{Author, EventDraft, EventKind};

        use crate::store::postgres::PostgresStore;
        use crate::store::{AppendRequest, ProjectedStore};

        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();

        // Simulate post-expand, pre-contract rolling upgrade (`neha_schema = 50/50`).
        sqlx::query("UPDATE neha_schema SET version = 50, min_reader_version = 50")
            .execute(&admin)
            .await
            .unwrap();

        let record = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let projected = ProjectedStore::open(record.clone()).await.unwrap();
        let (owner, computer, bot_v50, chat_v50) = (Id::new(), Id::new(), Id::new(), Id::new());
        projected
            .append(AppendRequest::new(
                Id::new(),
                "v51-gate:pre-contract".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/ws"
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot_v50,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat_v50
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat_v50, "owner": owner, "bot": bot_v50}),
                    ),
                ],
            ))
            .await
            .unwrap();

        // While min_reader_version == 50, Batch 1 rows MUST dual-write to BOTH
        // canonical v51 tables and `space_entities`, and stamp `v51_tables_seq`.
        {
            let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
            let canonical_bots: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM bots WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            let legacy_v51: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM space_entities \
                 WHERE space_id = $1 AND kind IN ('bot', 'computer', 'chat')",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            let v51_seq: Option<String> = sqlx::query_scalar(
                "SELECT value FROM meta WHERE space_id = $1 AND key = 'v51_tables_seq'",
            )
            .bind(*space.as_uuid())
            .fetch_optional(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(canonical_bots, 1);
            assert_eq!(
                legacy_v51, 3,
                "pre-contract must dual-write Batch 1 entities to space_entities for N-1 pods"
            );
            assert_eq!(v51_seq.as_deref(), Some("4"));
            tx.commit().await.unwrap();
        }

        // Simulate `--contract`: advance `neha_schema` to 51/51 and drain retired rows.
        sqlx::query("UPDATE neha_schema SET version = 51, min_reader_version = 51")
            .execute(&admin)
            .await
            .unwrap();
        let mut admin_conn = admin.acquire().await.unwrap();
        crate::postgres::schema::drain_retired_v51_space_entities(&mut admin_conn)
            .await
            .unwrap();
        drop(admin_conn);

        // On the next write after contract, the one-way latch flips to 51:
        // new Batch 1 entities write ONLY to canonical v51 tables.
        let (computer_v51, bot_v51, chat_v51) = (Id::new(), Id::new(), Id::new());
        projected
            .append(AppendRequest::new(
                Id::new(),
                "v51-gate:post-contract".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer_v51,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/ws2"
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot_v51,
                            "owner": owner,
                            "name": "Planner",
                            "computer": computer_v51,
                            "chat": chat_v51
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat_v51, "owner": owner, "bot": bot_v51}),
                    ),
                ],
            ))
            .await
            .unwrap();

        {
            let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
            let canonical_bots: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM bots WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            let legacy_v51: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM space_entities \
                 WHERE space_id = $1 \
                   AND kind IN ('bot', 'computer', 'computer_grant', 'chat', 'group', 'board', 'standing_work')",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(canonical_bots, 2);
            assert_eq!(
                legacy_v51, 0,
                "post-contract must not dual-write Batch 1 entities to space_entities"
            );
            tx.commit().await.unwrap();
        }

        drop(projected);
        record.close().await.unwrap();

        // Reopen on contracted 51/51 hydrates both Bots cleanly from `bots`.
        let reopened = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let reopened_projected = ProjectedStore::open(reopened.clone()).await.unwrap();
        {
            let shared = reopened_projected.shared_state();
            let state = shared.read().unwrap();
            assert_eq!(state.bots.len(), 2);
            assert_eq!(state.bots[&bot_v50].name, "Scout");
            assert_eq!(state.bots[&bot_v51].name, "Planner");
        }
        drop(reopened_projected);
        reopened.close().await.unwrap();
        admin.close().await;
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn v52_rolling_upgrade_gates_config_entities_dual_write_on_min_reader_version() {
        use std::sync::Arc;

        use neha::record::{Author, EventDraft, EventKind};

        use crate::store::postgres::PostgresStore;
        use crate::store::{AppendRequest, ProjectedStore};

        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();

        // Simulate post-expand, pre-contract rolling upgrade (`neha_schema = 51/51`).
        sqlx::query("UPDATE neha_schema SET version = 51, min_reader_version = 51")
            .execute(&admin)
            .await
            .unwrap();

        let record = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let projected = ProjectedStore::open(record.clone()).await.unwrap();
        let (owner, skill_pre) = (Id::new(), Id::new());
        projected
            .append(AppendRequest::new(
                Id::new(),
                "v52-gate:pre-contract".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::SkillAdded,
                        Author::User(owner),
                        json!({
                            "skill": skill_pre,
                            "library": "space",
                            "name": "pre-contract-skill",
                            "description": "Pre",
                            "body": "Body"
                        }),
                    ),
                ],
            ))
            .await
            .unwrap();

        // While min_reader_version == 51, Batch 2 entities MUST dual-write to
        // BOTH canonical v52 tables and `space_entities`, and stamp `v52_tables_seq`.
        {
            let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
            let canonical_users: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM space_users WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            let canonical_skills: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM skills WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            let legacy_v52: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM space_entities \
                 WHERE space_id = $1 AND kind IN ('space_settings', 'user', 'skill')",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            let v52_seq: Option<String> = sqlx::query_scalar(
                "SELECT value FROM meta WHERE space_id = $1 AND key = 'v52_tables_seq'",
            )
            .bind(*space.as_uuid())
            .fetch_optional(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(canonical_users, 1);
            assert_eq!(canonical_skills, 1);
            assert_eq!(
                legacy_v52, 3,
                "pre-contract must dual-write Batch 2 entities to space_entities for N-1 pods"
            );
            assert_eq!(v52_seq.as_deref(), Some("2"));
            tx.commit().await.unwrap();
        }

        // Simulate `--contract`: advance `neha_schema` to 52/52 and drain retired rows.
        sqlx::query("UPDATE neha_schema SET version = 52, min_reader_version = 52")
            .execute(&admin)
            .await
            .unwrap();
        let mut admin_conn = admin.acquire().await.unwrap();
        crate::postgres::schema::drain_retired_v52_space_entities(&mut admin_conn)
            .await
            .unwrap();
        drop(admin_conn);

        // On the next write after contract, the one-way latch flips to 52:
        // new Batch 2 entities write ONLY to canonical v52 tables (0 writes to `space_entities`).
        let (member, skill_post) = (Id::new(), Id::new());
        projected
            .append(AppendRequest::new(
                Id::new(),
                "v52-gate:post-contract".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(member),
                        json!({"display_name": "Grace", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::SkillAdded,
                        Author::User(owner),
                        json!({
                            "skill": skill_post,
                            "library": "space",
                            "name": "post-contract-skill",
                            "description": "Post",
                            "body": "Body"
                        }),
                    ),
                ],
            ))
            .await
            .unwrap();

        {
            let mut tx = ScopedPgTx::begin_read(&pool, space).await.unwrap();
            let canonical_users: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM space_users WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            let canonical_skills: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM skills WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            let legacy_all: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM space_entities WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            assert_eq!(canonical_users, 2);
            assert_eq!(canonical_skills, 2);
            assert_eq!(
                legacy_all, 0,
                "post-contract schema 52 must write zero rows to space_entities"
            );
            tx.commit().await.unwrap();
        }

        drop(projected);
        record.close().await.unwrap();

        // Reopen on contracted 52/52 hydrates cleanly from canonical v52 tables.
        let reopened = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let reopened_projected = ProjectedStore::open(reopened.clone()).await.unwrap();
        {
            let shared = reopened_projected.shared_state();
            let state = shared.read().unwrap();
            assert_eq!(state.users.len(), 2);
            assert_eq!(state.users[&owner].display_name, "Ada");
            assert_eq!(state.users[&member].display_name, "Grace");
            assert_eq!(state.skills.len(), 2);
            assert_eq!(state.skills[0].id, skill_pre);
            assert_eq!(state.skills[1].id, skill_post);
        }
        drop(reopened_projected);
        reopened.close().await.unwrap();
        admin.close().await;
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }
}
