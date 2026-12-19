//! SQLite implementation of the Record storage seam.
//!
//! One writer task owns the write connection and assigns sequence numbers;
//! readers use a pool and resume from a cursor.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
use neha_record::commit::CommitPlan;
use neha_record::config::{RETENTION_DELETE_BATCH_SIZE, WorkspaceArchivePolicy};
use neha_record::state::{State, WakeupState};
use neha_record::store::PruneEventsReport;

#[cfg(feature = "postgres")]
use super::RawEventPage;
use super::archive::{self, WorkspaceArchiveRow};
use super::background::{self, BackgroundProcessRow};
#[cfg(any(test, feature = "test-support"))]
use super::legacy_marker_fails_for_test;
use super::preload::{PreloadBatch, PreloadError, PreloadRequest};
#[cfg(any(test, feature = "test-support"))]
use super::read::{HistoryRequest, HistorySnapshot};
use super::read::{ReadRequest, ReadResponse};
use super::rows::{
    BotCostTotals, ComputeUsageRecordRow, RunCostTotals, StoredMemberQuota, StoredQuotaPolicy,
    UsageRecordRow,
};
use super::{
    AppendPlanner, AppendRequest, AppendResult, CommandRecord, EventPage, MemberQuotaWrite,
    PlannedAppend, Projection, QuotaPolicyWrite, ReadBackend, ReasoningSummary, RecordBackend,
    Routing, RoutingIds, StoreError, StoreReader, StoredChannelConnection, StoredPushSubscription,
    StoredReasoning, StoredRunMetadata, StoredSecret, StoredVaultValue, append, auxiliary, billing,
    channel, projection_metadata, reads,
};

use super::sql_error::{SqlError, sql_error};

/// Test databases trade crash durability for speed; production keeps the
/// normal synchronous setting.
#[cfg(any(test, feature = "test-support"))]
const SQLITE_SYNCHRONOUS: SqliteSynchronous = SqliteSynchronous::Off;
#[cfg(not(any(test, feature = "test-support")))]
const SQLITE_SYNCHRONOUS: SqliteSynchronous = SqliteSynchronous::Normal;

/// One record page.
const PAGE_SIZE: usize = 256;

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
    /// Raw fixtures bypass the production marker gate unless a test explicitly
    /// enforces it. Production builds have no such bypass.
    #[cfg(any(test, feature = "test-support"))]
    marker_guard_bypass: AtomicBool,
}

pub struct SqliteReader {
    pool: SqlitePool,
}

impl ReadBackend for SqliteReader {
    fn events_from(
        &self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'_, Result<EventPage, StoreError>> {
        Box::pin(read_events(&self.pool, cursor, limit))
    }

    fn routing_for<'a>(
        &'a self,
        ids: &'a RoutingIds,
    ) -> BoxFuture<'a, Result<Routing, StoreError>> {
        Box::pin(read_routing(&self.pool, ids))
    }

    fn standing_prompt_source(
        &self,
        work: Id,
    ) -> BoxFuture<'_, Result<Option<(String, Id)>, StoreError>> {
        Box::pin(read_standing_prompt_source(&self.pool, work))
    }

    fn projection_read(
        &self,
        request: ReadRequest,
    ) -> BoxFuture<'_, Result<ReadResponse, StoreError>> {
        Box::pin(read_projection(&self.pool, request))
    }

    fn preload(
        &self,
        request: PreloadRequest,
    ) -> BoxFuture<'_, Result<PreloadBatch, PreloadError>> {
        Box::pin(read_preload(&self.pool, request))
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

    fn routing_for<'a>(
        &'a self,
        ids: &'a RoutingIds,
    ) -> BoxFuture<'a, Result<Routing, StoreError>> {
        Box::pin(read_routing(&self.reader, ids))
    }

    fn standing_prompt_source(
        &self,
        work: Id,
    ) -> BoxFuture<'_, Result<Option<(String, Id)>, StoreError>> {
        Box::pin(read_standing_prompt_source(&self.reader, work))
    }

    fn projection_read(
        &self,
        request: ReadRequest,
    ) -> BoxFuture<'_, Result<ReadResponse, StoreError>> {
        Box::pin(read_projection(&self.reader, request))
    }

    fn preload(
        &self,
        request: PreloadRequest,
    ) -> BoxFuture<'_, Result<PreloadBatch, PreloadError>> {
        Box::pin(read_preload(&self.reader, request))
    }
}

impl SqliteStore {
    /// Opens the record in a home, creating or migrating it as needed.
    pub async fn open(db_path: &Path) -> Result<Self, StoreError> {
        Self::open_with_space(db_path, None).await
    }

    fn connect_options(db_path: &Path) -> SqliteConnectOptions {
        SqliteConnectOptions::new()
            .filename(db_path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SQLITE_SYNCHRONOUS)
            .busy_timeout(Duration::from_secs(5))
    }

    async fn open_writer(db_path: &Path) -> Result<SqliteConnection, StoreError> {
        let mut writer = SqliteConnection::connect_with(&Self::connect_options(db_path))
            .await
            .map_err(sql_error)?;
        Box::pin(schema::migrate(&mut writer))
            .await
            .map_err(|error| StoreError::Schema(error.to_string()))?;
        Ok(writer)
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn open_writer_from_template(db_path: &Path) -> Result<SqliteConnection, StoreError> {
        let mut writer = SqliteConnection::connect_with(&Self::connect_options(db_path))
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
        // Test fixtures start from a pre-migrated template when one is
        // available; a damaged copy falls back to the real cold migration.
        #[cfg(any(test, feature = "test-support"))]
        let used_template = if db_path.exists() {
            false
        } else {
            schema::sqlite_template::copy_to(db_path).await
        };
        #[cfg(any(test, feature = "test-support"))]
        let mut writer = if used_template {
            match Self::open_writer_from_template(db_path).await {
                Ok(writer) => writer,
                Err(_) => {
                    schema::sqlite_template::remove_database_files(db_path);
                    Self::open_writer(db_path).await?
                }
            }
        } else {
            Self::open_writer(db_path).await?
        };
        #[cfg(not(any(test, feature = "test-support")))]
        let mut writer = Self::open_writer(db_path).await?;
        let space_scope = initialize_space_scope(&mut writer, space_id).await?;

        let reader = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(Self::connect_options(db_path))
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
            database_path: db_path.to_path_buf(),
            #[cfg(any(test, feature = "test-support"))]
            refused_appends: std::sync::Mutex::new(Vec::new()),
            #[cfg(any(test, feature = "test-support"))]
            refused_appends_before_commit: std::sync::Mutex::new(Vec::new()),
            #[cfg(any(test, feature = "test-support"))]
            refused_push_saves: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-support"))]
            marker_guard_bypass: AtomicBool::new(true),
        })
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

    pub async fn read_projection_metadata_for_schema(
        connection: &mut SqliteConnection,
        schema_version: i64,
    ) -> Result<ProjectionMetadata, StoreError> {
        projection_metadata::read_projection_metadata_for_schema(
            &mut DbExec::Sqlite(connection),
            schema_version,
        )
        .await
        .map_err(StoreError::from)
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
    ) -> Result<PlannedAppend, StoreError> {
        #[cfg(any(test, feature = "test-support"))]
        if let Ok(mut refused) = self.refused_appends.lock()
            && let Some(index) = refused
                .iter()
                .position(|prefix| request.fingerprint.starts_with(prefix.as_str()))
        {
            refused.remove(index);
            return Err(StoreError::Corrupt("a test refused this append".to_owned()));
        }
        let refuse_before_commit = self.take_refuse_before_commit(&request.fingerprint);
        let enforce_marker = self.marker_enforced();
        self.writer
            .run_conn(move |conn| {
                Box::pin(async move {
                    let mut tx = conn
                        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
                        .await?;
                    let planned = append::append_in_tx(
                        &mut DbExec::Sqlite(&mut tx),
                        request,
                        planner,
                        enforce_marker,
                    )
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
            .map_err(StoreError::from)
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

impl RecordBackend for SqliteStore {
    fn reader(&self) -> StoreReader {
        StoreReader::from_backend(Arc::new(SqliteReader {
            pool: self.reader.clone(),
        }))
    }

    fn space_scope(&self) -> &str {
        &self.space_scope
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn database_file(&self) -> Option<&Path> {
        Some(&self.database_path)
    }
    fn build_schema_version(&self) -> i64 {
        crate::schema::build_schema_version()
    }

    fn put_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            auxiliary::put_secret_at(
                                &mut exec,
                                &name,
                                &ciphertext,
                                Timestamp::now().as_microseconds(),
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

    fn replace_secret<'a>(
        &'a self,
        name: &'a str,
        expected: &'a [u8],
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        let name = name.to_owned();
        let expected = expected.to_vec();
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            auxiliary::replace_secret(&mut exec, &name, &expected, &ciphertext)
                                .await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn secret<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                auxiliary::secret(&mut read.exec(), name).await
            })
            .await
            .map_err(StoreError::from)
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
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                auxiliary::secrets_for(&mut read.exec(), names).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn master_key<'a>(
        &'a self,
        space_scope: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        Box::pin(async move {
            (async move {
                if space_scope != self.space_scope {
                    return Err(corrupt(
                        "the master-key scope does not belong to this Space",
                    ));
                }
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                auxiliary::master_key(&mut read.exec(), space_scope).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn get_or_create_master_key(
        &self,
        space_scope: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        Box::pin(async move {
            (async move {
                if space_scope != self.space_scope {
                    return Err(corrupt(
                        "the master-key scope does not belong to this Space",
                    ));
                }
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            auxiliary::get_or_create_master_key(
                                &mut exec,
                                &space_scope,
                                &ciphertext,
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

    fn has_encrypted_rows(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                auxiliary::has_encrypted_rows(&mut read.exec()).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn legacy_import_done(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                #[cfg(any(test, feature = "test-support"))]
                if legacy_marker_fails_for_test(&self.database_path) {
                    return Err(corrupt("legacy import marker read failed for a test"));
                }
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                auxiliary::legacy_import_done(&mut read.exec()).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn get_or_create_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            auxiliary::get_or_create_secret(&mut exec, &name, &ciphertext).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn delete_secret(&self, name: String) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move { auxiliary::delete_secret(&mut exec, &name).await })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    fn delete_secrets(&self, prefix: String) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move { auxiliary::delete_secrets(&mut exec, &prefix).await })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn channel_connections(
        &self,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelConnection>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                channel::channel_connections(&mut read.exec()).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn channel_connection(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<StoredChannelConnection>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                channel::channel_connection(&mut read.exec(), id).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn save_channel_connection(
        &self,
        connection: StoredChannelConnection,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::save_channel_connection(&mut exec, &connection).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn delete_channel_connection(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(
                            async move { channel::delete_channel_connection(&mut exec, id).await },
                        )
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn claim_channel_connection<'a>(
        &'a self,
        id: Id,
        generation: i64,
        pod_id: &'a str,
        lease_us: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        let pod_id = pod_id.to_owned();
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::claim_channel_connection(
                                &mut exec, id, generation, &pod_id, lease_us,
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

    fn release_channel_poll<'a>(
        &'a self,
        id: Id,
        pod_id: &'a str,
        generation: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        let pod_id = pod_id.to_owned();
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::release_channel_poll(&mut exec, id, &pod_id, generation).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::update_channel_cursor(
                                &mut exec, id, generation, &pod_id, &cursor,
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

    fn resume_channel_inbound(
        &self,
        id: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::resume_channel_inbound(&mut exec, id, generation, now).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::update_channel_status(
                                &mut exec,
                                id,
                                generation,
                                &status,
                                last_error.as_deref(),
                                paused_until,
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

    fn update_channel_settings(
        &self,
        id: Id,
        target: Option<Option<Id>>,
        sync_mode: Option<String>,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::update_channel_settings(
                                &mut exec,
                                id,
                                target,
                                sync_mode.as_deref(),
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

    fn record_channel_inbound(
        &self,
        id: Id,
        context_token: String,
        last_inbound_at: i64,
        updated_at: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::record_channel_inbound(
                                &mut exec,
                                id,
                                &context_token,
                                last_inbound_at,
                                updated_at,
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

    fn channel_inbound_seen(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_exec(move |mut exec| {
                        Box::pin(async move {
                            channel::channel_inbound_seen(&mut exec, connection, &message_id).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::save_channel_connection_with_secret(
                                &mut exec,
                                &row,
                                &secret_name,
                                &sealed,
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

    fn delete_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::delete_channel_connection_with_secret(
                                &mut exec,
                                id,
                                &secret_name,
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

    fn channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_exec(move |mut exec| {
                        Box::pin(async move {
                            channel::channel_approval_tag(&mut exec, connection, approval).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::record_channel_approval_tag(
                                &mut exec, connection, approval, &tag, created_at,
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

    fn channel_approval_for_tag(
        &self,
        connection: Id,
        tag: String,
    ) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_exec(move |mut exec| {
                        Box::pin(async move {
                            channel::channel_approval_for_tag(&mut exec, connection, &tag).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::begin_channel_inbound(
                                &mut exec,
                                connection,
                                &message_id,
                                created_at,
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

    fn mark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        action: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::mark_channel_inbound(
                                &mut exec,
                                connection,
                                &message_id,
                                &action,
                                created_at,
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

    fn unmark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::unmark_channel_inbound(&mut exec, connection, &message_id)
                                .await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn delete_channel_inbound(&self, connection: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::delete_channel_inbound(&mut exec, connection).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                channel::channel_run_origin(&mut read.exec(), run).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn record_channel_run_origin(
        &self,
        run: Id,
        connection: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::record_channel_run_origin(&mut exec, run, connection).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn delete_channel_run_origins(&self, connection: Id) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::delete_channel_run_origins(&mut exec, connection).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn delete_channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(
                            async move { channel::delete_channel_run_origin(&mut exec, run).await },
                        )
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn delete_channel_connections_for_user(
        &self,
        user: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            channel::delete_channel_connections_for_user(&mut exec, user).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn background_processes_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        // One process owns the SQLite database, so there is no mixed-version
        // reader to hold back: a Space that opened this build can use the
        // table the same build just created.
        Box::pin(async { Ok(true) })
    }

    fn insert_background_process(
        &self,
        row: BackgroundProcessRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            background::insert_background_process(&mut exec, &row).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<Option<BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                background::background_process(&mut read.exec(), computer, &session).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn background_processes_for_owner(
        &self,
        bot: Id,
        owner_key: String,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                background::background_processes_for_owner(&mut read.exec(), bot, &owner_key).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn background_processes_for_bot(
        &self,
        bot: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                background::background_processes_for_bot(&mut read.exec(), bot).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn background_processes_for_computer(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                background::background_processes_for_computer(&mut read.exec(), computer).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn background_processes_all(
        &self,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                background::background_processes_all(&mut read.exec()).await
            })
            .await
            .map_err(StoreError::from)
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            background::mark_background_process_exited(
                                &mut exec, computer, &session, exit_code, exited_at,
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            background::update_background_process_watch(
                                &mut exec,
                                computer,
                                &session,
                                watch_id,
                                watch_idle_secs,
                                watch_max_secs,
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

    fn bump_background_process_auto_wakes(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<u32, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            background::bump_background_process_auto_wakes(
                                &mut exec, computer, &session,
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

    fn clear_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: u64,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            background::clear_background_process_watch(
                                &mut exec, computer, &session, watch_id,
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

    fn reset_background_process_auto_wakes(
        &self,
        owner_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            background::reset_background_process_auto_wakes(&mut exec, &owner_key)
                                .await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn delete_background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            background::delete_background_process(&mut exec, computer, &session)
                                .await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn workspace_archives_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        // One process owns the SQLite database, so there is no mixed-version
        // reader to hold back: a Space that opened this build can use the
        // archive table the same build just created.
        Box::pin(async { Ok(true) })
    }

    fn set_workspace_archive_policy(&self, policy: WorkspaceArchivePolicy) {
        self.workspace_archive_idle_days
            .store(u64::from(policy.idle_days), Ordering::Release);
        self.workspace_archive_enabled
            .store(policy.enabled, Ordering::Release);
    }

    fn workspace_archive_policy(&self) -> WorkspaceArchivePolicy {
        WorkspaceArchivePolicy {
            idle_days: u32::try_from(self.workspace_archive_idle_days.load(Ordering::Acquire))
                .unwrap_or(u32::MAX),
            enabled: self.workspace_archive_enabled.load(Ordering::Acquire),
        }
    }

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
                if !archive::tracking_active(<Self as RecordBackend>::workspace_archive_policy(
                    self,
                )) {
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
                if !archive::tracking_active(<Self as RecordBackend>::workspace_archive_policy(
                    self,
                )) {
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
                if !archive::tracking_active(<Self as RecordBackend>::workspace_archive_policy(
                    self,
                )) {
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
                if !archive::tracking_active(<Self as RecordBackend>::workspace_archive_policy(
                    self,
                )) {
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

    fn defer_workspace_archive(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                if !archive::tracking_active(<Self as RecordBackend>::workspace_archive_policy(
                    self,
                )) {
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
                let policy = <Self as RecordBackend>::workspace_archive_policy(self);
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                archive::earliest_archive_due(&mut read.exec(), policy, Timestamp::now()).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn push_subscriptions(&self) -> BoxFuture<'_, Result<Vec<StoredPushSubscription>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                auxiliary::push_subscriptions(&mut read.exec()).await
            })
            .await
            .map_err(StoreError::from)
        })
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

    #[cfg(any(test, feature = "test-support"))]
    fn fail_next_push_subscription_save_for_test(&self) {
        self.refused_push_saves.store(true, Ordering::SeqCst);
    }

    fn import_legacy_state(
        &self,
        secrets: Vec<StoredSecret>,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            auxiliary::import_legacy_state(&mut exec, &secrets, &subscriptions)
                                .await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    fn refuse_next_append_matching_for_test(&self, prefix: String) {
        self.refused_appends
            .lock()
            .expect("the refused-append list is not poisoned")
            .push(prefix);
    }

    fn append(&self, request: AppendRequest) -> BoxFuture<'_, Result<AppendResult, StoreError>> {
        Box::pin(async move { Ok(self.append_inner(request, None).await?.result) })
    }

    fn append_planned(
        &self,
        request: AppendRequest,
        planner: AppendPlanner,
    ) -> BoxFuture<'_, Result<PlannedAppend, StoreError>> {
        Box::pin(self.append_inner(request, Some(planner)))
    }

    fn last_seq(&self) -> BoxFuture<'_, Result<Seq, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                auxiliary::read_last_seq(&mut read.exec()).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn projection_metadata(&self) -> BoxFuture<'_, Result<ProjectionMetadata, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut transaction = self.reader.begin().await?;
                let metadata = Self::read_projection_metadata(&mut transaction).await?;
                transaction.commit().await?;
                Ok(metadata)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn set_legacy_computer_mcp_rules_repaired_seq(
        &self,
        seq: Seq,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            crate::projection::writer::write_legacy_computer_mcp_rules_repaired_seq(
                                &mut exec, seq,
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

    fn rebuild_projections(&self) -> BoxFuture<'_, Result<(State, Seq), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_conn(|conn| Box::pin(rebuild_projections(conn)))
                    .await
            })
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
            (async move {
                self.writer
                    .run_conn(move |conn| Box::pin(catch_up_projections(conn, state, from_seq)))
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

    fn replay<'a>(
        &'a self,
        projection: &'a mut dyn Projection,
    ) -> BoxFuture<'a, Result<Seq, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut connection = self.reader.acquire().await?;
                let mut transaction = connection.begin().await?;
                let floor_seq =
                    auxiliary::read_floor_seq(&mut DbExec::Sqlite(&mut transaction)).await?;
                if floor_seq > Seq::ZERO {
                    return Err(corrupt(format!(
                        "cannot replay Space from seq0 after event pruning (floor_seq={})",
                        floor_seq.as_i64()
                    )));
                }
                let mut cursor = Seq::ZERO;
                loop {
                    let page = reads::read_events_from(
                        &mut DbExec::Sqlite(&mut transaction),
                        cursor,
                        PAGE_SIZE,
                    )
                    .await?;
                    for event in &page.events {
                        projection.apply(event).map_err(SqlError::Corrupt)?;
                    }
                    if page.next <= cursor {
                        break;
                    }
                    cursor = page.next;
                }
                transaction.commit().await?;
                Ok(cursor)
            })
            .await
            .map_err(|error: SqlError| StoreError::from(error))
        })
    }

    fn command(&self, command: Id) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                auxiliary::command(&mut read.exec(), command).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn vault_values_for<'a>(
        &'a self,
        entries: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredVaultValue>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                auxiliary::vault_values_for(&mut read.exec(), entries).await
            })
            .await
            .map_err(StoreError::from)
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            auxiliary::record_command_result(
                                &mut exec,
                                command,
                                &fingerprint,
                                &result,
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

    fn set_library_pin(
        &self,
        user: Id,
        scope: Id,
        item_kind: neha::surface::LibraryPinKind,
        item_id: Id,
        pinned: bool,
        pinned_at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            auxiliary::set_library_pin(
                                &mut exec, user, scope, item_kind, item_id, pinned, pinned_at,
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

    fn continuation(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<neha::Continuation>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                auxiliary::continuation(&mut read.exec(), run, step).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn reasoning(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<StoredReasoning>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                auxiliary::reasoning(&mut read.exec(), run, step).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn reasoning_summaries<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, ReasoningSummary>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                auxiliary::reasoning_summaries(&mut read.exec(), run, steps).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn reasoning_texts<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, String>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                auxiliary::reasoning_texts(&mut read.exec(), run, steps).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn run_metadata<'a>(
        &'a self,
        runs: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredRunMetadata>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                auxiliary::run_metadata(&mut read.exec(), runs).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn record_usage(&self, row: UsageRecordRow) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move { billing::record_usage(&mut exec, &row).await })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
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
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                billing::usage_records(
                    &mut read.exec(),
                    acting_user,
                    since_micros,
                    exclude_personal,
                )
                .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn member_month_space_spend(
        &self,
        user: Id,
        month_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                billing::member_month_space_spend(&mut read.exec(), user, &month_key).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn all_members_month_space_spend(
        &self,
        month_key: String,
    ) -> BoxFuture<'_, Result<HashMap<Id, u64>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                billing::all_members_month_space_spend(&mut read.exec(), &month_key).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn compute_totals_by_member(
        &self,
        since: Option<i64>,
    ) -> BoxFuture<'_, Result<HashMap<Id, neha_record::billing::MemberComputeTotals>, StoreError>>
    {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                billing::compute_totals_by_member(&mut read.exec(), since).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn run_costs(
        &self,
        runs: Vec<Id>,
    ) -> BoxFuture<'_, Result<HashMap<Id, RunCostTotals>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                billing::run_costs(&mut read.exec(), &runs).await
            })
            .await
            .map_err(StoreError::from)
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
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                billing::bot_usage_costs(&mut read.exec(), acting_user, bot, now_micros).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn quota_policy(&self) -> BoxFuture<'_, Result<StoredQuotaPolicy, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                billing::quota_policy(&mut read.exec()).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    fn set_quota_policy(&self, policy: StoredQuotaPolicy) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move { billing::set_quota_policy(&mut exec, &policy).await })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            if let Some(record) = billing::set_quota_policy_with_command(
                                &mut exec,
                                &write,
                                command,
                                &fingerprint,
                                &result,
                            )
                            .await?
                            {
                                return Ok(Some(record));
                            }
                            if refuse_before_commit {
                                return Err(SqlError::Corrupt(
                                    "a test refused this append before commit".to_owned(),
                                ));
                            }
                            Ok(None)
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn member_quotas(&self) -> BoxFuture<'_, Result<Vec<StoredMemberQuota>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                billing::member_quotas(&mut read.exec()).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    fn set_member_quota(&self, quota: StoredMemberQuota) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move { billing::set_member_quota(&mut exec, &quota).await })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    fn delete_member_quota(&self, user: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move { billing::delete_member_quota(&mut exec, user).await })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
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
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            if let Some(record) = billing::set_member_quota_with_command(
                                &mut exec,
                                &write,
                                command,
                                &fingerprint,
                                &result,
                            )
                            .await?
                            {
                                return Ok(Some(record));
                            }
                            if refuse_before_commit {
                                return Err(SqlError::Corrupt(
                                    "a test refused this append before commit".to_owned(),
                                ));
                            }
                            Ok(None)
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn unsynced_deployment_usage(&self) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                billing::unsynced_deployment_usage(&mut read.exec()).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn unsynced_deployment_pending(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                billing::unsynced_deployment_pending(&mut read.exec()).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn unsynced_deployment_spend_micro_usd(&self) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                billing::unsynced_deployment_spend_micro_usd(&mut read.exec()).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn mark_deployment_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            billing::mark_deployment_usage_synced(&mut exec, id).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn record_compute_usage(
        &self,
        row: ComputeUsageRecordRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(
                            async move { billing::record_compute_usage(&mut exec, &row).await },
                        )
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn compute_usage_records(
        &self,
        since: Option<i64>,
        owner: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                billing::compute_usage_records(&mut read.exec(), since, owner).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn unsynced_compute_usage(
        &self,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>> {
        Box::pin(async move {
            (async move {
                let mut read = DbRead::acquire_sqlite(&self.reader).await?;
                billing::unsynced_compute_usage(&mut read.exec()).await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn mark_compute_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(
                            async move { billing::mark_compute_usage_synced(&mut exec, id).await },
                        )
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn claim_command(
        &self,
        command: Id,
        fingerprint: String,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            auxiliary::claim_command(&mut exec, command, &fingerprint).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn settle_command(
        &self,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            auxiliary::settle_command(&mut exec, command, &result).await
                        })
                    })
                    .await
            })
            .await
            .map_err(StoreError::from)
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

    #[cfg(any(test, feature = "test-support"))]
    fn refuse_next_append_before_commit_for_test(&self, prefix: String) {
        self.refused_appends_before_commit
            .lock()
            .expect("the refused-append list is not poisoned")
            .push(prefix);
    }

    #[cfg(any(test, feature = "test-support"))]
    fn enforce_projection_marker_guard_for_test(&self) {
        self.marker_guard_bypass.store(false, Ordering::SeqCst);
    }

    #[cfg(any(test, feature = "test-support"))]
    fn set_min_reader_version(&self, version: i64) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            (async move {
                self.writer
                    .run_tx(move |mut exec| {
                        Box::pin(async move {
                            auxiliary::set_min_reader_version(&mut exec, version).await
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

async fn reset_projections_batched(connection: &mut SqliteConnection) -> Result<(), SqlError> {
    // This commit is the recovery boundary: once the marker is invalidated, no
    // previous or partially cleared cache can be trusted on restart.
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    crate::projection::writer::invalidate_marker(&mut DbExec::Sqlite(&mut transaction)).await?;
    auxiliary::clear_rebuild_cursor(&mut DbExec::Sqlite(&mut transaction)).await?;
    transaction.commit().await.map_err(|error| {
        SqlError::CommitUnknown(format!("SQLite rebuild invalidation failed: {error}"))
    })?;

    loop {
        let mut transaction = connection
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let deleted = projection_metadata::delete_sqlite_fts_batch(
            &mut DbExec::Sqlite(&mut transaction),
            projection_metadata::REBUILD_DELETE_BATCH_SIZE,
        )
        .await?;
        transaction.commit().await.map_err(|error| {
            SqlError::CommitUnknown(format!("SQLite rebuild FTS reset failed: {error}"))
        })?;
        if deleted == 0 {
            break;
        }
    }

    for table in crate::projection::ProjectionTable::ALL
        .iter()
        .map(|t| t.name())
    {
        loop {
            let mut transaction = connection
                .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
                .await?;
            let deleted = projection_metadata::delete_projection_table_batch(
                &mut DbExec::Sqlite(&mut transaction),
                table,
                projection_metadata::REBUILD_DELETE_BATCH_SIZE,
            )
            .await?;
            transaction.commit().await.map_err(|error| {
                SqlError::CommitUnknown(format!("SQLite rebuild reset of {table} failed: {error}"))
            })?;
            if deleted == 0 {
                break;
            }
        }
    }

    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    auxiliary::write_rebuild_cursor(&mut DbExec::Sqlite(&mut transaction), Seq::ZERO).await?;
    transaction.commit().await.map_err(|error| {
        SqlError::CommitUnknown(format!("SQLite rebuild cursor init failed: {error}"))
    })?;
    Ok(())
}

async fn rebuild_projections(connection: &mut SqliteConnection) -> Result<(State, Seq), SqlError> {
    let floor_seq = auxiliary::read_floor_seq(&mut DbExec::Sqlite(connection)).await?;
    if floor_seq > Seq::ZERO {
        return Err(corrupt(format!(
            "cannot rebuild projections from seq0 after event pruning (floor_seq={})",
            floor_seq.as_i64()
        )));
    }
    let last = auxiliary::read_last_seq(&mut DbExec::Sqlite(connection)).await?;
    let resume = auxiliary::read_rebuild_cursor(&mut DbExec::Sqlite(connection)).await?;

    let (mut state, mut wakeup, mut cursor, mut applied_seq) = match resume {
        Some(seq) if seq == Seq::ZERO => {
            let state = State::default();
            let wakeup = WakeupState::from_state(&state).map_err(SqlError::Corrupt)?;
            (state, wakeup, Seq::ZERO, Seq::ZERO)
        }
        Some(seq) if seq <= last => {
            let hydrated = {
                let mut tx = connection.begin().await?;
                let hydrated =
                    projection_metadata::hydrate_resume_state(&mut DbExec::Sqlite(&mut tx), seq)
                        .await?;
                tx.commit().await?;
                hydrated
            };
            if let Some((state, wakeup)) = hydrated {
                (state, wakeup, seq, seq)
            } else {
                reset_projections_batched(connection).await?;
                let state = State::default();
                let wakeup = WakeupState::from_state(&state).map_err(SqlError::Corrupt)?;
                (state, wakeup, Seq::ZERO, Seq::ZERO)
            }
        }
        _ => {
            reset_projections_batched(connection).await?;
            let state = State::default();
            let wakeup = WakeupState::from_state(&state).map_err(SqlError::Corrupt)?;
            (state, wakeup, Seq::ZERO, Seq::ZERO)
        }
    };

    while cursor < last {
        let page = reads::read_raw_events_from(
            &mut DbExec::Sqlite(connection),
            cursor,
            projection_metadata::REBUILD_PAGE_SIZE,
        )
        .await?;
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
        let preload =
            reads::read_preload_unchecked(&mut DbExec::Sqlite(connection), preload_req).await?;
        let plan = CommitPlan::build_replay_with_preload(
            &state,
            applied_seq,
            events,
            &wakeup,
            Timestamp::now(),
            Some(preload),
        )
        .map_err(|error| SqlError::Corrupt(format!("projection replay failed: {error}")))?;
        let mut transaction = connection
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        projection_metadata::write_rebuild_batch(&mut DbExec::Sqlite(&mut transaction), &plan)
            .await?;
        auxiliary::write_rebuild_cursor(&mut DbExec::Sqlite(&mut transaction), cursor).await?;
        transaction.commit().await.map_err(|error| {
            SqlError::CommitUnknown(format!("SQLite rebuild batch failed: {error}"))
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

    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    projection_metadata::finalize_rebuild_in_tx(
        &mut DbExec::Sqlite(&mut transaction),
        &state,
        applied_seq,
        last,
    )
    .await?;
    transaction.commit().await.map_err(|error| {
        SqlError::CommitUnknown(format!("SQLite rebuild marker failed: {error}"))
    })?;
    Ok((state, last))
}

async fn catch_up_projections(
    connection: &mut SqliteConnection,
    mut state: State,
    from_seq: Seq,
) -> Result<(State, Seq), SqlError> {
    let floor_seq = auxiliary::read_floor_seq(&mut DbExec::Sqlite(connection)).await?;
    let last = auxiliary::read_last_seq(&mut DbExec::Sqlite(connection)).await?;
    if floor_seq > from_seq || from_seq > last {
        return Err(corrupt(format!(
            "cannot catch up projections from {from_seq:?} (floor_seq={floor_seq:?}, last_seq={last:?})"
        )));
    }
    if auxiliary::read_rebuild_cursor(&mut DbExec::Sqlite(connection))
        .await?
        .is_some()
    {
        return Err(corrupt(
            "cannot catch up projections while an unfinished rebuild_cursor is present",
        ));
    }
    let mut marker_q = DbExec::Sqlite(connection).sql();
    marker_q.push(
        "SELECT key, value FROM meta \
         WHERE key IN ('projection_seq', 'hot_state_manifest_version')",
    );
    let mut stored_seq = None;
    let mut stored_manifest = None;
    for row in DbExec::Sqlite(connection).fetch_all(marker_q).await? {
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

    let wakeup_request = neha_record::store::read::WakeupHydrationRequest::from_hot_state(&state);
    let wakeup_data =
        reads::read_wakeup_hydration(&mut DbExec::Sqlite(connection), wakeup_request).await?;
    let mut wakeup =
        WakeupState::from_hot_and_projections(&state, &wakeup_data).map_err(SqlError::Corrupt)?;

    let mut cursor = from_seq;
    let mut applied_seq = from_seq;
    let mut marked_seq = from_seq;
    while cursor < last {
        let page = reads::read_raw_events_from(
            &mut DbExec::Sqlite(connection),
            cursor,
            projection_metadata::REBUILD_PAGE_SIZE,
        )
        .await?;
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
        let preload =
            reads::read_preload_unchecked(&mut DbExec::Sqlite(connection), preload_req).await?;
        let plan = CommitPlan::build_replay_with_preload(
            &state,
            applied_seq,
            events,
            &wakeup,
            Timestamp::now(),
            Some(preload),
        )
        .map_err(|error| SqlError::Corrupt(format!("projection catch-up failed: {error}")))?;
        let mut transaction = connection
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        projection_metadata::write_rebuild_batch(&mut DbExec::Sqlite(&mut transaction), &plan)
            .await?;
        crate::projection::writer::write_marker(&mut DbExec::Sqlite(&mut transaction), cursor)
            .await?;
        transaction.commit().await.map_err(|error| {
            SqlError::CommitUnknown(format!("SQLite catch-up batch failed: {error}"))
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
    if marked_seq < last {
        let mut transaction = connection
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        crate::projection::writer::write_marker(&mut DbExec::Sqlite(&mut transaction), last)
            .await?;
        crate::projection::writer::write_used_bot_workspace_dirs(
            &mut DbExec::Sqlite(&mut transaction),
            &state.used_bot_workspace_dirs,
        )
        .await?;
        transaction.commit().await.map_err(|error| {
            SqlError::CommitUnknown(format!("SQLite catch-up marker failed: {error}"))
        })?;
    }
    Ok((state, last))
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

async fn read_standing_prompt_source(
    pool: &SqlitePool,
    work: Id,
) -> Result<Option<(String, Id)>, StoreError> {
    let mut read = DbRead::acquire_sqlite(pool).await.map_err(sql_error)?;
    reads::read_standing_prompt_source(&mut read.exec(), work)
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

async fn read_routing(pool: &SqlitePool, ids: &RoutingIds) -> Result<Routing, StoreError> {
    let mut transaction = pool.begin().await.map_err(sql_error)?;
    let routing = reads::read_routing(&mut DbExec::Sqlite(&mut transaction), ids)
        .await
        .map_err(StoreError::from)?;
    transaction.commit().await.map_err(sql_error)?;
    Ok(routing)
}

async fn read_projection(
    pool: &SqlitePool,
    request: ReadRequest,
) -> Result<ReadResponse, StoreError> {
    let mut transaction = pool.begin().await.map_err(sql_error)?;
    let response = reads::read_projection_snapshot(&mut DbExec::Sqlite(&mut transaction), request)
        .await
        .map_err(StoreError::from)?;
    transaction.commit().await.map_err(sql_error)?;
    Ok(response)
}

async fn read_preload(
    pool: &SqlitePool,
    request: PreloadRequest,
) -> Result<PreloadBatch, PreloadError> {
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| PreloadError::Store(StoreError::Database(error.to_string())))?;
    let batch = reads::read_preload(&mut DbExec::Sqlite(&mut transaction), request).await?;
    transaction
        .commit()
        .await
        .map_err(|error| PreloadError::Store(StoreError::Database(error.to_string())))?;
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
#[cfg(feature = "postgres")]
pub async fn read_raw_events_from(
    connection: &mut SqliteConnection,
    cursor: Seq,
    limit: usize,
) -> Result<RawEventPage, StoreError> {
    reads::read_raw_events_from(&mut DbExec::Sqlite(connection), cursor, limit)
        .await
        .map_err(StoreError::from)
}

fn corrupt(reason: impl Into<String>) -> SqlError {
    SqlError::Corrupt(reason.into())
}

#[cfg(test)]
mod push_tests {
    use neha::id::Id;

    use super::{ReadRequest, StoreError, read_projection};
    use crate::schema;
    use crate::store::read::PushNotificationRequest;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn pool() -> sqlx::SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let mut connection = pool.acquire().await.unwrap();
        schema::migrate(&mut connection).await.unwrap();
        pool
    }

    async fn insert_bot(pool: &sqlx::SqlitePool, bot_id: &str, bot_name: &str) {
        sqlx::query(
            "INSERT INTO bots (\
                 bot_id, owner_id, access_json, manage_bots, name, computer_id, chat_id, \
                 created, full_access, grants_json, read_grants_json, computer_access_json, \
                 skills_json, mcps_json, response_mode\
             ) VALUES (?, ?, '{\"kind\":\"owner_only\"}', 0, ?, ?, ?, 0, 0, '[]', '[]', '{}', '[]', '[]', 'mentions')",
        )
        .bind(bot_id)
        .bind(Id::new().to_string())
        .bind(bot_name)
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .execute(pool)
        .await
        .unwrap();
    }

    async fn name(pool: &sqlx::SqlitePool, bot: Id) -> Result<String, StoreError> {
        let response = read_projection(
            pool,
            ReadRequest::PushNotifications(PushNotificationRequest {
                bots: vec![bot],
                ..Default::default()
            }),
        )
        .await?;
        response
            .push_notifications()?
            .bot_names
            .remove(&bot)
            .ok_or_else(|| StoreError::Corrupt("the Bot name is missing".to_owned()))
    }

    #[tokio::test]
    async fn push_reads_valid_bot_names_and_fails_closed_on_bad_rows() {
        let pool = pool().await;
        let bot = Id::new();
        insert_bot(&pool, &bot.to_string(), "Scout").await;
        assert_eq!(name(&pool, bot).await.unwrap(), "Scout");

        let absent = Id::new();
        assert!(name(&pool, absent).await.is_err());
        pool.close().await;
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;

    #[tokio::test]
    async fn subagent_history_index_is_repaired_without_a_schema_bump() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let mut connection = pool.acquire().await.unwrap();
        schema::migrate(&mut connection).await.unwrap();
        sqlx::query("DROP INDEX runs_subagent_history")
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::query("DROP INDEX runs_history")
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::query("DROP INDEX runs_subagent_thread")
            .execute(&mut *connection)
            .await
            .unwrap();
        schema::migrate(&mut connection).await.unwrap();
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut *connection)
            .await
            .unwrap();
        assert_eq!(version, crate::schema::SCHEMA_VERSION);
        let definition: String = sqlx::query_scalar(
            "SELECT sql FROM sqlite_master \
             WHERE type = 'index' AND name = 'runs_subagent_history'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert!(definition.contains("subagent, chat_id, bot_id, acting_id, seq DESC"));
        let history: String = sqlx::query_scalar(
            "SELECT sql FROM sqlite_master \
             WHERE type = 'index' AND name = 'runs_history'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert!(history.contains("COALESCE(started_seq, seq) DESC"));
        let thread: String = sqlx::query_scalar(
            "SELECT sql FROM sqlite_master \
             WHERE type = 'index' AND name = 'runs_subagent_thread'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert!(thread.contains("chat_id, thread_id, bot_id, acting_id, subagent, seq DESC"));
        drop(connection);
        pool.close().await;
    }
}

#[cfg(test)]
mod standing_tests {
    use neha::id::Id;

    use super::{ReadRequest, read_projection};
    use crate::schema;
    use crate::store::read::StandingBaselineRequest;
    use crate::store::read::standing_baseline_fixture::{self, Fixture, Seed};
    use sqlx::sqlite::SqlitePoolOptions;

    async fn pool() -> sqlx::SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let mut connection = pool.acquire().await.unwrap();
        schema::migrate(&mut connection).await.unwrap();
        pool
    }

    async fn insert_seed(pool: &sqlx::SqlitePool, work: Id, seed: &Seed) {
        if seed.legacy {
            sqlx::query(
                "INSERT INTO runs (\
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 standing_work_id, standing_scheduled_at, status, seq, usage_seq, cwd_writable, \
                 usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
                 usage_reasoning, steps_json, plan_json\
                 ) VALUES (?, ?, ?, ?, ?, ?, 'standing_work', ?, ?, ?, ?, ?, 0, 0, \
                 0, 0, 0, 0, 0, '[]', '[]')",
            )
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
            .execute(pool)
            .await
            .unwrap();
        } else {
            sqlx::query(
                "INSERT INTO runs (\
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 standing_work_id, standing_scheduled_at, standing_command, standing_interval, \
                 standing_generation, standing_manual, status, seq, usage_seq, cwd_writable, \
                 usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
                 usage_reasoning, steps_json, plan_json\
                 ) VALUES (?, ?, ?, ?, ?, ?, 'standing_work', ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0, \
                 0, 0, 0, 0, 0, '[]', '[]')",
            )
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
            .execute(pool)
            .await
            .unwrap();
        }
        for (index, shell_json) in seed.action_shells.iter().enumerate() {
            sqlx::query(
                "INSERT INTO run_actions (\
                 action_id, run_id, step, seq, tool, arguments_json, finished, status, \
                 output, shell_json, truncated, omitted_bytes\
                 ) VALUES (?, ?, ?, ?, 'shell', '{}', 1, 'succeeded', '', ?, 0, 0)",
            )
            .bind(Id::new().to_string())
            .bind(seed.run.to_string())
            .bind(i64::try_from(index + 1).unwrap())
            .bind(seed.seq + i64::try_from(index).unwrap())
            .bind(shell_json.as_deref())
            .execute(pool)
            .await
            .unwrap();
        }
        if let Some(outcome) = &seed.outcome_json {
            sqlx::query(
                "INSERT INTO standing_firings \
                 (work_id, scheduled_at, fired_at, outcome_json, run_id) \
                 VALUES (?, ?, 0, ?, ?)",
            )
            .bind(work.to_string())
            .bind(seed.firing_scheduled_at)
            .bind(outcome)
            .bind(seed.firing_run_id.map(|id| id.to_string()))
            .execute(pool)
            .await
            .unwrap();
        }
    }

    async fn insert_fixture(pool: &sqlx::SqlitePool, fixture: &Fixture) {
        for seed in &fixture.seeds {
            insert_seed(pool, fixture.work, seed).await;
        }
    }

    async fn baseline(pool: &sqlx::SqlitePool, request: StandingBaselineRequest) -> Option<String> {
        let response = read_projection(pool, ReadRequest::StandingBaseline(request))
            .await
            .unwrap();
        response
            .standing_baseline()
            .unwrap()
            .map(|shell| shell.stdout)
    }

    #[tokio::test]
    async fn standing_baseline_filters_identity_and_orders_by_schedule_then_seq() {
        let pool = pool().await;
        let mut fixture = standing_baseline_fixture::contract_fixture();
        let mut current = fixture.seeds[0].clone();
        current.run = fixture.current_run;
        current.scheduled_at = 999;
        current.firing_scheduled_at = 3_000;
        current.legacy = true;
        current.outcome_json = Some(
            serde_json::to_string(&neha::record::StandingOutcome::Checked {
                run: fixture.current_run,
            })
            .unwrap(),
        );
        fixture.seeds.push(current);
        insert_fixture(&pool, &fixture).await;

        assert_eq!(
            baseline(&pool, fixture.request(100, false))
                .await
                .as_deref(),
            Some("same-time")
        );
        assert_eq!(
            baseline(&pool, fixture.request(50, false)).await.as_deref(),
            Some("last")
        );
        assert_eq!(
            baseline(&pool, fixture.request(100, false))
                .await
                .as_deref(),
            Some("same-time"),
            "the same Work keeps its scheduled and manual baselines separate"
        );
        let manual = standing_baseline_fixture::manual_fixture();
        insert_fixture(&pool, &manual).await;
        assert_eq!(baseline(&pool, manual.request(100, false)).await, None);
        assert_eq!(
            baseline(&pool, manual.request(100, true)).await.as_deref(),
            Some("manual")
        );
        let mut empty = standing_baseline_fixture::contract_fixture();
        empty.work = Id::new();
        assert_eq!(baseline(&pool, empty.request(100, false)).await, None);
        pool.close().await;
    }

    #[tokio::test]
    async fn standing_baseline_legacy_missing_and_malformed_rows_return_none() {
        let pool = pool().await;
        for fixture in [
            standing_baseline_fixture::legacy_fixture(),
            standing_baseline_fixture::mixed_legacy_fixture(),
            standing_baseline_fixture::malformed_fixture(false),
            standing_baseline_fixture::malformed_fixture(true),
        ] {
            insert_fixture(&pool, &fixture).await;
            assert_eq!(baseline(&pool, fixture.request(100, false)).await, None);
        }
        let mut missing_firing = standing_baseline_fixture::contract_fixture();
        missing_firing
            .seeds
            .retain(|seed| seed.outcome_json.is_none());
        insert_fixture(&pool, &missing_firing).await;
        assert_eq!(
            baseline(&pool, missing_firing.request(100, false)).await,
            None
        );
        pool.close().await;
    }
}

#[cfg(test)]
mod search_tests {
    use neha::id::Id;
    use serde_json::json;

    use super::{ReadRequest, SqliteReader, read_projection};
    use crate::schema;
    use crate::store::read::MessageSearch;
    use sqlx::sqlite::SqlitePoolOptions;
    use sqlx::{Acquire as _, Row as _};

    async fn pool() -> sqlx::SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let mut connection = pool.acquire().await.unwrap();
        schema::migrate(&mut connection).await.unwrap();
        pool
    }

    async fn messages(reader: &SqliteReader, chat: Id, query: &str) -> Vec<String> {
        read_projection(
            &reader.pool,
            ReadRequest::SearchMessages(MessageSearch {
                query: query.to_owned(),
                chats: vec![chat],
                files_only: false,
                since: None,
                until: None,
                limit: 21,
            }),
        )
        .await
        .unwrap()
        .search_messages()
        .unwrap()
        .into_iter()
        .map(|message| message.text)
        .collect()
    }

    #[tokio::test]
    async fn fts_rowid_updates_and_deletes_are_visible_to_search() {
        let pool = pool().await;
        let reader = SqliteReader { pool: pool.clone() };
        let chat = Id::new();
        let message = Id::new();
        let author = json!({"kind": "user", "id": Id::new()}).to_string();
        let rowid: i64 = {
            let mut connection = pool.acquire().await.unwrap();
            let mut transaction = connection.begin().await.unwrap();
            let rowid = sqlx::query(
                "INSERT INTO messages \
                 (message_id, chat_id, author, text, text_folded, at, seq, runs_json, \
                  mentions_json, all_bots, compacted) \
                 VALUES (?, ?, ?, 'before', 'before', 0, 1, '[]', '[]', 0, 0) \
                 RETURNING rowid",
            )
            .bind(message.to_string())
            .bind(chat.to_string())
            .bind(&author)
            .fetch_one(&mut *transaction)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
            sqlx::query(
                "INSERT INTO messages_fts(rowid, message_id, chat_id, text_folded) \
                 VALUES (?, ?, ?, 'before')",
            )
            .bind(rowid)
            .bind(message.to_string())
            .bind(chat.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
            transaction.commit().await.unwrap();
            rowid
        };
        assert_eq!(messages(&reader, chat, "before").await, ["before"]);

        {
            let mut connection = pool.acquire().await.unwrap();
            let mut transaction = connection.begin().await.unwrap();
            sqlx::query(
                "UPDATE messages SET text = 'after', text_folded = 'after' \
                 WHERE message_id = ?",
            )
            .bind(message.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
            sqlx::query("DELETE FROM messages_fts WHERE rowid = ?")
                .bind(rowid)
                .execute(&mut *transaction)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO messages_fts(rowid, message_id, chat_id, text_folded) \
                 VALUES (?, ?, ?, 'after')",
            )
            .bind(rowid)
            .bind(message.to_string())
            .bind(chat.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
            transaction.commit().await.unwrap();
        }
        assert!(messages(&reader, chat, "before").await.is_empty());
        assert_eq!(messages(&reader, chat, "after").await, ["after"]);

        {
            let mut connection = pool.acquire().await.unwrap();
            let mut transaction = connection.begin().await.unwrap();
            sqlx::query("DELETE FROM messages_fts WHERE rowid = ?")
                .bind(rowid)
                .execute(&mut *transaction)
                .await
                .unwrap();
            sqlx::query("DELETE FROM messages WHERE message_id = ?")
                .bind(message.to_string())
                .execute(&mut *transaction)
                .await
                .unwrap();
            transaction.commit().await.unwrap();
        }
        assert!(messages(&reader, chat, "after").await.is_empty());
        pool.close().await;
    }

    #[tokio::test]
    async fn schema_open_backfills_legacy_nuls_once_and_reindexes_the_same_rowid() {
        let pool = pool().await;
        let chat = Id::new();
        let message = Id::new();
        let file = Id::new();
        let author = json!({"kind": "user", "id": Id::new()}).to_string();
        let rowid: i64 = {
            let mut connection = pool.acquire().await.unwrap();
            let mut transaction = connection.begin().await.unwrap();
            let rowid = sqlx::query(
                "INSERT INTO messages \
                 (message_id, chat_id, author, text, text_folded, at, seq, runs_json, \
                  mentions_json, all_bots, compacted) \
                 VALUES (?, ?, ?, 'before' || char(0) || 'after', \
                         'before' || char(0) || 'after', 0, 1, '[]', '[]', 0, 0) \
                 RETURNING rowid",
            )
            .bind(message.to_string())
            .bind(chat.to_string())
            .bind(&author)
            .fetch_one(&mut *transaction)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
            sqlx::query(
                "INSERT INTO messages_fts(rowid, message_id, chat_id, text_folded) \
                 VALUES (?, ?, ?, 'before' || char(0) || 'after')",
            )
            .bind(rowid)
            .bind(message.to_string())
            .bind(chat.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO files \
                 (file_id, chat_id, name, name_folded, media_type, sha256, size, author, at, seq) \
                 VALUES (?, ?, 'legacy.txt', 'legacy' || char(0) || 'name.txt', \
                         'text/plain', ?, 1, ?, 0, 2)",
            )
            .bind(file.to_string())
            .bind(chat.to_string())
            .bind("a".repeat(64))
            .bind(&author)
            .execute(&mut *transaction)
            .await
            .unwrap();
            sqlx::query("DELETE FROM meta WHERE key = 'search_fold_nul_backfill_v1'")
                .execute(&mut *transaction)
                .await
                .unwrap();
            transaction.commit().await.unwrap();
            rowid
        };

        let mut connection = pool.acquire().await.unwrap();
        schema::migrate(&mut connection).await.unwrap();
        schema::migrate(&mut connection).await.unwrap();
        let stored: (String, String) =
            sqlx::query_as("SELECT text, text_folded FROM messages WHERE message_id = ?")
                .bind(message.to_string())
                .fetch_one(&mut *connection)
                .await
                .unwrap();
        assert_eq!(
            stored,
            ("before\0after".to_owned(), "before\u{fffd}after".to_owned())
        );
        let indexed: (i64, String) =
            sqlx::query_as("SELECT rowid, text_folded FROM messages_fts WHERE message_id = ?")
                .bind(message.to_string())
                .fetch_one(&mut *connection)
                .await
                .unwrap();
        assert_eq!(indexed, (rowid, "before\u{fffd}after".to_owned()));
        let name_folded: String =
            sqlx::query_scalar("SELECT name_folded FROM files WHERE file_id = ?")
                .bind(file.to_string())
                .fetch_one(&mut *connection)
                .await
                .unwrap();
        assert_eq!(name_folded, "legacy\u{fffd}name.txt");
        let marker: String =
            sqlx::query_scalar("SELECT value FROM meta WHERE key = 'search_fold_nul_backfill_v1'")
                .fetch_one(&mut *connection)
                .await
                .unwrap();
        assert_eq!(marker, "1");

        // The marker makes later opens skip the folded-column scans entirely.
        sqlx::query(
            "UPDATE messages SET text_folded = 'before' || char(0) || 'after' \
             WHERE message_id = ?",
        )
        .bind(message.to_string())
        .execute(&mut *connection)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE files SET name_folded = 'legacy' || char(0) || 'name.txt' \
             WHERE file_id = ?",
        )
        .bind(file.to_string())
        .execute(&mut *connection)
        .await
        .unwrap();
        schema::migrate(&mut connection).await.unwrap();
        let skipped: (String, String) = sqlx::query_as(
            "SELECT (SELECT text_folded FROM messages WHERE message_id = ?), \
                    (SELECT name_folded FROM files WHERE file_id = ?)",
        )
        .bind(message.to_string())
        .bind(file.to_string())
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(
            skipped,
            ("before\0after".to_owned(), "legacy\0name.txt".to_owned())
        );
        drop(connection);
        pool.close().await;
    }

    #[tokio::test]
    async fn search_explain_uses_fts_and_conversation_indexes() {
        let pool = pool().await;
        let mut connection = pool.acquire().await.unwrap();
        let rows = sqlx::query(
            "EXPLAIN QUERY PLAN SELECT message_id FROM messages \
             WHERE chat_id = ? AND instr(text_folded, ?) > 0 ORDER BY seq DESC LIMIT ?",
        )
        .bind(Id::new().to_string())
        .bind("x")
        .bind(21_i64)
        .fetch_all(&mut *connection)
        .await
        .unwrap();
        let plan = rows
            .iter()
            .map(|row| row.get::<String, _>("detail"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(plan.contains("messages_chat_seq"), "{plan}");
        assert!(!plan.contains("USE TEMP B-TREE"), "{plan}");

        let rows = sqlx::query(
            "EXPLAIN QUERY PLAN SELECT message_id FROM messages \
             WHERE rowid IN (SELECT rowid FROM messages_fts \
                             WHERE messages_fts MATCH ?) \
               AND instr(text_folded, ?) > 0 AND chat_id = ? \
             ORDER BY seq DESC LIMIT ?",
        )
        .bind("\"abc\"")
        .bind("abc")
        .bind(Id::new().to_string())
        .bind(21_i64)
        .fetch_all(&mut *connection)
        .await
        .unwrap();
        let plan = rows
            .iter()
            .map(|row| row.get::<String, _>("detail"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(plan.contains("messages_fts"), "{plan}");

        let rows = sqlx::query(
            "EXPLAIN QUERY PLAN SELECT message_id FROM messages \
             WHERE chat_id = ? AND file_id = ? ORDER BY seq ASC LIMIT 1",
        )
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .fetch_all(&mut *connection)
        .await
        .unwrap();
        let plan = rows
            .iter()
            .map(|row| row.get::<String, _>("detail"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(plan.contains("messages_chat_file_seq"), "{plan}");
        assert!(!plan.contains("USE TEMP B-TREE"), "{plan}");
        drop(connection);
        pool.close().await;
    }
}

#[cfg(test)]
mod preload_tests {
    use neha::id::Id;
    use neha::seq::Seq;
    use serde_json::json;
    use sqlx::sqlite::SqlitePoolOptions;

    use super::{ReadBackend, SqliteReader};
    use crate::projection::RunScope;
    use crate::schema;
    use crate::store::preload::{PRELOAD_CHUNK, PreloadError, PreloadRequest};
    use neha_record::state::ReadSet;
    use std::collections::BTreeSet;

    const _: () = assert!(
        PRELOAD_CHUNK < 999,
        "a chunk must fit SQLite's variable cap"
    );

    async fn pool() -> sqlx::SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let mut connection = pool.acquire().await.unwrap();
        schema::migrate(&mut connection).await.unwrap();
        drop(connection);
        pool
    }

    async fn insert_markers(pool: &sqlx::SqlitePool, cursor: Option<&str>, manifest: Option<&str>) {
        for (key, value) in [
            ("projection_seq", cursor),
            ("hot_state_manifest_version", manifest),
        ] {
            if let Some(value) = value {
                sqlx::query(
                    "INSERT INTO meta (key, value) VALUES (?, ?) \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                )
                .bind(key)
                .bind(value)
                .execute(pool)
                .await
                .unwrap();
            }
        }
    }

    async fn insert_file(pool: &sqlx::SqlitePool, file: Id, chat: Id, at: i64) {
        sqlx::query(
            "INSERT INTO file_scopes \
             (chat_id, file_id, name, name_folded, media_type, sha256, size, author, \
              acting_id, at, seq) \
             VALUES (?, ?, 'report.csv', 'report.csv', 'text/csv', ?, 1, ?, NULL, 0, ?)",
        )
        .bind(chat.to_string())
        .bind(file.to_string())
        .bind("a".repeat(64))
        .bind(json!({"kind": "user", "id": Id::new()}).to_string())
        .bind(at)
        .execute(pool)
        .await
        .unwrap();
    }

    fn request(
        expected: i64,
        ids: impl IntoIterator<Item = Id>,
        scopes: impl IntoIterator<Item = Id>,
        pairs: &[(Id, Id)],
    ) -> PreloadRequest {
        let mut read_set = ReadSet::default();
        for (file, chat) in pairs {
            read_set.insert_file(*file, *chat);
        }
        PreloadRequest {
            expected_seq: Seq::from_i64(expected).unwrap(),
            file_ids: ids.into_iter().collect(),
            file_scopes: scopes.into_iter().collect(),
            read_set,
            run_scopes: Vec::new(),
            ..PreloadRequest::default()
        }
    }

    fn run_request(expected: i64, scopes: Vec<RunScope>) -> PreloadRequest {
        PreloadRequest {
            expected_seq: Seq::from_i64(expected).unwrap(),
            file_ids: BTreeSet::new(),
            file_scopes: BTreeSet::new(),
            read_set: ReadSet::default(),
            run_scopes: scopes,
            ..PreloadRequest::default()
        }
    }

    async fn insert_run(
        pool: &sqlx::SqlitePool,
        run: Id,
        chat: Id,
        bot: Id,
        status: &str,
        seq: i64,
    ) {
        sqlx::query(
            "INSERT INTO runs (\
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                 usage_cache_write, usage_output, usage_reasoning, steps_json, \
                 plan_json, delivered\
             ) VALUES (?, ?, ?, ?, ?, ?, 'user', 0, ?, ?, 0, 0, 0, 0, 0, 0, 0, '[]', \
                       '[]', 0)",
        )
        .bind(run.to_string())
        .bind(chat.to_string())
        .bind(bot.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(status)
        .bind(seq)
        .execute(pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn preload_names_the_runs_and_active_runs_each_cascade_scope_removes() {
        let pool = pool().await;
        insert_markers(
            &pool,
            Some("5"),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
        )
        .await;
        let (bot, other_bot) = (Id::new(), Id::new());
        let (chat_a, chat_b, other_chat) = (Id::new(), Id::new(), Id::new());
        let (bot_run, foreign_run, chat_run, unrelated) =
            (Id::new(), Id::new(), Id::new(), Id::new());
        insert_run(&pool, bot_run, other_chat, bot, "running", 1).await;
        insert_run(&pool, foreign_run, chat_a, other_bot, "running", 2).await;
        insert_run(&pool, chat_run, chat_b, bot, "waiting", 3).await;
        insert_run(&pool, unrelated, other_chat, other_bot, "running", 4).await;

        let reader = SqliteReader { pool: pool.clone() };
        let scope = RunScope::Bot {
            bot,
            chats: vec![chat_a, chat_b],
        };
        let batch = reader
            .preload(run_request(5, vec![scope.clone()]))
            .await
            .unwrap();
        assert_eq!(
            batch.run_ids.get(&scope),
            Some(&BTreeSet::from([bot_run, foreign_run, chat_run]))
        );
        // Only the Bot's own active Runs may refuse the deletion. The
        // foreign Bot's active Run in its private Chat is removed with the
        // Chat but never guards it.
        assert_eq!(
            batch.active_run_ids.get(&scope),
            Some(&BTreeSet::from([bot_run, chat_run]))
        );
        assert!(
            !batch
                .active_run_ids
                .get(&scope)
                .is_some_and(|active| active.contains(&foreign_run))
        );

        let chat_scope = RunScope::Chats(vec![chat_a]);
        let batch = reader
            .preload(run_request(5, vec![chat_scope.clone()]))
            .await
            .unwrap();
        assert_eq!(
            batch.run_ids.get(&chat_scope),
            Some(&BTreeSet::from([foreign_run]))
        );
        // A Chat scope feeds no activity guard.
        assert!(!batch.active_run_ids.contains_key(&chat_scope));

        let empty_scope = RunScope::Bot {
            bot: Id::new(),
            chats: Vec::new(),
        };
        let batch = reader
            .preload(run_request(5, vec![empty_scope.clone()]))
            .await
            .unwrap();
        assert_eq!(batch.run_ids.get(&empty_scope), Some(&BTreeSet::new()));
        assert_eq!(
            batch.active_run_ids.get(&empty_scope),
            Some(&BTreeSet::new())
        );
    }

    #[tokio::test]
    async fn preload_chunks_run_scopes_over_more_chats_than_one_statement() {
        let pool = pool().await;
        insert_markers(
            &pool,
            Some("9"),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
        )
        .await;
        let (bot, decoy_chat) = (Id::new(), Id::new());
        let chats = (0..PRELOAD_CHUNK * 2 + 1)
            .map(|_| Id::new())
            .collect::<Vec<_>>();
        // The target Run sits in the last Chat chunk, so a reader that only
        // bound one statement would never see it.
        let target_chat = *chats.last().expect("Chat chunks");
        let target = Id::new();
        insert_run(&pool, target, target_chat, bot, "running", 1).await;
        let decoy = Id::new();
        insert_run(&pool, decoy, decoy_chat, bot, "running", 2).await;

        let reader = SqliteReader { pool: pool.clone() };
        let scope = RunScope::Chats(chats);
        let batch = reader
            .preload(run_request(9, vec![scope.clone()]))
            .await
            .unwrap();
        assert_eq!(batch.run_ids.get(&scope), Some(&BTreeSet::from([target])));
        assert!(!batch.active_run_ids.contains_key(&scope));
    }

    #[tokio::test]
    async fn preload_reads_ids_and_complete_scopes_from_one_snapshot() {
        let pool = pool().await;
        insert_markers(
            &pool,
            Some("5"),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
        )
        .await;
        let (chat_a, chat_b) = (Id::new(), Id::new());
        let (by_id, by_scope, shared) = (Id::new(), Id::new(), Id::new());
        insert_file(&pool, by_id, chat_a, 1).await;
        insert_file(&pool, by_scope, chat_a, 2).await;
        insert_file(&pool, shared, chat_b, 3).await;

        let reader = SqliteReader { pool: pool.clone() };
        let batch = reader
            .preload(request(
                5,
                [by_id, shared, Id::new()],
                [chat_a],
                &[(by_id, chat_a), (shared, chat_b)],
            ))
            .await
            .unwrap();

        assert_eq!(batch.watermark, Seq::from_i64(5).unwrap());
        assert_eq!(batch.complete_file_scopes, [chat_a].into_iter().collect());
        assert_eq!(batch.files.len(), 3);
        assert_eq!(batch.files.get_keyed(&(by_id, chat_a)).unwrap().id, by_id);
        assert_eq!(
            batch.files.get_keyed(&(by_scope, chat_a)).unwrap().id,
            by_scope
        );
        assert_eq!(batch.files.get_keyed(&(shared, chat_b)).unwrap().id, shared);
        assert!(batch.read_set.allows_file(by_id, chat_a));
        assert!(batch.read_set.allows_file(by_scope, chat_a));
        assert!(batch.read_set.allows_file(shared, chat_b));
    }

    #[tokio::test]
    async fn preload_reads_both_conversations_of_one_file_id() {
        let pool = pool().await;
        insert_markers(
            &pool,
            Some("5"),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
        )
        .await;
        let (chat_a, chat_b) = (Id::new(), Id::new());
        let file = Id::new();
        insert_file(&pool, file, chat_a, 1).await;
        insert_file(&pool, file, chat_b, 2).await;

        let reader = SqliteReader { pool: pool.clone() };
        let batch = reader
            .preload(request(5, [file], [], &[(file, chat_a), (file, chat_b)]))
            .await
            .unwrap();
        assert_eq!(batch.files.len(), 2);
        assert_eq!(batch.files.get_keyed(&(file, chat_a)).unwrap().chat, chat_a);
        assert_eq!(batch.files.get_keyed(&(file, chat_b)).unwrap().chat, chat_b);
    }

    #[tokio::test]
    async fn preload_reports_a_missing_file_as_absent_not_unloaded() {
        let pool = pool().await;
        insert_markers(
            &pool,
            Some("5"),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
        )
        .await;
        let (chat, file) = (Id::new(), Id::new());
        let reader = SqliteReader { pool: pool.clone() };

        let batch = reader
            .preload(request(5, [file], [chat], &[(file, chat)]))
            .await
            .unwrap();
        assert!(batch.files.is_empty());
        assert_eq!(batch.complete_file_scopes, [chat].into_iter().collect());
        assert!(batch.read_set.allows_file(file, chat));
    }

    #[tokio::test]
    async fn preload_reports_a_stale_projection_without_reading_files() {
        let pool = pool().await;
        insert_markers(
            &pool,
            Some("7"),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
        )
        .await;
        insert_file(&pool, Id::new(), Id::new(), 1).await;

        let reader = SqliteReader { pool: pool.clone() };
        let batch = reader
            .preload(request(5, [Id::new()], [Id::new()], &[]))
            .await
            .unwrap();
        assert_eq!(batch.watermark, Seq::from_i64(7).unwrap());
        assert!(batch.files.is_empty());
        assert!(batch.complete_file_scopes.is_empty());
    }

    #[tokio::test]
    async fn preload_fails_closed_without_a_projection_cursor() {
        let pool = pool().await;
        insert_markers(
            &pool,
            None,
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
        )
        .await;
        let reader = SqliteReader { pool: pool.clone() };
        let error = reader
            .preload(request(0, [Id::new()], [], &[]))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("projection cursor"), "{error}");
    }

    #[tokio::test]
    async fn preload_refuses_a_manifest_that_predates_file_scopes() {
        let pool = pool().await;
        insert_markers(&pool, Some("5"), Some("2")).await;
        insert_file(&pool, Id::new(), Id::new(), 1).await;
        let reader = SqliteReader { pool: pool.clone() };
        let error = reader
            .preload(request(5, [Id::new()], [], &[]))
            .await
            .unwrap_err();
        assert!(
            matches!(error, PreloadError::Untrusted),
            "expected an untrusted manifest, got {error}"
        );
    }

    #[tokio::test]
    async fn preload_chunks_more_ids_than_one_statement() {
        let pool = pool().await;
        insert_markers(
            &pool,
            Some("9"),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
        )
        .await;
        let chat = Id::new();
        let count = PRELOAD_CHUNK * 2 + 1;
        let mut ids = Vec::with_capacity(count);
        for index in 0..count {
            let id = Id::new();
            insert_file(&pool, id, chat, index as i64 + 1).await;
            ids.push(id);
        }

        let pairs = ids.iter().map(|id| (*id, chat)).collect::<Vec<_>>();
        let reader = SqliteReader { pool: pool.clone() };
        let batch = reader
            .preload(request(9, [], [chat], &pairs))
            .await
            .unwrap();
        assert_eq!(batch.files.len(), count);
        assert_eq!(batch.complete_file_scopes, [chat].into_iter().collect());
        assert_eq!(count, 1_001);
    }

    #[tokio::test]
    async fn preload_point_reads_only_the_requested_conversation() {
        let pool = pool().await;
        insert_markers(
            &pool,
            Some("5"),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
        )
        .await;
        let (chat_a, unrelated_chat) = (Id::new(), Id::new());
        let file = Id::new();
        insert_file(&pool, file, chat_a, 1).await;
        // A row in another Conversation for the same File ID is not part of
        // this point read and must not be connected to it.
        insert_file(&pool, file, unrelated_chat, 2).await;

        let reader = SqliteReader { pool: pool.clone() };
        let batch = reader
            .preload(request(5, [], [], &[(file, chat_a)]))
            .await
            .unwrap();
        assert_eq!(batch.files.len(), 1);
        assert!(batch.files.get_keyed(&(file, chat_a)).is_some());
        assert!(batch.files.get_keyed(&(file, unrelated_chat)).is_none());
        assert!(batch.complete_file_scopes.is_empty());
        assert!(batch.read_set.allows_file(file, chat_a));
        assert!(!batch.read_set.allows_file(file, unrelated_chat));
    }
}

#[cfg(test)]
mod runtime_read_tests {
    use neha::id::Id;
    use neha::seq::Seq;
    use serde_json::json;
    use sqlx::Row as _;
    use sqlx::sqlite::SqlitePoolOptions;

    use super::{ReadRequest, read_projection};
    use crate::schema;
    use crate::store::read::{
        CompletionTaskIds, DeliveryContextQuery, LaneRunQuery, PendingDeliveryQuery,
        QueuePlaceQuery,
    };

    async fn pool() -> sqlx::SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let mut connection = pool.acquire().await.unwrap();
        schema::migrate(&mut connection).await.unwrap();
        pool
    }

    struct RunSeed {
        chat: Id,
        thread: Option<Id>,
        bot: Id,
        acting: Id,
        origin: &'static str,
        status: &'static str,
        subagent: bool,
        delivered: bool,
        seq: i64,
    }

    impl RunSeed {
        fn main(chat: Id, thread: Option<Id>, bot: Id, acting: Id, seq: i64) -> Self {
            Self {
                chat,
                thread,
                bot,
                acting,
                origin: "user",
                status: "succeeded",
                subagent: false,
                delivered: false,
                seq,
            }
        }

        fn child(chat: Id, thread: Option<Id>, bot: Id, acting: Id, seq: i64) -> Self {
            Self {
                origin: "subagent",
                subagent: true,
                ..Self::main(chat, thread, bot, acting, seq)
            }
        }
    }

    async fn insert_run(pool: &sqlx::SqlitePool, run: Id, seed: &RunSeed) {
        sqlx::query(
            "INSERT INTO runs (\
                 run_id, chat_id, thread_id, bot_id, acting_id, command_id, message_id, \
                 origin, quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
                 usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
                 steps_json, plan_json, subagent, delivered\
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, 0, 0, 0, 0, 0, 0, 0, \
                       '[]', '[]', ?, ?)",
        )
        .bind(run.to_string())
        .bind(seed.chat.to_string())
        .bind(seed.thread.map(|thread| thread.to_string()))
        .bind(seed.bot.to_string())
        .bind(seed.acting.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(seed.origin)
        .bind(seed.status)
        .bind(seed.seq)
        .bind(seed.subagent.then(|| Id::new().to_string()))
        .bind(i64::from(seed.delivered))
        .execute(pool)
        .await
        .unwrap();
    }

    async fn insert_cursor(
        pool: &sqlx::SqlitePool,
        chat: Id,
        message: Id,
        seq: i64,
        thread: Option<Id>,
        bot: Option<Id>,
    ) {
        sqlx::query(
            "INSERT INTO messages \
             (message_id, chat_id, thread_id, author, text, text_folded, at, seq, \
              runs_json, mentions_json, all_bots, compacted, bot_id) \
             VALUES (?, ?, ?, '{}', '', '', 0, ?, '[]', '[]', 0, 0, ?)",
        )
        .bind(message.to_string())
        .bind(chat.to_string())
        .bind(thread.map(|thread| thread.to_string()))
        .bind(seq)
        .bind(bot.map(|bot| bot.to_string()))
        .execute(pool)
        .await
        .unwrap();
    }

    /// Inserts a Run whose anchor Message lives in `messages`.
    async fn insert_anchored_run(
        pool: &sqlx::SqlitePool,
        thread: Option<Id>,
        run: Id,
        seed: RunSeed,
    ) {
        let message = Id::new();
        insert_cursor(pool, seed.chat, message, seed.seq, thread, Some(seed.bot)).await;
        insert_run(pool, run, &seed).await;
        sqlx::query("UPDATE runs SET message_id = ? WHERE run_id = ?")
            .bind(message.to_string())
            .bind(run.to_string())
            .execute(pool)
            .await
            .unwrap();
    }

    async fn insert_task(
        pool: &sqlx::SqlitePool,
        task: Id,
        group: Id,
        state: &str,
        active_run: Option<Id>,
        needs: &[Id],
        seq: i64,
    ) {
        sqlx::query(
            "INSERT INTO tasks (\
                 task_id, group_id, root_message_id, thread_id, owner_id, state, \
                 active_run_id, created, changed_seq, tags_json, needs_json\
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, '[]', ?)",
        )
        .bind(task.to_string())
        .bind(group.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(state)
        .bind(active_run.map(|run| run.to_string()))
        .bind(seq)
        .bind(seq)
        .bind(json!(needs.iter().map(Id::to_string).collect::<Vec<_>>()).to_string())
        .execute(pool)
        .await
        .unwrap();
    }

    async fn insert_question(
        pool: &sqlx::SqlitePool,
        question: Id,
        chat: Id,
        decision: bool,
        expired: bool,
        closed: bool,
        seq: i64,
    ) {
        sqlx::query(
            "INSERT INTO questions (\
                 question_id, message_id, run_id, chat_id, bot_id, acting_id, step, call, \
                 input_json, decision_json, expired, closed, seq\
             ) VALUES (?, ?, ?, ?, ?, ?, 0, 'call', '{}', ?, ?, ?, ?)",
        )
        .bind(question.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(chat.to_string())
        .bind(Id::new().to_string())
        .bind(Id::new().to_string())
        .bind(decision.then(|| json!({"kind": "answered", "text": "yes"}).to_string()))
        .bind(i64::from(expired))
        .bind(i64::from(closed))
        .bind(seq)
        .execute(pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn pending_deliveries_keep_only_terminal_unread_runs_of_their_scope() {
        let pool = pool().await;
        let (chat, other_chat) = (Id::new(), Id::new());
        let bot = Id::new();
        let (acting, other_acting) = (Id::new(), Id::new());
        let (thread, other_thread) = (Id::new(), Id::new());
        let succeeded = Id::new();
        let failed = Id::new();
        let cancelled = Id::new();
        let delivered = Id::new();
        let running = Id::new();
        let other_thread_run = Id::new();
        let other_acting_run = Id::new();
        let other_bot_run = Id::new();
        let main = Id::new();
        let chat_level = Id::new();

        insert_run(
            &pool,
            succeeded,
            &RunSeed::child(chat, Some(thread), bot, acting, 1),
        )
        .await;
        insert_run(
            &pool,
            failed,
            &RunSeed {
                status: "failed",
                ..RunSeed::child(chat, Some(thread), bot, acting, 2)
            },
        )
        .await;
        insert_run(
            &pool,
            cancelled,
            &RunSeed {
                status: "cancelled",
                ..RunSeed::child(chat, Some(thread), bot, acting, 3)
            },
        )
        .await;
        insert_run(
            &pool,
            delivered,
            &RunSeed {
                delivered: true,
                ..RunSeed::child(chat, Some(thread), bot, acting, 4)
            },
        )
        .await;
        insert_run(
            &pool,
            running,
            &RunSeed {
                status: "running",
                ..RunSeed::child(chat, Some(thread), bot, acting, 5)
            },
        )
        .await;
        insert_run(
            &pool,
            other_thread_run,
            &RunSeed::child(chat, Some(other_thread), bot, acting, 6),
        )
        .await;
        insert_run(
            &pool,
            other_acting_run,
            &RunSeed::child(chat, Some(thread), bot, other_acting, 7),
        )
        .await;
        insert_run(
            &pool,
            other_bot_run,
            &RunSeed::child(chat, Some(thread), Id::new(), acting, 8),
        )
        .await;
        insert_run(
            &pool,
            main,
            &RunSeed::main(chat, Some(thread), bot, acting, 9),
        )
        .await;
        insert_run(
            &pool,
            chat_level,
            &RunSeed::child(other_chat, None, bot, acting, 10),
        )
        .await;

        let scoped = read_projection(
            &pool,
            ReadRequest::PendingDeliveries(PendingDeliveryQuery {
                bot,
                chat: Some(chat),
                acting: Some(acting),
                cancelled: true,
            }),
        )
        .await
        .unwrap()
        .pending_deliveries()
        .unwrap();
        // The Thread a delivery belongs to is resolved from the anchor
        // Message on Hot, so the projection read returns every Thread.
        assert_eq!(
            scoped.iter().map(|run| run.id).collect::<Vec<_>>(),
            [succeeded, failed, cancelled, other_thread_run]
        );
        // The queue never wakes for a stopped Subagent, so its read excludes
        // the cancelled child and cannot let it claim its scope.
        let waking = read_projection(
            &pool,
            ReadRequest::PendingDeliveries(PendingDeliveryQuery {
                bot,
                chat: Some(chat),
                acting: Some(acting),
                cancelled: false,
            }),
        )
        .await
        .unwrap()
        .pending_deliveries()
        .unwrap();
        assert_eq!(
            waking.iter().map(|run| run.id).collect::<Vec<_>>(),
            [succeeded, failed, other_thread_run]
        );

        let bot_wide = read_projection(
            &pool,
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
            bot_wide.iter().map(|run| run.id).collect::<Vec<_>>(),
            [
                succeeded,
                failed,
                cancelled,
                other_thread_run,
                other_acting_run,
                chat_level
            ]
        );

        let empty = read_projection(
            &pool,
            ReadRequest::PendingDeliveries(PendingDeliveryQuery {
                bot: Id::new(),
                chat: None,
                acting: None,
                cancelled: true,
            }),
        )
        .await
        .unwrap()
        .pending_deliveries()
        .unwrap();
        assert!(empty.is_empty());
        pool.close().await;
    }

    #[tokio::test]
    async fn active_run_count_counts_only_queued_and_running_main_runs() {
        let pool = pool().await;
        let chat = Id::new();
        let bot = Id::new();
        let acting = Id::new();
        for (status, subagent) in [
            ("queued", false),
            ("running", false),
            ("waiting", false),
            ("succeeded", false),
            ("running", true),
        ] {
            insert_run(
                &pool,
                Id::new(),
                &RunSeed {
                    status,
                    subagent,
                    ..RunSeed::main(chat, None, bot, acting, 1)
                },
            )
            .await;
        }
        insert_run(
            &pool,
            Id::new(),
            &RunSeed {
                status: "running",
                ..RunSeed::main(chat, None, Id::new(), acting, 2)
            },
        )
        .await;

        let count = read_projection(&pool, ReadRequest::ActiveRunCount { bot })
            .await
            .unwrap()
            .active_run_count()
            .unwrap();
        assert_eq!(count, 2);
        let unknown = read_projection(&pool, ReadRequest::ActiveRunCount { bot: Id::new() })
            .await
            .unwrap()
            .active_run_count()
            .unwrap();
        assert_eq!(unknown, 0);
        pool.close().await;
    }

    #[tokio::test]
    async fn lane_runs_name_the_earliest_queued_run_and_a_working_subagent_lane() {
        let pool = pool().await;
        let (bot, other_bot) = (Id::new(), Id::new());
        let (chat, acting) = (Id::new(), Id::new());
        let (subagent, other_subagent) = (Id::new(), Id::new());
        let (earliest, later, running) = (Id::new(), Id::new(), Id::new());
        insert_run(
            &pool,
            running,
            &RunSeed {
                status: "running",
                ..RunSeed::main(chat, None, bot, acting, 1)
            },
        )
        .await;
        insert_run(
            &pool,
            later,
            &RunSeed {
                status: "queued",
                ..RunSeed::main(chat, None, bot, acting, 7)
            },
        )
        .await;
        insert_run(
            &pool,
            earliest,
            &RunSeed {
                status: "queued",
                ..RunSeed::main(chat, None, bot, acting, 3)
            },
        )
        .await;
        // Another Bot's earlier Run and another Subagent's Run never enter
        // this lane's answer.
        insert_run(
            &pool,
            Id::new(),
            &RunSeed {
                status: "queued",
                ..RunSeed::main(chat, None, other_bot, acting, 0)
            },
        )
        .await;
        let other_child = Id::new();
        insert_run(
            &pool,
            other_child,
            &RunSeed {
                status: "queued",
                ..RunSeed::child(chat, None, bot, acting, 5)
            },
        )
        .await;
        sqlx::query("UPDATE runs SET subagent = ? WHERE run_id = ?")
            .bind(other_subagent.to_string())
            .bind(other_child.to_string())
            .execute(&pool)
            .await
            .unwrap();

        let main = read_projection(
            &pool,
            ReadRequest::LaneRuns(LaneRunQuery {
                bot,
                subagent: None,
            }),
        )
        .await
        .unwrap()
        .lane_runs()
        .unwrap();
        assert_eq!(main.queued, Some(earliest));
        assert!(
            main.active_run.is_none(),
            "a Main lane never blocks its own queue"
        );

        let other = read_projection(
            &pool,
            ReadRequest::LaneRuns(LaneRunQuery {
                bot,
                subagent: Some(other_subagent),
            }),
        )
        .await
        .unwrap()
        .lane_runs()
        .unwrap();
        assert_eq!(other.queued, Some(other_child));
        assert!(other.active_run.is_none());

        // The lane's own earlier Run blocks a follow-up: the child never works
        // two turns at once.
        let blocked_child = Id::new();
        insert_run(
            &pool,
            blocked_child,
            &RunSeed {
                status: "running",
                ..RunSeed::child(chat, None, bot, acting, 9)
            },
        )
        .await;
        sqlx::query("UPDATE runs SET subagent = ? WHERE run_id = ?")
            .bind(subagent.to_string())
            .bind(blocked_child.to_string())
            .execute(&pool)
            .await
            .unwrap();
        let blocked = read_projection(
            &pool,
            ReadRequest::LaneRuns(LaneRunQuery {
                bot,
                subagent: Some(subagent),
            }),
        )
        .await
        .unwrap()
        .lane_runs()
        .unwrap();
        assert!(blocked.queued.is_none());
        assert_eq!(blocked.active_run, Some(blocked_child));

        let active_subagents = read_projection(&pool, ReadRequest::ActiveSubagentRuns { bot })
            .await
            .unwrap()
            .active_subagent_runs()
            .unwrap();
        assert_eq!(
            active_subagents
                .iter()
                .map(|entry| (entry.run, entry.subagent))
                .collect::<Vec<_>>(),
            vec![(other_child, other_subagent), (blocked_child, subagent)]
        );
        assert!(
            read_projection(&pool, ReadRequest::ActiveSubagentRuns { bot: Id::new() },)
                .await
                .unwrap()
                .active_subagent_runs()
                .unwrap()
                .is_empty()
        );

        let empty = read_projection(
            &pool,
            ReadRequest::LaneRuns(LaneRunQuery {
                bot: Id::new(),
                subagent: None,
            }),
        )
        .await
        .unwrap()
        .lane_runs()
        .unwrap();
        assert!(empty.queued.is_none());
        assert!(empty.active_run.is_none());
        pool.close().await;
    }

    #[tokio::test]
    async fn queue_place_counts_only_the_earlier_active_main_runs() {
        let pool = pool().await;
        let (bot, other_bot) = (Id::new(), Id::new());
        let (chat, acting) = (Id::new(), Id::new());
        for (status, seq) in [
            ("running", 1),
            ("waiting", 2),
            ("queued", 4),
            ("succeeded", 6),
        ] {
            insert_run(
                &pool,
                Id::new(),
                &RunSeed {
                    status,
                    ..RunSeed::main(chat, None, bot, acting, seq)
                },
            )
            .await;
        }
        insert_run(
            &pool,
            Id::new(),
            &RunSeed::child(chat, None, bot, acting, 0),
        )
        .await;
        insert_run(
            &pool,
            Id::new(),
            &RunSeed::main(chat, None, other_bot, acting, 0),
        )
        .await;

        let place = |bot: Id, before: i64| {
            read_projection(
                &pool,
                ReadRequest::QueuePlace(QueuePlaceQuery {
                    bot,
                    before: Seq::from_i64(before).unwrap(),
                }),
            )
        };
        // A Running Run holds a place; a Waiting Run and a Subagent Run do not.
        assert_eq!(place(bot, 5).await.unwrap().queue_place().unwrap(), 3);
        assert_eq!(place(bot, 1).await.unwrap().queue_place().unwrap(), 1);
        assert_eq!(place(Id::new(), 0).await.unwrap().queue_place().unwrap(), 1);
        pool.close().await;
    }

    #[tokio::test]
    async fn delivery_context_reads_the_thread_scope_and_the_cursor_budget() {
        let pool = pool().await;
        let (bot, other_bot) = (Id::new(), Id::new());
        let (chat, other_chat) = (Id::new(), Id::new());
        let (acting, other_acting) = (Id::new(), Id::new());
        let (thread, other_thread) = (Id::new(), Id::new());
        // The Thread's latest human Message is at seq 10; a later Bot Message
        // at seq 20 carries `bot_id` and does not reset the human cursor.
        insert_cursor(&pool, chat, Id::new(), 10, Some(thread), None).await;
        insert_cursor(&pool, chat, Id::new(), 20, Some(thread), Some(bot)).await;

        // Active main Runs in `(bot, chat, acting)` are returned for Hot
        // point-read verification; another acting User or Bot is excluded.
        let working_in_thread = Id::new();
        let working_other_thread = Id::new();
        let working_other_acting = Id::new();
        insert_anchored_run(
            &pool,
            Some(thread),
            working_in_thread,
            RunSeed {
                status: "running",
                ..RunSeed::main(chat, Some(thread), bot, acting, 9)
            },
        )
        .await;
        insert_anchored_run(
            &pool,
            Some(other_thread),
            working_other_thread,
            RunSeed {
                status: "running",
                ..RunSeed::main(chat, Some(other_thread), bot, acting, 13)
            },
        )
        .await;
        insert_anchored_run(
            &pool,
            Some(thread),
            working_other_acting,
            RunSeed {
                status: "running",
                ..RunSeed::main(chat, Some(thread), bot, other_acting, 9)
            },
        )
        .await;

        // Deliveries after the User cursor count toward the budget: 12, 15,
        // and the queued 18. The delivery at 8 precedes the User Message, the
        // other Bot's delivery never counts, and the other Thread's delivery
        // belongs to a different scope.
        for (seq, status) in [(8, "succeeded"), (12, "succeeded"), (15, "succeeded")] {
            insert_anchored_run(
                &pool,
                Some(thread),
                Id::new(),
                RunSeed {
                    origin: "subagent_delivery",
                    status,
                    ..RunSeed::main(chat, Some(thread), bot, acting, seq)
                },
            )
            .await;
        }
        // An anchor Message in `chat` resolves its own Thread (`thread`)
        // independently of messages in `other_chat`.
        let queued_delivery = Id::new();
        let repeated_anchor = Id::new();
        insert_cursor(&pool, chat, repeated_anchor, 17, Some(thread), Some(bot)).await;
        insert_cursor(
            &pool,
            other_chat,
            Id::new(),
            22,
            Some(other_thread),
            Some(bot),
        )
        .await;
        insert_run(
            &pool,
            queued_delivery,
            &RunSeed {
                origin: "subagent_delivery",
                status: "queued",
                ..RunSeed::main(chat, Some(thread), bot, acting, 18)
            },
        )
        .await;
        sqlx::query("UPDATE runs SET message_id = ? WHERE run_id = ?")
            .bind(repeated_anchor.to_string())
            .bind(queued_delivery.to_string())
            .execute(&pool)
            .await
            .unwrap();

        insert_anchored_run(
            &pool,
            Some(thread),
            Id::new(),
            RunSeed {
                origin: "subagent_delivery",
                ..RunSeed::main(chat, Some(thread), other_bot, acting, 30)
            },
        )
        .await;
        insert_anchored_run(
            &pool,
            Some(other_thread),
            Id::new(),
            RunSeed {
                origin: "subagent_delivery",
                ..RunSeed::main(chat, Some(other_thread), bot, acting, 30)
            },
        )
        .await;
        let queued_user = Id::new();
        insert_anchored_run(
            &pool,
            Some(thread),
            queued_user,
            RunSeed {
                origin: "user",
                status: "queued",
                ..RunSeed::main(chat, Some(thread), bot, acting, 19)
            },
        )
        .await;
        // A delivery whose anchor Message has no Thread (or no cursor row at
        // all) belongs to the private Chat line, matching Hot `State::message`.
        insert_anchored_run(
            &pool,
            None,
            Id::new(),
            RunSeed {
                origin: "subagent_delivery",
                ..RunSeed::main(chat, None, bot, acting, 25)
            },
        )
        .await;
        insert_run(
            &pool,
            Id::new(),
            &RunSeed {
                origin: "subagent_delivery",
                ..RunSeed::main(chat, None, bot, acting, 26)
            },
        )
        .await;

        let context = |thread: Option<Id>, include_budget: bool| {
            read_projection(
                &pool,
                ReadRequest::DeliveryContext(DeliveryContextQuery {
                    bot,
                    chat,
                    acting,
                    thread,
                    since: None,
                    include_budget,
                    claim_deliveries_only: false,
                }),
            )
        };
        let pre_lock = context(Some(thread), false)
            .await
            .unwrap()
            .delivery_context()
            .unwrap();
        assert_eq!(pre_lock.deliveries_since_user, 0);
        let mut active = pre_lock.active_runs.clone();
        active.sort_unstable();
        let mut expected_active = vec![
            working_in_thread,
            working_other_thread,
            queued_delivery,
            queued_user,
        ];
        expected_active.sort_unstable();
        assert_eq!(active, expected_active);

        let in_thread = context(Some(thread), true)
            .await
            .unwrap()
            .delivery_context()
            .unwrap();
        assert_eq!(
            in_thread.deliveries_since_user, 3,
            "deliveries at 12, 15, and repeated-anchor 18 count after User cursor at 10; \
             a missing-anchor delivery does not enter a Thread"
        );
        let private = context(None, true)
            .await
            .unwrap()
            .delivery_context()
            .unwrap();
        assert_eq!(
            private.deliveries_since_user, 2,
            "both the NULL-thread delivery (25) and missing-anchor delivery (26) count on private line"
        );
        let other = read_projection(
            &pool,
            ReadRequest::DeliveryContext(DeliveryContextQuery {
                bot,
                chat,
                acting: other_acting,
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
        assert_eq!(other.active_runs, [working_other_acting]);
        assert_eq!(other.deliveries_since_user, 0);

        // A Task's claim cursor bounds the count too, and never hides the
        // User Message that resets it: the later cursor is where it starts.
        // A later human cursor at 30 and one more delivery at 32 decide it.
        insert_cursor(&pool, chat, Id::new(), 30, Some(thread), None).await;
        insert_anchored_run(
            &pool,
            Some(thread),
            Id::new(),
            RunSeed {
                origin: "subagent_delivery",
                status: "succeeded",
                ..RunSeed::main(chat, Some(thread), bot, acting, 32)
            },
        )
        .await;
        for (since, expected) in [(Some(14), 1), (Some(31), 1), (Some(33), 0), (None, 1)] {
            let claimed = read_projection(
                &pool,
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
        pool.close().await;
    }

    #[tokio::test]
    async fn active_task_for_run_returns_only_the_bound_task() {
        let pool = pool().await;
        let (run, other_run, group) = (Id::new(), Id::new(), Id::new());
        let (task, other_task) = (Id::new(), Id::new());
        insert_task(&pool, task, group, "claimed", Some(run), &[], 1).await;
        insert_task(&pool, other_task, group, "ready", None, &[], 2).await;

        assert_eq!(
            read_projection(&pool, ReadRequest::ActiveTaskForRun { run })
                .await
                .unwrap()
                .active_task_for_run()
                .unwrap(),
            Some(task)
        );
        assert_eq!(
            read_projection(&pool, ReadRequest::ActiveTaskForRun { run: other_run })
                .await
                .unwrap()
                .active_task_for_run()
                .unwrap(),
            None
        );
        pool.close().await;
    }

    #[tokio::test]
    async fn completion_tasks_name_the_active_task_and_the_dependents_it_readies() {
        let pool = pool().await;
        let (run, group, other_group) = (Id::new(), Id::new(), Id::new());
        let (task, completed, waiting) = (Id::new(), Id::new(), Id::new());
        let ready = Id::new();
        let blocked_by_waiting = Id::new();
        let other_group_task = Id::new();
        let not_waiting = Id::new();
        insert_task(&pool, task, group, "running", Some(run), &[], 1).await;
        insert_task(&pool, completed, group, "completed", None, &[], 2).await;
        insert_task(&pool, waiting, group, "waiting", None, &[], 3).await;
        insert_task(&pool, ready, group, "waiting", None, &[task], 4).await;
        insert_task(
            &pool,
            blocked_by_waiting,
            group,
            "waiting",
            None,
            &[task, waiting],
            5,
        )
        .await;
        insert_task(
            &pool,
            other_group_task,
            other_group,
            "waiting",
            None,
            &[task],
            6,
        )
        .await;
        insert_task(&pool, not_waiting, group, "completed", None, &[task], 7).await;

        let ids = read_projection(&pool, ReadRequest::CompletionTasks { run })
            .await
            .unwrap()
            .completion_tasks()
            .unwrap();
        assert_eq!(ids.active, Some(task));
        let mut expected = vec![ready];
        expected.sort_unstable();
        let mut found = ids.dependents.clone();
        found.sort_unstable();
        assert_eq!(found, expected);

        let missing = read_projection(&pool, ReadRequest::CompletionTasks { run: Id::new() })
            .await
            .unwrap()
            .completion_tasks()
            .unwrap();
        assert_eq!(missing.active, None);
        assert!(missing.dependents.is_empty());
        assert_eq!(CompletionTaskIds::default().active, None);
        pool.close().await;
    }

    #[tokio::test]
    async fn pending_questions_ignore_terminal_and_foreign_rows() {
        let pool = pool().await;
        let (chat, other_chat) = (Id::new(), Id::new());
        let (pending, answered, expired, closed, foreign) =
            (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        insert_question(&pool, pending, chat, false, false, false, 1).await;
        insert_question(&pool, answered, chat, true, false, false, 2).await;
        insert_question(&pool, expired, chat, false, true, false, 3).await;
        insert_question(&pool, closed, chat, false, false, true, 4).await;
        insert_question(&pool, foreign, other_chat, false, false, false, 5).await;
        let ids = read_projection(&pool, ReadRequest::PendingQuestionIds { chat })
            .await
            .unwrap()
            .pending_question_ids()
            .unwrap();
        assert_eq!(ids, [pending]);
        assert!(
            read_projection(&pool, ReadRequest::PendingQuestionIds { chat: Id::new() })
                .await
                .unwrap()
                .pending_question_ids()
                .unwrap()
                .is_empty()
        );

        pool.close().await;
    }

    #[tokio::test]
    async fn runtime_reads_ignore_an_unrelated_history() {
        let pool = pool().await;
        let (chat, bot, acting) = (Id::new(), Id::new(), Id::new());
        let expected = Id::new();
        insert_run(&pool, expected, &RunSeed::child(chat, None, bot, acting, 1)).await;
        let queued_main = Id::new();
        insert_run(
            &pool,
            queued_main,
            &RunSeed {
                status: "queued",
                ..RunSeed::main(chat, None, bot, acting, 2)
            },
        )
        .await;
        let pending = Id::new();
        insert_question(&pool, pending, chat, false, false, false, 200000).await;
        // A few thousand rows in tables these reads do not target dwarf the one
        // or two matching rows, so a read that drops its predicate returns too
        // much. The intended index for each read is asserted separately in
        // `runtime_reads_use_their_partial_indexes`.
        sqlx::query(
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 2000) \
             INSERT INTO questions (\
                 question_id, message_id, run_id, chat_id, bot_id, acting_id, step, call, \
                 input_json, decision_json, expired, closed, seq\
             ) SELECT 'decided-' || x, 'noise-message', 'noise-run', ?, 'noise-bot', \
                      'noise-acting', 0, 'call', '{}', '{\"kind\":\"skipped\"}', 0, 0, x FROM n",
        )
        .bind(chat.to_string())
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 2000)              INSERT INTO runs (                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet,                  status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read,                  usage_cache_write, usage_output, usage_reasoning, steps_json,                  plan_json, subagent, delivered             ) SELECT 'noise-' || x, 'noise-chat', 'noise-bot', 'noise-acting',                       'noise-command', 'noise-message', 'subagent', 0, 'succeeded', x + 10, 0,                       0, 0, 0, 0, 0, 0, '[]', '[]', 'noise-subagent', 1 FROM n",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 2000)              INSERT INTO tasks (                 task_id, group_id, root_message_id, thread_id, owner_id, state,                  created, changed_seq, tags_json, needs_json             ) SELECT 'noise-' || x, 'noise-group', 'noise-message', 'noise-thread',                       'noise-owner', 'waiting', x, x, '[]', '[]' FROM n",
        )
        .execute(&pool)
        .await
        .unwrap();
        // Another Bot's long queue and this Bot's own terminal Runs in the same
        // Chat must not leak into lane, queue, task, or delivery reads.
        sqlx::query(
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 2000) \
             INSERT INTO runs (\
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                 usage_cache_write, usage_output, usage_reasoning, steps_json, \
                 plan_json, subagent, delivered\
             ) SELECT 'same-bot-hist-' || x, ?, ?, ?, \
                      'noise-command', 'noise-message', 'user', 0, 'succeeded', x + 100, 0, \
                      0, 0, 0, 0, 0, 0, '[]', '[]', NULL, 0 FROM n",
        )
        .bind(chat.to_string())
        .bind(bot.to_string())
        .bind(acting.to_string())
        .execute(&pool)
        .await
        .unwrap();
        let active_subagent = Id::new();
        let queued_subagent_run = Id::new();
        insert_run(
            &pool,
            queued_subagent_run,
            &RunSeed {
                status: "queued",
                ..RunSeed::child(chat, None, bot, acting, 4)
            },
        )
        .await;
        sqlx::query("UPDATE runs SET subagent = ? WHERE run_id = ?")
            .bind(active_subagent.to_string())
            .bind(queued_subagent_run.to_string())
            .execute(&pool)
            .await
            .unwrap();
        let bound_task = Id::new();
        insert_task(
            &pool,
            bound_task,
            chat,
            "claimed",
            Some(queued_main),
            &[],
            300000,
        )
        .await;
        insert_cursor(&pool, chat, Id::new(), 250000, None, None).await;

        let deliveries = read_projection(
            &pool,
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
            deliveries.iter().map(|run| run.id).collect::<Vec<_>>(),
            [expected]
        );
        assert_eq!(
            read_projection(&pool, ReadRequest::ActiveRunCount { bot })
                .await
                .unwrap()
                .active_run_count()
                .unwrap(),
            1,
            "the queued Run is the only active place under finished noise"
        );
        assert!(
            read_projection(&pool, ReadRequest::CompletionTasks { run: Id::new() },)
                .await
                .unwrap()
                .completion_tasks()
                .unwrap()
                .active
                .is_none()
        );
        assert_eq!(
            read_projection(&pool, ReadRequest::PendingQuestionIds { chat })
                .await
                .unwrap()
                .pending_question_ids()
                .unwrap(),
            [pending],
            "a Chat's decided Questions do not outnumber its one pending"
        );
        let lane = read_projection(
            &pool,
            ReadRequest::LaneRuns(LaneRunQuery {
                bot,
                subagent: None,
            }),
        )
        .await
        .unwrap()
        .lane_runs()
        .unwrap();
        assert_eq!(lane.queued, Some(queued_main));
        assert!(lane.active_run.is_none());
        let sub_lane = read_projection(
            &pool,
            ReadRequest::LaneRuns(LaneRunQuery {
                bot,
                subagent: Some(active_subagent),
            }),
        )
        .await
        .unwrap()
        .lane_runs()
        .unwrap();
        assert_eq!(sub_lane.queued, Some(queued_subagent_run));
        assert!(sub_lane.active_run.is_none());
        let active_subs = read_projection(&pool, ReadRequest::ActiveSubagentRuns { bot })
            .await
            .unwrap()
            .active_subagent_runs()
            .unwrap();
        assert_eq!(
            active_subs
                .iter()
                .map(|entry| (entry.run, entry.subagent))
                .collect::<Vec<_>>(),
            vec![(queued_subagent_run, active_subagent)]
        );
        assert_eq!(
            read_projection(&pool, ReadRequest::ActiveTaskForRun { run: queued_main })
                .await
                .unwrap()
                .active_task_for_run()
                .unwrap(),
            Some(bound_task)
        );
        assert_eq!(
            read_projection(
                &pool,
                ReadRequest::QueuePlace(QueuePlaceQuery {
                    bot,
                    before: Seq::from_i64(3).unwrap(),
                }),
            )
            .await
            .unwrap()
            .queue_place()
            .unwrap(),
            2
        );
        let context = read_projection(
            &pool,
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
        assert_eq!(context.active_runs, [queued_main]);
        assert_eq!(context.deliveries_since_user, 0);
        pool.close().await;
    }

    #[tokio::test]
    async fn runtime_reads_use_their_partial_indexes() {
        let pool = pool().await;
        let mut connection = pool.acquire().await.unwrap();
        async fn plan(connection: &mut sqlx::SqliteConnection, sql: &str) -> String {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .fetch_all(&mut *connection)
                .await
                .unwrap_or_else(|error| panic!("{sql}: {error}"))
                .iter()
                .map(|row| row.get::<String, _>("detail"))
                .collect::<Vec<_>>()
                .join("\n")
        }
        let deliveries = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
             INDEXED BY runs_pending_delivery \
             WHERE bot_id = 'bot' AND subagent IS NOT NULL AND delivered = 0 \
               AND status IN ('succeeded', 'failed', 'cancelled') ORDER BY seq ASC",
        )
        .await;
        assert!(deliveries.contains("runs_pending_delivery"), "{deliveries}");
        let active = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM runs \
             INDEXED BY runs_active_bot \
             WHERE bot_id = 'bot' AND subagent IS NULL \
               AND status IN ('queued', 'running')",
        )
        .await;
        assert!(active.contains("runs_active_bot"), "{active}");
        let handoffs = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM messages \
             WHERE chat_id = 'chat' AND thread_id = 'thread' AND seq > 1 \
               AND handoff_json IS NOT NULL",
        )
        .await;
        assert!(handoffs.contains("messages_chat_thread_seq"), "{handoffs}");
        let completion = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT task_id FROM tasks \
             WHERE active_run_id = 'run'",
        )
        .await;
        assert!(completion.contains("tasks_active_run"), "{completion}");
        let questions = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT question_id FROM questions \
             INDEXED BY questions_pending \
             WHERE chat_id = 'chat' AND decision_json IS NULL AND expired = 0 AND closed = 0",
        )
        .await;
        assert!(questions.contains("questions_pending"), "{questions}");
        let lane = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
             INDEXED BY runs_active_bot \
             WHERE bot_id = 'bot' AND subagent IS NULL \
               AND status IN ('queued', 'running') AND status = 'queued' \
             ORDER BY seq ASC LIMIT 1",
        )
        .await;
        assert!(lane.contains("runs_active_bot"), "{lane}");
        assert!(!lane.contains("TEMP B-TREE"), "{lane}");
        let subagent_lane = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
             INDEXED BY runs_active_subagent \
             WHERE bot_id = 'bot' AND subagent = 'subagent' AND subagent IS NOT NULL \
               AND status IN ('queued', 'running', 'waiting') AND status = 'queued' \
             ORDER BY seq ASC LIMIT 1",
        )
        .await;
        assert!(
            subagent_lane.contains("runs_active_subagent"),
            "{subagent_lane}"
        );
        assert!(!subagent_lane.contains("TEMP B-TREE"), "{subagent_lane}");
        let subagent_active = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT run_id, subagent FROM runs \
             INDEXED BY runs_active_subagent \
             WHERE bot_id = 'bot' AND subagent IS NOT NULL \
               AND status IN ('queued', 'running', 'waiting') ORDER BY seq ASC",
        )
        .await;
        assert!(
            subagent_active.contains("runs_active_subagent"),
            "{subagent_active}"
        );
        let delivery_active = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
             INDEXED BY runs_active_bot \
             WHERE bot_id = 'bot' AND subagent IS NULL \
               AND status IN ('queued', 'running') \
               AND chat_id = 'chat' AND acting_id = 'acting'",
        )
        .await;
        assert!(
            delivery_active.contains("runs_active_bot"),
            "{delivery_active}"
        );
        let cursor_max = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT COALESCE(MAX(seq), 0) FROM messages \
             WHERE chat_id = 'chat' AND thread_id = 'thread' AND bot_id IS NULL",
        )
        .await;
        assert!(
            cursor_max.contains("messages_chat_thread_seq"),
            "{cursor_max}"
        );
        let delivery_budget = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM runs AS r \
             INDEXED BY runs_chat_seq \
             WHERE r.chat_id = 'chat' AND r.seq > 10 \
               AND r.bot_id = 'bot' AND r.acting_id = 'acting' \
               AND r.origin = 'subagent_delivery' \
               AND (SELECT m.thread_id FROM messages AS m \
                    WHERE m.message_id = r.message_id AND m.chat_id = r.chat_id) = 'thread'",
        )
        .await;
        assert!(
            delivery_budget.contains("runs_chat_seq"),
            "{delivery_budget}"
        );
        let standing_admitted = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM standing_firings \
             WHERE run_id IS NOT NULL AND fired_at > 10 AND fired_at <= 20",
        )
        .await;
        assert!(
            standing_admitted.contains("standing_firings_admitted"),
            "{standing_admitted}"
        );
        let standing_bounds = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT MIN(seq), MAX(seq) FROM events \
             WHERE at > 10 AND at <= 20",
        )
        .await;
        assert!(standing_bounds.contains("events_at"), "{standing_bounds}");
        let standing_unfired = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM runs AS r \
             INDEXED BY runs_seq_desc \
             JOIN events AS e ON e.seq = r.seq \
             WHERE r.seq >= 1 AND r.seq <= 10 \
               AND r.quiet = 1 AND r.origin = 'standing_work' \
               AND r.standing_work_id IS NOT NULL AND r.standing_scheduled_at IS NOT NULL \
               AND e.at > 10 AND e.at <= 20 \
               AND NOT EXISTS (SELECT 1 FROM standing_firings AS f \
                               WHERE f.work_id = r.standing_work_id \
                                 AND f.scheduled_at = r.standing_scheduled_at)",
        )
        .await;
        assert!(
            standing_unfired.contains("runs_seq_desc"),
            "{standing_unfired}"
        );
        let place = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM runs \
             INDEXED BY runs_active_bot \
             WHERE bot_id = 'bot' AND subagent IS NULL \
               AND status IN ('queued', 'running') AND seq < 5",
        )
        .await;
        assert!(place.contains("runs_active_bot"), "{place}");
        let active_task = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT task_id FROM tasks \
             INDEXED BY tasks_active_run \
             WHERE active_run_id = 'run' LIMIT 1",
        )
        .await;
        assert!(active_task.contains("tasks_active_run"), "{active_task}");
        let standing_active = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
             INDEXED BY runs_standing_active \
             WHERE origin = 'standing_work' AND status IN ('queued', 'running', 'waiting') \
               AND standing_work_id = 'work' ORDER BY seq ASC",
        )
        .await;
        assert!(
            standing_active.contains("runs_standing_active"),
            "{standing_active}"
        );
        assert!(
            !standing_active.contains("TEMP B-TREE"),
            "{standing_active}"
        );
        let standing_quiet = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
             INDEXED BY runs_standing_quiet \
             WHERE quiet = 1 AND standing_work_id = 'work' AND standing_scheduled_at = 100 \
             ORDER BY seq ASC LIMIT 1",
        )
        .await;
        assert!(
            standing_quiet.contains("runs_standing_quiet"),
            "{standing_quiet}"
        );
        assert!(!standing_quiet.contains("TEMP B-TREE"), "{standing_quiet}");

        let bot_messages = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT DISTINCT chat_id FROM messages \
             WHERE bot_id IS NOT NULL AND bot_id = 'bot-1'",
        )
        .await;
        assert!(
            bot_messages.contains("messages_bot_chat"),
            "bot message group lookup must use messages_bot_chat: {bot_messages}"
        );
        let handoff_messages = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT chat_id, handoff_json FROM messages \
             WHERE handoff_json IS NOT NULL AND handoff_json LIKE '%bot-1%'",
        )
        .await;
        assert!(
            handoff_messages.contains("messages_handoff_chat"),
            "handoff lookup must use messages_handoff_chat: {handoff_messages}"
        );
        let file_scope_author = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT DISTINCT chat_id FROM file_scopes \
             WHERE author = '{\"kind\":\"bot\",\"id\":\"bot-1\"}'",
        )
        .await;
        assert!(
            file_scope_author.contains("file_scopes_author_chat"),
            "file_scopes author group lookup must use file_scopes_author_chat: {file_scope_author}"
        );
    }

    #[tokio::test]
    async fn steer_messages_point_read_chunks_large_batches_and_scopes_files() {
        let pool = pool().await;
        let (chat, other_chat) = (Id::new(), Id::new());
        let shared_file = Id::new();
        let author = serde_json::to_string(&neha::record::Author::User(Id::new())).unwrap();
        for (file_chat, name) in [(chat, "target.txt"), (other_chat, "foreign.txt")] {
            sqlx::query(
                "INSERT INTO file_scopes \
                 (chat_id, file_id, name, name_folded, media_type, size, sha256, author, at, seq) \
                 VALUES (?, ?, ?, ?, 'text/plain', 42, 'abc', ?, 0, 1)",
            )
            .bind(file_chat.to_string())
            .bind(shared_file.to_string())
            .bind(name)
            .bind(name)
            .bind(&author)
            .execute(&pool)
            .await
            .unwrap();
        }
        // Exceed SQLite's 999 bind parameter limit on both `messages` (1005
        // steer IDs) and `file_scopes` (1005 unique file IDs + `chat_id`).
        let mut steer_ids = Vec::with_capacity(1005);
        for index in 0..1005i64 {
            let id = Id::new();
            steer_ids.push(id);
            let file_id = if index == 0 {
                shared_file
            } else {
                let extra = Id::new();
                let name = format!("f-{index}.txt");
                sqlx::query(
                    "INSERT INTO file_scopes \
                     (chat_id, file_id, name, name_folded, media_type, size, sha256, author, at, \
                      seq) \
                     VALUES (?, ?, ?, ?, 'text/plain', 42, 'abc', ?, 0, ?)",
                )
                .bind(chat.to_string())
                .bind(extra.to_string())
                .bind(&name)
                .bind(&name)
                .bind(&author)
                .bind(index + 1)
                .execute(&pool)
                .await
                .unwrap();
                extra
            };
            sqlx::query(
                "INSERT INTO messages \
                 (message_id, chat_id, thread_id, author, text, text_folded, file_id, at, seq, \
                  runs_json, mentions_json, all_bots, compacted) \
                 VALUES (?, ?, NULL, ?, ?, ?, ?, 0, ?, '[]', '[]', 0, 0)",
            )
            .bind(id.to_string())
            .bind(chat.to_string())
            .bind(&author)
            .bind(format!("steer-{index}"))
            .bind(format!("steer-{index}"))
            .bind(file_id.to_string())
            .bind(index + 1)
            .execute(&pool)
            .await
            .unwrap();
        }
        let foreign_msg = Id::new();
        sqlx::query(
            "INSERT INTO messages \
             (message_id, chat_id, thread_id, author, text, text_folded, at, seq, \
              runs_json, mentions_json, all_bots, compacted) \
             VALUES (?, ?, NULL, ?, 'foreign', 'foreign', 0, 2000, '[]', '[]', 0, 0)",
        )
        .bind(foreign_msg.to_string())
        .bind(other_chat.to_string())
        .bind(&author)
        .execute(&pool)
        .await
        .unwrap();
        let mut requested = steer_ids.clone();
        requested.push(foreign_msg);

        let steers = read_projection(
            &pool,
            ReadRequest::SteerMessages {
                chat,
                message_ids: requested,
            },
        )
        .await
        .unwrap()
        .steer_messages()
        .unwrap();
        assert_eq!(steers.messages.len(), 1005);
        assert_eq!(steers.files.len(), 1005);
        assert!(!steers.messages.contains_key(&foreign_msg));
        let first = &steers.messages[&steer_ids[0]];
        assert!(
            steers.model_text(first).contains("name=\"target.txt\""),
            "file must resolve from chat-scoped file_scopes"
        );
        let last = &steers.messages[&steer_ids[1004]];
        assert!(
            steers.model_text(last).contains("name=\"f-1004.txt\""),
            "chunked file_scopes lookup must return files past the 997-file boundary"
        );
        pool.close().await;
    }

    #[tokio::test]
    async fn standing_reads_cover_active_occurrences_handled_and_unfired_under_noise() {
        let pool = pool().await;
        let (chat, bot, acting) = (Id::new(), Id::new(), Id::new());
        let (work, other_work) = (Id::new(), Id::new());
        let t1 = neha::time::Timestamp::from_microseconds(1_000_000).unwrap();
        let t2 = neha::time::Timestamp::from_microseconds(2_000_000).unwrap();
        let t3 = neha::time::Timestamp::from_microseconds(3_000_000).unwrap();
        let t4 = neha::time::Timestamp::from_microseconds(4_000_000).unwrap();

        // A few thousand completed Runs with no Standing Work dwarf the four
        // relevant Runs, so a Standing read that drops its predicate returns
        // extra rows. The partial indexes these reads need are asserted in
        // `runtime_reads_use_their_partial_indexes`.
        sqlx::query(
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 2000) \
             INSERT INTO runs (\
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                 usage_cache_write, usage_output, usage_reasoning, steps_json, \
                 plan_json, delivered\
             ) SELECT 'noise-st-' || x, 'c', 'b', 'a', 'cmd', 'm', 'user', 0, 'succeeded', \
                      x + 100, 0, 0, 0, 0, 0, 0, 0, '[]', '[]', 0 FROM n",
        )
        .execute(&pool)
        .await
        .unwrap();

        let (active_work_run, active_other_run, quiet_fired_run, quiet_unfired_run) =
            (Id::new(), Id::new(), Id::new(), Id::new());
        for (run, sw, quiet, status, at, seq) in [
            (active_work_run, work, 0, "queued", t1.as_microseconds(), 1),
            (
                active_other_run,
                other_work,
                0,
                "running",
                t1.as_microseconds(),
                2,
            ),
            (
                quiet_fired_run,
                work,
                1,
                "succeeded",
                t2.as_microseconds(),
                3,
            ),
            (
                quiet_unfired_run,
                work,
                1,
                "succeeded",
                t3.as_microseconds(),
                4,
            ),
        ] {
            sqlx::query(
                "INSERT INTO runs (\
                     run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
                     standing_work_id, quiet, standing_scheduled_at, status, seq, usage_seq, \
                     cwd_writable, usage_uncached_input, usage_cache_read, usage_cache_write, \
                     usage_output, usage_reasoning, steps_json, plan_json, delivered\
                 ) VALUES (?, ?, ?, ?, 'cmd', 'm', 'standing_work', ?, ?, ?, ?, ?, 0, \
                           0, 0, 0, 0, 0, 0, '[]', '[]', 0)",
            )
            .bind(run.to_string())
            .bind(chat.to_string())
            .bind(bot.to_string())
            .bind(acting.to_string())
            .bind(sw.to_string())
            .bind(quiet)
            .bind(at)
            .bind(status)
            .bind(seq)
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO standing_firings \
             (work_id, scheduled_at, fired_at, outcome_json, seq) \
             VALUES (?, ?, ?, ?, 10)",
        )
        .bind(work.to_string())
        .bind(t2.as_microseconds())
        .bind(t2.as_microseconds())
        .bind(
            serde_json::to_string(&neha::record::StandingOutcome::Checked {
                run: quiet_fired_run,
            })
            .unwrap(),
        )
        .execute(&pool)
        .await
        .unwrap();

        assert_eq!(
            read_projection(&pool, ReadRequest::StandingActiveRuns { work: Some(work) })
                .await
                .unwrap()
                .standing_active_runs()
                .unwrap(),
            [active_work_run]
        );
        assert_eq!(
            read_projection(&pool, ReadRequest::StandingActiveRuns { work: None })
                .await
                .unwrap()
                .standing_active_runs()
                .unwrap(),
            [active_work_run, active_other_run]
        );
        let occ_t2 = read_projection(
            &pool,
            ReadRequest::StandingOccurrence {
                work,
                scheduled_at: t2,
            },
        )
        .await
        .unwrap()
        .standing_occurrence()
        .unwrap();
        assert!(occ_t2.firing.is_some());
        assert_eq!(occ_t2.check_run, Some(quiet_fired_run));
        let occ_t4 = read_projection(
            &pool,
            ReadRequest::StandingOccurrence {
                work,
                scheduled_at: t4,
            },
        )
        .await
        .unwrap()
        .standing_occurrence()
        .unwrap();
        assert!(occ_t4.firing.is_none());
        assert!(occ_t4.check_run.is_none());

        let handled = read_projection(
            &pool,
            ReadRequest::StandingHandledOccurrences {
                work,
                from: t1,
                until: Some(t3),
            },
        )
        .await
        .unwrap()
        .standing_handled_occurrences()
        .unwrap();
        assert!(handled.contains(&t2));
        assert!(handled.contains(&t3));
        assert!(!handled.contains(&t1));

        assert_eq!(
            read_projection(&pool, ReadRequest::StandingUnfiredChecks)
                .await
                .unwrap()
                .standing_unfired_checks()
                .unwrap(),
            [quiet_unfired_run]
        );
        pool.close().await;
    }

    #[tokio::test]
    async fn history_snapshot_reads_compaction_first_and_chunks_steers() {
        let pool = pool().await;
        let (chat, bot, acting, thread) = (Id::new(), Id::new(), Id::new(), Id::new());
        let (run, catalog_child, anchor_msg, catalog_anchor_msg, boundary_msg) =
            (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        let author = serde_json::to_string(&neha::record::Author::User(acting)).unwrap();
        for seq in 1..=55i64 {
            let id = match seq {
                10 => anchor_msg,
                12 => catalog_anchor_msg,
                50 => boundary_msg,
                _ => Id::new(),
            };
            sqlx::query(
                "INSERT INTO messages \
                 (message_id, chat_id, thread_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, '[]', '[]', 0, 0)",
            )
            .bind(id.to_string())
            .bind(chat.to_string())
            .bind(thread.to_string())
            .bind(&author)
            .bind(format!("msg-{seq}"))
            .bind(format!("msg-{seq}"))
            .bind(seq * 1_000_000)
            .bind(seq)
            .execute(&pool)
            .await
            .unwrap();
        }
        // 1005 steer messages after cutoff (seq 60..=1064) to exercise chunking.
        let mut steers = Vec::with_capacity(1005);
        for offset in 0..1005i64 {
            let id = Id::new();
            steers.push(id);
            sqlx::query(
                "INSERT INTO messages \
                 (message_id, chat_id, thread_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted) \
                 VALUES (?, ?, ?, ?, 'steer', 'steer', 0, ?, '[]', '[]', 0, 0)",
            )
            .bind(id.to_string())
            .bind(chat.to_string())
            .bind(thread.to_string())
            .bind(&author)
            .bind(60 + offset)
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO compactions \
             (chat_id, thread_id, thread_key, bot_id, up_to_seq, summary, seq) \
             VALUES (?, ?, ?, ?, 50, 'prior summary', 50)",
        )
        .bind(chat.to_string())
        .bind(thread.to_string())
        .bind(thread.to_string())
        .bind(bot.to_string())
        .execute(&pool)
        .await
        .unwrap();
        insert_run(
            &pool,
            run,
            &RunSeed {
                status: "running",
                ..RunSeed::main(chat, Some(thread), bot, acting, 55)
            },
        )
        .await;
        sqlx::query("UPDATE runs SET message_id = ? WHERE run_id = ?")
            .bind(anchor_msg.to_string())
            .bind(run.to_string())
            .execute(&pool)
            .await
            .unwrap();
        insert_run(
            &pool,
            catalog_child,
            &RunSeed::child(chat, Some(thread), bot, acting, 12),
        )
        .await;
        sqlx::query("UPDATE runs SET message_id = ? WHERE run_id = ?")
            .bind(catalog_anchor_msg.to_string())
            .bind(catalog_child.to_string())
            .execute(&pool)
            .await
            .unwrap();

        let snapshot = read_projection(
            &pool,
            ReadRequest::HistorySnapshot(crate::store::read::HistoryRequest {
                run,
                chat,
                thread: Some(thread),
                group: true,
                bot,
                acting,
                after: Seq::ZERO,
                cutoff: Seq::from_i64(55).unwrap(),
                run_seq: Seq::from_i64(55).unwrap(),
                subagent: None,
                message_ids: steers.clone(),
                run_ids: Vec::new(),
                include_subagent_catalog: true,
            }),
        )
        .await
        .unwrap()
        .history_snapshot()
        .unwrap();

        assert_eq!(
            snapshot.messages.len(),
            1 + 5 + 2 + 1005,
            "boundary(50) + post-compaction(51..=55) + 2 anchors(10,12) + 1005 steers"
        );
        assert!(snapshot.message(boundary_msg).is_some());
        assert!(snapshot.message(anchor_msg).is_some());
        assert!(snapshot.message(catalog_anchor_msg).is_some());
        assert_eq!(snapshot.consumed_messages.len(), 1005);
        assert!(!snapshot.consumed_messages.contains(&anchor_msg));
        let thread = snapshot
            .message(anchor_msg)
            .and_then(|message| message.thread_id);
        let summary = snapshot.compactions.iter().find(|view| {
            view.bot == snapshot.bot && view.thread == thread && view.up_to_seq < snapshot.cutoff
        });
        let after = summary.map_or(Seq::ZERO, |view| view.up_to_seq);
        let cursors: Vec<Seq> = snapshot
            .messages
            .iter()
            .filter(|message| {
                message.chat == snapshot.chat
                    && message.seq > after
                    && message.seq <= snapshot.cutoff
            })
            .filter(|message| !snapshot.group || message.thread_id == thread)
            .filter(|message| neha_record::state::speaks_to_the_model(message))
            .map(|message| message.seq)
            .collect();
        assert_eq!(
            cursors.iter().map(|seq| seq.as_i64()).collect::<Vec<_>>(),
            vec![51, 52, 53, 54, 55]
        );
        pool.close().await;
    }
}

#[cfg(test)]
mod archive_tests {
    use neha::id::Id;

    use super::SqliteStore;
    use crate::store::archive::WorkspaceArchiveState;
    use crate::store::{RecordBackend, StoreError};

    async fn open_store() -> (tempfile::TempDir, SqliteStore) {
        let directory = tempfile::TempDir::new().unwrap();
        let store = SqliteStore::open(&directory.path().join("neha.sqlite3"))
            .await
            .unwrap();
        (directory, store)
    }

    #[tokio::test]
    async fn inactive_policy_skips_every_archive_tracking_write() {
        let (_directory, store) = open_store().await;
        let computer = Id::new();
        store.set_workspace_archive_idle_days(7);
        store.record_workspace_awake(computer, 1_000).await.unwrap();
        let before = store
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .expect("an active policy creates the archive row");
        assert_eq!(before.last_awake_at, 1_000);
        assert_eq!(before.unassigned_since, None);
        assert_eq!(before.updated_at, 1_000);

        // Zero idle days and the always-on switch both disable archiving.
        for (idle_days, enabled) in [(0, true), (7, false)] {
            store.set_workspace_archive_idle_days(idle_days);
            store.set_workspace_archive_enabled(enabled);
            store.record_workspace_awake(computer, 2_000).await.unwrap();
            store
                .record_computer_unassigned(computer, 2_000)
                .await
                .unwrap();
            store
                .clear_computer_unassigned(computer, 2_000)
                .await
                .unwrap();
        }
        store.set_workspace_archive_idle_days(7);
        store.set_workspace_archive_enabled(true);
        assert_eq!(
            store
                .computer_workspace_archive(computer)
                .await
                .unwrap()
                .unwrap(),
            before,
            "inactive tracking writes leave the archive row untouched"
        );

        // The policy guard runs before the writer transaction: once the writer
        // is closed, inactive calls still succeed while an active write fails.
        store.close().await.unwrap();
        store.set_workspace_archive_idle_days(0);
        store.record_workspace_awake(computer, 5_000).await.unwrap();
        store
            .record_computer_unassigned(computer, 5_000)
            .await
            .unwrap();
        store
            .clear_computer_unassigned(computer, 5_000)
            .await
            .unwrap();
        store.set_workspace_archive_idle_days(7);
        assert!(matches!(
            store.record_workspace_awake(computer, 5_000).await,
            Err(StoreError::WriterGone)
        ));
    }

    #[tokio::test]
    async fn active_policy_records_archive_tracking_and_begin() {
        let (_directory, store) = open_store().await;
        let computer = Id::new();
        store.set_workspace_archive_idle_days(7);

        store.record_workspace_awake(computer, 1_000).await.unwrap();
        let row = store
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.state, WorkspaceArchiveState::Active);
        assert_eq!(row.last_awake_at, 1_000);
        assert_eq!(row.updated_at, 1_000);

        store
            .record_computer_unassigned(computer, 2_000)
            .await
            .unwrap();
        let row = store
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.unassigned_since, Some(2_000));
        assert_eq!(row.updated_at, 2_000);

        store
            .record_computer_unassigned(computer, 3_000)
            .await
            .unwrap();
        let row = store
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            row.unassigned_since,
            Some(2_000),
            "a repeated removal keeps the first unassigned instant"
        );
        assert_eq!(row.updated_at, 3_000);

        store
            .clear_computer_unassigned(computer, 4_000)
            .await
            .unwrap();
        let row = store
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.unassigned_since, None);
        assert_eq!(row.updated_at, 4_000);

        let key = "spaces/s/workspaces/c/gen-1-nonce.tar.gz";
        assert_eq!(
            store
                .begin_workspace_archive(computer, 5_000, key.to_owned())
                .await
                .unwrap(),
            Some(1)
        );
        let row = store
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.state, WorkspaceArchiveState::Archiving);
        assert_eq!(row.archive_generation, 1);
        assert_eq!(row.object_key.as_deref(), Some(key));
        assert_eq!(row.updated_at, 5_000);
    }

    #[tokio::test]
    async fn empty_archive_object_key_is_refused_before_any_write() {
        let (_directory, store) = open_store().await;
        let computer = Id::new();
        store.set_workspace_archive_idle_days(7);
        store.record_workspace_awake(computer, 1_000).await.unwrap();
        let before = store
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap();
        let error = store
            .begin_workspace_archive(computer, 2_000, String::new())
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            StoreError::Corrupt(ref message)
                if message == "a Workspace archive object key must not be empty"
        ));
        assert_eq!(
            store
                .computer_workspace_archive(computer)
                .await
                .unwrap()
                .unwrap(),
            before,
            "an empty key never transitions the archive row"
        );

        // The check runs before the writer transaction: a closed store reports
        // the same refusal instead of a writer failure.
        store.close().await.unwrap();
        let error = store
            .begin_workspace_archive(computer, 2_000, String::new())
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            StoreError::Corrupt(ref message)
                if message == "a Workspace archive object key must not be empty"
        ));
    }
}

#[cfg(test)]
mod sqlite_template_tests {
    use super::SqliteStore;
    use crate::schema::{SCHEMA_VERSION, sqlite_template};
    use crate::store::RecordBackend as _;

    static TEMPLATE_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// The template is an optimization; the cold migration path must keep
    /// creating a complete current database on its own.
    #[tokio::test]
    async fn a_cold_database_migrates_through_the_whole_chain() {
        let _guard = TEMPLATE_TEST_LOCK.lock().await;
        let _bypass = sqlite_template::bypass_for_test();
        let directory = tempfile::TempDir::new().unwrap();
        let path = directory.path().join("neha.sqlite3");
        let store = SqliteStore::open(&path).await.unwrap();

        let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let scope: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'space_scope'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(store.space_scope(), scope);
        pool.close().await;
    }

    #[tokio::test]
    async fn a_template_database_opens_in_wal_mode_at_the_current_schema() {
        let _guard = TEMPLATE_TEST_LOCK.lock().await;
        let directory = tempfile::TempDir::new().unwrap();
        let copied = directory.path().join("template-copy.sqlite3");
        assert!(
            sqlite_template::copy_to(&copied).await,
            "the pre-migrated SQLite template must build and copy cleanly"
        );
        assert!(
            sqlite_template::path().is_file(),
            "the shared template file must be published in TMPDIR"
        );

        let path = directory.path().join("neha.sqlite3");
        let store = SqliteStore::open(&path).await.unwrap();

        let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
        let min_reader: String =
            sqlx::query_scalar("SELECT value FROM meta WHERE key = 'min_reader_version'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(min_reader, SCHEMA_VERSION.to_string());
        let has_event_index: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'events_kind_seq'",
        )
        .fetch_optional(&pool)
        .await
        .unwrap();
        assert!(
            has_event_index.is_some(),
            "the template copy must include indexes created by ensure_v37_columns"
        );
        let scope: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'space_scope'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(store.space_scope(), scope);
        pool.close().await;
    }
}
