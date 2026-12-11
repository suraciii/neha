//! SQLite implementation of the Record storage seam.
//!
//! One writer task owns the write connection and assigns sequence numbers;
//! readers use a pool and resume from a cursor.

use std::collections::{BTreeMap, BTreeSet, HashMap};
#[cfg(feature = "test-support")]
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(feature = "test-support")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::record::{Author, Event, EventDraft, PageAccess};
use neha::seq::Seq;
use neha::time::Timestamp;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Connection, FromRow as _, Row, SqliteConnection, SqlitePool};
use tokio::sync::{mpsc, oneshot};

use crate::commit::CommitPlan;
use crate::home::Home;
use crate::projection::{
    CompactionRow, FileRow, HotProjectionRows, MessageRow, PageRow, ProjectionMetadata, RunRow,
    RunScope, StoredActiveRunChildrenRow, StoredApprovalRow, StoredEntityRow, StoredPageAclRow,
    StoredTaskRow, TaskRow, ThreadRow,
};
use crate::schema;
use crate::state::{MessageView, State, WakeupState};

use super::decode_sqlite_compute_usage_row;
#[cfg(feature = "test-support")]
use super::legacy_marker_fails_for_test;
use super::preload::{
    PRELOAD_CHUNK, PRELOAD_PAIR_CHUNK, PreloadBatch, PreloadError, PreloadRequest,
    projection_snapshot, requested_pairs,
};
use super::read::{
    ACTION_COLUMNS, ACTIVE_RUN_STATUSES, ActionImageRow, ActiveSubagentRun, BotReplyQuery,
    CompletionTaskIds, DeliveryContext, DeliveryContextQuery, FILE_COLUMNS, FileSearch,
    FileSearchMatch, HandoffBudgetRequest, HistoryRequest, HistorySearchRequest, HistorySnapshot,
    HistoryWindowRequest, LaneRunQuery, LaneRuns, MESSAGE_COLUMNS, MESSAGE_CURSOR_COLUMNS,
    MessageCursorReadRow, MessageSearch, NotificationRow, PAGE_COLUMNS, PAGE_VERSION_COLUMNS,
    PageVersionReadRow, PendingDeliveryQuery, QUESTION_COLUMNS, QuestionReadRow, QueuePlaceQuery,
    RUN_COLUMNS, ReadRequest, ReadResponse, RunActionTool, RunIdentityRow, RunListQuery,
    RunReadRequest, RunReadRow, RunSnapshot, RunSnapshotBatch, RunUsageRow,
    StandingBaselineCandidateRow, StandingBaselineRequest, StandingHistoryRow, StandingOccurrence,
    SteerMessages, SubagentQuery, SubagentReadRow, TASK_COLUMNS, TERMINAL_RUN_STATUSES,
    THREAD_COLUMNS, ThreadActivity, ThreadActivityRequest, bot_usages, optional_id, ordered_events,
    read_limit, search_like_pattern, sorted_unique_ids, sqlite_fts_query,
    standing_baseline_from_rows, total,
};
use super::rows::sqlite::{decode_event, decode_usage_row};
use super::{
    AppendPlanner, AppendRequest, AppendResult, ApprovalRouting, CommandRecord, EventPage,
    MemberQuotaWrite, PageRouting, PlannedAppend, Projection, QuotaPolicyWrite, RawEvent,
    RawEventPage, ReadBackend, ReasoningRow, ReasoningSummary, RecordBackend, Routing, RoutingIds,
    RunRouting, SecretWrite, StoreError, StoredChannelConnection, StoredPushSubscription,
    StoredReasoning, StoredRunMetadata, StoredSecret, StoredVaultValue, TaskRouting,
    VaultValueWrite, thinking_level_from_text, thinking_level_to_text,
};

const EVENTS: &str = "SELECT seq, kind, class, version, at, author, acting, command, data \
                       FROM events";
const PAGE_SIZE: usize = 256;
/// SQLite's default variable limit is 999; keep room for future predicates.
const ROUTING_CHUNK: usize = 998;
/// The portable column list of `channel_connections`.
const CONNECTION_COLUMNS: &str = "id, user_id, channel_kind, target_bot_id, external_bot_id, \
     external_user_id, base_url, sync_cursor, last_context_token, last_inbound_at, sync_mode, \
     status, token_generation, paused_until, last_error, poller_pod_id, poller_lease_until, \
     created_at, updated_at";

enum WriteRequest {
    PutSecret {
        name: String,
        ciphertext: Vec<u8>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ReplaceSecret {
        name: String,
        expected: Vec<u8>,
        ciphertext: Vec<u8>,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    GetOrCreateSecret {
        name: String,
        ciphertext: Vec<u8>,
        reply: oneshot::Sender<Result<Vec<u8>, StoreError>>,
    },
    GetOrCreateMasterKey {
        space_scope: String,
        ciphertext: Vec<u8>,
        reply: oneshot::Sender<Result<Vec<u8>, StoreError>>,
    },
    DeleteSecret {
        name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    #[cfg(any(test, feature = "test-support"))]
    DeleteSecrets {
        prefix: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    SavePushSubscriptions {
        subscriptions: Vec<StoredPushSubscription>,
        refuse_before_commit: bool,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    #[allow(dead_code)]
    SaveChannelConnection {
        // The row is the largest request payload; the enum stays small enough
        // for the writer's channel by boxing it.
        row: Box<StoredChannelConnection>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    SaveChannelConnectionWithSecret {
        row: Box<StoredChannelConnection>,
        secret_name: String,
        sealed: Vec<u8>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    DeleteChannelConnectionWithSecret {
        id: Id,
        secret_name: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    DisableChannelConnectionWithSecret {
        id: Id,
        secret_name: String,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    BeginChannelInbound {
        connection: Id,
        message_id: String,
        created_at: i64,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    ChannelApprovalTag {
        connection: Id,
        approval: Id,
        reply: oneshot::Sender<Result<Option<String>, StoreError>>,
    },
    RecordChannelApprovalTag {
        connection: Id,
        approval: Id,
        tag: String,
        created_at: i64,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ChannelApprovalForTag {
        connection: Id,
        tag: String,
        reply: oneshot::Sender<Result<Option<Id>, StoreError>>,
    },
    #[allow(dead_code)]
    DeleteChannelConnection {
        id: Id,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ClaimChannelConnection {
        id: Id,
        pod_id: String,
        lease_us: i64,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    UpdateChannelCursor {
        id: Id,
        generation: i64,
        pod_id: String,
        cursor: String,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    ResumeChannelInbound {
        id: Id,
        generation: i64,
        now: i64,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    UpdateChannelStatus {
        id: Id,
        generation: i64,
        status: String,
        last_error: Option<String>,
        paused_until: Option<i64>,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    UpdateChannelTarget {
        id: Id,
        target: Option<Id>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    UpdateChannelSyncMode {
        id: Id,
        mode: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RecordChannelInbound {
        id: Id,
        context_token: String,
        last_inbound_at: i64,
        updated_at: i64,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ChannelInboundSeen {
        connection: Id,
        message_id: String,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    MarkChannelInbound {
        connection: Id,
        message_id: String,
        action: String,
        created_at: i64,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    UnmarkChannelInbound {
        connection: Id,
        message_id: String,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    DeleteChannelInbound {
        connection: Id,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RecordChannelRunOrigin {
        run: Id,
        connection: Id,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    DeleteChannelRunOrigins {
        connection: Id,
        reply: oneshot::Sender<Result<u64, StoreError>>,
    },
    DisableChannelConnectionsForUser {
        user: Id,
        reply: oneshot::Sender<Result<Vec<Id>, StoreError>>,
    },
    ImportLegacyState {
        secrets: Vec<StoredSecret>,
        subscriptions: Vec<StoredPushSubscription>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    InvalidateRestoredCredentials {
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    #[allow(dead_code)]
    SetMinReaderVersion {
        version: i64,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    Append {
        request: Box<AppendRequest>,
        planner: Option<AppendPlanner>,
        refuse_before_commit: bool,
        enforce_marker: bool,
        reply: oneshot::Sender<Result<PlannedAppend, StoreError>>,
    },
    RebuildProjections {
        reply: oneshot::Sender<Result<(State, Seq), StoreError>>,
    },
    RecordCommand {
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ClaimCommand {
        command: Id,
        fingerprint: String,
        reply: oneshot::Sender<Result<Option<CommandRecord>, StoreError>>,
    },
    SettleCommand {
        command: Id,
        result: serde_json::Value,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RecordUsage {
        row: Box<crate::store::rows::UsageRecordRow>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    #[cfg(any(test, feature = "test-support"))]
    SetQuotaPolicy {
        policy: crate::store::rows::StoredQuotaPolicy,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    SetQuotaPolicyWithCommand {
        write: QuotaPolicyWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
        refuse_before_commit: bool,
        reply: oneshot::Sender<Result<Option<CommandRecord>, StoreError>>,
    },
    #[cfg(any(test, feature = "test-support"))]
    SetMemberQuota {
        quota: crate::store::rows::StoredMemberQuota,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    #[cfg(any(test, feature = "test-support"))]
    DeleteMemberQuota {
        user: Id,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    SetMemberQuotaWithCommand {
        write: MemberQuotaWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
        refuse_before_commit: bool,
        reply: oneshot::Sender<Result<Option<CommandRecord>, StoreError>>,
    },
    MarkDeploymentUsageSynced {
        id: Id,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    RecordComputeUsage {
        row: Box<crate::store::rows::ComputeUsageRecordRow>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    MarkComputeUsageSynced {
        id: Id,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

pub(crate) struct SqliteStore {
    writer: mpsc::Sender<WriteRequest>,
    reader: SqlitePool,
    writer_task: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// The stable identity authenticated by every `space_secrets` row.
    space_scope: String,
    #[cfg(feature = "test-support")]
    database_path: PathBuf,
    /// The append fingerprints a test makes the record refuse, under
    /// `test-support`.
    ///
    /// A store failure is the one path a test cannot reach through the command
    /// surface, so this seam injects it at the append that would write.
    #[cfg(feature = "test-support")]
    refused_appends: std::sync::Mutex<Vec<String>>,
    #[cfg(feature = "test-support")]
    refused_appends_before_commit: std::sync::Mutex<Vec<String>>,
    #[cfg(feature = "test-support")]
    refused_push_saves: AtomicBool,
    /// Raw fixtures bypass the production marker gate unless a test explicitly
    /// enforces it. Production builds have no such bypass.
    #[cfg(feature = "test-support")]
    marker_guard_bypass: AtomicBool,
}

pub(crate) struct SqliteReader {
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

#[cfg(test)]
mod push_tests {
    use neha::id::Id;
    use serde_json::json;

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

    async fn insert_bot(pool: &sqlx::SqlitePool, bot: Id, version: i64, data: String) {
        sqlx::query(
            "INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
             VALUES ('bot', ?, ?, ?, 0)",
        )
        .bind(bot.to_string())
        .bind(version)
        .bind(data)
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
        insert_bot(
            &pool,
            bot,
            1,
            json!({
                "entity": "bot",
                "id": bot,
                "name": "Scout",
                "instructions": "must not be needed for the name read",
            })
            .to_string(),
        )
        .await;
        assert_eq!(name(&pool, bot).await.unwrap(), "Scout");

        let corrupt = Id::new();
        insert_bot(&pool, corrupt, 1, "{not json".to_owned()).await;
        assert!(name(&pool, corrupt).await.is_err());

        let missing = Id::new();
        insert_bot(
            &pool,
            missing,
            1,
            json!({"entity": "bot", "id": missing}).to_string(),
        )
        .await;
        assert!(name(&pool, missing).await.is_err());

        let future = Id::new();
        insert_bot(
            &pool,
            future,
            2,
            json!({"entity": "bot", "id": future, "name": "Future"}).to_string(),
        )
        .await;
        assert!(name(&pool, future).await.is_err());

        let mismatched = Id::new();
        insert_bot(
            &pool,
            mismatched,
            1,
            json!({"entity": "bot", "id": Id::new(), "name": "Wrong"}).to_string(),
        )
        .await;
        assert!(name(&pool, mismatched).await.is_err());
        pool.close().await;
    }
}

impl ReadBackend for SqliteStore {
    fn events_from(
        &self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'_, Result<EventPage, StoreError>> {
        Box::pin(self.events_from(cursor, limit))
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
    pub async fn open(home: &Home) -> Result<Self, StoreError> {
        Self::open_with_space(home, None).await
    }

    /// Opens the record, using a known hosted Space identity on first open.
    pub async fn open_with_space(home: &Home, space_id: Option<&str>) -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::new()
            .filename(home.db_path())
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(5));

        let mut writer = SqliteConnection::connect_with(&options).await?;
        schema::migrate(&mut writer).await?;
        let space_scope = initialize_space_scope(&mut writer, space_id).await?;

        let reader = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await?;
        let (writer, writer_task) = spawn_writer(writer);

        Ok(Self {
            writer,
            reader,
            writer_task: std::sync::Mutex::new(Some(writer_task)),
            space_scope,
            #[cfg(feature = "test-support")]
            database_path: home.db_path(),
            #[cfg(feature = "test-support")]
            refused_appends: std::sync::Mutex::new(Vec::new()),
            #[cfg(feature = "test-support")]
            refused_appends_before_commit: std::sync::Mutex::new(Vec::new()),
            #[cfg(feature = "test-support")]
            refused_push_saves: AtomicBool::new(false),
            #[cfg(feature = "test-support")]
            marker_guard_bypass: AtomicBool::new(true),
        })
    }

    /// Returns the stable scope bound into auxiliary-secret ciphertext.
    #[must_use]
    pub fn space_scope(&self) -> &str {
        &self.space_scope
    }

    /// Stores one sealed auxiliary secret, replacing its previous value.
    pub(crate) async fn put_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::PutSecret {
                name,
                ciphertext,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Replaces one sealed secret only while it still holds `expected`.
    pub(crate) async fn replace_secret(
        &self,
        name: &str,
        expected: &[u8],
        ciphertext: Vec<u8>,
    ) -> Result<bool, StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::ReplaceSecret {
                name: name.to_owned(),
                expected: expected.to_vec(),
                ciphertext,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Returns the stored ciphertext for one auxiliary secret.
    pub(crate) async fn secret(&self, name: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let stored = sqlx::query_scalar("SELECT ciphertext FROM space_secrets WHERE name = ?")
            .bind(name)
            .fetch_optional(&self.reader)
            .await?;
        Ok(stored)
    }

    /// Returns the stored ciphertexts for a batch of auxiliary secret names.
    pub(crate) async fn secrets_for(
        &self,
        names: &[String],
    ) -> Result<HashMap<String, Vec<u8>>, StoreError> {
        let mut secrets = HashMap::new();
        for batch in names.chunks(500) {
            let placeholders = std::iter::repeat_n("?", batch.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT name, ciphertext FROM space_secrets WHERE name IN ({placeholders})"
            );
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
            for name in batch {
                query = query.bind(name);
            }
            let rows = query.fetch_all(&self.reader).await?;
            for row in rows {
                let name: String = row.try_get("name")?;
                let ciphertext: Vec<u8> = row.try_get("ciphertext")?;
                secrets.insert(name, ciphertext);
            }
        }
        Ok(secrets)
    }

    /// Returns the stored master-key ciphertext for this Space.
    pub(crate) async fn master_key(
        &self,
        space_scope: &str,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        if space_scope != self.space_scope {
            return Err(corrupt(
                "the master-key scope does not belong to this Space",
            ));
        }
        let stored =
            sqlx::query_scalar("SELECT ciphertext FROM space_master_keys WHERE space_id = ?")
                .bind(space_scope)
                .fetch_optional(&self.reader)
                .await?;
        Ok(stored)
    }

    /// Inserts a sealed master key only when this Space has none.
    pub(crate) async fn get_or_create_master_key(
        &self,
        space_scope: String,
        ciphertext: Vec<u8>,
    ) -> Result<Vec<u8>, StoreError> {
        if space_scope != self.space_scope {
            return Err(corrupt(
                "the master-key scope does not belong to this Space",
            ));
        }
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::GetOrCreateMasterKey {
                space_scope,
                ciphertext,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Returns whether any master-key-encrypted table holds a row.
    pub(crate) async fn has_encrypted_rows(&self) -> Result<bool, StoreError> {
        let rows = sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table'")
            .fetch_all(&self.reader)
            .await?;
        let tables: std::collections::HashSet<String> = rows
            .into_iter()
            .map(|row| row.get::<String, _>("name"))
            .collect();
        for table in ["space_secrets", "vault_values"] {
            if tables.contains(table) {
                let exists: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT EXISTS(SELECT 1 FROM {table})"
                )))
                .fetch_one(&self.reader)
                .await?;
                if exists {
                    return Ok(true);
                }
            }
        }

        Ok(false)
    }

    /// Returns whether the one-time legacy auxiliary import committed.
    pub(crate) async fn legacy_import_done(&self) -> Result<bool, StoreError> {
        #[cfg(feature = "test-support")]
        if legacy_marker_fails_for_test(&self.database_path) {
            return Err(corrupt("legacy import marker read failed for a test"));
        }
        let done: Option<i64> = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM meta WHERE key = 'legacy_import_done')",
        )
        .fetch_one(&self.reader)
        .await?;
        Ok(done.unwrap_or(0) != 0)
    }

    /// Inserts a sealed secret only when its name is absent, then returns the
    /// winning ciphertext. The write reservation makes concurrent first uses
    /// converge on one value.
    pub(crate) async fn get_or_create_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> Result<Vec<u8>, StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::GetOrCreateSecret {
                name,
                ciphertext,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Removes one auxiliary secret. An absent row is already clean.
    pub(crate) async fn delete_secret(&self, name: String) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::DeleteSecret { name, reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Removes every auxiliary secret whose name starts with `prefix`.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) async fn delete_secrets(&self, prefix: String) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::DeleteSecrets { prefix, reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Returns every stored Web Push subscription.
    pub(crate) async fn push_subscriptions(
        &self,
    ) -> Result<Vec<StoredPushSubscription>, StoreError> {
        let rows = sqlx::query(
            "SELECT endpoint, account_id, session_id, p256dh, auth, created_at \
             FROM push_subscriptions ORDER BY created_at, endpoint",
        )
        .fetch_all(&self.reader)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(StoredPushSubscription {
                    endpoint: row.try_get("endpoint")?,
                    account_id: row.try_get("account_id")?,
                    session_id: row.try_get("session_id")?,
                    p256dh: row.try_get("p256dh")?,
                    auth: row.try_get("auth")?,
                    created_at: row.try_get("created_at")?,
                })
            })
            .collect()
    }

    /// Replaces the complete Web Push subscription set in one transaction.
    pub(crate) async fn save_push_subscriptions(
        &self,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> Result<(), StoreError> {
        #[cfg(feature = "test-support")]
        let refuse_before_commit = self.refused_push_saves.swap(false, Ordering::SeqCst);
        #[cfg(not(feature = "test-support"))]
        let refuse_before_commit = false;
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::SavePushSubscriptions {
                subscriptions,
                refuse_before_commit,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Returns every external channel connection of this Space.
    pub(crate) async fn channel_connections(
        &self,
    ) -> Result<Vec<StoredChannelConnection>, StoreError> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {CONNECTION_COLUMNS} FROM channel_connections ORDER BY created_at, id"
        )))
        .fetch_all(&self.reader)
        .await?;
        rows.iter()
            .map(channel_connection_from_row)
            .collect::<Result<_, _>>()
    }

    /// Returns one external channel connection.
    #[allow(dead_code)]
    // Read by the Store contract tests; runtime paths patch single fields.
    pub(crate) async fn channel_connection(
        &self,
        id: Id,
    ) -> Result<Option<StoredChannelConnection>, StoreError> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {CONNECTION_COLUMNS} FROM channel_connections WHERE id = ?"
        )))
        .bind(id.to_string())
        .fetch_optional(&self.reader)
        .await?;
        row.as_ref().map(channel_connection_from_row).transpose()
    }

    /// Inserts or replaces one external channel connection.
    #[allow(dead_code)]
    pub(crate) async fn save_channel_connection(
        &self,
        row: StoredChannelConnection,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::SaveChannelConnection {
                row: Box::new(row),
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Removes one connection and every Run origin that points at it.
    #[allow(dead_code)]
    pub(crate) async fn delete_channel_connection(&self, id: Id) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::DeleteChannelConnection { id, reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Claims the poller lease for one active connection.
    ///
    /// A single-process Space owns its rows, so any Pod wins the claim while
    /// the row is active; the written lease is advisory bookkeeping.
    pub(crate) async fn claim_channel_connection(
        &self,
        id: Id,
        pod_id: &str,
        lease_us: i64,
    ) -> Result<bool, StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::ClaimChannelConnection {
                id,
                pod_id: pod_id.to_owned(),
                lease_us,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Reports whether one external message was already routed.
    pub(crate) async fn channel_inbound_seen(
        &self,
        connection: Id,
        message_id: String,
    ) -> Result<bool, StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::ChannelInboundSeen {
                connection,
                message_id,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Records that one external message was routed.
    pub(crate) async fn mark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        action: String,
        created_at: i64,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::MarkChannelInbound {
                connection,
                message_id,
                action,
                created_at,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Forgets one routed-message receipt so a failed delivery retries.
    pub(crate) async fn unmark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::UnmarkChannelInbound {
                connection,
                message_id,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Removes the routed-message records of one connection.
    pub(crate) async fn delete_channel_inbound(&self, connection: Id) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::DeleteChannelInbound { connection, reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Writes one connection's poll cursor without touching its other fields.
    pub(crate) async fn update_channel_cursor(
        &self,
        id: Id,
        generation: i64,
        pod_id: String,
        cursor: String,
    ) -> Result<bool, StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::UpdateChannelCursor {
                id,
                generation,
                pod_id,
                cursor,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Resumes one connection only when its pause has expired.
    pub(crate) async fn resume_channel_inbound(
        &self,
        id: Id,
        generation: i64,
        now: i64,
    ) -> Result<bool, StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::ResumeChannelInbound {
                id,
                generation,
                now,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Writes one connection's status without touching its cursor or identity.
    pub(crate) async fn update_channel_status(
        &self,
        id: Id,
        generation: i64,
        status: String,
        last_error: Option<String>,
        paused_until: Option<i64>,
    ) -> Result<bool, StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::UpdateChannelStatus {
                id,
                generation,
                status,
                last_error,
                paused_until,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Changes one connection's target without touching poll state.
    pub(crate) async fn update_channel_target(
        &self,
        id: Id,
        target: Option<Id>,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::UpdateChannelTarget { id, target, reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Changes one connection's sync mode without touching poll state.
    pub(crate) async fn update_channel_sync_mode(
        &self,
        id: Id,
        mode: String,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::UpdateChannelSyncMode { id, mode, reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Records one inbound message's reply context without touching the cursor.
    pub(crate) async fn record_channel_inbound(
        &self,
        id: Id,
        context_token: String,
        last_inbound_at: i64,
        updated_at: i64,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::RecordChannelInbound {
                id,
                context_token,
                last_inbound_at,
                updated_at,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Returns the connection that started one Run, when a channel did.
    pub(crate) async fn channel_run_origin(&self, run: Id) -> Result<Option<Id>, StoreError> {
        let row = sqlx::query("SELECT connection_id FROM channel_run_origins WHERE run_id = ?")
            .bind(run.to_string())
            .fetch_optional(&self.reader)
            .await?;
        row.map(|row| required_id(row.try_get("connection_id")?))
            .transpose()
    }

    /// Records the connection that started one Run, idempotently.
    pub(crate) async fn record_channel_run_origin(
        &self,
        run: Id,
        connection: Id,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::RecordChannelRunOrigin {
                run,
                connection,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Removes every Run origin of one connection.
    pub(crate) async fn delete_channel_run_origins(
        &self,
        connection: Id,
    ) -> Result<u64, StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::DeleteChannelRunOrigins { connection, reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Disables every connection of one User and returns their identifiers.
    pub(crate) async fn disable_channel_connections_for_user(
        &self,
        user: Id,
    ) -> Result<Vec<Id>, StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::DisableChannelConnectionsForUser { user, reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Makes the next Push subscription save fail before commit, once.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn fail_next_push_subscription_save_for_test(&self) {
        self.refused_push_saves.store(true, Ordering::SeqCst);
    }

    /// Imports legacy files without replacing rows the database already owns.
    pub(crate) async fn import_legacy_state(
        &self,
        secrets: Vec<StoredSecret>,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::ImportLegacyState {
                secrets,
                subscriptions,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Makes the next append whose fingerprint starts with `prefix` fail,
    /// once.
    ///
    /// A test injects the store failure a control change must survive: the
    /// record refuses that one write, and the Space must leave the live state
    /// as it was and record exactly one transition on the retry.
    #[cfg(feature = "test-support")]
    pub fn refuse_next_append_matching_for_test(&self, prefix: impl Into<String>) {
        self.refused_appends
            .lock()
            .expect("the refused-append list is not poisoned")
            .push(prefix.into());
    }

    #[cfg(feature = "test-support")]
    #[allow(dead_code)]
    pub fn enforce_projection_marker_guard_for_test(&self) {
        self.marker_guard_bypass.store(false, Ordering::SeqCst);
    }

    fn marker_enforced(&self) -> bool {
        #[cfg(not(feature = "test-support"))]
        {
            true
        }
        #[cfg(feature = "test-support")]
        {
            !self.marker_guard_bypass.load(Ordering::SeqCst)
        }
    }

    /// Appends the events of one command, or returns the ones it wrote before.
    pub async fn append(&self, request: AppendRequest) -> Result<AppendResult, StoreError> {
        Ok(self.append_inner(request, None).await?.result)
    }

    /// Appends after the caller validates a plan in the writer's transaction.
    pub(crate) async fn append_planned(
        &self,
        request: AppendRequest,
        planner: AppendPlanner,
    ) -> Result<PlannedAppend, StoreError> {
        self.append_inner(request, Some(planner)).await
    }

    async fn append_inner(
        &self,
        request: AppendRequest,
        planner: Option<AppendPlanner>,
    ) -> Result<PlannedAppend, StoreError> {
        #[cfg(feature = "test-support")]
        if let Ok(mut refused) = self.refused_appends.lock()
            && let Some(index) = refused
                .iter()
                .position(|prefix| request.fingerprint.starts_with(prefix.as_str()))
        {
            refused.remove(index);
            return Err(StoreError::Corrupt("a test refused this append".to_owned()));
        }
        #[cfg(feature = "test-support")]
        let refuse_before_commit =
            if let Ok(mut refused) = self.refused_appends_before_commit.lock() {
                refused
                    .iter()
                    .position(|prefix| request.fingerprint.starts_with(prefix.as_str()))
                    .map(|index| refused.remove(index))
                    .is_some()
            } else {
                false
            };
        #[cfg(not(feature = "test-support"))]
        let refuse_before_commit = false;
        let (reply, answer) = oneshot::channel();

        self.writer
            .send(WriteRequest::Append {
                request: Box::new(request),
                planner,
                refuse_before_commit,
                enforce_marker: self.marker_enforced(),
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;

        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Reads up to `limit` events after a cursor.
    ///
    /// An event whose kind this version does not know is skipped when it is
    /// presentation, and stops the read when it is an authority event.
    pub async fn events_from(&self, cursor: Seq, limit: usize) -> Result<EventPage, StoreError> {
        read_events(&self.reader, cursor, limit).await
    }

    /// Returns the cursor of the last recorded event.
    pub async fn last_seq(&self) -> Result<Seq, StoreError> {
        let text: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'last_seq'")
            .fetch_one(&self.reader)
            .await?;
        text.parse::<i64>()
            .ok()
            .and_then(Seq::from_i64)
            .ok_or_else(|| corrupt("last_seq is not a cursor"))
    }

    /// Reads markers and required DTO rows from one SQLite snapshot.
    pub async fn projection_metadata(&self) -> Result<ProjectionMetadata, StoreError> {
        let mut transaction = self.reader.begin().await?;
        let metadata = Self::read_projection_metadata(&mut transaction).await?;
        transaction.commit().await?;
        Ok(metadata)
    }

    /// Reads the cursor and trust markers first, loading required DTOs only
    /// when the marker is usable. Bad markers take the cheap rebuild path.
    pub(crate) async fn read_projection_metadata(
        connection: &mut SqliteConnection,
    ) -> Result<ProjectionMetadata, StoreError> {
        let last_text: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'last_seq'")
            .fetch_one(&mut *connection)
            .await?;
        let last_seq = last_text
            .parse::<i64>()
            .ok()
            .and_then(Seq::from_i64)
            .ok_or_else(|| corrupt("last_seq is not a cursor"))?;
        let (event_count, min_seq, max_seq): (i64, i64, i64) = sqlx::query_as(
            "SELECT COUNT(*), COALESCE(MIN(seq), 0), COALESCE(MAX(seq), 0) FROM events",
        )
        .fetch_one(&mut *connection)
        .await?;
        if event_count != last_seq.as_i64()
            || max_seq != last_seq.as_i64()
            || (last_seq.as_i64() > 0 && min_seq != 1)
            || (last_seq == Seq::ZERO && event_count != 0)
        {
            return Err(corrupt(format!(
                "events shape (count {event_count}, min {min_seq}, max {max_seq}) \
             does not match last_seq {}",
                last_seq.as_i64()
            )));
        }
        let rows = sqlx::query(
            "SELECT key, value FROM meta WHERE key IN \
             ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version')",
        )
        .fetch_all(&mut *connection)
        .await?;
        let mut projection_seq = None;
        let mut manifest_version = None;
        let mut max_authority_kind_version = None;
        for row in rows {
            let key: String = row.try_get("key")?;
            let value: String = row.try_get("value")?;
            match key.as_str() {
                "projection_seq" => projection_seq = Some(value),
                "hot_state_manifest_version" => manifest_version = Some(value),
                "max_authority_kind_version" => max_authority_kind_version = Some(value),
                _ => unreachable!("marker query returned an unknown key"),
            }
        }
        // A legacy database opened read-only (the offline migrator) may predate
        // the schema 38 File-scope table. Probe the catalog first so a missing
        // table is reported as untrusted metadata instead of a SQL error; the
        // cursor and event-shape checks above stay authoritative.
        let tables: Vec<String> =
            sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table'")
                .fetch_all(&mut *connection)
                .await?;
        if let Some(missing) = crate::projection::ProjectionTable::missing_core(|name| {
            tables.iter().any(|known| known == name)
        }) {
            return Err(corrupt(format!(
                "the projection table {missing} is missing; this Space must be restored or rebuilt"
            )));
        }
        let additive_projections_present = tables.iter().any(|table| table == "proj_file_scopes")
            && tables.iter().any(|table| table == "proj_message_cursors");
        let mut metadata = ProjectionMetadata {
            last_seq,
            projection_seq,
            manifest_version,
            max_authority_kind_version,
            additive_projections_present,
            entities: None,
            hot_projections: None,
            has_projection_rows: None,
        };
        if metadata.needs_cache_validation() {
            let entity_rows = sqlx::query(
                "SELECT kind, entity_id, dto_version, data_json, updated_seq FROM space_entities \
                 ORDER BY kind, entity_id",
            )
            .fetch_all(&mut *connection)
            .await?;
            metadata.entities = Some(
                entity_rows
                    .into_iter()
                    .map(|row| {
                        Ok(StoredEntityRow {
                            kind: row.try_get("kind")?,
                            entity_id: row.try_get("entity_id")?,
                            dto_version: row.try_get("dto_version")?,
                            data_json: row.try_get("data_json")?,
                            updated_seq: row.try_get("updated_seq")?,
                        })
                    })
                    .collect::<Result<Vec<_>, sqlx::Error>>()?,
            );
        }
        if metadata.needs_hot_projections() {
            let task_rows = sqlx::query(
                "SELECT task_id, group_id, root_message_id, thread_id, owner_id, assignee_id, \
                        state, active_run_id, claimed_by_id, created, changed_seq, tags_json, needs_json \
                 FROM proj_tasks ORDER BY task_id",
            )
            .fetch_all(&mut *connection)
            .await?;
            let tasks = task_rows
                .into_iter()
                .map(|row| {
                    Ok(StoredTaskRow {
                        task_id: row.try_get("task_id")?,
                        group_id: row.try_get("group_id")?,
                        root_message_id: row.try_get("root_message_id")?,
                        thread_id: row.try_get("thread_id")?,
                        owner_id: row.try_get("owner_id")?,
                        assignee_id: row.try_get("assignee_id")?,
                        state: row.try_get("state")?,
                        active_run_id: row.try_get("active_run_id")?,
                        claimed_by_id: row.try_get("claimed_by_id")?,
                        created: row.try_get("created")?,
                        changed_seq: row.try_get("changed_seq")?,
                        tags_json: row.try_get("tags_json")?,
                        needs_json: row.try_get("needs_json")?,
                    })
                })
                .collect::<Result<Vec<_>, sqlx::Error>>()?;

            let page_rows = sqlx::query(
                "SELECT page_id, owner_id, access, chat_id, bot_id, read_only, seq \
                 FROM proj_pages ORDER BY page_id",
            )
            .fetch_all(&mut *connection)
            .await?;
            let pages = page_rows
                .into_iter()
                .map(|row| {
                    Ok(StoredPageAclRow {
                        page_id: row.try_get("page_id")?,
                        owner_id: row.try_get("owner_id")?,
                        access: row.try_get("access")?,
                        chat_id: row.try_get("chat_id")?,
                        bot_id: row.try_get("bot_id")?,
                        read_only: row.try_get("read_only")?,
                        seq: row.try_get("seq")?,
                    })
                })
                .collect::<Result<Vec<_>, sqlx::Error>>()?;

            let approval_rows = sqlx::query(
                "SELECT approval_id, run_id, decided, expired, seq, card_json \
                 FROM proj_approvals \
                 WHERE (decided IS NULL AND expired = 0) \
                    OR run_id IN (SELECT run_id FROM proj_runs WHERE status IN ('queued', 'running', 'waiting')) \
                 ORDER BY seq ASC, approval_id ASC",
            )
            .fetch_all(&mut *connection)
            .await?;
            let approvals = approval_rows
                .into_iter()
                .map(|row| {
                    Ok(StoredApprovalRow {
                        approval_id: row.try_get("approval_id")?,
                        run_id: row.try_get("run_id")?,
                        decided: row.try_get("decided")?,
                        expired: row.try_get("expired")?,
                        seq: row.try_get("seq")?,
                        card_json: row.try_get("card_json")?,
                    })
                })
                .collect::<Result<Vec<_>, sqlx::Error>>()?;

            let active_run_rows = sqlx::query(
                "SELECT run_id, status, seq, steps_json, actions_json \
                 FROM proj_runs \
                 WHERE status IN ('queued', 'running', 'waiting') \
                 ORDER BY run_id",
            )
            .fetch_all(&mut *connection)
            .await?;
            let active_runs = active_run_rows
                .into_iter()
                .map(|row| {
                    Ok(StoredActiveRunChildrenRow {
                        run_id: row.try_get("run_id")?,
                        status: row.try_get("status")?,
                        seq: row.try_get("seq")?,
                        steps_json: row.try_get("steps_json")?,
                        actions_json: row.try_get("actions_json")?,
                    })
                })
                .collect::<Result<Vec<_>, sqlx::Error>>()?;

            metadata.hot_projections = Some(HotProjectionRows {
                tasks,
                pages,
                approvals,
                active_runs,
            });
        }
        if metadata.needs_projection_presence() {
            let mut has_projection_rows = false;
            for table in crate::projection::ProjectionTable::ALL {
                if !tables.iter().any(|known| known == table.name()) {
                    continue;
                }
                let exists: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT EXISTS(SELECT 1 FROM {})",
                    table.name()
                )))
                .fetch_one(&mut *connection)
                .await?;
                has_projection_rows |= exists;
            }
            let fts_exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM proj_messages_fts)")
                    .fetch_one(&mut *connection)
                    .await?;
            metadata.has_projection_rows = Some(has_projection_rows || fts_exists);
        }
        Ok(metadata)
    }

    /// Rebuilds the read models through the sole SQLite writer task.
    pub async fn rebuild_projections(&self) -> Result<(State, Seq), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::RebuildProjections { reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Replays a cold record from one consistent SQLite read snapshot. This is
    /// deliberately best-effort: a concurrent append may commit after the
    /// snapshot and is simply observed on the next read.
    pub async fn replay(&self, projection: &mut dyn Projection) -> Result<Seq, StoreError> {
        let mut connection = self.reader.acquire().await?;
        let mut transaction = connection.begin().await?;
        let mut cursor = Seq::ZERO;
        loop {
            let page = read_events_from(&mut transaction, cursor, PAGE_SIZE).await?;
            for event in &page.events {
                projection.apply(event).map_err(StoreError::Corrupt)?;
            }
            if page.next <= cursor {
                break;
            }
            cursor = page.next;
        }
        transaction.commit().await?;
        Ok(cursor)
    }

    /// Returns a recorded command, if the record holds it.
    pub async fn command(&self, command: Id) -> Result<Option<CommandRecord>, StoreError> {
        let row =
            sqlx::query("SELECT fingerprint, last_seq, result FROM commands WHERE command_id = ?")
                .bind(command.to_string())
                .fetch_optional(&self.reader)
                .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let fingerprint: String = row.try_get("fingerprint")?;
        let last: i64 = row.try_get("last_seq")?;
        let last_seq = Seq::from_i64(last).ok_or_else(|| corrupt("command cursor"))?;
        let stored: Option<String> = row.try_get("result")?;
        let result = stored
            .map(|text| {
                serde_json::from_str(&text).map_err(|_| corrupt("command result is not JSON"))
            })
            .transpose()?;

        Ok(Some(CommandRecord {
            fingerprint,
            last_seq,
            result,
        }))
    }

    /// Reads the current values of the named Vault entries.
    ///
    /// Queries are batched below SQLite's bind-variable limit. No values are
    /// cached: a caller gets the rows that exist when its query runs.
    pub async fn vault_values_for(
        &self,
        entries: &[Id],
    ) -> Result<HashMap<Id, StoredVaultValue>, StoreError> {
        let mut values = HashMap::new();
        for batch in entries.chunks(500) {
            let placeholders = std::iter::repeat_n("?", batch.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT entry, owner, sealed, ciphertext FROM vault_values \
                 WHERE entry IN ({placeholders})"
            );
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
            for entry in batch {
                query = query.bind(entry.to_string());
            }
            let rows = query.fetch_all(&self.reader).await?;
            for row in rows {
                // One malformed row must not fail the whole batch: the entries
                // that decode still reach the action, and the malformed one is
                // left out as unreadable.
                let parsed = (|| {
                    let entry = row.try_get::<String, _>("entry").ok()?;
                    let entry = entry.parse::<Id>().ok()?;
                    let owner = row.try_get::<String, _>("owner").ok()?;
                    let owner = owner.parse::<Id>().ok()?;
                    let sealed = row.try_get::<String, _>("sealed").ok()?;
                    let sealed = sealed.parse::<Id>().ok()?;
                    let ciphertext = row.try_get::<Vec<u8>, _>("ciphertext").ok()?;
                    Some((
                        entry,
                        StoredVaultValue {
                            owner,
                            sealed,
                            ciphertext,
                        },
                    ))
                })();
                match parsed {
                    Some((entry, value)) => {
                        values.insert(entry, value);
                    }
                    None => tracing::warn!(
                        target: "neha::vault",
                        event = "vault.row.malformed",
                        "skipping a malformed Vault row"
                    ),
                }
            }
        }

        Ok(values)
    }

    /// Records a command's result without appending events.
    ///
    /// An idempotent command that changed nothing still owes its caller the
    /// same answer on a retry.
    pub async fn record_command_result(
        &self,
        command: Id,
        fingerprint: impl Into<String>,
        result: serde_json::Value,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::RecordCommand {
                command,
                fingerprint: fingerprint.into(),
                result,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Returns the provider-native state recorded for one run step.
    pub async fn continuation(
        &self,
        run: Id,
        step: u32,
    ) -> Result<Option<neha_loop::Continuation>, StoreError> {
        let row = sqlx::query(
            "SELECT protocol, provider, model, state FROM run_continuations \
             WHERE run = ? AND step = ?",
        )
        .bind(run.to_string())
        .bind(i64::from(step))
        .fetch_optional(&self.reader)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let protocol: String = row.try_get("protocol")?;
        let provider: String = row.try_get("provider")?;
        let model: String = row.try_get("model")?;
        let stored: String = row.try_get("state")?;
        let state =
            serde_json::from_str(&stored).map_err(|_| corrupt("continuation state is not JSON"))?;

        Ok(Some(neha_loop::Continuation {
            protocol,
            provider,
            model,
            state,
        }))
    }

    /// Returns one Run step's stored reasoning text.
    pub async fn reasoning(
        &self,
        run: Id,
        step: u32,
    ) -> Result<Option<StoredReasoning>, StoreError> {
        let row = sqlx::query(
            "SELECT CASE WHEN length(CAST(text AS BLOB)) <= 65536 THEN text END AS text, \
             CASE WHEN length(CAST(preview AS BLOB)) <= 640 AND instr(preview, char(0)) = 0 AND length(preview) <= 160 THEN preview ELSE '' END AS preview, \
             CASE WHEN text_bytes <= 65536 THEN text_bytes ELSE 0 END AS text_bytes, \
             omitted_bytes, redacted FROM run_reasoning \
             WHERE run = ? AND step = ?",
        )
        .bind(run.to_string())
        .bind(i64::from(step))
        .fetch_optional(&self.reader)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(StoredReasoning {
            run,
            step,
            row: ReasoningRow::from_stored(
                row.try_get("text")?,
                row.try_get("preview")?,
                row.try_get("text_bytes")?,
                row.try_get("omitted_bytes")?,
                row.try_get("redacted")?,
            )?,
        }))
    }

    /// Returns reasoning display metadata without selecting the text column.
    pub async fn reasoning_summaries(
        &self,
        run: Id,
        steps: &[u32],
    ) -> Result<HashMap<u32, ReasoningSummary>, StoreError> {
        let mut summaries = HashMap::new();
        for batch in steps.chunks(500) {
            let placeholders = std::iter::repeat_n("?", batch.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT step, \
                 (text IS NOT NULL AND length(CAST(text AS BLOB)) <= 65536) AS provided, \
                 redacted, CASE WHEN length(CAST(preview AS BLOB)) <= 640 AND instr(preview, char(0)) = 0 AND length(preview) <= 160 THEN preview ELSE '' END AS preview, \
                 CASE WHEN text_bytes <= 65536 THEN text_bytes ELSE 0 END AS text_bytes, \
                 omitted_bytes FROM run_reasoning \
                 WHERE run = ? AND step IN ({placeholders})"
            );
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(run.to_string());
            for step in batch {
                query = query.bind(i64::from(*step));
            }
            for row in query.fetch_all(&self.reader).await? {
                let summary = ReasoningSummary::from_stored(
                    row.try_get("step")?,
                    row.try_get("provided")?,
                    row.try_get("redacted")?,
                    row.try_get("preview")?,
                    row.try_get("text_bytes")?,
                    row.try_get("omitted_bytes")?,
                )?;
                summaries.insert(summary.step, summary);
            }
        }
        Ok(summaries)
    }

    /// Returns bounded reasoning text for the requested Steps in one batch.
    pub async fn reasoning_texts(
        &self,
        run: Id,
        steps: &[u32],
    ) -> Result<HashMap<u32, String>, StoreError> {
        let mut texts = HashMap::new();
        for batch in steps.chunks(500) {
            let placeholders = std::iter::repeat_n("?", batch.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT step, CASE WHEN length(CAST(text AS BLOB)) <= 65536 THEN text END AS text \
                 FROM run_reasoning WHERE run = ? AND step IN ({placeholders})"
            );
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(run.to_string());
            for step in batch {
                query = query.bind(i64::from(*step));
            }
            for row in query.fetch_all(&self.reader).await? {
                let step = u32::try_from(row.try_get::<i64, _>("step")?)
                    .map_err(|_| corrupt("reasoning step is out of range"))?;
                if let Some(text) = row.try_get::<Option<String>, _>("text")? {
                    texts.insert(step, text);
                }
            }
        }
        Ok(texts)
    }

    /// Returns Model metadata and reasoning presence for the requested Runs.
    pub async fn run_metadata(
        &self,
        runs: &[Id],
    ) -> Result<HashMap<Id, StoredRunMetadata>, StoreError> {
        let mut metadata = HashMap::new();
        for batch in runs.chunks(500) {
            let placeholders = std::iter::repeat_n("?", batch.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT run, model_name, thinking_level, \
                 EXISTS(SELECT 1 FROM run_reasoning \
                       WHERE run_reasoning.run = run_metadata.run) AS has_reasoning \
                 FROM run_metadata WHERE run IN ({placeholders})"
            );
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
            for run in batch {
                query = query.bind(run.to_string());
            }
            for row in query.fetch_all(&self.reader).await? {
                let run: String = row.try_get("run")?;
                let run = run
                    .parse::<Id>()
                    .map_err(|_| corrupt("run metadata Run id"))?;
                metadata.insert(
                    run,
                    StoredRunMetadata {
                        run,
                        model_name: row.try_get("model_name")?,
                        thinking_level: thinking_level_from_text(row.try_get("thinking_level")?)?,
                        has_reasoning: row.try_get("has_reasoning")?,
                    },
                );
            }
        }
        Ok(metadata)
    }

    /// Claims a command identifier before an idempotent effect runs.
    ///
    /// A `None` answer means this call inserted the claim. An answer with a
    /// record means another call already used the identifier, either still
    /// pending (`result` is `None`) or settled. Claiming first means two
    /// effects with one identifier cannot both run.
    pub async fn claim_command(
        &self,
        command: Id,
        fingerprint: impl Into<String>,
    ) -> Result<Option<CommandRecord>, StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::ClaimCommand {
                command,
                fingerprint: fingerprint.into(),
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Settles a command claimed before its effect ran.
    pub async fn settle_command(
        &self,
        command: Id,
        result: serde_json::Value,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::SettleCommand {
                command,
                result,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Stops the writer and closes the record.
    pub async fn close(&self) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        let _ = self.writer.send(WriteRequest::Shutdown { reply }).await;
        let _ = answer.await;
        let task = self.writer_task.lock().expect("writer task lock").take();
        if let Some(task) = task {
            let _ = task.await;
        }
        self.reader.close().await;

        Ok(())
    }

    /// Records the oldest reader version the writer declares.
    #[allow(dead_code)]
    pub(crate) async fn set_min_reader_version(&self, version: i64) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::SetMinReaderVersion { version, reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Makes the next append whose fingerprint starts with `prefix` fail just
    /// before commit, once, so a contract test can prove transaction rollback.
    #[cfg(feature = "test-support")]
    pub fn refuse_next_append_before_commit_for_test(&self, prefix: impl Into<String>) {
        self.refused_appends_before_commit
            .lock()
            .expect("the refused-append list is not poisoned")
            .push(prefix.into());
    }

    /// Clears credentials that must not survive an offline deployment restore.
    pub(crate) async fn invalidate_restored_credentials(&self) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::InvalidateRestoredCredentials { reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }
}

async fn initialize_space_scope(
    connection: &mut SqliteConnection,
    space_id: Option<&str>,
) -> Result<String, StoreError> {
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

async fn write_replace_secret(
    connection: &mut SqliteConnection,
    name: String,
    expected: Vec<u8>,
    ciphertext: Vec<u8>,
) -> Result<bool, StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    let updated = sqlx::query(
        "UPDATE space_secrets SET ciphertext = ?, updated_at = ? \
         WHERE name = ? AND ciphertext = ?",
    )
    .bind(ciphertext)
    .bind(neha::time::Timestamp::now().as_microseconds())
    .bind(name)
    .bind(expected)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(updated.rows_affected() == 1)
}

async fn write_secret(
    connection: &mut SqliteConnection,
    name: String,
    ciphertext: Vec<u8>,
) -> Result<(), StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query(
        "INSERT INTO space_secrets (name, ciphertext, updated_at) VALUES (?, ?, ?) \
         ON CONFLICT(name) DO UPDATE SET ciphertext = excluded.ciphertext, \
         updated_at = excluded.updated_at",
    )
    .bind(name)
    .bind(ciphertext)
    .bind(neha::time::Timestamp::now().as_microseconds())
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;

    Ok(())
}

async fn get_or_create_secret(
    connection: &mut SqliteConnection,
    name: String,
    ciphertext: Vec<u8>,
) -> Result<Vec<u8>, StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query(
        "INSERT INTO space_secrets (name, ciphertext, updated_at) VALUES (?, ?, ?) \
         ON CONFLICT(name) DO NOTHING",
    )
    .bind(&name)
    .bind(ciphertext)
    .bind(neha::time::Timestamp::now().as_microseconds())
    .execute(&mut *transaction)
    .await?;
    let stored: Vec<u8> = sqlx::query_scalar("SELECT ciphertext FROM space_secrets WHERE name = ?")
        .bind(name)
        .fetch_one(&mut *transaction)
        .await?;
    transaction.commit().await?;

    Ok(stored)
}

async fn get_or_create_master_key(
    connection: &mut SqliteConnection,
    space_scope: String,
    ciphertext: Vec<u8>,
) -> Result<Vec<u8>, StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query(
        "INSERT INTO space_master_keys (space_id, ciphertext, created_at, kek_version) \
         VALUES (?, ?, ?, 1) ON CONFLICT(space_id) DO NOTHING",
    )
    .bind(&space_scope)
    .bind(ciphertext)
    .bind(Timestamp::now().as_microseconds())
    .execute(&mut *transaction)
    .await?;
    let stored: Vec<u8> =
        sqlx::query_scalar("SELECT ciphertext FROM space_master_keys WHERE space_id = ?")
            .bind(space_scope)
            .fetch_one(&mut *transaction)
            .await?;
    transaction.commit().await?;
    Ok(stored)
}

async fn delete_secret(connection: &mut SqliteConnection, name: String) -> Result<(), StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query("DELETE FROM space_secrets WHERE name = ?")
        .bind(name)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;

    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
async fn delete_secrets(
    connection: &mut SqliteConnection,
    prefix: String,
) -> Result<(), StoreError> {
    let prefix_chars = i64::try_from(prefix.chars().count())
        .map_err(|_| corrupt("secret prefix exceeds database range"))?;
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query("DELETE FROM space_secrets WHERE substr(name, 1, ?) = ?")
        .bind(prefix_chars)
        .bind(prefix)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;

    Ok(())
}

async fn save_push_subscriptions(
    connection: &mut SqliteConnection,
    subscriptions: Vec<StoredPushSubscription>,
    refuse_before_commit: bool,
) -> Result<(), StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    let rows = sqlx::query("SELECT endpoint, created_at FROM push_subscriptions")
        .fetch_all(&mut *transaction)
        .await?;
    let existing = rows
        .into_iter()
        .map(|row| {
            Ok((
                row.try_get::<String, _>("endpoint")?,
                row.try_get::<i64, _>("created_at")?,
            ))
        })
        .collect::<Result<HashMap<_, _>, sqlx::Error>>()?;
    let endpoints: std::collections::HashSet<String> = subscriptions
        .iter()
        .map(|row| row.endpoint.clone())
        .collect();
    for endpoint in existing.keys() {
        if !endpoints.contains(endpoint) {
            sqlx::query("DELETE FROM push_subscriptions WHERE endpoint = ?")
                .bind(endpoint)
                .execute(&mut *transaction)
                .await?;
        }
    }
    for subscription in &subscriptions {
        sqlx::query(
            "INSERT INTO push_subscriptions \
             (endpoint, account_id, session_id, p256dh, auth, created_at) \
             VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT(endpoint) DO UPDATE SET account_id = excluded.account_id, \
             session_id = excluded.session_id, p256dh = excluded.p256dh, \
             auth = excluded.auth",
        )
        .bind(&subscription.endpoint)
        .bind(&subscription.account_id)
        .bind(&subscription.session_id)
        .bind(&subscription.p256dh)
        .bind(&subscription.auth)
        .bind(
            existing
                .get(&subscription.endpoint)
                .copied()
                .unwrap_or(subscription.created_at),
        )
        .execute(&mut *transaction)
        .await?;
    }
    if refuse_before_commit {
        return Err(StoreError::Corrupt(
            "a test refused this Push subscription save before commit".to_owned(),
        ));
    }
    transaction.commit().await?;

    Ok(())
}

fn channel_connection_from_row(
    row: &sqlx::sqlite::SqliteRow,
) -> Result<StoredChannelConnection, StoreError> {
    Ok(StoredChannelConnection {
        id: required_id(row.try_get("id")?)?,
        user_id: required_id(row.try_get("user_id")?)?,
        channel_kind: row.try_get("channel_kind")?,
        target_bot_id: parse_id(row.try_get("target_bot_id")?)?,
        external_bot_id: row.try_get("external_bot_id")?,
        external_user_id: row.try_get("external_user_id")?,
        base_url: row.try_get("base_url")?,
        sync_cursor: row.try_get("sync_cursor")?,
        last_context_token: row.try_get("last_context_token")?,
        last_inbound_at: row.try_get("last_inbound_at")?,
        sync_mode: row.try_get("sync_mode")?,
        status: row.try_get("status")?,
        token_generation: row.try_get("token_generation")?,
        paused_until: row.try_get("paused_until")?,
        last_error: row.try_get("last_error")?,
        poller_pod_id: row.try_get("poller_pod_id")?,
        poller_lease_until: row.try_get("poller_lease_until")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

async fn channel_inbound_seen(
    connection: &mut SqliteConnection,
    id: Id,
    message_id: String,
) -> Result<bool, StoreError> {
    let seen: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM channel_inbound_messages \
         WHERE connection_id = ? AND message_id = ?",
    )
    .bind(id.to_string())
    .bind(message_id)
    .fetch_one(connection)
    .await?;
    Ok(seen > 0)
}

async fn mark_channel_inbound(
    connection: &mut SqliteConnection,
    id: Id,
    message_id: String,
    action: String,
    created_at: i64,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO channel_inbound_messages \
         (connection_id, message_id, action, created_at) VALUES (?, ?, ?, ?) \
         ON CONFLICT(connection_id, message_id) DO UPDATE SET action = excluded.action",
    )
    .bind(id.to_string())
    .bind(message_id)
    .bind(action)
    .bind(created_at)
    .execute(connection)
    .await?;
    Ok(())
}

async fn unmark_channel_inbound(
    connection: &mut SqliteConnection,
    id: Id,
    message_id: String,
) -> Result<(), StoreError> {
    sqlx::query(
        "DELETE FROM channel_inbound_messages \
         WHERE connection_id = ? AND message_id = ?",
    )
    .bind(id.to_string())
    .bind(message_id)
    .execute(connection)
    .await?;
    Ok(())
}

async fn delete_channel_inbound(
    connection: &mut SqliteConnection,
    id: Id,
) -> Result<(), StoreError> {
    sqlx::query("DELETE FROM channel_inbound_messages WHERE connection_id = ?")
        .bind(id.to_string())
        .execute(connection)
        .await?;
    Ok(())
}

async fn resume_channel_inbound(
    connection: &mut SqliteConnection,
    id: Id,
    generation: i64,
    now: i64,
) -> Result<bool, StoreError> {
    let result = sqlx::query(
        "UPDATE channel_connections SET status = 'active', last_error = NULL, \
         paused_until = NULL, updated_at = ? \
         WHERE id = ? AND token_generation = ? AND status = 'paused' \
           AND (paused_until IS NULL OR paused_until <= ?)",
    )
    .bind(now)
    .bind(id.to_string())
    .bind(generation)
    .bind(now)
    .execute(connection)
    .await?;
    Ok(result.rows_affected() > 0)
}

async fn update_channel_cursor(
    connection: &mut SqliteConnection,
    id: Id,
    generation: i64,
    pod_id: String,
    cursor: String,
) -> Result<bool, StoreError> {
    let updated_at = neha::time::Timestamp::now().as_microseconds();
    let result = sqlx::query(
        "UPDATE channel_connections SET sync_cursor = ?, updated_at = ? \
         WHERE id = ? AND token_generation = ? AND poller_pod_id = ?",
    )
    .bind(cursor)
    .bind(updated_at)
    .bind(id.to_string())
    .bind(generation)
    .bind(pod_id)
    .execute(connection)
    .await?;
    Ok(result.rows_affected() > 0)
}

async fn update_channel_status(
    connection: &mut SqliteConnection,
    id: Id,
    generation: i64,
    status: String,
    last_error: Option<String>,
    paused_until: Option<i64>,
) -> Result<bool, StoreError> {
    let updated_at = neha::time::Timestamp::now().as_microseconds();
    let result = sqlx::query(
        "UPDATE channel_connections SET status = ?, last_error = ?, paused_until = ?, \
         updated_at = ? WHERE id = ? AND token_generation = ?",
    )
    .bind(status)
    .bind(last_error)
    .bind(paused_until)
    .bind(updated_at)
    .bind(id.to_string())
    .bind(generation)
    .execute(connection)
    .await?;
    Ok(result.rows_affected() > 0)
}

async fn update_channel_target(
    connection: &mut SqliteConnection,
    id: Id,
    target: Option<Id>,
) -> Result<(), StoreError> {
    let updated_at = neha::time::Timestamp::now().as_microseconds();
    sqlx::query("UPDATE channel_connections SET target_bot_id = ?, updated_at = ? WHERE id = ?")
        .bind(target.map(|id| id.to_string()))
        .bind(updated_at)
        .bind(id.to_string())
        .execute(connection)
        .await?;
    Ok(())
}

async fn update_channel_sync_mode(
    connection: &mut SqliteConnection,
    id: Id,
    mode: String,
) -> Result<(), StoreError> {
    let updated_at = neha::time::Timestamp::now().as_microseconds();
    sqlx::query("UPDATE channel_connections SET sync_mode = ?, updated_at = ? WHERE id = ?")
        .bind(mode)
        .bind(updated_at)
        .bind(id.to_string())
        .execute(connection)
        .await?;
    Ok(())
}

async fn record_channel_inbound(
    connection: &mut SqliteConnection,
    id: Id,
    context_token: String,
    last_inbound_at: i64,
    updated_at: i64,
) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE channel_connections SET last_context_token = ?, last_inbound_at = ?, \
         updated_at = ? WHERE id = ?",
    )
    .bind(context_token)
    .bind(last_inbound_at)
    .bind(updated_at)
    .bind(id.to_string())
    .execute(connection)
    .await?;
    Ok(())
}

async fn save_channel_connection(
    connection: &mut SqliteConnection,
    row: StoredChannelConnection,
) -> Result<(), StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query(
        "INSERT INTO channel_connections (id, user_id, channel_kind, target_bot_id, \
         external_bot_id, external_user_id, base_url, sync_cursor, last_context_token, \
         last_inbound_at, sync_mode, status, token_generation, paused_until, last_error, \
         poller_pod_id, poller_lease_until, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(id) DO UPDATE SET user_id = excluded.user_id, \
         channel_kind = excluded.channel_kind, target_bot_id = excluded.target_bot_id, \
         external_bot_id = excluded.external_bot_id, \
         external_user_id = excluded.external_user_id, base_url = excluded.base_url, \
         sync_cursor = excluded.sync_cursor, \
         last_context_token = excluded.last_context_token, \
         last_inbound_at = excluded.last_inbound_at, sync_mode = excluded.sync_mode, \
         status = excluded.status, token_generation = excluded.token_generation, \
         paused_until = excluded.paused_until, last_error = excluded.last_error, \
         poller_pod_id = excluded.poller_pod_id, \
         poller_lease_until = excluded.poller_lease_until, \
         created_at = excluded.created_at, updated_at = excluded.updated_at",
    )
    .bind(row.id.to_string())
    .bind(row.user_id.to_string())
    .bind(row.channel_kind)
    .bind(row.target_bot_id.map(|id| id.to_string()))
    .bind(row.external_bot_id)
    .bind(row.external_user_id)
    .bind(row.base_url)
    .bind(row.sync_cursor)
    .bind(row.last_context_token)
    .bind(row.last_inbound_at)
    .bind(row.sync_mode)
    .bind(row.status)
    .bind(row.token_generation)
    .bind(row.paused_until)
    .bind(row.last_error)
    .bind(row.poller_pod_id)
    .bind(row.poller_lease_until)
    .bind(row.created_at)
    .bind(row.updated_at)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

async fn delete_channel_connection(
    connection: &mut SqliteConnection,
    id: Id,
) -> Result<(), StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query("DELETE FROM channel_run_origins WHERE connection_id = ?")
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM channel_inbound_messages WHERE connection_id = ?")
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM channel_approval_tags WHERE connection_id = ?")
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM channel_connections WHERE id = ?")
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

async fn claim_channel_connection(
    connection: &mut SqliteConnection,
    id: Id,
    pod_id: String,
    lease_us: i64,
) -> Result<bool, StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    let status: Option<String> =
        sqlx::query_scalar("SELECT status FROM channel_connections WHERE id = ?")
            .bind(id.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
    if status.as_deref() != Some("active") {
        transaction.commit().await?;
        return Ok(false);
    }
    let now = Timestamp::now().as_microseconds();
    sqlx::query(
        "UPDATE channel_connections SET poller_pod_id = ?, poller_lease_until = ?, \
         updated_at = ? WHERE id = ?",
    )
    .bind(pod_id)
    .bind(now.saturating_add(lease_us))
    .bind(now)
    .bind(id.to_string())
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(true)
}

async fn record_channel_run_origin(
    connection: &mut SqliteConnection,
    run: Id,
    origin: Id,
) -> Result<(), StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query(
        "INSERT OR IGNORE INTO channel_run_origins (run_id, connection_id, created_at) \
         VALUES (?, ?, ?)",
    )
    .bind(run.to_string())
    .bind(origin.to_string())
    .bind(Timestamp::now().as_microseconds())
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

async fn delete_channel_run_origins(
    connection: &mut SqliteConnection,
    origin: Id,
) -> Result<u64, StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    let result = sqlx::query("DELETE FROM channel_run_origins WHERE connection_id = ?")
        .bind(origin.to_string())
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(result.rows_affected())
}

async fn disable_channel_connections_for_user(
    connection: &mut SqliteConnection,
    user: Id,
) -> Result<Vec<Id>, StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    let rows = sqlx::query(
        "UPDATE channel_connections SET status = 'disabled', updated_at = ? \
         WHERE user_id = ? AND status <> 'disabled' RETURNING id",
    )
    .bind(Timestamp::now().as_microseconds())
    .bind(user.to_string())
    .fetch_all(&mut *transaction)
    .await?;
    transaction.commit().await?;
    rows.into_iter()
        .map(|row| required_id(row.try_get("id")?))
        .collect()
}

async fn import_legacy_state(
    connection: &mut SqliteConnection,
    secrets: Vec<StoredSecret>,
    subscriptions: Vec<StoredPushSubscription>,
) -> Result<(), StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    for secret in secrets {
        sqlx::query(
            "INSERT OR IGNORE INTO space_secrets (name, ciphertext, updated_at) \
             VALUES (?, ?, ?)",
        )
        .bind(secret.name)
        .bind(secret.ciphertext)
        .bind(secret.updated_at)
        .execute(&mut *transaction)
        .await?;
    }
    for subscription in subscriptions {
        sqlx::query(
            "INSERT OR IGNORE INTO push_subscriptions \
             (endpoint, account_id, session_id, p256dh, auth, created_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(subscription.endpoint)
        .bind(subscription.account_id)
        .bind(subscription.session_id)
        .bind(subscription.p256dh)
        .bind(subscription.auth)
        .bind(subscription.created_at)
        .execute(&mut *transaction)
        .await?;
    }
    sqlx::query(
        "INSERT INTO meta (key, value) VALUES ('legacy_import_done', ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(neha::time::Timestamp::now().as_microseconds().to_string())
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;

    Ok(())
}

async fn invalidate_restored_credentials(
    connection: &mut SqliteConnection,
) -> Result<(), StoreError> {
    const TABLES: [&str; 8] = [
        "sessions",
        "computer_tokens",
        "computer_codes",
        "computer_tickets",
        "device_logins",
        "invitations",
        "invitation_notices",
        "tokens",
    ];

    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    let rows = sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table'")
        .fetch_all(&mut *transaction)
        .await?;
    let existing: std::collections::BTreeSet<String> = rows
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect();
    for table in TABLES {
        if existing.contains(table) {
            sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {table}")))
                .execute(&mut *transaction)
                .await?;
        }
    }
    sqlx::query("DELETE FROM space_secrets WHERE substr(name, 1, 7) = 'worker:'")
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(&mut *connection)
        .await?;

    Ok(())
}

async fn set_min_reader_version(
    connection: &mut SqliteConnection,
    version: i64,
) -> Result<(), StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query(
        "INSERT INTO meta (key, value) VALUES ('min_reader_version', ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(version.to_string())
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;

    Ok(())
}

async fn rebuild_projections(
    connection: &mut SqliteConnection,
) -> Result<(State, Seq), StoreError> {
    // This commit is the recovery boundary: every later failure leaves the
    // marker absent, so the next open starts again from seq0.
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    crate::projection::reset_sqlite_projections(&mut transaction).await?;
    transaction.commit().await.map_err(|error| {
        StoreError::CommitUnknown(format!("SQLite rebuild reset failed: {error}"))
    })?;

    let last_text: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'last_seq'")
        .fetch_one(&mut *connection)
        .await?;
    let last = last_text
        .parse::<i64>()
        .ok()
        .and_then(Seq::from_i64)
        .ok_or_else(|| corrupt("last_seq is not a cursor"))?;
    let mut state = State::default();
    let mut wakeup = WakeupState::from_state(&state).map_err(StoreError::Corrupt)?;
    let mut cursor = Seq::ZERO;
    let mut applied_seq = Seq::ZERO;
    while cursor < last {
        let page = read_raw_events_from(connection, cursor, PAGE_SIZE).await?;
        if page.next <= cursor {
            return Err(corrupt("projection replay made no progress"));
        }
        let RawEventPage { events: raw, next } = page;
        let events = RawEventPage { events: raw, next }.into_events_until(cursor, last)?;
        cursor = next;
        if events.is_empty() {
            continue;
        }
        let next = events.last().expect("nonempty event page").seq;
        let plan = CommitPlan::build_replay(&state, applied_seq, events, &wakeup, Timestamp::now())
            .map_err(|error| StoreError::Corrupt(format!("projection replay failed: {error}")))?;
        let mut transaction = connection
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        crate::entities::write_sqlite_entities(&mut transaction, plan.entity_mutations()).await?;
        crate::projection::write_sqlite_projections(&mut transaction, plan.projection_mutations())
            .await?;
        transaction.commit().await.map_err(|error| {
            StoreError::CommitUnknown(format!("SQLite rebuild batch failed: {error}"))
        })?;
        plan.apply(applied_seq, &mut state, &mut wakeup)
            .map_err(|error| StoreError::FatalProjection(error.to_string()))?;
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
    if applied_seq == Seq::ZERO {
        let settings = crate::entities::EntityMaterializer::initial_settings(&state)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        crate::entities::write_sqlite_entities(&mut transaction, &[settings]).await?;
    }
    crate::projection::write_sqlite_marker(&mut transaction, last).await?;
    transaction.commit().await.map_err(|error| {
        StoreError::CommitUnknown(format!("SQLite rebuild marker failed: {error}"))
    })?;
    Ok((state, last))
}

fn spawn_writer(
    connection: SqliteConnection,
) -> (mpsc::Sender<WriteRequest>, tokio::task::JoinHandle<()>) {
    let (writer, mut messages) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        let mut connection = connection;
        while let Some(message) = messages.recv().await {
            match message {
                WriteRequest::PutSecret {
                    name,
                    ciphertext,
                    reply,
                } => {
                    let _ = reply.send(write_secret(&mut connection, name, ciphertext).await);
                }
                WriteRequest::ReplaceSecret {
                    name,
                    expected,
                    ciphertext,
                    reply,
                } => {
                    let _ = reply.send(
                        write_replace_secret(&mut connection, name, expected, ciphertext).await,
                    );
                }
                WriteRequest::GetOrCreateSecret {
                    name,
                    ciphertext,
                    reply,
                } => {
                    let _ =
                        reply.send(get_or_create_secret(&mut connection, name, ciphertext).await);
                }
                WriteRequest::GetOrCreateMasterKey {
                    space_scope,
                    ciphertext,
                    reply,
                } => {
                    let _ = reply.send(
                        get_or_create_master_key(&mut connection, space_scope, ciphertext).await,
                    );
                }
                WriteRequest::DeleteSecret { name, reply } => {
                    let _ = reply.send(delete_secret(&mut connection, name).await);
                }
                #[cfg(any(test, feature = "test-support"))]
                WriteRequest::DeleteSecrets { prefix, reply } => {
                    let _ = reply.send(delete_secrets(&mut connection, prefix).await);
                }
                WriteRequest::SavePushSubscriptions {
                    subscriptions,
                    refuse_before_commit,
                    reply,
                } => {
                    let _ = reply.send(
                        save_push_subscriptions(
                            &mut connection,
                            subscriptions,
                            refuse_before_commit,
                        )
                        .await,
                    );
                }
                WriteRequest::SaveChannelConnection { row, reply } => {
                    let _ = reply.send(save_channel_connection(&mut connection, *row).await);
                }
                WriteRequest::SaveChannelConnectionWithSecret {
                    row,
                    secret_name,
                    sealed,
                    reply,
                } => {
                    let _ = reply.send(
                        save_channel_connection_with_secret(
                            &mut connection,
                            *row,
                            secret_name,
                            sealed,
                        )
                        .await,
                    );
                }
                WriteRequest::DeleteChannelConnectionWithSecret {
                    id,
                    secret_name,
                    reply,
                } => {
                    let _ = reply.send(
                        delete_channel_connection_with_secret(&mut connection, id, secret_name)
                            .await,
                    );
                }
                WriteRequest::DisableChannelConnectionWithSecret {
                    id,
                    secret_name,
                    reply,
                } => {
                    let _ = reply.send(
                        disable_channel_connection_with_secret(&mut connection, id, secret_name)
                            .await,
                    );
                }
                WriteRequest::ChannelApprovalTag {
                    connection: id,
                    approval,
                    reply,
                } => {
                    let _ = reply.send(channel_approval_tag(&mut connection, id, approval).await);
                }
                WriteRequest::RecordChannelApprovalTag {
                    connection: id,
                    approval,
                    tag,
                    created_at,
                    reply,
                } => {
                    let _ = reply.send(
                        record_channel_approval_tag(&mut connection, id, approval, tag, created_at)
                            .await,
                    );
                }
                WriteRequest::ChannelApprovalForTag {
                    connection: id,
                    tag,
                    reply,
                } => {
                    let _ = reply.send(channel_approval_for_tag(&mut connection, id, tag).await);
                }
                WriteRequest::BeginChannelInbound {
                    connection: id,
                    message_id,
                    created_at,
                    reply,
                } => {
                    let _ = reply.send(
                        begin_channel_inbound(&mut connection, id, message_id, created_at).await,
                    );
                }
                WriteRequest::DeleteChannelConnection { id, reply } => {
                    let _ = reply.send(delete_channel_connection(&mut connection, id).await);
                }
                WriteRequest::ClaimChannelConnection {
                    id,
                    pod_id,
                    lease_us,
                    reply,
                } => {
                    let _ = reply.send(
                        claim_channel_connection(&mut connection, id, pod_id, lease_us).await,
                    );
                }
                WriteRequest::ChannelInboundSeen {
                    connection: id,
                    message_id,
                    reply,
                } => {
                    let _ = reply.send(channel_inbound_seen(&mut connection, id, message_id).await);
                }
                WriteRequest::MarkChannelInbound {
                    connection: id,
                    message_id,
                    action,
                    created_at,
                    reply,
                } => {
                    let _ = reply.send(
                        mark_channel_inbound(&mut connection, id, message_id, action, created_at)
                            .await,
                    );
                }
                WriteRequest::UnmarkChannelInbound {
                    connection: id,
                    message_id,
                    reply,
                } => {
                    let _ =
                        reply.send(unmark_channel_inbound(&mut connection, id, message_id).await);
                }
                WriteRequest::DeleteChannelInbound {
                    connection: id,
                    reply,
                } => {
                    let _ = reply.send(delete_channel_inbound(&mut connection, id).await);
                }
                WriteRequest::UpdateChannelCursor {
                    id,
                    generation,
                    pod_id,
                    cursor,
                    reply,
                } => {
                    let _ = reply.send(
                        update_channel_cursor(&mut connection, id, generation, pod_id, cursor)
                            .await,
                    );
                }
                WriteRequest::ResumeChannelInbound {
                    id,
                    generation,
                    now,
                    reply,
                } => {
                    let _ = reply
                        .send(resume_channel_inbound(&mut connection, id, generation, now).await);
                }
                WriteRequest::UpdateChannelStatus {
                    id,
                    generation,
                    status,
                    last_error,
                    paused_until,
                    reply,
                } => {
                    let _ = reply.send(
                        update_channel_status(
                            &mut connection,
                            id,
                            generation,
                            status,
                            last_error,
                            paused_until,
                        )
                        .await,
                    );
                }
                WriteRequest::UpdateChannelTarget { id, target, reply } => {
                    let _ = reply.send(update_channel_target(&mut connection, id, target).await);
                }
                WriteRequest::UpdateChannelSyncMode { id, mode, reply } => {
                    let _ = reply.send(update_channel_sync_mode(&mut connection, id, mode).await);
                }
                WriteRequest::RecordChannelInbound {
                    id,
                    context_token,
                    last_inbound_at,
                    updated_at,
                    reply,
                } => {
                    let _ = reply.send(
                        record_channel_inbound(
                            &mut connection,
                            id,
                            context_token,
                            last_inbound_at,
                            updated_at,
                        )
                        .await,
                    );
                }
                WriteRequest::RecordChannelRunOrigin {
                    run,
                    connection: origin,
                    reply,
                } => {
                    let _ =
                        reply.send(record_channel_run_origin(&mut connection, run, origin).await);
                }
                WriteRequest::DeleteChannelRunOrigins {
                    connection: origin,
                    reply,
                } => {
                    let _ = reply.send(delete_channel_run_origins(&mut connection, origin).await);
                }
                WriteRequest::DisableChannelConnectionsForUser { user, reply } => {
                    let _ = reply
                        .send(disable_channel_connections_for_user(&mut connection, user).await);
                }
                WriteRequest::ImportLegacyState {
                    secrets,
                    subscriptions,
                    reply,
                } => {
                    let _ = reply
                        .send(import_legacy_state(&mut connection, secrets, subscriptions).await);
                }
                WriteRequest::InvalidateRestoredCredentials { reply } => {
                    let _ = reply.send(invalidate_restored_credentials(&mut connection).await);
                }
                WriteRequest::SetMinReaderVersion { version, reply } => {
                    let _ = reply.send(set_min_reader_version(&mut connection, version).await);
                }
                WriteRequest::Append {
                    request,
                    planner,
                    refuse_before_commit,
                    enforce_marker,
                    reply,
                } => {
                    let _ = reply.send(
                        append(
                            &mut connection,
                            *request,
                            planner,
                            refuse_before_commit,
                            enforce_marker,
                        )
                        .await,
                    );
                }
                WriteRequest::RebuildProjections { reply } => {
                    let _ = reply.send(rebuild_projections(&mut connection).await);
                }
                WriteRequest::RecordCommand {
                    command,
                    fingerprint,
                    result,
                    reply,
                } => {
                    let _ = reply
                        .send(record_command(&mut connection, command, fingerprint, result).await);
                }
                WriteRequest::ClaimCommand {
                    command,
                    fingerprint,
                    reply,
                } => {
                    let _ = reply.send(claim_command(&mut connection, command, fingerprint).await);
                }
                WriteRequest::SettleCommand {
                    command,
                    result,
                    reply,
                } => {
                    let _ = reply.send(settle_command(&mut connection, command, result).await);
                }
                WriteRequest::RecordUsage { row, reply } => {
                    let _ = reply.send(sqlite_record_usage(&mut connection, *row).await);
                }
                #[cfg(any(test, feature = "test-support"))]
                WriteRequest::SetQuotaPolicy { policy, reply } => {
                    let _ = reply.send(sqlite_set_quota_policy(&mut connection, policy).await);
                }
                WriteRequest::SetQuotaPolicyWithCommand {
                    write,
                    command,
                    fingerprint,
                    result,
                    refuse_before_commit,
                    reply,
                } => {
                    let _ = reply.send(
                        sqlite_set_quota_policy_with_command(
                            &mut connection,
                            write,
                            command,
                            fingerprint,
                            result,
                            refuse_before_commit,
                        )
                        .await,
                    );
                }
                #[cfg(any(test, feature = "test-support"))]
                WriteRequest::SetMemberQuota { quota, reply } => {
                    let _ = reply.send(sqlite_set_member_quota(&mut connection, quota).await);
                }
                #[cfg(any(test, feature = "test-support"))]
                WriteRequest::DeleteMemberQuota { user, reply } => {
                    let _ = reply.send(sqlite_delete_member_quota(&mut connection, user).await);
                }
                WriteRequest::SetMemberQuotaWithCommand {
                    write,
                    command,
                    fingerprint,
                    result,
                    refuse_before_commit,
                    reply,
                } => {
                    let _ = reply.send(
                        sqlite_set_member_quota_with_command(
                            &mut connection,
                            write,
                            command,
                            fingerprint,
                            result,
                            refuse_before_commit,
                        )
                        .await,
                    );
                }
                WriteRequest::MarkDeploymentUsageSynced { id, reply } => {
                    let _ = reply.send(sqlite_mark_deployment_synced(&mut connection, id).await);
                }
                WriteRequest::RecordComputeUsage { row, reply } => {
                    let _ = reply.send(sqlite_record_compute_usage(&mut connection, *row).await);
                }
                WriteRequest::MarkComputeUsageSynced { id, reply } => {
                    let _ = reply.send(sqlite_mark_compute_synced(&mut connection, id).await);
                }
                WriteRequest::Shutdown { reply } => {
                    let _ = reply.send(());
                    break;
                }
            }
        }
    });

    (writer, task)
}

async fn record_command(
    connection: &mut SqliteConnection,
    command: Id,
    fingerprint: String,
    result: serde_json::Value,
) -> Result<(), StoreError> {
    // Take the write reservation before the first read: another writer (a
    // join's account write, a pairing) may commit between a read and the
    // insert, and SQLite refuses to upgrade a snapshot it has read from.
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    let existing = sqlx::query("SELECT fingerprint, result FROM commands WHERE command_id = ?")
        .bind(command.to_string())
        .fetch_optional(&mut *transaction)
        .await?;
    if let Some(row) = existing {
        let stored: String = row.try_get("fingerprint")?;
        if stored != fingerprint {
            return Err(StoreError::IdempotencyConflict(command));
        }
        transaction.commit().await?;
        return Ok(());
    }
    let stored = serde_json::to_string(&result).map_err(|_| corrupt("command result"))?;
    sqlx::query(
        "INSERT INTO commands (command_id, fingerprint, first_seq, last_seq, result) \
         VALUES (?, ?, 0, 0, ?)",
    )
    .bind(command.to_string())
    .bind(fingerprint)
    .bind(stored)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;

    Ok(())
}

async fn read_command(
    connection: &mut SqliteConnection,
    command: Id,
) -> Result<Option<CommandRecord>, StoreError> {
    let row =
        sqlx::query("SELECT fingerprint, last_seq, result FROM commands WHERE command_id = ?")
            .bind(command.to_string())
            .fetch_optional(&mut *connection)
            .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let fingerprint: String = row.try_get("fingerprint")?;
    let last: i64 = row.try_get("last_seq")?;
    let last_seq = Seq::from_i64(last).ok_or_else(|| corrupt("command cursor"))?;
    let stored: Option<String> = row.try_get("result")?;
    let result = stored
        .map(|text| serde_json::from_str(&text).map_err(|_| corrupt("command result is not JSON")))
        .transpose()?;

    Ok(Some(CommandRecord {
        fingerprint,
        last_seq,
        result,
    }))
}

async fn claim_command(
    connection: &mut SqliteConnection,
    command: Id,
    fingerprint: String,
) -> Result<Option<CommandRecord>, StoreError> {
    // Take the write reservation before the first read: another writer (a
    // join's account write, a pairing) may commit between a read and the
    // insert, and SQLite refuses to upgrade a snapshot it has read from.
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    if let Some(record) = read_command(&mut transaction, command).await? {
        if record.fingerprint != fingerprint {
            return Err(StoreError::IdempotencyConflict(command));
        }
        transaction.commit().await?;
        return Ok(Some(record));
    }
    sqlx::query(
        "INSERT INTO commands (command_id, fingerprint, first_seq, last_seq, result) \
         VALUES (?, ?, 0, 0, NULL)",
    )
    .bind(command.to_string())
    .bind(fingerprint)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;

    Ok(None)
}

async fn settle_command(
    connection: &mut SqliteConnection,
    command: Id,
    result: serde_json::Value,
) -> Result<(), StoreError> {
    let stored = serde_json::to_string(&result).map_err(|_| corrupt("command result"))?;
    // Take the write reservation before the first read: another writer (a
    // join's account write, a pairing) may commit between a read and the
    // insert, and SQLite refuses to upgrade a snapshot it has read from.
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    let updated =
        sqlx::query("UPDATE commands SET result = ? WHERE command_id = ? AND result IS NULL")
            .bind(stored)
            .bind(command.to_string())
            .execute(&mut *transaction)
            .await?;
    if updated.rows_affected() == 0 {
        let exists = sqlx::query("SELECT 1 FROM commands WHERE command_id = ?")
            .bind(command.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
        if exists.is_none() {
            return Err(StoreError::UnclaimedCommand(command));
        }
        // Already settled: a repeated settle is harmless.
    }
    transaction.commit().await?;

    Ok(())
}

async fn append(
    connection: &mut SqliteConnection,
    request: AppendRequest,
    planner: Option<AppendPlanner>,
    refuse_before_commit: bool,
    enforce_marker: bool,
) -> Result<PlannedAppend, StoreError> {
    super::append_rules::validate(&request)?;

    // Take the write reservation before the first read: another writer (a
    // join's account write, a pairing) may commit between a read and the
    // insert, and SQLite refuses to upgrade a snapshot it has read from.
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    let existing = sqlx::query(
        "SELECT fingerprint, first_seq, last_seq, result FROM commands WHERE command_id = ?",
    )
    .bind(request.command.to_string())
    .fetch_optional(&mut *transaction)
    .await?;

    if let Some(row) = existing {
        let fingerprint: String = row.try_get("fingerprint")?;
        let first: i64 = row.try_get("first_seq")?;
        let last: i64 = row.try_get("last_seq")?;
        let stored: Option<String> = row.try_get("result")?;
        let result = super::append_rules::replay_result(&request, &fingerprint, stored.as_deref())?;
        let events = load_range(&mut transaction, first, last).await?;
        transaction.commit().await?;

        return Ok(PlannedAppend {
            result: AppendResult {
                events,
                existing: true,
                result,
            },
            plan: None,
        });
    }

    let last_text: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'last_seq'")
        .fetch_one(&mut *transaction)
        .await?;
    let last: i64 = last_text
        .parse()
        .map_err(|_| corrupt("last_seq is not a number"))?;
    let expected_seq = Seq::from_i64(last).ok_or_else(|| corrupt("last_seq is not a cursor"))?;
    if planner.is_some() && enforce_marker {
        let markers: Vec<(String, String)> = sqlx::query_as(
            "SELECT key, value FROM meta \
             WHERE key IN ('projection_seq', 'hot_state_manifest_version')",
        )
        .fetch_all(&mut *transaction)
        .await?;
        let mut projection_seq = None;
        let mut manifest = None;
        for (key, value) in markers {
            match key.as_str() {
                "projection_seq" => projection_seq = Some(value),
                "hot_state_manifest_version" => manifest = Some(value),
                _ => unreachable!("marker query returned an unknown key"),
            }
        }
        crate::projection::validate_append_marker(
            projection_seq.as_deref(),
            manifest.as_deref(),
            expected_seq,
        )
        .map_err(|_| StoreError::Closed)?;
    }
    let at = request.at.unwrap_or_else(Timestamp::now);
    let finished_runs = super::append_rules::finished_runs(&request.events);
    let events = super::append_rules::event_batch(&request, last, at)?;
    let last = super::append_rules::last_seq(&events).as_i64();
    let drafts = request.events;
    let plan = if let Some(planner) = planner {
        Some(planner(expected_seq, &events, at)?)
    } else {
        None
    };
    for (draft, event) in drafts.into_iter().zip(&events) {
        insert_event(
            &mut transaction,
            event.seq,
            &draft,
            event.at,
            request.command,
        )
        .await?;
    }

    sqlx::query("UPDATE meta SET value = ? WHERE key = 'last_seq'")
        .bind(last.to_string())
        .execute(&mut *transaction)
        .await?;
    let stored_result = super::append_rules::stored_result(request.result.as_ref())?;
    sqlx::query(
        "INSERT INTO commands (command_id, fingerprint, first_seq, last_seq, result) \
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(request.command.to_string())
    .bind(request.fingerprint)
    .bind(events.first().map(|event| event.seq.as_i64()))
    .bind(events.last().map(|event| event.seq.as_i64()))
    .bind(stored_result)
    .execute(&mut *transaction)
    .await?;
    for confirmation in request.confirmations {
        let stored = super::append_rules::confirmation_result(&confirmation.result)?;
        let updated = sqlx::query("UPDATE commands SET result = ? WHERE command_id = ?")
            .bind(stored)
            .bind(confirmation.command.to_string())
            .execute(&mut *transaction)
            .await?;
        if updated.rows_affected() != 1 {
            return Err(corrupt("the command to confirm is not recorded"));
        }
    }
    for run in finished_runs {
        sqlx::query("DELETE FROM run_continuations WHERE run = ?")
            .bind(run)
            .execute(&mut *transaction)
            .await?;
    }
    if let Some(continuation) = request.continuation {
        let run = continuation.run.to_string();
        let step = i64::from(continuation.step);
        match continuation.continuation {
            Some(state) => {
                let stored =
                    serde_json::to_string(&state.state).map_err(|_| corrupt("continuation"))?;
                sqlx::query(
                    "INSERT INTO run_continuations (run, step, protocol, provider, model, state) \
                     VALUES (?, ?, ?, ?, ?, ?) \
                     ON CONFLICT(run, step) DO UPDATE SET protocol = excluded.protocol, \
                     provider = excluded.provider, model = excluded.model, state = excluded.state",
                )
                .bind(run)
                .bind(step)
                .bind(state.protocol)
                .bind(state.provider)
                .bind(state.model)
                .bind(stored)
                .execute(&mut *transaction)
                .await?;
            }
            None => {
                sqlx::query("DELETE FROM run_continuations WHERE run = ? AND step = ?")
                    .bind(run)
                    .bind(step)
                    .execute(&mut *transaction)
                    .await?;
            }
        }
    }
    if let Some(reasoning) = request.reasoning {
        let run = reasoning.run.to_string();
        let step = i64::from(reasoning.step);
        match reasoning.row {
            Some(row) => {
                let (text_bytes, omitted_bytes) = row.database_counts()?;
                sqlx::query(
                    "INSERT INTO run_reasoning \
                     (run, step, text, preview, text_bytes, omitted_bytes, redacted) \
                     VALUES (?, ?, ?, ?, ?, ?, ?) \
                     ON CONFLICT(run, step) DO UPDATE SET text = excluded.text, \
                     preview = excluded.preview, text_bytes = excluded.text_bytes, \
                     omitted_bytes = excluded.omitted_bytes, redacted = excluded.redacted",
                )
                .bind(run)
                .bind(step)
                .bind(row.text)
                .bind(row.preview)
                .bind(text_bytes)
                .bind(omitted_bytes)
                .bind(i64::from(row.redacted))
                .execute(&mut *transaction)
                .await?;
            }
            None => {
                sqlx::query("DELETE FROM run_reasoning WHERE run = ? AND step = ?")
                    .bind(run)
                    .bind(step)
                    .execute(&mut *transaction)
                    .await?;
            }
        }
    }
    if let Some(metadata) = request.run_metadata {
        sqlx::query(
            "INSERT INTO run_metadata (run, model_name, thinking_level) VALUES (?, ?, ?) \
             ON CONFLICT(run) DO UPDATE SET model_name = excluded.model_name, \
             thinking_level = excluded.thinking_level",
        )
        .bind(metadata.run.to_string())
        .bind(metadata.model_name)
        .bind(thinking_level_to_text(metadata.thinking_level)?)
        .execute(&mut *transaction)
        .await?;
    }
    for write in request.vault_writes {
        match write {
            VaultValueWrite::Upsert {
                entry,
                owner,
                sealed,
                ciphertext,
            } => {
                sqlx::query(
                    "INSERT INTO vault_values (entry, owner, sealed, ciphertext) \
                     VALUES (?, ?, ?, ?) \
                     ON CONFLICT(entry) DO UPDATE SET owner = excluded.owner, \
                     sealed = excluded.sealed, ciphertext = excluded.ciphertext",
                )
                .bind(entry.to_string())
                .bind(owner.to_string())
                .bind(sealed.to_string())
                .bind(ciphertext)
                .execute(&mut *transaction)
                .await?;
            }
            VaultValueWrite::Delete { entry } => {
                sqlx::query("DELETE FROM vault_values WHERE entry = ?")
                    .bind(entry.to_string())
                    .execute(&mut *transaction)
                    .await?;
            }
        }
    }
    let secret_updated_at = at.as_microseconds();
    for write in request.secret_writes {
        match write {
            SecretWrite::Upsert { name, ciphertext } => {
                sqlx::query(
                    "INSERT INTO space_secrets (name, ciphertext, updated_at) VALUES (?, ?, ?) \
                     ON CONFLICT(name) DO UPDATE SET ciphertext = excluded.ciphertext, \
                     updated_at = excluded.updated_at",
                )
                .bind(name)
                .bind(ciphertext)
                .bind(secret_updated_at)
                .execute(&mut *transaction)
                .await?;
            }
            SecretWrite::Delete { name } => {
                sqlx::query("DELETE FROM space_secrets WHERE name = ?")
                    .bind(name)
                    .execute(&mut *transaction)
                    .await?;
            }
            SecretWrite::DeletePrefix { prefix } => {
                let prefix_chars = i64::try_from(prefix.chars().count())
                    .map_err(|_| corrupt("secret prefix exceeds database range"))?;
                sqlx::query("DELETE FROM space_secrets WHERE substr(name, 1, ?) = ?")
                    .bind(prefix_chars)
                    .bind(prefix)
                    .execute(&mut *transaction)
                    .await?;
            }
        }
    }
    if let Some(write) = request.quota_policy_write {
        apply_sqlite_quota_policy_write(&mut transaction, write).await?;
    }
    if let Some(plan) = &plan {
        crate::entities::write_sqlite_entities(&mut transaction, plan.entity_mutations()).await?;
        crate::projection::write_sqlite_projections(&mut transaction, plan.projection_mutations())
            .await?;
        crate::projection::write_sqlite_marker(
            &mut transaction,
            events.last().expect("nonempty append").seq,
        )
        .await?;
    } else {
        // Raw record appends remain available to fixtures, but they cannot
        // leave a trustworthy marker over events the projection writer did
        // not see. The next planned append refuses until startup rebuilds.
        crate::projection::invalidate_sqlite_marker(&mut transaction).await?;
    }
    if refuse_before_commit {
        return Err(StoreError::Corrupt(
            "a test refused this append before commit".to_owned(),
        ));
    }
    if plan.is_some() {
        transaction
            .commit()
            .await
            .map_err(|error| StoreError::CommitUnknown(format!("SQLite COMMIT failed: {error}")))?;
    } else {
        transaction.commit().await?;
    }

    crate::metrics::observe_recorded_events(&events);
    Ok(PlannedAppend {
        result: AppendResult {
            events,
            existing: false,
            result: request.result,
        },
        plan,
    })
}

async fn insert_event(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    seq: Seq,
    draft: &EventDraft,
    at: Timestamp,
    command: Id,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(seq.as_i64())
    .bind(draft.kind.as_str())
    .bind(draft.kind.class().as_str())
    .bind(i64::from(draft.version))
    .bind(at.as_microseconds())
    .bind(serde_json::to_string(&draft.author).map_err(|_| corrupt("author"))?)
    .bind(draft.acting.map(|id| id.to_string()))
    .bind(command.to_string())
    .bind(serde_json::to_string(&draft.data).map_err(|_| corrupt("event data"))?)
    .execute(&mut **transaction)
    .await?;

    Ok(())
}

async fn load_range(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    first: i64,
    last: i64,
) -> Result<Vec<Event>, StoreError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{EVENTS} WHERE seq BETWEEN ? AND ? ORDER BY seq"
    )))
    .bind(first)
    .bind(last)
    .fetch_all(&mut **transaction)
    .await?;
    let mut events = Vec::with_capacity(rows.len());
    for row in &rows {
        if let Some(event) = decode_event(row)? {
            events.push(event);
        }
    }

    Ok(events)
}

async fn read_standing_prompt_source(
    pool: &SqlitePool,
    work: Id,
) -> Result<Option<(String, Id)>, StoreError> {
    let mut connection = pool.acquire().await?;
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT data, acting FROM events WHERE kind IN (?, ?) \
         AND json_extract(data, '$.work') = ? \
         AND json_extract(data, '$.prompt') IS NOT NULL \
         ORDER BY seq DESC LIMIT 1",
    )
    .bind(neha::record::EventKind::StandingWorkAdded.as_str())
    .bind(neha::record::EventKind::StandingWorkUpdated.as_str())
    .bind(work.to_string())
    .fetch_optional(&mut *connection)
    .await?;
    let Some((data, acting)) = row else {
        return Ok(None);
    };
    let prompt = serde_json::from_str::<serde_json::Value>(&data)
        .ok()
        .and_then(|data| {
            data.get("prompt")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .ok_or_else(|| StoreError::Corrupt("a Standing Work event has no prompt".to_owned()))?;
    let author = acting
        .ok_or_else(|| StoreError::Corrupt("a Standing Work prompt has no author".to_owned()))?
        .parse::<Id>()
        .map_err(|_| {
            StoreError::Corrupt("a Standing Work prompt author is not an id".to_owned())
        })?;
    Ok(Some((prompt, author)))
}

async fn read_events(
    pool: &SqlitePool,
    cursor: Seq,
    limit: usize,
) -> Result<EventPage, StoreError> {
    let mut connection = pool.acquire().await?;
    read_events_from(&mut connection, cursor, limit).await
}

async fn read_routing(pool: &SqlitePool, ids: &RoutingIds) -> Result<Routing, StoreError> {
    let mut transaction = pool.begin().await?;
    let mut routing = Routing::default();

    for chunk in ids.runs.chunks(ROUTING_CHUNK) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT run_id, chat_id, acting_id, message_id, subagent_title, thread_id \
             FROM proj_runs WHERE run_id IN ({placeholders})"
        )));
        for run in chunk {
            query = query.bind(run.to_string());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let run = required_id(row.try_get("run_id")?)?;
            let thread_id = row.try_get::<Option<String>, _>("thread_id")?;
            routing.runs.insert(
                run,
                RunRouting {
                    chat: required_id(row.try_get("chat_id")?)?,
                    acting: required_id(row.try_get("acting_id")?)?,
                    message: required_id(row.try_get("message_id")?)?,
                    subagent_title: row.try_get("subagent_title")?,
                    thread_id: thread_id
                        .map(|text| text.parse().map_err(|_| corrupt("thread_id is not a UUID")))
                        .transpose()?,
                },
            );
        }
    }

    for chunk in ids.approvals.chunks(ROUTING_CHUNK) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT approval_id, chat_id, run_id FROM proj_approvals \
             WHERE approval_id IN ({placeholders})"
        )));
        for approval in chunk {
            query = query.bind(approval.to_string());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let approval = required_id(row.try_get("approval_id")?)?;
            routing.approvals.insert(
                approval,
                ApprovalRouting {
                    chat: required_id(row.try_get("chat_id")?)?,
                    run: required_id(row.try_get("run_id")?)?,
                },
            );
        }
    }

    for chunk in ids.tasks.chunks(ROUTING_CHUNK) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT task_id, group_id FROM proj_tasks WHERE task_id IN ({placeholders})"
        )));
        for task in chunk {
            query = query.bind(task.to_string());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let task = required_id(row.try_get("task_id")?)?;
            routing.tasks.insert(
                task,
                TaskRouting {
                    group: required_id(row.try_get("group_id")?)?,
                },
            );
        }
    }

    for chunk in ids.pages.chunks(ROUTING_CHUNK) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT page_id, owner_id, access, chat_id, read_only FROM proj_pages \
             WHERE page_id IN ({placeholders})"
        )));
        for page in chunk {
            query = query.bind(page.to_string());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let page = required_id(row.try_get("page_id")?)?;
            let access: String = row.try_get("access")?;
            let access = serde_json::from_str::<PageAccess>(&access)
                .map_err(|_| corrupt("page access is not valid JSON"))?;
            let read_only = match row.try_get::<i64, _>("read_only")? {
                0 => false,
                1 => true,
                _ => return Err(corrupt("page read_only is not boolean")),
            };
            routing.pages.insert(
                page,
                PageRouting {
                    owner: required_id(row.try_get("owner_id")?)?,
                    access,
                    chat: required_id(row.try_get("chat_id")?)?,
                    read_only,
                },
            );
        }
    }

    transaction.commit().await?;
    Ok(routing)
}

async fn read_history_snapshot(
    transaction: &mut SqliteConnection,
    request: HistoryRequest,
    after_messages: &mut (dyn FnMut() -> BoxFuture<'static, ()> + Send),
) -> Result<HistorySnapshot, StoreError> {
    let HistoryRequest {
        run,
        chat,
        thread,
        group,
        bot,
        acting,
        after,
        cutoff,
        run_seq,
        subagent,
        message_ids,
        run_ids,
        include_subagent_catalog,
    } = request;
    let current = sqlx::query_as::<sqlx::Sqlite, RunRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {RUN_COLUMNS} FROM proj_runs WHERE run_id = ?"
    )))
    .bind(run.to_string())
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or_else(|| corrupt("history snapshot is missing its Run"))?
    .into_view()?;
    let expected_thread = thread.filter(|_| group);
    let thread_key = expected_thread.map(|id| id.to_string()).unwrap_or_default();
    let compactions = sqlx::query_as::<sqlx::Sqlite, CompactionRow>(sqlx::AssertSqlSafe(
        "SELECT chat_id, thread_id, thread_key, bot_id, up_to_seq, summary, seq \
         FROM proj_compactions \
         WHERE chat_id = ? AND thread_key = ? AND bot_id = ? AND up_to_seq < ?",
    ))
    .bind(chat.to_string())
    .bind(&thread_key)
    .bind(bot.to_string())
    .bind(cutoff.as_i64())
    .fetch_all(&mut *transaction)
    .await?
    .into_iter()
    .map(|row| row.into_view())
    .collect::<Result<Vec<_>, _>>()?;

    let compaction_up_to = compactions
        .first()
        .map(|view| view.up_to_seq)
        .filter(|up_to| *up_to > after);
    let (lower_op, lower_seq) = match compaction_up_to {
        // Keep the single boundary row at `up_to_seq` so `summary_up_to_at`
        // finds its date while skipping all earlier compacted Messages.
        Some(up_to) => (">=", up_to),
        None => (">", after),
    };
    let thread_predicate = if expected_thread.is_some() {
        "thread_id = ?"
    } else {
        "thread_id IS NULL"
    };
    let range_sql = format!(
        "SELECT {MESSAGE_COLUMNS} FROM proj_messages \
         WHERE chat_id = ? AND {thread_predicate} AND seq {lower_op} ? AND seq <= ? \
         ORDER BY seq ASC"
    );
    let mut range_query =
        sqlx::query_as::<sqlx::Sqlite, MessageRow>(sqlx::AssertSqlSafe(range_sql.as_str()))
            .bind(chat.to_string());
    if let Some(thread) = expected_thread {
        range_query = range_query.bind(thread.to_string());
    }
    let mut messages = range_query
        .bind(lower_seq.as_i64())
        .bind(cutoff.as_i64())
        .fetch_all(&mut *transaction)
        .await?
        .into_iter()
        .map(|row| row.into_view())
        .collect::<Result<Vec<_>, _>>()?;
    let mut seen_messages: std::collections::HashSet<Id> =
        messages.iter().map(|message| message.id).collect();
    let mut extra_ids: Vec<Id> = message_ids
        .iter()
        .copied()
        .filter(|id| !seen_messages.contains(id))
        .collect();
    if !seen_messages.contains(&current.message) {
        extra_ids.push(current.message);
    }
    let steer_set: std::collections::HashSet<Id> = message_ids.iter().copied().collect();
    for chunk in sorted_unique_ids(extra_ids).chunks(ROUTING_CHUNK) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query_as::<sqlx::Sqlite, MessageRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {MESSAGE_COLUMNS} FROM proj_messages WHERE message_id IN ({placeholders})"
        )));
        for id in chunk {
            query = query.bind(id.to_string());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let message = row.into_view()?;
            if message.chat != chat {
                continue;
            }
            if message.id != current.message && message.thread_id != expected_thread {
                continue;
            }
            if seen_messages.insert(message.id) {
                messages.push(message);
            }
        }
    }
    messages.sort_by_key(|message| message.seq);
    after_messages().await;
    #[cfg(any(test, feature = "test-support"))]
    crate::store::read::run_history_snapshot_hook(run).await;

    let file_ids = sorted_unique_ids(
        messages
            .iter()
            .filter(|message| {
                compaction_up_to.is_none_or(|up_to| message.seq != up_to)
                    || steer_set.contains(&message.id)
                    || message.id == current.message
            })
            .filter_map(|message| message.file)
            .collect(),
    );
    let mut files = HashMap::new();
    for chunk in file_ids.chunks(ROUTING_CHUNK - 1) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query_as::<sqlx::Sqlite, FileRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {FILE_COLUMNS} FROM proj_file_scopes \
             WHERE chat_id = ? AND file_id IN ({placeholders})"
        )))
        .bind(chat.to_string());
        for file in chunk {
            query = query.bind(file.to_string());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let file = row.into_view()?;
            files.insert((file.id, file.chat), file);
        }
    }

    let mut runs = HashMap::from([(current.id, current)]);
    for chunk in sorted_unique_ids(run_ids).chunks(ROUTING_CHUNK) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query_as::<sqlx::Sqlite, RunRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {RUN_COLUMNS} FROM proj_runs WHERE run_id IN ({placeholders})"
        )));
        for id in chunk {
            query = query.bind(id.to_string());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let run = row.into_view()?;
            runs.insert(run.id, run);
        }
    }
    if let Some(subagent) = subagent {
        let rows = sqlx::query_as::<sqlx::Sqlite, RunRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {RUN_COLUMNS} FROM proj_runs \
             WHERE subagent = ? AND chat_id = ? AND bot_id = ? AND acting_id = ? AND seq < ? \
             ORDER BY seq ASC"
        )))
        .bind(subagent.to_string())
        .bind(chat.to_string())
        .bind(bot.to_string())
        .bind(acting.to_string())
        .bind(run_seq.as_i64())
        .fetch_all(&mut *transaction)
        .await?;
        for row in rows {
            let run = row.into_view()?;
            runs.insert(run.id, run);
        }
    }
    if include_subagent_catalog {
        let catalog_thread_predicate = if group && thread.is_some() {
            "m.thread_id = ?"
        } else {
            "m.thread_id IS NULL"
        };
        let sql = format!(
            "SELECT {RUN_COLUMNS} FROM proj_runs WHERE run_id IN (\
             SELECT r.run_id FROM proj_runs r JOIN proj_messages m ON m.message_id = r.message_id \
             WHERE r.chat_id = ? AND r.bot_id = ? AND r.acting_id = ? AND r.subagent IS NOT NULL \
             AND ({catalog_thread_predicate}))"
        );
        let mut query = sqlx::query_as::<sqlx::Sqlite, RunRow>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(chat.to_string())
            .bind(bot.to_string())
            .bind(acting.to_string());
        if group && let Some(thread) = thread {
            query = query.bind(thread.to_string());
        }
        let rows = query.fetch_all(&mut *transaction).await?;
        let mut catalog_anchors = Vec::new();
        for row in rows {
            let run = row.into_view()?;
            if !seen_messages.contains(&run.message) {
                catalog_anchors.push(run.message);
            }
            runs.insert(run.id, run);
        }
        if !catalog_anchors.is_empty() {
            for chunk in sorted_unique_ids(catalog_anchors).chunks(ROUTING_CHUNK) {
                let placeholders = std::iter::repeat_n("?", chunk.len())
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut anchor_query =
                    sqlx::query_as::<sqlx::Sqlite, MessageRow>(sqlx::AssertSqlSafe(format!(
                        "SELECT {MESSAGE_COLUMNS} FROM proj_messages \
                         WHERE message_id IN ({placeholders})"
                    )));
                for id in chunk {
                    anchor_query = anchor_query.bind(id.to_string());
                }
                for row in anchor_query.fetch_all(&mut *transaction).await? {
                    let message = row.into_view()?;
                    if message.chat == chat && seen_messages.insert(message.id) {
                        messages.push(message);
                    }
                }
            }
            messages.sort_by_key(|message| message.seq);
        }
    }

    Ok(HistorySnapshot {
        run,
        chat,
        group,
        bot,
        acting,
        cutoff,
        messages,
        files,
        compactions,
        runs,
        consumed_messages: message_ids,
    })
}

fn sqlite_run_columns(detail: bool) -> String {
    let columns = if detail {
        RUN_COLUMNS.replacen("actions_json", "'[]' AS actions_json", 1)
    } else {
        RUN_COLUMNS
            .replacen("steps_json", "'[]' AS steps_json", 1)
            .replacen("actions_json", "'[]' AS actions_json", 1)
            .replacen("plan_json", "'[]' AS plan_json", 1)
    };
    format!(
        "SELECT {columns}, \
         CASE WHEN proj_runs.status IN ({TERMINAL_RUN_STATUSES}) THEN \
          (SELECT at FROM events WHERE seq = proj_runs.usage_seq) END AS finished_at, \
         m.model_name, m.thinking_level, \
         CASE WHEN EXISTS(SELECT 1 FROM run_reasoning rr WHERE rr.run = proj_runs.run_id) \
              THEN 1 ELSE 0 END AS reasoning_present \
         FROM proj_runs LEFT JOIN run_metadata m ON m.run = proj_runs.run_id"
    )
}

fn sqlite_run_list_filter(
    query: &RunListQuery,
) -> Result<(String, Vec<String>, Option<i64>), StoreError> {
    let mut conditions = vec!["acting_id = ?".to_owned(), "subagent IS NULL".to_owned()];
    let mut bindings = vec![query.acting.to_string()];
    if !query.chats.is_empty() {
        conditions.push("chat_id IN (SELECT value FROM json_each(?))".to_owned());
        bindings.push(
            serde_json::to_string(&query.chats.iter().map(Id::to_string).collect::<Vec<_>>())
                .map_err(|_| corrupt("authorized Conversations could not be encoded"))?,
        );
    }
    if let Some(bot) = query.bot {
        conditions.push("bot_id = ?".to_owned());
        bindings.push(bot.to_string());
    }
    if let Some(chat) = query.chat {
        conditions.push("chat_id = ?".to_owned());
        bindings.push(chat.to_string());
    }
    if let Some(thread) = query.thread {
        conditions.push("thread_id = ?".to_owned());
        bindings.push(thread.to_string());
    }
    if query.before_seq.is_some() {
        conditions.push("COALESCE(started_seq, seq) < ?".to_owned());
    }
    Ok((
        conditions.join(" AND "),
        bindings,
        query.before_seq.map(|seq| seq.as_i64()),
    ))
}

fn bind_sqlite_run_list<'a>(
    query: sqlx::query::QueryAs<'a, sqlx::Sqlite, RunReadRow, sqlx::sqlite::SqliteArguments>,
    bindings: &'a [String],
) -> sqlx::query::QueryAs<'a, sqlx::Sqlite, RunReadRow, sqlx::sqlite::SqliteArguments> {
    let mut query = query;
    for binding in bindings {
        query = query.bind(binding);
    }
    query
}

async fn load_sqlite_run_actions(
    transaction: &mut SqliteConnection,
    runs: &mut [RunSnapshot],
    detail: bool,
) -> Result<(), StoreError> {
    if runs.is_empty() {
        return Ok(());
    }
    if detail {
        let run = runs[0].run.id;
        let rows = sqlx::query_as::<sqlx::Sqlite, crate::projection::ActionRow>(
            sqlx::AssertSqlSafe(format!(
                "SELECT {ACTION_COLUMNS} FROM proj_run_actions \
                 WHERE run_id = ? ORDER BY step, seq, action_id"
            )),
        )
        .bind(run.to_string())
        .fetch_all(&mut *transaction)
        .await?;
        runs[0].run.actions = rows
            .into_iter()
            .map(|row| row.into_view())
            .collect::<Result<_, _>>()?;
        return Ok(());
    }
    let ids = sorted_unique_ids(runs.iter().map(|snapshot| snapshot.run.id).collect());
    let mut actions: HashMap<Id, Vec<RunActionTool>> = HashMap::new();
    for chunk in ids.chunks(ROUTING_CHUNK) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT run_id, tool, server_id, \
             CASE WHEN tool IN ('read_file', 'write_file', 'list_files') \
                  THEN json_extract(arguments_json, '$.path') ELSE NULL END AS action_path \
             FROM proj_run_actions WHERE run_id IN ({placeholders}) \
             ORDER BY step, seq, action_id"
        )));
        for run in chunk {
            query = query.bind(run.to_string());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let run: String = row.try_get("run_id")?;
            let run = run
                .parse::<Id>()
                .map_err(|_| corrupt("projection action Run id"))?;
            actions.entry(run).or_default().push(RunActionTool {
                tool: row.try_get("tool")?,
                server: optional_id(row.try_get("server_id")?)?,
                path: row.try_get("action_path")?,
            });
        }
    }
    for snapshot in runs {
        snapshot.action_tools = actions.remove(&snapshot.run.id).unwrap_or_default();
    }
    Ok(())
}

async fn read_sqlite_runs(
    transaction: &mut SqliteConnection,
    request: RunReadRequest,
) -> Result<RunSnapshotBatch, StoreError> {
    let last: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'last_seq'")
        .fetch_one(&mut *transaction)
        .await?;
    let watermark = last
        .parse::<i64>()
        .ok()
        .and_then(Seq::from_i64)
        .ok_or_else(|| corrupt("last_seq is not a cursor"))?;
    let mut snapshots = Vec::new();
    let mut detail = false;
    match request {
        RunReadRequest::One(run) => {
            detail = true;
            let row = sqlx::query_as::<sqlx::Sqlite, RunReadRow>(sqlx::AssertSqlSafe(format!(
                "{} WHERE run_id = ?",
                sqlite_run_columns(true)
            )))
            .bind(run.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            snapshots.extend(row.map(|row| row.into_snapshot()).transpose()?);
        }
        RunReadRequest::Ids(ids) => {
            for chunk in sorted_unique_ids(ids).chunks(ROUTING_CHUNK) {
                let placeholders = std::iter::repeat_n("?", chunk.len())
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut query =
                    sqlx::query_as::<sqlx::Sqlite, RunReadRow>(sqlx::AssertSqlSafe(format!(
                        "{} WHERE run_id IN ({placeholders})",
                        sqlite_run_columns(false)
                    )));
                for run in chunk {
                    query = query.bind(run.to_string());
                }
                snapshots.extend(
                    query
                        .fetch_all(&mut *transaction)
                        .await?
                        .into_iter()
                        .map(|row| row.into_snapshot())
                        .collect::<Result<Vec<_>, _>>()?,
                );
            }
        }
        RunReadRequest::Children(children) => {
            let rows = sqlx::query_as::<sqlx::Sqlite, RunReadRow>(sqlx::AssertSqlSafe(format!(
                "{} WHERE subagent_parent = ? AND acting_id = ? AND chat_id = ? \
                 AND subagent IS NOT NULL ORDER BY started_at DESC, seq DESC, run_id DESC LIMIT ?",
                sqlite_run_columns(false)
            )))
            .bind(children.parent.to_string())
            .bind(children.acting.to_string())
            .bind(children.chat.to_string())
            .bind(
                i64::try_from(children.limit)
                    .map_err(|_| corrupt("child Run limit is too large"))?,
            )
            .fetch_all(&mut *transaction)
            .await?;
            snapshots.extend(
                rows.into_iter()
                    .map(|row| row.into_snapshot())
                    .collect::<Result<Vec<_>, _>>()?,
            );
        }
        RunReadRequest::List(query) => {
            if query.chats.is_empty() {
                return Ok(RunSnapshotBatch {
                    runs: Vec::new(),
                    watermark,
                });
            }
            let (filter, bindings, before) = sqlite_run_list_filter(&query)?;
            let terminal_sql = format!(
                "{} WHERE {filter} AND status IN ({TERMINAL_RUN_STATUSES}) \
                 ORDER BY COALESCE(started_seq, seq) DESC, run_id DESC LIMIT ?",
                sqlite_run_columns(false)
            );
            let terminal = bind_sqlite_run_list(
                sqlx::query_as::<sqlx::Sqlite, RunReadRow>(sqlx::AssertSqlSafe(
                    terminal_sql.as_str(),
                )),
                &bindings,
            );
            let terminal = match before {
                Some(before) => terminal.bind(before),
                None => terminal,
            };
            snapshots.extend(
                terminal
                    .bind(
                        i64::try_from(query.terminal_limit)
                            .map_err(|_| corrupt("Run page limit is too large"))?,
                    )
                    .fetch_all(&mut *transaction)
                    .await?
                    .into_iter()
                    .map(|row| row.into_snapshot())
                    .collect::<Result<Vec<_>, _>>()?,
            );
            let active_sql = format!(
                "{} WHERE {filter} AND status IN ({ACTIVE_RUN_STATUSES}) \
                 ORDER BY COALESCE(started_seq, seq) DESC, run_id DESC",
                sqlite_run_columns(false)
            );
            let active = bind_sqlite_run_list(
                sqlx::query_as::<sqlx::Sqlite, RunReadRow>(sqlx::AssertSqlSafe(
                    active_sql.as_str(),
                )),
                &bindings,
            );
            let active = match before {
                Some(before) => active.bind(before),
                None => active,
            };
            snapshots.extend(
                active
                    .fetch_all(&mut *transaction)
                    .await?
                    .into_iter()
                    .map(|row| row.into_snapshot())
                    .collect::<Result<Vec<_>, _>>()?,
            );
        }
    }
    load_sqlite_run_actions(transaction, &mut snapshots, detail).await?;
    Ok(RunSnapshotBatch {
        runs: snapshots,
        watermark,
    })
}

async fn read_sqlite_subagents(
    transaction: &mut SqliteConnection,
    query: SubagentQuery,
) -> Result<super::read::SubagentBatch, StoreError> {
    let limit = query.limit;
    let mut conditions = vec!["subagent IS NOT NULL".to_owned()];
    let mut bindings = Vec::new();
    if let Some(chat) = query.chat {
        conditions.push("chat_id = ?".to_owned());
        bindings.push(chat.to_string());
    }
    if let Some(bot) = query.bot {
        conditions.push("bot_id = ?".to_owned());
        bindings.push(bot.to_string());
    }
    if let Some(acting) = query.acting {
        conditions.push("acting_id = ?".to_owned());
        bindings.push(acting.to_string());
    }
    if let Some(subagent) = query.subagent {
        conditions.push("subagent = ?".to_owned());
        bindings.push(subagent.to_string());
    }
    if let Some(thread) = query.thread {
        if let Some(thread) = thread {
            conditions.push("thread_id = ?".to_owned());
            bindings.push(thread.to_string());
        } else {
            conditions.push("thread_id IS NULL".to_owned());
        }
    }
    if query.active_only {
        conditions.push(format!("status IN ({ACTIVE_RUN_STATUSES})"));
    }
    let details = if query.active_only {
        "subagent_title, NULL AS result, NULL AS error, 0 AS step_count, 0 AS plan_count, tainted"
    } else {
        "subagent_title, result, error, json_array_length(steps_json) AS step_count, \
         json_array_length(plan_json) AS plan_count, tainted"
    };
    let table = if query.thread.is_some() {
        "proj_runs INDEXED BY proj_runs_subagent_thread"
    } else {
        "proj_runs"
    };
    let order = if query.thread.is_none() || limit.is_some() {
        " ORDER BY seq DESC, run_id DESC"
    } else {
        ""
    };
    let mut sql = format!(
        "SELECT run_id, subagent, chat_id, bot_id, acting_id, origin, seq, started_at, status, \
         {details} FROM {table} WHERE {}{order}",
        conditions.join(" AND ")
    );
    if limit.is_some() {
        sql.push_str(" LIMIT ?");
    }
    let mut query =
        sqlx::query_as::<sqlx::Sqlite, SubagentReadRow>(sqlx::AssertSqlSafe(sql.as_str()));
    for binding in bindings {
        query = query.bind(binding);
    }
    if let Some(limit) = limit {
        query = query.bind(
            i64::try_from(limit).map_err(|_| corrupt("Subagent history limit is too large"))?,
        );
    }
    Ok(super::read::SubagentBatch {
        runs: query
            .fetch_all(&mut *transaction)
            .await?
            .into_iter()
            .map(|row| row.into_run())
            .collect::<Result<_, _>>()?,
    })
}

/// Reads one batch's preloaded Files from one SQLite read transaction.
///
/// The cursor, manifest, and every File row come from the same snapshot, so a
/// scope read in full is either complete at the returned watermark or fails as
/// a whole. A requested `(file, chat)` without a row is a File absent from that
/// Conversation, while a returned row always proves its own Conversation.
#[allow(dead_code)]
async fn read_preload(
    pool: &SqlitePool,
    mut request: PreloadRequest,
) -> Result<PreloadBatch, PreloadError> {
    let expected_seq = request.expected_seq;
    let mut transaction = pool.begin().await?;
    let markers: Vec<(String, String)> = sqlx::query_as(
        "SELECT key, value FROM meta \
         WHERE key IN ('projection_seq', 'hot_state_manifest_version')",
    )
    .fetch_all(&mut *transaction)
    .await?;
    let mut cursor = None;
    let mut manifest = None;
    for (key, value) in markers {
        match key.as_str() {
            "projection_seq" => cursor = Some(value),
            "hot_state_manifest_version" => manifest = Some(value),
            _ => unreachable!("marker query returned an unknown key"),
        }
    }
    let watermark = projection_snapshot(cursor.as_deref(), manifest.as_deref())?;
    if watermark != expected_seq {
        return Ok(PreloadBatch::stale(watermark, request.read_set));
    }

    let mut files: HashMap<(Id, Id), _> = HashMap::new();
    let pairs = requested_pairs(&request);
    for chunk in pairs.chunks(PRELOAD_PAIR_CHUNK) {
        let placeholders = std::iter::repeat_n("(?, ?)", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query_as::<sqlx::Sqlite, FileRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {FILE_COLUMNS} FROM proj_file_scopes \
             WHERE (chat_id, file_id) IN ({placeholders})"
        )));
        for (file, chat) in chunk {
            query = query.bind(chat.to_string()).bind(file.to_string());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let file = row.into_view()?;
            files.insert((file.id, file.chat), file);
        }
    }
    let scopes = request.file_scopes.iter().copied().collect::<Vec<_>>();
    for chunk in scopes.chunks(PRELOAD_CHUNK) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query_as::<sqlx::Sqlite, FileRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {FILE_COLUMNS} FROM proj_file_scopes WHERE chat_id IN ({placeholders}) \
             ORDER BY seq ASC, file_id ASC"
        )));
        for chat in chunk {
            query = query.bind(chat.to_string());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let file = row.into_view()?;
            files.insert((file.id, file.chat), file);
        }
    }
    // The same snapshot names the Runs each cascade scope deletes, and which
    // of them are still active, with the predicate #657's writers apply.
    let mut run_ids: BTreeMap<RunScope, BTreeSet<Id>> = BTreeMap::new();
    let mut active_run_ids: BTreeMap<RunScope, BTreeSet<Id>> = BTreeMap::new();
    for scope in &request.run_scopes {
        let mut ids = BTreeSet::new();
        let mut active = BTreeSet::new();
        let chats: &[Id] = match scope {
            RunScope::Bot { bot, chats } => {
                let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                    "SELECT run_id, (status IN ({ACTIVE_RUN_STATUSES})) AS active \
                     FROM proj_runs WHERE bot_id = ?"
                )))
                .bind(bot.to_string())
                .fetch_all(&mut *transaction)
                .await?;
                for row in rows {
                    let run = required_id(row.try_get("run_id")?)?;
                    if row.try_get::<i64, _>("active")? == 1 {
                        active.insert(run);
                    }
                    ids.insert(run);
                }
                chats
            }
            RunScope::Chats(chats) => chats,
        };
        for chunk in chats.chunks(PRELOAD_CHUNK) {
            let placeholders = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(", ");
            let mut query = sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT run_id FROM proj_runs WHERE chat_id IN ({placeholders})"
            )));
            for chat in chunk {
                query = query.bind(chat.to_string());
            }
            for row in query.fetch_all(&mut *transaction).await? {
                ids.insert(required_id(row.try_get("run_id")?)?);
            }
        }
        run_ids.entry(scope.clone()).or_default().extend(ids);
        if matches!(scope, RunScope::Bot { .. }) {
            active_run_ids
                .entry(scope.clone())
                .or_default()
                .extend(active);
        }
    }

    // Load requested terminal Runs + their Actions, then chase anchor Messages /
    // Standing Work IDs / steer Messages in the same repeatable-read snapshot.
    let mut all_sql_runs = request.sql_runs.clone();
    all_sql_runs.extend(request.chase_run_messages.iter().copied());
    all_sql_runs.extend(request.chase_run_standing.iter().copied());
    all_sql_runs.extend(request.chase_steer_messages.iter().map(|(run, _)| *run));
    let mut runs: HashMap<Id, crate::state::RunView> = HashMap::new();
    let run_id_list: Vec<Id> = all_sql_runs.into_iter().collect();
    for chunk in run_id_list.chunks(PRELOAD_CHUNK) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query_as::<sqlx::Sqlite, RunRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {RUN_COLUMNS} FROM proj_runs WHERE run_id IN ({placeholders})"
        )));
        for run in chunk {
            query = query.bind(run.to_string());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let view = row.into_view()?;
            runs.insert(view.id, view);
        }
    }
    if !runs.is_empty() {
        let found_runs: Vec<Id> = runs.keys().copied().collect();
        for chunk in found_runs.chunks(PRELOAD_CHUNK) {
            let placeholders = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(", ");
            let mut query = sqlx::query_as::<sqlx::Sqlite, crate::projection::ActionRow>(
                sqlx::AssertSqlSafe(format!(
                    "SELECT {ACTION_COLUMNS} FROM proj_run_actions \
                     WHERE run_id IN ({placeholders}) ORDER BY seq ASC, action_id ASC"
                )),
            );
            for run in chunk {
                query = query.bind(run.to_string());
            }
            for row in query.fetch_all(&mut *transaction).await? {
                let run_id = required_id(row.run_id.clone())?;
                let action = row.into_view()?;
                if let Some(run) = runs.get_mut(&run_id)
                    && !run.actions.iter().any(|existing| existing.id == action.id)
                {
                    run.actions.push(action);
                }
            }
        }
    }

    let mut message_pairs = request.sql_messages.clone();
    let mut standing_works = request.sql_standing_firings.clone();
    let mut group_threads_to_load = request.sql_group_threads.clone();
    let mut chase_group_thread_messages = request.chase_group_thread_messages.clone();
    for run_id in &request.chase_run_messages {
        if let Some(run) = runs.get(run_id) {
            message_pairs.insert((run.message, run.chat));
            request.read_set.insert_message(run.message, run.chat);
            if let Some(thread) = run.thread_id {
                group_threads_to_load.insert((run.chat, thread));
                request.read_set.insert_group_thread(run.chat, thread);
            }
            chase_group_thread_messages.insert((run.chat, run.message));
        }
    }
    for run_id in &request.chase_run_standing {
        if let Some(run) = runs.get(run_id)
            && let Some(work) = run.standing_work
        {
            standing_works.insert(work);
            request.read_set.insert_standing_firings(work);
        }
    }
    for (run_id, msg_id) in &request.chase_steer_messages {
        if let Some(run) = runs.get(run_id) {
            message_pairs.insert((*msg_id, run.chat));
            request.read_set.insert_message(*msg_id, run.chat);
        }
    }

    // Load requested Messages by (chat, message_id) and (chat, up_to_seq).
    let mut messages_by_key: HashMap<(Id, Seq), crate::state::MessageView> = HashMap::new();
    let mut found_message_pairs: std::collections::HashSet<(Id, Id)> =
        std::collections::HashSet::new();
    let msg_pair_list: Vec<(Id, Id)> = message_pairs.iter().copied().collect();
    for chunk in msg_pair_list.chunks(PRELOAD_PAIR_CHUNK) {
        let placeholders = std::iter::repeat_n("(?, ?)", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query_as::<sqlx::Sqlite, MessageRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {MESSAGE_COLUMNS} FROM proj_messages \
             WHERE (chat_id, message_id) IN ({placeholders})"
        )));
        for (msg, chat) in chunk {
            query = query.bind(chat.to_string()).bind(msg.to_string());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let view = row.into_view()?;
            found_message_pairs.insert((view.id, view.chat));
            messages_by_key.insert((view.id, view.seq), view);
        }
    }
    for (msg, chat) in &message_pairs {
        if found_message_pairs.contains(&(*msg, *chat)) {
            continue;
        }
        let row =
            sqlx::query_as::<sqlx::Sqlite, MessageCursorReadRow>(sqlx::AssertSqlSafe(format!(
                "SELECT {MESSAGE_CURSOR_COLUMNS} FROM proj_message_cursors \
                 WHERE chat_id = ? AND message_id = ? ORDER BY seq ASC LIMIT 1"
            )))
            .bind(chat.to_string())
            .bind(msg.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
        if let Some(row) = row {
            let view = row.into_view()?;
            messages_by_key.insert((view.id, view.seq), view);
        }
    }
    let cursor_list: Vec<(Id, Seq)> = request.message_cursors.iter().copied().collect();
    let mut found_cursors: std::collections::HashSet<(Id, Seq)> = std::collections::HashSet::new();
    for chunk in cursor_list.chunks(PRELOAD_PAIR_CHUNK) {
        let placeholders = std::iter::repeat_n("(?, ?)", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query_as::<sqlx::Sqlite, MessageRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {MESSAGE_COLUMNS} FROM proj_messages \
             WHERE (chat_id, seq) IN ({placeholders})"
        )));
        for (chat, seq) in chunk {
            query = query.bind(chat.to_string()).bind(seq.as_i64());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let view = row.into_view()?;
            found_cursors.insert((view.chat, view.seq));
            messages_by_key.insert((view.id, view.seq), view);
        }
    }
    for (chat, seq) in &cursor_list {
        if found_cursors.contains(&(*chat, *seq)) {
            continue;
        }
        let row =
            sqlx::query_as::<sqlx::Sqlite, MessageCursorReadRow>(sqlx::AssertSqlSafe(format!(
                "SELECT {MESSAGE_CURSOR_COLUMNS} FROM proj_message_cursors \
                 WHERE chat_id = ? AND seq = ? LIMIT 1"
            )))
            .bind(chat.to_string())
            .bind(seq.as_i64())
            .fetch_optional(&mut *transaction)
            .await?;
        if let Some(row) = row {
            let view = row.into_view()?;
            messages_by_key.insert((view.id, view.seq), view);
        }
    }
    for (group, msg_id) in &chase_group_thread_messages {
        if let Some(thread_id) = messages_by_key
            .values()
            .filter(|message| message.id == *msg_id && message.chat == *group)
            .min_by_key(|message| message.seq)
            .map(|message| message.thread_id.unwrap_or(message.id))
        {
            group_threads_to_load.insert((*group, thread_id));
            request.read_set.insert_group_thread(*group, thread_id);
        }
    }
    let messages_collection = crate::state::HistoryCollection::preloaded(
        messages_by_key.into_values(),
        request.message_scopes.iter().copied(),
    )
    .with_complete_cursors(request.message_cursors.iter().copied());

    // Load requested Pages + immutable versions.
    let mut pages: HashMap<Id, crate::state::PageRecord> = HashMap::new();
    let page_list: Vec<Id> = request.sql_pages.iter().copied().collect();
    for chunk in page_list.chunks(PRELOAD_CHUNK) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query_as::<sqlx::Sqlite, PageRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {PAGE_COLUMNS} FROM proj_pages WHERE page_id IN ({placeholders})"
        )));
        for page in chunk {
            query = query.bind(page.to_string());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let view = row.into_view()?;
            pages.insert(
                view.id,
                crate::state::PageRecord {
                    view,
                    versions: HashMap::new(),
                },
            );
        }
    }
    if !pages.is_empty() {
        let found_pages: Vec<Id> = pages.keys().copied().collect();
        for chunk in found_pages.chunks(PRELOAD_CHUNK) {
            let placeholders = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(", ");
            let mut query =
                sqlx::query_as::<sqlx::Sqlite, PageVersionReadRow>(sqlx::AssertSqlSafe(format!(
                    "SELECT {PAGE_VERSION_COLUMNS} FROM proj_page_versions \
                     WHERE page_id IN ({placeholders})"
                )));
            for page in chunk {
                query = query.bind(page.to_string());
            }
            for row in query.fetch_all(&mut *transaction).await? {
                let (page_id, version) = row.into_version()?;
                if let Some(record) = pages.get_mut(&page_id) {
                    record.versions.insert(version.version, version);
                }
            }
        }
    }

    // Load requested historical Questions.
    let mut questions: HashMap<Id, crate::state::QuestionView> = HashMap::new();
    let question_list: Vec<Id> = request.sql_questions.iter().copied().collect();
    for chunk in question_list.chunks(PRELOAD_CHUNK) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query_as::<sqlx::Sqlite, QuestionReadRow>(sqlx::AssertSqlSafe(
            format!(
                "SELECT {QUESTION_COLUMNS} FROM proj_questions WHERE question_id IN ({placeholders})"
            ),
        ));
        for question in chunk {
            query = query.bind(question.to_string());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let view = row.into_view()?;
            questions.insert(view.question, view);
        }
    }

    // Load requested Standing Work firing histories.
    let mut standing_firings: HashMap<Id, Vec<crate::state::StandingWorkFireView>> = HashMap::new();
    for work in standing_works {
        let rows = sqlx::query_as::<sqlx::Sqlite, StandingHistoryRow>(sqlx::AssertSqlSafe(
            "SELECT scheduled_at, fired_at, outcome_json, run_status, run_error \
             FROM proj_standing_firings WHERE work_id = ? \
             ORDER BY COALESCE(seq, 0) ASC, fired_at ASC, scheduled_at ASC",
        ))
        .bind(work.to_string())
        .fetch_all(&mut *transaction)
        .await?;
        if !rows.is_empty() {
            let history = rows
                .into_iter()
                .map(StandingHistoryRow::into_view)
                .collect::<Result<Vec<_>, _>>()?;
            standing_firings.insert(work, history);
        }
    }

    // Load requested Compactions.
    let mut compactions: HashMap<(Id, Option<Id>, Id), crate::state::CompactionView> =
        HashMap::new();
    for (chat, thread, bot) in &request.sql_compactions {
        if let Some(view) = read_compaction(&mut transaction, *chat, *thread, *bot).await? {
            compactions.insert((view.chat, view.thread, view.bot), view);
        }
    }

    // Load requested Group Threads.
    let mut group_threads: HashMap<(Id, Id), crate::state::ThreadView> = HashMap::new();
    let thread_pairs: Vec<(Id, Id)> = group_threads_to_load.into_iter().collect();
    for chunk in thread_pairs.chunks(PRELOAD_PAIR_CHUNK) {
        let placeholders = std::iter::repeat_n("(?, ?)", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query_as::<sqlx::Sqlite, ThreadRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {THREAD_COLUMNS} FROM proj_threads \
             WHERE (group_id, thread_id) IN ({placeholders})"
        )));
        for (group, thread) in chunk {
            query = query.bind(group.to_string()).bind(thread.to_string());
        }
        for row in query.fetch_all(&mut *transaction).await? {
            let view = row.into_snapshot()?.thread;
            group_threads.insert((view.chat, view.id), view);
        }
    }

    let mut standing_quiet_checks = BTreeSet::new();
    for (work, scheduled_at) in &request.standing_quiet_checks {
        let exists: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM proj_runs INDEXED BY proj_runs_standing_quiet \
             WHERE quiet = 1 AND standing_work_id = ? AND standing_scheduled_at = ? LIMIT 1",
        )
        .bind(work.to_string())
        .bind(scheduled_at.as_microseconds())
        .fetch_optional(&mut *transaction)
        .await?;
        if exists.is_some() {
            standing_quiet_checks.insert((*work, *scheduled_at));
        }
    }

    transaction.commit().await?;
    Ok(PreloadBatch::from_projection(
        watermark,
        request,
        files.into_values(),
        run_ids,
        active_run_ids,
    )
    .with_messages(messages_collection)
    .with_pages(pages)
    .with_runs(runs)
    .with_questions(questions)
    .with_standing_firings(standing_firings)
    .with_compactions(compactions)
    .with_group_threads(group_threads)
    .with_standing_quiet_checks(standing_quiet_checks))
}

async fn read_projection(
    pool: &SqlitePool,
    request: ReadRequest,
) -> Result<ReadResponse, StoreError> {
    let mut transaction = pool.begin().await?;
    let response = match request {
        ReadRequest::Messages {
            chat,
            thread,
            after,
            limit,
        } => {
            let mut sql = format!("SELECT {MESSAGE_COLUMNS} FROM proj_messages WHERE chat_id = ?");
            if thread.is_some() {
                sql.push_str(" AND thread_id = ?");
            }
            sql.push_str(" AND seq > ? ORDER BY seq ASC");
            if read_limit(limit)?.is_some() {
                sql.push_str(" LIMIT ?");
            }
            let mut query =
                sqlx::query_as::<sqlx::Sqlite, MessageRow>(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(chat.to_string());
            if let Some(thread) = thread {
                query = query.bind(thread.to_string());
            }
            query = query.bind(after.as_i64());
            if let Some(limit) = read_limit(limit)? {
                query = query.bind(limit);
            }
            let rows = query.fetch_all(&mut *transaction).await?;
            ReadResponse::Messages(
                rows.into_iter()
                    .map(|row| row.into_view())
                    .collect::<Result<_, _>>()?,
            )
        }
        ReadRequest::Threads { group } => {
            let rows = sqlx::query_as::<sqlx::Sqlite, ThreadRow>(sqlx::AssertSqlSafe(format!(
                "SELECT {THREAD_COLUMNS} FROM proj_threads \
                 WHERE group_id = ? ORDER BY last_activity_seq DESC, thread_id DESC"
            )))
            .bind(group.to_string())
            .fetch_all(&mut *transaction)
            .await?;
            ReadResponse::Threads(
                rows.into_iter()
                    .map(|row| row.into_snapshot())
                    .collect::<Result<_, _>>()?,
            )
        }
        ReadRequest::Files { chat, after } => {
            let rows = sqlx::query_as::<sqlx::Sqlite, FileRow>(sqlx::AssertSqlSafe(format!(
                "SELECT {FILE_COLUMNS} FROM proj_files \
                 WHERE chat_id = ? AND seq > ? ORDER BY seq ASC"
            )))
            .bind(chat.to_string())
            .bind(after.as_i64())
            .fetch_all(&mut *transaction)
            .await?;
            ReadResponse::Files(
                rows.into_iter()
                    .map(|row| row.into_view())
                    .collect::<Result<_, _>>()?,
            )
        }
        ReadRequest::Tasks { groups, ready_only } => {
            let mut tasks = Vec::new();
            for chunk in sorted_unique_ids(groups).chunks(ROUTING_CHUNK) {
                let placeholders = std::iter::repeat_n("?", chunk.len())
                    .collect::<Vec<_>>()
                    .join(", ");
                let ready = if ready_only {
                    " AND state = 'ready' AND active_run_id IS NULL"
                } else {
                    ""
                };
                let sql = format!(
                    "SELECT {TASK_COLUMNS} FROM proj_tasks \
                     WHERE group_id IN ({placeholders}){ready} ORDER BY task_id ASC"
                );
                let mut query =
                    sqlx::query_as::<sqlx::Sqlite, TaskRow>(sqlx::AssertSqlSafe(sql.as_str()));
                for group in chunk {
                    query = query.bind(group.to_string());
                }
                tasks.extend(
                    query
                        .fetch_all(&mut *transaction)
                        .await?
                        .into_iter()
                        .map(|row| row.into_view())
                        .collect::<Result<Vec<_>, _>>()?,
                );
            }
            ReadResponse::Tasks(tasks)
        }
        ReadRequest::Task { task } => {
            let row = sqlx::query_as::<sqlx::Sqlite, TaskRow>(sqlx::AssertSqlSafe(format!(
                "SELECT {TASK_COLUMNS} FROM proj_tasks WHERE task_id = ?"
            )))
            .bind(task.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            ReadResponse::Task(Box::new(row.map(|row| row.into_view()).transpose()?))
        }
        ReadRequest::Message { message } => {
            let row = sqlx::query_as::<sqlx::Sqlite, MessageRow>(sqlx::AssertSqlSafe(format!(
                "SELECT {MESSAGE_COLUMNS} FROM proj_messages WHERE message_id = ?"
            )))
            .bind(message.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            ReadResponse::Message(Box::new(row.map(|row| row.into_view()).transpose()?))
        }
        ReadRequest::Run { run } => {
            let row = sqlx::query_as::<sqlx::Sqlite, RunRow>(sqlx::AssertSqlSafe(format!(
                "SELECT {RUN_COLUMNS} FROM proj_runs \
                 WHERE run_id = ? AND status IN ('succeeded', 'failed', 'cancelled')"
            )))
            .bind(run.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            ReadResponse::Run(Box::new(row.map(|row| row.into_view()).transpose()?))
        }
        ReadRequest::RunIdentity { run } => {
            let row = sqlx::query_as::<sqlx::Sqlite, RunIdentityRow>(
                "SELECT run_id, chat_id, thread_id, bot_id, acting_id, subagent, origin, status, seq \
                 FROM proj_runs WHERE run_id = ?",
            )
            .bind(run.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            ReadResponse::RunIdentity(Box::new(row.map(|row| row.into_identity()).transpose()?))
        }
        ReadRequest::Runs(request) => {
            ReadResponse::Runs(read_sqlite_runs(&mut transaction, request).await?)
        }
        ReadRequest::Subagents(query) => {
            ReadResponse::Subagents(read_sqlite_subagents(&mut transaction, query).await?)
        }
        ReadRequest::BotUsages { bot, now } => {
            let mut sql = "SELECT bot_id, started_at, usage_uncached_input AS uncached_input, \
                           usage_cache_read AS cache_read, usage_cache_write AS cache_write, \
                           usage_output AS output, usage_reasoning AS reasoning \
                           FROM proj_runs WHERE started_at IS NOT NULL"
                .to_owned();
            if bot.is_some() {
                sql.push_str(" AND bot_id = ?");
            }
            sql.push_str(" ORDER BY bot_id, started_at");
            let mut query =
                sqlx::query_as::<sqlx::Sqlite, RunUsageRow>(sqlx::AssertSqlSafe(sql.as_str()));
            if let Some(bot) = bot {
                query = query.bind(bot.to_string());
            }
            let rows = query.fetch_all(&mut *transaction).await?;
            ReadResponse::BotUsages(bot_usages(rows, now)?)
        }
        ReadRequest::File { file } => {
            let row = sqlx::query_as::<sqlx::Sqlite, FileRow>(sqlx::AssertSqlSafe(format!(
                "SELECT {FILE_COLUMNS} FROM proj_files WHERE file_id = ?"
            )))
            .bind(file.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            ReadResponse::File(row.map(|row| row.into_view()).transpose()?)
        }
        ReadRequest::ActionImage { run, action } => {
            let image = sqlx::query_as::<sqlx::Sqlite, ActionImageRow>(
                "SELECT r.run_id, r.chat_id, r.acting_id, r.status, r.seq, a.image_sha256 \
                 FROM proj_run_actions a JOIN proj_runs r ON r.run_id = a.run_id \
                 WHERE a.run_id = ? AND a.action_id = ?",
            )
            .bind(run.to_string())
            .bind(action.to_string())
            .fetch_optional(&mut *transaction)
            .await?
            .map(|row| row.into_snapshot())
            .transpose()?;
            ReadResponse::ActionImage(image)
        }
        ReadRequest::Page { page } => {
            let row = sqlx::query_as::<sqlx::Sqlite, PageRow>(sqlx::AssertSqlSafe(format!(
                "SELECT {PAGE_COLUMNS} FROM proj_pages WHERE page_id = ?"
            )))
            .bind(page.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            ReadResponse::Page(row.map(|row| row.into_view()).transpose()?)
        }
        ReadRequest::PageLibrary { bot } => {
            let pages = sqlx::query_as::<sqlx::Sqlite, PageRow>(sqlx::AssertSqlSafe(format!(
                "SELECT {PAGE_COLUMNS} FROM proj_pages \
                 WHERE bot_id = ? ORDER BY updated DESC, page_id ASC"
            )))
            .bind(bot.to_string())
            .fetch_all(&mut *transaction)
            .await?;
            let files = sqlx::query_as::<sqlx::Sqlite, FileRow>(sqlx::AssertSqlSafe(format!(
                "SELECT {FILE_COLUMNS} FROM proj_files \
                 WHERE author = ? ORDER BY seq ASC"
            )))
            .bind(
                serde_json::to_string(&Author::Bot(bot))
                    .map_err(|_| corrupt("the Bot File author could not be encoded"))?,
            )
            .fetch_all(&mut *transaction)
            .await?;
            ReadResponse::PageLibrary(super::PageLibraryRows {
                bot,
                pages: pages
                    .into_iter()
                    .map(|row| row.into_view())
                    .collect::<Result<_, _>>()?,
                files: files
                    .into_iter()
                    .map(|row| row.into_view())
                    .collect::<Result<_, _>>()?,
            })
        }
        ReadRequest::PluginEvents {
            kinds,
            after,
            limit,
        } => {
            if kinds.is_empty() {
                ReadResponse::PluginEvents(Vec::new())
            } else {
                let placeholders = std::iter::repeat_n("?", kinds.len())
                    .collect::<Vec<_>>()
                    .join(", ");
                let sql = format!(
                    "{EVENTS} WHERE kind IN ({placeholders}) AND seq > ? ORDER BY kind, seq"
                );
                let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
                for kind in kinds {
                    query = query.bind(kind.as_str());
                }
                query = query.bind(after.as_i64());
                let rows = query.fetch_all(&mut *transaction).await?;
                let mut events = Vec::with_capacity(rows.len());
                for row in &rows {
                    if let Some(event) = decode_event(row)? {
                        events.push(event);
                    }
                }
                ReadResponse::PluginEvents(ordered_events(events, limit))
            }
        }
        ReadRequest::SearchMessages(search) => {
            ReadResponse::SearchMessages(search_sqlite_messages(&mut transaction, search).await?)
        }
        ReadRequest::SearchFiles(search) => {
            ReadResponse::SearchFiles(search_sqlite_files(&mut transaction, search).await?)
        }
        ReadRequest::SearchConversationHistory(request) => {
            ReadResponse::Messages(search_sqlite_history(&mut transaction, request).await?)
        }
        ReadRequest::ReadConversationWindow(request) => {
            ReadResponse::Messages(read_sqlite_history_window(&mut transaction, request).await?)
        }
        ReadRequest::GroupThreadActivity(request) => ReadResponse::ThreadActivity(
            group_thread_activity_sqlite(&mut transaction, request).await?,
        ),
        ReadRequest::HistorySnapshot(request) => ReadResponse::HistorySnapshot(
            read_history_snapshot(&mut transaction, request, &mut || Box::pin(async {})).await?,
        ),
        ReadRequest::BotReplied(query) => {
            ReadResponse::BotReplied(read_bot_replied_since(&mut transaction, query).await?)
        }
        ReadRequest::HandoffCount(request) => {
            ReadResponse::HandoffCount(read_handoff_count(&mut transaction, request).await?)
        }
        ReadRequest::StandingHistory { work, limit } => ReadResponse::StandingHistory(
            read_standing_history(&mut transaction, work, limit).await?,
        ),
        ReadRequest::StandingBaseline(request) => {
            ReadResponse::StandingBaseline(read_standing_baseline(&mut transaction, request).await?)
        }
        ReadRequest::PendingDeliveries(deliveries) => {
            let PendingDeliveryQuery {
                bot,
                chat,
                acting,
                cancelled,
            } = deliveries;
            let mut sql = format!(
                "SELECT {RUN_COLUMNS} FROM proj_runs INDEXED BY proj_runs_pending_delivery \
                 WHERE bot_id = ?"
            );
            if chat.is_some() {
                sql.push_str(" AND chat_id = ?");
            }
            if acting.is_some() {
                sql.push_str(" AND acting_id = ?");
            }
            // The partial index carries the terminal statuses; a pump that
            // excludes stopped children keeps the predicate usable and filters
            // the one status out afterwards.
            sql.push_str(&format!(
                " AND subagent IS NOT NULL AND delivered = 0 \
                 AND status IN ({TERMINAL_RUN_STATUSES})"
            ));
            if !cancelled {
                sql.push_str(" AND status <> 'cancelled'");
            }
            sql.push_str(" ORDER BY seq ASC");
            let mut statement =
                sqlx::query_as::<sqlx::Sqlite, RunRow>(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(bot.to_string());
            if let Some(chat) = chat {
                statement = statement.bind(chat.to_string());
            }
            if let Some(acting) = acting {
                statement = statement.bind(acting.to_string());
            }
            let mut runs = statement
                .fetch_all(&mut *transaction)
                .await?
                .into_iter()
                .map(|row| row.into_view())
                .collect::<Result<Vec<_>, _>>()?;
            for run in &mut runs {
                let anchor_thread: Option<Option<String>> = sqlx::query_scalar(
                    "SELECT thread_id FROM proj_messages WHERE message_id = ? AND chat_id = ?",
                )
                .bind(run.message.to_string())
                .bind(run.chat.to_string())
                .fetch_optional(&mut *transaction)
                .await?;
                if let Some(Some(thread_id)) = anchor_thread {
                    run.thread_id = Some(
                        thread_id
                            .parse()
                            .map_err(|_| corrupt("invalid anchor message thread id"))?,
                    );
                }
            }
            ReadResponse::PendingDeliveries(runs)
        }
        ReadRequest::LaneRuns(query) => {
            ReadResponse::LaneRuns(read_lane_runs(&mut transaction, query).await?)
        }
        ReadRequest::ActiveSubagentRuns { bot } => ReadResponse::ActiveSubagentRuns(
            read_active_subagent_runs(&mut transaction, bot).await?,
        ),
        ReadRequest::DeliveryContext(query) => {
            ReadResponse::DeliveryContext(read_delivery_context(&mut transaction, query).await?)
        }
        ReadRequest::QueuePlace(query) => {
            ReadResponse::QueuePlace(read_queue_place(&mut transaction, query).await?)
        }
        ReadRequest::ActiveTaskForRun { run } => {
            ReadResponse::ActiveTaskForRun(read_active_task_for_run(&mut transaction, run).await?)
        }
        ReadRequest::SteerMessages { chat, message_ids } => ReadResponse::SteerMessages(
            read_steer_messages(&mut transaction, chat, message_ids).await?,
        ),
        ReadRequest::StandingActiveRuns { work } => ReadResponse::StandingActiveRuns(
            read_standing_active_runs(&mut transaction, work).await?,
        ),
        ReadRequest::StandingOccurrence { work, scheduled_at } => ReadResponse::StandingOccurrence(
            Box::new(read_standing_occurrence(&mut transaction, work, scheduled_at).await?),
        ),
        ReadRequest::StandingHandledOccurrences { work, from, until } => {
            ReadResponse::StandingHandledOccurrences(
                read_standing_handled_occurrences(&mut transaction, work, from, until).await?,
            )
        }
        ReadRequest::StandingUnfiredChecks => ReadResponse::StandingUnfiredChecks(
            read_standing_unfired_checks(&mut transaction).await?,
        ),
        ReadRequest::WakeupHydration(request) => ReadResponse::WakeupHydration(Box::new(
            read_wakeup_hydration(&mut transaction, request).await?,
        )),
        ReadRequest::Thread { group, thread } => ReadResponse::Thread(Box::new(
            read_thread(&mut transaction, group, thread).await?,
        )),
        ReadRequest::FilesInScope { chat, file_ids } => {
            ReadResponse::FilesInScope(read_files_in_scope(&mut transaction, chat, file_ids).await?)
        }
        ReadRequest::Compaction { chat, thread, bot } => ReadResponse::Compaction(Box::new(
            read_compaction(&mut transaction, chat, thread, bot).await?,
        )),
        ReadRequest::Questions { chat } => {
            ReadResponse::Questions(read_questions_in(&mut transaction, chat).await?)
        }
        ReadRequest::Question { question } => {
            ReadResponse::Question(Box::new(read_question(&mut transaction, question).await?))
        }
        ReadRequest::Approval { approval } => {
            ReadResponse::Approval(Box::new(read_approval(&mut transaction, approval).await?))
        }
        ReadRequest::BotAffectedGroups { bot } => {
            ReadResponse::BotAffectedGroups(read_bot_affected_groups(&mut transaction, bot).await?)
        }
        ReadRequest::CompletionTasks { run } => {
            let mut tasks = CompletionTaskIds::default();
            let active: Option<(String, String)> = sqlx::query_as(
                "SELECT task_id, group_id FROM proj_tasks WHERE active_run_id = ? LIMIT 1",
            )
            .bind(run.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            if let Some((task, group)) = active {
                let dependents: Vec<String> = sqlx::query_scalar(
                    "SELECT d.task_id FROM proj_tasks AS d \
                     WHERE d.group_id = ? AND d.state = 'waiting' \
                       AND EXISTS (SELECT 1 FROM json_each(d.needs_json) AS need \
                                   WHERE need.value = ?) \
                       AND NOT EXISTS (SELECT 1 FROM json_each(d.needs_json) AS need \
                           LEFT JOIN proj_tasks AS completed \
                               ON completed.task_id = need.value \
                           WHERE need.value <> ? \
                             AND (completed.task_id IS NULL \
                                  OR completed.state <> 'completed')) \
                     ORDER BY d.task_id",
                )
                .bind(&group)
                .bind(&task)
                .bind(&task)
                .fetch_all(&mut *transaction)
                .await?;
                tasks.active = Some(required_id(task)?);
                tasks.dependents = dependents
                    .into_iter()
                    .map(required_id)
                    .collect::<Result<Vec<_>, _>>()?;
            }
            ReadResponse::CompletionTasks(tasks)
        }
        ReadRequest::PendingQuestionIds { chat } => {
            let rows: Vec<String> = sqlx::query_scalar(
                "SELECT question_id FROM proj_questions INDEXED BY proj_questions_pending \
                 WHERE chat_id = ? AND decision_json IS NULL AND expired = 0 AND closed = 0",
            )
            .bind(chat.to_string())
            .fetch_all(&mut *transaction)
            .await?;
            ReadResponse::PendingQuestionIds(
                rows.into_iter()
                    .map(required_id)
                    .collect::<Result<Vec<_>, _>>()?,
            )
        }
        ReadRequest::ActiveRunCount { bot } => {
            let active: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM proj_runs INDEXED BY proj_runs_active_bot \
                 WHERE bot_id = ? AND subagent IS NULL \
                   AND status IN ('queued', 'running')",
            )
            .bind(bot.to_string())
            .fetch_one(&mut *transaction)
            .await?;
            ReadResponse::ActiveRunCount(super::read::total(active)?)
        }
        ReadRequest::PushNotifications(request) => {
            let mut notifications = super::read::PushNotifications::default();
            for chunk in request.runs.chunks(ROUTING_CHUNK) {
                let placeholders = std::iter::repeat_n("?", chunk.len())
                    .collect::<Vec<_>>()
                    .join(", ");
                let sql = format!(
                    "SELECT r.run_id, r.chat_id, r.thread_id, r.bot_id, r.acting_id, \
                     r.message_id, r.origin, r.quiet, r.subagent, r.reply_id, \
                     m.reply_to_id AS source_reply_to_id \
                     FROM proj_runs r \
                     LEFT JOIN proj_messages m ON m.message_id = r.message_id \
                     WHERE r.run_id IN ({placeholders})"
                );
                let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
                for run in chunk {
                    query = query.bind(run.to_string());
                }
                for row in query.fetch_all(&mut *transaction).await? {
                    let run = row.push_run()?;
                    notifications.runs.insert(run.id, run);
                }
            }
            let mut messages = request.messages;
            for run in notifications.runs.values() {
                messages.push(run.message);
                if let Some(reply_to) = run.source_reply_to {
                    messages.push(reply_to);
                }
                if let Some(reply) = run.reply {
                    messages.push(reply);
                }
            }
            for chunk in sorted_unique_ids(messages).chunks(ROUTING_CHUNK) {
                let placeholders = std::iter::repeat_n("?", chunk.len())
                    .collect::<Vec<_>>()
                    .join(", ");
                let sql = format!(
                    "SELECT message_id, chat_id, thread_id, author, mentions_json, reply_to_id \
                     FROM proj_messages WHERE message_id IN ({placeholders})"
                );
                let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
                for message in chunk {
                    query = query.bind(message.to_string());
                }
                for row in query.fetch_all(&mut *transaction).await? {
                    let message = row.push_message()?;
                    notifications.messages.insert(message.id, message);
                }
            }
            let mut bots = request.bots;
            bots.extend(notifications.runs.values().map(|run| run.bot));
            for chunk in sorted_unique_ids(bots).chunks(ROUTING_CHUNK) {
                let placeholders = std::iter::repeat_n("?", chunk.len())
                    .collect::<Vec<_>>()
                    .join(", ");
                let sql = format!(
                    "SELECT entity_id, dto_version, \
                     json_extract(data_json, '$.entity') AS entity, \
                     json_extract(data_json, '$.id') AS identity, \
                     json_extract(data_json, '$.name') AS name, \
                     CASE WHEN json_type(data_json, '$.name') = 'text' THEN 'string' \
                          ELSE json_type(data_json, '$.name') END AS name_type \
                     FROM space_entities WHERE kind = 'bot' AND entity_id IN ({placeholders})"
                );
                let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
                for bot in chunk {
                    query = query.bind(bot.to_string());
                }
                for row in query.fetch_all(&mut *transaction).await? {
                    let (bot, name) = row.push_bot_name()?;
                    notifications.bot_names.insert(bot, name);
                }
            }
            ReadResponse::PushNotifications(notifications)
        }
        ReadRequest::RunStatusCounts => {
            let mut counts = super::read::RunStatusCounts::default();
            let rows =
                sqlx::query("SELECT status, COUNT(*) AS count FROM proj_runs GROUP BY status")
                    .fetch_all(&mut *transaction)
                    .await?;
            for row in rows {
                let (status, count) = row.run_status_count()?;
                match status {
                    neha::record::RunStatus::Queued => counts.queued = count,
                    neha::record::RunStatus::Running => counts.running = count,
                    neha::record::RunStatus::Waiting => counts.waiting = count,
                    neha::record::RunStatus::Succeeded
                    | neha::record::RunStatus::Failed
                    | neha::record::RunStatus::Cancelled => {}
                }
            }
            ReadResponse::RunStatusCounts(counts)
        }
        ReadRequest::Metrics => {
            let mut metrics = super::read::ProjectionMetrics::default();
            let counts =
                sqlx::query("SELECT status, COUNT(*) AS count FROM proj_runs GROUP BY status")
                    .fetch_all(&mut *transaction)
                    .await?;
            for row in counts {
                let (status, count) = row.run_status_count()?;
                match status {
                    neha::record::RunStatus::Queued => metrics.queued = count,
                    neha::record::RunStatus::Running => metrics.running = count,
                    neha::record::RunStatus::Waiting => metrics.waiting = count,
                    neha::record::RunStatus::Succeeded
                    | neha::record::RunStatus::Failed
                    | neha::record::RunStatus::Cancelled => {}
                }
            }
            metrics.approvals_pending = u64::try_from(
                sqlx::query_scalar::<_, i64>(
                    "SELECT COUNT(*) FROM proj_approvals WHERE decided IS NULL",
                )
                .fetch_one(&mut *transaction)
                .await?,
            )
            .map_err(|_| corrupt("projected Approval count is negative"))?;
            let recent = sqlx::query(
                "SELECT run_id, bot_id, status, seq, started_seq, usage_seq, \
                 usage_uncached_input, usage_cache_read, usage_cache_write, \
                 usage_output, usage_reasoning \
                 FROM proj_runs ORDER BY seq DESC LIMIT 10",
            )
            .fetch_all(&mut *transaction)
            .await?;
            metrics.recent_runs = recent
                .iter()
                .map(NotificationRow::projection_recent_run)
                .collect::<Result<_, _>>()?;
            ReadResponse::Metrics(metrics)
        }
    };
    transaction.commit().await?;
    Ok(response)
}

async fn read_bot_replied_since(
    connection: &mut SqliteConnection,
    query: BotReplyQuery,
) -> Result<bool, StoreError> {
    // A repeated Message ID keeps every Bot write as its own cursor row, so a
    // later human rewrite of the same ID cannot hide an earlier Bot reply.
    let thread_predicate = if query.thread.is_some() {
        "thread_id = ?"
    } else {
        "thread_id IS NULL"
    };
    let mut statement = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
        "SELECT EXISTS(SELECT 1 FROM proj_message_cursors \
         WHERE chat_id = ? AND {thread_predicate} AND seq > ? AND seq <= ? \
           AND bot_id IS NOT NULL)"
    )))
    .bind(query.chat.to_string());
    if let Some(thread) = query.thread {
        statement = statement.bind(thread.to_string());
    }
    let replied = statement
        .bind(query.after.as_i64())
        .bind(query.upto.as_i64())
        .fetch_one(&mut *connection)
        .await?;
    Ok(replied != 0)
}

async fn read_handoff_count(
    connection: &mut SqliteConnection,
    request: HandoffBudgetRequest,
) -> Result<u64, StoreError> {
    let thread_predicate = if request.thread.is_some() {
        "thread_id = ?"
    } else {
        "thread_id IS NULL"
    };
    let sql = format!(
        "SELECT COUNT(*) FROM proj_message_cursors \
         WHERE chat_id = ? AND {thread_predicate} AND handoff_json IS NOT NULL \
           AND seq > (SELECT COALESCE(MAX(seq), 0) FROM proj_message_cursors \
                      WHERE chat_id = ? AND {thread_predicate} AND bot_id IS NULL)"
    );
    let mut query = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(request.chat.to_string());
    if let Some(thread) = request.thread {
        query = query.bind(thread.to_string());
    }
    query = query.bind(request.chat.to_string());
    if let Some(thread) = request.thread {
        query = query.bind(thread.to_string());
    }
    total(query.fetch_one(&mut *connection).await?)
}

/// Reads one lane's earliest queued Run and whether the lane still works one.
///
/// A Main lane reads its queued Runs through `proj_runs_active_bot`; a
/// Subagent lane reads both its earliest queued Run and any active
/// (`running`/`waiting`) Run through `proj_runs_active_subagent` without
/// scanning terminal Runs or sorting in a temporary B-tree.
async fn read_lane_runs(
    connection: &mut SqliteConnection,
    query: LaneRunQuery,
) -> Result<LaneRuns, StoreError> {
    let (queued, active_run) = match query.subagent {
        Some(subagent) => {
            let queued_id: Option<String> = sqlx::query_scalar(
                "SELECT run_id FROM proj_runs INDEXED BY proj_runs_active_subagent \
                 WHERE bot_id = ? AND subagent = ? AND subagent IS NOT NULL \
                   AND status IN ('queued', 'running', 'waiting') AND status = 'queued' \
                 ORDER BY seq ASC LIMIT 1",
            )
            .bind(query.bot.to_string())
            .bind(subagent.to_string())
            .fetch_optional(&mut *connection)
            .await?;
            let active_id: Option<String> = sqlx::query_scalar(
                "SELECT run_id FROM proj_runs INDEXED BY proj_runs_active_subagent \
                 WHERE bot_id = ? AND subagent = ? AND subagent IS NOT NULL \
                   AND status IN ('queued', 'running', 'waiting') \
                   AND status IN ('running', 'waiting') \
                 ORDER BY seq ASC LIMIT 1",
            )
            .bind(query.bot.to_string())
            .bind(subagent.to_string())
            .fetch_optional(&mut *connection)
            .await?;
            (parse_id(queued_id)?, parse_id(active_id)?)
        }
        None => {
            let queued_id: Option<String> = sqlx::query_scalar(
                "SELECT run_id FROM proj_runs INDEXED BY proj_runs_active_bot \
                 WHERE bot_id = ? AND subagent IS NULL \
                   AND status IN ('queued', 'running') AND status = 'queued' \
                 ORDER BY seq ASC LIMIT 1",
            )
            .bind(query.bot.to_string())
            .fetch_optional(&mut *connection)
            .await?;
            // A Main lane does not block its own queue on a working Run.
            (parse_id(queued_id)?, None)
        }
    };
    Ok(LaneRuns { queued, active_run })
}

/// Reads every active (`queued`, `running`, or `waiting`) Subagent Run of one
/// Bot from `proj_runs_active_subagent`.
async fn read_active_subagent_runs(
    connection: &mut SqliteConnection,
    bot: Id,
) -> Result<Vec<ActiveSubagentRun>, StoreError> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT run_id, subagent FROM proj_runs INDEXED BY proj_runs_active_subagent \
         WHERE bot_id = ? AND subagent IS NOT NULL \
           AND status IN ('queued', 'running', 'waiting') \
         ORDER BY seq ASC",
    )
    .bind(bot.to_string())
    .fetch_all(&mut *connection)
    .await?;
    rows.into_iter()
        .map(|(run, subagent)| {
            Ok(ActiveSubagentRun {
                run: required_id(run)?,
                subagent: required_id(subagent)?,
            })
        })
        .collect()
}

/// Reads the Runs and cursors one finished Subagent's delivery decides with.
///
/// Active main Runs in `(bot, chat, acting)` come from `proj_runs_active_bot`
/// so the caller can point-read each ID on Hot. When requested, the delivery
/// budget counts `subagent_delivery` Runs after the Thread's latest human
/// cursor, resolving each anchor Message's earliest cursor in `chat` from
/// `proj_message_cursors` (matching Hot `State::message` / `get_first`).
async fn read_delivery_context(
    connection: &mut SqliteConnection,
    query: DeliveryContextQuery,
) -> Result<DeliveryContext, StoreError> {
    let run_ids: Vec<String> = sqlx::query_scalar(
        "SELECT run_id FROM proj_runs INDEXED BY proj_runs_active_bot \
         WHERE bot_id = ? AND subagent IS NULL \
           AND status IN ('queued', 'running') \
           AND chat_id = ? AND acting_id = ?",
    )
    .bind(query.bot.to_string())
    .bind(query.chat.to_string())
    .bind(query.acting.to_string())
    .fetch_all(&mut *connection)
    .await?;
    let active_runs = run_ids
        .into_iter()
        .map(required_id)
        .collect::<Result<Vec<_>, _>>()?;

    let deliveries_since_user = if query.include_budget {
        let last_user: i64 = match query.thread {
            Some(thread) => {
                sqlx::query_scalar(
                    "SELECT COALESCE(MAX(seq), 0) FROM proj_message_cursors \
                     WHERE chat_id = ? AND thread_id = ? AND bot_id IS NULL",
                )
                .bind(query.chat.to_string())
                .bind(thread.to_string())
                .fetch_one(&mut *connection)
                .await?
            }
            None => {
                sqlx::query_scalar(
                    "SELECT COALESCE(MAX(seq), 0) FROM proj_message_cursors \
                     WHERE chat_id = ? AND thread_id IS NULL AND bot_id IS NULL",
                )
                .bind(query.chat.to_string())
                .fetch_one(&mut *connection)
                .await?
            }
        };
        let deliveries: i64 = match query.thread {
            Some(thread) => {
                sqlx::query_scalar(
                    "SELECT COUNT(*) FROM proj_runs AS r INDEXED BY proj_runs_chat_seq \
                     WHERE r.chat_id = ? AND r.seq > ? \
                       AND r.bot_id = ? AND r.acting_id = ? \
                       AND r.origin = 'subagent_delivery' \
                       AND (SELECT c.thread_id FROM proj_message_cursors AS c \
                            WHERE c.chat_id = r.chat_id AND c.message_id = r.message_id \
                            ORDER BY c.seq ASC LIMIT 1) = ?",
                )
                .bind(query.chat.to_string())
                .bind(last_user)
                .bind(query.bot.to_string())
                .bind(query.acting.to_string())
                .bind(thread.to_string())
                .fetch_one(&mut *connection)
                .await?
            }
            None => {
                sqlx::query_scalar(
                    "SELECT COUNT(*) FROM proj_runs AS r INDEXED BY proj_runs_chat_seq \
                     WHERE r.chat_id = ? AND r.seq > ? \
                       AND r.bot_id = ? AND r.acting_id = ? \
                       AND r.origin = 'subagent_delivery' \
                       AND (SELECT c.thread_id FROM proj_message_cursors AS c \
                            WHERE c.chat_id = r.chat_id AND c.message_id = r.message_id \
                            ORDER BY c.seq ASC LIMIT 1) IS NULL",
                )
                .bind(query.chat.to_string())
                .bind(last_user)
                .bind(query.bot.to_string())
                .bind(query.acting.to_string())
                .fetch_one(&mut *connection)
                .await?
            }
        };
        total(deliveries)?
    } else {
        0
    };

    Ok(DeliveryContext {
        active_runs,
        deliveries_since_user,
    })
}

/// Reads the place a queued Run holds in its Bot's Main lane.
async fn read_queue_place(
    connection: &mut SqliteConnection,
    query: QueuePlaceQuery,
) -> Result<u32, StoreError> {
    let active: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM proj_runs INDEXED BY proj_runs_active_bot \
         WHERE bot_id = ? AND subagent IS NULL \
           AND status IN ('queued', 'running') AND seq < ?",
    )
    .bind(query.bot.to_string())
    .bind(query.before.as_i64())
    .fetch_one(&mut *connection)
    .await?;
    active
        .checked_add(1)
        .and_then(|place| u32::try_from(place).ok())
        .ok_or_else(|| StoreError::Corrupt("queue place is out of range".to_owned()))
}

/// Reads the Board Task currently bound to `run`, if any.
async fn read_active_task_for_run(
    connection: &mut SqliteConnection,
    run: Id,
) -> Result<Option<Id>, StoreError> {
    let task: Option<String> = sqlx::query_scalar(
        "SELECT task_id FROM proj_tasks INDEXED BY proj_tasks_active_run \
         WHERE active_run_id = ? LIMIT 1",
    )
    .bind(run.to_string())
    .fetch_optional(&mut *connection)
    .await?;
    parse_id(task)
}

/// Point-reads steer Messages and their Conversation-scoped File rows.
async fn read_steer_messages(
    connection: &mut SqliteConnection,
    chat: Id,
    message_ids: Vec<Id>,
) -> Result<SteerMessages, StoreError> {
    let mut messages = HashMap::new();
    let mut file_ids = Vec::new();
    for chunk in sorted_unique_ids(message_ids).chunks(ROUTING_CHUNK) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query_as::<sqlx::Sqlite, MessageRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {MESSAGE_COLUMNS} FROM proj_messages WHERE message_id IN ({placeholders})"
        )));
        for id in chunk {
            query = query.bind(id.to_string());
        }
        for row in query.fetch_all(&mut *connection).await? {
            let message = row.into_view()?;
            if message.chat != chat {
                continue;
            }
            if let Some(file) = message.file {
                file_ids.push(file);
            }
            messages.insert(message.id, message);
        }
    }
    let mut files = HashMap::new();
    for chunk in sorted_unique_ids(file_ids).chunks(ROUTING_CHUNK - 1) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query_as::<sqlx::Sqlite, FileRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {FILE_COLUMNS} FROM proj_file_scopes \
             WHERE chat_id = ? AND file_id IN ({placeholders})"
        )))
        .bind(chat.to_string());
        for file in chunk {
            query = query.bind(file.to_string());
        }
        for row in query.fetch_all(&mut *connection).await? {
            let file = row.into_view()?;
            files.insert(file.id, file);
        }
    }
    Ok(SteerMessages { messages, files })
}

/// Reads active (`queued`, `running`, `waiting`) Standing Work Run IDs via
/// `proj_runs_standing_active`.
async fn read_standing_active_runs(
    connection: &mut SqliteConnection,
    work: Option<Id>,
) -> Result<Vec<Id>, StoreError> {
    let rows: Vec<String> = match work {
        Some(work) => {
            sqlx::query_scalar(
                "SELECT run_id FROM proj_runs INDEXED BY proj_runs_standing_active \
                 WHERE origin = 'standing_work' AND status IN ('queued', 'running', 'waiting') \
                   AND standing_work_id = ? ORDER BY seq ASC",
            )
            .bind(work.to_string())
            .fetch_all(&mut *connection)
            .await?
        }
        None => {
            sqlx::query_scalar(
                "SELECT run_id FROM proj_runs INDEXED BY proj_runs_standing_active \
                 WHERE origin = 'standing_work' AND status IN ('queued', 'running', 'waiting') \
                 ORDER BY seq ASC",
            )
            .fetch_all(&mut *connection)
            .await?
        }
    };
    rows.into_iter().map(required_id).collect()
}

/// Point-reads the firing and/or earliest quiet check Run for one Standing
/// Work occurrence `(work, scheduled_at)`.
async fn read_standing_occurrence(
    connection: &mut SqliteConnection,
    work: Id,
    scheduled_at: Timestamp,
) -> Result<StandingOccurrence, StoreError> {
    let firing = sqlx::query_as::<sqlx::Sqlite, StandingHistoryRow>(sqlx::AssertSqlSafe(
        "SELECT scheduled_at, fired_at, outcome_json, run_status, run_error \
         FROM proj_standing_firings WHERE work_id = ? AND scheduled_at = ? LIMIT 1",
    ))
    .bind(work.to_string())
    .bind(scheduled_at.as_microseconds())
    .fetch_optional(&mut *connection)
    .await?
    .map(StandingHistoryRow::into_view)
    .transpose()?;
    let check_id: Option<String> = sqlx::query_scalar(
        "SELECT run_id FROM proj_runs INDEXED BY proj_runs_standing_quiet \
         WHERE quiet = 1 AND standing_work_id = ? AND standing_scheduled_at = ? \
         ORDER BY seq ASC LIMIT 1",
    )
    .bind(work.to_string())
    .bind(scheduled_at.as_microseconds())
    .fetch_optional(&mut *connection)
    .await?;
    Ok(StandingOccurrence {
        firing,
        check_run: parse_id(check_id)?,
    })
}

/// Reads handled (fired or quiet-checked) occurrence instants for `work` in
/// `[from, until]` (inclusive).
async fn read_standing_handled_occurrences(
    connection: &mut SqliteConnection,
    work: Id,
    from: Timestamp,
    until: Option<Timestamp>,
) -> Result<std::collections::BTreeSet<Timestamp>, StoreError> {
    let fired: Vec<i64> = match until {
        Some(until) => {
            sqlx::query_scalar(
                "SELECT scheduled_at FROM proj_standing_firings \
                 WHERE work_id = ? AND scheduled_at >= ? AND scheduled_at <= ?",
            )
            .bind(work.to_string())
            .bind(from.as_microseconds())
            .bind(until.as_microseconds())
            .fetch_all(&mut *connection)
            .await?
        }
        None => {
            sqlx::query_scalar(
                "SELECT scheduled_at FROM proj_standing_firings \
                 WHERE work_id = ? AND scheduled_at >= ?",
            )
            .bind(work.to_string())
            .bind(from.as_microseconds())
            .fetch_all(&mut *connection)
            .await?
        }
    };
    let checked: Vec<i64> = match until {
        Some(until) => {
            sqlx::query_scalar(
                "SELECT DISTINCT standing_scheduled_at FROM proj_runs \
                 INDEXED BY proj_runs_standing_quiet \
                 WHERE quiet = 1 AND standing_work_id = ? \
                   AND standing_scheduled_at >= ? AND standing_scheduled_at <= ?",
            )
            .bind(work.to_string())
            .bind(from.as_microseconds())
            .bind(until.as_microseconds())
            .fetch_all(&mut *connection)
            .await?
        }
        None => {
            sqlx::query_scalar(
                "SELECT DISTINCT standing_scheduled_at FROM proj_runs \
                 INDEXED BY proj_runs_standing_quiet \
                 WHERE quiet = 1 AND standing_work_id = ? AND standing_scheduled_at >= ?",
            )
            .bind(work.to_string())
            .bind(from.as_microseconds())
            .fetch_all(&mut *connection)
            .await?
        }
    };
    let mut handled = std::collections::BTreeSet::new();
    for micros in fired.into_iter().chain(checked) {
        let timestamp = Timestamp::from_microseconds(micros)
            .ok_or_else(|| corrupt("Standing Work occurrence timestamp is out of range"))?;
        handled.insert(timestamp);
    }
    Ok(handled)
}

/// Reads terminal quiet check Runs that have not yet recorded a firing row.
async fn read_standing_unfired_checks(
    connection: &mut SqliteConnection,
) -> Result<Vec<Id>, StoreError> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT r.run_id FROM proj_runs AS r INDEXED BY proj_runs_standing_quiet \
         WHERE r.quiet = 1 \
           AND r.status IN ('succeeded', 'failed', 'cancelled') \
           AND r.standing_work_id IS NOT NULL \
           AND r.standing_scheduled_at IS NOT NULL \
           AND NOT EXISTS ( \
               SELECT 1 FROM proj_standing_firings AS f \
               WHERE f.work_id = r.standing_work_id \
                 AND f.scheduled_at = r.standing_scheduled_at \
           ) \
         ORDER BY r.seq ASC",
    )
    .fetch_all(&mut *connection)
    .await?;
    rows.into_iter().map(required_id).collect()
}

/// Reads the bounded projection inputs needed to rebuild `WakeupState` from an
/// entities-hydrated Hot `State`.
async fn read_wakeup_hydration(
    connection: &mut SqliteConnection,
    request: crate::store::read::WakeupHydrationRequest,
) -> Result<crate::store::read::WakeupHydration, StoreError> {
    let mut hydration = crate::store::read::WakeupHydration::default();
    let work_ids = sorted_unique_ids(request.work_ids);
    for chunk in work_ids.chunks(ROUTING_CHUNK) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query =
            sqlx::query_as::<sqlx::Sqlite, (String, i64)>(sqlx::AssertSqlSafe(format!(
                "SELECT work_id, scheduled_at FROM proj_standing_firings \
                 WHERE work_id IN ({placeholders}) ORDER BY scheduled_at ASC"
            )));
        for work in chunk {
            query = query.bind(work.to_string());
        }
        for (work_id, scheduled_at) in query.fetch_all(&mut *connection).await? {
            let work = required_id(work_id)?;
            let at = Timestamp::from_microseconds(scheduled_at)
                .ok_or_else(|| corrupt("Standing Work firing scheduled_at is out of range"))?;
            hydration.standing_firings.entry(work).or_default().push(at);
        }
    }

    let quiet_rows: Vec<(String, String, String, String, i64)> = sqlx::query_as(
        "SELECT run_id, standing_work_id, bot_id, chat_id, standing_scheduled_at \
         FROM proj_runs INDEXED BY proj_runs_standing_quiet \
         WHERE quiet = 1 \
           AND standing_work_id IS NOT NULL \
           AND standing_scheduled_at IS NOT NULL \
         ORDER BY seq ASC",
    )
    .fetch_all(&mut *connection)
    .await?;
    for (run_id, work_id, bot_id, chat_id, scheduled_at) in quiet_rows {
        let scheduled_at = Timestamp::from_microseconds(scheduled_at)
            .ok_or_else(|| corrupt("Standing Work quiet run scheduled_at is out of range"))?;
        hydration
            .quiet_runs
            .push(crate::store::read::WakeupQuietRun {
                run: required_id(run_id)?,
                work: required_id(work_id)?,
                bot: required_id(bot_id)?,
                chat: required_id(chat_id)?,
                scheduled_at,
            });
    }

    Ok(hydration)
}

async fn read_thread(
    connection: &mut SqliteConnection,
    group: Option<Id>,
    thread: Id,
) -> Result<Option<crate::state::ThreadView>, StoreError> {
    let row = match group {
        Some(group) => {
            sqlx::query_as::<sqlx::Sqlite, ThreadRow>(sqlx::AssertSqlSafe(format!(
                "SELECT {THREAD_COLUMNS} FROM proj_threads \
             WHERE group_id = ? AND thread_id = ? LIMIT 1"
            )))
            .bind(group.to_string())
            .bind(thread.to_string())
            .fetch_optional(&mut *connection)
            .await?
        }
        None => {
            sqlx::query_as::<sqlx::Sqlite, ThreadRow>(sqlx::AssertSqlSafe(format!(
                "SELECT {THREAD_COLUMNS} FROM proj_threads WHERE thread_id = ? LIMIT 1"
            )))
            .bind(thread.to_string())
            .fetch_optional(&mut *connection)
            .await?
        }
    };
    row.map(|row| Ok(row.into_snapshot()?.thread)).transpose()
}

async fn read_files_in_scope(
    connection: &mut SqliteConnection,
    chat: Id,
    file_ids: Vec<Id>,
) -> Result<HashMap<Id, crate::state::FileView>, StoreError> {
    let mut files = HashMap::new();
    let ids = sorted_unique_ids(file_ids);
    for chunk in ids.chunks(ROUTING_CHUNK) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query_as::<sqlx::Sqlite, FileRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {FILE_COLUMNS} FROM proj_file_scopes \
             WHERE chat_id = ? AND file_id IN ({placeholders})"
        )))
        .bind(chat.to_string());
        for file in chunk {
            query = query.bind(file.to_string());
        }
        for row in query.fetch_all(&mut *connection).await? {
            let view = row.into_view()?;
            files.insert(view.id, view);
        }
    }
    Ok(files)
}

async fn read_compaction(
    connection: &mut SqliteConnection,
    chat: Id,
    thread: Option<Id>,
    bot: Id,
) -> Result<Option<crate::state::CompactionView>, StoreError> {
    let thread_key = thread.map(|id| id.to_string()).unwrap_or_default();
    let row = sqlx::query_as::<sqlx::Sqlite, CompactionRow>(sqlx::AssertSqlSafe(
        "SELECT chat_id, thread_id, thread_key, bot_id, up_to_seq, summary, seq \
         FROM proj_compactions \
         WHERE chat_id = ? AND thread_key = ? AND bot_id = ? LIMIT 1",
    ))
    .bind(chat.to_string())
    .bind(&thread_key)
    .bind(bot.to_string())
    .fetch_optional(&mut *connection)
    .await?;
    row.map(CompactionRow::into_view).transpose()
}

async fn read_questions_in(
    connection: &mut SqliteConnection,
    chat: Id,
) -> Result<Vec<crate::state::QuestionView>, StoreError> {
    let rows = sqlx::query_as::<sqlx::Sqlite, QuestionReadRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {QUESTION_COLUMNS} FROM proj_questions WHERE chat_id = ? ORDER BY seq ASC"
    )))
    .bind(chat.to_string())
    .fetch_all(&mut *connection)
    .await?;
    rows.into_iter().map(QuestionReadRow::into_view).collect()
}

async fn read_question(
    connection: &mut SqliteConnection,
    question: Id,
) -> Result<Option<crate::state::QuestionView>, StoreError> {
    let row = sqlx::query_as::<sqlx::Sqlite, QuestionReadRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {QUESTION_COLUMNS} FROM proj_questions WHERE question_id = ? LIMIT 1"
    )))
    .bind(question.to_string())
    .fetch_optional(&mut *connection)
    .await?;
    row.map(QuestionReadRow::into_view).transpose()
}

async fn read_approval(
    connection: &mut SqliteConnection,
    approval: Id,
) -> Result<Option<crate::state::ApprovalView>, StoreError> {
    let row: Option<String> =
        sqlx::query_scalar("SELECT card_json FROM proj_approvals WHERE approval_id = ? LIMIT 1")
            .bind(approval.to_string())
            .fetch_optional(&mut *connection)
            .await?;
    row.map(|json| {
        let dto: crate::entities::ApprovalCardDto = serde_json::from_str(&json)
            .map_err(|error| corrupt(format!("invalid approval card json: {error}")))?;
        Ok(crate::state::ApprovalView::from(dto))
    })
    .transpose()
}

async fn read_bot_affected_groups(
    connection: &mut SqliteConnection,
    bot: Id,
) -> Result<Vec<Id>, StoreError> {
    let bot_id = bot.to_string();
    let author = serde_json::to_string(&Author::Bot(bot))
        .map_err(|error| corrupt(format!("invalid bot author json: {error}")))?;
    let mut groups = std::collections::BTreeSet::new();
    let activity: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT group_id FROM proj_group_bot_activity WHERE bot_id = ?",
    )
    .bind(&bot_id)
    .fetch_all(&mut *connection)
    .await?;
    for group in activity {
        groups.insert(required_id(group)?);
    }
    let authored_messages: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT chat_id FROM proj_messages WHERE author = ?")
            .bind(&author)
            .fetch_all(&mut *connection)
            .await?;
    for chat in authored_messages {
        groups.insert(required_id(chat)?);
    }
    let handoff_like = format!("%{bot_id}%");
    let handoffs: Vec<(String, String)> = sqlx::query_as(
        "SELECT chat_id, handoff_json FROM proj_messages \
         WHERE handoff_json IS NOT NULL AND handoff_json LIKE ?",
    )
    .bind(&handoff_like)
    .fetch_all(&mut *connection)
    .await?;
    for (chat, handoff_json) in handoffs {
        let handoff: neha::record::Handoff = serde_json::from_str(&handoff_json)
            .map_err(|error| corrupt(format!("invalid message handoff json: {error}")))?;
        if handoff.path.contains(&bot) {
            groups.insert(required_id(chat)?);
        }
    }
    let authored_files: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT chat_id FROM proj_file_scopes WHERE author = ?")
            .bind(&author)
            .fetch_all(&mut *connection)
            .await?;
    for chat in authored_files {
        groups.insert(required_id(chat)?);
    }
    Ok(groups.into_iter().collect())
}

async fn read_standing_history(
    connection: &mut SqliteConnection,
    work: Id,
    limit: usize,
) -> Result<Option<Vec<crate::state::StandingWorkFireView>>, StoreError> {
    let legacy: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM proj_standing_firings WHERE work_id = ? AND seq IS NULL",
    )
    .bind(work.to_string())
    .fetch_one(&mut *connection)
    .await?;
    if legacy != 0 {
        return Ok(None);
    }
    let limit = read_limit(Some(limit))?.expect("a Standing Work history limit");
    let rows = sqlx::query_as::<sqlx::Sqlite, StandingHistoryRow>(sqlx::AssertSqlSafe(
        "SELECT scheduled_at, fired_at, outcome_json, run_status, run_error \
         FROM proj_standing_firings WHERE work_id = ? \
         ORDER BY seq DESC, fired_at DESC, scheduled_at DESC LIMIT ?",
    ))
    .bind(work.to_string())
    .bind(limit)
    .fetch_all(&mut *connection)
    .await?;
    rows.into_iter()
        .map(|row| row.into_view())
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

async fn read_standing_baseline(
    connection: &mut SqliteConnection,
    request: StandingBaselineRequest,
) -> Result<Option<neha_computer::ShellOutput>, StoreError> {
    if request.comparable_identity().is_none() {
        return Ok(None);
    }
    let scheduled_at = request.scheduled_at.as_microseconds();
    let rows = sqlx::query(
        "SELECT run_id, actions_json, standing_command, standing_interval, \
         standing_generation, standing_manual FROM proj_runs \
         WHERE standing_work_id = ? AND run_id <> ? AND quiet = 1 \
            AND status IN ('succeeded', 'failed') \
             AND (standing_scheduled_at < ? \
                  OR (standing_scheduled_at = ? AND seq < ?)) \
         ORDER BY standing_scheduled_at DESC, seq DESC",
    )
    .bind(request.work.to_string())
    .bind(request.current_run.to_string())
    .bind(scheduled_at)
    .bind(scheduled_at)
    .bind(request.seq.as_i64())
    .fetch_all(&mut *connection)
    .await?;
    let outcomes: Vec<String> =
        sqlx::query_scalar("SELECT outcome_json FROM proj_standing_firings WHERE work_id = ?")
            .bind(request.work.to_string())
            .fetch_all(&mut *connection)
            .await?;
    let mut candidates = Vec::with_capacity(rows.len());
    for row in rows {
        let (
            Ok(run_id),
            Ok(actions_json),
            Ok(standing_command),
            Ok(standing_interval),
            Ok(standing_generation),
            Ok(standing_manual),
        ) = (
            row.try_get::<String, _>("run_id"),
            row.try_get::<String, _>("actions_json"),
            row.try_get::<Option<String>, _>("standing_command"),
            row.try_get::<Option<i64>, _>("standing_interval"),
            row.try_get::<Option<i64>, _>("standing_generation"),
            row.try_get::<Option<i64>, _>("standing_manual"),
        )
        else {
            return Ok(None);
        };
        candidates.push(StandingBaselineCandidateRow {
            run_id,
            actions_json,
            standing_command,
            standing_interval,
            standing_generation,
            standing_manual,
        });
    }
    Ok(standing_baseline_from_rows(candidates, outcomes, &request))
}

async fn search_sqlite_messages(
    connection: &mut SqliteConnection,
    search: MessageSearch,
) -> Result<Vec<MessageView>, StoreError> {
    if search.chats.is_empty() || search.limit == 0 {
        return Ok(Vec::new());
    }
    let limit = read_limit(Some(search.limit))?.expect("a nonzero search limit");
    let use_fts = search.query.chars().count() >= 3;
    let mut rows = Vec::new();
    // One indexed Conversation scan at a time keeps ORDER BY seq DESC on
    // (chat_id, seq DESC); a multi-Chat ORDER BY would need a temporary sort.
    for chat in search.chats {
        let mut sql = if use_fts {
            format!(
                "SELECT {MESSAGE_COLUMNS} FROM proj_messages \
                 WHERE rowid IN (SELECT rowid FROM proj_messages_fts \
                                 WHERE proj_messages_fts MATCH ?) \
                 AND instr(text_folded, ?) > 0 AND chat_id = ?"
            )
        } else {
            format!(
                "SELECT {MESSAGE_COLUMNS} FROM proj_messages \
                 WHERE chat_id = ? AND instr(text_folded, ?) > 0"
            )
        };
        if search.files_only {
            sql.push_str(" AND file_id IS NOT NULL");
        }
        if search.since.is_some() {
            sql.push_str(" AND at >= ?");
        }
        if search.until.is_some() {
            sql.push_str(" AND at <= ?");
        }
        sql.push_str(" ORDER BY seq DESC LIMIT ?");
        let mut query = if use_fts {
            sqlx::query_as::<sqlx::Sqlite, MessageRow>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(sqlite_fts_query(&search.query))
                .bind(&search.query)
                .bind(chat.to_string())
        } else {
            sqlx::query_as::<sqlx::Sqlite, MessageRow>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(chat.to_string())
                .bind(&search.query)
        };
        if let Some(since) = search.since {
            query = query.bind(since.as_microseconds());
        }
        if let Some(until) = search.until {
            query = query.bind(until.as_microseconds());
        }
        rows.extend(query.bind(limit).fetch_all(&mut *connection).await?);
    }
    rows.sort_by_key(|row| std::cmp::Reverse(row.seq));
    rows.truncate(search.limit);
    rows.into_iter()
        .map(|row| row.into_view())
        .collect::<Result<_, _>>()
}

async fn search_sqlite_files(
    connection: &mut SqliteConnection,
    search: FileSearch,
) -> Result<Vec<FileSearchMatch>, StoreError> {
    if search.chats.is_empty() || search.limit == 0 {
        return Ok(Vec::new());
    }
    let limit = read_limit(Some(search.limit))?.expect("a nonzero search limit");
    let pattern = search_like_pattern(&search.query);
    let mut rows = Vec::new();
    for chat in search.chats {
        let mut sql = format!(
            "SELECT {FILE_COLUMNS}, \
             (SELECT message_id FROM proj_messages \
              WHERE chat_id = proj_files.chat_id AND file_id = proj_files.file_id \
              ORDER BY seq ASC LIMIT 1) AS carrier_message_id \
             FROM proj_files WHERE chat_id = ? AND name_folded LIKE ? ESCAPE '\\'"
        );
        if search.since.is_some() {
            sql.push_str(" AND at >= ?");
        }
        if search.until.is_some() {
            sql.push_str(" AND at <= ?");
        }
        sql.push_str(" ORDER BY seq DESC LIMIT ?");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(chat.to_string())
            .bind(&pattern);
        if let Some(since) = search.since {
            query = query.bind(since.as_microseconds());
        }
        if let Some(until) = search.until {
            query = query.bind(until.as_microseconds());
        }
        let candidates = query.bind(limit).fetch_all(&mut *connection).await?;
        for candidate in candidates {
            let carrier: Option<String> = candidate.try_get("carrier_message_id")?;
            rows.push((FileRow::from_row(&candidate)?, carrier));
        }
    }
    rows.sort_by_key(|(file, _)| std::cmp::Reverse(file.seq));
    rows.truncate(search.limit);
    let carrier_ids = rows
        .iter()
        .filter_map(|(_, carrier)| carrier.as_deref())
        .collect::<Vec<_>>();
    let mut carriers = HashMap::new();
    if !carrier_ids.is_empty() {
        let placeholders = std::iter::repeat_n("?", carrier_ids.len())
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = sqlx::query_as::<sqlx::Sqlite, MessageRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {MESSAGE_COLUMNS} FROM proj_messages WHERE message_id IN ({placeholders})"
        )));
        for carrier in carrier_ids {
            query = query.bind(carrier);
        }
        for row in query.fetch_all(&mut *connection).await? {
            let message = row.into_view()?;
            carriers.insert(message.id.to_string(), message);
        }
    }
    rows.into_iter()
        .map(|(file, carrier)| {
            Ok(FileSearchMatch {
                file: file.into_view()?,
                carrier: carrier.and_then(|id| carriers.remove(&id)),
            })
        })
        .collect::<Result<Vec<_>, StoreError>>()
}

/// Searches one Conversation's projection rows for every folded word.
///
/// A Message matches when its own text holds every word, or when the File it
/// carried does. The File branch joins the carrier's row, so one ORDER BY and
/// one LIMIT cover both and a page never skips a carrier.
async fn search_sqlite_history(
    connection: &mut SqliteConnection,
    request: HistorySearchRequest,
) -> Result<Vec<MessageView>, StoreError> {
    let limit = read_limit(Some(request.limit))?.expect("a history search limit");
    // One trigram phrase prefilters the rows before the exact per-word
    // `instr` checks; a word shorter than three characters cannot be a
    // trigram and is left to `instr` alone.
    let fts_term = request
        .terms
        .iter()
        .filter(|term| term.chars().count() >= 3)
        .max_by_key(|term| term.chars().count());
    let mut sql = format!("SELECT {MESSAGE_COLUMNS} FROM proj_messages WHERE chat_id = ?");
    if !request.terms.is_empty() {
        sql.push_str(" AND ((");
        if fts_term.is_some() {
            sql.push_str(
                "rowid IN (SELECT rowid FROM proj_messages_fts \
                 WHERE proj_messages_fts MATCH ? AND chat_id = ?) AND ",
            );
        }
        for index in 0..request.terms.len() {
            if index > 0 {
                sql.push_str(" AND ");
            }
            sql.push_str("instr(text_folded, ?) > 0");
        }
        sql.push_str(
            ") OR (proj_messages.file_id IS NOT NULL \
             AND EXISTS (SELECT 1 FROM proj_file_scopes f \
             WHERE f.chat_id = proj_messages.chat_id \
             AND f.file_id = proj_messages.file_id",
        );
        for _ in &request.terms {
            sql.push_str(" AND instr(f.name_folded, ?) > 0");
        }
        sql.push_str(")))");
    }
    if request.thread.is_some() {
        sql.push_str(" AND thread_id = ?");
    }
    if let Some(author) = request.author {
        // The tag is one of two SQL constants, never a bound value.
        sql.push_str(&format!(" AND instr(author, '{}') > 0", author.tag()));
    }
    if request.since.is_some() {
        sql.push_str(" AND at >= ?");
    }
    if request.until.is_some() {
        sql.push_str(" AND at <= ?");
    }
    sql.push_str(" AND seq <= ?");
    if request.before_seq.is_some() {
        sql.push_str(" AND seq < ?");
    }
    sql.push_str(" ORDER BY seq DESC LIMIT ?");
    let chat_id = request.chat.to_string();
    let mut query = sqlx::query_as::<sqlx::Sqlite, MessageRow>(sqlx::AssertSqlSafe(sql.as_str()));
    query = query.bind(chat_id.clone());
    if let Some(term) = fts_term {
        query = query.bind(sqlite_fts_query(term)).bind(chat_id);
    }
    for term in &request.terms {
        query = query.bind(term.as_str());
    }
    for term in &request.terms {
        query = query.bind(term.as_str());
    }
    if let Some(thread) = request.thread {
        query = query.bind(thread.to_string());
    }
    if let Some(since) = request.since {
        query = query.bind(since.as_microseconds());
    }
    if let Some(until) = request.until {
        query = query.bind(until.as_microseconds());
    }
    query = query.bind(request.max_seq.as_i64());
    if let Some(before_seq) = request.before_seq {
        query = query.bind(before_seq.as_i64());
    }
    query
        .bind(limit)
        .fetch_all(&mut *connection)
        .await?
        .into_iter()
        .map(|row| row.into_view())
        .collect::<Result<Vec<_>, StoreError>>()
}

/// Reads one Group Thread's activity at or before one cursor.
async fn group_thread_activity_sqlite(
    connection: &mut SqliteConnection,
    request: ThreadActivityRequest,
) -> Result<Vec<ThreadActivity>, StoreError> {
    let bound = request.max_seq.as_i64();
    let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(
        "SELECT m.thread_id, m.seq, m.at, \
                (SELECT COALESCE(SUM(CASE WHEN m3.message_id <> m3.thread_id THEN 1 ELSE 0 END), 0) \
                   FROM proj_messages m3 \
                  WHERE m3.chat_id = m.chat_id AND m3.thread_id = m.thread_id \
                    AND m3.seq <= ?) AS reply_count \
           FROM proj_messages m \
          WHERE m.chat_id = ? AND m.seq <= ? AND m.thread_id IS NOT NULL \
            AND m.seq = (SELECT MAX(m2.seq) FROM proj_messages m2 \
                          WHERE m2.chat_id = m.chat_id AND m2.thread_id = m.thread_id \
                            AND m2.seq <= ?)",
    )
    .bind(bound)
    .bind(request.group.to_string())
    .bind(bound)
    .bind(bound)
    .fetch_all(&mut *connection)
    .await?;

    rows.into_iter()
        .map(|(thread, seq, at, reply_count)| {
            ThreadActivity::from_row(thread, seq, at, reply_count)
        })
        .collect()
}

/// Reads one contiguous window of one Conversation's projection rows.
async fn read_sqlite_history_window(
    connection: &mut SqliteConnection,
    request: HistoryWindowRequest,
) -> Result<Vec<MessageView>, StoreError> {
    if request.limit == 0 {
        return Ok(Vec::new());
    }
    let limit = read_limit(Some(request.limit))?.expect("a history window limit");
    let thread = if request.thread.is_some() {
        " AND thread_id = ?"
    } else {
        ""
    };
    let rows = if let Some(around_seq) = request.around_seq {
        // The centre Message anchors the window: half the rows read at or
        // before it, the rest after it, so the answer stays centred even when
        // one side runs out. A one-Message window still holds the centre.
        let before_count = (request.limit / 2).max(1);
        let after_count = request.limit - before_count;
        let before_sql = format!(
            "SELECT {MESSAGE_COLUMNS} FROM proj_messages WHERE chat_id = ?{thread} \
             AND seq <= ? AND seq <= ? ORDER BY seq DESC LIMIT ?"
        );
        let mut before = bind_sqlite_history_window(&before_sql, &request)
            .bind(around_seq.as_i64())
            .bind(read_limit(Some(before_count))?.expect("a nonzero history window half"))
            .fetch_all(&mut *connection)
            .await?;
        before.reverse();
        let mut rows = before;
        if after_count > 0 {
            let after_sql = format!(
                "SELECT {MESSAGE_COLUMNS} FROM proj_messages WHERE chat_id = ?{thread} \
                 AND seq <= ? AND seq > ? ORDER BY seq ASC LIMIT ?"
            );
            let after = bind_sqlite_history_window(&after_sql, &request)
                .bind(around_seq.as_i64())
                .bind(read_limit(Some(after_count))?.expect("a history window half fits the limit"))
                .fetch_all(&mut *connection)
                .await?;
            rows.extend(after);
        }
        rows.sort_by_key(|row| row.seq);
        rows.truncate(request.limit);
        rows
    } else if let Some(after_seq) = request.after_seq {
        let mut sql = format!(
            "SELECT {MESSAGE_COLUMNS} FROM proj_messages WHERE chat_id = ?{thread} \
             AND seq <= ? AND seq > ?"
        );
        if request.before_seq.is_some() {
            sql.push_str(" AND seq < ?");
        }
        sql.push_str(" ORDER BY seq ASC LIMIT ?");
        let mut query = bind_sqlite_history_window(&sql, &request).bind(after_seq.as_i64());
        if let Some(before_seq) = request.before_seq {
            query = query.bind(before_seq.as_i64());
        }
        query.bind(limit).fetch_all(&mut *connection).await?
    } else {
        // The newest Messages are read newest first and reversed into the
        // ascending order every window answer uses.
        let sql = if request.before_seq.is_some() {
            format!(
                "SELECT {MESSAGE_COLUMNS} FROM proj_messages WHERE chat_id = ?{thread} \
                 AND seq <= ? AND seq < ? ORDER BY seq DESC LIMIT ?"
            )
        } else {
            format!(
                "SELECT {MESSAGE_COLUMNS} FROM proj_messages WHERE chat_id = ?{thread} \
                 AND seq <= ? ORDER BY seq DESC LIMIT ?"
            )
        };
        let mut query = bind_sqlite_history_window(&sql, &request);
        if let Some(before_seq) = request.before_seq {
            query = query.bind(before_seq.as_i64());
        }
        let mut rows = query.bind(limit).fetch_all(&mut *connection).await?;
        rows.reverse();
        rows
    };
    rows.into_iter()
        .map(|row| row.into_view())
        .collect::<Result<Vec<_>, StoreError>>()
}

/// Binds the Conversation, Thread, and Run cutoff every window query shares.
fn bind_sqlite_history_window<'a>(
    sql: &'a str,
    request: &HistoryWindowRequest,
) -> sqlx::query::QueryAs<'a, sqlx::Sqlite, MessageRow, sqlx::sqlite::SqliteArguments> {
    let mut query = sqlx::query_as::<sqlx::Sqlite, MessageRow>(sqlx::AssertSqlSafe(sql));
    query = query.bind(request.chat.to_string());
    if let Some(thread) = request.thread {
        query = query.bind(thread.to_string());
    }
    query.bind(request.max_seq.as_i64())
}

/// Reads one event page without opening a writer or migrating the database.
pub(crate) async fn read_events_from(
    connection: &mut SqliteConnection,
    cursor: Seq,
    limit: usize,
) -> Result<EventPage, StoreError> {
    let page = read_raw_events_from(connection, cursor, limit).await?;
    Ok(EventPage {
        events: page
            .events
            .into_iter()
            .filter_map(|raw| raw.event)
            .collect(),
        next: page.next,
    })
}

/// Reads every physical record row, retaining unknown presentation kinds as
/// `None` so rebuild can validate sequence continuity before skipping them.
pub(crate) async fn read_raw_events_from(
    connection: &mut SqliteConnection,
    cursor: Seq,
    limit: usize,
) -> Result<RawEventPage, StoreError> {
    let limit = i64::try_from(limit.max(1)).unwrap_or(i64::MAX);
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{EVENTS} WHERE seq > ? ORDER BY seq LIMIT ?"
    )))
    .bind(cursor.as_i64())
    .bind(limit)
    .fetch_all(&mut *connection)
    .await?;

    let mut events = Vec::with_capacity(rows.len());
    let mut next = cursor;
    for row in &rows {
        let seq = Seq::from_i64(row.try_get("seq")?).ok_or_else(|| corrupt("negative seq"))?;
        let event = decode_event(row)?;
        events.push(RawEvent { seq, event });
        next = seq;
    }

    Ok(RawEventPage { events, next })
}

fn parse_id(text: Option<String>) -> Result<Option<Id>, StoreError> {
    text.map(|text| text.parse().map_err(|_| corrupt("id is not a UUID")))
        .transpose()
}

fn required_id(text: String) -> Result<Id, StoreError> {
    text.parse().map_err(|_| corrupt("id is not a UUID"))
}

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

impl SqliteStore {
    async fn record_usage_inner(
        &self,
        row: crate::store::rows::UsageRecordRow,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::RecordUsage {
                row: Box::new(row),
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    async fn usage_records_inner(
        &self,
        acting_user: Option<Id>,
        since_micros: Option<i64>,
        exclude_personal: bool,
    ) -> Result<Vec<crate::store::rows::UsageRecordRow>, StoreError> {
        let mut sql = String::from(
            "SELECT id, idempotency_key, created_at, month_key, day_key, acting_user_id, \
             bot_id, bot_name, run_id, call_kind, provider_scope, provider_id, provider_name, \
             model_name, uncached_input, cache_read, cache_write, output, reasoning, \
             cost_micro_usd, cache_savings_micro_usd, pricing_status, deployment_synced \
             FROM usage_records WHERE 1 = 1",
        );
        if acting_user.is_some() {
            sql.push_str(" AND acting_user_id = ?");
        }
        if since_micros.is_some() {
            sql.push_str(" AND created_at >= ?");
        }
        if exclude_personal {
            sql.push_str(" AND provider_scope IN ('space', 'deployment')");
        }
        sql.push_str(" ORDER BY created_at ASC, id ASC");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        if let Some(user) = acting_user {
            query = query.bind(user.to_string());
        }
        if let Some(since) = since_micros {
            query = query.bind(since);
        }
        let rows = query.fetch_all(&self.reader).await?;
        rows.into_iter().map(|row| decode_usage_row(&row)).collect()
    }

    async fn member_month_space_spend_inner(
        &self,
        user: Id,
        month_key: String,
    ) -> Result<u64, StoreError> {
        let total: i64 = sqlx::query_scalar(
            "SELECT \
                 COALESCE((SELECT SUM(cost_micro_usd) FROM usage_records \
                     WHERE month_key = ? AND acting_user_id = ? \
                     AND provider_scope IN ('space', 'deployment')), 0) \
               + COALESCE((SELECT SUM(cost_micro_usd) FROM compute_usage_records \
                     WHERE month_key = ? AND owner_user_id = ?), 0)",
        )
        .bind(&month_key)
        .bind(user.to_string())
        .bind(&month_key)
        .bind(user.to_string())
        .fetch_one(&self.reader)
        .await?;
        Ok(u64::try_from(total.max(0)).unwrap_or(0))
    }

    async fn all_members_month_space_spend_inner(
        &self,
        month_key: String,
    ) -> Result<HashMap<Id, u64>, StoreError> {
        let mut totals: HashMap<Id, u64> = HashMap::new();
        let rows = sqlx::query(
            "SELECT acting_user_id, COALESCE(SUM(cost_micro_usd), 0) AS total \
             FROM usage_records \
             WHERE month_key = ? AND provider_scope IN ('space', 'deployment') \
             GROUP BY acting_user_id",
        )
        .bind(&month_key)
        .fetch_all(&self.reader)
        .await?;
        for row in rows {
            let user_text: String = row.try_get("acting_user_id")?;
            let user = user_text
                .parse::<Id>()
                .map_err(|_| corrupt("usage acting_user_id"))?;
            let total: i64 = row.try_get("total")?;
            totals.insert(user, u64::try_from(total.max(0)).unwrap_or(0));
        }
        let compute_rows = sqlx::query(
            "SELECT owner_user_id, COALESCE(SUM(cost_micro_usd), 0) AS total \
             FROM compute_usage_records WHERE month_key = ? GROUP BY owner_user_id",
        )
        .bind(&month_key)
        .fetch_all(&self.reader)
        .await?;
        for row in compute_rows {
            let user_text: String = row.try_get("owner_user_id")?;
            let user = user_text
                .parse::<Id>()
                .map_err(|_| corrupt("compute usage owner_user_id"))?;
            let total: i64 = row.try_get("total")?;
            let total = u64::try_from(total.max(0)).unwrap_or(0);
            let entry = totals.entry(user).or_default();
            *entry = entry.saturating_add(total);
        }
        Ok(totals)
    }

    async fn run_costs_inner(
        &self,
        runs: Vec<Id>,
    ) -> Result<HashMap<Id, crate::store::rows::RunCostTotals>, StoreError> {
        let mut totals = HashMap::new();
        for batch in runs.chunks(500) {
            let placeholders = std::iter::repeat_n("?", batch.len())
                .collect::<Vec<_>>()
                .join(",");
            let mut query = sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT run_id, COALESCE(SUM(cost_micro_usd), 0) AS cost, \
                 COALESCE(SUM(cache_savings_micro_usd), 0) AS savings, \
                 SUM(CASE WHEN pricing_status = 'unpriced' THEN 1 ELSE 0 END) AS unpriced, \
                 MIN(provider_scope) AS scope \
                 FROM usage_records WHERE run_id IN ({placeholders}) GROUP BY run_id"
            )));
            for run in batch {
                query = query.bind(run.to_string());
            }
            for row in query.fetch_all(&self.reader).await? {
                let run_text: String = row.try_get("run_id")?;
                let run = run_text
                    .parse::<Id>()
                    .map_err(|_| corrupt("usage run_id"))?;
                let cost: i64 = row.try_get("cost")?;
                let savings: i64 = row.try_get("savings")?;
                let unpriced: i64 = row.try_get("unpriced")?;
                let scope_text: Option<String> = row.try_get("scope")?;
                totals.insert(
                    run,
                    crate::store::rows::RunCostTotals {
                        cost_micro_usd: u64::try_from(cost.max(0)).unwrap_or(0),
                        cache_savings_micro_usd: u64::try_from(savings.max(0)).unwrap_or(0),
                        unpriced_calls: u64::try_from(unpriced.max(0)).unwrap_or(0),
                        provider_scope: scope_text
                            .as_deref()
                            .and_then(neha::usage::ProviderScope::parse),
                    },
                );
            }
        }
        Ok(totals)
    }

    async fn quota_policy_inner(
        &self,
    ) -> Result<crate::store::rows::StoredQuotaPolicy, StoreError> {
        let row = sqlx::query(
            "SELECT default_monthly_limit_micro_usd, default_deployment_model, updated_at, updated_by \
             FROM space_quota_policy WHERE policy_key = 'default'",
        )
        .fetch_optional(&self.reader)
        .await?;
        let Some(row) = row else {
            return Ok(crate::store::rows::StoredQuotaPolicy::default());
        };
        let limit: Option<i64> = row.try_get("default_monthly_limit_micro_usd")?;
        let dep_model: Option<String> = row.try_get("default_deployment_model")?;
        let updated_at: i64 = row.try_get("updated_at")?;
        let updated_by: Option<String> = row.try_get("updated_by")?;
        Ok(crate::store::rows::StoredQuotaPolicy {
            default_monthly_limit_micro_usd: limit.and_then(|v| u64::try_from(v).ok()),
            default_deployment_model: dep_model
                .map(|s| s.parse::<Id>())
                .transpose()
                .map_err(|_| corrupt("quota default_deployment_model"))?,
            updated_at,
            updated_by: updated_by
                .map(|s| s.parse::<Id>())
                .transpose()
                .map_err(|_| corrupt("quota updated_by"))?,
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn set_quota_policy_inner(
        &self,
        policy: crate::store::rows::StoredQuotaPolicy,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::SetQuotaPolicy { policy, reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    async fn set_quota_policy_with_command_inner(
        &self,
        write: QuotaPolicyWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> Result<Option<CommandRecord>, StoreError> {
        #[cfg(feature = "test-support")]
        let refuse_before_commit =
            if let Ok(mut refused) = self.refused_appends_before_commit.lock() {
                refused
                    .iter()
                    .position(|prefix| fingerprint.starts_with(prefix.as_str()))
                    .map(|index| refused.remove(index))
                    .is_some()
            } else {
                false
            };
        #[cfg(not(feature = "test-support"))]
        let refuse_before_commit = false;
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::SetQuotaPolicyWithCommand {
                write,
                command,
                fingerprint,
                result,
                refuse_before_commit,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    async fn member_quotas_inner(
        &self,
    ) -> Result<Vec<crate::store::rows::StoredMemberQuota>, StoreError> {
        let rows = sqlx::query(
            "SELECT user_id, mode, monthly_limit_micro_usd, updated_at, updated_by \
             FROM space_member_quotas ORDER BY user_id ASC",
        )
        .fetch_all(&self.reader)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let user_text: String = row.try_get("user_id")?;
            let mode_text: String = row.try_get("mode")?;
            let limit: Option<i64> = row.try_get("monthly_limit_micro_usd")?;
            let updated_at: i64 = row.try_get("updated_at")?;
            let updated_by_text: String = row.try_get("updated_by")?;
            let mode = match mode_text.as_str() {
                "unlimited" => neha::surface::MemberQuotaMode::Unlimited,
                "custom" => neha::surface::MemberQuotaMode::Custom,
                _ => neha::surface::MemberQuotaMode::Default,
            };
            out.push(crate::store::rows::StoredMemberQuota {
                user_id: user_text
                    .parse::<Id>()
                    .map_err(|_| corrupt("member quota user_id"))?,
                mode,
                monthly_limit_micro_usd: limit.and_then(|v| u64::try_from(v).ok()),
                updated_at,
                updated_by: updated_by_text
                    .parse::<Id>()
                    .map_err(|_| corrupt("member quota updated_by"))?,
            });
        }
        Ok(out)
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn set_member_quota_inner(
        &self,
        quota: crate::store::rows::StoredMemberQuota,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::SetMemberQuota { quota, reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn delete_member_quota_inner(&self, user: Id) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::DeleteMemberQuota { user, reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    async fn set_member_quota_with_command_inner(
        &self,
        write: MemberQuotaWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> Result<Option<CommandRecord>, StoreError> {
        #[cfg(feature = "test-support")]
        let refuse_before_commit =
            if let Ok(mut refused) = self.refused_appends_before_commit.lock() {
                refused
                    .iter()
                    .position(|prefix| fingerprint.starts_with(prefix.as_str()))
                    .map(|index| refused.remove(index))
                    .is_some()
            } else {
                false
            };
        #[cfg(not(feature = "test-support"))]
        let refuse_before_commit = false;
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::SetMemberQuotaWithCommand {
                write,
                command,
                fingerprint,
                result,
                refuse_before_commit,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    async fn unsynced_deployment_usage_inner(
        &self,
    ) -> Result<Vec<crate::store::rows::UsageRecordRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, idempotency_key, created_at, month_key, day_key, acting_user_id, \
             bot_id, bot_name, run_id, call_kind, provider_scope, provider_id, provider_name, \
             model_name, uncached_input, cache_read, cache_write, output, reasoning, \
             cost_micro_usd, cache_savings_micro_usd, pricing_status, deployment_synced \
             FROM usage_records INDEXED BY usage_records_unsynced_deployment \
             WHERE provider_scope = 'deployment' AND deployment_synced = 0 \
             ORDER BY created_at ASC",
        )
        .fetch_all(&self.reader)
        .await?;
        rows.into_iter().map(|row| decode_usage_row(&row)).collect()
    }

    async fn unsynced_deployment_spend_micro_usd_inner(&self) -> Result<u64, StoreError> {
        let total: i64 = sqlx::query_scalar(
            "SELECT \
                 COALESCE((SELECT SUM(cost_micro_usd) \
                     FROM usage_records INDEXED BY usage_records_unsynced_deployment \
                     WHERE provider_scope = 'deployment' AND deployment_synced = 0), 0) \
               + COALESCE((SELECT SUM(cost_micro_usd) \
                     FROM compute_usage_records INDEXED BY compute_usage_unsynced_deployment \
                     WHERE billing_scope = 'deployment' AND deployment_synced = 0), 0)",
        )
        .fetch_one(&self.reader)
        .await?;
        Ok(u64::try_from(total.max(0)).unwrap_or(0))
    }

    async fn unsynced_deployment_pending_inner(&self) -> Result<bool, StoreError> {
        let pending: i64 = sqlx::query_scalar(
            "SELECT \
                 EXISTS(SELECT 1 FROM usage_records \
                     INDEXED BY usage_records_unsynced_deployment \
                     WHERE provider_scope = 'deployment' AND deployment_synced = 0) \
               OR EXISTS(SELECT 1 FROM compute_usage_records \
                     INDEXED BY compute_usage_unsynced_deployment \
                     WHERE billing_scope = 'deployment' AND deployment_synced = 0)",
        )
        .fetch_one(&self.reader)
        .await?;
        Ok(pending != 0)
    }

    async fn mark_deployment_usage_synced_inner(&self, id: Id) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::MarkDeploymentUsageSynced { id, reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    async fn record_compute_usage_inner(
        &self,
        row: crate::store::rows::ComputeUsageRecordRow,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::RecordComputeUsage {
                row: Box::new(row),
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    async fn compute_usage_records_inner(
        &self,
        since: Option<i64>,
        owner: Option<Id>,
    ) -> Result<Vec<crate::store::rows::ComputeUsageRecordRow>, StoreError> {
        let mut sql = String::from(
            "SELECT id, idempotency_key, created_at, month_key, day_key, owner_user_id, \
             computer_id, computer_name, is_default, session_id, slice_index, \
             duration_seconds, billing_scope, rate_micro_usd_per_hour, cost_micro_usd, \
             deployment_synced FROM compute_usage_records WHERE 1 = 1",
        );
        if since.is_some() {
            sql.push_str(" AND created_at >= ?");
        }
        if owner.is_some() {
            sql.push_str(" AND owner_user_id = ?");
        }
        sql.push_str(" ORDER BY created_at ASC, id ASC");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        if let Some(since) = since {
            query = query.bind(since);
        }
        if let Some(owner) = owner {
            query = query.bind(owner.to_string());
        }
        let rows = query.fetch_all(&self.reader).await?;
        rows.into_iter()
            .map(|row| decode_sqlite_compute_usage_row(&row))
            .collect()
    }

    async fn unsynced_compute_usage_inner(
        &self,
    ) -> Result<Vec<crate::store::rows::ComputeUsageRecordRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, idempotency_key, created_at, month_key, day_key, owner_user_id, \
             computer_id, computer_name, is_default, session_id, slice_index, \
             duration_seconds, billing_scope, rate_micro_usd_per_hour, cost_micro_usd, \
             deployment_synced FROM compute_usage_records \
             INDEXED BY compute_usage_unsynced_deployment \
             WHERE billing_scope = 'deployment' AND deployment_synced = 0 \
             ORDER BY created_at ASC",
        )
        .fetch_all(&self.reader)
        .await?;
        rows.into_iter()
            .map(|row| decode_sqlite_compute_usage_row(&row))
            .collect()
    }

    async fn mark_compute_usage_synced_inner(&self, id: Id) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::MarkComputeUsageSynced { id, reply })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }
}

async fn sqlite_record_usage(
    connection: &mut SqliteConnection,
    row: crate::store::rows::UsageRecordRow,
) -> Result<(), StoreError> {
    let mut tx = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query(
        "INSERT INTO usage_records (\
         id, idempotency_key, created_at, month_key, day_key, acting_user_id, \
         bot_id, bot_name, run_id, call_kind, provider_scope, provider_id, provider_name, \
         model_name, uncached_input, cache_read, cache_write, output, reasoning, \
         cost_micro_usd, cache_savings_micro_usd, pricing_status, deployment_synced\
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(idempotency_key) DO NOTHING",
    )
    .bind(row.id.to_string())
    .bind(&row.idempotency_key)
    .bind(row.created_at)
    .bind(&row.month_key)
    .bind(&row.day_key)
    .bind(row.acting_user_id.to_string())
    .bind(row.bot_id.map(|id| id.to_string()))
    .bind(row.bot_name.as_deref())
    .bind(row.run_id.map(|id| id.to_string()))
    .bind(row.call_kind.as_str())
    .bind(row.provider_scope.as_str())
    .bind(row.provider_id.to_string())
    .bind(&row.provider_name)
    .bind(&row.model_name)
    .bind(i64::try_from(row.usage.uncached_input).unwrap_or(i64::MAX))
    .bind(i64::try_from(row.usage.cache_read).unwrap_or(i64::MAX))
    .bind(i64::try_from(row.usage.cache_write).unwrap_or(i64::MAX))
    .bind(i64::try_from(row.usage.output).unwrap_or(i64::MAX))
    .bind(i64::try_from(row.usage.reasoning).unwrap_or(i64::MAX))
    .bind(i64::try_from(row.cost_micro_usd).unwrap_or(i64::MAX))
    .bind(i64::try_from(row.cache_savings_micro_usd).unwrap_or(i64::MAX))
    .bind(row.pricing_status.as_str())
    .bind(i64::from(row.deployment_synced))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn sqlite_record_compute_usage(
    connection: &mut SqliteConnection,
    row: crate::store::rows::ComputeUsageRecordRow,
) -> Result<(), StoreError> {
    let mut tx = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query(
        "INSERT INTO compute_usage_records (\
         id, idempotency_key, created_at, month_key, day_key, owner_user_id, \
         computer_id, computer_name, is_default, session_id, slice_index, \
         duration_seconds, billing_scope, rate_micro_usd_per_hour, cost_micro_usd, \
         deployment_synced\
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(idempotency_key) DO NOTHING",
    )
    .bind(row.id.to_string())
    .bind(&row.idempotency_key)
    .bind(row.created_at)
    .bind(&row.month_key)
    .bind(&row.day_key)
    .bind(row.owner_user_id.to_string())
    .bind(row.computer_id.to_string())
    .bind(&row.computer_name)
    .bind(i64::from(row.is_default))
    .bind(&row.session_id)
    .bind(i64::try_from(row.slice_index).unwrap_or(i64::MAX))
    .bind(i64::try_from(row.duration_seconds).unwrap_or(i64::MAX))
    .bind(row.billing_scope.as_str())
    .bind(i64::try_from(row.rate_micro_usd_per_hour).unwrap_or(i64::MAX))
    .bind(i64::try_from(row.cost_micro_usd).unwrap_or(i64::MAX))
    .bind(i64::from(row.deployment_synced))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn apply_sqlite_quota_policy_write(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    write: QuotaPolicyWrite,
) -> Result<(), StoreError> {
    match write {
        QuotaPolicyWrite::ClearDefaultDeploymentModel {
            updated_at,
            updated_by,
        } => {
            sqlx::query(
                "UPDATE space_quota_policy \
                 SET default_deployment_model = NULL, updated_at = ?, updated_by = ? \
                 WHERE policy_key = 'default' AND default_deployment_model IS NOT NULL",
            )
            .bind(updated_at)
            .bind(updated_by.map(|id| id.to_string()))
            .execute(&mut **tx)
            .await?;
        }
        QuotaPolicyWrite::SetDefaultDeploymentModel {
            model,
            updated_at,
            updated_by,
        } => {
            sqlx::query(
                "INSERT INTO space_quota_policy (\
                 policy_key, default_monthly_limit_micro_usd, default_deployment_model, updated_at, updated_by\
                 ) VALUES ('default', NULL, ?, ?, ?) \
                 ON CONFLICT(policy_key) DO UPDATE SET \
                 default_deployment_model = excluded.default_deployment_model, \
                 updated_at = excluded.updated_at, \
                 updated_by = excluded.updated_by",
            )
            .bind(model.to_string())
            .bind(updated_at)
            .bind(updated_by.map(|id| id.to_string()))
            .execute(&mut **tx)
            .await?;
        }
        QuotaPolicyWrite::SetDefaultMonthlyLimit {
            monthly_limit_micro_usd,
            updated_at,
            updated_by,
        } => {
            sqlx::query(
                "INSERT INTO space_quota_policy (\
                 policy_key, default_monthly_limit_micro_usd, default_deployment_model, updated_at, updated_by\
                 ) VALUES ('default', ?, NULL, ?, ?) \
                 ON CONFLICT(policy_key) DO UPDATE SET \
                 default_monthly_limit_micro_usd = excluded.default_monthly_limit_micro_usd, \
                 updated_at = excluded.updated_at, \
                 updated_by = excluded.updated_by",
            )
            .bind(monthly_limit_micro_usd.map(|v| i64::try_from(v).unwrap_or(i64::MAX)))
            .bind(updated_at)
            .bind(updated_by.map(|id| id.to_string()))
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

async fn apply_sqlite_member_quota_write(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    write: MemberQuotaWrite,
) -> Result<(), StoreError> {
    match write {
        MemberQuotaWrite::Upsert(quota) => {
            let mode_str = match quota.mode {
                neha::surface::MemberQuotaMode::Default => "default",
                neha::surface::MemberQuotaMode::Unlimited => "unlimited",
                neha::surface::MemberQuotaMode::Custom => "custom",
            };
            sqlx::query(
                "INSERT INTO space_member_quotas (\
                 user_id, mode, monthly_limit_micro_usd, updated_at, updated_by\
                 ) VALUES (?, ?, ?, ?, ?) \
                 ON CONFLICT(user_id) DO UPDATE SET \
                 mode = excluded.mode, \
                 monthly_limit_micro_usd = excluded.monthly_limit_micro_usd, \
                 updated_at = excluded.updated_at, \
                 updated_by = excluded.updated_by",
            )
            .bind(quota.user_id.to_string())
            .bind(mode_str)
            .bind(
                quota
                    .monthly_limit_micro_usd
                    .map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
            )
            .bind(quota.updated_at)
            .bind(quota.updated_by.to_string())
            .execute(&mut **tx)
            .await?;
        }
        MemberQuotaWrite::Delete { user } => {
            sqlx::query("DELETE FROM space_member_quotas WHERE user_id = ?")
                .bind(user.to_string())
                .execute(&mut **tx)
                .await?;
        }
    }
    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
async fn sqlite_set_quota_policy(
    connection: &mut SqliteConnection,
    policy: crate::store::rows::StoredQuotaPolicy,
) -> Result<(), StoreError> {
    let mut tx = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query(
        "INSERT INTO space_quota_policy (\
         policy_key, default_monthly_limit_micro_usd, default_deployment_model, updated_at, updated_by\
         ) VALUES ('default', ?, ?, ?, ?) \
         ON CONFLICT(policy_key) DO UPDATE SET \
         default_monthly_limit_micro_usd = excluded.default_monthly_limit_micro_usd, \
         default_deployment_model = excluded.default_deployment_model, \
         updated_at = excluded.updated_at, \
         updated_by = excluded.updated_by",
    )
    .bind(
        policy
            .default_monthly_limit_micro_usd
            .map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
    )
    .bind(policy.default_deployment_model.map(|id| id.to_string()))
    .bind(policy.updated_at)
    .bind(policy.updated_by.map(|id| id.to_string()))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn sqlite_set_quota_policy_with_command(
    connection: &mut SqliteConnection,
    write: QuotaPolicyWrite,
    command: Id,
    fingerprint: String,
    result: serde_json::Value,
    refuse_before_commit: bool,
) -> Result<Option<CommandRecord>, StoreError> {
    let mut tx = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    if let Some(record) = read_command(&mut tx, command).await? {
        if record.fingerprint != fingerprint {
            return Err(StoreError::IdempotencyConflict(command));
        }
        tx.commit().await?;
        return Ok(Some(record));
    }
    apply_sqlite_quota_policy_write(&mut tx, write).await?;
    let stored = serde_json::to_string(&result).map_err(|_| corrupt("command result"))?;
    sqlx::query(
        "INSERT INTO commands (command_id, fingerprint, first_seq, last_seq, result) \
         VALUES (?, ?, 0, 0, ?)",
    )
    .bind(command.to_string())
    .bind(fingerprint)
    .bind(stored)
    .execute(&mut *tx)
    .await?;
    if refuse_before_commit {
        return Err(StoreError::Corrupt(
            "a test refused this append before commit".to_owned(),
        ));
    }
    tx.commit().await?;
    Ok(None)
}

#[cfg(any(test, feature = "test-support"))]
async fn sqlite_set_member_quota(
    connection: &mut SqliteConnection,
    quota: crate::store::rows::StoredMemberQuota,
) -> Result<(), StoreError> {
    let mut tx = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    apply_sqlite_member_quota_write(&mut tx, MemberQuotaWrite::Upsert(quota)).await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
async fn sqlite_delete_member_quota(
    connection: &mut SqliteConnection,
    user: Id,
) -> Result<(), StoreError> {
    let mut tx = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    apply_sqlite_member_quota_write(&mut tx, MemberQuotaWrite::Delete { user }).await?;
    tx.commit().await?;
    Ok(())
}

async fn sqlite_set_member_quota_with_command(
    connection: &mut SqliteConnection,
    write: MemberQuotaWrite,
    command: Id,
    fingerprint: String,
    result: serde_json::Value,
    refuse_before_commit: bool,
) -> Result<Option<CommandRecord>, StoreError> {
    let mut tx = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    if let Some(record) = read_command(&mut tx, command).await? {
        if record.fingerprint != fingerprint {
            return Err(StoreError::IdempotencyConflict(command));
        }
        tx.commit().await?;
        return Ok(Some(record));
    }
    apply_sqlite_member_quota_write(&mut tx, write).await?;
    let stored = serde_json::to_string(&result).map_err(|_| corrupt("command result"))?;
    sqlx::query(
        "INSERT INTO commands (command_id, fingerprint, first_seq, last_seq, result) \
         VALUES (?, ?, 0, 0, ?)",
    )
    .bind(command.to_string())
    .bind(fingerprint)
    .bind(stored)
    .execute(&mut *tx)
    .await?;
    if refuse_before_commit {
        return Err(StoreError::Corrupt(
            "a test refused this append before commit".to_owned(),
        ));
    }
    tx.commit().await?;
    Ok(None)
}

async fn sqlite_mark_deployment_synced(
    connection: &mut SqliteConnection,
    id: Id,
) -> Result<(), StoreError> {
    let mut tx = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query("UPDATE usage_records SET deployment_synced = 1 WHERE id = ?")
        .bind(id.to_string())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

async fn sqlite_mark_compute_synced(
    connection: &mut SqliteConnection,
    id: Id,
) -> Result<(), StoreError> {
    let mut tx = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query("UPDATE compute_usage_records SET deployment_synced = 1 WHERE id = ?")
        .bind(id.to_string())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

impl RecordBackend for SqliteStore {
    fn reader(&self) -> Arc<dyn ReadBackend> {
        Arc::new(SqliteReader {
            pool: self.reader.clone(),
        })
    }
    fn space_scope(&self) -> &str {
        self.space_scope()
    }
    fn put_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.put_secret(name, ciphertext))
    }
    fn replace_secret<'a>(
        &'a self,
        name: &'a str,
        expected: &'a [u8],
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        Box::pin(self.replace_secret(name, expected, ciphertext))
    }
    fn secret<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        Box::pin(self.secret(name))
    }
    fn secrets_for<'a>(
        &'a self,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<HashMap<String, Vec<u8>>, StoreError>> {
        Box::pin(self.secrets_for(names))
    }
    fn master_key<'a>(
        &'a self,
        space_scope: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        Box::pin(self.master_key(space_scope))
    }
    fn get_or_create_master_key(
        &self,
        space_scope: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        Box::pin(self.get_or_create_master_key(space_scope, ciphertext))
    }
    fn has_encrypted_rows(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(self.has_encrypted_rows())
    }
    fn legacy_import_done(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(self.legacy_import_done())
    }
    fn get_or_create_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        Box::pin(self.get_or_create_secret(name, ciphertext))
    }
    fn delete_secret(&self, name: String) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.delete_secret(name))
    }
    #[cfg(any(test, feature = "test-support"))]
    fn delete_secrets(&self, prefix: String) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.delete_secrets(prefix))
    }
    fn channel_connections(
        &self,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelConnection>, StoreError>> {
        Box::pin(self.channel_connections())
    }
    fn channel_connection(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<StoredChannelConnection>, StoreError>> {
        Box::pin(self.channel_connection(id))
    }
    fn save_channel_connection(
        &self,
        connection: StoredChannelConnection,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.save_channel_connection(connection))
    }
    fn save_channel_connection_with_secret(
        &self,
        row: StoredChannelConnection,
        secret_name: String,
        sealed: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.save_channel_connection_with_secret(row, secret_name, sealed))
    }
    fn delete_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.delete_channel_connection_with_secret(id, secret_name))
    }
    fn disable_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(self.disable_channel_connection_with_secret(id, secret_name))
    }
    fn channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        Box::pin(self.channel_approval_tag(connection, approval))
    }
    fn record_channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
        tag: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.record_channel_approval_tag(connection, approval, tag, created_at))
    }
    fn channel_approval_for_tag(
        &self,
        connection: Id,
        tag: String,
    ) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        Box::pin(self.channel_approval_for_tag(connection, tag))
    }
    fn begin_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(self.begin_channel_inbound(connection, message_id, created_at))
    }
    fn delete_channel_connection(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.delete_channel_connection(id))
    }
    fn channel_inbound_seen(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(self.channel_inbound_seen(connection, message_id))
    }
    fn mark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        action: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.mark_channel_inbound(connection, message_id, action, created_at))
    }
    fn unmark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.unmark_channel_inbound(connection, message_id))
    }
    fn delete_channel_inbound(&self, connection: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.delete_channel_inbound(connection))
    }
    fn update_channel_cursor(
        &self,
        id: Id,
        generation: i64,
        pod_id: String,
        cursor: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(self.update_channel_cursor(id, generation, pod_id, cursor))
    }
    fn resume_channel_inbound(
        &self,
        id: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(self.resume_channel_inbound(id, generation, now))
    }
    fn update_channel_status(
        &self,
        id: Id,
        generation: i64,
        status: String,
        last_error: Option<String>,
        paused_until: Option<i64>,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(self.update_channel_status(id, generation, status, last_error, paused_until))
    }
    fn update_channel_target(
        &self,
        id: Id,
        target: Option<Id>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.update_channel_target(id, target))
    }
    fn update_channel_sync_mode(
        &self,
        id: Id,
        mode: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.update_channel_sync_mode(id, mode))
    }
    fn record_channel_inbound(
        &self,
        id: Id,
        context_token: String,
        last_inbound_at: i64,
        updated_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.record_channel_inbound(id, context_token, last_inbound_at, updated_at))
    }
    fn claim_channel_connection<'a>(
        &'a self,
        id: Id,
        pod_id: &'a str,
        lease_us: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        Box::pin(self.claim_channel_connection(id, pod_id, lease_us))
    }
    fn channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        Box::pin(self.channel_run_origin(run))
    }
    fn record_channel_run_origin(
        &self,
        run: Id,
        connection: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.record_channel_run_origin(run, connection))
    }
    fn delete_channel_run_origins(&self, connection: Id) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(self.delete_channel_run_origins(connection))
    }
    fn disable_channel_connections_for_user(
        &self,
        user: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, StoreError>> {
        Box::pin(self.disable_channel_connections_for_user(user))
    }
    fn push_subscriptions(&self) -> BoxFuture<'_, Result<Vec<StoredPushSubscription>, StoreError>> {
        Box::pin(self.push_subscriptions())
    }
    fn save_push_subscriptions(
        &self,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.save_push_subscriptions(subscriptions))
    }
    #[cfg(all(test, feature = "test-support"))]
    fn fail_next_push_subscription_save_for_test(&self) {
        self.fail_next_push_subscription_save_for_test()
    }
    fn import_legacy_state(
        &self,
        secrets: Vec<StoredSecret>,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.import_legacy_state(secrets, subscriptions))
    }
    #[cfg(feature = "test-support")]
    fn refuse_next_append_matching_for_test(&self, prefix: String) {
        self.refuse_next_append_matching_for_test(prefix)
    }
    fn append(&self, request: AppendRequest) -> BoxFuture<'_, Result<AppendResult, StoreError>> {
        Box::pin(self.append(request))
    }

    fn append_planned(
        &self,
        request: AppendRequest,
        planner: AppendPlanner,
    ) -> BoxFuture<'_, Result<PlannedAppend, StoreError>> {
        Box::pin(self.append_planned(request, planner))
    }
    fn last_seq(&self) -> BoxFuture<'_, Result<Seq, StoreError>> {
        Box::pin(self.last_seq())
    }
    fn projection_metadata(&self) -> BoxFuture<'_, Result<ProjectionMetadata, StoreError>> {
        Box::pin(self.projection_metadata())
    }
    fn rebuild_projections(&self) -> BoxFuture<'_, Result<(State, Seq), StoreError>> {
        Box::pin(self.rebuild_projections())
    }
    fn replay<'a>(
        &'a self,
        projection: &'a mut dyn Projection,
    ) -> BoxFuture<'a, Result<Seq, StoreError>> {
        Box::pin(self.replay(projection))
    }
    fn command(&self, command: Id) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        Box::pin(self.command(command))
    }
    fn vault_values_for<'a>(
        &'a self,
        entries: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredVaultValue>, StoreError>> {
        Box::pin(self.vault_values_for(entries))
    }
    fn record_command_result(
        &self,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.record_command_result(command, fingerprint, result))
    }
    fn continuation(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<neha_loop::Continuation>, StoreError>> {
        Box::pin(self.continuation(run, step))
    }
    fn reasoning(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<StoredReasoning>, StoreError>> {
        Box::pin(self.reasoning(run, step))
    }
    fn reasoning_summaries<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, ReasoningSummary>, StoreError>> {
        Box::pin(self.reasoning_summaries(run, steps))
    }

    fn reasoning_texts<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, String>, StoreError>> {
        Box::pin(self.reasoning_texts(run, steps))
    }
    fn run_metadata<'a>(
        &'a self,
        runs: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredRunMetadata>, StoreError>> {
        Box::pin(self.run_metadata(runs))
    }
    fn record_usage(
        &self,
        row: crate::store::rows::UsageRecordRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.record_usage_inner(row))
    }
    fn usage_records(
        &self,
        acting_user: Option<Id>,
        since_micros: Option<i64>,
        exclude_personal: bool,
    ) -> BoxFuture<'_, Result<Vec<crate::store::rows::UsageRecordRow>, StoreError>> {
        Box::pin(self.usage_records_inner(acting_user, since_micros, exclude_personal))
    }
    fn member_month_space_spend(
        &self,
        user: Id,
        month_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(self.member_month_space_spend_inner(user, month_key))
    }
    fn all_members_month_space_spend(
        &self,
        month_key: String,
    ) -> BoxFuture<'_, Result<HashMap<Id, u64>, StoreError>> {
        Box::pin(self.all_members_month_space_spend_inner(month_key))
    }
    fn run_costs(
        &self,
        runs: Vec<Id>,
    ) -> BoxFuture<'_, Result<HashMap<Id, crate::store::rows::RunCostTotals>, StoreError>> {
        Box::pin(self.run_costs_inner(runs))
    }
    fn quota_policy(
        &self,
    ) -> BoxFuture<'_, Result<crate::store::rows::StoredQuotaPolicy, StoreError>> {
        Box::pin(self.quota_policy_inner())
    }
    #[cfg(any(test, feature = "test-support"))]
    fn set_quota_policy(
        &self,
        policy: crate::store::rows::StoredQuotaPolicy,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.set_quota_policy_inner(policy))
    }
    fn set_quota_policy_with_command(
        &self,
        write: QuotaPolicyWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        Box::pin(self.set_quota_policy_with_command_inner(write, command, fingerprint, result))
    }
    fn member_quotas(
        &self,
    ) -> BoxFuture<'_, Result<Vec<crate::store::rows::StoredMemberQuota>, StoreError>> {
        Box::pin(self.member_quotas_inner())
    }
    #[cfg(any(test, feature = "test-support"))]
    fn set_member_quota(
        &self,
        quota: crate::store::rows::StoredMemberQuota,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.set_member_quota_inner(quota))
    }
    #[cfg(any(test, feature = "test-support"))]
    fn delete_member_quota(&self, user: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.delete_member_quota_inner(user))
    }
    fn set_member_quota_with_command(
        &self,
        write: MemberQuotaWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        Box::pin(self.set_member_quota_with_command_inner(write, command, fingerprint, result))
    }
    fn unsynced_deployment_usage(
        &self,
    ) -> BoxFuture<'_, Result<Vec<crate::store::rows::UsageRecordRow>, StoreError>> {
        Box::pin(self.unsynced_deployment_usage_inner())
    }
    fn unsynced_deployment_spend_micro_usd(&self) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(self.unsynced_deployment_spend_micro_usd_inner())
    }
    fn unsynced_deployment_pending(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(self.unsynced_deployment_pending_inner())
    }
    fn mark_deployment_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.mark_deployment_usage_synced_inner(id))
    }
    fn record_compute_usage(
        &self,
        row: crate::store::rows::ComputeUsageRecordRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.record_compute_usage_inner(row))
    }
    fn compute_usage_records(
        &self,
        since: Option<i64>,
        owner: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<crate::store::rows::ComputeUsageRecordRow>, StoreError>> {
        Box::pin(self.compute_usage_records_inner(since, owner))
    }
    fn unsynced_compute_usage(
        &self,
    ) -> BoxFuture<'_, Result<Vec<crate::store::rows::ComputeUsageRecordRow>, StoreError>> {
        Box::pin(self.unsynced_compute_usage_inner())
    }
    fn mark_compute_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.mark_compute_usage_synced_inner(id))
    }
    fn claim_command(
        &self,
        command: Id,
        fingerprint: String,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        Box::pin(self.claim_command(command, fingerprint))
    }
    fn settle_command(
        &self,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.settle_command(command, result))
    }
    fn invalidate_restored_credentials(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.invalidate_restored_credentials())
    }
    #[cfg(feature = "test-support")]
    fn refuse_next_append_before_commit_for_test(&self, prefix: String) {
        self.refuse_next_append_before_commit_for_test(prefix)
    }
    #[cfg(feature = "test-support")]
    fn enforce_projection_marker_guard_for_test(&self) {
        self.enforce_projection_marker_guard_for_test()
    }
    fn set_min_reader_version(&self, version: i64) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.set_min_reader_version(version))
    }
    fn close(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.close())
    }
}

#[cfg(test)]
mod history_tests {
    use neha::id::Id;
    use neha::seq::Seq;

    use super::*;
    use crate::store::ProjectedStore;
    use crate::store::read::{history_fixture_events, history_update_events};

    #[tokio::test]
    async fn subagent_history_index_is_repaired_without_a_schema_bump() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let mut connection = pool.acquire().await.unwrap();
        schema::migrate(&mut connection).await.unwrap();
        sqlx::query("DROP INDEX proj_runs_subagent_history")
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::query("DROP INDEX proj_runs_history")
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::query("DROP INDEX proj_runs_subagent_thread")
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
             WHERE type = 'index' AND name = 'proj_runs_subagent_history'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert!(definition.contains("subagent, chat_id, bot_id, acting_id, seq DESC"));
        let history: String = sqlx::query_scalar(
            "SELECT sql FROM sqlite_master \
             WHERE type = 'index' AND name = 'proj_runs_history'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert!(history.contains("COALESCE(started_seq, seq) DESC"));
        let thread: String = sqlx::query_scalar(
            "SELECT sql FROM sqlite_master \
             WHERE type = 'index' AND name = 'proj_runs_subagent_thread'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert!(thread.contains("chat_id, thread_id, bot_id, acting_id, subagent, seq DESC"));
        drop(connection);
        pool.close().await;
    }

    #[tokio::test]
    async fn history_snapshot_is_consistent_across_every_projection_query() {
        let directory = tempfile::TempDir::new().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let store = SqliteStore::open(&home).await.unwrap();
        let pool = store.reader.clone();
        let projected = ProjectedStore::open(Arc::new(crate::store::Store::from_backend(
            Arc::new(store),
            None,
        )))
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
            // Include the rows the hook is about to append. A correct snapshot
            // still excludes them because its first read has already happened.
            request.cutoff = Seq::from_i64(100).unwrap();
            request.include_subagent_catalog = true;
            request
        };

        let mut connection = pool.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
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
        let snapshot = read_history_snapshot(&mut transaction, request.clone(), &mut hook)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        drop(connection);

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
        assert_eq!(fresh.compactions[0].summary, "after summary");
        assert!(fresh.run(fixture.child).is_some());
        assert!(
            fresh
                .model_text(fresh.message(fixture.update_message).unwrap())
                .contains("[File id=")
        );
        assert!(
            fresh
                .model_text(fresh.message(fixture.update_message).unwrap())
                .contains("name=\"after.txt\" type=text/plain size=5")
        );

        // Missing optional rows keep the established empty fallback; the Run
        // itself is required so a deleted or wrong-Space Run fails closed.
        sqlx::query("DELETE FROM proj_file_scopes WHERE chat_id = ? AND file_id = ?")
            .bind(fixture.chat.to_string())
            .bind(fixture.file.to_string())
            .execute(&pool)
            .await
            .unwrap();
        let without_file = projected
            .record()
            .reader()
            .history_snapshot(request.clone())
            .await
            .unwrap();
        assert!(
            !without_file
                .files
                .contains_key(&(fixture.file, fixture.chat))
        );
        assert_eq!(
            without_file.model_text(
                without_file
                    .message(fixture.update_message)
                    .expect("the update Message")
            ),
            "after"
        );
        sqlx::query("DELETE FROM proj_compactions WHERE chat_id = ?")
            .bind(fixture.chat.to_string())
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            projected
                .record()
                .reader()
                .history_snapshot(request.clone())
                .await
                .unwrap()
                .compactions
                .is_empty()
        );
        sqlx::query("DELETE FROM proj_messages WHERE message_id = ?")
            .bind(fixture.update_message.to_string())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            projected
                .record()
                .reader()
                .history_snapshot(request.clone())
                .await
                .unwrap()
                .messages
                .len(),
            1
        );
        sqlx::query("DELETE FROM proj_runs WHERE run_id = ?")
            .bind(fixture.run.to_string())
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            projected
                .record()
                .reader()
                .history_snapshot(request)
                .await
                .is_err()
        );
        projected.record().close_without_checkpoint().await.unwrap();
    }
}

#[cfg(test)]
mod standing_tests {
    use neha::id::Id;

    use super::{ReadRequest, read_projection};
    use crate::schema;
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
                "INSERT INTO proj_runs (\
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 standing_work_id, standing_scheduled_at, status, seq, usage_seq, cwd_writable, \
                 usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
                 usage_reasoning, steps_json, actions_json, plan_json\
                 ) VALUES (?, ?, ?, ?, ?, ?, 'standing_work', ?, ?, ?, ?, ?, 0, 0, \
                 0, 0, 0, 0, 0, '[]', ?, '[]')",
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
            .bind(&seed.actions_json)
            .execute(pool)
            .await
            .unwrap();
        } else {
            sqlx::query(
                "INSERT INTO proj_runs (\
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 standing_work_id, standing_scheduled_at, standing_command, standing_interval, \
                 standing_generation, standing_manual, status, seq, usage_seq, cwd_writable, \
                 usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
                 usage_reasoning, steps_json, actions_json, plan_json\
                 ) VALUES (?, ?, ?, ?, ?, ?, 'standing_work', ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0, \
                 0, 0, 0, 0, 0, '[]', ?, '[]')",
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
            .bind(&seed.actions_json)
            .execute(pool)
            .await
            .unwrap();
        }
        if let Some(outcome) = &seed.outcome_json {
            sqlx::query(
                "INSERT INTO proj_standing_firings \
                 (work_id, scheduled_at, fired_at, outcome_json) VALUES (?, ?, 0, ?)",
            )
            .bind(work.to_string())
            .bind(seed.firing_scheduled_at)
            .bind(outcome)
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

    async fn baseline(
        pool: &sqlx::SqlitePool,
        request: super::StandingBaselineRequest,
    ) -> Option<String> {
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

    use super::{MessageSearch, ReadRequest, SqliteReader, read_projection};
    use crate::schema;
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
                "INSERT INTO proj_messages \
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
                "INSERT INTO proj_messages_fts(rowid, message_id, chat_id, text_folded) \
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
                "UPDATE proj_messages SET text = 'after', text_folded = 'after' \
                 WHERE message_id = ?",
            )
            .bind(message.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
            sqlx::query("DELETE FROM proj_messages_fts WHERE rowid = ?")
                .bind(rowid)
                .execute(&mut *transaction)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO proj_messages_fts(rowid, message_id, chat_id, text_folded) \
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
            sqlx::query("DELETE FROM proj_messages_fts WHERE rowid = ?")
                .bind(rowid)
                .execute(&mut *transaction)
                .await
                .unwrap();
            sqlx::query("DELETE FROM proj_messages WHERE message_id = ?")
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
                "INSERT INTO proj_messages \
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
                "INSERT INTO proj_messages_fts(rowid, message_id, chat_id, text_folded) \
                 VALUES (?, ?, ?, 'before' || char(0) || 'after')",
            )
            .bind(rowid)
            .bind(message.to_string())
            .bind(chat.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO proj_files \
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
            sqlx::query_as("SELECT text, text_folded FROM proj_messages WHERE message_id = ?")
                .bind(message.to_string())
                .fetch_one(&mut *connection)
                .await
                .unwrap();
        assert_eq!(
            stored,
            ("before\0after".to_owned(), "before\u{fffd}after".to_owned())
        );
        let indexed: (i64, String) =
            sqlx::query_as("SELECT rowid, text_folded FROM proj_messages_fts WHERE message_id = ?")
                .bind(message.to_string())
                .fetch_one(&mut *connection)
                .await
                .unwrap();
        assert_eq!(indexed, (rowid, "before\u{fffd}after".to_owned()));
        let name_folded: String =
            sqlx::query_scalar("SELECT name_folded FROM proj_files WHERE file_id = ?")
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
            "UPDATE proj_messages SET text_folded = 'before' || char(0) || 'after' \
             WHERE message_id = ?",
        )
        .bind(message.to_string())
        .execute(&mut *connection)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE proj_files SET name_folded = 'legacy' || char(0) || 'name.txt' \
             WHERE file_id = ?",
        )
        .bind(file.to_string())
        .execute(&mut *connection)
        .await
        .unwrap();
        schema::migrate(&mut connection).await.unwrap();
        let skipped: (String, String) = sqlx::query_as(
            "SELECT (SELECT text_folded FROM proj_messages WHERE message_id = ?), \
                    (SELECT name_folded FROM proj_files WHERE file_id = ?)",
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
            "EXPLAIN QUERY PLAN SELECT message_id FROM proj_messages \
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
        assert!(plan.contains("proj_messages_chat_seq"), "{plan}");
        assert!(!plan.contains("USE TEMP B-TREE"), "{plan}");

        let rows = sqlx::query(
            "EXPLAIN QUERY PLAN SELECT message_id FROM proj_messages \
             WHERE rowid IN (SELECT rowid FROM proj_messages_fts \
                             WHERE proj_messages_fts MATCH ?) \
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
        assert!(plan.contains("proj_messages_fts"), "{plan}");

        let rows = sqlx::query(
            "EXPLAIN QUERY PLAN SELECT message_id FROM proj_messages \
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
        assert!(plan.contains("proj_messages_chat_file_seq"), "{plan}");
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
    use crate::state::ReadSet;
    use crate::store::preload::{PRELOAD_CHUNK, PreloadError, PreloadRequest};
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
            "INSERT INTO proj_file_scopes \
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
            "INSERT INTO proj_runs (\
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                 usage_cache_write, usage_output, usage_reasoning, steps_json, actions_json, \
                 plan_json, delivered\
             ) VALUES (?, ?, ?, ?, ?, ?, 'user', 0, ?, ?, 0, 0, 0, 0, 0, 0, 0, '[]', '[]', \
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
            "INSERT INTO proj_runs (\
                 run_id, chat_id, thread_id, bot_id, acting_id, command_id, message_id, \
                 origin, quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
                 usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
                 steps_json, actions_json, plan_json, subagent, delivered\
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, 0, 0, 0, 0, 0, 0, 0, \
                       '[]', '[]', '[]', ?, ?)",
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
            "INSERT INTO proj_message_cursors \
             (chat_id, message_id, seq, at, thread_id, bot_id, author, text) \
             VALUES (?, ?, ?, 0, ?, ?, '{}', '')",
        )
        .bind(chat.to_string())
        .bind(message.to_string())
        .bind(seq)
        .bind(thread.map(|thread| thread.to_string()))
        .bind(bot.map(|bot| bot.to_string()))
        .execute(pool)
        .await
        .unwrap();
    }

    /// Inserts a Run whose anchor Message has a cursor in `proj_message_cursors`.
    async fn insert_anchored_run(
        pool: &sqlx::SqlitePool,
        thread: Option<Id>,
        run: Id,
        seed: RunSeed,
    ) {
        let message = Id::new();
        insert_cursor(pool, seed.chat, message, seed.seq, thread, Some(seed.bot)).await;
        insert_run(pool, run, &seed).await;
        sqlx::query("UPDATE proj_runs SET message_id = ? WHERE run_id = ?")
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
            "INSERT INTO proj_tasks (\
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
            "INSERT INTO proj_questions (\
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
        sqlx::query("UPDATE proj_runs SET subagent = ? WHERE run_id = ?")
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
        sqlx::query("UPDATE proj_runs SET subagent = ? WHERE run_id = ?")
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
        // The Thread's latest human cursor is 10; a repeated Message ID's Bot
        // rewrite at 20 uses the SAME message_id and must not hide it.
        let repeated_user_message = Id::new();
        insert_cursor(&pool, chat, repeated_user_message, 10, Some(thread), None).await;
        insert_cursor(
            &pool,
            chat,
            repeated_user_message,
            20,
            Some(thread),
            Some(bot),
        )
        .await;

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
        // A repeated anchor Message ID rewritten in another Chat or Thread
        // keeps its earliest cursor's Thread (`thread`) in `chat`, matching
        // Hot `State::message` (`get_first`).
        let queued_delivery = Id::new();
        let repeated_anchor = Id::new();
        insert_cursor(&pool, chat, repeated_anchor, 17, Some(thread), Some(bot)).await;
        insert_cursor(
            &pool,
            chat,
            repeated_anchor,
            21,
            Some(other_thread),
            Some(bot),
        )
        .await;
        insert_cursor(
            &pool,
            other_chat,
            repeated_anchor,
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
        sqlx::query("UPDATE proj_runs SET message_id = ? WHERE run_id = ?")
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
                    include_budget,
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
                include_budget: true,
            }),
        )
        .await
        .unwrap()
        .delivery_context()
        .unwrap();
        assert_eq!(other.active_runs, [working_other_acting]);
        assert_eq!(other.deliveries_since_user, 0);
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
    async fn runtime_reads_ignore_a_hundred_thousand_unrelated_rows() {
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
        sqlx::query(
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 100000) \
             INSERT INTO proj_questions (\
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
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 100000)              INSERT INTO proj_runs (                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet,                  status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read,                  usage_cache_write, usage_output, usage_reasoning, steps_json, actions_json,                  plan_json, subagent, delivered             ) SELECT 'noise-' || x, 'noise-chat', 'noise-bot', 'noise-acting',                       'noise-command', 'noise-message', 'subagent', 0, 'succeeded', x + 10, 0,                       0, 0, 0, 0, 0, 0, '[]', '[]', '[]', 'noise-subagent', 1 FROM n",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 100000)              INSERT INTO proj_tasks (                 task_id, group_id, root_message_id, thread_id, owner_id, state,                  created, changed_seq, tags_json, needs_json             ) SELECT 'noise-' || x, 'noise-group', 'noise-message', 'noise-thread',                       'noise-owner', 'waiting', x, x, '[]', '[]' FROM n",
        )
        .execute(&pool)
        .await
        .unwrap();
        // Another Bot's long queue and this Bot's own 100k terminal Runs in
        // the same Chat must not slow lane, queue, task, or delivery reads.
        sqlx::query(
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 100000) \
             INSERT INTO proj_runs (\
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                 usage_cache_write, usage_output, usage_reasoning, steps_json, actions_json, \
                 plan_json, subagent, delivered\
             ) SELECT 'same-bot-hist-' || x, ?, ?, ?, \
                      'noise-command', 'noise-message', 'user', 0, 'succeeded', x + 100, 0, \
                      0, 0, 0, 0, 0, 0, '[]', '[]', '[]', NULL, 0 FROM n",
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
        sqlx::query("UPDATE proj_runs SET subagent = ? WHERE run_id = ?")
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
            "the queued Run is the only active place under 100k finished noise"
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
                include_budget: true,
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
            "EXPLAIN QUERY PLAN SELECT run_id FROM proj_runs \
             INDEXED BY proj_runs_pending_delivery \
             WHERE bot_id = 'bot' AND subagent IS NOT NULL AND delivered = 0 \
               AND status IN ('succeeded', 'failed', 'cancelled') ORDER BY seq ASC",
        )
        .await;
        assert!(
            deliveries.contains("proj_runs_pending_delivery"),
            "{deliveries}"
        );
        let active = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM proj_runs \
             INDEXED BY proj_runs_active_bot \
             WHERE bot_id = 'bot' AND subagent IS NULL \
               AND status IN ('queued', 'running')",
        )
        .await;
        assert!(active.contains("proj_runs_active_bot"), "{active}");
        let handoffs = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM proj_messages \
             WHERE chat_id = 'chat' AND thread_id = 'thread' AND seq > 1 \
               AND handoff_json IS NOT NULL",
        )
        .await;
        assert!(
            handoffs.contains("proj_messages_chat_thread_seq"),
            "{handoffs}"
        );
        let completion = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT task_id FROM proj_tasks \
             WHERE active_run_id = 'run'",
        )
        .await;
        assert!(completion.contains("proj_tasks_active_run"), "{completion}");
        let questions = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT question_id FROM proj_questions \
             INDEXED BY proj_questions_pending \
             WHERE chat_id = 'chat' AND decision_json IS NULL AND expired = 0 AND closed = 0",
        )
        .await;
        assert!(questions.contains("proj_questions_pending"), "{questions}");
        let lane = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT run_id FROM proj_runs \
             INDEXED BY proj_runs_active_bot \
             WHERE bot_id = 'bot' AND subagent IS NULL \
               AND status IN ('queued', 'running') AND status = 'queued' \
             ORDER BY seq ASC LIMIT 1",
        )
        .await;
        assert!(lane.contains("proj_runs_active_bot"), "{lane}");
        assert!(!lane.contains("TEMP B-TREE"), "{lane}");
        let subagent_lane = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT run_id FROM proj_runs \
             INDEXED BY proj_runs_active_subagent \
             WHERE bot_id = 'bot' AND subagent = 'subagent' AND subagent IS NOT NULL \
               AND status IN ('queued', 'running', 'waiting') AND status = 'queued' \
             ORDER BY seq ASC LIMIT 1",
        )
        .await;
        assert!(
            subagent_lane.contains("proj_runs_active_subagent"),
            "{subagent_lane}"
        );
        assert!(!subagent_lane.contains("TEMP B-TREE"), "{subagent_lane}");
        let subagent_active = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT run_id, subagent FROM proj_runs \
             INDEXED BY proj_runs_active_subagent \
             WHERE bot_id = 'bot' AND subagent IS NOT NULL \
               AND status IN ('queued', 'running', 'waiting') ORDER BY seq ASC",
        )
        .await;
        assert!(
            subagent_active.contains("proj_runs_active_subagent"),
            "{subagent_active}"
        );
        let delivery_active = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT run_id FROM proj_runs \
             INDEXED BY proj_runs_active_bot \
             WHERE bot_id = 'bot' AND subagent IS NULL \
               AND status IN ('queued', 'running') \
               AND chat_id = 'chat' AND acting_id = 'acting'",
        )
        .await;
        assert!(
            delivery_active.contains("proj_runs_active_bot"),
            "{delivery_active}"
        );
        let cursor_max = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT COALESCE(MAX(seq), 0) FROM proj_message_cursors \
             WHERE chat_id = 'chat' AND thread_id = 'thread' AND bot_id IS NULL",
        )
        .await;
        assert!(
            cursor_max.contains("proj_message_cursors_chat_thread_seq"),
            "{cursor_max}"
        );
        let delivery_budget = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM proj_runs AS r \
             INDEXED BY proj_runs_chat_seq \
             WHERE r.chat_id = 'chat' AND r.seq > 10 \
               AND r.bot_id = 'bot' AND r.acting_id = 'acting' \
               AND r.origin = 'subagent_delivery' \
               AND (SELECT c.thread_id FROM proj_message_cursors AS c \
                    WHERE c.chat_id = r.chat_id AND c.message_id = r.message_id \
                    ORDER BY c.seq ASC LIMIT 1) = 'thread'",
        )
        .await;
        assert!(
            delivery_budget.contains("proj_runs_chat_seq"),
            "{delivery_budget}"
        );
        let place = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT COUNT(*) FROM proj_runs \
             INDEXED BY proj_runs_active_bot \
             WHERE bot_id = 'bot' AND subagent IS NULL \
               AND status IN ('queued', 'running') AND seq < 5",
        )
        .await;
        assert!(place.contains("proj_runs_active_bot"), "{place}");
        let active_task = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT task_id FROM proj_tasks \
             INDEXED BY proj_tasks_active_run \
             WHERE active_run_id = 'run' LIMIT 1",
        )
        .await;
        assert!(
            active_task.contains("proj_tasks_active_run"),
            "{active_task}"
        );
        let standing_active = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT run_id FROM proj_runs \
             INDEXED BY proj_runs_standing_active \
             WHERE origin = 'standing_work' AND status IN ('queued', 'running', 'waiting') \
               AND standing_work_id = 'work' ORDER BY seq ASC",
        )
        .await;
        assert!(
            standing_active.contains("proj_runs_standing_active"),
            "{standing_active}"
        );
        assert!(
            !standing_active.contains("TEMP B-TREE"),
            "{standing_active}"
        );
        let standing_quiet = plan(
            &mut connection,
            "EXPLAIN QUERY PLAN SELECT run_id FROM proj_runs \
             INDEXED BY proj_runs_standing_quiet \
             WHERE quiet = 1 AND standing_work_id = 'work' AND standing_scheduled_at = 100 \
             ORDER BY seq ASC LIMIT 1",
        )
        .await;
        assert!(
            standing_quiet.contains("proj_runs_standing_quiet"),
            "{standing_quiet}"
        );
        assert!(!standing_quiet.contains("TEMP B-TREE"), "{standing_quiet}");
    }

    #[tokio::test]
    async fn steer_messages_point_read_chunks_large_batches_and_scopes_files() {
        let pool = pool().await;
        let (chat, other_chat) = (Id::new(), Id::new());
        let shared_file = Id::new();
        let author = serde_json::to_string(&neha::record::Author::User(Id::new())).unwrap();
        for (file_chat, name) in [(chat, "target.txt"), (other_chat, "foreign.txt")] {
            sqlx::query(
                "INSERT INTO proj_file_scopes \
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
        // Exceed SQLite's 999 bind parameter limit on both `proj_messages` (1005
        // steer IDs) and `proj_file_scopes` (1005 unique file IDs + `chat_id`).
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
                    "INSERT INTO proj_file_scopes \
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
                "INSERT INTO proj_messages \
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
            "INSERT INTO proj_messages \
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
            "file must resolve from chat-scoped proj_file_scopes"
        );
        let last = &steers.messages[&steer_ids[1004]];
        assert!(
            steers.model_text(last).contains("name=\"f-1004.txt\""),
            "chunked proj_file_scopes lookup must return files past the 997-file boundary"
        );
        pool.close().await;
    }

    #[tokio::test]
    async fn standing_reads_cover_active_occurrences_handled_and_unfired_under_100k_noise() {
        let pool = pool().await;
        let (chat, bot, acting) = (Id::new(), Id::new(), Id::new());
        let (work, other_work) = (Id::new(), Id::new());
        let t1 = neha::time::Timestamp::from_microseconds(1_000_000).unwrap();
        let t2 = neha::time::Timestamp::from_microseconds(2_000_000).unwrap();
        let t3 = neha::time::Timestamp::from_microseconds(3_000_000).unwrap();
        let t4 = neha::time::Timestamp::from_microseconds(4_000_000).unwrap();

        sqlx::query(
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 100000) \
             INSERT INTO proj_runs (\
                 run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                 status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                 usage_cache_write, usage_output, usage_reasoning, steps_json, actions_json, \
                 plan_json, delivered\
             ) SELECT 'noise-st-' || x, 'c', 'b', 'a', 'cmd', 'm', 'user', 0, 'succeeded', \
                      x + 100, 0, 0, 0, 0, 0, 0, 0, '[]', '[]', '[]', 0 FROM n",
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
                "INSERT INTO proj_runs (\
                     run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
                     standing_work_id, quiet, standing_scheduled_at, status, seq, usage_seq, \
                     cwd_writable, usage_uncached_input, usage_cache_read, usage_cache_write, \
                     usage_output, usage_reasoning, steps_json, actions_json, plan_json, delivered\
                 ) VALUES (?, ?, ?, ?, 'cmd', 'm', 'standing_work', ?, ?, ?, ?, ?, 0, \
                           0, 0, 0, 0, 0, 0, '[]', '[]', '[]', 0)",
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
            "INSERT INTO proj_standing_firings \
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
                "INSERT INTO proj_messages \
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
                "INSERT INTO proj_messages \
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
            "INSERT INTO proj_compactions \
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
        sqlx::query("UPDATE proj_runs SET message_id = ? WHERE run_id = ?")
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
        sqlx::query("UPDATE proj_runs SET message_id = ? WHERE run_id = ?")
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
        let cursors = crate::bot::run::history_cursors_from_snapshot(&snapshot, Some(anchor_msg));
        assert_eq!(
            cursors.iter().map(|c| c.seq.as_i64()).collect::<Vec<_>>(),
            vec![51, 52, 53, 54, 55]
        );
        pool.close().await;
    }
}

impl SqliteStore {
    /// Stores one connection and its sealed token in one transaction.
    pub(crate) async fn save_channel_connection_with_secret(
        &self,
        row: StoredChannelConnection,
        secret_name: String,
        sealed: Vec<u8>,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::SaveChannelConnectionWithSecret {
                row: Box::new(row),
                secret_name,
                sealed,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Removes one connection, its origins, markers, and sealed token together.
    pub(crate) async fn delete_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::DeleteChannelConnectionWithSecret {
                id,
                secret_name,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Disables one connection, removes its token and associated rows together.
    pub(crate) async fn disable_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> Result<bool, StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::DisableChannelConnectionWithSecret {
                id,
                secret_name,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Claims one external message for delivery; false means it was claimed.
    pub(crate) async fn begin_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        created_at: i64,
    ) -> Result<bool, StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::BeginChannelInbound {
                connection,
                message_id,
                created_at,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }
}

async fn begin_channel_inbound(
    connection: &mut SqliteConnection,
    id: Id,
    message_id: String,
    created_at: i64,
) -> Result<bool, StoreError> {
    let result = sqlx::query(
        "INSERT INTO channel_inbound_messages \
         (connection_id, message_id, action, created_at) VALUES (?, ?, 'inflight', ?) \
         ON CONFLICT(connection_id, message_id) DO NOTHING",
    )
    .bind(id.to_string())
    .bind(message_id)
    .bind(created_at)
    .execute(connection)
    .await?;
    Ok(result.rows_affected() > 0)
}

async fn save_channel_connection_with_secret(
    connection: &mut SqliteConnection,
    row: StoredChannelConnection,
    secret_name: String,
    sealed: Vec<u8>,
) -> Result<(), StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query(
        "INSERT INTO space_secrets (name, ciphertext, updated_at) VALUES (?, ?, ?) \
         ON CONFLICT(name) DO UPDATE SET ciphertext = excluded.ciphertext, \
         updated_at = excluded.updated_at",
    )
    .bind(secret_name)
    .bind(sealed)
    .bind(neha::time::Timestamp::now().as_microseconds())
    .execute(&mut *transaction)
    .await?;
    sqlx::query(
        "INSERT INTO channel_connections (id, user_id, channel_kind, target_bot_id, \
         external_bot_id, external_user_id, base_url, sync_cursor, last_context_token, \
         last_inbound_at, sync_mode, status, token_generation, paused_until, last_error, \
         poller_pod_id, poller_lease_until, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(id) DO UPDATE SET user_id = excluded.user_id, \
         channel_kind = excluded.channel_kind, target_bot_id = excluded.target_bot_id, \
         external_bot_id = excluded.external_bot_id, \
         external_user_id = excluded.external_user_id, base_url = excluded.base_url, \
         sync_cursor = excluded.sync_cursor, \
         last_context_token = excluded.last_context_token, \
         last_inbound_at = excluded.last_inbound_at, sync_mode = excluded.sync_mode, \
         status = excluded.status, token_generation = excluded.token_generation, \
         paused_until = excluded.paused_until, last_error = excluded.last_error, \
         poller_pod_id = excluded.poller_pod_id, \
         poller_lease_until = excluded.poller_lease_until, \
         created_at = excluded.created_at, updated_at = excluded.updated_at",
    )
    .bind(row.id.to_string())
    .bind(row.user_id.to_string())
    .bind(row.channel_kind)
    .bind(row.target_bot_id.map(|id| id.to_string()))
    .bind(row.external_bot_id)
    .bind(row.external_user_id)
    .bind(row.base_url)
    .bind(row.sync_cursor)
    .bind(row.last_context_token)
    .bind(row.last_inbound_at)
    .bind(row.sync_mode)
    .bind(row.status)
    .bind(row.token_generation)
    .bind(row.paused_until)
    .bind(row.last_error)
    .bind(row.poller_pod_id)
    .bind(row.poller_lease_until)
    .bind(row.created_at)
    .bind(row.updated_at)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

async fn delete_channel_connection_with_secret(
    connection: &mut SqliteConnection,
    id: Id,
    secret_name: String,
) -> Result<(), StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query("DELETE FROM channel_run_origins WHERE connection_id = ?")
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM channel_inbound_messages WHERE connection_id = ?")
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM channel_approval_tags WHERE connection_id = ?")
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM channel_connections WHERE id = ?")
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM space_secrets WHERE name = ?")
        .bind(secret_name)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

async fn disable_channel_connection_with_secret(
    connection: &mut SqliteConnection,
    id: Id,
    secret_name: String,
) -> Result<bool, StoreError> {
    let mut transaction = connection
        .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
        .await?;
    sqlx::query("DELETE FROM space_secrets WHERE name = ?")
        .bind(secret_name)
        .execute(&mut *transaction)
        .await?;
    let result = sqlx::query(
        "UPDATE channel_connections SET status = 'disabled', last_error = NULL, \
         paused_until = NULL, updated_at = ? WHERE id = ?",
    )
    .bind(neha::time::Timestamp::now().as_microseconds())
    .bind(id.to_string())
    .execute(&mut *transaction)
    .await?;
    sqlx::query("DELETE FROM channel_run_origins WHERE connection_id = ?")
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM channel_inbound_messages WHERE connection_id = ?")
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM channel_approval_tags WHERE connection_id = ?")
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(result.rows_affected() > 0)
}

impl SqliteStore {
    /// Returns the persisted short tag of one Approval.
    pub(crate) async fn channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
    ) -> Result<Option<String>, StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::ChannelApprovalTag {
                connection,
                approval,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Persists one Approval's final short tag; an existing row wins.
    pub(crate) async fn record_channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
        tag: String,
        created_at: i64,
    ) -> Result<(), StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::RecordChannelApprovalTag {
                connection,
                approval,
                tag,
                created_at,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }

    /// Resolves one persisted short tag to its Approval.
    pub(crate) async fn channel_approval_for_tag(
        &self,
        connection: Id,
        tag: String,
    ) -> Result<Option<Id>, StoreError> {
        let (reply, answer) = oneshot::channel();
        self.writer
            .send(WriteRequest::ChannelApprovalForTag {
                connection,
                tag,
                reply,
            })
            .await
            .map_err(|_| StoreError::WriterGone)?;
        answer.await.map_err(|_| StoreError::WriterGone)?
    }
}

async fn channel_approval_tag(
    connection: &mut SqliteConnection,
    id: Id,
    approval: Id,
) -> Result<Option<String>, StoreError> {
    sqlx::query_scalar(
        "SELECT tag FROM channel_approval_tags \
         WHERE connection_id = ? AND approval_id = ?",
    )
    .bind(id.to_string())
    .bind(approval.to_string())
    .fetch_optional(connection)
    .await
    .map_err(StoreError::from)
}

async fn record_channel_approval_tag(
    connection: &mut SqliteConnection,
    id: Id,
    approval: Id,
    tag: String,
    created_at: i64,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO channel_approval_tags \
         (connection_id, approval_id, tag, created_at) VALUES (?, ?, ?, ?) \
         ON CONFLICT DO NOTHING",
    )
    .bind(id.to_string())
    .bind(approval.to_string())
    .bind(tag)
    .bind(created_at)
    .execute(connection)
    .await?;
    Ok(())
}

async fn channel_approval_for_tag(
    connection: &mut SqliteConnection,
    id: Id,
    tag: String,
) -> Result<Option<Id>, StoreError> {
    let approval: Option<String> = sqlx::query_scalar(
        "SELECT approval_id FROM channel_approval_tags \
         WHERE connection_id = ? AND tag = ?",
    )
    .bind(id.to_string())
    .bind(tag)
    .fetch_optional(connection)
    .await?;
    parse_id(approval)
}
