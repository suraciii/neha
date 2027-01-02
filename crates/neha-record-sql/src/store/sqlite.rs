//! SQLite implementation of the Record storage seam.
//!
//! One writer task owns the write connection and assigns sequence numbers;
//! readers use a pool and resume from a cursor.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Connection, SqliteConnection, SqlitePool};
use tokio::sync::{mpsc, oneshot};

use crate::db::{DbExec, DbRead};
use crate::projection::ProjectionMetadata;
use crate::schema;
use neha_record::config::{RETENTION_DELETE_BATCH_SIZE, WorkspaceArchivePolicy};
use neha_record::store::PruneEventsReport;

#[cfg(any(test, feature = "test-support"))]
use super::AppendResult;
use super::RawEventPage;
use super::archive::{self, WorkspaceArchiveRow};
use super::background;
use super::deferred_wake;
#[cfg(any(test, feature = "test-support"))]
use super::read::{HistoryRequest, HistorySnapshot};
use super::read::{ReadRequest, ReadResponse};
use super::rows::{
    BotCostTotals, ComputeUsageRecordRow, RunCostTotals, StoredMemberQuota, StoredQuotaPolicy,
    UsageRecordRow,
};
use super::{
    AppendPlanner, AppendRequest, ArchiveStore, ChannelStore, CommandRecord, DeferredWakeStore,
    EventPage, MemberQuotaWrite, PlannedAppend, ProcessStore, Projection, QuotaPolicyWrite,
    ReadBackend, ReasoningSummary, RecordBackend, Routing, RoutingIds, StoreError, StoreReader,
    StoredChannelConnection, StoredPushSubscription, StoredReasoning, StoredRunMetadata,
    StoredVaultValue, UsageLedger, append, auxiliary, billing, channel, projection_metadata, reads,
};
use neha_record::state::cold_read::{ColdReadBatch, ColdReadError, ColdReadRequest};

use super::shared::{
    StoreTx, common_archive_methods, common_channel_methods, common_deferred_wake_methods,
    common_process_methods, common_record_backend_methods, common_store_inherent_methods,
    common_usage_methods, corrupt, replay_events,
};
use super::sql_error::{SqlError, sql_error};

/// Crash-durability policy (`PRAGMA synchronous`) for a SQLite store.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SqliteDurability {
    /// Production WAL durability (`PRAGMA synchronous = NORMAL`).
    #[default]
    Durable,
    /// Disables fsync on WAL checkpoints (`PRAGMA synchronous = OFF`) for
    /// disposable test fixtures.
    #[cfg(any(test, feature = "test-support"))]
    Fast,
}

impl SqliteDurability {
    pub(crate) const fn synchronous(self) -> SqliteSynchronous {
        match self {
            Self::Durable => SqliteSynchronous::Normal,
            #[cfg(any(test, feature = "test-support"))]
            Self::Fast => SqliteSynchronous::Off,
        }
    }
}

/// Options controlling how [`SqliteStore`] opens a SQLite database file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SqliteOpenOptions {
    /// Crash-durability mode (`PRAGMA synchronous`).
    pub durability: SqliteDurability,
    /// Whether fresh test databases copy the pre-migrated schema template.
    #[cfg(any(test, feature = "test-support"))]
    pub use_template: bool,
}

impl Default for SqliteOpenOptions {
    fn default() -> Self {
        Self::durable()
    }
}

impl SqliteOpenOptions {
    /// Production open options (`Durable` synchronous mode).
    #[must_use]
    pub const fn durable() -> Self {
        Self {
            durability: SqliteDurability::Durable,
            #[cfg(any(test, feature = "test-support"))]
            use_template: true,
        }
    }

    /// Disposable test-fixture options (`Fast` synchronous mode, template on).
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub const fn fast_for_test() -> Self {
        Self {
            durability: SqliteDurability::Fast,
            use_template: true,
        }
    }

    /// Forces cold schema creation through the full migration chain instead of
    /// copying the pre-migrated test template.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub const fn without_template(mut self) -> Self {
        self.use_template = false;
        self
    }
}

type WriterJob = Box<dyn FnOnce(&mut SqliteConnection) -> BoxFuture<'_, ()> + Send>;

enum WriterMessage {
    Run(WriterJob),
    Shutdown(oneshot::Sender<()>),
}

struct SqliteWriter {
    tx: mpsc::Sender<WriterMessage>,
}

impl SqliteWriter {
    fn spawn(connection: SqliteConnection) -> (Self, tokio::task::JoinHandle<()>) {
        let (tx, mut messages) = mpsc::channel(64);
        let task = tokio::spawn(async move {
            let mut connection = connection;
            while let Some(message) = messages.recv().await {
                match message {
                    WriterMessage::Run(job) => job(&mut connection).await,
                    WriterMessage::Shutdown(reply) => {
                        let _ = reply.send(());
                        break;
                    }
                }
            }
            let _ = connection.close().await;
        });
        (Self { tx }, task)
    }

    async fn run_conn<T, F>(&self, op: F) -> Result<T, SqlError>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(&'c mut SqliteConnection) -> BoxFuture<'c, Result<T, SqlError>>
            + Send
            + 'static,
    {
        let (reply, answer) = oneshot::channel();
        let job: WriterJob = Box::new(move |conn| {
            Box::pin(async move {
                let _ = reply.send(op(conn).await);
            })
        });
        self.tx
            .send(WriterMessage::Run(job))
            .await
            .map_err(|_| SqlError::WriterGone)?;
        answer.await.map_err(|_| SqlError::WriterGone)?
    }

    async fn run_exec<T, F>(&self, op: F) -> Result<T, SqlError>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static,
    {
        self.run_conn(move |conn| Box::pin(async move { op(DbExec::Sqlite(conn)).await }))
            .await
    }

    async fn run_tx<T, F>(&self, op: F) -> Result<T, SqlError>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static,
    {
        self.run_conn(move |conn| {
            Box::pin(async move {
                let mut tx = conn
                    .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
                    .await?;
                let value = op(DbExec::Sqlite(&mut tx)).await?;
                tx.commit().await?;
                Ok(value)
            })
        })
        .await
    }

    async fn shutdown(&self) {
        let (reply, answer) = oneshot::channel();
        let _ = self.tx.send(WriterMessage::Shutdown(reply)).await;
        let _ = answer.await;
    }
}

pub struct SqliteStore {
    writer: SqliteWriter,
    reader: SqlitePool,
    writer_task: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// The stable identity authenticated by every `space_secrets` row.
    space_scope: String,
    /// Silent days before an eligible Workspace is archived; zero disables it.
    workspace_archive_idle_days: AtomicU64,
    /// False when `NEHA_WORKER_ALWAYS_ON` keeps every Worker awake.
    workspace_archive_enabled: AtomicBool,
    /// Per-statement row bound for keyset-paginated projection reads.
    read_batch_rows: Arc<AtomicUsize>,
    database_path: PathBuf,
    /// The append fingerprints a test makes the record refuse, under
    /// `test-support`.
    ///
    /// A store failure is the one path a test cannot reach through the command
    /// surface, so this seam injects it at the append that would write.
    #[cfg(any(test, feature = "test-support"))]
    refused_appends: std::sync::Mutex<Vec<String>>,
    #[cfg(any(test, feature = "test-support"))]
    refused_appends_before_commit: std::sync::Mutex<Vec<String>>,
    #[cfg(any(test, feature = "test-support"))]
    refused_push_saves: AtomicBool,
}

pub struct SqliteReader {
    pool: SqlitePool,
    read_batch_rows: Arc<AtomicUsize>,
}

impl SqliteReader {
    #[cfg(test)]
    fn from_pool(pool: SqlitePool) -> Self {
        Self {
            pool,
            read_batch_rows: Arc::new(AtomicUsize::new(neha_record::store::read::READ_BATCH_ROWS)),
        }
    }
}

impl ReadBackend for SqliteReader {
    fn events_from(
        &self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'_, Result<EventPage, StoreError>> {
        Box::pin(read_events(&self.pool, cursor, limit))
    }

    fn total_file_bytes(&self) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(read_total_file_bytes(&self.pool))
    }

    fn routing_for<'a>(
        &'a self,
        ids: &'a RoutingIds,
    ) -> BoxFuture<'a, Result<Routing, StoreError>> {
        Box::pin(read_routing(&self.pool, ids))
    }

    fn task_created_origin(
        &self,
        task: Id,
    ) -> BoxFuture<'_, Result<Option<neha_record::store::TaskCreatedOrigin>, StoreError>> {
        Box::pin(read_task_created_origin(&self.pool, task))
    }
    fn last_run_locale(
        &self,
        chat: Id,
        acting: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        Box::pin(read_last_run_locale(&self.pool, chat, acting))
    }

    fn projection_read(
        &self,
        request: ReadRequest,
    ) -> BoxFuture<'_, Result<ReadResponse, StoreError>> {
        let batch_rows = self.read_batch_rows.load(Ordering::Relaxed);
        Box::pin(read_projection_with_batch(&self.pool, request, batch_rows))
    }

    fn read_cold(
        &self,
        request: ColdReadRequest,
    ) -> BoxFuture<'_, Result<ColdReadBatch, ColdReadError>> {
        Box::pin(read_cold(&self.pool, request))
    }
}

/// Marks the SQLite Space at `db_path` as an interrupted projection rebuild so
/// its next open refuses it, for tests that drive the restore path through a
/// real Space process.
#[cfg(any(test, feature = "test-support"))]
pub async fn refuse_open_for_test(db_path: &Path) -> Result<(), StoreError> {
    let options = SqliteConnectOptions::new()
        .filename(db_path)
        .create_if_missing(false);
    let mut connection = SqliteConnection::connect_with(&options)
        .await
        .map_err(sql_error)?;
    sqlx::query(
        "INSERT INTO meta (key, value) VALUES ('rebuild_cursor', '1') \
         ON CONFLICT(key) DO UPDATE SET value = '1'",
    )
    .execute(&mut connection)
    .await
    .map_err(sql_error)?;
    connection.close().await.map_err(sql_error)?;
    Ok(())
}

impl SqliteStore {
    /// Returns the database file the metrics gauge measures.
    pub fn database_file(&self) -> Option<&Path> {
        Some(&self.database_path)
    }

    /// Makes the next append matching `prefix` fail before the transaction starts.
    #[cfg(any(test, feature = "test-support"))]
    pub fn refuse_next_append_matching_for_test(&self, prefix: impl Into<String>) {
        self.refused_appends
            .lock()
            .expect("the refused-append list is not poisoned")
            .push(prefix.into());
    }

    /// Makes the next append matching `prefix` fail just before commit.
    #[cfg(any(test, feature = "test-support"))]
    pub fn refuse_next_append_before_commit_for_test(&self, prefix: impl Into<String>) {
        self.refused_appends_before_commit
            .lock()
            .expect("the refused-append list is not poisoned")
            .push(prefix.into());
    }

    /// Makes the next Push subscription save fail before commit.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_next_push_subscription_save_for_test(&self) {
        self.refused_push_saves.store(true, Ordering::SeqCst);
    }
}

impl ReadBackend for SqliteStore {
    fn events_from(
        &self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'_, Result<EventPage, StoreError>> {
        Box::pin(read_events(&self.reader, cursor, limit))
    }

    fn total_file_bytes(&self) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(read_total_file_bytes(&self.reader))
    }

    fn routing_for<'a>(
        &'a self,
        ids: &'a RoutingIds,
    ) -> BoxFuture<'a, Result<Routing, StoreError>> {
        Box::pin(read_routing(&self.reader, ids))
    }

    fn task_created_origin(
        &self,
        task: Id,
    ) -> BoxFuture<'_, Result<Option<neha_record::store::TaskCreatedOrigin>, StoreError>> {
        Box::pin(read_task_created_origin(&self.reader, task))
    }
    fn last_run_locale(
        &self,
        chat: Id,
        acting: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        Box::pin(read_last_run_locale(&self.reader, chat, acting))
    }

    fn projection_read(
        &self,
        request: ReadRequest,
    ) -> BoxFuture<'_, Result<ReadResponse, StoreError>> {
        let batch_rows = self.read_batch_rows.load(Ordering::Relaxed);
        Box::pin(read_projection_with_batch(
            &self.reader,
            request,
            batch_rows,
        ))
    }

    fn read_cold(
        &self,
        request: ColdReadRequest,
    ) -> BoxFuture<'_, Result<ColdReadBatch, ColdReadError>> {
        Box::pin(read_cold(&self.reader, request))
    }
}

impl SqliteStore {
    common_store_inherent_methods!();

    /// Opens the record in a home, creating or migrating it as needed.
    pub async fn open(db_path: &Path) -> Result<Self, StoreError> {
        Self::open_with_options(db_path, None, SqliteOpenOptions::default()).await
    }

    /// Opens the record with explicit durability and template options.
    pub async fn open_with_options(
        db_path: &Path,
        space_id: Option<&str>,
        options: SqliteOpenOptions,
    ) -> Result<Self, StoreError> {
        // Test fixtures start from a pre-migrated template when one is
        // available; a damaged copy falls back to the real cold migration.
        #[cfg(any(test, feature = "test-support"))]
        let used_template = if !options.use_template || db_path.exists() {
            false
        } else {
            schema::sqlite_template::copy_to(db_path).await
        };
        #[cfg(any(test, feature = "test-support"))]
        let mut writer = if used_template {
            match Self::open_writer_from_template(db_path, options.durability).await {
                Ok(writer) => writer,
                Err(_) => {
                    schema::sqlite_template::remove_database_files(db_path);
                    Self::open_writer(db_path, options.durability).await?
                }
            }
        } else {
            Self::open_writer(db_path, options.durability).await?
        };
        #[cfg(not(any(test, feature = "test-support")))]
        let mut writer = Self::open_writer(db_path, options.durability).await?;
        let space_scope = initialize_space_scope(&mut writer, space_id).await?;

        let reader = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(
                Self::connect_options(db_path, options.durability).pragma("query_only", "ON"),
            )
            .await
            .map_err(sql_error)?;
        let (writer, writer_task) = SqliteWriter::spawn(writer);

        Ok(Self {
            writer,
            reader,
            writer_task: std::sync::Mutex::new(Some(writer_task)),
            space_scope,
            workspace_archive_idle_days: AtomicU64::new(0),
            workspace_archive_enabled: AtomicBool::new(true),
            read_batch_rows: Arc::new(AtomicUsize::new(neha_record::store::read::READ_BATCH_ROWS)),
            database_path: db_path.to_path_buf(),
            #[cfg(any(test, feature = "test-support"))]
            refused_appends: std::sync::Mutex::new(Vec::new()),
            #[cfg(any(test, feature = "test-support"))]
            refused_appends_before_commit: std::sync::Mutex::new(Vec::new()),
            #[cfg(any(test, feature = "test-support"))]
            refused_push_saves: AtomicBool::new(false),
        })
    }

    /// Overrides the per-statement keyset row bound for this store instance
    /// and its readers in tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_read_batch_rows_for_test(&self, rows: usize) {
        assert!(rows > 0, "read batch rows must be positive");
        self.read_batch_rows.store(rows, Ordering::Relaxed);
    }

    fn connect_options(db_path: &Path, durability: SqliteDurability) -> SqliteConnectOptions {
        SqliteConnectOptions::new()
            .filename(db_path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(durability.synchronous())
            .busy_timeout(Duration::from_secs(5))
            // The default 2 MiB page cache is far too small for projection
            // reads over a Space's history; 16 MiB per connection keeps the
            // hot pages resident, and in-memory temp tables avoid spilling
            // small sorts/grouping to disk.
            .pragma("cache_size", "-16384")
            .pragma("temp_store", "MEMORY")
    }

    async fn open_writer(
        db_path: &Path,
        durability: SqliteDurability,
    ) -> Result<SqliteConnection, StoreError> {
        let mut writer =
            SqliteConnection::connect_with(&Self::connect_options(db_path, durability))
                .await
                .map_err(sql_error)?;
        Box::pin(schema::migrate(&mut writer))
            .await
            .map_err(StoreError::from)?;
        Ok(writer)
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn open_writer_from_template(
        db_path: &Path,
        durability: SqliteDurability,
    ) -> Result<SqliteConnection, StoreError> {
        let mut writer =
            SqliteConnection::connect_with(&Self::connect_options(db_path, durability))
                .await
                .map_err(sql_error)?;
        schema::sqlite_template::verify_copy(&mut writer)
            .await
            .map_err(|error| StoreError::Schema(error.to_string()))?;
        Ok(writer)
    }

    /// Opens the record, using a known hosted Space identity on first open.
    pub async fn open_with_space(
        db_path: &Path,
        space_id: Option<&str>,
    ) -> Result<Self, StoreError> {
        Self::open_with_options(db_path, space_id, SqliteOpenOptions::default()).await
    }

    /// Reads the cursor and trust markers first, loading required DTOs only
    /// when the marker is usable. Bad markers take the cheap rebuild path.
    pub async fn read_projection_metadata(
        connection: &mut SqliteConnection,
    ) -> Result<ProjectionMetadata, StoreError> {
        projection_metadata::read_projection_metadata(&mut DbExec::Sqlite(connection))
            .await
            .map_err(StoreError::from)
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
        self.writer
            .run_conn(move |conn| {
                Box::pin(async move {
                    let mut tx = conn
                        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
                        .await?;
                    let planned =
                        append::append_in_tx(&mut DbExec::Sqlite(&mut tx), request, planner)
                            .await?;
                    if planned.result.existing {
                        tx.commit().await?;
                        return Ok(planned);
                    }
                    if refuse_before_commit {
                        return Err(SqlError::Corrupt(
                            "a test refused this append before commit".to_owned(),
                        ));
                    }
                    if planned.plan.is_some() {
                        tx.commit().await.map_err(|error| {
                            SqlError::CommitUnknown(format!("SQLite COMMIT failed: {error}"))
                        })?;
                    } else {
                        tx.commit().await?;
                    }
                    neha_telemetry::metrics::observe_recorded_events(&planned.result.events);
                    Ok(planned)
                })
            })
            .await
    }
}

impl StoreTx for SqliteStore {
    fn read_op<'a, T, F>(&'a self, op: F) -> BoxFuture<'a, Result<T, SqlError>>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static,
    {
        Box::pin(async move {
            let mut read = DbRead::acquire_sqlite(&self.reader).await?;
            op(read.exec()).await
        })
    }

    fn repeatable_read_op<'a, T, F>(&'a self, op: F) -> BoxFuture<'a, Result<T, SqlError>>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static,
    {
        Box::pin(async move {
            let mut connection = self.reader.acquire().await?;
            let mut transaction = connection.begin().await?;
            let value = op(DbExec::Sqlite(&mut transaction)).await?;
            transaction.commit().await?;
            Ok(value)
        })
    }

    fn writer_read_op<'a, T, F>(&'a self, op: F) -> BoxFuture<'a, Result<T, SqlError>>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static,
    {
        Box::pin(async move { self.writer.run_exec(move |exec| op(exec)).await })
    }

    fn fenced_aux_write_op<'a, T, F>(&'a self, op: F) -> BoxFuture<'a, Result<T, SqlError>>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static,
    {
        Box::pin(async move { self.writer.run_tx(move |exec| op(exec)).await })
    }

    fn serialized_fenced_write_op<'a, T, F>(&'a self, op: F) -> BoxFuture<'a, Result<T, SqlError>>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static,
    {
        Box::pin(async move { self.writer.run_tx(move |exec| op(exec)).await })
    }
}

impl ArchiveStore for SqliteStore {
    common_archive_methods!();

    fn upsert_workspace_archive(
        &self,
        row: WorkspaceArchiveRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(
                            async move { archive::upsert_workspace_archive(&mut exec, &row).await },
                        )
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Option<WorkspaceArchiveRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                archive::computer_workspace_archive(&mut read.exec(), computer).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn computer_workspace_archives(
        &self,
    ) -> BoxFuture<'_, Result<Vec<WorkspaceArchiveRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                archive::computer_workspace_archives(&mut read.exec()).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn record_workspace_awake(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                if !archive::tracking_active(<Self as ArchiveStore>::workspace_archive_policy(self))
                {
                    return Ok(());
                }
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            archive::record_workspace_awake(&mut exec, computer, now).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn record_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                if !archive::tracking_active(<Self as ArchiveStore>::workspace_archive_policy(self))
                {
                    return Ok(());
                }
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            archive::record_computer_unassigned(&mut exec, computer, now).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn clear_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                if !archive::tracking_active(<Self as ArchiveStore>::workspace_archive_policy(self))
                {
                    return Ok(());
                }
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            archive::clear_computer_unassigned(&mut exec, computer, now).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn record_workspace_activity(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                if !archive::tracking_active(<Self as ArchiveStore>::workspace_archive_policy(self))
                {
                    return Ok(false);
                }
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            archive::record_workspace_activity(&mut exec, computer, now).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            archive::begin_workspace_archive(&mut exec, computer, now, &object_key)
                                .await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            archive::set_workspace_archive_upload(
                                &mut exec,
                                computer,
                                generation,
                                &object_key,
                                &upload_id,
                            )
                            .await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn defer_workspace_archive(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                if !archive::tracking_active(<Self as ArchiveStore>::workspace_archive_policy(self))
                {
                    return Ok(false);
                }
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            archive::defer_workspace_archive(&mut exec, computer, now).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            archive::complete_workspace_archive(
                                &mut exec,
                                computer,
                                generation,
                                &object_key,
                                &sha256,
                                bytes,
                                now,
                            )
                            .await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            archive::fail_workspace_archive(&mut exec, computer, generation, now)
                                .await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn begin_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            archive::begin_workspace_restore(&mut exec, computer, now).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn complete_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            archive::complete_workspace_restore(&mut exec, computer, now).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            archive::fail_workspace_restore(
                                &mut exec,
                                computer,
                                bump_generation,
                                now,
                            )
                            .await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn delete_computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            archive::delete_computer_workspace_archive(&mut exec, computer).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            let deleted =
                                archive::delete_computer_workspace_archive(&mut exec, computer)
                                    .await?;
                            auxiliary::settle_command(&mut exec, command, &result).await?;
                            Ok(deleted)
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn earliest_archive_due_at(&self) -> BoxFuture<'_, Result<Option<Timestamp>, StoreError>> {
        Box::pin(async move {
            (async move {
                let policy = <Self as ArchiveStore>::workspace_archive_policy(self);
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                archive::earliest_archive_due(&mut read.exec(), policy, Timestamp::now()).await
            })
            .await
            .map_err(StoreError::from)
        })
    }
}

impl ProcessStore for SqliteStore {
    common_process_methods!();
}

impl DeferredWakeStore for SqliteStore {
    common_deferred_wake_methods!();
}

impl ChannelStore for SqliteStore {
    common_channel_methods!();
}

impl UsageLedger for SqliteStore {
    common_usage_methods!();
}

impl RecordBackend for SqliteStore {
    common_record_backend_methods!();

    fn replay<'a>(
        &'a self,
        projection: &'a mut dyn Projection,
    ) -> BoxFuture<'a, Result<Seq, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut connection = self.reader.acquire().await?;
                let mut transaction = connection.begin().await?;
                let cursor =
                    replay_events(&mut DbExec::Sqlite(&mut transaction), projection).await?;
                transaction.commit().await?;
                Ok(cursor)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn reader(&self) -> StoreReader {
        StoreReader::from_backend(Arc::new(SqliteReader {
            pool: self.reader.clone(),
            read_batch_rows: Arc::clone(&self.read_batch_rows),
        }))
    }

    fn space_scope(&self) -> &str {
        &self.space_scope
    }

    fn save_push_subscriptions(
        &self,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                #[cfg(any(test, feature = "test-support"))]
                let refuse_before_commit = self.refused_push_saves.swap(false, Ordering::SeqCst);
                #[cfg(not(any(test, feature = "test-support")))]
                let refuse_before_commit = false;
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            auxiliary::save_push_subscriptions(&mut exec, &subscriptions).await?;
                            if refuse_before_commit {
                                return Err(SqlError::Corrupt(
                                    "a test refused this Push subscription save before commit"
                                        .to_owned(),
                                ));
                            }
                            Ok(())
                        })
                    })
                    .await
            })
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
            if retention_days == 0 {
                let mut read = DbRead::acquire_sqlite(&self.reader)
                    .await
                    .map_err(sql_error)?;
                let floor_seq = auxiliary::read_floor_seq(&mut read.exec())
                    .await
                    .map_err(StoreError::from)?;
                return Ok(PruneEventsReport {
                    floor_seq,
                    deleted_events: 0,
                });
            }
            let plan = {
                let mut read = DbRead::acquire_sqlite(&self.reader)
                    .await
                    .map_err(sql_error)?;
                auxiliary::plan_event_prune_floor(
                    &mut read.exec(),
                    retention_days,
                    min_keep_events,
                    now,
                )
                .await
                .map_err(StoreError::from)?
            };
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
                    let mut read = DbRead::acquire_sqlite(&self.reader)
                        .await
                        .map_err(sql_error)?;
                    auxiliary::scan_prune_floor_step(
                        &mut read.exec(),
                        floor_seq,
                        step_upper,
                        plan.cutoff_at,
                    )
                    .await
                    .map_err(StoreError::from)?
                };
                if safe_floor <= floor_seq {
                    break;
                }
                let committed = self
                    .writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            auxiliary::commit_event_prune_floor(&mut exec, safe_floor).await
                        })
                    })
                    .await
                    .map_err(StoreError::from)?;
                if committed <= floor_seq {
                    break;
                }
                floor_seq = committed;
                let target = floor_seq.as_i64();
                let batch_deleted = self
                    .writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            let mut q = exec.sql();
                            q.push(
                                "DELETE FROM events \
                                 WHERE seq IN ( \
                                   SELECT seq FROM events WHERE seq <= ",
                            )
                            .bind(target)
                            .push(" ORDER BY seq ASC LIMIT ")
                            .bind(RETENTION_DELETE_BATCH_SIZE)
                            .push(")");
                            exec.execute(q).await.map_err(SqlError::from)
                        })
                    })
                    .await
                    .map_err(StoreError::from)?;
                deleted_events = deleted_events.saturating_add(batch_deleted);
                if hit_barrier || committed < safe_floor {
                    break;
                }
                tokio::task::yield_now().await;
            }
            if floor_seq > Seq::ZERO {
                let target = floor_seq.as_i64();
                loop {
                    let batch_deleted = self
                        .writer
                        .run_tx(move |mut exec| {
                            Box::pin(async move {
                                let mut q = exec.sql();
                                q.push(
                                    "DELETE FROM events \
                                     WHERE seq IN ( \
                                       SELECT seq FROM events WHERE seq <= ",
                                )
                                .bind(target)
                                .push(" ORDER BY seq ASC LIMIT ")
                                .bind(RETENTION_DELETE_BATCH_SIZE)
                                .push(")");
                                exec.execute(q).await.map_err(SqlError::from)
                            })
                        })
                        .await
                        .map_err(StoreError::from)?;
                    deleted_events = deleted_events.saturating_add(batch_deleted);
                    if batch_deleted < RETENTION_DELETE_BATCH_SIZE as u64 {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            }
            Ok(PruneEventsReport {
                floor_seq,
                deleted_events,
            })
        })
    }

    fn prune_expired_commands(
        &self,
        ttl_days: u32,
        now: Timestamp,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            if ttl_days == 0 {
                return Ok(0);
            }
            let ttl_us = i64::from(ttl_days).saturating_mul(86_400_000_000);
            let cutoff_us = now.as_microseconds().saturating_sub(ttl_us);
            let mut deleted_total = 0_u64;
            loop {
                let batch_deleted = self
                    .writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            let floor_seq = auxiliary::read_floor_seq(&mut exec).await?;
                            auxiliary::prune_expired_commands_batch(
                                &mut exec,
                                cutoff_us,
                                floor_seq,
                                RETENTION_DELETE_BATCH_SIZE,
                            )
                            .await
                        })
                    })
                    .await
                    .map_err(StoreError::from)?;
                deleted_total = deleted_total.saturating_add(batch_deleted);
                if batch_deleted < RETENTION_DELETE_BATCH_SIZE as u64 {
                    break;
                }
                tokio::task::yield_now().await;
            }
            Ok(deleted_total)
        })
    }

    fn invalidate_restored_credentials(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_conn(|conn| {
                        Box::pin(async move {
                            let mut tx = conn
                                .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
                                .await?;
                            auxiliary::invalidate_restored_credentials_in(&mut DbExec::Sqlite(
                                &mut tx,
                            ))
                            .await?;
                            tx.commit().await?;
                            sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                                .execute(&mut *conn)
                                .await?;
                            Ok(())
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn close(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.writer.shutdown().await;
            let task = self.writer_task.lock().expect("writer task lock").take();
            if let Some(task) = task {
                let _ = task.await;
            }
            self.reader.close().await;
            Ok(())
        })
    }
}

async fn initialize_space_scope(
    connection: &mut SqliteConnection,
    space_id: Option<&str>,
) -> Result<String, SqlError> {
    if let Some(space_id) = space_id
        && (space_id.is_empty() || space_id.contains('\0'))
    {
        return Err(corrupt("the Space identity is not usable"));
    }
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    let existing: Option<String> =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'space_scope'")
            .fetch_optional(&mut *transaction)
            .await?;
    let scope = match existing {
        Some(scope) => {
            if space_id.is_some_and(|space_id| space_id != scope) {
                return Err(corrupt(
                    "the database belongs to a different Space identity",
                ));
            }
            scope
        }
        None => {
            let scope = space_id
                .map(str::to_owned)
                .unwrap_or_else(|| Id::new().to_string());
            sqlx::query("INSERT INTO meta (key, value) VALUES ('space_scope', ?)")
                .bind(&scope)
                .execute(&mut *transaction)
                .await?;
            scope
        }
    };
    transaction.commit().await?;

    Ok(scope)
}

/// Runs full offline event-continuity and projection verification against one
/// SQLite Space database opened read-only.
pub async fn verify_database(
    db_path: &Path,
) -> Result<projection_metadata::SpaceVerifyReport, SqlError> {
    let options = SqliteConnectOptions::new()
        .filename(db_path)
        .read_only(true)
        .busy_timeout(Duration::from_secs(5));
    let mut connection = SqliteConnection::connect_with(&options).await?;
    let _ = crate::schema::verify_current_reader(&mut connection).await?;
    let mut transaction = connection.begin().await?;
    let report =
        projection_metadata::verify_space_record(&mut DbExec::Sqlite(&mut transaction)).await?;
    transaction.commit().await?;
    Ok(report)
}

async fn read_task_created_origin(
    pool: &SqlitePool,
    task: Id,
) -> Result<Option<neha_record::store::TaskCreatedOrigin>, StoreError> {
    let mut read = DbRead::acquire_sqlite(pool).await.map_err(sql_error)?;
    reads::read_task_created_origin(&mut read.exec(), task)
        .await
        .map_err(StoreError::from)
}

async fn read_last_run_locale(
    pool: &SqlitePool,
    chat: Id,
    acting: Id,
) -> Result<Option<String>, StoreError> {
    let mut read = DbRead::acquire_sqlite(pool).await.map_err(sql_error)?;
    reads::read_last_run_locale(&mut read.exec(), chat, acting)
        .await
        .map_err(StoreError::from)
}

async fn read_events(
    pool: &SqlitePool,
    cursor: Seq,
    limit: usize,
) -> Result<EventPage, StoreError> {
    let mut read = DbRead::acquire_sqlite(pool).await.map_err(sql_error)?;
    reads::read_events_from(&mut read.exec(), cursor, limit)
        .await
        .map_err(StoreError::from)
}

async fn read_total_file_bytes(pool: &SqlitePool) -> Result<u64, StoreError> {
    let mut read = DbRead::acquire_sqlite(pool).await.map_err(sql_error)?;
    reads::total_file_bytes(&mut read.exec())
        .await
        .map_err(StoreError::from)
}

async fn read_routing(pool: &SqlitePool, ids: &RoutingIds) -> Result<Routing, StoreError> {
    let mut transaction = pool.begin().await.map_err(sql_error)?;
    let routing = reads::read_routing(&mut DbExec::Sqlite(&mut transaction), ids)
        .await
        .map_err(StoreError::from)?;
    transaction.commit().await.map_err(sql_error)?;
    Ok(routing)
}

#[cfg(test)]
async fn read_projection(
    pool: &SqlitePool,
    request: ReadRequest,
) -> Result<ReadResponse, StoreError> {
    read_projection_with_batch(pool, request, neha_record::store::read::READ_BATCH_ROWS).await
}

async fn read_projection_with_batch(
    pool: &SqlitePool,
    request: ReadRequest,
    batch_rows: usize,
) -> Result<ReadResponse, StoreError> {
    let mut transaction = pool.begin().await.map_err(sql_error)?;
    let response = reads::read_projection_snapshot_with_batch(
        &mut DbExec::Sqlite(&mut transaction),
        request,
        batch_rows,
    )
    .await
    .map_err(StoreError::from)?;
    transaction.commit().await.map_err(sql_error)?;
    Ok(response)
}

async fn read_cold(
    pool: &SqlitePool,
    request: ColdReadRequest,
) -> Result<ColdReadBatch, ColdReadError> {
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| ColdReadError::Store(StoreError::Database(error.to_string())))?;
    let batch = reads::read_cold(&mut DbExec::Sqlite(&mut transaction), request).await?;
    transaction
        .commit()
        .await
        .map_err(|error| ColdReadError::Store(StoreError::Database(error.to_string())))?;
    Ok(batch)
}

#[cfg(any(test, feature = "test-support"))]
pub async fn read_history_snapshot(
    connection: &mut SqliteConnection,
    request: HistoryRequest,
    after_messages: &mut (dyn FnMut() -> BoxFuture<'static, ()> + Send),
) -> Result<HistorySnapshot, StoreError> {
    reads::read_history_snapshot(&mut DbExec::Sqlite(connection), request, after_messages)
        .await
        .map_err(StoreError::from)
}

/// Reads every physical record row, retaining unknown presentation kinds as
/// `None` so rebuild and migration can validate sequence continuity before
/// skipping them.
pub async fn read_raw_events_from(
    connection: &mut SqliteConnection,
    cursor: Seq,
    limit: usize,
) -> Result<RawEventPage, StoreError> {
    reads::read_raw_events_from(&mut DbExec::Sqlite(connection), cursor, limit)
        .await
        .map_err(StoreError::from)
}

#[cfg(test)]
mod push_tests;

#[cfg(test)]
mod automation_tests;

#[cfg(test)]
mod search_tests;

#[cfg(test)]
mod cold_read_tests;

#[cfg(test)]
mod runtime_read_tests;

#[cfg(test)]
mod archive_tests;

#[cfg(test)]
mod sqlite_template_tests;
