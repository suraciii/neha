//! The concrete Space record handle over SQLite and PostgreSQL backends.
//!
//! [`Store`] holds one SQL backend variant and implements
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

use neha::id::Id;
use neha::seq::Seq;
use neha_record::ownership::OwnershipGuard;
use neha_record::store::rows::{BotCostTotals, RunCostTotals, UsageRecordRow};
#[cfg(any(test, feature = "test-support"))]
use neha_record::store::rows::{StoredMemberQuota, StoredQuotaPolicy};

#[cfg(feature = "postgres")]
use crate::postgres::{cluster::ClusterNode, lease::SpaceLease};

use super::ProjectedStore;
#[cfg(feature = "postgres")]
use super::postgres;
#[cfg(any(test, feature = "test-support"))]
use super::{AppendRequest, AppendResult};
use super::{
    CommandRecord, MemberQuotaWrite, Projection, QuotaPolicyWrite, RecordBackend, StoreError, read,
    sqlite,
};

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

/// The one SQL backend a [`Store`] wraps.
#[derive(Clone)]
enum SqlBackend {
    Sqlite(Arc<sqlite::SqliteStore>),
    #[cfg(feature = "postgres")]
    Postgres(Arc<postgres::PostgresStore>),
}

/// A Space's record handle over a SQLite or PostgreSQL backend.
#[derive(Clone)]
pub struct Store {
    backend: SqlBackend,
    #[cfg(any(test, feature = "test-support"))]
    projected: Arc<OnceLock<Weak<ProjectedStore>>>,
}

impl Deref for Store {
    type Target = dyn RecordBackend;

    fn deref(&self) -> &Self::Target {
        match &self.backend {
            SqlBackend::Sqlite(store) => store.as_ref(),
            #[cfg(feature = "postgres")]
            SqlBackend::Postgres(store) => store.as_ref(),
        }
    }
}

impl Store {
    /// Opens the record at `path`, creating or migrating it as needed.
    pub async fn open(path: impl StoreDbPath) -> Result<Self, StoreError> {
        let db_path = path.store_db_path();
        Ok(Self::from_sqlite(Arc::new(
            sqlite::SqliteStore::open(db_path.as_ref()).await?,
        )))
    }

    /// Opens the record, using a known hosted Space identity on first open.
    pub async fn open_with_space(
        path: impl StoreDbPath,
        space_id: Option<&str>,
    ) -> Result<Self, StoreError> {
        let db_path = path.store_db_path();
        Ok(Self::from_sqlite(Arc::new(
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
        Ok(Self::from_sqlite(Arc::new(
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
        match &self.backend {
            SqlBackend::Sqlite(store) => store.set_read_batch_rows_for_test(rows),
            #[cfg(feature = "postgres")]
            SqlBackend::Postgres(store) => store.set_read_batch_rows_for_test(rows),
        }
    }

    /// Opens a Space in the process-wide PostgreSQL pool.
    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    pub async fn open_postgres(pool: sqlx::PgPool, space_id: Id) -> Result<Self, StoreError> {
        Ok(Self::from_postgres(Arc::new(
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
        Ok(Self::from_postgres(Arc::new(
            postgres::PostgresStore::open_postgres_with_control(pool, control_pool, space_id, node)
                .await?,
        )))
    }

    /// Wraps an already opened SQLite backend.
    pub fn from_sqlite(backend: Arc<sqlite::SqliteStore>) -> Self {
        Self {
            backend: SqlBackend::Sqlite(backend),
            #[cfg(any(test, feature = "test-support"))]
            projected: Arc::new(OnceLock::new()),
        }
    }

    /// Wraps an already opened PostgreSQL backend.
    #[cfg(feature = "postgres")]
    pub fn from_postgres(backend: Arc<postgres::PostgresStore>) -> Self {
        Self {
            backend: SqlBackend::Postgres(backend),
            #[cfg(any(test, feature = "test-support"))]
            projected: Arc::new(OnceLock::new()),
        }
    }

    /// Returns the backend handle behind this record.
    #[must_use]
    pub fn backend(&self) -> Arc<dyn RecordBackend> {
        match &self.backend {
            SqlBackend::Sqlite(store) => Arc::clone(store) as Arc<dyn RecordBackend>,
            #[cfg(feature = "postgres")]
            SqlBackend::Postgres(store) => Arc::clone(store) as Arc<dyn RecordBackend>,
        }
    }

    /// Returns the Pod membership for heartbeat-driven self-fencing.
    #[cfg(feature = "postgres")]
    pub fn cluster_node(&self) -> Option<Arc<ClusterNode>> {
        match &self.backend {
            SqlBackend::Sqlite(_) => None,
            SqlBackend::Postgres(store) => Some(store.cluster_node()),
        }
    }

    /// Returns the exact PostgreSQL lease shared with this Space's Identity backend.
    #[cfg(feature = "postgres")]
    pub fn space_lease(&self) -> Option<SpaceLease> {
        match &self.backend {
            SqlBackend::Sqlite(_) => None,
            SqlBackend::Postgres(store) => Some(store.space_lease()),
        }
    }

    /// Returns the PostgreSQL ownership proof, when this backend has one.
    pub fn ownership_guard(&self) -> Option<Arc<dyn OwnershipGuard>> {
        #[cfg(feature = "postgres")]
        match &self.backend {
            SqlBackend::Sqlite(_) => None,
            SqlBackend::Postgres(store) => Some(Arc::new(store.space_lease())),
        }
        #[cfg(not(feature = "postgres"))]
        {
            None
        }
    }

    /// Returns the database file the metrics gauge measures, when this backend
    /// keeps one on local disk.
    pub fn database_file(&self) -> Option<&Path> {
        match &self.backend {
            SqlBackend::Sqlite(store) => store.database_file(),
            #[cfg(feature = "postgres")]
            SqlBackend::Postgres(_) => None,
        }
    }

    /// Opens a projection over this record, attaching it to raw test appends.
    pub async fn open_projected(&self) -> Result<Arc<ProjectedStore>, StoreError> {
        self.open_projected_with_clock(Arc::new(super::SystemClock))
            .await
    }

    /// Opens a projection over this record with an explicit wall clock.
    ///
    /// Space runtimes pass their own clock so event timestamps and presence
    /// deadlines follow the same seam as every other timer.
    pub async fn open_projected_with_clock(
        &self,
        clock: Arc<dyn neha_record::clock::Clock>,
    ) -> Result<Arc<ProjectedStore>, StoreError> {
        let projected = ProjectedStore::open_with_clock(self.backend(), clock).await?;
        #[cfg(any(test, feature = "test-support"))]
        self.attach_projected_for_test(&projected);
        Ok(projected)
    }

    /// Appends the events of one command, or returns the ones it wrote before.
    ///
    /// Raw unplanned appends exist only for fixtures; production writes go
    /// through [`ProjectedStore`], which plans the batch and updates the
    /// canonical projection tables in the same transaction.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn append(&self, request: AppendRequest) -> Result<AppendResult, StoreError> {
        let appended = self.backend().append(request).await?;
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
        self.backend().replay(projection).await
    }

    /// Records a command's result without appending events.
    pub async fn record_command_result(
        &self,
        command: Id,
        fingerprint: impl Into<String>,
        actor: Id,
        result: serde_json::Value,
    ) -> Result<(), StoreError> {
        self.backend()
            .record_command_result(command, fingerprint.into(), actor, result)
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
        self.backend()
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
        self.backend().set_digest_watermark(user, seq, at).await
    }

    /// Initializes a User's cold-start read baseline if none exists yet.
    pub async fn ensure_read_baseline(
        &self,
        user: Id,
        baseline_seq: Seq,
        at: neha::time::Timestamp,
    ) -> Result<Seq, StoreError> {
        self.backend()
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
        self.backend()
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
        self.backend()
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
        self.backend()
            .set_read_watermarks_batch(user, conversation, threads, at)
            .await
    }

    /// Claims a command identifier before an idempotent effect runs.
    pub async fn claim_command(
        &self,
        command: Id,
        fingerprint: impl Into<String>,
        actor: Id,
    ) -> Result<Option<CommandRecord>, StoreError> {
        self.backend()
            .claim_command(command, fingerprint.into(), actor)
            .await
    }

    /// Reads the named Runs needed to fill Message summaries.
    pub async fn runs_by_ids(&self, runs: &[Id]) -> Result<read::RunSnapshotBatch, StoreError> {
        self.reader().runs_by_ids(runs).await
    }

    /// Returns the KEK-sealed master key, when this Space already has one.
    pub async fn master_key(&self) -> Result<Option<Vec<u8>>, StoreError> {
        self.backend().master_key(self.space_scope()).await
    }

    /// Sets the number of silent days before an eligible Workspace is
    /// archived. Zero disables archiving.
    pub fn set_workspace_archive_idle_days(&self, idle_days: u32) {
        let mut policy = self.backend().workspace_archive_policy();
        policy.idle_days = idle_days;
        self.backend().set_workspace_archive_policy(policy);
    }

    /// Enables or disables archiving. An `NEHA_WORKER_ALWAYS_ON=1` deployment
    /// disables it so no archive deadline is ever scheduled or acted on.
    pub fn set_workspace_archive_enabled(&self, enabled: bool) {
        let mut policy = self.backend().workspace_archive_policy();
        policy.enabled = enabled;
        self.backend().set_workspace_archive_policy(policy);
    }

    /// Atomically starts archiving one active Workspace and returns the new
    /// archive generation, or `None` when no active row exists.
    pub async fn begin_workspace_archive(
        &self,
        computer: Id,
        now: i64,
        object_key: &str,
    ) -> Result<Option<i64>, StoreError> {
        self.backend()
            .begin_workspace_archive(computer, now, object_key.to_owned())
            .await
    }

    /// Removes one Computer's archive row.
    pub async fn delete_computer_workspace_archive(&self, computer: Id) -> Result<(), StoreError> {
        self.backend()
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
        self.backend()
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
        self.backend().prune_expired_commands(ttl_days, now).await
    }

    /// Makes the next append whose fingerprint starts with `prefix` fail,
    /// once, before the record transaction starts.
    #[cfg(any(test, feature = "test-support"))]
    pub fn refuse_next_append_matching_for_test(&self, prefix: impl Into<String>) {
        match &self.backend {
            SqlBackend::Sqlite(store) => store.refuse_next_append_matching_for_test(prefix),
            #[cfg(feature = "postgres")]
            SqlBackend::Postgres(store) => store.refuse_next_append_matching_for_test(prefix),
        }
    }

    /// Makes the next append whose fingerprint starts with `prefix` fail just
    /// before commit, once.
    #[cfg(any(test, feature = "test-support"))]
    pub fn refuse_next_append_before_commit_for_test(&self, prefix: impl Into<String>) {
        match &self.backend {
            SqlBackend::Sqlite(store) => store.refuse_next_append_before_commit_for_test(prefix),
            #[cfg(feature = "postgres")]
            SqlBackend::Postgres(store) => store.refuse_next_append_before_commit_for_test(prefix),
        }
    }

    /// Makes the next Push subscription save fail before commit.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_next_push_subscription_save_for_test(&self) {
        match &self.backend {
            SqlBackend::Sqlite(store) => store.fail_next_push_subscription_save_for_test(),
            #[cfg(feature = "postgres")]
            SqlBackend::Postgres(store) => store.fail_next_push_subscription_save_for_test(),
        }
    }

    /// Writes one durable wakeup deadline under the lease, for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn set_next_wakeup_for_test(
        &self,
        _at: Option<neha::time::Timestamp>,
    ) -> Result<(), StoreError> {
        match &self.backend {
            SqlBackend::Sqlite(_) => Ok(()),
            #[cfg(feature = "postgres")]
            SqlBackend::Postgres(store) => store.set_next_wakeup_for_test(_at).await,
        }
    }

    /// Simulates SIGKILL by stopping heartbeats without releasing the lease.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn simulate_crash_for_test(&self) {
        match &self.backend {
            SqlBackend::Sqlite(_) => {}
            #[cfg(feature = "postgres")]
            SqlBackend::Postgres(store) => store.simulate_crash_for_test().await,
        }
    }

    /// Stops the writer and closes the record.
    pub async fn close(self) -> Result<(), StoreError> {
        self.backend().close().await
    }

    /// Persists one immutable usage billing row idempotently.
    pub async fn record_usage(&self, row: &UsageRecordRow) -> Result<(), StoreError> {
        self.backend().record_usage(row.clone()).await
    }

    /// Sums one Member's Space-shared spend in `month_key`.
    pub async fn member_month_space_spend(
        &self,
        user: Id,
        month_key: &str,
        include_compute: bool,
    ) -> Result<u64, StoreError> {
        self.backend()
            .member_month_space_spend(user, month_key.to_owned(), include_compute)
            .await
    }

    /// Sums every Member's Space-shared spend in `month_key`.
    pub async fn all_members_month_space_spend(
        &self,
        month_key: &str,
        include_compute: bool,
    ) -> Result<HashMap<Id, u64>, StoreError> {
        self.backend()
            .all_members_month_space_spend(month_key.to_owned(), include_compute)
            .await
    }

    /// Aggregates Hosted Compute cost, seconds, and distinct sessions per
    /// Member directly in SQL.
    pub async fn compute_totals_by_member(
        &self,
        since: Option<i64>,
    ) -> Result<HashMap<Id, neha_record::billing::MemberComputeTotals>, StoreError> {
        self.backend().compute_totals_by_member(since).await
    }

    /// Sums recorded ledger cost and scope for each requested Run id.
    pub async fn run_costs(&self, runs: &[Id]) -> Result<HashMap<Id, RunCostTotals>, StoreError> {
        if runs.is_empty() {
            return Ok(HashMap::new());
        }
        self.backend().run_costs(runs.to_vec()).await
    }

    /// Aggregates caller-scoped ledger costs per Bot directly in SQL.
    pub async fn bot_usage_costs(
        &self,
        acting_user: Id,
        bot: Option<Id>,
        now_micros: i64,
    ) -> Result<HashMap<Id, BotCostTotals>, StoreError> {
        self.backend()
            .bot_usage_costs(acting_user, bot, now_micros)
            .await
    }

    /// Saves the Space's monthly Member quota policy and optional Deployment default.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn set_quota_policy(&self, policy: &StoredQuotaPolicy) -> Result<(), StoreError> {
        self.backend().set_quota_policy(policy.clone()).await
    }

    /// Applies one targeted `space_quota_policy` update and records its command
    /// result in one atomic transaction.
    pub async fn set_quota_policy_with_command(
        &self,
        write: QuotaPolicyWrite,
        command: Id,
        fingerprint: impl Into<String>,
        actor: Id,
        result: serde_json::Value,
    ) -> Result<Option<CommandRecord>, StoreError> {
        self.backend()
            .set_quota_policy_with_command(write, command, fingerprint.into(), actor, result)
            .await
    }

    /// Upserts one Member's monthly quota override.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn set_member_quota(&self, quota: &StoredMemberQuota) -> Result<(), StoreError> {
        self.backend().set_member_quota(quota.clone()).await
    }

    /// Applies one per-Member quota mutation and records its command result in
    /// one atomic transaction.
    pub async fn set_member_quota_with_command(
        &self,
        write: MemberQuotaWrite,
        command: Id,
        fingerprint: impl Into<String>,
        actor: Id,
        result: serde_json::Value,
    ) -> Result<Option<CommandRecord>, StoreError> {
        self.backend()
            .set_member_quota_with_command(write, command, fingerprint.into(), actor, result)
            .await
    }
}
