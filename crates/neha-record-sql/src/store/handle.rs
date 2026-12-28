//! The concrete Space record handle over SQLite and PostgreSQL backends.
//!
//! [`Store`] wraps an `Arc<dyn RecordBackend>` and implements
//! `Deref<Target = dyn RecordBackend>`, keeping all backend-neutral methods
//! callable directly while exposing the SQL constructors, PostgreSQL lease /
//! cluster accessors, ergonomic signature shims, and test-only projection hook.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::{OnceLock, Weak};

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::seq::Seq;
use neha_record::config::WorkspaceArchivePolicy;
use neha_record::ownership::OwnershipGuard;
use neha_record::projection::ProjectionMetadata;
use neha_record::state::State;
use neha_record::store::archive::WorkspaceArchiveRow;
use neha_record::store::background::{BackgroundProcessRow, BackgroundProcessSummary};
use neha_record::store::rows::{
    BotCostTotals, ComputeUsageRecordRow, RunCostTotals, StoredMemberQuota, StoredQuotaPolicy,
    UsageRecordRow,
};

#[cfg(feature = "postgres")]
use crate::postgres::cluster::ClusterNode;
#[cfg(feature = "postgres")]
use crate::postgres::lease::SpaceLease;

#[cfg(any(test, feature = "test-support", feature = "postgres"))]
use super::ProjectedStore;
#[cfg(feature = "postgres")]
use super::postgres;
use super::{
    AppendPlanner, AppendRequest, AppendResult, CommandRecord, EventPage, InboundClaim,
    MemberQuotaWrite, PlannedAppend, Projection, QuotaPolicyWrite, ReadBackend, ReasoningSummary,
    RecordBackend, Routing, RoutingIds, StoreError, StoreReader, StoredChannelConnection,
    StoredChannelDeliveredCard, StoredChannelMissedNotice, StoredPushSubscription, StoredReasoning,
    StoredRunMetadata, StoredVaultValue, WakeupContext, projected, read, sqlite,
};
use neha_record::state::cold_read;

/// Resolves a caller's database path for [`Store::open`] and
/// [`Store::open_with_space`].
///
/// Implemented for [`Path`] and [`PathBuf`] here; `neha-space` implements it
/// for its `Home` directory type so callers can pass `&home` or `&db_path`.
pub trait StoreDbPath {
    /// Returns the path to the SQLite database file.
    fn store_db_path(&self) -> Cow<'_, Path>;
}

impl StoreDbPath for Path {
    fn store_db_path(&self) -> Cow<'_, Path> {
        Cow::Borrowed(self)
    }
}

impl StoreDbPath for PathBuf {
    fn store_db_path(&self) -> Cow<'_, Path> {
        Cow::Borrowed(self.as_path())
    }
}

impl<T: StoreDbPath + ?Sized> StoreDbPath for &T {
    fn store_db_path(&self) -> Cow<'_, Path> {
        (**self).store_db_path()
    }
}

/// A Space's record handle over a SQLite or PostgreSQL [`RecordBackend`].
#[derive(Clone)]
pub struct Store {
    backend: Arc<dyn RecordBackend>,
    #[cfg(any(test, feature = "test-support"))]
    projected: Arc<OnceLock<Weak<ProjectedStore>>>,
}

impl Deref for Store {
    type Target = dyn RecordBackend;

    fn deref(&self) -> &Self::Target {
        &*self.backend
    }
}

/// Borrows the raw [`Store`] handle behind a live projection.
///
/// Production Spaces and their test fixtures always open a [`ProjectedStore`]
/// over a [`Store`]; tests that seed historical record rows append through this
/// raw handle rather than through the projection.
#[cfg(any(test, feature = "test-support"))]
pub fn raw_store(projected: &ProjectedStore) -> &Store {
    projected
        .backend()
        .as_any()
        .downcast_ref::<Store>()
        .expect("a Space projection wraps a Store")
}

/// PostgreSQL-only handles recovered from the [`ProjectedStore`]'s record.
#[cfg(feature = "postgres")]
pub trait ProjectedStorePostgresExt {
    /// Returns the Pod membership for heartbeat-driven self-fencing.
    fn cluster_node(&self) -> Option<Arc<ClusterNode>>;
    /// Returns the exact PostgreSQL lease shared with the Identity backend.
    fn space_lease(&self) -> Option<SpaceLease>;
}

#[cfg(feature = "postgres")]
impl ProjectedStorePostgresExt for ProjectedStore {
    fn cluster_node(&self) -> Option<Arc<ClusterNode>> {
        self.record()
            .as_any()
            .downcast_ref::<Store>()
            .and_then(Store::cluster_node)
    }

    fn space_lease(&self) -> Option<SpaceLease> {
        self.record()
            .as_any()
            .downcast_ref::<Store>()
            .and_then(Store::space_lease)
    }
}

impl Store {
    /// Opens the record at `path`, creating or migrating it as needed.
    pub async fn open(path: impl StoreDbPath) -> Result<Self, StoreError> {
        let db_path = path.store_db_path();
        Ok(Self::from_backend(Arc::new(
            sqlite::SqliteStore::open(db_path.as_ref()).await?,
        )))
    }

    /// Opens the record, using a known hosted Space identity on first open.
    pub async fn open_with_space(
        path: impl StoreDbPath,
        space_id: Option<&str>,
    ) -> Result<Self, StoreError> {
        let db_path = path.store_db_path();
        Ok(Self::from_backend(Arc::new(
            sqlite::SqliteStore::open_with_space(db_path.as_ref(), space_id).await?,
        )))
    }

    /// Opens the SQLite record with explicit durability and template options.
    pub async fn open_with_options(
        path: impl StoreDbPath,
        space_id: Option<&str>,
        options: sqlite::SqliteOpenOptions,
    ) -> Result<Self, StoreError> {
        let db_path = path.store_db_path();
        Ok(Self::from_backend(Arc::new(
            sqlite::SqliteStore::open_with_options(db_path.as_ref(), space_id, options).await?,
        )))
    }

    /// Opens a disposable test SQLite record with fast synchronous mode.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn open_fast_for_test(path: impl StoreDbPath) -> Result<Self, StoreError> {
        Self::open_with_options(path, None, sqlite::SqliteOpenOptions::fast_for_test()).await
    }

    /// Overrides the per-statement keyset row bound for this store instance
    /// and its readers in tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_read_batch_rows_for_test(&self, rows: usize) {
        if let Some(sqlite) = self.backend.as_any().downcast_ref::<sqlite::SqliteStore>() {
            sqlite.set_read_batch_rows_for_test(rows);
        }
        #[cfg(feature = "postgres")]
        if let Some(pg) = self
            .backend
            .as_any()
            .downcast_ref::<postgres::PostgresStore>()
        {
            pg.set_read_batch_rows_for_test(rows);
        }
    }

    /// Opens a Space in the process-wide PostgreSQL pool.
    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    pub async fn open_postgres(pool: sqlx::PgPool, space_id: Id) -> Result<Self, StoreError> {
        Ok(Self::from_backend(Arc::new(
            postgres::PostgresStore::open(pool, space_id).await?,
        )))
    }

    /// Opens a Space under an existing Pod membership row.
    #[cfg(feature = "postgres")]
    pub async fn open_postgres_with_node(
        pool: sqlx::PgPool,
        control_pool: sqlx::PgPool,
        space_id: Id,
        node: Option<Arc<ClusterNode>>,
    ) -> Result<Self, StoreError> {
        Ok(Self::from_backend(Arc::new(
            postgres::PostgresStore::open_postgres_with_control(pool, control_pool, space_id, node)
                .await?,
        )))
    }

    /// Wraps an already opened backend.
    pub fn from_backend(backend: Arc<dyn RecordBackend>) -> Self {
        Self {
            backend,
            #[cfg(any(test, feature = "test-support"))]
            projected: Arc::new(OnceLock::new()),
        }
    }

    /// Returns the backend handle behind this record.
    #[must_use]
    pub fn backend(&self) -> Arc<dyn RecordBackend> {
        Arc::clone(&self.backend)
    }

    /// Returns the Pod membership for heartbeat-driven self-fencing.
    #[cfg(feature = "postgres")]
    pub fn cluster_node(&self) -> Option<Arc<ClusterNode>> {
        self.backend
            .as_any()
            .downcast_ref::<postgres::PostgresStore>()
            .map(postgres::PostgresStore::cluster_node)
    }

    /// Returns the exact PostgreSQL lease shared with this Space's Identity backend.
    #[cfg(feature = "postgres")]
    pub fn space_lease(&self) -> Option<SpaceLease> {
        self.backend
            .as_any()
            .downcast_ref::<postgres::PostgresStore>()
            .map(postgres::PostgresStore::space_lease)
    }

    /// Appends the events of one command, or returns the ones it wrote before.
    pub async fn append(&self, request: AppendRequest) -> Result<AppendResult, StoreError> {
        let appended = self.backend.append(request).await?;
        #[cfg(any(test, feature = "test-support"))]
        if !appended.existing
            && let Some(projected) = self.projected_for_test()
        {
            projected.advance_raw_append_for_test(&appended.events);
        }
        Ok(appended)
    }

    /// Attaches the live projection for test-support callers that hold a Record.
    #[cfg(any(test, feature = "test-support"))]
    pub fn attach_projected_for_test(&self, projected: &Arc<ProjectedStore>) {
        let _ = self.projected.set(Arc::downgrade(projected));
    }

    /// Returns the live projection for test-support callers that hold a Record.
    #[cfg(any(test, feature = "test-support"))]
    pub fn projected_for_test(&self) -> Option<Arc<ProjectedStore>> {
        self.projected.get().and_then(Weak::upgrade)
    }

    /// Replays the whole record into a projection.
    pub async fn replay(&self, projection: &mut impl Projection) -> Result<Seq, StoreError> {
        self.backend.replay(projection).await
    }

    /// Records a command's result without appending events.
    pub async fn record_command_result(
        &self,
        command: Id,
        fingerprint: impl Into<String>,
        result: serde_json::Value,
    ) -> Result<(), StoreError> {
        self.backend
            .record_command_result(command, fingerprint.into(), result)
            .await
    }

    /// Pins or unpins one File or Page in a User's Library scope.
    ///
    /// Returns `false` only when a new pin would exceed the per-scope limit.
    pub async fn set_library_pin(
        &self,
        user: Id,
        scope: Id,
        item_kind: neha::surface::LibraryPinKind,
        item_id: Id,
        pinned: bool,
        pinned_at: neha::time::Timestamp,
    ) -> Result<bool, StoreError> {
        self.backend
            .set_library_pin(user, scope, item_kind, item_id, pinned, pinned_at)
            .await
    }

    /// Records a User's Attention Digest watermark without appending events.
    ///
    /// The watermark never moves backwards. Returns the watermark now held.
    pub async fn set_digest_watermark(
        &self,
        user: Id,
        seq: Seq,
        at: neha::time::Timestamp,
    ) -> Result<crate::store::DigestWatermark, StoreError> {
        self.backend.set_digest_watermark(user, seq, at).await
    }

    /// Initializes a User's cold-start read baseline if none exists yet.
    pub async fn ensure_read_baseline(
        &self,
        user: Id,
        baseline_seq: Seq,
        at: neha::time::Timestamp,
    ) -> Result<Seq, StoreError> {
        self.backend
            .ensure_read_baseline(user, baseline_seq, at)
            .await
    }

    /// Advances a User's read watermark for one Conversation or Thread.
    pub async fn set_read_watermark(
        &self,
        user: Id,
        conversation: Id,
        thread: Option<Id>,
        seq: Seq,
        at: neha::time::Timestamp,
    ) -> Result<neha_record::store::ReadWatermark, StoreError> {
        self.backend
            .set_read_watermark(user, conversation, thread, seq, at)
            .await
    }

    /// Sets or clears a User's manual-unread marker on one Conversation or Thread.
    pub async fn set_manual_unread(
        &self,
        user: Id,
        conversation: Id,
        thread: Option<Id>,
        manual_unread: bool,
        at: neha::time::Timestamp,
    ) -> Result<neha_record::store::ReadWatermark, StoreError> {
        self.backend
            .set_manual_unread(user, conversation, thread, manual_unread, at)
            .await
    }

    /// Atomically advances a batch of Thread read watermarks inside one
    /// Conversation.
    pub async fn set_read_watermarks_batch(
        &self,
        user: Id,
        conversation: Id,
        threads: Vec<(Id, Seq)>,
        at: neha::time::Timestamp,
    ) -> Result<Vec<neha_record::store::ReadWatermark>, StoreError> {
        self.backend
            .set_read_watermarks_batch(user, conversation, threads, at)
            .await
    }

    /// Claims a command identifier before an idempotent effect runs.
    pub async fn claim_command(
        &self,
        command: Id,
        fingerprint: impl Into<String>,
    ) -> Result<Option<CommandRecord>, StoreError> {
        self.backend
            .claim_command(command, fingerprint.into())
            .await
    }

    /// Reads the named Runs needed to fill Message summaries.
    pub async fn runs_by_ids(&self, runs: &[Id]) -> Result<read::RunSnapshotBatch, StoreError> {
        self.reader().runs_by_ids(runs).await
    }

    /// Returns the KEK-sealed master key, when this Space already has one.
    pub async fn master_key(&self) -> Result<Option<Vec<u8>>, StoreError> {
        self.backend.master_key(self.space_scope()).await
    }

    /// Sets the number of silent days before an eligible Workspace is
    /// archived. Zero disables archiving.
    pub fn set_workspace_archive_idle_days(&self, idle_days: u32) {
        let mut policy = self.backend.workspace_archive_policy();
        policy.idle_days = idle_days;
        self.backend.set_workspace_archive_policy(policy);
    }

    /// Enables or disables archiving. An `NEHA_WORKER_ALWAYS_ON=1` deployment
    /// disables it so no archive deadline is ever scheduled or acted on.
    pub fn set_workspace_archive_enabled(&self, enabled: bool) {
        let mut policy = self.backend.workspace_archive_policy();
        policy.enabled = enabled;
        self.backend.set_workspace_archive_policy(policy);
    }

    /// Atomically starts archiving one active Workspace and returns the new
    /// archive generation, or `None` when no active row exists.
    pub async fn begin_workspace_archive(
        &self,
        computer: Id,
        now: i64,
        object_key: &str,
    ) -> Result<Option<i64>, StoreError> {
        self.backend
            .begin_workspace_archive(computer, now, object_key.to_owned())
            .await
    }

    /// Removes one Computer's archive row.
    pub async fn delete_computer_workspace_archive(&self, computer: Id) -> Result<(), StoreError> {
        self.backend
            .delete_computer_workspace_archive(computer)
            .await?;
        Ok(())
    }

    /// Advances `meta.floor_seq` (when eligible) and prunes historical `events`
    /// rows in bounded 5,000-row transactions.
    pub async fn prune_events(
        &self,
        retention_days: u32,
        min_keep_events: i64,
        now: neha::time::Timestamp,
    ) -> Result<neha_record::store::PruneEventsReport, StoreError> {
        self.backend
            .prune_events(retention_days, min_keep_events, now)
            .await
    }

    /// Prunes settled `commands` idempotency receipts older than `ttl_days` in
    /// bounded 5,000-row transactions.
    pub async fn prune_expired_commands(
        &self,
        ttl_days: u32,
        now: neha::time::Timestamp,
    ) -> Result<u64, StoreError> {
        self.backend.prune_expired_commands(ttl_days, now).await
    }

    /// Makes the next append whose fingerprint starts with `prefix` fail,
    /// once, before the record transaction starts.
    #[cfg(any(test, feature = "test-support"))]
    pub fn refuse_next_append_matching_for_test(&self, prefix: impl Into<String>) {
        self.backend
            .refuse_next_append_matching_for_test(prefix.into());
    }

    /// Makes the next append whose fingerprint starts with `prefix` fail just
    /// before commit, once.
    #[cfg(any(test, feature = "test-support"))]
    pub fn refuse_next_append_before_commit_for_test(&self, prefix: impl Into<String>) {
        self.backend
            .refuse_next_append_before_commit_for_test(prefix.into());
    }

    /// Stops the writer and closes the record.
    pub async fn close(self) -> Result<(), StoreError> {
        self.backend.close().await
    }

    /// Persists one immutable usage billing row idempotently.
    pub async fn record_usage(&self, row: &UsageRecordRow) -> Result<(), StoreError> {
        self.backend.record_usage(row.clone()).await
    }

    /// Sums one Member's Space-shared spend in `month_key`.
    pub async fn member_month_space_spend(
        &self,
        user: Id,
        month_key: &str,
        include_compute: bool,
    ) -> Result<u64, StoreError> {
        self.backend
            .member_month_space_spend(user, month_key.to_owned(), include_compute)
            .await
    }

    /// Sums every Member's Space-shared spend in `month_key`.
    pub async fn all_members_month_space_spend(
        &self,
        month_key: &str,
        include_compute: bool,
    ) -> Result<HashMap<Id, u64>, StoreError> {
        self.backend
            .all_members_month_space_spend(month_key.to_owned(), include_compute)
            .await
    }

    /// Aggregates Hosted Compute cost, seconds, and distinct sessions per
    /// Member directly in SQL.
    pub async fn compute_totals_by_member(
        &self,
        since: Option<i64>,
    ) -> Result<HashMap<Id, neha_record::billing::MemberComputeTotals>, StoreError> {
        self.backend.compute_totals_by_member(since).await
    }

    /// Sums recorded ledger cost and scope for each requested Run id.
    pub async fn run_costs(&self, runs: &[Id]) -> Result<HashMap<Id, RunCostTotals>, StoreError> {
        if runs.is_empty() {
            return Ok(HashMap::new());
        }
        self.backend.run_costs(runs.to_vec()).await
    }

    /// Aggregates caller-scoped ledger costs per Bot directly in SQL.
    pub async fn bot_usage_costs(
        &self,
        acting_user: Id,
        bot: Option<Id>,
        now_micros: i64,
    ) -> Result<HashMap<Id, BotCostTotals>, StoreError> {
        self.backend
            .bot_usage_costs(acting_user, bot, now_micros)
            .await
    }

    /// Saves the Space's monthly Member quota policy and optional Deployment default.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn set_quota_policy(&self, policy: &StoredQuotaPolicy) -> Result<(), StoreError> {
        self.backend.set_quota_policy(policy.clone()).await
    }

    /// Applies one targeted `space_quota_policy` update and records its command
    /// result in one atomic transaction.
    pub async fn set_quota_policy_with_command(
        &self,
        write: QuotaPolicyWrite,
        command: Id,
        fingerprint: impl Into<String>,
        result: serde_json::Value,
    ) -> Result<Option<CommandRecord>, StoreError> {
        self.backend
            .set_quota_policy_with_command(write, command, fingerprint.into(), result)
            .await
    }

    /// Upserts one Member's monthly quota override.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn set_member_quota(&self, quota: &StoredMemberQuota) -> Result<(), StoreError> {
        self.backend.set_member_quota(quota.clone()).await
    }

    /// Applies one per-Member quota mutation and records its command result in
    /// one atomic transaction.
    pub async fn set_member_quota_with_command(
        &self,
        write: MemberQuotaWrite,
        command: Id,
        fingerprint: impl Into<String>,
        result: serde_json::Value,
    ) -> Result<Option<CommandRecord>, StoreError> {
        self.backend
            .set_member_quota_with_command(write, command, fingerprint.into(), result)
            .await
    }
}

impl ReadBackend for Store {
    fn events_from(
        &self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'_, Result<EventPage, StoreError>> {
        self.backend.events_from(cursor, limit)
    }
    fn total_file_bytes(&self) -> BoxFuture<'_, Result<u64, StoreError>> {
        self.backend.total_file_bytes()
    }
    fn routing_for<'a>(
        &'a self,
        ids: &'a RoutingIds,
    ) -> BoxFuture<'a, Result<Routing, StoreError>> {
        self.backend.routing_for(ids)
    }
    fn automation_prompt_source(
        &self,
        work: Id,
    ) -> BoxFuture<'_, Result<Option<(String, Id)>, StoreError>> {
        self.backend.automation_prompt_source(work)
    }
    fn task_created_origin(
        &self,
        task: Id,
    ) -> BoxFuture<'_, Result<Option<neha_record::store::TaskCreatedOrigin>, StoreError>> {
        self.backend.task_created_origin(task)
    }
    fn last_run_locale(
        &self,
        chat: Id,
        acting: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        self.backend.last_run_locale(chat, acting)
    }
    fn projection_read(
        &self,
        request: read::ReadRequest,
    ) -> BoxFuture<'_, Result<read::ReadResponse, StoreError>> {
        self.backend.projection_read(request)
    }
    fn read_cold(
        &self,
        request: cold_read::ColdReadRequest,
    ) -> BoxFuture<'_, Result<cold_read::ColdReadBatch, cold_read::ColdReadError>> {
        self.backend.read_cold(request)
    }
}

impl RecordBackend for Store {
    fn reader(&self) -> StoreReader {
        self.backend.reader()
    }
    fn space_scope(&self) -> &str {
        self.backend.space_scope()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn ownership_guard(&self) -> Option<Arc<dyn OwnershipGuard>> {
        self.backend.ownership_guard()
    }
    fn database_file(&self) -> Option<&Path> {
        self.backend.database_file()
    }
    fn build_schema_version(&self) -> i64 {
        crate::schema::build_schema_version()
    }
    fn message_source_channel_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.message_source_channel_writable()
    }
    fn unified_group_task_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.unified_group_task_writable()
    }
    fn local_grant_consent_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.local_grant_consent_writable()
    }
    fn run_identity(
        &self,
        run: Id,
    ) -> BoxFuture<'_, Result<Option<read::RunIdentity>, StoreError>> {
        self.backend.run_identity(run)
    }
    fn run_snapshot(
        &self,
        run: Id,
    ) -> BoxFuture<'_, Result<Option<read::RunSnapshot>, StoreError>> {
        self.backend.run_snapshot(run)
    }
    fn run_page(
        &self,
        query: read::RunListQuery,
    ) -> BoxFuture<'_, Result<read::RunSnapshotBatch, StoreError>> {
        self.backend.run_page(query)
    }
    fn run_children(
        &self,
        parent: Id,
        acting: Id,
        chat: Id,
        limit: usize,
    ) -> BoxFuture<'_, Result<read::RunSnapshotBatch, StoreError>> {
        self.backend.run_children(parent, acting, chat, limit)
    }
    fn runs_by_ids(
        &self,
        runs: Vec<Id>,
    ) -> BoxFuture<'_, Result<read::RunSnapshotBatch, StoreError>> {
        self.backend.runs_by_ids(runs)
    }
    fn subagent_runs(
        &self,
        query: read::SubagentQuery,
    ) -> BoxFuture<'_, Result<read::SubagentBatch, StoreError>> {
        self.backend.subagent_runs(query)
    }
    fn attach_projected_for_test(&self, _projected: &Arc<projected::ProjectedStore>) {
        #[cfg(any(test, feature = "test-support"))]
        {
            let _ = self.projected.set(Arc::downgrade(_projected));
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            let _ = _projected;
        }
    }
    fn put_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.put_secret(name, ciphertext)
    }
    fn replace_secret<'a>(
        &'a self,
        name: &'a str,
        expected: &'a [u8],
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        self.backend.replace_secret(name, expected, ciphertext)
    }
    fn secret<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        self.backend.secret(name)
    }
    fn secrets_for<'a>(
        &'a self,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<HashMap<String, Vec<u8>>, StoreError>> {
        self.backend.secrets_for(names)
    }
    fn master_key<'a>(
        &'a self,
        space_scope: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        self.backend.master_key(space_scope)
    }
    fn get_or_create_master_key(
        &self,
        space_scope: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        self.backend
            .get_or_create_master_key(space_scope, ciphertext)
    }
    fn has_encrypted_rows(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.has_encrypted_rows()
    }
    fn get_or_create_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        self.backend.get_or_create_secret(name, ciphertext)
    }
    fn delete_secret(&self, name: String) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.delete_secret(name)
    }
    fn delete_secrets(&self, prefix: String) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.delete_secrets(prefix)
    }
    fn channel_connections(
        &self,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelConnection>, StoreError>> {
        self.backend.channel_connections()
    }
    fn channel_connection(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<StoredChannelConnection>, StoreError>> {
        self.backend.channel_connection(id)
    }
    fn save_channel_connection(
        &self,
        connection: StoredChannelConnection,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.save_channel_connection(connection)
    }
    fn delete_channel_connection(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.delete_channel_connection(id)
    }
    fn claim_channel_connection<'a>(
        &'a self,
        id: Id,
        generation: i64,
        pod_id: &'a str,
        lease_us: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        self.backend
            .claim_channel_connection(id, generation, pod_id, lease_us)
    }
    fn release_channel_poll<'a>(
        &'a self,
        id: Id,
        pod_id: &'a str,
        generation: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        self.backend.release_channel_poll(id, pod_id, generation)
    }
    fn update_channel_cursor(
        &self,
        id: Id,
        generation: i64,
        pod_id: String,
        cursor: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend
            .update_channel_cursor(id, generation, pod_id, cursor)
    }
    fn resume_channel_inbound(
        &self,
        id: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.resume_channel_inbound(id, generation, now)
    }
    fn update_channel_status(
        &self,
        id: Id,
        generation: i64,
        status: String,
        last_error: Option<String>,
        paused_until: Option<i64>,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend
            .update_channel_status(id, generation, status, last_error, paused_until)
    }
    fn update_channel_settings(
        &self,
        id: Id,
        target: Option<Option<Id>>,
        sync_mode: Option<String>,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.update_channel_settings(id, target, sync_mode)
    }
    fn record_channel_inbound(
        &self,
        id: Id,
        context_token: String,
        last_inbound_at: i64,
        updated_at: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend
            .record_channel_inbound(id, context_token, last_inbound_at, updated_at)
    }
    fn channel_inbound_seen(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.channel_inbound_seen(connection, message_id)
    }
    fn save_channel_connection_with_secret(
        &self,
        row: StoredChannelConnection,
        secret_name: String,
        sealed: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend
            .save_channel_connection_with_secret(row, secret_name, sealed)
    }
    fn delete_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend
            .delete_channel_connection_with_secret(id, secret_name)
    }
    fn channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        self.backend.channel_approval_tag(connection, approval)
    }
    fn record_channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
        tag: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend
            .record_channel_approval_tag(connection, approval, tag, created_at)
    }
    fn channel_approval_for_tag(
        &self,
        connection: Id,
        tag: String,
    ) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        self.backend.channel_approval_for_tag(connection, tag)
    }
    fn begin_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<InboundClaim, StoreError>> {
        self.backend
            .begin_channel_inbound(connection, message_id, created_at)
    }
    fn mark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        action: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend
            .mark_channel_inbound(connection, message_id, action, created_at)
    }
    fn unmark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.unmark_channel_inbound(connection, message_id)
    }
    fn delete_channel_inbound(&self, connection: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.delete_channel_inbound(connection)
    }
    fn channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        self.backend.channel_run_origin(run)
    }
    fn record_channel_run_origin(
        &self,
        run: Id,
        connection: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.record_channel_run_origin(run, connection)
    }
    fn delete_channel_run_origins(&self, connection: Id) -> BoxFuture<'_, Result<u64, StoreError>> {
        self.backend.delete_channel_run_origins(connection)
    }
    fn delete_channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.delete_channel_run_origin(run)
    }
    fn delete_channel_connections_for_user(
        &self,
        user: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, StoreError>> {
        self.backend.delete_channel_connections_for_user(user)
    }
    fn save_channel_delivered_cards(
        &self,
        cards: Vec<StoredChannelDeliveredCard>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.save_channel_delivered_cards(cards)
    }
    fn channel_delivered_cards_for_connection(
        &self,
        connection: Id,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelDeliveredCard>, StoreError>> {
        self.backend
            .channel_delivered_cards_for_connection(connection)
    }
    fn channel_delivered_cards_for_card(
        &self,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelDeliveredCard>, StoreError>> {
        self.backend
            .channel_delivered_cards_for_card(card_kind, card_id)
    }
    fn delete_channel_delivered_card(
        &self,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend
            .delete_channel_delivered_card(card_kind, card_id)
    }
    fn delete_channel_delivered_card_for_connection(
        &self,
        connection: Id,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend
            .delete_channel_delivered_card_for_connection(connection, card_kind, card_id)
    }
    fn append_channel_missed_notice(
        &self,
        notice: StoredChannelMissedNotice,
        max_per_connection: usize,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend
            .append_channel_missed_notice(notice, max_per_connection)
    }
    fn take_channel_missed_notices(
        &self,
        connection: Id,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelMissedNotice>, StoreError>> {
        self.backend.take_channel_missed_notices(connection)
    }
    fn user_locale(&self, user: Id) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        self.backend.user_locale(user)
    }
    fn set_user_locale(
        &self,
        user: Id,
        locale: String,
        updated_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.set_user_locale(user, locale, updated_at)
    }
    fn delete_user_locale(&self, user: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.delete_user_locale(user)
    }
    fn insert_background_process(
        &self,
        row: BackgroundProcessRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.insert_background_process(row)
    }
    fn background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<Option<BackgroundProcessRow>, StoreError>> {
        self.backend.background_process(computer, session)
    }
    fn background_processes_for_owner(
        &self,
        bot: Id,
        owner_key: String,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        self.backend.background_processes_for_owner(bot, owner_key)
    }
    fn background_processes_for_bot(
        &self,
        bot: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        self.backend.background_processes_for_bot(bot)
    }
    fn background_processes_for_computer(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        self.backend.background_processes_for_computer(computer)
    }
    fn background_processes_for_chat(
        &self,
        chat: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        self.backend.background_processes_for_chat(chat)
    }
    fn background_processes_for_acting_user(
        &self,
        acting_user: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        self.backend
            .background_processes_for_acting_user(acting_user)
    }
    fn background_processes_all(
        &self,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        self.backend.background_processes_all()
    }
    fn background_processes_all_summaries(
        &self,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessSummary>, StoreError>> {
        self.backend.background_processes_all_summaries()
    }
    #[allow(clippy::too_many_arguments)]
    fn background_processes_for_conversation(
        &self,
        computer: Id,
        acting_user_id: Id,
        chat_id: Id,
        bot_id: Id,
        thread_id: Option<Id>,
        agent_tool: String,
        agent_session_id: String,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        self.backend.background_processes_for_conversation(
            computer,
            acting_user_id,
            chat_id,
            bot_id,
            thread_id,
            agent_tool,
            agent_session_id,
            limit,
        )
    }
    fn set_background_conversation(
        &self,
        computer: Id,
        session: String,
        agent_session_id: Option<String>,
        snapshot: Option<String>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend
            .set_background_conversation(computer, session, agent_session_id, snapshot)
    }
    fn mark_background_process_exited(
        &self,
        computer: Id,
        session: String,
        exit_code: Option<i32>,
        exited_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend
            .mark_background_process_exited(computer, session, exit_code, exited_at)
    }
    fn mark_background_process_externally_tainted(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend
            .mark_background_process_externally_tainted(computer, session)
    }
    fn update_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: Option<u64>,
        watch_idle_secs: Option<u32>,
        watch_max_secs: Option<u32>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.update_background_process_watch(
            computer,
            session,
            watch_id,
            watch_idle_secs,
            watch_max_secs,
        )
    }
    fn bump_background_process_auto_wakes(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<u32, StoreError>> {
        self.backend
            .bump_background_process_auto_wakes(computer, session)
    }
    fn clear_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: u64,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        self.backend
            .clear_background_process_watch(computer, session, watch_id)
    }
    fn reset_background_process_auto_wakes(
        &self,
        owner_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        self.backend.reset_background_process_auto_wakes(owner_key)
    }
    fn delete_background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.delete_background_process(computer, session)
    }
    fn set_workspace_archive_policy(&self, policy: WorkspaceArchivePolicy) {
        self.backend.set_workspace_archive_policy(policy)
    }
    fn workspace_archive_policy(&self) -> WorkspaceArchivePolicy {
        self.backend.workspace_archive_policy()
    }
    fn upsert_workspace_archive(
        &self,
        row: WorkspaceArchiveRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.upsert_workspace_archive(row)
    }
    fn computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Option<WorkspaceArchiveRow>, StoreError>> {
        self.backend.computer_workspace_archive(computer)
    }
    fn computer_workspace_archives(
        &self,
    ) -> BoxFuture<'_, Result<Vec<WorkspaceArchiveRow>, StoreError>> {
        self.backend.computer_workspace_archives()
    }
    fn record_workspace_awake(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.record_workspace_awake(computer, now)
    }
    fn record_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.record_computer_unassigned(computer, now)
    }
    fn clear_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.clear_computer_unassigned(computer, now)
    }
    fn record_workspace_activity(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.record_workspace_activity(computer, now)
    }
    fn begin_workspace_archive(
        &self,
        computer: Id,
        now: i64,
        object_key: String,
    ) -> BoxFuture<'_, Result<Option<i64>, StoreError>> {
        self.backend
            .begin_workspace_archive(computer, now, object_key)
    }
    fn defer_workspace_archive(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.defer_workspace_archive(computer, now)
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
        self.backend
            .complete_workspace_archive(computer, generation, object_key, sha256, bytes, now)
    }
    fn fail_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend
            .fail_workspace_archive(computer, generation, now)
    }
    fn begin_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.begin_workspace_restore(computer, now)
    }
    fn complete_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.complete_workspace_restore(computer, now)
    }
    fn fail_workspace_restore(
        &self,
        computer: Id,
        bump_generation: bool,
        now: i64,
    ) -> BoxFuture<'_, Result<Option<WorkspaceArchiveRow>, StoreError>> {
        self.backend
            .fail_workspace_restore(computer, bump_generation, now)
    }
    fn delete_computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.delete_computer_workspace_archive(computer)
    }
    fn settle_archived_reset(
        &self,
        computer: Id,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend
            .settle_archived_reset(computer, command, result)
    }
    fn earliest_archive_due_at(
        &self,
    ) -> BoxFuture<'_, Result<Option<neha::time::Timestamp>, StoreError>> {
        self.backend.earliest_archive_due_at()
    }
    fn push_subscriptions(&self) -> BoxFuture<'_, Result<Vec<StoredPushSubscription>, StoreError>> {
        self.backend.push_subscriptions()
    }
    fn save_push_subscriptions(
        &self,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.save_push_subscriptions(subscriptions)
    }
    fn fail_next_push_subscription_save_for_test(&self) {
        self.backend.fail_next_push_subscription_save_for_test()
    }
    fn refuse_next_append_matching_for_test(&self, prefix: String) {
        self.backend.refuse_next_append_matching_for_test(prefix)
    }
    fn append(&self, request: AppendRequest) -> BoxFuture<'_, Result<AppendResult, StoreError>> {
        Box::pin(async move { Store::append(self, request).await })
    }
    fn append_planned(
        &self,
        request: AppendRequest,
        planner: AppendPlanner,
    ) -> BoxFuture<'_, Result<PlannedAppend, StoreError>> {
        self.backend.append_planned(request, planner)
    }
    fn last_seq(&self) -> BoxFuture<'_, Result<Seq, StoreError>> {
        self.backend.last_seq()
    }
    fn projection_metadata(&self) -> BoxFuture<'_, Result<ProjectionMetadata, StoreError>> {
        self.backend.projection_metadata()
    }
    fn runtime_projection_rebuild_supported(&self) -> bool {
        self.backend.runtime_projection_rebuild_supported()
    }
    fn rebuild_projections(&self) -> BoxFuture<'_, Result<(State, Seq), StoreError>> {
        self.backend.rebuild_projections()
    }
    fn catch_up_projections(
        &self,
        state: State,
        from_seq: Seq,
    ) -> BoxFuture<'_, Result<(State, Seq), StoreError>> {
        self.backend.catch_up_projections(state, from_seq)
    }
    fn prune_events(
        &self,
        retention_days: u32,
        min_keep_events: i64,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<neha_record::store::PruneEventsReport, StoreError>> {
        self.backend
            .prune_events(retention_days, min_keep_events, now)
    }
    fn prune_expired_commands(
        &self,
        ttl_days: u32,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        self.backend.prune_expired_commands(ttl_days, now)
    }
    fn replay<'a>(
        &'a self,
        projection: &'a mut dyn Projection,
    ) -> BoxFuture<'a, Result<Seq, StoreError>> {
        self.backend.replay(projection)
    }
    fn command(&self, command: Id) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        self.backend.command(command)
    }
    fn vault_values_for<'a>(
        &'a self,
        entries: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredVaultValue>, StoreError>> {
        self.backend.vault_values_for(entries)
    }
    fn record_command_result(
        &self,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend
            .record_command_result(command, fingerprint, result)
    }
    fn set_library_pin(
        &self,
        user: Id,
        scope: Id,
        item_kind: neha::surface::LibraryPinKind,
        item_id: Id,
        pinned: bool,
        pinned_at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend
            .set_library_pin(user, scope, item_kind, item_id, pinned, pinned_at)
    }
    fn set_digest_watermark(
        &self,
        user: Id,
        seq: Seq,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<crate::store::DigestWatermark, StoreError>> {
        self.backend.set_digest_watermark(user, seq, at)
    }
    fn ensure_read_baseline(
        &self,
        user: Id,
        baseline_seq: Seq,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Seq, StoreError>> {
        self.backend.ensure_read_baseline(user, baseline_seq, at)
    }
    fn set_read_watermark(
        &self,
        user: Id,
        conversation: Id,
        thread: Option<Id>,
        seq: Seq,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<neha_record::store::ReadWatermark, StoreError>> {
        self.backend
            .set_read_watermark(user, conversation, thread, seq, at)
    }
    fn set_manual_unread(
        &self,
        user: Id,
        conversation: Id,
        thread: Option<Id>,
        manual_unread: bool,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<neha_record::store::ReadWatermark, StoreError>> {
        self.backend
            .set_manual_unread(user, conversation, thread, manual_unread, at)
    }
    fn set_read_watermarks_batch(
        &self,
        user: Id,
        conversation: Id,
        threads: Vec<(Id, Seq)>,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<neha_record::store::ReadWatermark>, StoreError>> {
        self.backend
            .set_read_watermarks_batch(user, conversation, threads, at)
    }
    fn upsert_p2p_peer(
        &self,
        peer: crate::store::P2pPeer,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.upsert_p2p_peer(peer)
    }
    fn p2p_peers(&self) -> BoxFuture<'_, Result<Vec<crate::store::P2pPeer>, StoreError>> {
        self.backend.p2p_peers()
    }
    fn active_p2p_peers(&self) -> BoxFuture<'_, Result<Vec<crate::store::P2pPeer>, StoreError>> {
        self.backend.active_p2p_peers()
    }
    fn revoke_p2p_peers_for_session(
        &self,
        session: Id,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<String>, StoreError>> {
        self.backend.revoke_p2p_peers_for_session(session, now)
    }
    fn revoke_p2p_peers_for_computer(
        &self,
        computer: Id,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<String>, StoreError>> {
        self.backend.revoke_p2p_peers_for_computer(computer, now)
    }
    fn revoke_p2p_peers_for_owner(
        &self,
        owner: Id,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<String>, StoreError>> {
        self.backend.revoke_p2p_peers_for_owner(owner, now)
    }
    fn continuation(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<neha::Continuation>, StoreError>> {
        self.backend.continuation(run, step)
    }
    fn reasoning(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<StoredReasoning>, StoreError>> {
        self.backend.reasoning(run, step)
    }
    fn reasoning_summaries<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, ReasoningSummary>, StoreError>> {
        self.backend.reasoning_summaries(run, steps)
    }
    fn reasoning_texts<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, String>, StoreError>> {
        self.backend.reasoning_texts(run, steps)
    }
    fn run_metadata<'a>(
        &'a self,
        runs: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredRunMetadata>, StoreError>> {
        self.backend.run_metadata(runs)
    }
    fn record_usage(&self, row: UsageRecordRow) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.record_usage(row)
    }
    fn usage_records(
        &self,
        acting_user: Option<Id>,
        since_micros: Option<i64>,
        exclude_personal: bool,
    ) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>> {
        self.backend
            .usage_records(acting_user, since_micros, exclude_personal)
    }
    fn usage_summary_aggregates(
        &self,
        query: neha_record::billing::UsageSummaryQuery,
    ) -> BoxFuture<'_, Result<neha_record::billing::UsageSummaryAggregates, StoreError>> {
        self.backend.usage_summary_aggregates(query)
    }
    fn member_month_space_spend(
        &self,
        user: Id,
        month_key: String,
        include_compute: bool,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        self.backend
            .member_month_space_spend(user, month_key, include_compute)
    }
    fn all_members_month_space_spend(
        &self,
        month_key: String,
        include_compute: bool,
    ) -> BoxFuture<'_, Result<HashMap<Id, u64>, StoreError>> {
        self.backend
            .all_members_month_space_spend(month_key, include_compute)
    }
    fn compute_totals_by_member(
        &self,
        since: Option<i64>,
    ) -> BoxFuture<'_, Result<HashMap<Id, neha_record::billing::MemberComputeTotals>, StoreError>>
    {
        self.backend.compute_totals_by_member(since)
    }
    fn run_costs(
        &self,
        runs: Vec<Id>,
    ) -> BoxFuture<'_, Result<HashMap<Id, RunCostTotals>, StoreError>> {
        self.backend.run_costs(runs)
    }
    fn bot_usage_costs(
        &self,
        acting_user: Id,
        bot: Option<Id>,
        now_micros: i64,
    ) -> BoxFuture<'_, Result<HashMap<Id, BotCostTotals>, StoreError>> {
        self.backend.bot_usage_costs(acting_user, bot, now_micros)
    }
    fn quota_policy(&self) -> BoxFuture<'_, Result<StoredQuotaPolicy, StoreError>> {
        self.backend.quota_policy()
    }
    fn set_quota_policy(&self, policy: StoredQuotaPolicy) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.set_quota_policy(policy)
    }
    fn set_quota_policy_with_command(
        &self,
        write: QuotaPolicyWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        self.backend
            .set_quota_policy_with_command(write, command, fingerprint, result)
    }
    fn member_quotas(&self) -> BoxFuture<'_, Result<Vec<StoredMemberQuota>, StoreError>> {
        self.backend.member_quotas()
    }
    fn set_member_quota(&self, quota: StoredMemberQuota) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.set_member_quota(quota)
    }
    fn delete_member_quota(&self, user: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.delete_member_quota(user)
    }
    fn set_member_quota_with_command(
        &self,
        write: MemberQuotaWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        self.backend
            .set_member_quota_with_command(write, command, fingerprint, result)
    }
    fn unsynced_deployment_usage(&self) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>> {
        self.backend.unsynced_deployment_usage()
    }
    fn unsynced_deployment_pending(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.unsynced_deployment_pending()
    }
    fn unsynced_deployment_spend_micro_usd(
        &self,
        user: Option<Id>,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        self.backend.unsynced_deployment_spend_micro_usd(user)
    }
    fn mark_deployment_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.mark_deployment_usage_synced(id)
    }
    fn record_compute_usage(
        &self,
        row: ComputeUsageRecordRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.record_compute_usage(row)
    }
    fn compute_usage_records(
        &self,
        since: Option<i64>,
        owner: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>> {
        self.backend.compute_usage_records(since, owner)
    }
    fn unsynced_compute_usage(
        &self,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>> {
        self.backend.unsynced_compute_usage()
    }
    fn mark_compute_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.mark_compute_usage_synced(id)
    }
    fn claim_command(
        &self,
        command: Id,
        fingerprint: String,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        self.backend.claim_command(command, fingerprint)
    }
    fn settle_command(
        &self,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.settle_command(command, result)
    }
    fn invalidate_restored_credentials(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.invalidate_restored_credentials()
    }
    fn refuse_next_append_before_commit_for_test(&self, prefix: String) {
        self.backend
            .refuse_next_append_before_commit_for_test(prefix)
    }
    fn enforce_projection_marker_guard_for_test(&self) {
        self.backend.enforce_projection_marker_guard_for_test()
    }
    fn set_min_reader_version(&self, version: i64) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.set_min_reader_version(version)
    }
    fn record_bytes(&self) -> BoxFuture<'_, Result<Option<u64>, StoreError>> {
        self.backend.record_bytes()
    }
    fn close(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.close()
    }
    fn close_without_checkpoint(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.close_without_checkpoint()
    }
    fn close_projected<'a>(
        &'a self,
        seq: Seq,
        next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.backend.close_projected(seq, next_wakeup_at)
    }
    fn close_projected_releasing_lease<'a>(
        &'a self,
        seq: Seq,
        next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.backend
            .close_projected_releasing_lease(seq, next_wakeup_at)
    }
    fn settle_handoff(&self, now: neha::time::Timestamp) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.settle_handoff(now)
    }
    fn release(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.release()
    }
    fn set_next_wakeup_for_test(
        &self,
        at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.set_next_wakeup_for_test(at)
    }
    fn set_wakeup_context(&self, context: Option<WakeupContext>) {
        self.backend.set_wakeup_context(context)
    }
    fn refresh_wakeup(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.refresh_wakeup()
    }
    fn simulate_crash_for_test(&self) -> BoxFuture<'_, ()> {
        self.backend.simulate_crash_for_test()
    }
}
