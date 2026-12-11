//! PostgreSQL implementation of the Record storage seam.
//!
//! A per-Space cursor row serializes sequence allocation. The same transaction
//! writes commands, events, Vault values, and the durable wakeup index.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
#[cfg(feature = "test-support")]
use std::sync::atomic::AtomicU32;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::future::BoxFuture;
use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha::id::Id;
use neha::record::{Author, Event, EventDraft, PageAccess};
use neha::seq::Seq;
use neha::time::Timestamp;
use sqlx::postgres::{PgConnection, PgPool, PgRow};
use sqlx::{Acquire as _, FromRow as _, Row};
use tokio::sync::{Mutex, Semaphore};

use crate::commit::CommitPlan;
use crate::ownership::OwnershipGuard;
use crate::postgres::cluster::{self, ClusterNode};
use crate::postgres::lease::SpaceLease;
use crate::postgres::{
    SPACE_TABLES, space_query, space_query_scalar, space_raw_query, space_raw_query_as,
    space_raw_query_scalar, space_semaphore, verify_runtime_role, verify_schema_versions,
};
use crate::projection::{
    CompactionRow, FileRow, HotProjectionRows, MARKER_KEYS, MessageRow, PageRow,
    ProjectionMetadata, RunRow, RunScope, StoredActiveRunChildrenRow, StoredApprovalRow,
    StoredEntityRow, StoredPageAclRow, StoredTaskRow, TaskRow, ThreadRow,
};
#[cfg(test)]
use crate::state::wakeup::event_affects_wakeup;
use crate::state::{MessageView, State, WakeupState};

use super::decode_postgres_compute_usage_row;
use super::preload::{
    PRELOAD_CHUNK, PRELOAD_PAIR_CHUNK, PreloadBatch, PreloadError, PreloadRequest,
    projection_snapshot, requested_pairs,
};
use super::read::{
    ACTIVE_RUN_STATUSES, ActionImageRow, ActiveSubagentRun, BotReplyQuery, CompletionTaskIds,
    DeliveryContext, DeliveryContextQuery, FILE_COLUMNS, FileSearch, FileSearchMatch,
    HandoffBudgetRequest, HistoryRequest, HistorySearchRequest, HistorySnapshot,
    HistoryWindowRequest, LaneRunQuery, LaneRuns, MESSAGE_CURSOR_COLUMNS, MessageCursorReadRow,
    MessageSearch, NotificationRow, PG_ACTION_COLUMNS, PG_MESSAGE_COLUMNS, PG_PAGE_COLUMNS,
    PG_PAGE_VERSION_COLUMNS, PG_QUESTION_COLUMNS, PG_RUN_COLUMNS, PG_THREAD_COLUMNS,
    PageVersionReadRow, PendingDeliveryQuery, QuestionReadRow, QueuePlaceQuery, ReadRequest,
    ReadResponse, RunActionTool, RunIdentityRow, RunListQuery, RunReadRequest, RunReadRow,
    RunSnapshot, RunSnapshotBatch, RunUsageRow, StandingBaselineCandidateRow,
    StandingBaselineRequest, StandingHistoryRow, StandingOccurrence, SteerMessages, SubagentQuery,
    SubagentReadRow, TASK_COLUMNS, TERMINAL_RUN_STATUSES, ThreadActivity, ThreadActivityRequest,
    bot_usages, optional_id, ordered_events, read_limit, search_like_pattern, sorted_unique_ids,
    standing_baseline_from_rows, total,
};
use super::rows::postgres::{decode_event, decode_usage_row};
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
/// The portable column list of `channel_connections`.
pub(crate) const CONNECTION_COLUMNS: &str = "id, user_id, channel_kind, target_bot_id, external_bot_id, \
     external_user_id, base_url, sync_cursor, last_context_token, last_inbound_at, sync_mode, \
     status, token_generation, paused_until, last_error, poller_pod_id, poller_lease_until, \
     created_at, updated_at";
const PG_MAX_BIND_PARAMETERS: usize = 65_535;
/// Space, pattern, since, until, and limit remain outside every chat chunk.
const PG_SEARCH_FIXED_PARAMETERS: usize = 5;
const PG_SEARCH_CHAT_CHUNK: usize = PG_MAX_BIND_PARAMETERS - PG_SEARCH_FIXED_PARAMETERS;

/// The PostgreSQL Record backend.
///
/// Record writes take `write_lock` before the Space semaphore. Identity writes
/// and cold-Space purge use the semaphore independently and never wait for this
/// lock, so they do not invert that order.
pub(crate) struct PostgresStore {
    pool: PgPool,
    space_id: Id,
    space_scope: String,
    /// Queues writers before they compete with readers for Space permits.
    write_lock: Mutex<()>,
    semaphore: Arc<Semaphore>,
    lease: SpaceLease,
    closed: AtomicBool,
    /// Last `space_next_wakeups` value committed on this lease; `None` forces
    /// the next planned commit to write so a freshly acquired lease never drops
    /// its initial persistence.
    last_persisted_wakeup: std::sync::Mutex<Option<Option<Timestamp>>>,
    #[cfg(test)]
    wakeup_write_count: std::sync::atomic::AtomicU64,
    #[cfg(feature = "test-support")]
    refused_appends: std::sync::Mutex<Vec<String>>,
    #[cfg(feature = "test-support")]
    refused_appends_before_commit: std::sync::Mutex<Vec<String>>,
    #[cfg(feature = "test-support")]
    refused_push_saves: AtomicU32,
    /// Raw fixtures bypass the production marker gate unless a test explicitly
    /// enforces it. Production builds have no such bypass.
    #[cfg(feature = "test-support")]
    marker_guard_bypass: AtomicBool,
}

/// A reader that survives the writer and never releases its lease.
pub(crate) struct PostgresReader {
    pool: PgPool,
    space_id: Id,
}

impl ReadBackend for PostgresReader {
    fn events_from(
        &self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'_, Result<EventPage, StoreError>> {
        Box::pin(read_events(&self.pool, self.space_id, cursor, limit))
    }

    fn routing_for<'a>(
        &'a self,
        ids: &'a RoutingIds,
    ) -> BoxFuture<'a, Result<Routing, StoreError>> {
        Box::pin(read_routing(&self.pool, self.space_id, ids))
    }

    fn standing_prompt_source(
        &self,
        work: Id,
    ) -> BoxFuture<'_, Result<Option<(String, Id)>, StoreError>> {
        Box::pin(read_standing_prompt_source(&self.pool, self.space_id, work))
    }

    fn projection_read(
        &self,
        request: ReadRequest,
    ) -> BoxFuture<'_, Result<ReadResponse, StoreError>> {
        Box::pin(read_projection_snapshot(&self.pool, self.space_id, request))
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
        Box::pin(self.events_from(cursor, limit))
    }

    fn routing_for<'a>(
        &'a self,
        ids: &'a RoutingIds,
    ) -> BoxFuture<'a, Result<Routing, StoreError>> {
        Box::pin(read_routing(&self.pool, self.space_id, ids))
    }

    fn standing_prompt_source(
        &self,
        work: Id,
    ) -> BoxFuture<'_, Result<Option<(String, Id)>, StoreError>> {
        Box::pin(read_standing_prompt_source(&self.pool, self.space_id, work))
    }

    fn projection_read(
        &self,
        request: ReadRequest,
    ) -> BoxFuture<'_, Result<ReadResponse, StoreError>> {
        Box::pin(read_projection_snapshot(&self.pool, self.space_id, request))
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
    pub(crate) async fn open(pool: PgPool, space_id: Id) -> Result<Self, StoreError> {
        let control_pool = crate::postgres::control_pool_from(&pool)
            .await
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        Self::open_postgres_with_control(pool, control_pool, space_id, None).await
    }

    /// Opens a Space with the process-wide isolated control pool.
    pub async fn open_postgres_with_control(
        pool: PgPool,
        control_pool: PgPool,
        space_id: Id,
        node: Option<Arc<ClusterNode>>,
    ) -> Result<Self, StoreError> {
        verify_runtime_role(&pool)
            .await
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        verify_schema_versions(&pool)
            .await
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        // The current projection manifest is this build's writer contract and
        // needs only the expanded schema 38 tables that admission verified
        // above. The v38 contract phase is separate and does not gate startup.
        // An N-1 writer that meets a newer manifest refuses its own append and
        // rebuilds from seq0 rather than writing over newer projection tables.
        let node = if let Some(node) = node {
            node
        } else {
            ClusterNode::start(
                control_pool.clone(),
                std::env::var("NEHA_POD_ADDR").unwrap_or_default(),
            )
            .await?
        };
        let lease = SpaceLease::acquire(control_pool, space_id, node).await?;
        let opened = async {
            let space_scope = initialize_metadata(&pool, space_id, &lease).await?;
            Ok::<Self, StoreError>(Self {
                pool,
                space_id,
                space_scope,
                write_lock: Mutex::new(()),
                semaphore: space_semaphore(space_id),
                lease: lease.clone(),
                closed: AtomicBool::new(false),
                last_persisted_wakeup: std::sync::Mutex::new(None),
                #[cfg(test)]
                wakeup_write_count: std::sync::atomic::AtomicU64::new(0),
                #[cfg(feature = "test-support")]
                refused_appends: std::sync::Mutex::new(Vec::new()),
                #[cfg(feature = "test-support")]
                refused_appends_before_commit: std::sync::Mutex::new(Vec::new()),
                #[cfg(feature = "test-support")]
                refused_push_saves: AtomicU32::new(0),
                #[cfg(feature = "test-support")]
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
    pub(crate) fn wakeup_write_count(&self) -> u64 {
        self.wakeup_write_count.load(Ordering::Relaxed)
    }

    async fn begin_write(
        &self,
    ) -> Result<(sqlx::Transaction<'static, sqlx::Postgres>, i64), StoreError> {
        self.lease.assert_live()?;
        let mut transaction = self.pool.begin().await?;
        self.lease.assert_owner(&mut transaction).await?;
        let last: i64 = space_query_scalar(
            self.space_id,
            "SELECT last_seq FROM space_cursors FOR UPDATE",
        )
        .fetch_one(&mut *transaction)
        .await?;
        Ok((transaction, last))
    }

    /// Stores one sealed auxiliary secret, replacing its previous value.
    #[doc(hidden)]
    pub async fn put_secret(&self, name: String, ciphertext: Vec<u8>) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        space_query(
            self.space_id,
            "INSERT INTO space_secrets (name, ciphertext, updated_at) VALUES (?, ?, ?) \
             ON CONFLICT(space_id, name) DO UPDATE SET ciphertext = excluded.ciphertext, \
             updated_at = excluded.updated_at",
        )
        .bind(name)
        .bind(ciphertext)
        .bind(Timestamp::now().as_microseconds())
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Replaces one sealed secret only while it still holds `expected`.
    pub(crate) async fn replace_secret(
        &self,
        name: &str,
        expected: &[u8],
        ciphertext: Vec<u8>,
    ) -> Result<bool, StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        let updated = space_query(
            self.space_id,
            "UPDATE space_secrets SET ciphertext = ?, updated_at = ? \
             WHERE name = ? AND ciphertext = ?",
        )
        .bind(ciphertext)
        .bind(Timestamp::now().as_microseconds())
        .bind(name)
        .bind(expected)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(updated.rows_affected() == 1)
    }

    /// Returns the stored ciphertext for one auxiliary secret.
    pub(crate) async fn secret(&self, name: &str) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(space_query_scalar(
            self.space_id,
            "SELECT ciphertext FROM space_secrets WHERE name = ?",
        )
        .bind(name)
        .fetch_optional(&self.pool)
        .await?)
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
            let mut query = space_query(
                self.space_id,
                &format!(
                    "SELECT name, ciphertext FROM space_secrets WHERE name IN ({placeholders})"
                ),
            );
            for name in batch {
                query = query.bind(name);
            }
            let rows = query.fetch_all(&self.pool).await?;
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
        if space_scope != self.space_scope() {
            return Err(corrupt(
                "the master-key scope does not belong to this Space",
            ));
        }
        Ok(
            space_query_scalar(self.space_id, "SELECT ciphertext FROM space_master_keys")
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Inserts a sealed master key only when this Space has none.
    pub(crate) async fn get_or_create_master_key(
        &self,
        space_scope: String,
        ciphertext: Vec<u8>,
    ) -> Result<Vec<u8>, StoreError> {
        if space_scope != self.space_scope() {
            return Err(corrupt(
                "the master-key scope does not belong to this Space",
            ));
        }
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        space_query(
            self.space_id,
            "INSERT INTO space_master_keys (ciphertext, created_at, kek_version) \
             VALUES (?, ?, 1) ON CONFLICT(space_id) DO NOTHING",
        )
        .bind(ciphertext)
        .bind(Timestamp::now().as_microseconds())
        .execute(&mut *transaction)
        .await?;
        let stored: Vec<u8> =
            space_query_scalar(self.space_id, "SELECT ciphertext FROM space_master_keys")
                .fetch_one(&mut *transaction)
                .await?;
        transaction.commit().await?;
        Ok(stored)
    }

    /// Returns whether any master-key-encrypted table holds a row.
    pub(crate) async fn has_encrypted_rows(&self) -> Result<bool, StoreError> {
        for table in ["space_secrets", "vault_values"] {
            let exists: bool = space_query_scalar(
                self.space_id,
                &format!("SELECT EXISTS(SELECT 1 FROM {table})"),
            )
            .fetch_one(&self.pool)
            .await?;
            if exists {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Returns whether the one-time legacy auxiliary import committed.
    pub(crate) async fn legacy_import_done(&self) -> Result<bool, StoreError> {
        Ok(space_query_scalar(
            self.space_id,
            "SELECT EXISTS(SELECT 1 FROM meta WHERE key = 'legacy_import_done')",
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// Inserts a sealed secret only when its name is absent.
    pub(crate) async fn get_or_create_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> Result<Vec<u8>, StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        space_query(
            self.space_id,
            "INSERT INTO space_secrets (name, ciphertext, updated_at) VALUES (?, ?, ?) \
             ON CONFLICT(space_id, name) DO NOTHING",
        )
        .bind(&name)
        .bind(ciphertext)
        .bind(Timestamp::now().as_microseconds())
        .execute(&mut *transaction)
        .await?;
        let stored: Vec<u8> = space_query_scalar(
            self.space_id,
            "SELECT ciphertext FROM space_secrets WHERE name = ?",
        )
        .bind(name)
        .fetch_one(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(stored)
    }

    /// Removes one auxiliary secret.
    pub(crate) async fn delete_secret(&self, name: String) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        space_query(self.space_id, "DELETE FROM space_secrets WHERE name = ?")
            .bind(name)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Removes every auxiliary secret whose name starts with `prefix`.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) async fn delete_secrets(&self, prefix: String) -> Result<(), StoreError> {
        let prefix_chars = i32::try_from(prefix.chars().count())
            .map_err(|_| corrupt("secret prefix exceeds database range"))?;
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        space_query(
            self.space_id,
            "DELETE FROM space_secrets WHERE substr(name, 1, ?) = ?",
        )
        .bind(prefix_chars)
        .bind(prefix)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Returns every stored Web Push subscription.
    pub(crate) async fn push_subscriptions(
        &self,
    ) -> Result<Vec<StoredPushSubscription>, StoreError> {
        let rows = space_query(
            self.space_id,
            "SELECT endpoint, account_id, session_id, p256dh, auth, created_at \
             FROM push_subscriptions ORDER BY created_at, endpoint",
        )
        .fetch_all(&self.pool)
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
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        #[cfg(feature = "test-support")]
        let refuse_before_commit = self.refused_push_saves.swap(0, Ordering::SeqCst) != 0;
        #[cfg(not(feature = "test-support"))]
        let refuse_before_commit = false;
        let (mut transaction, _) = self.begin_write().await?;
        let rows = space_query(
            self.space_id,
            "SELECT endpoint, created_at FROM push_subscriptions",
        )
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
                space_query(
                    self.space_id,
                    "DELETE FROM push_subscriptions WHERE endpoint = ?",
                )
                .bind(endpoint)
                .execute(&mut *transaction)
                .await?;
            }
        }
        for subscription in &subscriptions {
            space_query(
                self.space_id,
                "INSERT INTO push_subscriptions \
                 (endpoint, account_id, session_id, p256dh, auth, created_at) \
                 VALUES (?, ?, ?, ?, ?, ?) \
                 ON CONFLICT(space_id, endpoint) DO UPDATE SET account_id = excluded.account_id, \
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

    /// Returns every external channel connection of this Space.
    pub(crate) async fn channel_connections(
        &self,
    ) -> Result<Vec<StoredChannelConnection>, StoreError> {
        let rows = space_query(
            self.space_id,
            &format!(
                "SELECT {CONNECTION_COLUMNS} FROM channel_connections ORDER BY created_at, id"
            ),
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(channel_connection_from_row).collect()
    }

    /// Returns one external channel connection.
    #[allow(dead_code)]
    // Read by the Store contract tests; runtime paths patch single fields.
    pub(crate) async fn channel_connection(
        &self,
        id: Id,
    ) -> Result<Option<StoredChannelConnection>, StoreError> {
        let row = space_query(
            self.space_id,
            &format!("SELECT {CONNECTION_COLUMNS} FROM channel_connections WHERE id = ?"),
        )
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(channel_connection_from_row).transpose()
    }

    /// Inserts or replaces one external channel connection.
    #[allow(dead_code)]
    pub(crate) async fn save_channel_connection(
        &self,
        row: StoredChannelConnection,
    ) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        space_query(
            self.space_id,
            "INSERT INTO channel_connections (id, user_id, channel_kind, target_bot_id, \
             external_bot_id, external_user_id, base_url, sync_cursor, last_context_token, \
             last_inbound_at, sync_mode, status, token_generation, paused_until, last_error, \
             poller_pod_id, poller_lease_until, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(space_id, id) DO UPDATE SET user_id = excluded.user_id, \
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

    /// Removes one connection and every Run origin that points at it.
    #[allow(dead_code)]
    pub(crate) async fn delete_channel_connection(&self, id: Id) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        space_query(
            self.space_id,
            "DELETE FROM channel_run_origins WHERE connection_id = ?",
        )
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
        space_query(
            self.space_id,
            "DELETE FROM channel_inbound_messages WHERE connection_id = ?",
        )
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
        space_query(
            self.space_id,
            "DELETE FROM channel_approval_tags WHERE connection_id = ?",
        )
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
        space_query(
            self.space_id,
            "DELETE FROM channel_connections WHERE id = ?",
        )
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Claims the poller lease for one active connection.
    ///
    /// One statement decides the claim with the database clock, so Pods on
    /// different hosts cannot race the lease through clock skew.
    pub(crate) async fn claim_channel_connection(
        &self,
        id: Id,
        pod_id: &str,
        lease_us: i64,
    ) -> Result<bool, StoreError> {
        let _write = self.write_lock.lock().await;
        let result = space_raw_query(
            self.space_id,
            "UPDATE channel_connections \
                SET poller_pod_id = $2, \
                    poller_lease_until = (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT + $3, \
                    updated_at = (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT \
              WHERE id = $1 AND status = 'active' \
                AND (poller_pod_id IS NULL OR poller_pod_id = $2 \
                     OR poller_lease_until IS NULL \
                     OR poller_lease_until < (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT)",
        )
        .bind(id.to_string())
        .bind(pod_id)
        .bind(lease_us)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Reports whether one external message was already routed.
    pub(crate) async fn channel_inbound_seen(
        &self,
        connection: Id,
        message_id: String,
    ) -> Result<bool, StoreError> {
        let seen: i64 = space_query_scalar(
            self.space_id,
            "SELECT COUNT(*) FROM channel_inbound_messages \
             WHERE connection_id = ? AND message_id = ?",
        )
        .bind(connection.to_string())
        .bind(message_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(seen > 0)
    }

    /// Claims one external message for delivery; false means it was claimed.
    pub(crate) async fn begin_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        created_at: i64,
    ) -> Result<bool, StoreError> {
        let result = space_query(
            self.space_id,
            "INSERT INTO channel_inbound_messages \
             (connection_id, message_id, action, created_at) VALUES (?, ?, 'inflight', ?) \
             ON CONFLICT(space_id, connection_id, message_id) DO NOTHING",
        )
        .bind(connection.to_string())
        .bind(message_id)
        .bind(created_at)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Records that one external message was routed.
    pub(crate) async fn mark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        action: String,
        created_at: i64,
    ) -> Result<(), StoreError> {
        space_query(
            self.space_id,
            "INSERT INTO channel_inbound_messages \
             (connection_id, message_id, action, created_at) VALUES (?, ?, ?, ?) \
             ON CONFLICT(space_id, connection_id, message_id) \
             DO UPDATE SET action = excluded.action",
        )
        .bind(connection.to_string())
        .bind(message_id)
        .bind(action)
        .bind(created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Forgets one routed-message receipt so a failed delivery retries.
    pub(crate) async fn unmark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
    ) -> Result<(), StoreError> {
        space_query(
            self.space_id,
            "DELETE FROM channel_inbound_messages \
             WHERE connection_id = ? AND message_id = ?",
        )
        .bind(connection.to_string())
        .bind(message_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Removes the routed-message records of one connection.
    pub(crate) async fn delete_channel_inbound(&self, connection: Id) -> Result<(), StoreError> {
        space_query(
            self.space_id,
            "DELETE FROM channel_inbound_messages WHERE connection_id = ?",
        )
        .bind(connection.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Writes one connection's poll cursor without touching its other fields.
    pub(crate) async fn update_channel_cursor(
        &self,
        id: Id,
        generation: i64,
        pod_id: String,
        cursor: String,
    ) -> Result<bool, StoreError> {
        let result = space_query(
            self.space_id,
            "UPDATE channel_connections SET sync_cursor = ?, \
             updated_at = (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT \
             WHERE id = ? AND token_generation = ? AND poller_pod_id = ?",
        )
        .bind(cursor)
        .bind(id.to_string())
        .bind(generation)
        .bind(pod_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Resumes one connection only when its pause has expired.
    pub(crate) async fn resume_channel_inbound(
        &self,
        id: Id,
        generation: i64,
        now: i64,
    ) -> Result<bool, StoreError> {
        let result = space_query(
            self.space_id,
            "UPDATE channel_connections SET status = 'active', last_error = NULL, \
             paused_until = NULL, \
             updated_at = (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT \
             WHERE id = ? AND token_generation = ? AND status = 'paused' \
               AND (paused_until IS NULL OR paused_until <= ?)",
        )
        .bind(id.to_string())
        .bind(generation)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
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
        let result = space_query(
            self.space_id,
            "UPDATE channel_connections SET status = ?, last_error = ?, \
             paused_until = ?, updated_at = (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT \
             WHERE id = ? AND token_generation = ?",
        )
        .bind(status)
        .bind(last_error)
        .bind(paused_until)
        .bind(id.to_string())
        .bind(generation)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Changes one connection's target without touching poll state.
    pub(crate) async fn update_channel_target(
        &self,
        id: Id,
        target: Option<Id>,
    ) -> Result<(), StoreError> {
        space_query(
            self.space_id,
            "UPDATE channel_connections SET target_bot_id = ?, \
             updated_at = (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT WHERE id = ?",
        )
        .bind(target.map(|id| id.to_string()))
        .bind(id.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Changes one connection's sync mode without touching poll state.
    pub(crate) async fn update_channel_sync_mode(
        &self,
        id: Id,
        mode: String,
    ) -> Result<(), StoreError> {
        space_query(
            self.space_id,
            "UPDATE channel_connections SET sync_mode = ?, \
             updated_at = (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT WHERE id = ?",
        )
        .bind(mode)
        .bind(id.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Records one inbound message's reply context without touching the cursor.
    pub(crate) async fn record_channel_inbound(
        &self,
        id: Id,
        context_token: String,
        last_inbound_at: i64,
        updated_at: i64,
    ) -> Result<(), StoreError> {
        space_query(
            self.space_id,
            "UPDATE channel_connections SET last_context_token = ?, \
             last_inbound_at = ?, updated_at = ? WHERE id = ?",
        )
        .bind(context_token)
        .bind(last_inbound_at)
        .bind(updated_at)
        .bind(id.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Returns the connection that started one Run, when a channel did.
    pub(crate) async fn channel_run_origin(&self, run: Id) -> Result<Option<Id>, StoreError> {
        let text: Option<String> = space_query_scalar(
            self.space_id,
            "SELECT connection_id FROM channel_run_origins WHERE run_id = ?",
        )
        .bind(run.to_string())
        .fetch_optional(&self.pool)
        .await?;
        parse_id(text)
    }

    /// Records the connection that started one Run, idempotently.
    pub(crate) async fn record_channel_run_origin(
        &self,
        run: Id,
        connection: Id,
    ) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        space_query(
            self.space_id,
            "INSERT INTO channel_run_origins (run_id, connection_id, created_at) \
             VALUES (?, ?, ?) ON CONFLICT(space_id, run_id) DO NOTHING",
        )
        .bind(run.to_string())
        .bind(connection.to_string())
        .bind(Timestamp::now().as_microseconds())
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Removes every Run origin of one connection.
    pub(crate) async fn delete_channel_run_origins(
        &self,
        connection: Id,
    ) -> Result<u64, StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        let result = space_query(
            self.space_id,
            "DELETE FROM channel_run_origins WHERE connection_id = ?",
        )
        .bind(connection.to_string())
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(result.rows_affected())
    }

    /// Disables every connection of one User and returns their identifiers.
    pub(crate) async fn disable_channel_connections_for_user(
        &self,
        user: Id,
    ) -> Result<Vec<Id>, StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        let rows = space_query(
            self.space_id,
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

    /// Makes the next Push subscription save fail before commit, once.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn fail_next_push_subscription_save_for_test(&self) {
        self.refused_push_saves.fetch_add(1, Ordering::SeqCst);
    }

    /// Imports legacy files without replacing rows the database already owns.
    pub(crate) async fn import_legacy_state(
        &self,
        secrets: Vec<StoredSecret>,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        for secret in secrets {
            space_query(
                self.space_id,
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
            space_query(
                self.space_id,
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
        space_query(
            self.space_id,
            "INSERT INTO meta (key, value) VALUES ('legacy_import_done', ?) \
             ON CONFLICT(space_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(Timestamp::now().as_microseconds().to_string())
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Makes the next append whose fingerprint starts with `prefix` fail.
    #[cfg(feature = "test-support")]
    pub fn refuse_next_append_matching_for_test(&self, prefix: impl Into<String>) {
        self.refused_appends
            .lock()
            .expect("refused append list")
            .push(prefix.into());
    }

    #[cfg(feature = "test-support")]
    #[allow(dead_code)]
    pub fn enforce_projection_marker_guard_for_test(&self) {
        self.marker_guard_bypass.store(false, Ordering::SeqCst);
    }

    /// Appends one command atomically.
    pub async fn append(&self, request: AppendRequest) -> Result<AppendResult, StoreError> {
        Ok(self.append_inner(request, None).await?.result)
    }

    /// Appends one command after its caller validates a commit plan in this transaction.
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
        super::append_rules::validate(&request)?;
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

        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, last) = self.begin_write().await?;
        let existing = space_query(
            self.space_id,
            "SELECT fingerprint, first_seq, last_seq, result FROM commands \
             WHERE command_id = ?",
        )
        .bind(request.command.to_string())
        .fetch_optional(&mut *transaction)
        .await?;
        if let Some(row) = existing {
            let fingerprint: String = row.try_get("fingerprint")?;
            let first: i64 = row.try_get("first_seq")?;
            let last: i64 = row.try_get("last_seq")?;
            let stored: Option<String> = row.try_get("result")?;
            let result =
                super::append_rules::replay_result(&request, &fingerprint, stored.as_deref())?;
            let events = load_range(&mut transaction, self.space_id, first, last).await?;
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

        let expected_seq =
            Seq::from_i64(last).ok_or_else(|| corrupt("last_seq is not a cursor"))?;
        let enforce_marker = {
            #[cfg(not(feature = "test-support"))]
            {
                true
            }
            #[cfg(feature = "test-support")]
            {
                !self.marker_guard_bypass.load(Ordering::SeqCst)
            }
        };
        if planner.is_some() && enforce_marker {
            let rows = space_raw_query(
                self.space_id,
                "SELECT key, value FROM meta WHERE space_id = $1 AND key IN \
                 ('projection_seq', 'hot_state_manifest_version')",
            )
            .bind(*self.space_id.as_uuid())
            .fetch_all(&mut *transaction)
            .await?;
            let mut projection_seq = None;
            let mut manifest = None;
            for row in rows {
                let key: String = row.try_get("key")?;
                let value: String = row.try_get("value")?;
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
        let drafts = request.events;
        let plan = if let Some(planner) = planner {
            Some(planner(expected_seq, &events, at)?)
        } else {
            None
        };
        for (draft, event) in drafts.into_iter().zip(&events) {
            insert_event(
                &mut transaction,
                self.space_id,
                event.seq,
                &draft,
                event.at,
                request.command,
            )
            .await?;
        }
        let last = events.last().map_or(last, |event| event.seq.as_i64());
        space_query(self.space_id, "UPDATE space_cursors SET last_seq = ?")
            .bind(last)
            .execute(&mut *transaction)
            .await?;
        let stored_result = super::append_rules::stored_result(request.result.as_ref())?;
        space_query(
            self.space_id,
            "INSERT INTO commands \
             (command_id, fingerprint, first_seq, last_seq, result) VALUES (?, ?, ?, ?, ?)",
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
            let updated = space_query(
                self.space_id,
                "UPDATE commands SET result = ? WHERE command_id = ?",
            )
            .bind(stored)
            .bind(confirmation.command.to_string())
            .execute(&mut *transaction)
            .await?;
            if updated.rows_affected() != 1 {
                return Err(corrupt("the command to confirm is not recorded"));
            }
        }
        for run in finished_runs {
            space_query(self.space_id, "DELETE FROM run_continuations WHERE run = ?")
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
                    space_query(
                        self.space_id,
                        "INSERT INTO run_continuations \
                         (run, step, protocol, provider, model, state) VALUES (?, ?, ?, ?, ?, ?) \
                         ON CONFLICT(space_id, run, step) DO UPDATE SET protocol = excluded.protocol, \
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
                    space_query(
                        self.space_id,
                        "DELETE FROM run_continuations WHERE run = ? AND step = ?",
                    )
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
                    space_query(
                        self.space_id,
                        "INSERT INTO run_reasoning \
                         (run, step, text, preview, text_bytes, omitted_bytes, redacted) \
                         VALUES (?, ?, ?, ?, ?, ?, ?) \
                         ON CONFLICT(space_id, run, step) DO UPDATE SET text = excluded.text, \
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
                    space_query(
                        self.space_id,
                        "DELETE FROM run_reasoning WHERE run = ? AND step = ?",
                    )
                    .bind(run)
                    .bind(step)
                    .execute(&mut *transaction)
                    .await?;
                }
            }
        }
        if let Some(metadata) = request.run_metadata {
            space_query(
                self.space_id,
                "INSERT INTO run_metadata (run, model_name, thinking_level) VALUES (?, ?, ?) \
                 ON CONFLICT(space_id, run) DO UPDATE SET model_name = excluded.model_name, \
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
                    space_query(
                        self.space_id,
                        "INSERT INTO vault_values (entry, owner, sealed, ciphertext) \
                         VALUES (?, ?, ?, ?) \
                         ON CONFLICT(space_id, entry) DO UPDATE SET owner = excluded.owner, \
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
                    space_query(self.space_id, "DELETE FROM vault_values WHERE entry = ?")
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
                    space_query(
                        self.space_id,
                        "INSERT INTO space_secrets (name, ciphertext, updated_at) VALUES (?, ?, ?) \
                         ON CONFLICT(space_id, name) DO UPDATE SET ciphertext = excluded.ciphertext, \
                         updated_at = excluded.updated_at",
                    )
                    .bind(name)
                    .bind(ciphertext)
                    .bind(secret_updated_at)
                    .execute(&mut *transaction)
                    .await?;
                }
                SecretWrite::Delete { name } => {
                    space_query(self.space_id, "DELETE FROM space_secrets WHERE name = ?")
                        .bind(name)
                        .execute(&mut *transaction)
                        .await?;
                }
                SecretWrite::DeletePrefix { prefix } => {
                    let prefix_chars = i32::try_from(prefix.chars().count())
                        .map_err(|_| corrupt("secret prefix exceeds database range"))?;
                    space_query(
                        self.space_id,
                        "DELETE FROM space_secrets WHERE substr(name, 1, ?) = ?",
                    )
                    .bind(prefix_chars)
                    .bind(prefix)
                    .execute(&mut *transaction)
                    .await?;
                }
            }
        }
        if let Some(write) = request.quota_policy_write {
            apply_postgres_quota_policy_write(&mut transaction, self.space_id, write).await?;
        }

        let mut wrote_wakeup: Option<Option<Timestamp>> = None;
        if let Some(plan) = &plan {
            crate::entities::write_postgres_entities(
                &mut transaction,
                self.space_id,
                plan.entity_mutations(),
            )
            .await?;
            crate::projection::write_postgres_projections(
                &mut transaction,
                self.space_id,
                plan.projection_mutations(),
            )
            .await?;
            let desired_wakeup = plan.next_wakeup_at();
            let should_write_wakeup = plan.wakeup_affected()
                || *self
                    .last_persisted_wakeup
                    .lock()
                    .expect("wakeup cache lock")
                    != Some(desired_wakeup);
            if should_write_wakeup {
                cluster::write_next_wakeup(&mut transaction, self.space_id, desired_wakeup).await?;
                wrote_wakeup = Some(desired_wakeup);
            }
            crate::projection::write_postgres_marker(
                &mut transaction,
                self.space_id,
                events.last().expect("nonempty append").seq,
            )
            .await?;
        } else {
            crate::projection::invalidate_postgres_marker(&mut transaction, self.space_id).await?;
        }
        if refuse_before_commit {
            return Err(StoreError::Corrupt(
                "a test refused this append before commit".to_owned(),
            ));
        }
        if plan.is_some() {
            if let Err(error) = transaction.commit().await {
                *self
                    .last_persisted_wakeup
                    .lock()
                    .expect("wakeup cache lock") = None;
                return Err(StoreError::CommitUnknown(format!(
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
            transaction.commit().await?;
            *self
                .last_persisted_wakeup
                .lock()
                .expect("wakeup cache lock") = None;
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

    /// Reads up to `limit` events after a cursor.
    pub async fn events_from(&self, cursor: Seq, limit: usize) -> Result<EventPage, StoreError> {
        read_events(&self.pool, self.space_id, cursor, limit).await
    }

    /// Returns the cursor of the last recorded event.
    pub async fn last_seq(&self) -> Result<Seq, StoreError> {
        let last: i64 = space_query_scalar(self.space_id, "SELECT last_seq FROM space_cursors")
            .fetch_one(&self.pool)
            .await?;
        Seq::from_i64(last).ok_or_else(|| corrupt("last_seq is not a cursor"))
    }

    /// Reads markers and required DTO rows from one repeatable-read snapshot.
    pub(crate) async fn projection_metadata(&self) -> Result<ProjectionMetadata, StoreError> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *transaction)
            .await?;
        let last: i64 = space_raw_query_scalar(
            self.space_id,
            "SELECT last_seq FROM space_cursors WHERE space_id = $1",
        )
        .bind(*self.space_id.as_uuid())
        .fetch_one(&mut *transaction)
        .await?;
        let last_seq = Seq::from_i64(last).ok_or_else(|| corrupt("last_seq is not a cursor"))?;
        let shape = space_raw_query(
            self.space_id,
            "SELECT COUNT(*) AS event_count, COALESCE(MIN(seq), 0) AS min_seq, \
             COALESCE(MAX(seq), 0) AS max_seq FROM events WHERE space_id = $1",
        )
        .bind(*self.space_id.as_uuid())
        .fetch_one(&mut *transaction)
        .await?;
        let event_count: i64 = shape.try_get("event_count")?;
        let min_seq: i64 = shape.try_get("min_seq")?;
        let max_seq: i64 = shape.try_get("max_seq")?;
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
        let rows = space_raw_query(
            self.space_id,
            "SELECT key, value FROM meta WHERE space_id = $1 AND key = ANY($2)",
        )
        .bind(*self.space_id.as_uuid())
        .bind(MARKER_KEYS.to_vec())
        .fetch_all(&mut *transaction)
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
        // Probe the catalog before reading a projection table so a database
        // that predates the schema 38 File-scope table reports untrusted
        // metadata rather than a SQL error.
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT table_name FROM information_schema.tables \
             WHERE table_schema = current_schema()",
        )
        .fetch_all(&mut *transaction)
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
            let entity_rows = space_raw_query(
                self.space_id,
                "SELECT kind, entity_id, dto_version, data_json, updated_seq FROM space_entities \
                 WHERE space_id = $1 ORDER BY kind, entity_id",
            )
            .bind(*self.space_id.as_uuid())
            .fetch_all(&mut *transaction)
            .await?;
            metadata.entities = Some(
                entity_rows
                    .into_iter()
                    .map(|row| {
                        Ok(StoredEntityRow {
                            kind: row.try_get("kind")?,
                            entity_id: row.try_get("entity_id")?,
                            dto_version: i64::from(row.try_get::<i32, _>("dto_version")?),
                            data_json: row.try_get("data_json")?,
                            updated_seq: row.try_get("updated_seq")?,
                        })
                    })
                    .collect::<Result<Vec<_>, sqlx::Error>>()?,
            );
        }
        if metadata.needs_hot_projections() {
            let task_rows = space_raw_query(
                self.space_id,
                "SELECT task_id, group_id, root_message_id, thread_id, owner_id, assignee_id, \
                        state, active_run_id, claimed_by_id, created, changed_seq, tags_json, needs_json \
                 FROM proj_tasks WHERE space_id = $1 ORDER BY task_id",
            )
            .bind(*self.space_id.as_uuid())
            .fetch_all(&mut *transaction)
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

            let page_rows = space_raw_query(
                self.space_id,
                "SELECT page_id, owner_id, access, chat_id, bot_id, read_only, seq \
                 FROM proj_pages WHERE space_id = $1 ORDER BY page_id",
            )
            .bind(*self.space_id.as_uuid())
            .fetch_all(&mut *transaction)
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
                        read_only: i64::from(row.try_get::<i32, _>("read_only")?),
                        seq: row.try_get("seq")?,
                    })
                })
                .collect::<Result<Vec<_>, sqlx::Error>>()?;

            let approval_rows = space_raw_query(
                self.space_id,
                "SELECT approval_id, run_id, decided, expired, seq, card_json \
                 FROM proj_approvals \
                 WHERE space_id = $1 \
                   AND ((decided IS NULL AND expired = 0) \
                        OR run_id IN ( \
                            SELECT run_id FROM proj_runs \
                            WHERE space_id = $1 AND status IN ('queued', 'running', 'waiting') \
                        )) \
                 ORDER BY seq ASC, approval_id ASC",
            )
            .bind(*self.space_id.as_uuid())
            .fetch_all(&mut *transaction)
            .await?;
            let approvals = approval_rows
                .into_iter()
                .map(|row| {
                    Ok(StoredApprovalRow {
                        approval_id: row.try_get("approval_id")?,
                        run_id: row.try_get("run_id")?,
                        decided: row.try_get::<Option<i32>, _>("decided")?.map(i64::from),
                        expired: i64::from(row.try_get::<i32, _>("expired")?),
                        seq: row.try_get("seq")?,
                        card_json: row.try_get("card_json")?,
                    })
                })
                .collect::<Result<Vec<_>, sqlx::Error>>()?;

            let active_run_rows = space_raw_query(
                self.space_id,
                "SELECT run_id, status, seq, steps_json, actions_json \
                 FROM proj_runs \
                 WHERE space_id = $1 AND status IN ('queued', 'running', 'waiting') \
                 ORDER BY run_id",
            )
            .bind(*self.space_id.as_uuid())
            .fetch_all(&mut *transaction)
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
                let exists: bool = space_raw_query_scalar(
                    self.space_id,
                    &format!(
                        "SELECT EXISTS(SELECT 1 FROM {} WHERE space_id = $1)",
                        table.name()
                    ),
                )
                .bind(*self.space_id.as_uuid())
                .fetch_one(&mut *transaction)
                .await?;
                has_projection_rows |= exists;
            }
            metadata.has_projection_rows = Some(has_projection_rows);
        }
        transaction.commit().await?;
        Ok(metadata)
    }

    /// Rebuilds every read model from seq0 while holding the normal writer
    /// lock, semaphore, cursor fence, and Space lease.
    pub async fn rebuild_projections(&self) -> Result<(State, Seq), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, last) = self.begin_write().await?;
        crate::projection::reset_postgres_projections(&mut transaction, self.space_id).await?;
        transaction.commit().await.map_err(|error| {
            StoreError::CommitUnknown(format!("PostgreSQL rebuild reset failed: {error}"))
        })?;
        let last = Seq::from_i64(last).ok_or_else(|| corrupt("last_seq is not a cursor"))?;
        let mut state = State::default();
        let mut wakeup = WakeupState::from_state(&state).map_err(StoreError::Corrupt)?;
        let mut cursor = Seq::ZERO;
        let mut applied_seq = Seq::ZERO;
        while cursor < last {
            let page = {
                let mut connection = self.pool.acquire().await?;
                let mut transaction = connection.begin().await?;
                let page = read_raw_events_from(&mut transaction, self.space_id, cursor, PAGE_SIZE)
                    .await?;
                transaction.commit().await?;
                page
            };
            if page.next <= cursor {
                return Err(corrupt("projection replay made no progress"));
            }
            let events = page.clone().into_events_until(cursor, last)?;
            cursor = page.next;
            if events.is_empty() {
                continue;
            }
            let next = events.last().expect("nonempty event page").seq;
            let plan =
                CommitPlan::build_replay(&state, applied_seq, events, &wakeup, Timestamp::now())
                    .map_err(|error| {
                        StoreError::Corrupt(format!("projection replay failed: {error}"))
                    })?;
            let (mut transaction, _) = self.begin_write().await?;
            crate::entities::write_postgres_entities(
                &mut transaction,
                self.space_id,
                plan.entity_mutations(),
            )
            .await?;
            crate::projection::write_postgres_projections(
                &mut transaction,
                self.space_id,
                plan.projection_mutations(),
            )
            .await?;
            transaction.commit().await.map_err(|error| {
                StoreError::CommitUnknown(format!("PostgreSQL rebuild batch failed: {error}"))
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
        let (mut transaction, _) = self.begin_write().await?;
        if applied_seq == Seq::ZERO {
            let settings = crate::entities::EntityMaterializer::initial_settings(&state)
                .map_err(|error| StoreError::Corrupt(error.to_string()))?;
            crate::entities::write_postgres_entities(&mut transaction, self.space_id, &[settings])
                .await?;
        }
        crate::projection::write_postgres_marker(&mut transaction, self.space_id, last).await?;
        let next_wakeup = wakeup.next_wakeup_at(&state, Timestamp::now());
        cluster::write_next_wakeup(&mut transaction, self.space_id, next_wakeup).await?;
        if let Err(error) = transaction.commit().await {
            *self
                .last_persisted_wakeup
                .lock()
                .expect("wakeup cache lock") = None;
            return Err(StoreError::CommitUnknown(format!(
                "PostgreSQL rebuild marker failed: {error}"
            )));
        }
        *self
            .last_persisted_wakeup
            .lock()
            .expect("wakeup cache lock") = Some(next_wakeup);
        state.prune_finished_replay_state();
        Ok((state, last))
    }

    /// Replays every committed event in sequence order into `projection`.
    pub async fn replay(&self, projection: &mut dyn Projection) -> Result<Seq, StoreError> {
        let mut cursor = Seq::ZERO;
        loop {
            let page = self.events_from(cursor, PAGE_SIZE).await?;
            for event in &page.events {
                projection.apply(event).map_err(StoreError::Corrupt)?;
            }
            if page.next <= cursor {
                return Ok(cursor);
            }
            cursor = page.next;
        }
    }

    /// Returns a recorded command.
    pub async fn command(&self, command: Id) -> Result<Option<CommandRecord>, StoreError> {
        let row = space_query(
            self.space_id,
            "SELECT fingerprint, last_seq, result FROM commands WHERE command_id = ?",
        )
        .bind(command.to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.map(command_from_row).transpose()
    }

    /// Reads current Vault values.
    pub async fn vault_values_for(
        &self,
        entries: &[Id],
    ) -> Result<HashMap<Id, StoredVaultValue>, StoreError> {
        let mut values = HashMap::new();
        for batch in entries.chunks(500) {
            let placeholders = std::iter::repeat_n("?", batch.len())
                .collect::<Vec<_>>()
                .join(",");
            let mut query = space_query(
                self.space_id,
                &format!(
                    "SELECT entry, owner, sealed, ciphertext FROM vault_values \
                     WHERE entry IN ({placeholders})"
                ),
            );
            for entry in batch {
                query = query.bind(entry.to_string());
            }
            let rows = query.fetch_all(&self.pool).await?;
            for row in rows {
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
                    None => tracing::warn!(target: "neha::vault", "skipping a malformed Vault row"),
                }
            }
        }
        Ok(values)
    }

    /// Records a command result without appending events.
    pub async fn record_command_result(
        &self,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        if let Some(record) = read_command(&mut transaction, self.space_id, command).await? {
            if record.fingerprint != fingerprint {
                return Err(StoreError::IdempotencyConflict(command));
            }
            transaction.commit().await?;
            return Ok(());
        }
        let stored = serde_json::to_string(&result).map_err(|_| corrupt("command result"))?;
        space_query(
            self.space_id,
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

    /// Returns provider-native continuation state.
    pub async fn continuation(
        &self,
        run: Id,
        step: u32,
    ) -> Result<Option<neha_loop::Continuation>, StoreError> {
        let row = space_query(
            self.space_id,
            "SELECT protocol, provider, model, state FROM run_continuations \
             WHERE run = ? AND step = ?",
        )
        .bind(run.to_string())
        .bind(i64::from(step))
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let protocol: String = row.try_get("protocol")?;
        let provider: String = row.try_get("provider")?;
        let model: String = row.try_get("model")?;
        let stored: String = row.try_get("state")?;
        let state = serde_json::from_str(&stored).map_err(|_| corrupt("continuation state"))?;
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
        let row = space_query(
            self.space_id,
            "SELECT CASE WHEN octet_length(text) <= 65536 THEN text END AS text, \
             CASE WHEN char_length(preview) <= 160 THEN preview ELSE '' END AS preview, \
             CASE WHEN text_bytes <= 65536 THEN text_bytes::BIGINT ELSE 0::BIGINT END AS text_bytes, \
             omitted_bytes, redacted::BIGINT AS redacted FROM run_reasoning \
             WHERE run = ? AND step = ?",
        )
        .bind(run.to_string())
        .bind(i64::from(step))
        .fetch_optional(&self.pool)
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
            let mut query = space_query(
                self.space_id,
                &format!(
                    "SELECT step::BIGINT AS step, \
                     (text IS NOT NULL AND octet_length(text) <= 65536) AS provided, \
                     redacted::BIGINT AS redacted, \
                     CASE WHEN char_length(preview) <= 160 THEN preview ELSE '' END AS preview, \
                     CASE WHEN text_bytes <= 65536 THEN text_bytes::BIGINT ELSE 0::BIGINT END AS text_bytes, \
                     omitted_bytes FROM run_reasoning \
                     WHERE run = ? AND step IN ({placeholders})"
                ),
            )
            .bind(run.to_string());
            for step in batch {
                query = query.bind(i64::from(*step));
            }
            for row in query.fetch_all(&self.pool).await? {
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
            let mut query = space_query(
                self.space_id,
                &format!(
                    "SELECT step::BIGINT AS step, \
                     CASE WHEN octet_length(text) <= 65536 THEN text END AS text \
                     FROM run_reasoning WHERE run = ? AND step IN ({placeholders})"
                ),
            )
            .bind(run.to_string());
            for step in batch {
                query = query.bind(i64::from(*step));
            }
            for row in query.fetch_all(&self.pool).await? {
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
            let mut query = space_query(
                self.space_id,
                &format!(
                    "SELECT run, model_name, thinking_level, \
                     EXISTS(SELECT 1 FROM run_reasoning \
                           WHERE run_reasoning.run = run_metadata.run) AS has_reasoning \
                     FROM run_metadata WHERE run IN ({placeholders})"
                ),
            );
            for run in batch {
                query = query.bind(run.to_string());
            }
            for row in query.fetch_all(&self.pool).await? {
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

    /// Claims a command before an idempotent effect.
    pub async fn claim_command(
        &self,
        command: Id,
        fingerprint: String,
    ) -> Result<Option<CommandRecord>, StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        if let Some(record) = read_command(&mut transaction, self.space_id, command).await? {
            if record.fingerprint != fingerprint {
                return Err(StoreError::IdempotencyConflict(command));
            }
            transaction.commit().await?;
            return Ok(Some(record));
        }
        space_query(
            self.space_id,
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

    /// Settles a claimed command once.
    pub async fn settle_command(
        &self,
        command: Id,
        result: serde_json::Value,
    ) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        let stored = serde_json::to_string(&result).map_err(|_| corrupt("command result"))?;
        let updated = space_query(
            self.space_id,
            "UPDATE commands SET result = ? WHERE command_id = ? AND result IS NULL",
        )
        .bind(stored)
        .bind(command.to_string())
        .execute(&mut *transaction)
        .await?;
        if updated.rows_affected() == 0
            && read_command(&mut transaction, self.space_id, command)
                .await?
                .is_none()
        {
            return Err(StoreError::UnclaimedCommand(command));
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Clears credentials that must not survive an offline restore.
    pub(crate) async fn invalidate_restored_credentials(&self) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        Self::invalidate_restored_credentials_in(&mut transaction, self.space_id).await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Clears every credential that belongs to a deleted Space generation.
    ///
    /// The caller owns the transaction and its fencing assertion. Keeping the
    /// table list here lets runtime restore and stateless Host restore use the
    /// same authoritative cleanup.
    pub(crate) async fn invalidate_restored_credentials_in(
        transaction: &mut sqlx::PgConnection,
        space_id: Id,
    ) -> Result<(), StoreError> {
        const RETIRED_CREDENTIAL_TABLES: [&str; 5] = [
            "sessions",
            "device_logins",
            "invitations",
            "invitation_notices",
            "tokens",
        ];

        for table in ["computer_tokens", "computer_codes", "computer_tickets"] {
            space_query(space_id, &format!("DELETE FROM {table}"))
                .execute(&mut *transaction)
                .await?;
        }
        let existing_retired =
            crate::postgres::existing_tables(&mut *transaction, &RETIRED_CREDENTIAL_TABLES)
                .await
                .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        for table in RETIRED_CREDENTIAL_TABLES {
            if existing_retired.iter().any(|name| name == table) {
                space_raw_query(
                    space_id,
                    &format!("DELETE FROM {table} WHERE space_id = $1"),
                )
                .bind(*space_id.as_uuid())
                .execute(&mut *transaction)
                .await?;
            }
        }
        space_query(
            space_id,
            "DELETE FROM space_secrets WHERE substr(name, 1, 7) = 'worker:'",
        )
        .execute(&mut *transaction)
        .await?;
        Ok(())
    }

    /// Records the oldest reader version.
    #[allow(dead_code)]
    pub(crate) async fn set_min_reader_version(&self, version: i64) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        space_query(
            self.space_id,
            "INSERT INTO meta (key, value) VALUES ('min_reader_version', ?) \
             ON CONFLICT(space_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(version.to_string())
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Makes the next append fail just before commit.
    #[cfg(feature = "test-support")]
    pub fn refuse_next_append_before_commit_for_test(&self, prefix: impl Into<String>) {
        self.refused_appends_before_commit
            .lock()
            .expect("refused append list")
            .push(prefix.into());
    }

    /// Returns the database size metrics gauge.
    pub async fn record_bytes(&self) -> Result<Option<u64>, StoreError> {
        let bytes: i64 =
            space_query_scalar(self.space_id, "SELECT pg_database_size(current_database())")
                .fetch_one(&self.pool)
                .await?;
        Ok(u64::try_from(bytes).ok())
    }

    /// Checkpoints and releases only this Space's resources.
    pub async fn close(&self) -> Result<(), StoreError> {
        if self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        if self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.close_without_checkpoint_locked().await
    }

    /// Verifies projection continuity and updates the wakeup index under the
    /// writer lease in O(1), without serializing CBOR snapshots, then closes.
    pub(crate) async fn close_projected(
        &self,
        seq: Seq,
        next_wakeup_at: Option<Timestamp>,
    ) -> Result<(), StoreError> {
        self.close_projected_with(seq, next_wakeup_at, false).await
    }

    /// Checkpoints and releases the writer lease in one transaction.
    ///
    /// A drain handoff commits the due-now wakeup and the lease release
    /// together: a crash leaves both or neither, so a new owner never waits
    /// out the lease expiry with the wakeup already published.
    pub(crate) async fn close_projected_releasing_lease(
        &self,
        seq: Seq,
        next_wakeup_at: Option<Timestamp>,
    ) -> Result<(), StoreError> {
        self.close_projected_with(seq, next_wakeup_at, true).await
    }

    async fn close_projected_with(
        &self,
        seq: Seq,
        next_wakeup_at: Option<Timestamp>,
        release_lease: bool,
    ) -> Result<(), StoreError> {
        if self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        if self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let (mut transaction, _) = self.begin_write().await?;
        let last_seq: i64 = space_query_scalar(self.space_id, "SELECT last_seq FROM space_cursors")
            .fetch_optional(&mut *transaction)
            .await?
            .unwrap_or(0);
        if seq > Seq::ZERO || last_seq > 0 {
            if last_seq != seq.as_i64() {
                return Err(StoreError::FatalProjection(format!(
                    "passivation cursor {seq} does not match last_seq {last_seq}"
                )));
            }
            let projection_seq: Option<i64> = space_query_scalar::<String>(
                self.space_id,
                "SELECT value FROM meta WHERE key = 'projection_seq'",
            )
            .fetch_optional(&mut *transaction)
            .await?
            .and_then(|value| value.parse::<i64>().ok());
            if projection_seq != Some(last_seq) {
                return Err(StoreError::FatalProjection(format!(
                    "passivation projection_seq {projection_seq:?} does not match last_seq {last_seq}"
                )));
            }
        }
        cluster::write_next_wakeup(&mut transaction, self.space_id, next_wakeup_at).await?;
        if release_lease {
            self.lease.release_in_transaction(&mut transaction).await?;
        }
        if let Err(error) = transaction.commit().await {
            *self
                .last_persisted_wakeup
                .lock()
                .expect("wakeup cache lock") = None;
            return Err(error.into());
        }
        *self
            .last_persisted_wakeup
            .lock()
            .expect("wakeup cache lock") = Some(next_wakeup_at);
        if release_lease {
            self.lease.mark_released();
            self.closed.store(true, Ordering::SeqCst);
            Ok(())
        } else {
            self.close_without_checkpoint_locked().await
        }
    }

    /// Writes a due-now wakeup and releases the writer lease in one transaction.
    ///
    /// Used when the projection-verifying checkpoint failed: the old owner is
    /// still going away, so the next owner must not wait for the lease expiry
    /// or miss the wake. The projection continuity check is skipped because it
    /// is exactly what failed; a new owner rebuilds the projection.
    pub(crate) async fn settle_handoff(&self, now: Timestamp) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        if self.lease.node().is_fenced() {
            return Err(StoreError::AlreadyOwned);
        }
        let mut transaction = self.pool.begin().await?;
        // Release the lease first (locking `space_leases`) before touching
        // `space_next_wakeups`. A checkpoint that failed after already
        // releasing THIS lease is allowed to commit the due-now wakeup only if
        // the lease row is still unclaimed at this exact fencing token; if
        // another Pod or a fencing bump advanced the row, roll back and refuse
        // so a stale owner can never overwrite the new owner's wakeup index.
        match self.lease.release_in_transaction(&mut transaction).await {
            Ok(()) => {}
            Err(StoreError::AlreadyOwned) => {
                let still_ours_released: Option<i64> = space_query_scalar(
                    self.space_id,
                    "SELECT 1 FROM space_leases \
                     WHERE fencing_token = ? AND owner_pod_id IS NULL AND owner_id IS NULL \
                     FOR UPDATE",
                )
                .bind(i64::try_from(self.lease.fencing_token()).unwrap_or(i64::MAX))
                .fetch_optional(&mut *transaction)
                .await?;
                if still_ours_released.is_none() {
                    return Err(StoreError::AlreadyOwned);
                }
            }
            Err(error) => return Err(error),
        }
        cluster::write_next_wakeup(&mut transaction, self.space_id, Some(now)).await?;
        if let Err(error) = transaction.commit().await {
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

    async fn close_without_checkpoint_locked(&self) -> Result<(), StoreError> {
        if self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.lease.release().await?;
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }
}

async fn initialize_metadata(
    pool: &PgPool,
    space_id: Id,
    lease: &SpaceLease,
) -> Result<String, StoreError> {
    let _permit = space_semaphore(space_id)
        .clone()
        .acquire_owned()
        .await
        .unwrap();
    let mut transaction = pool.begin().await?;
    lease.assert_owner(&mut transaction).await?;
    space_query(
        space_id,
        "INSERT INTO space_cursors (last_seq) VALUES (0) ON CONFLICT DO NOTHING",
    )
    .execute(&mut *transaction)
    .await?;
    space_query(
        space_id,
        "INSERT INTO meta (key, value) VALUES ('space_scope', ?) ON CONFLICT DO NOTHING",
    )
    .bind(space_id.to_string())
    .execute(&mut *transaction)
    .await?;
    let scope: String =
        space_query_scalar(space_id, "SELECT value FROM meta WHERE key = 'space_scope'")
            .fetch_one(&mut *transaction)
            .await?;
    if scope != space_id.to_string() {
        return Err(corrupt(
            "the database belongs to a different Space identity",
        ));
    }
    let global_minimum: i64 = sqlx::query_scalar("SELECT min_reader_version FROM neha_schema")
        .fetch_one(&mut *transaction)
        .await?;
    let supported = crate::schema::build_schema_version();
    let minimum: Option<String> = space_query_scalar(
        space_id,
        "SELECT value FROM meta WHERE key = 'min_reader_version'",
    )
    .fetch_optional(&mut *transaction)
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
            space_query(
                space_id,
                "INSERT INTO meta (key, value) VALUES ('min_reader_version', ?)",
            )
            .bind(global_minimum.to_string())
            .execute(&mut *transaction)
            .await?;
        }
    }
    transaction.commit().await?;
    Ok(scope)
}

/// Loads a leased Space projection with startup's strict physical-continuity
/// proof by replaying committed events from sequence zero.
#[cfg(test)]
pub(crate) async fn load_projection(
    pool: &PgPool,
    space_id: Id,
) -> Result<(State, Seq), StoreError> {
    let last: i64 = space_query_scalar(space_id, "SELECT last_seq FROM space_cursors")
        .fetch_one(pool)
        .await?;
    let last = Seq::from_i64(last).ok_or_else(|| corrupt("last_seq is not a cursor"))?;
    let shape = space_query(
        space_id,
        "SELECT COUNT(*) AS event_count, COALESCE(MIN(seq), 0) AS min_seq, \
         COALESCE(MAX(seq), 0) AS max_seq FROM events",
    )
    .fetch_one(pool)
    .await?;
    let event_count: i64 = shape.try_get("event_count")?;
    let min_seq: i64 = shape.try_get("min_seq")?;
    let max_seq: i64 = shape.try_get("max_seq")?;
    if event_count != last.as_i64()
        || max_seq != last.as_i64()
        || (last.as_i64() > 0 && min_seq != 1)
        || (last == Seq::ZERO && event_count != 0)
    {
        return Err(corrupt(format!(
            "events shape (count {event_count}, min {min_seq}, max {max_seq}) \
             does not match last_seq {}",
            last.as_i64()
        )));
    }
    let mut state = State::default();
    let mut cursor = Seq::ZERO;
    while cursor < last {
        let page = read_raw_events(pool, space_id, cursor, PAGE_SIZE).await?;
        if page.next <= cursor {
            return Err(corrupt("record replay made no progress"));
        }
        let events = page.clone().into_events_until(cursor, last)?;
        for event in &events {
            state.apply(event).map_err(StoreError::Corrupt)?;
        }
        cursor = page.next;
    }
    if cursor != last {
        return Err(corrupt(format!(
            "record replay ended at {cursor:?}, expected last_seq {last:?}"
        )));
    }
    state.prune_finished_replay_state();
    Ok((state, last))
}

/// Reads a cold Space projection from one consistent PostgreSQL snapshot.
/// Concurrent appends may commit after this snapshot; they are observed on the
/// next cold read rather than being misclassified as record corruption.
pub(crate) async fn read_projection_with_cursor(
    pool: &PgPool,
    space_id: Id,
) -> Result<(State, Seq), StoreError> {
    let mut connection = pool.acquire().await?;
    let mut transaction = connection.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *transaction)
        .await?;
    let mut state = State::default();
    let mut cursor = Seq::ZERO;
    loop {
        let page = read_events_from(&mut transaction, space_id, cursor, PAGE_SIZE).await?;
        for event in &page.events {
            state.apply(event).map_err(StoreError::Corrupt)?;
        }
        if page.next <= cursor {
            break;
        }
        cursor = page.next;
    }
    transaction.commit().await?;
    state.prune_finished_replay_state();
    Ok((state, cursor))
}

/// Reads a cold Space projection without taking its writer lease.
pub(crate) async fn read_projection(pool: &PgPool, space_id: Id) -> Result<State, StoreError> {
    read_projection_with_cursor(pool, space_id)
        .await
        .map(|(state, _)| state)
}

/// Removes every persistent row for one cold Space.
pub(crate) async fn purge(pool: &PgPool, space_id: Id) -> Result<(), StoreError> {
    let _permit = space_semaphore(space_id)
        .clone()
        .acquire_owned()
        .await
        .unwrap();
    let mut transaction = pool.begin().await?;
    let lease = space_query(space_id, "SELECT owner_pod_id FROM space_leases FOR UPDATE")
        .fetch_optional(&mut *transaction)
        .await?;
    if let Some(row) = lease {
        let owner: Option<uuid::Uuid> = row.try_get("owner_pod_id")?;
        if let Some(owner) = owner {
            let live: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT last_heartbeat >= now() - interval '{CLUSTER_LEASE_TTL_SECS} seconds' \
                 FROM cluster_nodes WHERE pod_id = $1",
            )))
            .bind(owner)
            .fetch_optional(&mut *transaction)
            .await?;
            if live.unwrap_or(false) {
                return Err(StoreError::AlreadyOwned);
            }
        }
    }
    space_query(
        space_id,
        "INSERT INTO space_leases (fencing_token, draining) VALUES (1, true) \
         ON CONFLICT(space_id) DO UPDATE SET owner_id = NULL, owner_pod_id = NULL, \
         draining = true, heartbeat_at = NULL, \
         fencing_token = space_leases.fencing_token + 1",
    )
    .execute(&mut *transaction)
    .await?;
    for table in purge_tables() {
        // The event log is cleared through the owner-owned guard so the runtime
        // role never holds DELETE on `events`; that function also re-checks the
        // Space scope and the draining lease set just above.
        if table == "events" {
            continue;
        }
        space_query(space_id, &format!("DELETE FROM {table}"))
            .execute(&mut *transaction)
            .await?;
    }
    space_raw_query(space_id, "SELECT neha_purge_space_events($1)")
        .bind(*space_id.as_uuid())
        .execute(&mut *transaction)
        .await?;
    // Clear any retired Space tables in `current_schema()` if purging during an
    // expanded rollout before `--contract` drops them.
    let existing_retired =
        crate::postgres::existing_tables(&mut transaction, &crate::postgres::RETIRED_SPACE_TABLES)
            .await
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
    for table in crate::postgres::RETIRED_SPACE_TABLES {
        if existing_retired.iter().any(|name| name == table) {
            space_raw_query(
                space_id,
                &format!("DELETE FROM {table} WHERE space_id = $1"),
            )
            .bind(*space_id.as_uuid())
            .execute(&mut *transaction)
            .await?;
        }
    }
    transaction.commit().await?;
    Ok(())
}

pub(crate) fn purge_tables() -> impl Iterator<Item = &'static str> {
    // The fencing tombstone is written before the purge and must survive it.
    SPACE_TABLES
        .iter()
        .copied()
        .filter(|table| *table != "space_leases")
}

async fn insert_event(
    transaction: &mut PgConnection,
    space_id: Id,
    seq: Seq,
    draft: &EventDraft,
    at: Timestamp,
    command: Id,
) -> Result<(), StoreError> {
    space_query(
        space_id,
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
    .execute(transaction)
    .await?;
    Ok(())
}

async fn load_range(
    transaction: &mut PgConnection,
    space_id: Id,
    first: i64,
    last: i64,
) -> Result<Vec<Event>, StoreError> {
    let rows = space_query(
        space_id,
        &format!("{EVENTS} WHERE seq BETWEEN ? AND ? ORDER BY seq"),
    )
    .bind(first)
    .bind(last)
    .fetch_all(transaction)
    .await?;
    rows.iter()
        .filter_map(|row| decode_event(row).transpose())
        .collect()
}

async fn read_standing_prompt_source(
    pool: &PgPool,
    space_id: Id,
    work: Id,
) -> Result<Option<(String, Id)>, StoreError> {
    let mut connection = pool.acquire().await?;
    let row: Option<(String, Option<String>)> = space_raw_query_as(
        space_id,
        "SELECT data, acting FROM events WHERE space_id = $1 AND kind IN ($2, $3) \
         AND (data::jsonb ->> 'work') = $4 \
         AND (data::jsonb ->> 'prompt') IS NOT NULL \
         ORDER BY seq DESC LIMIT 1",
    )
    .bind(*space_id.as_uuid())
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
    pool: &PgPool,
    space_id: Id,
    cursor: Seq,
    limit: usize,
) -> Result<EventPage, StoreError> {
    let _permit = space_semaphore(space_id)
        .clone()
        .acquire_owned()
        .await
        .unwrap();
    let mut connection = pool.acquire().await?;
    let mut transaction = connection.begin().await?;
    let page = read_events_from(&mut transaction, space_id, cursor, limit).await?;
    transaction.commit().await?;
    Ok(page)
}

async fn read_routing(
    pool: &PgPool,
    space_id: Id,
    ids: &RoutingIds,
) -> Result<Routing, StoreError> {
    let _permit = space_semaphore(space_id)
        .clone()
        .acquire_owned()
        .await
        .unwrap();
    let mut connection = pool.acquire().await?;
    let mut transaction = connection.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *transaction)
        .await?;
    let mut routing = Routing::default();

    if !ids.runs.is_empty() {
        let rows = space_raw_query(
            space_id,
            "SELECT run_id, chat_id, acting_id, message_id, subagent_title, thread_id \
             FROM proj_runs WHERE space_id = $1 AND run_id = ANY($2)",
        )
        .bind(*space_id.as_uuid())
        .bind(ids.runs.iter().map(Id::to_string).collect::<Vec<_>>())
        .fetch_all(&mut *transaction)
        .await?;
        for row in rows {
            let run = required_id(row.try_get("run_id")?)?;
            let thread_id: Option<String> = row.try_get("thread_id")?;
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

    if !ids.approvals.is_empty() {
        let rows = space_raw_query(
            space_id,
            "SELECT approval_id, chat_id, run_id FROM proj_approvals \
             WHERE space_id = $1 AND approval_id = ANY($2)",
        )
        .bind(*space_id.as_uuid())
        .bind(ids.approvals.iter().map(Id::to_string).collect::<Vec<_>>())
        .fetch_all(&mut *transaction)
        .await?;
        for row in rows {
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

    if !ids.tasks.is_empty() {
        let rows = space_raw_query(
            space_id,
            "SELECT task_id, group_id FROM proj_tasks \
             WHERE space_id = $1 AND task_id = ANY($2)",
        )
        .bind(*space_id.as_uuid())
        .bind(ids.tasks.iter().map(Id::to_string).collect::<Vec<_>>())
        .fetch_all(&mut *transaction)
        .await?;
        for row in rows {
            let task = required_id(row.try_get("task_id")?)?;
            routing.tasks.insert(
                task,
                TaskRouting {
                    group: required_id(row.try_get("group_id")?)?,
                },
            );
        }
    }

    if !ids.pages.is_empty() {
        let rows = space_raw_query(
            space_id,
            "SELECT page_id, owner_id, access, chat_id, read_only FROM proj_pages \
             WHERE space_id = $1 AND page_id = ANY($2)",
        )
        .bind(*space_id.as_uuid())
        .bind(ids.pages.iter().map(Id::to_string).collect::<Vec<_>>())
        .fetch_all(&mut *transaction)
        .await?;
        for row in rows {
            let page = required_id(row.try_get("page_id")?)?;
            let access: String = row.try_get("access")?;
            let access = serde_json::from_str::<PageAccess>(&access)
                .map_err(|_| corrupt("page access is not valid JSON"))?;
            let read_only = match row.try_get::<i32, _>("read_only")? {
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
    transaction: &mut PgConnection,
    space_id: Id,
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
    let current = space_raw_query_as::<RunRow>(
        space_id,
        &format!("SELECT {PG_RUN_COLUMNS} FROM proj_runs WHERE space_id = $1 AND run_id = $2"),
    )
    .bind(*space_id.as_uuid())
    .bind(run.to_string())
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or_else(|| corrupt("history snapshot is missing its Run"))?
    .into_view()?;
    let expected_thread = thread.filter(|_| group);
    let thread_key = expected_thread.map(|id| id.to_string()).unwrap_or_default();
    let compactions = space_raw_query_as::<CompactionRow>(
        space_id,
        "SELECT chat_id, thread_id, thread_key, bot_id, up_to_seq, summary, seq \
         FROM proj_compactions \
         WHERE space_id = $1 AND chat_id = $2 AND thread_key = $3 AND bot_id = $4 \
           AND up_to_seq < $5",
    )
    .bind(*space_id.as_uuid())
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
        "thread_id = $5"
    } else {
        "thread_id IS NULL"
    };
    let range_sql = format!(
        "SELECT {PG_MESSAGE_COLUMNS} FROM proj_messages \
         WHERE space_id = $1 AND chat_id = $2 AND seq {lower_op} $3 AND seq <= $4 \
           AND {thread_predicate} ORDER BY seq ASC"
    );
    let mut range_query = space_raw_query_as::<MessageRow>(space_id, &range_sql)
        .bind(*space_id.as_uuid())
        .bind(chat.to_string())
        .bind(lower_seq.as_i64())
        .bind(cutoff.as_i64());
    if let Some(thread) = expected_thread {
        range_query = range_query.bind(thread.to_string());
    }
    let mut messages = range_query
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
    for chunk in sorted_unique_ids(extra_ids).chunks(PG_SEARCH_CHAT_CHUNK) {
        let rows = space_raw_query_as::<MessageRow>(
            space_id,
            &format!(
                "SELECT {PG_MESSAGE_COLUMNS} FROM proj_messages \
                 WHERE space_id = $1 AND chat_id = $2 AND message_id = ANY($3)"
            ),
        )
        .bind(*space_id.as_uuid())
        .bind(chat.to_string())
        .bind(chunk.iter().map(|id| id.to_string()).collect::<Vec<_>>())
        .fetch_all(&mut *transaction)
        .await?;
        for row in rows {
            let message = row.into_view()?;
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
    for chunk in file_ids.chunks(PG_SEARCH_CHAT_CHUNK) {
        let rows = space_raw_query_as::<FileRow>(
            space_id,
            &format!(
                "SELECT {FILE_COLUMNS} FROM proj_file_scopes \
                 WHERE space_id = $1 AND chat_id = $2 AND file_id = ANY($3)"
            ),
        )
        .bind(*space_id.as_uuid())
        .bind(chat.to_string())
        .bind(
            chunk
                .iter()
                .map(|file| file.to_string())
                .collect::<Vec<_>>(),
        )
        .fetch_all(&mut *transaction)
        .await?;
        for row in rows {
            let file = row.into_view()?;
            files.insert((file.id, file.chat), file);
        }
    }

    let mut runs = HashMap::from([(current.id, current)]);
    for chunk in sorted_unique_ids(run_ids).chunks(PG_SEARCH_CHAT_CHUNK) {
        let rows = space_raw_query_as::<RunRow>(
            space_id,
            &format!(
                "SELECT {PG_RUN_COLUMNS} FROM proj_runs \
                 WHERE space_id = $1 AND run_id = ANY($2)"
            ),
        )
        .bind(*space_id.as_uuid())
        .bind(chunk.iter().map(|run| run.to_string()).collect::<Vec<_>>())
        .fetch_all(&mut *transaction)
        .await?;
        for row in rows {
            let run = row.into_view()?;
            runs.insert(run.id, run);
        }
    }
    if let Some(subagent) = subagent {
        let rows = space_raw_query_as::<RunRow>(
            space_id,
            &format!(
                "SELECT {PG_RUN_COLUMNS} FROM proj_runs \
                 WHERE space_id = $1 AND subagent = $2 AND chat_id = $3 AND bot_id = $4 \
                   AND acting_id = $5 AND seq < $6 ORDER BY seq ASC"
            ),
        )
        .bind(*space_id.as_uuid())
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
            "m.thread_id = $5"
        } else {
            "m.thread_id IS NULL"
        };
        let sql = format!(
            "SELECT {PG_RUN_COLUMNS} FROM proj_runs WHERE space_id = $1 AND run_id IN (\
             SELECT r.run_id FROM proj_runs r JOIN proj_messages m \
               ON m.space_id = r.space_id AND m.message_id = r.message_id \
             WHERE r.space_id = $1 AND r.chat_id = $2 AND r.bot_id = $3 AND r.acting_id = $4 \
               AND r.subagent IS NOT NULL AND ({catalog_thread_predicate}))"
        );
        let mut query = space_raw_query_as::<RunRow>(space_id, &sql)
            .bind(*space_id.as_uuid())
            .bind(chat.to_string())
            .bind(bot.to_string())
            .bind(acting.to_string());
        if group && let Some(thread) = thread {
            query = query.bind(thread.to_string());
        }
        let mut catalog_anchors = Vec::new();
        for row in query.fetch_all(&mut *transaction).await? {
            let run = row.into_view()?;
            if !seen_messages.contains(&run.message) {
                catalog_anchors.push(run.message);
            }
            runs.insert(run.id, run);
        }
        if !catalog_anchors.is_empty() {
            for chunk in sorted_unique_ids(catalog_anchors).chunks(PG_SEARCH_CHAT_CHUNK) {
                let rows = space_raw_query_as::<MessageRow>(
                    space_id,
                    &format!(
                        "SELECT {PG_MESSAGE_COLUMNS} FROM proj_messages \
                         WHERE space_id = $1 AND chat_id = $2 AND message_id = ANY($3)"
                    ),
                )
                .bind(*space_id.as_uuid())
                .bind(chat.to_string())
                .bind(chunk.iter().map(|id| id.to_string()).collect::<Vec<_>>())
                .fetch_all(&mut *transaction)
                .await?;
                for row in rows {
                    let message = row.into_view()?;
                    if seen_messages.insert(message.id) {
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

fn postgres_run_columns(detail: bool) -> String {
    let columns = if detail {
        PG_RUN_COLUMNS.replacen("actions_json", "'[]' AS actions_json", 1)
    } else {
        PG_RUN_COLUMNS
            .replacen("steps_json", "'[]' AS steps_json", 1)
            .replacen("actions_json", "'[]' AS actions_json", 1)
            .replacen("plan_json", "'[]' AS plan_json", 1)
    };
    format!(
        "SELECT {columns}, \
         CASE WHEN proj_runs.status IN ({TERMINAL_RUN_STATUSES}) THEN \
          (SELECT at FROM events WHERE events.space_id = proj_runs.space_id \
           AND seq = proj_runs.usage_seq) END AS finished_at, \
         m.model_name, m.thinking_level, \
         CASE WHEN EXISTS(SELECT 1 FROM run_reasoning rr WHERE rr.space_id = proj_runs.space_id \
              AND rr.run = proj_runs.run_id) \
              THEN 1::BIGINT ELSE 0::BIGINT END AS reasoning_present \
         FROM proj_runs LEFT JOIN run_metadata m \
           ON m.space_id = proj_runs.space_id AND m.run = proj_runs.run_id"
    )
}

fn postgres_run_list_filter(query: &RunListQuery) -> (String, usize) {
    let mut conditions = vec!["acting_id = $2".to_owned(), "subagent IS NULL".to_owned()];
    let mut parameter = 3;
    if !query.chats.is_empty() {
        conditions.push(format!("chat_id = ANY(${parameter})"));
        parameter += 1;
    }
    if query.bot.is_some() {
        conditions.push(format!("bot_id = ${parameter}"));
        parameter += 1;
    }
    if query.chat.is_some() {
        conditions.push(format!("chat_id = ${parameter}"));
        parameter += 1;
    }
    if query.thread.is_some() {
        conditions.push(format!("thread_id = ${parameter}"));
        parameter += 1;
    }
    if query.before_seq.is_some() {
        conditions.push(format!("COALESCE(started_seq, seq) < ${parameter}"));
        parameter += 1;
    }
    (conditions.join(" AND "), parameter)
}

async fn load_postgres_run_actions(
    transaction: &mut sqlx::postgres::PgConnection,
    space_id: Id,
    runs: &mut [RunSnapshot],
    detail: bool,
) -> Result<(), StoreError> {
    if runs.is_empty() {
        return Ok(());
    }
    if detail {
        let run = runs[0].run.id;
        let rows = space_raw_query_as::<crate::projection::ActionRow>(
            space_id,
            &format!(
                "SELECT {PG_ACTION_COLUMNS} FROM proj_run_actions \
                 WHERE space_id = $1 AND run_id = $2 ORDER BY step, seq, action_id"
            ),
        )
        .bind(*space_id.as_uuid())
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
    let rows = space_raw_query(
        space_id,
        "SELECT run_id, tool, server_id, \
         CASE WHEN tool IN ('read_file', 'write_file', 'list_files') \
              THEN arguments_json::jsonb->>'path' ELSE NULL END AS action_path \
         FROM proj_run_actions \
         WHERE space_id = $1 AND run_id = ANY($2) \
         ORDER BY step, seq, action_id",
    )
    .bind(*space_id.as_uuid())
    .bind(ids.iter().map(Id::to_string).collect::<Vec<_>>())
    .fetch_all(&mut *transaction)
    .await?;
    for row in rows {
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
    for snapshot in runs {
        snapshot.action_tools = actions.remove(&snapshot.run.id).unwrap_or_default();
    }
    Ok(())
}

async fn read_postgres_runs(
    transaction: &mut sqlx::postgres::PgConnection,
    space_id: Id,
    request: RunReadRequest,
) -> Result<RunSnapshotBatch, StoreError> {
    let watermark: i64 = space_raw_query_scalar(
        space_id,
        "SELECT last_seq FROM space_cursors WHERE space_id = $1",
    )
    .bind(*space_id.as_uuid())
    .fetch_one(&mut *transaction)
    .await?;
    let watermark = Seq::from_i64(watermark).ok_or_else(|| corrupt("last_seq is not a cursor"))?;
    let mut snapshots = Vec::new();
    let mut detail = false;
    match request {
        RunReadRequest::One(run) => {
            detail = true;
            let sql = format!(
                "{} WHERE proj_runs.space_id = $1 AND run_id = $2",
                postgres_run_columns(true)
            );
            let row = space_raw_query_as::<RunReadRow>(space_id, &sql)
                .bind(*space_id.as_uuid())
                .bind(run.to_string())
                .fetch_optional(&mut *transaction)
                .await?;
            snapshots.extend(row.map(|row| row.into_snapshot()).transpose()?);
        }
        RunReadRequest::Ids(ids) => {
            let ids = sorted_unique_ids(ids);
            if !ids.is_empty() {
                let rows = space_raw_query_as::<RunReadRow>(
                    space_id,
                    &format!(
                        "{} WHERE proj_runs.space_id = $1 AND run_id = ANY($2)",
                        postgres_run_columns(false)
                    ),
                )
                .bind(*space_id.as_uuid())
                .bind(ids.iter().map(Id::to_string).collect::<Vec<_>>())
                .fetch_all(&mut *transaction)
                .await?;
                snapshots.extend(
                    rows.into_iter()
                        .map(|row| row.into_snapshot())
                        .collect::<Result<Vec<_>, _>>()?,
                );
            }
        }
        RunReadRequest::Children(children) => {
            let rows = space_raw_query_as::<RunReadRow>(
                space_id,
                &format!(
                    "{} WHERE proj_runs.space_id = $1 AND subagent_parent = $2 \
                     AND acting_id = $3 AND chat_id = $4 AND subagent IS NOT NULL \
                     ORDER BY started_at DESC, seq DESC, run_id DESC LIMIT $5",
                    postgres_run_columns(false)
                ),
            )
            .bind(*space_id.as_uuid())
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
            let (filter, limit_parameter) = postgres_run_list_filter(&query);
            let terminal_sql = format!(
                "{} WHERE proj_runs.space_id = $1 AND {filter} AND status IN ({TERMINAL_RUN_STATUSES}) \
                 ORDER BY COALESCE(started_seq, seq) DESC, run_id DESC LIMIT ${limit_parameter}",
                postgres_run_columns(false)
            );
            let mut terminal = space_raw_query_as::<RunReadRow>(space_id, &terminal_sql)
                .bind(*space_id.as_uuid())
                .bind(query.acting.to_string())
                .bind(query.chats.iter().map(Id::to_string).collect::<Vec<_>>());
            if let Some(bot) = query.bot {
                terminal = terminal.bind(bot.to_string());
            }
            if let Some(chat) = query.chat {
                terminal = terminal.bind(chat.to_string());
            }
            if let Some(thread) = query.thread {
                terminal = terminal.bind(thread.to_string());
            }
            if let Some(before) = query.before_seq {
                terminal = terminal.bind(before.as_i64());
            }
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
                "{} WHERE proj_runs.space_id = $1 AND {filter} AND status IN ({ACTIVE_RUN_STATUSES}) \
                 ORDER BY COALESCE(started_seq, seq) DESC, run_id DESC",
                postgres_run_columns(false)
            );
            let mut active = space_raw_query_as::<RunReadRow>(space_id, &active_sql)
                .bind(*space_id.as_uuid())
                .bind(query.acting.to_string())
                .bind(query.chats.iter().map(Id::to_string).collect::<Vec<_>>());
            if let Some(bot) = query.bot {
                active = active.bind(bot.to_string());
            }
            if let Some(chat) = query.chat {
                active = active.bind(chat.to_string());
            }
            if let Some(thread) = query.thread {
                active = active.bind(thread.to_string());
            }
            if let Some(before) = query.before_seq {
                active = active.bind(before.as_i64());
            }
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
    load_postgres_run_actions(transaction, space_id, &mut snapshots, detail).await?;
    Ok(RunSnapshotBatch {
        runs: snapshots,
        watermark,
    })
}

async fn read_postgres_subagents(
    transaction: &mut sqlx::postgres::PgConnection,
    space_id: Id,
    query: SubagentQuery,
) -> Result<super::read::SubagentBatch, StoreError> {
    let limit = query.limit;
    let mut conditions = vec![
        "proj_runs.space_id = $1".to_owned(),
        "subagent IS NOT NULL".to_owned(),
    ];
    let mut bindings: Vec<String> = Vec::new();
    let mut parameter = 2;
    if let Some(chat) = query.chat {
        conditions.push(format!("chat_id = ${parameter}"));
        parameter += 1;
        bindings.push(chat.to_string());
    }
    if let Some(bot) = query.bot {
        conditions.push(format!("bot_id = ${parameter}"));
        parameter += 1;
        bindings.push(bot.to_string());
    }
    if let Some(acting) = query.acting {
        conditions.push(format!("acting_id = ${parameter}"));
        parameter += 1;
        bindings.push(acting.to_string());
    }
    if let Some(subagent) = query.subagent {
        conditions.push(format!("subagent = ${parameter}"));
        parameter += 1;
        bindings.push(subagent.to_string());
    }
    if let Some(thread) = query.thread {
        if let Some(thread) = thread {
            conditions.push(format!("thread_id = ${parameter}"));
            parameter += 1;
            bindings.push(thread.to_string());
        } else {
            conditions.push("thread_id IS NULL".to_owned());
        }
    }
    if query.active_only {
        conditions.push(format!("status IN ({ACTIVE_RUN_STATUSES})"));
    }
    let details = if query.active_only {
        "subagent_title, NULL::TEXT AS result, NULL::TEXT AS error, 0::BIGINT AS step_count, \
         0::BIGINT AS plan_count, tainted::BIGINT AS tainted"
    } else {
        "subagent_title, result, error, jsonb_array_length(steps_json::jsonb)::BIGINT AS step_count, \
         jsonb_array_length(plan_json::jsonb)::BIGINT AS plan_count, tainted::BIGINT AS tainted"
    };
    let order = if query.thread.is_none() || limit.is_some() {
        " ORDER BY seq DESC, run_id DESC"
    } else {
        ""
    };
    let mut sql = format!(
        "SELECT run_id, subagent, chat_id, bot_id, acting_id, origin, seq, started_at, status, \
         {details} FROM proj_runs WHERE {}{order}",
        conditions.join(" AND ")
    );
    if limit.is_some() {
        sql.push_str(&format!(" LIMIT ${parameter}"));
    }
    let mut query = space_raw_query_as::<SubagentReadRow>(space_id, &sql);
    query = query.bind(*space_id.as_uuid());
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

/// Reads one batch's preloaded Files from one PostgreSQL read-only snapshot.
///
/// The transaction fixes the projection cursor, manifest, and every File row
/// together, and its transaction-local Space scope makes row-level security
/// fail closed if a predicate and the RLS policy disagree. A stale cursor
/// returns an empty batch so the commit planner reports `StalePreload` before
/// reducing.
#[allow(dead_code)]
async fn read_preload(
    pool: &PgPool,
    space_id: Id,
    mut request: PreloadRequest,
) -> Result<PreloadBatch, PreloadError> {
    let expected_seq = request.expected_seq;
    let _permit = space_semaphore(space_id)
        .clone()
        .acquire_owned()
        .await
        .unwrap();
    let mut connection = pool.acquire().await?;
    let mut transaction = connection.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *transaction)
        .await?;
    let markers = space_raw_query(
        space_id,
        "SELECT key, value FROM meta WHERE space_id = $1 AND key IN \
         ('projection_seq', 'hot_state_manifest_version')",
    )
    .bind(*space_id.as_uuid())
    .fetch_all(&mut *transaction)
    .await?;
    let mut cursor = None;
    let mut manifest = None;
    for row in markers {
        let key: String = row.try_get("key")?;
        let value: String = row.try_get("value")?;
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
        let values = chunk
            .iter()
            .enumerate()
            .map(|(index, _)| format!("(${}, ${})", 2 + index * 2, 3 + index * 2))
            .collect::<Vec<_>>()
            .join(", ");
        let rows = space_raw_query_as::<FileRow>(
            space_id,
            &format!(
                "SELECT {FILE_COLUMNS} FROM proj_file_scopes \
                 WHERE space_id = $1 AND (chat_id, file_id) IN ({values})"
            ),
        )
        .bind(*space_id.as_uuid());
        let mut query = rows;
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
        let rows = space_raw_query_as::<FileRow>(
            space_id,
            &format!(
                "SELECT {FILE_COLUMNS} FROM proj_file_scopes \
                 WHERE space_id = $1 AND chat_id = ANY($2) ORDER BY seq ASC, file_id ASC"
            ),
        )
        .bind(*space_id.as_uuid())
        .bind(
            chunk
                .iter()
                .map(|chat| chat.to_string())
                .collect::<Vec<_>>(),
        )
        .fetch_all(&mut *transaction)
        .await?;
        for row in rows {
            let file = row.into_view()?;
            files.insert((file.id, file.chat), file);
        }
    }
    // The same snapshot names the Runs each cascade scope deletes, and which
    // of them are still active, with the predicate the projection and entity
    // writers apply.
    let mut run_ids: BTreeMap<RunScope, BTreeSet<Id>> = BTreeMap::new();
    let mut active_run_ids: BTreeMap<RunScope, BTreeSet<Id>> = BTreeMap::new();
    for scope in &request.run_scopes {
        let mut ids = BTreeSet::new();
        let mut active = BTreeSet::new();
        let chats: &[Id] = match scope {
            RunScope::Bot { bot, chats } => {
                let rows = space_raw_query(
                    space_id,
                    &format!(
                        "SELECT run_id, (status IN ({ACTIVE_RUN_STATUSES})) AS active \
                         FROM proj_runs WHERE space_id = $1 AND bot_id = $2"
                    ),
                )
                .bind(*space_id.as_uuid())
                .bind(bot.to_string())
                .fetch_all(&mut *transaction)
                .await?;
                for row in rows {
                    let run = required_id(row.try_get("run_id")?)?;
                    if row.try_get::<bool, _>("active")? {
                        active.insert(run);
                    }
                    ids.insert(run);
                }
                chats
            }
            RunScope::Chats(chats) => chats,
        };
        for chunk in chats.chunks(PRELOAD_CHUNK) {
            let rows = space_raw_query(
                space_id,
                "SELECT run_id FROM proj_runs WHERE space_id = $1 AND chat_id = ANY($2)",
            )
            .bind(*space_id.as_uuid())
            .bind(chunk.iter().map(Id::to_string).collect::<Vec<_>>())
            .fetch_all(&mut *transaction)
            .await?;
            for row in rows {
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
        let rows = space_raw_query_as::<RunRow>(
            space_id,
            &format!(
                "SELECT {PG_RUN_COLUMNS} FROM proj_runs \
                 WHERE space_id = $1 AND run_id = ANY($2)"
            ),
        )
        .bind(*space_id.as_uuid())
        .bind(chunk.iter().map(Id::to_string).collect::<Vec<_>>())
        .fetch_all(&mut *transaction)
        .await?;
        for row in rows {
            let view = row.into_view()?;
            runs.insert(view.id, view);
        }
    }
    if !runs.is_empty() {
        let found_runs: Vec<Id> = runs.keys().copied().collect();
        for chunk in found_runs.chunks(PRELOAD_CHUNK) {
            let rows = space_raw_query_as::<crate::projection::ActionRow>(
                space_id,
                &format!(
                    "SELECT {PG_ACTION_COLUMNS} FROM proj_run_actions \
                     WHERE space_id = $1 AND run_id = ANY($2) ORDER BY seq ASC, action_id ASC"
                ),
            )
            .bind(*space_id.as_uuid())
            .bind(chunk.iter().map(Id::to_string).collect::<Vec<_>>())
            .fetch_all(&mut *transaction)
            .await?;
            for row in rows {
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
        let values = chunk
            .iter()
            .enumerate()
            .map(|(index, _)| format!("(${}, ${})", 2 + index * 2, 3 + index * 2))
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = space_raw_query_as::<MessageRow>(
            space_id,
            &format!(
                "SELECT {PG_MESSAGE_COLUMNS} FROM proj_messages \
                 WHERE space_id = $1 AND (chat_id, message_id) IN ({values})"
            ),
        )
        .bind(*space_id.as_uuid());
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
        let row = space_raw_query_as::<MessageCursorReadRow>(
            space_id,
            &format!(
                "SELECT {MESSAGE_CURSOR_COLUMNS} FROM proj_message_cursors \
                 WHERE space_id = $1 AND chat_id = $2 AND message_id = $3 \
                 ORDER BY seq ASC LIMIT 1"
            ),
        )
        .bind(*space_id.as_uuid())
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
        let values = chunk
            .iter()
            .enumerate()
            .map(|(index, _)| format!("(${}, ${})", 2 + index * 2, 3 + index * 2))
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = space_raw_query_as::<MessageRow>(
            space_id,
            &format!(
                "SELECT {PG_MESSAGE_COLUMNS} FROM proj_messages \
                 WHERE space_id = $1 AND (chat_id, seq) IN ({values})"
            ),
        )
        .bind(*space_id.as_uuid());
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
        let row = space_raw_query_as::<MessageCursorReadRow>(
            space_id,
            &format!(
                "SELECT {MESSAGE_CURSOR_COLUMNS} FROM proj_message_cursors \
                 WHERE space_id = $1 AND chat_id = $2 AND seq = $3 LIMIT 1"
            ),
        )
        .bind(*space_id.as_uuid())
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
        let rows = space_raw_query_as::<PageRow>(
            space_id,
            &format!(
                "SELECT {PG_PAGE_COLUMNS} FROM proj_pages \
                 WHERE space_id = $1 AND page_id = ANY($2)"
            ),
        )
        .bind(*space_id.as_uuid())
        .bind(chunk.iter().map(Id::to_string).collect::<Vec<_>>())
        .fetch_all(&mut *transaction)
        .await?;
        for row in rows {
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
            let rows = space_raw_query_as::<PageVersionReadRow>(
                space_id,
                &format!(
                    "SELECT {PG_PAGE_VERSION_COLUMNS} FROM proj_page_versions \
                     WHERE space_id = $1 AND page_id = ANY($2)"
                ),
            )
            .bind(*space_id.as_uuid())
            .bind(chunk.iter().map(Id::to_string).collect::<Vec<_>>())
            .fetch_all(&mut *transaction)
            .await?;
            for row in rows {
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
        let rows = space_raw_query_as::<QuestionReadRow>(
            space_id,
            &format!(
                "SELECT {PG_QUESTION_COLUMNS} FROM proj_questions \
                 WHERE space_id = $1 AND question_id = ANY($2)"
            ),
        )
        .bind(*space_id.as_uuid())
        .bind(chunk.iter().map(Id::to_string).collect::<Vec<_>>())
        .fetch_all(&mut *transaction)
        .await?;
        for row in rows {
            let view = row.into_view()?;
            questions.insert(view.question, view);
        }
    }

    // Load requested Standing Work firing histories.
    let mut standing_firings: HashMap<Id, Vec<crate::state::StandingWorkFireView>> = HashMap::new();
    for work in standing_works {
        let rows = space_raw_query_as::<StandingHistoryRow>(
            space_id,
            "SELECT scheduled_at, fired_at, outcome_json, run_status, run_error \
             FROM proj_standing_firings WHERE space_id = $1 AND work_id = $2 \
             ORDER BY COALESCE(seq, 0) ASC, fired_at ASC, scheduled_at ASC",
        )
        .bind(*space_id.as_uuid())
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
        if let Some(view) =
            read_compaction(space_id, &mut transaction, *chat, *thread, *bot).await?
        {
            compactions.insert((view.chat, view.thread, view.bot), view);
        }
    }

    // Load requested Group Threads.
    let mut group_threads: HashMap<(Id, Id), crate::state::ThreadView> = HashMap::new();
    let thread_pairs: Vec<(Id, Id)> = group_threads_to_load.into_iter().collect();
    for chunk in thread_pairs.chunks(PRELOAD_PAIR_CHUNK) {
        let values = chunk
            .iter()
            .enumerate()
            .map(|(index, _)| format!("(${}, ${})", 2 + index * 2, 3 + index * 2))
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = space_raw_query_as::<ThreadRow>(
            space_id,
            &format!(
                "SELECT {PG_THREAD_COLUMNS} FROM proj_threads \
                 WHERE space_id = $1 AND (group_id, thread_id) IN ({values})"
            ),
        )
        .bind(*space_id.as_uuid());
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
        let exists: Option<i32> = space_raw_query_scalar(
            space_id,
            "SELECT 1 FROM proj_runs \
             WHERE space_id = $1 AND quiet = 1 \
               AND standing_work_id = $2 AND standing_scheduled_at = $3 \
             LIMIT 1",
        )
        .bind(*space_id.as_uuid())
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

async fn read_projection_snapshot(
    pool: &PgPool,
    space_id: Id,
    request: ReadRequest,
) -> Result<ReadResponse, StoreError> {
    let _permit = space_semaphore(space_id)
        .clone()
        .acquire_owned()
        .await
        .unwrap();
    let mut connection = pool.acquire().await?;
    let mut transaction = connection.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *transaction)
        .await?;
    let response = match request {
        ReadRequest::Messages {
            chat,
            thread,
            after,
            limit,
        } => {
            let mut sql = format!(
                "SELECT {PG_MESSAGE_COLUMNS} FROM proj_messages \
                 WHERE space_id = $1 AND chat_id = $2"
            );
            let mut parameter = 3;
            if thread.is_some() {
                sql.push_str(&format!(" AND thread_id = ${parameter}"));
                parameter += 1;
            }
            sql.push_str(&format!(" AND seq > ${parameter} ORDER BY seq ASC"));
            parameter += 1;
            if read_limit(limit)?.is_some() {
                sql.push_str(&format!(" LIMIT ${parameter}"));
            }
            let mut query = space_raw_query_as::<MessageRow>(space_id, &sql)
                .bind(*space_id.as_uuid())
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
            let rows = space_raw_query_as::<ThreadRow>(
                space_id,
                &format!(
                    "SELECT {PG_THREAD_COLUMNS} FROM proj_threads \
                     WHERE space_id = $1 AND group_id = $2 \
                     ORDER BY last_activity_seq DESC, thread_id DESC"
                ),
            )
            .bind(*space_id.as_uuid())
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
            let rows = space_raw_query_as::<FileRow>(
                space_id,
                &format!(
                    "SELECT {FILE_COLUMNS} FROM proj_files \
                     WHERE space_id = $1 AND chat_id = $2 AND seq > $3 ORDER BY seq ASC"
                ),
            )
            .bind(*space_id.as_uuid())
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
            let groups = sorted_unique_ids(groups);
            let mut tasks = Vec::new();
            if !groups.is_empty() {
                let ready = if ready_only {
                    " AND state = 'ready' AND active_run_id IS NULL"
                } else {
                    ""
                };
                let rows = space_raw_query_as::<TaskRow>(
                    space_id,
                    &format!(
                        "SELECT {TASK_COLUMNS} FROM proj_tasks \
                         WHERE space_id = $1 AND group_id = ANY($2){ready} ORDER BY task_id ASC"
                    ),
                )
                .bind(*space_id.as_uuid())
                .bind(groups.iter().map(Id::to_string).collect::<Vec<_>>())
                .fetch_all(&mut *transaction)
                .await?;
                tasks = rows
                    .into_iter()
                    .map(|row| row.into_view())
                    .collect::<Result<Vec<_>, _>>()?;
            }
            ReadResponse::Tasks(tasks)
        }
        ReadRequest::Task { task } => {
            let row = space_raw_query_as::<TaskRow>(
                space_id,
                &format!(
                    "SELECT {TASK_COLUMNS} FROM proj_tasks WHERE space_id = $1 AND task_id = $2"
                ),
            )
            .bind(*space_id.as_uuid())
            .bind(task.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            ReadResponse::Task(Box::new(row.map(|row| row.into_view()).transpose()?))
        }
        ReadRequest::Message { message } => {
            let row = space_raw_query_as::<MessageRow>(
                space_id,
                &format!(
                    "SELECT {PG_MESSAGE_COLUMNS} FROM proj_messages \
                     WHERE space_id = $1 AND message_id = $2"
                ),
            )
            .bind(*space_id.as_uuid())
            .bind(message.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            ReadResponse::Message(Box::new(row.map(|row| row.into_view()).transpose()?))
        }
        ReadRequest::Run { run } => {
            let row = space_raw_query_as::<RunRow>(
                space_id,
                &format!(
                    "SELECT {PG_RUN_COLUMNS} FROM proj_runs \
                     WHERE space_id = $1 AND run_id = $2 \
                     AND status IN ('succeeded', 'failed', 'cancelled')"
                ),
            )
            .bind(*space_id.as_uuid())
            .bind(run.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            ReadResponse::Run(Box::new(row.map(|row| row.into_view()).transpose()?))
        }
        ReadRequest::RunIdentity { run } => {
            let row = space_raw_query_as::<RunIdentityRow>(
                space_id,
                "SELECT run_id, chat_id, thread_id, bot_id, acting_id, subagent, origin, status, seq \
                 FROM proj_runs WHERE space_id = $1 AND run_id = $2",
            )
            .bind(*space_id.as_uuid())
            .bind(run.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            ReadResponse::RunIdentity(Box::new(row.map(|row| row.into_identity()).transpose()?))
        }
        ReadRequest::Runs(request) => {
            ReadResponse::Runs(read_postgres_runs(&mut transaction, space_id, request).await?)
        }
        ReadRequest::Subagents(query) => ReadResponse::Subagents(
            read_postgres_subagents(&mut transaction, space_id, query).await?,
        ),
        ReadRequest::BotUsages { bot, now } => {
            let mut sql = "SELECT bot_id, started_at, usage_uncached_input AS uncached_input, \
                           usage_cache_read AS cache_read, usage_cache_write AS cache_write, \
                           usage_output AS output, usage_reasoning AS reasoning \
                           FROM proj_runs WHERE space_id = $1 AND started_at IS NOT NULL"
                .to_owned();
            if bot.is_some() {
                sql.push_str(" AND bot_id = $2");
            }
            sql.push_str(" ORDER BY bot_id, started_at");
            let mut query =
                space_raw_query_as::<RunUsageRow>(space_id, &sql).bind(*space_id.as_uuid());
            if let Some(bot) = bot {
                query = query.bind(bot.to_string());
            }
            let rows = query.fetch_all(&mut *transaction).await?;
            ReadResponse::BotUsages(bot_usages(rows, now)?)
        }
        ReadRequest::File { file } => {
            let row = space_raw_query_as::<FileRow>(
                space_id,
                &format!(
                    "SELECT {FILE_COLUMNS} FROM proj_files WHERE space_id = $1 AND file_id = $2"
                ),
            )
            .bind(*space_id.as_uuid())
            .bind(file.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            ReadResponse::File(row.map(|row| row.into_view()).transpose()?)
        }
        ReadRequest::ActionImage { run, action } => {
            let image = space_raw_query_as::<ActionImageRow>(
                space_id,
                "SELECT r.run_id, r.chat_id, r.acting_id, r.status, r.seq, a.image_sha256 \
                 FROM proj_run_actions a \
                 JOIN proj_runs r ON r.space_id = a.space_id AND r.run_id = a.run_id \
                 WHERE a.space_id = $1 AND a.run_id = $2 AND a.action_id = $3",
            )
            .bind(*space_id.as_uuid())
            .bind(run.to_string())
            .bind(action.to_string())
            .fetch_optional(&mut *transaction)
            .await?
            .map(|row| row.into_snapshot())
            .transpose()?;
            ReadResponse::ActionImage(image)
        }
        ReadRequest::Page { page } => {
            let row = space_raw_query_as::<PageRow>(
                space_id,
                &format!(
                    "SELECT {PG_PAGE_COLUMNS} FROM proj_pages WHERE space_id = $1 AND page_id = $2"
                ),
            )
            .bind(*space_id.as_uuid())
            .bind(page.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            ReadResponse::Page(row.map(|row| row.into_view()).transpose()?)
        }
        ReadRequest::PageLibrary { bot } => {
            let pages = space_raw_query_as::<PageRow>(
                space_id,
                &format!(
                    "SELECT {PG_PAGE_COLUMNS} FROM proj_pages \
                     WHERE space_id = $1 AND bot_id = $2 ORDER BY updated DESC, page_id ASC"
                ),
            )
            .bind(*space_id.as_uuid())
            .bind(bot.to_string())
            .fetch_all(&mut *transaction)
            .await?;
            let files = space_raw_query_as::<FileRow>(
                space_id,
                &format!(
                    "SELECT {FILE_COLUMNS} FROM proj_files \
                     WHERE space_id = $1 AND author = $2 ORDER BY seq ASC"
                ),
            )
            .bind(*space_id.as_uuid())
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
                let placeholders = (2..=kinds.len() + 1)
                    .map(|parameter| format!("${parameter}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let after_parameter = kinds.len() + 2;
                let sql = format!(
                    "{EVENTS} WHERE space_id = $1 AND kind IN ({placeholders}) \
                     AND seq > ${after_parameter} ORDER BY kind, seq"
                );
                let mut query = space_raw_query(space_id, &sql).bind(*space_id.as_uuid());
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
        ReadRequest::SearchMessages(search) => ReadResponse::SearchMessages(
            search_postgres_messages(&mut transaction, space_id, search).await?,
        ),
        ReadRequest::SearchFiles(search) => ReadResponse::SearchFiles(
            search_postgres_files(&mut transaction, space_id, search).await?,
        ),
        ReadRequest::SearchConversationHistory(request) => ReadResponse::Messages(
            search_postgres_history(&mut transaction, space_id, request).await?,
        ),
        ReadRequest::ReadConversationWindow(request) => ReadResponse::Messages(
            read_postgres_history_window(&mut transaction, space_id, request).await?,
        ),
        ReadRequest::GroupThreadActivity(request) => ReadResponse::ThreadActivity(
            group_thread_activity_postgres(&mut transaction, space_id, request).await?,
        ),
        ReadRequest::HistorySnapshot(request) => ReadResponse::HistorySnapshot(
            read_history_snapshot(&mut transaction, space_id, request, &mut || {
                Box::pin(async {})
            })
            .await?,
        ),
        ReadRequest::BotReplied(query) => ReadResponse::BotReplied(
            read_bot_replied_since(&mut transaction, space_id, query).await?,
        ),
        ReadRequest::HandoffCount(request) => ReadResponse::HandoffCount(
            read_handoff_count(&mut transaction, space_id, request).await?,
        ),
        ReadRequest::StandingHistory { work, limit } => ReadResponse::StandingHistory(
            read_standing_history(&mut transaction, space_id, work, limit).await?,
        ),
        ReadRequest::StandingBaseline(request) => ReadResponse::StandingBaseline(
            read_standing_baseline(&mut transaction, space_id, request).await?,
        ),
        ReadRequest::PushNotifications(request) => {
            let mut notifications = super::read::PushNotifications::default();
            if !request.runs.is_empty() {
                let rows = space_raw_query(
                    space_id,
                    "SELECT r.run_id, r.chat_id, r.thread_id, r.bot_id, r.acting_id, \
                     r.message_id, r.origin, r.quiet::BIGINT AS quiet, r.subagent, \
                     r.reply_id, m.reply_to_id AS source_reply_to_id \
                     FROM proj_runs r \
                     LEFT JOIN proj_messages m ON m.space_id = r.space_id \
                     AND m.message_id = r.message_id \
                     WHERE r.space_id = $1 AND r.run_id = ANY($2)",
                )
                .bind(*space_id.as_uuid())
                .bind(request.runs.iter().map(Id::to_string).collect::<Vec<_>>())
                .fetch_all(&mut *transaction)
                .await?;
                for row in rows {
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
            if !messages.is_empty() {
                let rows = space_raw_query(
                    space_id,
                    "SELECT message_id, chat_id, thread_id, author, mentions_json, reply_to_id \
                     FROM proj_messages WHERE space_id = $1 AND message_id = ANY($2)",
                )
                .bind(*space_id.as_uuid())
                .bind(
                    sorted_unique_ids(messages)
                        .iter()
                        .map(Id::to_string)
                        .collect::<Vec<_>>(),
                )
                .fetch_all(&mut *transaction)
                .await?;
                for row in rows {
                    let message = row.push_message()?;
                    notifications.messages.insert(message.id, message);
                }
            }
            let mut bots = request.bots;
            bots.extend(notifications.runs.values().map(|run| run.bot));
            if !bots.is_empty() {
                let rows = space_raw_query(
                    space_id,
                    "SELECT entity_id, dto_version::BIGINT AS dto_version, \
                     data_json::jsonb ->> 'entity' AS entity, \
                     data_json::jsonb ->> 'id' AS identity, \
                     data_json::jsonb ->> 'name' AS name, \
                     jsonb_typeof(data_json::jsonb -> 'name') AS name_type \
                     FROM space_entities \
                     WHERE space_id = $1 AND kind = 'bot' AND entity_id = ANY($2)",
                )
                .bind(*space_id.as_uuid())
                .bind(
                    sorted_unique_ids(bots)
                        .iter()
                        .map(Id::to_string)
                        .collect::<Vec<_>>(),
                )
                .fetch_all(&mut *transaction)
                .await?;
                for row in rows {
                    let (bot, name) = row.push_bot_name()?;
                    notifications.bot_names.insert(bot, name);
                }
            }
            ReadResponse::PushNotifications(notifications)
        }
        ReadRequest::PendingDeliveries(deliveries) => {
            let PendingDeliveryQuery {
                bot,
                chat,
                acting,
                cancelled,
            } = deliveries;
            let mut sql = format!(
                "SELECT {PG_RUN_COLUMNS} FROM proj_runs \
                 WHERE space_id = $1 AND bot_id = $2"
            );
            if chat.is_some() {
                sql.push_str(" AND chat_id = $3");
            }
            if acting.is_some() {
                let parameter = if chat.is_some() { 4 } else { 3 };
                sql.push_str(&format!(" AND acting_id = ${parameter}"));
            }
            sql.push_str(
                " AND subagent IS NOT NULL AND delivered = 0 \
                 AND status IN ('succeeded', 'failed', 'cancelled')",
            );
            if !cancelled {
                sql.push_str(" AND status <> 'cancelled'");
            }
            sql.push_str(" ORDER BY seq ASC");
            let mut statement = space_raw_query_as::<RunRow>(space_id, &sql)
                .bind(*space_id.as_uuid())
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
                let anchor_thread: Option<Option<String>> = space_raw_query_scalar(
                    space_id,
                    "SELECT thread_id FROM proj_messages \
                     WHERE space_id = $1 AND message_id = $2 AND chat_id = $3",
                )
                .bind(*space_id.as_uuid())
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
            ReadResponse::LaneRuns(read_lane_runs(space_id, &mut transaction, query).await?)
        }
        ReadRequest::ActiveSubagentRuns { bot } => ReadResponse::ActiveSubagentRuns(
            read_active_subagent_runs(space_id, &mut transaction, bot).await?,
        ),
        ReadRequest::DeliveryContext(query) => ReadResponse::DeliveryContext(
            read_delivery_context(space_id, &mut transaction, query).await?,
        ),
        ReadRequest::QueuePlace(query) => {
            ReadResponse::QueuePlace(read_queue_place(space_id, &mut transaction, query).await?)
        }
        ReadRequest::ActiveTaskForRun { run } => ReadResponse::ActiveTaskForRun(
            read_active_task_for_run(space_id, &mut transaction, run).await?,
        ),
        ReadRequest::SteerMessages { chat, message_ids } => ReadResponse::SteerMessages(
            read_steer_messages(space_id, &mut transaction, chat, message_ids).await?,
        ),
        ReadRequest::StandingActiveRuns { work } => ReadResponse::StandingActiveRuns(
            read_standing_active_runs(space_id, &mut transaction, work).await?,
        ),
        ReadRequest::StandingOccurrence { work, scheduled_at } => {
            ReadResponse::StandingOccurrence(Box::new(
                read_standing_occurrence(space_id, &mut transaction, work, scheduled_at).await?,
            ))
        }
        ReadRequest::StandingHandledOccurrences { work, from, until } => {
            ReadResponse::StandingHandledOccurrences(
                read_standing_handled_occurrences(space_id, &mut transaction, work, from, until)
                    .await?,
            )
        }
        ReadRequest::StandingUnfiredChecks => ReadResponse::StandingUnfiredChecks(
            read_standing_unfired_checks(space_id, &mut transaction).await?,
        ),
        ReadRequest::WakeupHydration(request) => ReadResponse::WakeupHydration(Box::new(
            read_wakeup_hydration(space_id, &mut transaction, request).await?,
        )),
        ReadRequest::Thread { group, thread } => ReadResponse::Thread(Box::new(
            read_thread(space_id, &mut transaction, group, thread).await?,
        )),
        ReadRequest::FilesInScope { chat, file_ids } => ReadResponse::FilesInScope(
            read_files_in_scope(space_id, &mut transaction, chat, file_ids).await?,
        ),
        ReadRequest::Compaction { chat, thread, bot } => ReadResponse::Compaction(Box::new(
            read_compaction(space_id, &mut transaction, chat, thread, bot).await?,
        )),
        ReadRequest::Questions { chat } => {
            ReadResponse::Questions(read_questions_in(space_id, &mut transaction, chat).await?)
        }
        ReadRequest::Question { question } => ReadResponse::Question(Box::new(
            read_question(space_id, &mut transaction, question).await?,
        )),
        ReadRequest::Approval { approval } => ReadResponse::Approval(Box::new(
            read_approval(space_id, &mut transaction, approval).await?,
        )),
        ReadRequest::BotAffectedGroups { bot } => ReadResponse::BotAffectedGroups(
            read_bot_affected_groups(space_id, &mut transaction, bot).await?,
        ),
        ReadRequest::CompletionTasks { run } => {
            let mut tasks = CompletionTaskIds::default();
            let active: Option<(String, String)> = space_raw_query_as(
                space_id,
                "SELECT task_id, group_id FROM proj_tasks \
                 WHERE space_id = $1 AND active_run_id = $2 LIMIT 1",
            )
            .bind(*space_id.as_uuid())
            .bind(run.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            if let Some((task, group)) = active {
                let dependents: Vec<String> = space_raw_query_scalar(
                    space_id,
                    "SELECT d.task_id FROM proj_tasks AS d \
                     WHERE d.space_id = $1 AND d.group_id = $2 AND d.state = 'waiting' \
                       AND EXISTS (SELECT 1 FROM \
                                   json_array_elements_text(d.needs_json::json) AS need(value) \
                                   WHERE need.value = $3) \
                       AND NOT EXISTS (SELECT 1 FROM \
                           json_array_elements_text(d.needs_json::json) AS need(value) \
                           LEFT JOIN proj_tasks AS completed \
                               ON completed.space_id = d.space_id \
                              AND completed.task_id = need.value \
                           WHERE need.value <> $4 \
                             AND (completed.task_id IS NULL \
                                  OR completed.state <> 'completed')) \
                     ORDER BY d.task_id",
                )
                .bind(*space_id.as_uuid())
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
            let rows: Vec<String> = space_raw_query_scalar(
                space_id,
                "SELECT question_id FROM proj_questions \
                 WHERE space_id = $1 AND chat_id = $2 \
                   AND decision_json IS NULL AND expired = 0 AND closed = 0",
            )
            .bind(*space_id.as_uuid())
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
            let active: i64 = space_raw_query_scalar(
                space_id,
                "SELECT COUNT(*) FROM proj_runs \
                 WHERE space_id = $1 AND bot_id = $2 AND subagent IS NULL \
                   AND status IN ('queued', 'running')",
            )
            .bind(*space_id.as_uuid())
            .bind(bot.to_string())
            .fetch_one(&mut *transaction)
            .await?;
            ReadResponse::ActiveRunCount(super::read::total(active)?)
        }
        ReadRequest::RunStatusCounts => {
            let mut counts = super::read::RunStatusCounts::default();
            let rows = space_raw_query(
                space_id,
                "SELECT status, COUNT(*) AS count FROM proj_runs \
                 WHERE space_id = $1 GROUP BY status",
            )
            .bind(*space_id.as_uuid())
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
            let counts = space_raw_query(
                space_id,
                "SELECT status, COUNT(*) AS count FROM proj_runs \
                 WHERE space_id = $1 GROUP BY status",
            )
            .bind(*space_id.as_uuid())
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
                space_raw_query_scalar::<i64>(
                    space_id,
                    "SELECT COUNT(*) FROM proj_approvals \
                     WHERE space_id = $1 AND decided IS NULL",
                )
                .bind(*space_id.as_uuid())
                .fetch_one(&mut *transaction)
                .await?,
            )
            .map_err(|_| corrupt("projected Approval count is negative"))?;
            let recent = space_raw_query(
                space_id,
                "SELECT run_id, bot_id, status, seq, started_seq, usage_seq, \
                 usage_uncached_input, usage_cache_read, usage_cache_write, \
                 usage_output, usage_reasoning \
                 FROM proj_runs WHERE space_id = $1 ORDER BY seq DESC LIMIT 10",
            )
            .bind(*space_id.as_uuid())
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
    connection: &mut PgConnection,
    space_id: Id,
    query: BotReplyQuery,
) -> Result<bool, StoreError> {
    // A repeated Message ID keeps every Bot write as its own cursor row, so a
    // later human rewrite of the same ID cannot hide an earlier Bot reply.
    let sql = match query.thread {
        Some(_) => {
            "SELECT EXISTS(SELECT 1 FROM proj_message_cursors \
             WHERE space_id = $1 AND chat_id = $2 AND thread_id = $3 \
               AND seq > $4 AND seq <= $5 AND bot_id IS NOT NULL)"
        }
        None => {
            "SELECT EXISTS(SELECT 1 FROM proj_message_cursors \
             WHERE space_id = $1 AND chat_id = $2 AND thread_id IS NULL \
               AND seq > $3 AND seq <= $4 AND bot_id IS NOT NULL)"
        }
    };
    let mut statement = space_raw_query_scalar::<bool>(space_id, sql).bind(*space_id.as_uuid());
    statement = statement.bind(query.chat.to_string());
    if let Some(thread) = query.thread {
        statement = statement.bind(thread.to_string());
    }
    Ok(statement
        .bind(query.after.as_i64())
        .bind(query.upto.as_i64())
        .fetch_one(&mut *connection)
        .await?)
}

async fn read_handoff_count(
    connection: &mut PgConnection,
    space_id: Id,
    request: HandoffBudgetRequest,
) -> Result<u64, StoreError> {
    let (sql, binds) = match request.thread {
        Some(thread) => (
            "SELECT COUNT(*) FROM proj_message_cursors \
             WHERE space_id = $1 AND chat_id = $2 AND thread_id = $3 \
               AND handoff_json IS NOT NULL \
               AND seq > (SELECT COALESCE(MAX(seq), 0) FROM proj_message_cursors \
                          WHERE space_id = $1 AND chat_id = $4 AND thread_id = $5 \
                            AND bot_id IS NULL)",
            vec![
                request.chat.to_string(),
                thread.to_string(),
                request.chat.to_string(),
                thread.to_string(),
            ],
        ),
        None => (
            "SELECT COUNT(*) FROM proj_message_cursors \
             WHERE space_id = $1 AND chat_id = $2 AND thread_id IS NULL \
               AND handoff_json IS NOT NULL \
               AND seq > (SELECT COALESCE(MAX(seq), 0) FROM proj_message_cursors \
                          WHERE space_id = $1 AND chat_id = $3 AND thread_id IS NULL \
                            AND bot_id IS NULL)",
            vec![request.chat.to_string(), request.chat.to_string()],
        ),
    };
    let mut query = space_raw_query_scalar::<i64>(space_id, sql).bind(*space_id.as_uuid());
    for bind in binds {
        query = query.bind(bind);
    }
    total(query.fetch_one(&mut *connection).await?)
}

/// Reads one lane's earliest queued Run and whether the lane still works one.
async fn read_lane_runs(
    space_id: Id,
    connection: &mut PgConnection,
    query: LaneRunQuery,
) -> Result<LaneRuns, StoreError> {
    let (queued, active_run) = match query.subagent {
        Some(subagent) => {
            let subagent_id = subagent.to_string();
            let queued_id: Option<String> = space_raw_query_scalar(
                space_id,
                "SELECT run_id FROM proj_runs \
                 WHERE space_id = $1 AND bot_id = $2 AND subagent = $3 \
                   AND subagent IS NOT NULL \
                   AND status IN ('queued', 'running', 'waiting') AND status = 'queued' \
                 ORDER BY seq ASC LIMIT 1",
            )
            .bind(*space_id.as_uuid())
            .bind(query.bot.to_string())
            .bind(subagent_id.clone())
            .fetch_optional(&mut *connection)
            .await?;
            let active_id: Option<String> = space_raw_query_scalar(
                space_id,
                "SELECT run_id FROM proj_runs \
                 WHERE space_id = $1 AND bot_id = $2 AND subagent = $3 \
                   AND subagent IS NOT NULL \
                   AND status IN ('queued', 'running', 'waiting') \
                   AND status IN ('running', 'waiting') \
                 ORDER BY seq ASC LIMIT 1",
            )
            .bind(*space_id.as_uuid())
            .bind(query.bot.to_string())
            .bind(subagent_id)
            .fetch_optional(&mut *connection)
            .await?;
            (parse_id(queued_id)?, parse_id(active_id)?)
        }
        None => {
            let queued_id: Option<String> = space_raw_query_scalar(
                space_id,
                "SELECT run_id FROM proj_runs \
                 WHERE space_id = $1 AND bot_id = $2 AND subagent IS NULL \
                   AND status IN ('queued', 'running') AND status = 'queued' \
                 ORDER BY seq ASC LIMIT 1",
            )
            .bind(*space_id.as_uuid())
            .bind(query.bot.to_string())
            .fetch_optional(&mut *connection)
            .await?;
            (parse_id(queued_id)?, None)
        }
    };
    Ok(LaneRuns { queued, active_run })
}

/// Reads every active (`queued`, `running`, or `waiting`) Subagent Run of one
/// Bot from `proj_runs_active_subagent`.
async fn read_active_subagent_runs(
    space_id: Id,
    connection: &mut PgConnection,
    bot: Id,
) -> Result<Vec<ActiveSubagentRun>, StoreError> {
    let rows: Vec<(String, String)> = space_raw_query_as(
        space_id,
        "SELECT run_id, subagent FROM proj_runs \
         WHERE space_id = $1 AND bot_id = $2 AND subagent IS NOT NULL \
           AND status IN ('queued', 'running', 'waiting') \
         ORDER BY seq ASC",
    )
    .bind(*space_id.as_uuid())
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
async fn read_delivery_context(
    space_id: Id,
    connection: &mut PgConnection,
    query: DeliveryContextQuery,
) -> Result<DeliveryContext, StoreError> {
    let run_ids: Vec<String> = space_raw_query_scalar(
        space_id,
        "SELECT run_id FROM proj_runs \
         WHERE space_id = $1 AND bot_id = $2 AND subagent IS NULL \
           AND status IN ('queued', 'running') \
           AND chat_id = $3 AND acting_id = $4",
    )
    .bind(*space_id.as_uuid())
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
                space_raw_query_scalar(
                    space_id,
                    "SELECT COALESCE(MAX(seq), 0) FROM proj_message_cursors \
                     WHERE space_id = $1 AND chat_id = $2 \
                       AND thread_id = $3 AND bot_id IS NULL",
                )
                .bind(*space_id.as_uuid())
                .bind(query.chat.to_string())
                .bind(thread.to_string())
                .fetch_one(&mut *connection)
                .await?
            }
            None => {
                space_raw_query_scalar(
                    space_id,
                    "SELECT COALESCE(MAX(seq), 0) FROM proj_message_cursors \
                     WHERE space_id = $1 AND chat_id = $2 \
                       AND thread_id IS NULL AND bot_id IS NULL",
                )
                .bind(*space_id.as_uuid())
                .bind(query.chat.to_string())
                .fetch_one(&mut *connection)
                .await?
            }
        };
        let deliveries: i64 = match query.thread {
            Some(thread) => {
                space_raw_query_scalar(
                    space_id,
                    "SELECT COUNT(*) FROM proj_runs AS r \
                     WHERE r.space_id = $1 AND r.chat_id = $2 AND r.seq > $3 \
                       AND r.bot_id = $4 AND r.acting_id = $5 \
                       AND r.origin = 'subagent_delivery' \
                       AND (SELECT c.thread_id FROM proj_message_cursors AS c \
                            WHERE c.space_id = r.space_id AND c.chat_id = r.chat_id \
                              AND c.message_id = r.message_id \
                            ORDER BY c.seq ASC LIMIT 1) = $6",
                )
                .bind(*space_id.as_uuid())
                .bind(query.chat.to_string())
                .bind(last_user)
                .bind(query.bot.to_string())
                .bind(query.acting.to_string())
                .bind(thread.to_string())
                .fetch_one(&mut *connection)
                .await?
            }
            None => {
                space_raw_query_scalar(
                    space_id,
                    "SELECT COUNT(*) FROM proj_runs AS r \
                     WHERE r.space_id = $1 AND r.chat_id = $2 AND r.seq > $3 \
                       AND r.bot_id = $4 AND r.acting_id = $5 \
                       AND r.origin = 'subagent_delivery' \
                       AND (SELECT c.thread_id FROM proj_message_cursors AS c \
                            WHERE c.space_id = r.space_id AND c.chat_id = r.chat_id \
                              AND c.message_id = r.message_id \
                            ORDER BY c.seq ASC LIMIT 1) IS NULL",
                )
                .bind(*space_id.as_uuid())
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
    space_id: Id,
    connection: &mut PgConnection,
    query: QueuePlaceQuery,
) -> Result<u32, StoreError> {
    let active: i64 = space_raw_query_scalar(
        space_id,
        "SELECT COUNT(*) FROM proj_runs \
         WHERE space_id = $1 AND bot_id = $2 AND subagent IS NULL \
           AND status IN ('queued', 'running') AND seq < $3",
    )
    .bind(*space_id.as_uuid())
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
    space_id: Id,
    connection: &mut PgConnection,
    run: Id,
) -> Result<Option<Id>, StoreError> {
    let task: Option<String> = space_raw_query_scalar(
        space_id,
        "SELECT task_id FROM proj_tasks \
         WHERE space_id = $1 AND active_run_id = $2 LIMIT 1",
    )
    .bind(*space_id.as_uuid())
    .bind(run.to_string())
    .fetch_optional(&mut *connection)
    .await?;
    parse_id(task)
}

/// Point-reads steer Messages and their Conversation-scoped File rows.
async fn read_steer_messages(
    space_id: Id,
    connection: &mut PgConnection,
    chat: Id,
    message_ids: Vec<Id>,
) -> Result<SteerMessages, StoreError> {
    let mut messages = HashMap::new();
    let mut file_ids = Vec::new();
    for chunk in sorted_unique_ids(message_ids).chunks(PG_SEARCH_CHAT_CHUNK) {
        let rows = space_raw_query_as::<MessageRow>(
            space_id,
            &format!(
                "SELECT {PG_MESSAGE_COLUMNS} FROM proj_messages \
                 WHERE space_id = $1 AND chat_id = $2 AND message_id = ANY($3)"
            ),
        )
        .bind(*space_id.as_uuid())
        .bind(chat.to_string())
        .bind(chunk.iter().map(|id| id.to_string()).collect::<Vec<_>>())
        .fetch_all(&mut *connection)
        .await?;
        for row in rows {
            let message = row.into_view()?;
            if let Some(file) = message.file {
                file_ids.push(file);
            }
            messages.insert(message.id, message);
        }
    }
    let mut files = HashMap::new();
    for chunk in sorted_unique_ids(file_ids).chunks(PG_SEARCH_CHAT_CHUNK) {
        let rows = space_raw_query_as::<FileRow>(
            space_id,
            &format!(
                "SELECT {FILE_COLUMNS} FROM proj_file_scopes \
                 WHERE space_id = $1 AND chat_id = $2 AND file_id = ANY($3)"
            ),
        )
        .bind(*space_id.as_uuid())
        .bind(chat.to_string())
        .bind(chunk.iter().map(|id| id.to_string()).collect::<Vec<_>>())
        .fetch_all(&mut *connection)
        .await?;
        for row in rows {
            let file = row.into_view()?;
            files.insert(file.id, file);
        }
    }
    Ok(SteerMessages { messages, files })
}

/// Reads active (`queued`, `running`, `waiting`) Standing Work Run IDs via
/// `proj_runs_standing_active`.
async fn read_standing_active_runs(
    space_id: Id,
    connection: &mut PgConnection,
    work: Option<Id>,
) -> Result<Vec<Id>, StoreError> {
    let rows: Vec<String> = match work {
        Some(work) => {
            space_raw_query_scalar(
                space_id,
                "SELECT run_id FROM proj_runs \
                 WHERE space_id = $1 AND origin = 'standing_work' \
                   AND status IN ('queued', 'running', 'waiting') \
                   AND standing_work_id = $2 ORDER BY seq ASC",
            )
            .bind(*space_id.as_uuid())
            .bind(work.to_string())
            .fetch_all(&mut *connection)
            .await?
        }
        None => {
            space_raw_query_scalar(
                space_id,
                "SELECT run_id FROM proj_runs \
                 WHERE space_id = $1 AND origin = 'standing_work' \
                   AND status IN ('queued', 'running', 'waiting') \
                 ORDER BY seq ASC",
            )
            .bind(*space_id.as_uuid())
            .fetch_all(&mut *connection)
            .await?
        }
    };
    rows.into_iter().map(required_id).collect()
}

/// Point-reads the firing and/or earliest quiet check Run for one Standing
/// Work occurrence `(work, scheduled_at)`.
async fn read_standing_occurrence(
    space_id: Id,
    connection: &mut PgConnection,
    work: Id,
    scheduled_at: Timestamp,
) -> Result<StandingOccurrence, StoreError> {
    let firing = space_raw_query_as::<StandingHistoryRow>(
        space_id,
        "SELECT scheduled_at, fired_at, outcome_json, run_status, run_error \
         FROM proj_standing_firings \
         WHERE space_id = $1 AND work_id = $2 AND scheduled_at = $3 LIMIT 1",
    )
    .bind(*space_id.as_uuid())
    .bind(work.to_string())
    .bind(scheduled_at.as_microseconds())
    .fetch_optional(&mut *connection)
    .await?
    .map(StandingHistoryRow::into_view)
    .transpose()?;
    let check_id: Option<String> = space_raw_query_scalar(
        space_id,
        "SELECT run_id FROM proj_runs \
         WHERE space_id = $1 AND quiet = 1 \
           AND standing_work_id = $2 AND standing_scheduled_at = $3 \
         ORDER BY seq ASC LIMIT 1",
    )
    .bind(*space_id.as_uuid())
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
    space_id: Id,
    connection: &mut PgConnection,
    work: Id,
    from: Timestamp,
    until: Option<Timestamp>,
) -> Result<std::collections::BTreeSet<Timestamp>, StoreError> {
    let fired: Vec<i64> = match until {
        Some(until) => {
            space_raw_query_scalar(
                space_id,
                "SELECT scheduled_at FROM proj_standing_firings \
                 WHERE space_id = $1 AND work_id = $2 \
                   AND scheduled_at >= $3 AND scheduled_at <= $4",
            )
            .bind(*space_id.as_uuid())
            .bind(work.to_string())
            .bind(from.as_microseconds())
            .bind(until.as_microseconds())
            .fetch_all(&mut *connection)
            .await?
        }
        None => {
            space_raw_query_scalar(
                space_id,
                "SELECT scheduled_at FROM proj_standing_firings \
                 WHERE space_id = $1 AND work_id = $2 AND scheduled_at >= $3",
            )
            .bind(*space_id.as_uuid())
            .bind(work.to_string())
            .bind(from.as_microseconds())
            .fetch_all(&mut *connection)
            .await?
        }
    };
    let checked: Vec<i64> = match until {
        Some(until) => {
            space_raw_query_scalar(
                space_id,
                "SELECT DISTINCT standing_scheduled_at FROM proj_runs \
                 WHERE space_id = $1 AND quiet = 1 AND standing_work_id = $2 \
                   AND standing_scheduled_at >= $3 AND standing_scheduled_at <= $4",
            )
            .bind(*space_id.as_uuid())
            .bind(work.to_string())
            .bind(from.as_microseconds())
            .bind(until.as_microseconds())
            .fetch_all(&mut *connection)
            .await?
        }
        None => {
            space_raw_query_scalar(
                space_id,
                "SELECT DISTINCT standing_scheduled_at FROM proj_runs \
                 WHERE space_id = $1 AND quiet = 1 AND standing_work_id = $2 \
                   AND standing_scheduled_at >= $3",
            )
            .bind(*space_id.as_uuid())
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
    space_id: Id,
    connection: &mut PgConnection,
) -> Result<Vec<Id>, StoreError> {
    let rows: Vec<String> = space_raw_query_scalar(
        space_id,
        "SELECT r.run_id FROM proj_runs AS r \
         WHERE r.space_id = $1 AND r.quiet = 1 \
           AND r.status IN ('succeeded', 'failed', 'cancelled') \
           AND r.standing_work_id IS NOT NULL \
           AND r.standing_scheduled_at IS NOT NULL \
           AND NOT EXISTS ( \
               SELECT 1 FROM proj_standing_firings AS f \
               WHERE f.space_id = r.space_id \
                 AND f.work_id = r.standing_work_id \
                 AND f.scheduled_at = r.standing_scheduled_at \
           ) \
         ORDER BY r.seq ASC",
    )
    .bind(*space_id.as_uuid())
    .fetch_all(&mut *connection)
    .await?;
    rows.into_iter().map(required_id).collect()
}

/// Reads the bounded projection inputs needed to rebuild `WakeupState` from an
/// entities-hydrated Hot `State`.
async fn read_wakeup_hydration(
    space_id: Id,
    connection: &mut PgConnection,
    request: crate::store::read::WakeupHydrationRequest,
) -> Result<crate::store::read::WakeupHydration, StoreError> {
    let mut hydration = crate::store::read::WakeupHydration::default();
    let work_ids = sorted_unique_ids(request.work_ids);
    for chunk in work_ids.chunks(PG_SEARCH_CHAT_CHUNK) {
        let ids: Vec<String> = chunk.iter().map(Id::to_string).collect();
        let rows: Vec<(String, i64)> = space_raw_query_as(
            space_id,
            "SELECT work_id, scheduled_at FROM proj_standing_firings \
             WHERE space_id = $1 AND work_id = ANY($2) ORDER BY scheduled_at ASC",
        )
        .bind(*space_id.as_uuid())
        .bind(ids)
        .fetch_all(&mut *connection)
        .await?;
        for (work_id, scheduled_at) in rows {
            let work = required_id(work_id)?;
            let at = Timestamp::from_microseconds(scheduled_at)
                .ok_or_else(|| corrupt("Standing Work firing scheduled_at is out of range"))?;
            hydration.standing_firings.entry(work).or_default().push(at);
        }
    }

    let quiet_rows: Vec<(String, String, String, String, i64)> = space_raw_query_as(
        space_id,
        "SELECT run_id, standing_work_id, bot_id, chat_id, standing_scheduled_at \
         FROM proj_runs \
         WHERE space_id = $1 AND quiet = 1 \
           AND standing_work_id IS NOT NULL \
           AND standing_scheduled_at IS NOT NULL \
         ORDER BY seq ASC",
    )
    .bind(*space_id.as_uuid())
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
    space_id: Id,
    connection: &mut PgConnection,
    group: Option<Id>,
    thread: Id,
) -> Result<Option<crate::state::ThreadView>, StoreError> {
    let row = match group {
        Some(group) => {
            space_raw_query_as::<ThreadRow>(
                space_id,
                &format!(
                    "SELECT {PG_THREAD_COLUMNS} FROM proj_threads \
                 WHERE space_id = $1 AND group_id = $2 AND thread_id = $3 LIMIT 1"
                ),
            )
            .bind(*space_id.as_uuid())
            .bind(group.to_string())
            .bind(thread.to_string())
            .fetch_optional(&mut *connection)
            .await?
        }
        None => {
            space_raw_query_as::<ThreadRow>(
                space_id,
                &format!(
                    "SELECT {PG_THREAD_COLUMNS} FROM proj_threads \
                 WHERE space_id = $1 AND thread_id = $2 LIMIT 1"
                ),
            )
            .bind(*space_id.as_uuid())
            .bind(thread.to_string())
            .fetch_optional(&mut *connection)
            .await?
        }
    };
    row.map(|row| Ok(row.into_snapshot()?.thread)).transpose()
}

async fn read_files_in_scope(
    space_id: Id,
    connection: &mut PgConnection,
    chat: Id,
    file_ids: Vec<Id>,
) -> Result<HashMap<Id, crate::state::FileView>, StoreError> {
    let mut files = HashMap::new();
    let ids = sorted_unique_ids(file_ids);
    for chunk in ids.chunks(PG_SEARCH_CHAT_CHUNK) {
        let id_strings: Vec<String> = chunk.iter().map(Id::to_string).collect();
        let rows = space_raw_query_as::<FileRow>(
            space_id,
            &format!(
                "SELECT {FILE_COLUMNS} FROM proj_file_scopes \
                 WHERE space_id = $1 AND chat_id = $2 AND file_id = ANY($3)"
            ),
        )
        .bind(*space_id.as_uuid())
        .bind(chat.to_string())
        .bind(id_strings)
        .fetch_all(&mut *connection)
        .await?;
        for row in rows {
            let view = row.into_view()?;
            files.insert(view.id, view);
        }
    }
    Ok(files)
}

async fn read_compaction(
    space_id: Id,
    connection: &mut PgConnection,
    chat: Id,
    thread: Option<Id>,
    bot: Id,
) -> Result<Option<crate::state::CompactionView>, StoreError> {
    let thread_key = thread.map(|id| id.to_string()).unwrap_or_default();
    let row = space_raw_query_as::<CompactionRow>(
        space_id,
        "SELECT chat_id, thread_id, thread_key, bot_id, up_to_seq, summary, seq \
         FROM proj_compactions \
         WHERE space_id = $1 AND chat_id = $2 AND thread_key = $3 AND bot_id = $4 LIMIT 1",
    )
    .bind(*space_id.as_uuid())
    .bind(chat.to_string())
    .bind(&thread_key)
    .bind(bot.to_string())
    .fetch_optional(&mut *connection)
    .await?;
    row.map(CompactionRow::into_view).transpose()
}

async fn read_questions_in(
    space_id: Id,
    connection: &mut PgConnection,
    chat: Id,
) -> Result<Vec<crate::state::QuestionView>, StoreError> {
    let rows = space_raw_query_as::<QuestionReadRow>(
        space_id,
        &format!(
            "SELECT {PG_QUESTION_COLUMNS} FROM proj_questions \
             WHERE space_id = $1 AND chat_id = $2 ORDER BY seq ASC"
        ),
    )
    .bind(*space_id.as_uuid())
    .bind(chat.to_string())
    .fetch_all(&mut *connection)
    .await?;
    rows.into_iter().map(QuestionReadRow::into_view).collect()
}

async fn read_question(
    space_id: Id,
    connection: &mut PgConnection,
    question: Id,
) -> Result<Option<crate::state::QuestionView>, StoreError> {
    let row = space_raw_query_as::<QuestionReadRow>(
        space_id,
        &format!(
            "SELECT {PG_QUESTION_COLUMNS} FROM proj_questions \
             WHERE space_id = $1 AND question_id = $2 LIMIT 1"
        ),
    )
    .bind(*space_id.as_uuid())
    .bind(question.to_string())
    .fetch_optional(&mut *connection)
    .await?;
    row.map(QuestionReadRow::into_view).transpose()
}

async fn read_approval(
    space_id: Id,
    connection: &mut PgConnection,
    approval: Id,
) -> Result<Option<crate::state::ApprovalView>, StoreError> {
    let row: Option<String> = space_raw_query_scalar(
        space_id,
        "SELECT card_json FROM proj_approvals WHERE space_id = $1 AND approval_id = $2 LIMIT 1",
    )
    .bind(*space_id.as_uuid())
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
    space_id: Id,
    connection: &mut PgConnection,
    bot: Id,
) -> Result<Vec<Id>, StoreError> {
    let bot_id = bot.to_string();
    let author = serde_json::to_string(&Author::Bot(bot))
        .map_err(|error| corrupt(format!("invalid bot author json: {error}")))?;
    let mut groups = std::collections::BTreeSet::new();
    let activity: Vec<String> = space_raw_query_scalar(
        space_id,
        "SELECT DISTINCT group_id FROM proj_group_bot_activity \
         WHERE space_id = $1 AND bot_id = $2",
    )
    .bind(*space_id.as_uuid())
    .bind(&bot_id)
    .fetch_all(&mut *connection)
    .await?;
    for group in activity {
        groups.insert(required_id(group)?);
    }
    let authored_messages: Vec<String> = space_raw_query_scalar(
        space_id,
        "SELECT DISTINCT chat_id FROM proj_messages WHERE space_id = $1 AND author = $2",
    )
    .bind(*space_id.as_uuid())
    .bind(&author)
    .fetch_all(&mut *connection)
    .await?;
    for chat in authored_messages {
        groups.insert(required_id(chat)?);
    }
    let handoff_like = format!("%{bot_id}%");
    let handoffs: Vec<(String, String)> = space_raw_query_as(
        space_id,
        "SELECT chat_id, handoff_json FROM proj_messages \
         WHERE space_id = $1 AND handoff_json IS NOT NULL AND handoff_json LIKE $2",
    )
    .bind(*space_id.as_uuid())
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
    let authored_files: Vec<String> = space_raw_query_scalar(
        space_id,
        "SELECT DISTINCT chat_id FROM proj_file_scopes WHERE space_id = $1 AND author = $2",
    )
    .bind(*space_id.as_uuid())
    .bind(&author)
    .fetch_all(&mut *connection)
    .await?;
    for chat in authored_files {
        groups.insert(required_id(chat)?);
    }
    Ok(groups.into_iter().collect())
}

async fn read_standing_history(
    connection: &mut PgConnection,
    space_id: Id,
    work: Id,
    limit: usize,
) -> Result<Option<Vec<crate::state::StandingWorkFireView>>, StoreError> {
    let legacy: i64 = space_raw_query_scalar(
        space_id,
        "SELECT COUNT(*) FROM proj_standing_firings \
         WHERE space_id = $1 AND work_id = $2 AND seq IS NULL",
    )
    .bind(*space_id.as_uuid())
    .bind(work.to_string())
    .fetch_one(&mut *connection)
    .await?;
    if legacy != 0 {
        return Ok(None);
    }
    let limit = read_limit(Some(limit))?.expect("a Standing Work history limit");
    let rows = space_raw_query_as::<StandingHistoryRow>(
        space_id,
        "SELECT scheduled_at, fired_at, outcome_json, run_status, run_error \
         FROM proj_standing_firings WHERE space_id = $1 AND work_id = $2 \
         ORDER BY seq DESC, fired_at DESC, scheduled_at DESC LIMIT $3",
    )
    .bind(*space_id.as_uuid())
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
    connection: &mut PgConnection,
    space_id: Id,
    request: StandingBaselineRequest,
) -> Result<Option<neha_computer::ShellOutput>, StoreError> {
    if request.comparable_identity().is_none() {
        return Ok(None);
    }
    let scheduled_at = request.scheduled_at.as_microseconds();
    let rows = space_raw_query(
        space_id,
        "SELECT run_id, actions_json, standing_command, standing_interval, \
         standing_generation, standing_manual::BIGINT AS standing_manual FROM proj_runs \
         WHERE space_id = $1 AND standing_work_id = $2 AND run_id <> $3 \
            AND quiet = 1 AND status IN ('succeeded', 'failed') \
            AND (standing_scheduled_at < $4 \
                OR (standing_scheduled_at = $4 AND seq < $5)) \
         ORDER BY standing_scheduled_at DESC, seq DESC",
    )
    .bind(*space_id.as_uuid())
    .bind(request.work.to_string())
    .bind(request.current_run.to_string())
    .bind(scheduled_at)
    .bind(request.seq.as_i64())
    .fetch_all(&mut *connection)
    .await?;
    let outcomes: Vec<String> = space_raw_query_scalar(
        space_id,
        "SELECT outcome_json FROM proj_standing_firings WHERE space_id = $1 AND work_id = $2",
    )
    .bind(*space_id.as_uuid())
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

async fn search_postgres_messages(
    connection: &mut sqlx::postgres::PgConnection,
    space_id: Id,
    search: MessageSearch,
) -> Result<Vec<MessageView>, StoreError> {
    if search.chats.is_empty() || search.limit == 0 {
        return Ok(Vec::new());
    }
    let limit = read_limit(Some(search.limit))?.expect("a nonzero search limit");
    let mut rows = Vec::new();
    for chats in search.chats.chunks(PG_SEARCH_CHAT_CHUNK) {
        let mut sql = format!(
            "SELECT {PG_MESSAGE_COLUMNS} FROM proj_messages \
             WHERE space_id = $1 AND chat_id IN ({}) \
             AND text_folded LIKE $2 ESCAPE '\\'",
            (3..=chats.len() + 2)
                .map(|parameter| format!("${parameter}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let mut parameter = chats.len() + 3;
        if search.files_only {
            sql.push_str(" AND file_id IS NOT NULL");
        }
        if search.since.is_some() {
            sql.push_str(&format!(" AND at >= ${parameter}"));
            parameter += 1;
        }
        if search.until.is_some() {
            sql.push_str(&format!(" AND at <= ${parameter}"));
            parameter += 1;
        }
        sql.push_str(&format!(" ORDER BY seq DESC LIMIT ${parameter}"));
        let mut query = space_raw_query_as::<MessageRow>(space_id, &sql)
            .bind(*space_id.as_uuid())
            .bind(search_like_pattern(&search.query));
        for chat in chats {
            query = query.bind(chat.to_string());
        }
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
        .collect::<Result<Vec<_>, _>>()
}

async fn search_postgres_files(
    connection: &mut sqlx::postgres::PgConnection,
    space_id: Id,
    search: FileSearch,
) -> Result<Vec<FileSearchMatch>, StoreError> {
    if search.chats.is_empty() || search.limit == 0 {
        return Ok(Vec::new());
    }
    let limit = read_limit(Some(search.limit))?.expect("a nonzero search limit");
    let mut rows = Vec::with_capacity(search.limit);
    for chats in search.chats.chunks(PG_SEARCH_CHAT_CHUNK) {
        let mut sql = format!(
            "SELECT {FILE_COLUMNS}, \
             (SELECT message_id FROM proj_messages \
              WHERE space_id = proj_files.space_id AND chat_id = proj_files.chat_id \
                AND file_id = proj_files.file_id \
              ORDER BY seq ASC LIMIT 1) AS carrier_message_id \
             FROM proj_files \
             WHERE space_id = $1 AND chat_id IN ({}) \
               AND name_folded LIKE $2 ESCAPE '\\'",
            (3..=chats.len() + 2)
                .map(|parameter| format!("${parameter}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let mut parameter = chats.len() + 3;
        if search.since.is_some() {
            sql.push_str(&format!(" AND at >= ${parameter}"));
            parameter += 1;
        }
        if search.until.is_some() {
            sql.push_str(&format!(" AND at <= ${parameter}"));
            parameter += 1;
        }
        sql.push_str(&format!(" ORDER BY seq DESC LIMIT ${parameter}"));
        let mut query = space_raw_query(space_id, &sql)
            .bind(*space_id.as_uuid())
            .bind(search_like_pattern(&search.query));
        for chat in chats {
            query = query.bind(chat.to_string());
        }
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
    let mut carrier_ids = Vec::new();
    for (_, carrier) in &rows {
        if let Some(carrier) = carrier {
            carrier_ids.push(carrier.clone());
        }
    }
    let mut carriers = HashMap::new();
    if !carrier_ids.is_empty() {
        let placeholders = (2..=carrier_ids.len() + 1)
            .map(|parameter| format!("${parameter}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut query = space_raw_query_as::<MessageRow>(
            space_id,
            &format!(
                "SELECT {PG_MESSAGE_COLUMNS} FROM proj_messages \
                 WHERE space_id = $1 AND message_id IN ({placeholders})"
            ),
        )
        .bind(*space_id.as_uuid());
        for carrier in carrier_ids {
            query = query.bind(carrier);
        }
        for row in query.fetch_all(connection).await? {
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
        .collect()
}

/// Searches one Conversation's projection rows for every folded word.
async fn search_postgres_history(
    connection: &mut sqlx::postgres::PgConnection,
    space_id: Id,
    request: HistorySearchRequest,
) -> Result<Vec<MessageView>, StoreError> {
    let limit = read_limit(Some(request.limit))?.expect("a history search limit");
    let mut sql = format!(
        "SELECT {PG_MESSAGE_COLUMNS} FROM proj_messages \
         WHERE space_id = $1 AND chat_id = $2"
    );
    let mut parameter = 3;
    if !request.terms.is_empty() {
        // A Message matches when its own text holds every word, or when the
        // File it carried does. The File branch joins the carrier's row, so
        // one ORDER BY and one LIMIT cover both.
        sql.push_str(" AND ((");
        for index in 0..request.terms.len() {
            if index > 0 {
                sql.push_str(" AND ");
            }
            sql.push_str(&format!("text_folded LIKE ${parameter} ESCAPE '\\'"));
            parameter += 1;
        }
        sql.push_str(
            ") OR (proj_messages.file_id IS NOT NULL \
             AND EXISTS (SELECT 1 FROM proj_file_scopes f \
             WHERE f.space_id = proj_messages.space_id \
             AND f.chat_id = proj_messages.chat_id \
             AND f.file_id = proj_messages.file_id",
        );
        for _ in &request.terms {
            sql.push_str(&format!(" AND f.name_folded LIKE ${parameter} ESCAPE '\\'"));
            parameter += 1;
        }
        sql.push_str(")))");
    }
    if request.thread.is_some() {
        sql.push_str(&format!(" AND thread_id = ${parameter}"));
        parameter += 1;
    }
    if let Some(author) = request.author {
        // The tag is one of two SQL constants, never a bound value.
        sql.push_str(&format!(" AND position('{}' in author) > 0", author.tag()));
    }
    if request.since.is_some() {
        sql.push_str(&format!(" AND at >= ${parameter}"));
        parameter += 1;
    }
    if request.until.is_some() {
        sql.push_str(&format!(" AND at <= ${parameter}"));
        parameter += 1;
    }
    sql.push_str(&format!(" AND seq <= ${parameter}"));
    parameter += 1;
    if request.before_seq.is_some() {
        sql.push_str(&format!(" AND seq < ${parameter}"));
        parameter += 1;
    }
    sql.push_str(&format!(" ORDER BY seq DESC LIMIT ${parameter}"));
    let mut query = space_raw_query_as::<MessageRow>(space_id, &sql)
        .bind(*space_id.as_uuid())
        .bind(request.chat.to_string());
    for term in &request.terms {
        query = query.bind(search_like_pattern(term));
    }
    for term in &request.terms {
        query = query.bind(search_like_pattern(term));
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
async fn group_thread_activity_postgres(
    connection: &mut sqlx::postgres::PgConnection,
    space_id: Id,
    request: ThreadActivityRequest,
) -> Result<Vec<ThreadActivity>, StoreError> {
    let bound = request.max_seq.as_i64();
    let rows: Vec<(String, i64, i64, i64)> = space_raw_query_as(
        space_id,
        "SELECT m.thread_id, m.seq, m.at, \
                (SELECT COALESCE(SUM(CASE WHEN m3.message_id <> m3.thread_id THEN 1 ELSE 0 END), 0)::BIGINT \
                   FROM proj_messages m3 \
                  WHERE m3.space_id = m.space_id AND m3.chat_id = m.chat_id \
                    AND m3.thread_id = m.thread_id AND m3.seq <= $3) AS reply_count \
           FROM proj_messages m \
          WHERE m.space_id = $1 AND m.chat_id = $2 AND m.seq <= $3 \
            AND m.thread_id IS NOT NULL \
            AND m.seq = (SELECT MAX(m2.seq) FROM proj_messages m2 \
                          WHERE m2.space_id = m.space_id AND m2.chat_id = m.chat_id \
                            AND m2.thread_id = m.thread_id AND m2.seq <= $3)",
    )
    .bind(*space_id.as_uuid())
    .bind(request.group.to_string())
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
async fn read_postgres_history_window(
    connection: &mut sqlx::postgres::PgConnection,
    space_id: Id,
    request: HistoryWindowRequest,
) -> Result<Vec<MessageView>, StoreError> {
    if request.limit == 0 {
        return Ok(Vec::new());
    }
    let limit = read_limit(Some(request.limit))?.expect("a history window limit");
    let rows = if let Some(around_seq) = request.around_seq {
        // The centre Message anchors the window: half the rows read at or
        // before it, the rest after it, so the answer stays centred even when
        // one side runs out. A one-Message window still holds the centre.
        let before_count = (request.limit / 2).max(1);
        let after_count = request.limit - before_count;
        let before_count = read_limit(Some(before_count))?.expect("a nonzero history window half");
        let after_count = read_limit(Some(after_count))?.expect("a history window half fits");
        let mut sql = format!(
            "SELECT {PG_MESSAGE_COLUMNS} FROM proj_messages \
             WHERE space_id = $1 AND chat_id = $2"
        );
        let mut parameter = 3;
        if request.thread.is_some() {
            sql.push_str(&format!(" AND thread_id = ${parameter}"));
            parameter += 1;
        }
        sql.push_str(&format!(" AND seq <= ${parameter}"));
        parameter += 1;
        sql.push_str(&format!(
            " AND seq <= ${parameter} ORDER BY seq DESC LIMIT ${}",
            parameter + 1
        ));
        let mut query = space_raw_query_as::<MessageRow>(space_id, &sql)
            .bind(*space_id.as_uuid())
            .bind(request.chat.to_string());
        if let Some(thread) = request.thread {
            query = query.bind(thread.to_string());
        }
        let mut before = query
            .bind(request.max_seq.as_i64())
            .bind(around_seq.as_i64())
            .bind(before_count)
            .fetch_all(&mut *connection)
            .await?;
        before.reverse();
        let mut rows = before;
        if after_count > 0 {
            let mut sql = format!(
                "SELECT {PG_MESSAGE_COLUMNS} FROM proj_messages \
                 WHERE space_id = $1 AND chat_id = $2"
            );
            let mut parameter = 3;
            if request.thread.is_some() {
                sql.push_str(&format!(" AND thread_id = ${parameter}"));
                parameter += 1;
            }
            sql.push_str(&format!(" AND seq <= ${parameter}"));
            parameter += 1;
            sql.push_str(&format!(
                " AND seq > ${parameter} ORDER BY seq ASC LIMIT ${}",
                parameter + 1
            ));
            let mut query = space_raw_query_as::<MessageRow>(space_id, &sql)
                .bind(*space_id.as_uuid())
                .bind(request.chat.to_string());
            if let Some(thread) = request.thread {
                query = query.bind(thread.to_string());
            }
            let after = query
                .bind(request.max_seq.as_i64())
                .bind(around_seq.as_i64())
                .bind(after_count)
                .fetch_all(&mut *connection)
                .await?;
            rows.extend(after);
        }
        rows.sort_by_key(|row| row.seq);
        rows.truncate(request.limit);
        rows
    } else if let Some(after_seq) = request.after_seq {
        let mut sql = format!(
            "SELECT {PG_MESSAGE_COLUMNS} FROM proj_messages \
             WHERE space_id = $1 AND chat_id = $2"
        );
        let mut parameter = 3;
        if request.thread.is_some() {
            sql.push_str(&format!(" AND thread_id = ${parameter}"));
            parameter += 1;
        }
        sql.push_str(&format!(" AND seq <= ${parameter}"));
        parameter += 1;
        sql.push_str(&format!(" AND seq > ${parameter}"));
        parameter += 1;
        if request.before_seq.is_some() {
            sql.push_str(&format!(" AND seq < ${parameter}"));
            parameter += 1;
        }
        sql.push_str(&format!(" ORDER BY seq ASC LIMIT ${parameter}"));
        let mut query = space_raw_query_as::<MessageRow>(space_id, &sql)
            .bind(*space_id.as_uuid())
            .bind(request.chat.to_string());
        if let Some(thread) = request.thread {
            query = query.bind(thread.to_string());
        }
        query = query
            .bind(request.max_seq.as_i64())
            .bind(after_seq.as_i64());
        if let Some(before_seq) = request.before_seq {
            query = query.bind(before_seq.as_i64());
        }
        query.bind(limit).fetch_all(&mut *connection).await?
    } else {
        // The newest Messages are read newest first and reversed into the
        // ascending order every window answer uses.
        let mut sql = format!(
            "SELECT {PG_MESSAGE_COLUMNS} FROM proj_messages \
             WHERE space_id = $1 AND chat_id = $2"
        );
        let mut parameter = 3;
        if request.thread.is_some() {
            sql.push_str(&format!(" AND thread_id = ${parameter}"));
            parameter += 1;
        }
        sql.push_str(&format!(" AND seq <= ${parameter}"));
        parameter += 1;
        if request.before_seq.is_some() {
            sql.push_str(&format!(" AND seq < ${parameter}"));
            parameter += 1;
        }
        sql.push_str(&format!(" ORDER BY seq DESC LIMIT ${parameter}"));
        let mut query = space_raw_query_as::<MessageRow>(space_id, &sql)
            .bind(*space_id.as_uuid())
            .bind(request.chat.to_string());
        if let Some(thread) = request.thread {
            query = query.bind(thread.to_string());
        }
        query = query.bind(request.max_seq.as_i64());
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

#[cfg(test)]
async fn read_raw_events(
    pool: &PgPool,
    space_id: Id,
    cursor: Seq,
    limit: usize,
) -> Result<RawEventPage, StoreError> {
    let _permit = space_semaphore(space_id)
        .clone()
        .acquire_owned()
        .await
        .unwrap();
    let mut connection = pool.acquire().await?;
    let mut transaction = connection.begin().await?;
    let page = read_raw_events_from(&mut transaction, space_id, cursor, limit).await?;
    transaction.commit().await?;
    Ok(page)
}

/// Reads one scoped event page without taking a lease or writing a snapshot.
pub(crate) async fn read_events_from(
    connection: &mut PgConnection,
    space_id: Id,
    cursor: Seq,
    limit: usize,
) -> Result<EventPage, StoreError> {
    let page = read_raw_events_from(connection, space_id, cursor, limit).await?;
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
    connection: &mut PgConnection,
    space_id: Id,
    cursor: Seq,
    limit: usize,
) -> Result<RawEventPage, StoreError> {
    let limit = i64::try_from(limit.max(1)).unwrap_or(i64::MAX);
    let rows = space_query(
        space_id,
        &format!("{EVENTS} WHERE seq > ? ORDER BY seq LIMIT ?"),
    )
    .bind(cursor.as_i64())
    .bind(limit)
    .fetch_all(connection)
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

/// Rebuilds the target read models inside the offline migration's single
/// transaction. The normal entity/projection writers and CommitPlan pipeline
/// are the only source of cache rows; no source cache is copied.
pub(crate) async fn rebuild_projections_in_transaction(
    transaction: &mut PgConnection,
    space_id: Id,
) -> Result<(), StoreError> {
    crate::projection::reset_postgres_projections(transaction, space_id).await?;
    let last: i64 = space_raw_query_scalar(
        space_id,
        "SELECT last_seq FROM space_cursors WHERE space_id = $1",
    )
    .bind(*space_id.as_uuid())
    .fetch_one(&mut *transaction)
    .await?;
    let last = Seq::from_i64(last).ok_or_else(|| corrupt("last_seq is not a cursor"))?;
    let mut state = State::default();
    let mut wakeup = WakeupState::from_state(&state).map_err(StoreError::Corrupt)?;
    let mut cursor = Seq::ZERO;
    let mut applied_seq = Seq::ZERO;
    while cursor < last {
        let page = read_raw_events_from(transaction, space_id, cursor, PAGE_SIZE).await?;
        if page.next <= cursor {
            return Err(corrupt("projection replay made no progress"));
        }
        let events = page.clone().into_events_until(cursor, last)?;
        cursor = page.next;
        if events.is_empty() {
            continue;
        }
        let next = events.last().expect("nonempty event page").seq;
        let plan = CommitPlan::build_replay(&state, applied_seq, events, &wakeup, Timestamp::now())
            .map_err(|error| StoreError::Corrupt(format!("projection replay failed: {error}")))?;
        crate::entities::write_postgres_entities(transaction, space_id, plan.entity_mutations())
            .await?;
        crate::projection::write_postgres_projections(
            transaction,
            space_id,
            plan.projection_mutations(),
        )
        .await?;
        plan.apply(applied_seq, &mut state, &mut wakeup)
            .map_err(|error| StoreError::FatalProjection(error.to_string()))?;
        applied_seq = next;
    }
    if cursor != last {
        return Err(corrupt(format!(
            "projection replay ended at {cursor:?}, expected last_seq {last:?}"
        )));
    }
    if applied_seq == Seq::ZERO {
        let settings = crate::entities::EntityMaterializer::initial_settings(&state)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        crate::entities::write_postgres_entities(transaction, space_id, &[settings]).await?;
    }
    crate::projection::write_postgres_marker(transaction, space_id, last).await?;
    Ok(())
}

async fn read_command(
    connection: &mut PgConnection,
    space_id: Id,
    command: Id,
) -> Result<Option<CommandRecord>, StoreError> {
    let row = space_query(
        space_id,
        "SELECT fingerprint, last_seq, result FROM commands WHERE command_id = ?",
    )
    .bind(command.to_string())
    .fetch_optional(connection)
    .await?;
    row.map(command_from_row).transpose()
}

fn command_from_row(row: PgRow) -> Result<CommandRecord, StoreError> {
    let fingerprint: String = row.try_get("fingerprint")?;
    let last: i64 = row.try_get("last_seq")?;
    let last_seq = Seq::from_i64(last).ok_or_else(|| corrupt("command cursor"))?;
    let stored: Option<String> = row.try_get("result")?;
    let result = stored
        .map(|text| serde_json::from_str(&text).map_err(|_| corrupt("command result")))
        .transpose()?;
    Ok(CommandRecord {
        fingerprint,
        last_seq,
        result,
    })
}

fn parse_id(text: Option<String>) -> Result<Option<Id>, StoreError> {
    text.map(|text| text.parse().map_err(|_| corrupt("id is not a UUID")))
        .transpose()
}

fn required_id(text: String) -> Result<Id, StoreError> {
    text.parse().map_err(|_| corrupt("id is not a UUID"))
}

pub(crate) fn channel_connection_from_row(
    row: &PgRow,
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

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

impl PostgresStore {
    async fn record_usage_inner(
        &self,
        row: crate::store::rows::UsageRecordRow,
    ) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut tx, _) = self.begin_write().await?;
        let q = space_raw_query(
            self.space_id,
            "INSERT INTO usage_records (\
             space_id, id, idempotency_key, created_at, month_key, day_key, acting_user_id, \
             bot_id, bot_name, run_id, call_kind, provider_scope, provider_id, provider_name, \
             model_name, uncached_input, cache_read, cache_write, output, reasoning, \
             cost_micro_usd, cache_savings_micro_usd, pricing_status, deployment_synced\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24) \
             ON CONFLICT(space_id, idempotency_key) DO NOTHING",
        )
        .bind(self.space_id.as_uuid())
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
        .bind(i32::from(row.deployment_synced));
        q.execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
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
             FROM usage_records WHERE space_id = $1",
        );
        let mut idx = 2usize;
        if acting_user.is_some() {
            sql.push_str(&format!(" AND acting_user_id = ${idx}"));
            idx += 1;
        }
        if since_micros.is_some() {
            sql.push_str(&format!(" AND created_at >= ${idx}"));
        }
        if exclude_personal {
            sql.push_str(" AND provider_scope IN ('space', 'deployment')");
        }
        sql.push_str(" ORDER BY created_at ASC, id ASC");
        let mut query = space_raw_query(self.space_id, &sql).bind(self.space_id.as_uuid());
        if let Some(user) = acting_user {
            query = query.bind(user.to_string());
        }
        if let Some(since) = since_micros {
            query = query.bind(since);
        }
        let rows = query.fetch_all(&self.pool).await?;
        rows.into_iter().map(|row| decode_usage_row(&row)).collect()
    }

    async fn member_month_space_spend_inner(
        &self,
        user: Id,
        month_key: String,
    ) -> Result<u64, StoreError> {
        let total: i64 = space_raw_query_scalar(
            self.space_id,
            "SELECT \
                 COALESCE((SELECT SUM(cost_micro_usd) FROM usage_records \
                     WHERE space_id = $1 AND month_key = $2 AND acting_user_id = $3 \
                     AND provider_scope IN ('space', 'deployment')), 0)::BIGINT \
               + COALESCE((SELECT SUM(cost_micro_usd) FROM compute_usage_records \
                     WHERE space_id = $1 AND month_key = $2 AND owner_user_id = $3), 0)::BIGINT",
        )
        .bind(self.space_id.as_uuid())
        .bind(month_key)
        .bind(user.to_string())
        .fetch_one(&self.pool)
        .await?;
        Ok(u64::try_from(total.max(0)).unwrap_or(0))
    }

    async fn all_members_month_space_spend_inner(
        &self,
        month_key: String,
    ) -> Result<HashMap<Id, u64>, StoreError> {
        let mut totals = HashMap::new();
        let rows = space_raw_query(
            self.space_id,
            "SELECT acting_user_id, COALESCE(SUM(cost_micro_usd), 0)::BIGINT AS total \
             FROM usage_records \
             WHERE space_id = $1 AND month_key = $2 AND provider_scope IN ('space', 'deployment') \
             GROUP BY acting_user_id",
        )
        .bind(self.space_id.as_uuid())
        .bind(&month_key)
        .fetch_all(&self.pool)
        .await?;
        for row in rows {
            let user_text: String = row.try_get("acting_user_id")?;
            let user = user_text
                .parse::<Id>()
                .map_err(|_| corrupt("usage acting_user_id"))?;
            let total: i64 = row.try_get("total")?;
            totals.insert(user, u64::try_from(total.max(0)).unwrap_or(0));
        }
        let compute_rows = space_raw_query(
            self.space_id,
            "SELECT owner_user_id, COALESCE(SUM(cost_micro_usd), 0)::BIGINT AS total \
             FROM compute_usage_records \
             WHERE space_id = $1 AND month_key = $2 \
             GROUP BY owner_user_id",
        )
        .bind(self.space_id.as_uuid())
        .bind(&month_key)
        .fetch_all(&self.pool)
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
            let placeholders = (0..batch.len())
                .map(|i| format!("${}", i + 2))
                .collect::<Vec<_>>()
                .join(",");
            let mut query = space_raw_query(
                self.space_id,
                &format!(
                    "SELECT run_id, COALESCE(SUM(cost_micro_usd), 0)::BIGINT AS cost, \
                     COALESCE(SUM(cache_savings_micro_usd), 0)::BIGINT AS savings, \
                     SUM(CASE WHEN pricing_status = 'unpriced' THEN 1 ELSE 0 END)::BIGINT AS unpriced, \
                     MIN(provider_scope) AS scope \
                     FROM usage_records WHERE space_id = $1 AND run_id IN ({placeholders}) GROUP BY run_id"
                ),
            )
            .bind(self.space_id.as_uuid());
            for run in batch {
                query = query.bind(run.to_string());
            }
            for row in query.fetch_all(&self.pool).await? {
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
        let row = space_raw_query(
            self.space_id,
            "SELECT default_monthly_limit_micro_usd, default_deployment_model, updated_at, updated_by \
             FROM space_quota_policy WHERE space_id = $1 AND policy_key = 'default'",
        )
        .bind(self.space_id.as_uuid())
        .fetch_optional(&self.pool)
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
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut tx, _) = self.begin_write().await?;
        space_raw_query(
            self.space_id,
            "INSERT INTO space_quota_policy (\
             space_id, policy_key, default_monthly_limit_micro_usd, default_deployment_model, updated_at, updated_by\
             ) VALUES ($1, 'default', $2, $3, $4, $5) \
             ON CONFLICT(space_id, policy_key) DO UPDATE SET \
             default_monthly_limit_micro_usd = EXCLUDED.default_monthly_limit_micro_usd, \
             default_deployment_model = EXCLUDED.default_deployment_model, \
             updated_at = EXCLUDED.updated_at, \
             updated_by = EXCLUDED.updated_by",
        )
        .bind(self.space_id.as_uuid())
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

        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut tx, _) = self.begin_write().await?;
        if let Some(record) = read_command(&mut tx, self.space_id, command).await? {
            if record.fingerprint != fingerprint {
                return Err(StoreError::IdempotencyConflict(command));
            }
            tx.commit().await?;
            return Ok(Some(record));
        }
        apply_postgres_quota_policy_write(&mut tx, self.space_id, write).await?;
        let stored = serde_json::to_string(&result).map_err(|_| corrupt("command result"))?;
        space_query(
            self.space_id,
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

    async fn member_quotas_inner(
        &self,
    ) -> Result<Vec<crate::store::rows::StoredMemberQuota>, StoreError> {
        let rows = space_raw_query(
            self.space_id,
            "SELECT user_id, mode, monthly_limit_micro_usd, updated_at, updated_by \
             FROM space_member_quotas WHERE space_id = $1 ORDER BY user_id ASC",
        )
        .bind(self.space_id.as_uuid())
        .fetch_all(&self.pool)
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
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut tx, _) = self.begin_write().await?;
        apply_postgres_member_quota_write(&mut tx, self.space_id, MemberQuotaWrite::Upsert(quota))
            .await?;
        tx.commit().await?;
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn delete_member_quota_inner(&self, user: Id) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut tx, _) = self.begin_write().await?;
        apply_postgres_member_quota_write(
            &mut tx,
            self.space_id,
            MemberQuotaWrite::Delete { user },
        )
        .await?;
        tx.commit().await?;
        Ok(())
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

        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut tx, _) = self.begin_write().await?;
        if let Some(record) = read_command(&mut tx, self.space_id, command).await? {
            if record.fingerprint != fingerprint {
                return Err(StoreError::IdempotencyConflict(command));
            }
            tx.commit().await?;
            return Ok(Some(record));
        }
        apply_postgres_member_quota_write(&mut tx, self.space_id, write).await?;
        let stored = serde_json::to_string(&result).map_err(|_| corrupt("command result"))?;
        space_query(
            self.space_id,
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

    async fn unsynced_deployment_usage_inner(
        &self,
    ) -> Result<Vec<crate::store::rows::UsageRecordRow>, StoreError> {
        let rows = space_raw_query(
            self.space_id,
            "SELECT id, idempotency_key, created_at, month_key, day_key, acting_user_id, \
             bot_id, bot_name, run_id, call_kind, provider_scope, provider_id, provider_name, \
             model_name, uncached_input, cache_read, cache_write, output, reasoning, \
             cost_micro_usd, cache_savings_micro_usd, pricing_status, deployment_synced \
             FROM usage_records WHERE space_id = $1 AND provider_scope = 'deployment' AND deployment_synced = 0 \
             ORDER BY created_at ASC",
        )
        .bind(self.space_id.as_uuid())
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(|row| decode_usage_row(&row)).collect()
    }

    async fn unsynced_deployment_spend_micro_usd_inner(&self) -> Result<u64, StoreError> {
        let total: i64 = space_raw_query_scalar(
            self.space_id,
            "SELECT \
                 COALESCE((SELECT SUM(cost_micro_usd) FROM usage_records \
                     WHERE space_id = $1 AND provider_scope = 'deployment' AND deployment_synced = 0), 0)::BIGINT \
               + COALESCE((SELECT SUM(cost_micro_usd) FROM compute_usage_records \
                     WHERE space_id = $1 AND billing_scope = 'deployment' AND deployment_synced = 0), 0)::BIGINT",
        )
        .bind(self.space_id.as_uuid())
        .fetch_one(&self.pool)
        .await?;
        Ok(u64::try_from(total.max(0)).unwrap_or(0))
    }

    async fn unsynced_deployment_pending_inner(&self) -> Result<bool, StoreError> {
        let pending: bool = space_raw_query_scalar(
            self.space_id,
            "SELECT \
                 EXISTS(SELECT 1 FROM usage_records \
                     WHERE space_id = $1 AND provider_scope = 'deployment' AND deployment_synced = 0) \
               OR EXISTS(SELECT 1 FROM compute_usage_records \
                     WHERE space_id = $1 AND billing_scope = 'deployment' AND deployment_synced = 0)",
        )
        .bind(self.space_id.as_uuid())
        .fetch_one(&self.pool)
        .await?;
        Ok(pending)
    }

    async fn mark_deployment_usage_synced_inner(&self, id: Id) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut tx, _) = self.begin_write().await?;
        space_raw_query(
            self.space_id,
            "UPDATE usage_records SET deployment_synced = 1 WHERE space_id = $1 AND id = $2",
        )
        .bind(self.space_id.as_uuid())
        .bind(id.to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn record_compute_usage_inner(
        &self,
        row: crate::store::rows::ComputeUsageRecordRow,
    ) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut tx, _) = self.begin_write().await?;
        space_raw_query(
            self.space_id,
            "INSERT INTO compute_usage_records (\
             space_id, id, idempotency_key, created_at, month_key, day_key, owner_user_id, \
             computer_id, computer_name, is_default, session_id, slice_index, \
             duration_seconds, billing_scope, rate_micro_usd_per_hour, cost_micro_usd, \
             deployment_synced\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17) \
             ON CONFLICT(space_id, idempotency_key) DO NOTHING",
        )
        .bind(self.space_id.as_uuid())
        .bind(row.id.to_string())
        .bind(&row.idempotency_key)
        .bind(row.created_at)
        .bind(&row.month_key)
        .bind(&row.day_key)
        .bind(row.owner_user_id.to_string())
        .bind(row.computer_id.to_string())
        .bind(&row.computer_name)
        .bind(i32::from(row.is_default))
        .bind(&row.session_id)
        .bind(i64::try_from(row.slice_index).unwrap_or(i64::MAX))
        .bind(i64::try_from(row.duration_seconds).unwrap_or(i64::MAX))
        .bind(row.billing_scope.as_str())
        .bind(i64::try_from(row.rate_micro_usd_per_hour).unwrap_or(i64::MAX))
        .bind(i64::try_from(row.cost_micro_usd).unwrap_or(i64::MAX))
        .bind(i32::from(row.deployment_synced))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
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
             deployment_synced FROM compute_usage_records WHERE space_id = $1",
        );
        let mut idx = 2usize;
        if since.is_some() {
            sql.push_str(&format!(" AND created_at >= ${idx}"));
            idx += 1;
        }
        if owner.is_some() {
            sql.push_str(&format!(" AND owner_user_id = ${idx}"));
        }
        sql.push_str(" ORDER BY created_at ASC, id ASC");
        let mut query = space_raw_query(self.space_id, &sql).bind(self.space_id.as_uuid());
        if let Some(since) = since {
            query = query.bind(since);
        }
        if let Some(owner) = owner {
            query = query.bind(owner.to_string());
        }
        let rows = query.fetch_all(&self.pool).await?;
        rows.into_iter()
            .map(|row| decode_postgres_compute_usage_row(&row))
            .collect()
    }

    async fn unsynced_compute_usage_inner(
        &self,
    ) -> Result<Vec<crate::store::rows::ComputeUsageRecordRow>, StoreError> {
        let rows = space_raw_query(
            self.space_id,
            "SELECT id, idempotency_key, created_at, month_key, day_key, owner_user_id, \
             computer_id, computer_name, is_default, session_id, slice_index, \
             duration_seconds, billing_scope, rate_micro_usd_per_hour, cost_micro_usd, \
             deployment_synced FROM compute_usage_records \
             WHERE space_id = $1 AND billing_scope = 'deployment' AND deployment_synced = 0 \
             ORDER BY created_at ASC",
        )
        .bind(self.space_id.as_uuid())
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| decode_postgres_compute_usage_row(&row))
            .collect()
    }

    async fn mark_compute_usage_synced_inner(&self, id: Id) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut tx, _) = self.begin_write().await?;
        space_raw_query(
            self.space_id,
            "UPDATE compute_usage_records SET deployment_synced = 1 WHERE space_id = $1 AND id = $2",
        )
        .bind(self.space_id.as_uuid())
        .bind(id.to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn apply_postgres_quota_policy_write(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    space_id: Id,
    write: QuotaPolicyWrite,
) -> Result<(), StoreError> {
    match write {
        QuotaPolicyWrite::ClearDefaultDeploymentModel {
            updated_at,
            updated_by,
        } => {
            space_raw_query(
                space_id,
                "UPDATE space_quota_policy \
                 SET default_deployment_model = NULL, updated_at = $2, updated_by = $3 \
                 WHERE space_id = $1 AND policy_key = 'default' AND default_deployment_model IS NOT NULL",
            )
            .bind(space_id.as_uuid())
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
            space_raw_query(
                space_id,
                "INSERT INTO space_quota_policy (\
                 space_id, policy_key, default_monthly_limit_micro_usd, default_deployment_model, updated_at, updated_by\
                 ) VALUES ($1, 'default', NULL, $2, $3, $4) \
                 ON CONFLICT(space_id, policy_key) DO UPDATE SET \
                 default_deployment_model = EXCLUDED.default_deployment_model, \
                 updated_at = EXCLUDED.updated_at, \
                 updated_by = EXCLUDED.updated_by",
            )
            .bind(space_id.as_uuid())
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
            space_raw_query(
                space_id,
                "INSERT INTO space_quota_policy (\
                 space_id, policy_key, default_monthly_limit_micro_usd, default_deployment_model, updated_at, updated_by\
                 ) VALUES ($1, 'default', $2, NULL, $3, $4) \
                 ON CONFLICT(space_id, policy_key) DO UPDATE SET \
                 default_monthly_limit_micro_usd = EXCLUDED.default_monthly_limit_micro_usd, \
                 updated_at = EXCLUDED.updated_at, \
                 updated_by = EXCLUDED.updated_by",
            )
            .bind(space_id.as_uuid())
            .bind(monthly_limit_micro_usd.map(|v| i64::try_from(v).unwrap_or(i64::MAX)))
            .bind(updated_at)
            .bind(updated_by.map(|id| id.to_string()))
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

async fn apply_postgres_member_quota_write(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    space_id: Id,
    write: MemberQuotaWrite,
) -> Result<(), StoreError> {
    match write {
        MemberQuotaWrite::Upsert(quota) => {
            let mode_str = match quota.mode {
                neha::surface::MemberQuotaMode::Default => "default",
                neha::surface::MemberQuotaMode::Unlimited => "unlimited",
                neha::surface::MemberQuotaMode::Custom => "custom",
            };
            space_raw_query(
                space_id,
                "INSERT INTO space_member_quotas (\
                 space_id, user_id, mode, monthly_limit_micro_usd, updated_at, updated_by\
                 ) VALUES ($1, $2, $3, $4, $5, $6) \
                 ON CONFLICT(space_id, user_id) DO UPDATE SET \
                 mode = EXCLUDED.mode, \
                 monthly_limit_micro_usd = EXCLUDED.monthly_limit_micro_usd, \
                 updated_at = EXCLUDED.updated_at, \
                 updated_by = EXCLUDED.updated_by",
            )
            .bind(space_id.as_uuid())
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
            space_raw_query(
                space_id,
                "DELETE FROM space_member_quotas WHERE space_id = $1 AND user_id = $2",
            )
            .bind(space_id.as_uuid())
            .bind(user.to_string())
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

impl RecordBackend for PostgresStore {
    fn reader(&self) -> Arc<dyn ReadBackend> {
        Arc::new(PostgresReader {
            pool: self.pool.clone(),
            space_id: self.space_id,
        })
    }

    fn space_scope(&self) -> &str {
        self.space_scope()
    }

    fn ownership_guard(&self) -> Option<Arc<dyn OwnershipGuard>> {
        Some(Arc::new(self.lease.clone()))
    }

    fn cluster_node(&self) -> Option<Arc<ClusterNode>> {
        Some(self.cluster_node())
    }

    fn space_lease(&self) -> Option<SpaceLease> {
        Some(self.space_lease())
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
    fn mark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        action: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.mark_channel_inbound(connection, message_id, action, created_at))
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

    fn record_bytes(&self) -> BoxFuture<'_, Result<Option<u64>, StoreError>> {
        Box::pin(self.record_bytes())
    }

    fn close(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.close())
    }

    fn close_projected<'a>(
        &'a self,
        seq: Seq,
        next_wakeup_at: Option<Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(self.close_projected(seq, next_wakeup_at))
    }

    fn close_projected_releasing_lease<'a>(
        &'a self,
        seq: Seq,
        next_wakeup_at: Option<Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(self.close_projected_releasing_lease(seq, next_wakeup_at))
    }

    fn settle_handoff(&self, now: Timestamp) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.settle_handoff(now))
    }

    #[cfg(feature = "test-support")]
    fn release(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.lease.release())
    }

    #[cfg(feature = "test-support")]
    fn set_next_wakeup_for_test(
        &self,
        at: Option<Timestamp>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            let _write = self.write_lock.lock().await;
            let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
            let (mut transaction, _) = self.begin_write().await?;
            cluster::write_next_wakeup(&mut transaction, self.space_id, at).await?;
            if let Err(error) = transaction.commit().await {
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
    }

    #[cfg(feature = "test-support")]
    fn simulate_crash_for_test(&self) {
        self.lease.suppress_drop_release_for_test();
        self.lease.node().stop_heartbeat_for_test();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use crate::projection::ProjectionMutation;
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
    use crate::postgres::{
        space_query, space_query_scalar, space_raw_query, test_admin_pool, test_pool,
    };

    async fn insert_standing_seed(
        pool: &PgPool,
        space: Id,
        work: Id,
        seed: &crate::store::read::standing_baseline_fixture::Seed,
    ) {
        if seed.legacy {
            space_raw_query(
                space,
                "INSERT INTO proj_runs (\
                 space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
                 quiet, standing_work_id, standing_scheduled_at, status, seq, usage_seq, \
                 cwd_writable, usage_uncached_input, usage_cache_read, usage_cache_write, \
                 usage_output, usage_reasoning, steps_json, actions_json, plan_json\
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'standing_work', $8, $9, $10, $11, \
                 $12, 0, 0, 0, 0, 0, 0, 0, '[]', $13, '[]')",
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
            .bind(&seed.actions_json)
            .execute(pool)
            .await
            .unwrap();
        } else {
            space_raw_query(
                space,
                "INSERT INTO proj_runs (\
                 space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
                 quiet, standing_work_id, standing_scheduled_at, standing_command, \
                 standing_interval, standing_generation, standing_manual, status, seq, \
                 usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                 usage_cache_write, usage_output, usage_reasoning, steps_json, actions_json, \
                 plan_json\
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'standing_work', $8, $9, $10, $11, \
                 $12, $13, $14, $15, $16, 0, 0, 0, 0, 0, 0, 0, '[]', $17, '[]')",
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
            .bind(&seed.actions_json)
            .execute(pool)
            .await
            .unwrap();
        }
        if let Some(outcome) = &seed.outcome_json {
            space_raw_query(
                space,
                "INSERT INTO proj_standing_firings \
                 (space_id, work_id, scheduled_at, fired_at, outcome_json) \
                 VALUES ($1, $2, $3, 0, $4)",
            )
            .bind(*space.as_uuid())
            .bind(work.to_string())
            .bind(seed.firing_scheduled_at)
            .bind(outcome)
            .execute(pool)
            .await
            .unwrap();
        }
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
        let mut connection = pool.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        read_standing_baseline(&mut transaction, space, request)
            .await
            .unwrap()
            .map(|shell| shell.stdout)
    }

    #[tokio::test]
    async fn postgres_standing_baseline_filters_identity_and_orders_by_schedule_then_seq() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let mut fixture = crate::store::read::standing_baseline_fixture::contract_fixture();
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
        insert_standing_fixture(&pool, space, &fixture).await;

        assert_eq!(
            standing_stdout(&pool, space, fixture.request(100, false))
                .await
                .as_deref(),
            Some("same-time")
        );
        assert_eq!(
            standing_stdout(&pool, space, fixture.request(50, false))
                .await
                .as_deref(),
            Some("last")
        );
        let mut empty = crate::store::read::standing_baseline_fixture::contract_fixture();
        empty.work = Id::new();
        assert_eq!(
            standing_stdout(&pool, space, empty.request(100, false)).await,
            None
        );
        let manual = crate::store::read::standing_baseline_fixture::manual_fixture();
        insert_standing_fixture(&pool, space, &manual).await;
        assert_eq!(
            standing_stdout(&pool, space, manual.request(100, false)).await,
            None
        );
        assert_eq!(
            standing_stdout(&pool, space, manual.request(100, true))
                .await
                .as_deref(),
            Some("manual")
        );
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_standing_baseline_is_space_scoped_and_legacy_safe() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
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
    async fn postgres_run_writer_roundtrips_standing_baseline_identity() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let run = Id::new();
        let row = RunRow {
            run_id: run.to_string(),
            chat_id: Id::new().to_string(),
            thread_id: None,
            bot_id: Id::new().to_string(),
            acting_id: Id::new().to_string(),
            command_id: Id::new().to_string(),
            message_id: Id::new().to_string(),
            origin: "standing_work".to_owned(),
            quiet: 1,
            standing_work_id: Some(Id::new().to_string()),
            standing_scheduled_at: Some(1_700_000_000_000_000),
            standing_command: Some("check".to_owned()),
            standing_interval: Some(300),
            standing_generation: Some(7),
            standing_manual: 1,
            status: "succeeded".to_owned(),
            started_at: Some(1_700_000_000_000_001),
            started_seq: Some(2),
            seq: 1,
            usage_seq: 3,
            reply_id: None,
            error: None,
            approval_id: None,
            vault_request_id: None,
            question_id: None,
            cwd: None,
            cwd_writable: 0,
            computer_id: None,
            access_json: None,
            usage_uncached_input: 0,
            usage_cache_read: 0,
            usage_cache_write: 0,
            usage_output: 0,
            usage_reasoning: 0,
            steps_json: "[]".to_owned(),
            actions_json: "[]".to_owned(),
            plan_json: "[]".to_owned(),
            waiting_json: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            result: None,
            delivered: 0,
            tainted: None,
        };
        let mut connection = pool.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        crate::projection::write_postgres_projections(
            &mut transaction,
            space,
            &[ProjectionMutation::RunUpsert(Box::new(row))],
        )
        .await
        .unwrap();
        transaction.commit().await.unwrap();
        drop(connection);
        let response = read_projection_snapshot(&pool, space, ReadRequest::Run { run })
            .await
            .unwrap();
        let stored = response.run().unwrap().expect("the projected quiet Run");
        assert_eq!(stored.standing_command.as_deref(), Some("check"));
        assert_eq!(stored.standing_interval, Some(300));
        assert_eq!(stored.standing_generation, Some(7));
        assert!(stored.standing_manual);
        pool.close().await;
    }

    #[test]
    fn search_chat_chunks_fit_the_postgres_bind_limit() {
        let chats = (0..=PG_SEARCH_CHAT_CHUNK)
            .map(|_| Id::new())
            .collect::<Vec<_>>();
        let chunks = chats.chunks(PG_SEARCH_CHAT_CHUNK).collect::<Vec<_>>();
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), PG_SEARCH_CHAT_CHUNK);
        assert_eq!(chunks[1].len(), 1);
        const {
            assert!(PG_SEARCH_CHAT_CHUNK + PG_SEARCH_FIXED_PARAMETERS <= PG_MAX_BIND_PARAMETERS);
        }
    }

    #[tokio::test]
    async fn postgres_search_across_bind_chunks_keeps_global_order_and_limit() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let chats = (0..=PG_SEARCH_CHAT_CHUNK)
            .map(|_| Id::new())
            .collect::<Vec<_>>();
        let oldest = Id::new();
        let newest = Id::new();
        let middle = Id::new();
        let author = json!({"kind": "user", "id": Id::new()}).to_string();
        for (message, chat, seq) in [
            (oldest, chats[0], 10_i64),
            (newest, chats[PG_SEARCH_CHAT_CHUNK], 30_i64),
            (middle, chats[1], 20_i64),
        ] {
            space_raw_query(
                space,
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
            .execute(&*pool)
            .await
            .unwrap();
        }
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
        space_raw_query(
            space,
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
        .execute(pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn postgres_history_snapshot_is_repeatable_read_and_rls_scoped() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        use crate::store::ProjectedStore;
        use crate::store::read::{history_fixture_events, history_update_events};

        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let store = Arc::new(crate::store::Store::from_backend(
            Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap()),
            None,
        ));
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

        let mut connection = pool.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *transaction)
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
        let snapshot = read_history_snapshot(&mut transaction, space, request.clone(), &mut hook)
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
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let store = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let semaphore = space_semaphore(space);
        let held = semaphore
            .clone()
            .acquire_many_owned(semaphore.available_permits() as u32)
            .await
            .unwrap();
        let mut reading = tokio::spawn({
            let store = Arc::clone(&store);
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
    async fn routing_reads_requested_rows_and_is_rls_scoped() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL routing test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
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
        space_raw_query(
            space,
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
        .execute(&*pool)
        .await
        .unwrap();
        space_raw_query(
            space,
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
        .execute(&*pool)
        .await
        .unwrap();
        space_raw_query(
            space,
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
        .execute(&*pool)
        .await
        .unwrap();
        space_raw_query(
            other_space,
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
        .execute(&*pool)
        .await
        .unwrap();
        space_raw_query(
            other_space,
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
        .execute(&*pool)
        .await
        .unwrap();
        space_raw_query(
            other_space,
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
        .execute(&*pool)
        .await
        .unwrap();

        let ids = RoutingIds {
            runs: vec![run],
            approvals: vec![approval],
            tasks: vec![task],
            pages: vec![page],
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
        let (pool, _schema) = test_pool(&url).await.unwrap();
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
        let record = Arc::new(
            crate::store::Store::open_postgres((*pool).clone(), space)
                .await
                .unwrap(),
        );
        let store = crate::store::ProjectedStore::open(Arc::clone(&record))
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
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let record = crate::store::Store::open_postgres((*pool).clone(), space)
            .await
            .unwrap();
        let due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();

        record
            .close_projected_releasing_lease(Seq::ZERO, Some(due))
            .await
            .unwrap();

        let wake: Option<i64> =
            space_query_scalar(space, "SELECT next_due_at FROM space_next_wakeups")
                .fetch_optional(&*pool)
                .await
                .unwrap();
        assert_eq!(
            wake,
            Some(due.as_microseconds()),
            "the due-now wakeup commits with the release"
        );
        let owner: Option<Uuid> =
            space_query_scalar(space, "SELECT owner_pod_id FROM space_leases")
                .fetch_one(&*pool)
                .await
                .unwrap();
        assert!(
            owner.is_none(),
            "the handoff lease is released in the same transaction"
        );
        let draining: bool = space_query_scalar(space, "SELECT draining FROM space_leases")
            .fetch_one(&*pool)
            .await
            .unwrap();
        assert!(draining, "the released lease is marked draining");
    }

    #[tokio::test]
    async fn a_failed_drain_release_rolls_back_the_due_now_wakeup() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL drain rollback test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let record = crate::store::Store::open_postgres((*pool).clone(), space)
            .await
            .unwrap();
        // Steal the lease so the release check fails inside the checkpoint
        // transaction, after the wakeup write.
        space_query(space, "UPDATE space_leases SET owner_pod_id = NULL")
            .execute(&*pool)
            .await
            .unwrap();
        let due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();

        let error = record
            .close_projected_releasing_lease(Seq::ZERO, Some(due))
            .await
            .unwrap_err();

        assert!(
            matches!(error, StoreError::AlreadyOwned),
            "a lost lease refuses the release: {error:?}"
        );
        let wake: Option<i64> =
            space_query_scalar(space, "SELECT next_due_at FROM space_next_wakeups")
                .fetch_optional(&*pool)
                .await
                .unwrap();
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
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let record = crate::store::Store::open_postgres((*pool).clone(), space)
            .await
            .unwrap();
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

        let wake: Option<i64> =
            space_query_scalar(space, "SELECT next_due_at FROM space_next_wakeups")
                .fetch_optional(&*pool)
                .await
                .unwrap();
        assert_eq!(
            wake,
            Some(due.as_microseconds()),
            "the settle writes the due-now wakeup"
        );
        let owner: Option<Uuid> =
            space_query_scalar(space, "SELECT owner_pod_id FROM space_leases")
                .fetch_one(&*pool)
                .await
                .unwrap();
        assert!(owner.is_none(), "the settle releases the lease");
        let draining: bool = space_query_scalar(space, "SELECT draining FROM space_leases")
            .fetch_one(&*pool)
            .await
            .unwrap();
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
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let record = crate::store::Store::open_postgres((*pool).clone(), space)
            .await
            .unwrap();
        // An ordinary checkpoint closes the store and releases the lease. A
        // drain failure discovered afterwards must still publish the wakeup:
        // the settle cannot treat the already-released lease as "nothing to do".
        record.close_projected(Seq::ZERO, None).await.unwrap();
        let due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();

        record.settle_handoff(due).await.unwrap();

        let wake: Option<i64> =
            space_query_scalar(space, "SELECT next_due_at FROM space_next_wakeups")
                .fetch_optional(&*pool)
                .await
                .unwrap();
        assert_eq!(
            wake,
            Some(due.as_microseconds()),
            "the settle writes the wakeup even after the lease was released"
        );
        let owner: Option<Uuid> =
            space_query_scalar(space, "SELECT owner_pod_id FROM space_leases")
                .fetch_one(&*pool)
                .await
                .unwrap();
        assert!(owner.is_none(), "the lease stays released");
        let draining: bool = space_query_scalar(space, "SELECT draining FROM space_leases")
            .fetch_one(&*pool)
            .await
            .unwrap();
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
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let first = PostgresStore::open((*pool).clone(), space).await.unwrap();

        // Expire the first owner so a second owner takes over with a newer
        // fencing token and writes its own future wakeup.
        stop_heartbeat_for_test(&first.lease);
        expire_lease_for_test(&pool, space).await.unwrap();
        let second = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let new_owner_due = Timestamp::from_microseconds(1_900_000_000_000_000).unwrap();
        let mut tx = pool.begin().await.unwrap();
        cluster::write_next_wakeup(&mut tx, space, Some(new_owner_due))
            .await
            .unwrap();
        tx.commit().await.unwrap();

        // A stale owner settling a failed handoff must be rejected and must
        // leave both the new owner's lease and its wakeup untouched.
        let stale_due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let error = first.settle_handoff(stale_due).await.unwrap_err();
        assert!(
            matches!(error, StoreError::AlreadyOwned),
            "stale owner settle must fail with AlreadyOwned: {error:?}"
        );
        let wake: Option<i64> =
            space_query_scalar(space, "SELECT next_due_at FROM space_next_wakeups")
                .fetch_optional(&*pool)
                .await
                .unwrap();
        assert_eq!(
            wake,
            Some(new_owner_due.as_microseconds()),
            "stale settle must not overwrite the new owner's wakeup"
        );
        let owner: Option<Uuid> =
            space_query_scalar(space, "SELECT owner_pod_id FROM space_leases")
                .fetch_one(&*pool)
                .await
                .unwrap();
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
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        store.lease.node().drain().await.unwrap();
        assert!(matches!(
            purge(&pool, space).await,
            Err(StoreError::AlreadyOwned)
        ));

        stop_heartbeat_for_test(&store.lease);
        expire_lease_for_test(&pool, space).await.unwrap();
        purge(&pool, space).await.unwrap();
    }

    #[tokio::test]
    async fn runtime_role_cannot_rewrite_or_forget_the_event_log() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL event tamper test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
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
            "UPDATE events SET data = '{}' WHERE seq = 1",
            "DELETE FROM events WHERE seq = 1",
        ] {
            let error = space_query(space, statement)
                .execute(&*pool)
                .await
                .expect_err("the runtime role must be refused");
            assert!(
                error.to_string().contains("permission denied"),
                "unexpected error for {statement}: {error}"
            );
        }

        // The refused writes changed nothing: the append alone is in the log.
        let events: i64 = space_query_scalar(space, "SELECT COUNT(*) FROM events")
            .fetch_one(&*pool)
            .await
            .unwrap();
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
        let grantees: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT CASE WHEN a.grantee = 0 \
                                   THEN 'PUBLIC' ELSE pg_get_userbyid(a.grantee) END \
             FROM pg_proc p, \
                  aclexplode(COALESCE(p.proacl, acldefault('f', p.proowner))) a \
             WHERE p.oid = 'neha_purge_space_events(uuid)'::regprocedure \
               AND a.privilege_type = 'EXECUTE'",
        )
        .fetch_all(&*pool)
        .await
        .unwrap();
        assert!(
            !grantees.iter().any(|grantee| grantee == "PUBLIC"),
            "PUBLIC must not execute the event-delete guard: {grantees:?}"
        );
        assert!(
            grantees.iter().any(|grantee| grantee == "neha_runtime"),
            "the runtime role must execute the guard: {grantees:?}"
        );
        let runtime_can: bool = sqlx::query_scalar(
            "SELECT has_function_privilege(\
                'neha_runtime', 'neha_purge_space_events(uuid)', 'EXECUTE')",
        )
        .fetch_one(&*pool)
        .await
        .unwrap();
        assert!(runtime_can);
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
            let can: bool = sqlx::query_scalar(
                "SELECT has_function_privilege($1, p.oid, 'EXECUTE') \
                 FROM pg_proc p \
                 WHERE p.oid = to_regprocedure( \
                     quote_ident(current_schema()) \
                     || '.neha_purge_space_events(uuid)')",
            )
            .bind(role)
            .fetch_one(&*pool)
            .await
            .unwrap();
            assert!(!can, "{role} must not execute the event-delete guard");
        }
        admin.close().await;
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
    }

    #[tokio::test]
    async fn event_delete_guard_requires_a_draining_or_migration_scope() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL event guard test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
        let space = Id::new();
        let record = PostgresStore::open((*pool).clone(), space).await.unwrap();
        record
            .append(AppendRequest::new(Id::new(), "guard:seed", vec![event()]))
            .await
            .unwrap();

        let refused = space_raw_query(space, "SELECT neha_purge_space_events($1)")
            .bind(*space.as_uuid())
            .execute(&*pool)
            .await;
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
        let events: i64 = space_query_scalar(space, "SELECT COUNT(*) FROM events")
            .fetch_one(&*pool)
            .await
            .unwrap();
        assert_eq!(events, 0);
        record.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_second_writer_is_refused_until_the_lease_expires() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL lease test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let first = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let before = fencing_token_for_test(&pool, space).await.unwrap();
        assert!(matches!(
            PostgresStore::open((*pool).clone(), space).await,
            Err(StoreError::AlreadyOwned)
        ));

        stop_heartbeat_for_test(&first.lease);
        expire_lease_for_test(&pool, space).await.unwrap();
        let second = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let after = fencing_token_for_test(&pool, space).await.unwrap();
        assert_eq!(after, before.map(|token| token + 1));
        assert!(matches!(
            first
                .append(AppendRequest::new(Id::new(), "stale", vec![event()]))
                .await,
            Err(StoreError::AlreadyOwned)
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
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        space_query(
            space,
            "INSERT INTO space_leases (owner_id, fencing_token, heartbeat_at) \
             VALUES (?, 1, now())",
        )
        .bind(uuid::Uuid::new_v4())
        .execute(&*pool)
        .await
        .unwrap();
        assert!(matches!(
            PostgresStore::open((*pool).clone(), space).await,
            Err(StoreError::AlreadyOwned)
        ));
        space_query(
            space,
            "UPDATE space_leases SET heartbeat_at = now() - interval '16 seconds'",
        )
        .execute(&*pool)
        .await
        .unwrap();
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
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let record = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let user = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let work = Id::new();
        let mut state = State::default();
        state.users.insert(
            user,
            crate::state::UserView {
                id: user,
                display_name: "Ada".to_owned(),
                role: neha::role::Role::Member,
                authenticator: false,
            },
        );
        state.bots.insert(
            bot,
            crate::state::BotView {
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
            crate::state::ChatView {
                id: chat,
                owner: user,
                bot,
                status: crate::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
            },
        );
        let store = crate::store::ProjectedStore::from_state(
            Arc::new(crate::store::Store::from_backend(Arc::new(record), None)),
            state,
            Seq::ZERO,
        )
        .unwrap();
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
        let (pool, _schema) = test_pool(&url).await.unwrap();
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
        let (pool, _schema) = test_pool(&url).await.unwrap();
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
        let (pool, _schema) = test_pool(&url).await.unwrap();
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
        let count: i64 = tokio::time::timeout(
            Duration::from_secs(5),
            space_query_scalar(space, "SELECT COUNT(*) FROM events").fetch_one(&*pool),
        )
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
        let (pool, _schema) = test_pool(&url).await.unwrap();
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
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        store.close().await.unwrap();
        space_query(
            space,
            "UPDATE meta SET value = ? WHERE key = 'min_reader_version'",
        )
        .bind((SCHEMA_VERSION + 1).to_string())
        .execute(&*pool)
        .await
        .unwrap();
        assert!(matches!(
            PostgresStore::open((*pool).clone(), space).await,
            Err(StoreError::Schema(crate::schema::SchemaError::ReaderTooNew {
                found,
                supported,
            })) if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION
        ));
        let failed_activation = crate::postgres::cluster::lease_for_test(&pool, space)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            failed_activation.0, None,
            "a failed activation releases its lease"
        );
        space_query(
            space,
            "UPDATE meta SET value = ? WHERE key = 'min_reader_version'",
        )
        .bind(SCHEMA_VERSION.to_string())
        .execute(&*pool)
        .await
        .unwrap();
        let reopened = PostgresStore::open((*pool).clone(), space).await.unwrap();
        reopened.close().await.unwrap();
    }

    #[tokio::test]
    async fn concurrent_first_owner_creates_have_one_winner() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL owner race test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let identity = crate::identity::Identity::open_postgres_fenced(
            (*pool).clone(),
            space,
            store.space_lease(),
        )
        .await
        .unwrap();
        let (first, second) = tokio::join!(
            identity.create_delegated_account(
                "neha-host",
                "test:first",
                "First",
                neha::role::Role::Owner
            ),
            identity.create_delegated_account(
                "neha-host",
                "test:second",
                "Second",
                neha::role::Role::Owner
            )
        );
        assert_eq!(first.is_ok() as u8 + second.is_ok() as u8, 1);
        assert!(
            matches!(
                first,
                Err(crate::identity::IdentityError::AlreadyInitialized)
            ) || matches!(
                second,
                Err(crate::identity::IdentityError::AlreadyInitialized)
            ),
            "the losing Owner creation must report AlreadyInitialized"
        );
    }

    #[tokio::test]
    async fn concurrent_pairing_starts_obey_the_source_cap() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL pairing race test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let identity = crate::identity::Identity::open_postgres_fenced(
            (*pool).clone(),
            space,
            store.space_lease(),
        )
        .await
        .unwrap();
        let start = |index: usize| {
            let identity = &identity;
            async move {
                identity
                    .begin_pairing_from(
                        "same-source",
                        "machine",
                        "/workspace",
                        &format!("token-{index}"),
                        &format!("poll-{index}"),
                    )
                    .await
            }
        };
        let (first, second, third) = tokio::join!(start(1), start(2), start(3));
        assert_eq!(
            first.is_ok() as u8 + second.is_ok() as u8 + third.is_ok() as u8,
            2
        );
        assert!(
            [first, second, third].into_iter().any(|result| matches!(
                result,
                Err(crate::identity::IdentityError::TooManyPending)
            ))
        );
    }

    #[tokio::test]
    #[ignore = "manual PostgreSQL cold-start benchmark"]
    async fn one_hundred_thousand_events_cold_start_benchmark() {
        use std::sync::Arc;

        use crate::kek::{EnvKek, open_master_key};
        use crate::secrets::Secrets;
        use crate::store::Store;

        let url = std::env::var("NEHA_TEST_DATABASE_URL").unwrap();
        let (pool, schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        if let Ok(output) = std::env::var("NEHA_BENCHMARK_OUTPUT") {
            std::fs::write(output, format!("{schema}\n{space}\n")).unwrap();
        }
        let record: Arc<dyn RecordBackend> =
            Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let store = Arc::new(Store::from_backend(record, None));
        let home_directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(home_directory.path()).unwrap();
        let scope = store.space_scope().to_owned();
        let kek = Arc::new(EnvKek::from_bytes([0x42_u8; 32]));
        let secrets =
            Secrets::load_with_kek(&home, store.clone(), scope.clone(), Some(kek.clone()))
                .await
                .unwrap();
        let sealed_master_key = store.master_key().await.unwrap().unwrap();
        let identity = crate::identity::Identity::open_postgres_fenced(
            (*pool).clone(),
            space,
            store.space_lease().expect("the Store holds its lease"),
        )
        .await
        .unwrap();
        let account = identity
            .create_delegated_account(
                "neha-host",
                "test:benchmark",
                "Benchmark",
                neha::role::Role::Owner,
            )
            .await
            .unwrap();
        let user = account.id;
        store
            .append(AppendRequest::new(
                Id::new(),
                "benchmark:owner",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user),
                    json!({"display_name": "Benchmark", "is_admin": true}),
                )],
            ))
            .await
            .unwrap();
        for _ in 0..99 {
            let events = (0..1_000).map(|_| event()).collect::<Vec<_>>();
            store
                .append(AppendRequest::new(Id::new(), "benchmark:events", events))
                .await
                .unwrap();
        }
        let events = (0..999).map(|_| event()).collect::<Vec<_>>();
        store
            .append(AppendRequest::new(Id::new(), "benchmark:events", events))
            .await
            .unwrap();
        drop(secrets);
        Arc::try_unwrap(store)
            .unwrap_or_else(|_| panic!("the benchmark still holds its Store"))
            .close()
            .await
            .unwrap();

        // Build and certify the projections once so subsequent opens measure
        // the steady-state entities-only cold-start path.
        let certify_record: Arc<dyn RecordBackend> =
            Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let certify_store = Arc::new(Store::from_backend(certify_record, None));
        let certify_started = std::time::Instant::now();
        let certified = crate::store::ProjectedStore::open(Arc::clone(&certify_store))
            .await
            .unwrap();
        let rebuild_elapsed = certify_started.elapsed();
        certified.prepare_passivation().await.unwrap();
        drop(certified);
        drop(certify_store);

        let expected_master_key =
            open_master_key(&[0x42_u8; 32], &scope, &sealed_master_key).unwrap();
        let mut unseal_samples = Vec::new();
        for _ in 0..5 {
            let started = std::time::Instant::now();
            let opened = open_master_key(&[0x42_u8; 32], &scope, &sealed_master_key).unwrap();
            unseal_samples.push(started.elapsed());
            assert_eq!(opened, expected_master_key);
        }

        let mut samples = Vec::new();
        let mut secrets_samples = Vec::new();
        let mut passivation_samples = Vec::new();
        let mut hot_message_counts = Vec::new();
        let read_rss_kib = || -> u64 {
            std::fs::read_to_string("/proc/self/status")
                .ok()
                .and_then(|status| {
                    status
                        .lines()
                        .find_map(|line| line.strip_prefix("VmRSS:"))
                        .and_then(|val| val.split_whitespace().next())
                        .and_then(|val| val.parse().ok())
                })
                .unwrap_or(0)
        };
        let mut rss_after_open_kib = Vec::new();
        for _ in 0..5 {
            let started = std::time::Instant::now();
            let record: Arc<dyn RecordBackend> =
                Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
            let reopened = Arc::new(Store::from_backend(record, None));
            let secrets_started = std::time::Instant::now();
            let secrets =
                Secrets::load_with_kek(&home, reopened.clone(), scope.clone(), Some(kek.clone()))
                    .await
                    .unwrap();
            secrets_samples.push(secrets_started.elapsed());
            let projected = crate::store::ProjectedStore::open(Arc::clone(&reopened))
                .await
                .unwrap();
            samples.push(started.elapsed());
            hot_message_counts.push(projected.shared_state().read().unwrap().messages.len());
            rss_after_open_kib.push(read_rss_kib());
            let passivate_started = std::time::Instant::now();
            projected.prepare_passivation().await.unwrap();
            passivation_samples.push(passivate_started.elapsed());
            drop(projected);
            drop(secrets);
            drop(reopened);
        }

        let record: Arc<dyn RecordBackend> =
            Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let replay_store = Arc::new(Store::from_backend(record, None));
        let _replay_secrets =
            Secrets::load_with_kek(&home, replay_store.clone(), scope.clone(), Some(kek))
                .await
                .unwrap();
        let replay_started = std::time::Instant::now();
        let mut replayed = State::default();
        let mut cursor = Seq::ZERO;
        loop {
            let page = replay_store.events_from(cursor, PAGE_SIZE).await.unwrap();
            for event in &page.events {
                replayed.apply(event).unwrap();
            }
            if page.next <= cursor {
                break;
            }
            cursor = page.next;
        }
        drop(_replay_secrets);
        Arc::try_unwrap(replay_store)
            .unwrap_or_else(|_| panic!("the benchmark still holds its replay Store"))
            .close()
            .await
            .unwrap();
        eprintln!("PostgreSQL 100k-event first-open projection rebuild: {rebuild_elapsed:?}");
        eprintln!(
            "PostgreSQL 100k-event full replay after KEK load: {:?}",
            replay_started.elapsed()
        );
        unseal_samples.sort();
        secrets_samples.sort();
        samples.sort();
        passivation_samples.sort();
        rss_after_open_kib.sort();
        eprintln!(
            "PostgreSQL 100k-event KEK unseal samples: {unseal_samples:?}; median: {:?}",
            unseal_samples[2]
        );
        eprintln!(
            "PostgreSQL 100k-event Secrets load samples: {secrets_samples:?}; median: {:?}",
            secrets_samples[2]
        );
        eprintln!(
            "PostgreSQL 100k-event entities-only cold-start samples: {samples:?}; median: {:?}",
            samples[2]
        );
        eprintln!(
            "PostgreSQL 100k-event O(1) passivation samples: {passivation_samples:?}; median: {:?}",
            passivation_samples[2]
        );
        eprintln!(
            "PostgreSQL 100k-event hot message counts: {hot_message_counts:?}; VmRSS median: {:.1} MiB",
            rss_after_open_kib[2] as f64 / 1024.0
        );
    }

    async fn insert_push_bot_row(
        admin: &sqlx::PgPool,
        space: Id,
        bot: Id,
        version: i64,
        data: String,
    ) {
        space_raw_query(
            space,
            "INSERT INTO space_entities \
             (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
             VALUES ($1, 'bot', $2, $3, $4, 0)",
        )
        .bind(*space.as_uuid())
        .bind(bot.to_string())
        .bind(i32::try_from(version).unwrap())
        .bind(data)
        .execute(admin)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn postgres_notification_and_metrics_reads_are_space_scoped_and_indexes_idempotent() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL projection read test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        crate::postgres::initialize(&admin).await.unwrap();
        crate::postgres::initialize(&admin).await.unwrap();
        let indexes: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'proj_runs_seq_desc'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert_eq!(indexes, 1);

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
            space_raw_query(
                space,
                "INSERT INTO space_entities \
                 (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
                 VALUES ($1, 'bot', $2, 1, $3, 0)",
            )
            .bind(*space.as_uuid())
            .bind(bot.to_string())
            .bind(
                json!({
                    "entity": "bot",
                    "id": bot,
                    "name": name,
                    "instructions": "not part of the push name read",
                })
                .to_string(),
            )
            .execute(&admin)
            .await
            .unwrap();
            space_raw_query(
                space,
                "INSERT INTO proj_messages (\
                     space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                     runs_json, mentions_json, all_bots, compacted\
                 ) VALUES ($1, $2, $3, $4, 'hello', 'hello', 0, 1, '[]', '[]', 0, 0)",
            )
            .bind(*space.as_uuid())
            .bind(message.to_string())
            .bind(chat.to_string())
            .bind(json!({"kind": "user", "id": user}).to_string())
            .execute(&admin)
            .await
            .unwrap();
            space_raw_query(
                space,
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
            .execute(&admin)
            .await
            .unwrap();
        }
        space_raw_query(
            first,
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
        .execute(&admin)
        .await
        .unwrap();
        space_raw_query(
            first,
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
        .execute(&admin)
        .await
        .unwrap();

        let request = || {
            ReadRequest::PushNotifications(super::super::read::PushNotificationRequest {
                runs: vec![run, old_run],
                messages: Vec::new(),
                bots: Vec::new(),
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

        for (version, case) in [
            (1_i64, "corrupt"),
            (1_i64, "missing_name"),
            (2_i64, "future"),
            (1_i64, "mismatched_identity"),
        ] {
            let bad_bot = Id::new();
            let data = match case {
                "corrupt" => "{not json".to_owned(),
                "missing_name" => json!({"entity": "bot", "id": bad_bot}).to_string(),
                "future" => json!({"entity": "bot", "id": bad_bot, "name": "Future"}).to_string(),
                "mismatched_identity" => {
                    json!({"entity": "bot", "id": Id::new(), "name": "Wrong"}).to_string()
                }
                other => panic!("unknown Bot row case {other}"),
            };
            insert_push_bot_row(&admin, first, bad_bot, version, data).await;
            let response = first_reader
                .projection_read(ReadRequest::PushNotifications(
                    super::super::read::PushNotificationRequest {
                        bots: vec![bad_bot],
                        ..Default::default()
                    },
                ))
                .await;
            assert!(response.is_err());
        }
    }
}

#[cfg(test)]
mod preload_tests {
    use neha::id::Id;
    use neha::seq::Seq;
    use serde_json::json;
    use sqlx::PgPool;

    use super::{PostgresReader, ReadBackend};
    use crate::postgres::{space_raw_query, test_pool};
    use crate::projection::RunScope;
    use crate::state::ReadSet;
    use crate::store::preload::{PRELOAD_CHUNK, PreloadError, PreloadRequest};
    use std::collections::BTreeSet;

    async fn insert_markers(
        pool: &PgPool,
        space: Id,
        cursor: Option<&str>,
        manifest: Option<&str>,
    ) {
        for (key, value) in [
            ("projection_seq", cursor),
            ("hot_state_manifest_version", manifest),
        ] {
            if let Some(value) = value {
                space_raw_query(
                    space,
                    "INSERT INTO meta (space_id, key, value) VALUES ($1, $2, $3) \
                     ON CONFLICT(space_id, key) DO UPDATE SET value = excluded.value",
                )
                .bind(*space.as_uuid())
                .bind(key)
                .bind(value)
                .execute(pool)
                .await
                .unwrap();
            }
        }
    }

    async fn insert_file(pool: &PgPool, space: Id, file: Id, chat: Id, at: i64) {
        space_raw_query(
            space,
            "INSERT INTO proj_file_scopes \
             (space_id, chat_id, file_id, name, name_folded, media_type, sha256, size, \
              author, acting_id, at, seq) \
             VALUES ($1, $2, $3, 'report.csv', 'report.csv', 'text/csv', $4, 1, $5, NULL, 0, $6)",
        )
        .bind(*space.as_uuid())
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

    #[allow(clippy::too_many_arguments)]
    async fn insert_run(
        pool: &PgPool,
        space: Id,
        run: Id,
        chat: Id,
        bot: Id,
        status: &str,
        seq: i64,
    ) {
        space_raw_query(
            space,
            "INSERT INTO proj_runs (\
                 space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
                 quiet, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
                 usage_cache_read, usage_cache_write, usage_output, usage_reasoning, \
                 steps_json, actions_json, plan_json, delivered\
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'user', 0, $8, $9, 0, 0, 0, 0, 0, 0, 0, \
                       '[]', '[]', '[]', 0)",
        )
        .bind(*space.as_uuid())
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
        let Some(url) = skip() else { return };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        insert_markers(
            &pool,
            space,
            Some("5"),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
        )
        .await;
        let (bot, other_bot) = (Id::new(), Id::new());
        let (chat_a, chat_b, other_chat) = (Id::new(), Id::new(), Id::new());
        let (bot_run, foreign_run, chat_run, unrelated) =
            (Id::new(), Id::new(), Id::new(), Id::new());
        insert_run(&pool, space, bot_run, other_chat, bot, "running", 1).await;
        insert_run(&pool, space, foreign_run, chat_a, other_bot, "running", 2).await;
        insert_run(&pool, space, chat_run, chat_b, bot, "waiting", 3).await;
        insert_run(&pool, space, unrelated, other_chat, other_bot, "running", 4).await;

        let reader = PostgresReader {
            pool: (*pool).clone(),
            space_id: space,
        };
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
        assert_eq!(
            batch.active_run_ids.get(&scope),
            Some(&BTreeSet::from([bot_run, chat_run]))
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
        let Some(url) = skip() else { return };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        insert_markers(
            &pool,
            space,
            Some("9"),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
        )
        .await;
        let (bot, decoy_chat) = (Id::new(), Id::new());
        let chats = (0..PRELOAD_CHUNK * 2 + 1)
            .map(|_| Id::new())
            .collect::<Vec<_>>();
        let target_chat = *chats.last().expect("Chat chunks");
        let target = Id::new();
        insert_run(&pool, space, target, target_chat, bot, "running", 1).await;
        let decoy = Id::new();
        insert_run(&pool, space, decoy, decoy_chat, bot, "running", 2).await;

        let reader = PostgresReader {
            pool: (*pool).clone(),
            space_id: space,
        };
        let scope = RunScope::Chats(chats);
        let batch = reader
            .preload(run_request(9, vec![scope.clone()]))
            .await
            .unwrap();
        assert_eq!(batch.run_ids.get(&scope), Some(&BTreeSet::from([target])));
        assert!(!batch.active_run_ids.contains_key(&scope));
    }

    fn skip() -> Option<String> {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL preload test: NEHA_TEST_DATABASE_URL is not set");
            return None;
        };
        Some(url)
    }

    #[tokio::test]
    async fn preload_reads_projected_files_in_one_read_only_snapshot() {
        let Some(url) = skip() else { return };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        insert_markers(
            &pool,
            space,
            Some("5"),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
        )
        .await;
        let (chat_a, empty_scope) = (Id::new(), Id::new());
        let (by_id, shared) = (Id::new(), Id::new());
        let shared_chat = Id::new();
        insert_file(&pool, space, by_id, chat_a, 1).await;
        insert_file(&pool, space, shared, shared_chat, 2).await;

        let reader = PostgresReader {
            pool: (*pool).clone(),
            space_id: space,
        };
        let batch = reader
            .preload(request(
                5,
                [by_id, shared],
                [chat_a, empty_scope],
                &[(by_id, chat_a), (shared, shared_chat)],
            ))
            .await
            .unwrap();
        assert_eq!(batch.watermark, Seq::from_i64(5).unwrap());
        assert_eq!(batch.files.len(), 2);
        assert_eq!(batch.files.get_keyed(&(by_id, chat_a)).unwrap().id, by_id);
        assert_eq!(
            batch.complete_file_scopes,
            [chat_a, empty_scope].into_iter().collect()
        );
        assert!(batch.read_set.allows_file(by_id, chat_a));

        space_raw_query(
            space,
            "UPDATE meta SET value = '7' WHERE space_id = $1 AND key = 'projection_seq'",
        )
        .bind(*space.as_uuid())
        .execute(&*pool)
        .await
        .unwrap();
        let stale = reader
            .preload(request(5, [by_id], [chat_a], &[(by_id, chat_a)]))
            .await
            .unwrap();
        assert_eq!(stale.watermark, Seq::from_i64(7).unwrap());
        assert!(stale.files.is_empty());
        assert!(stale.complete_file_scopes.is_empty());
    }

    #[tokio::test]
    async fn preload_reads_both_conversations_of_one_file_id() {
        let Some(url) = skip() else { return };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        insert_markers(
            &pool,
            space,
            Some("5"),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
        )
        .await;
        let (chat_a, chat_b) = (Id::new(), Id::new());
        let file = Id::new();
        insert_file(&pool, space, file, chat_a, 1).await;
        insert_file(&pool, space, file, chat_b, 2).await;

        let reader = PostgresReader {
            pool: (*pool).clone(),
            space_id: space,
        };
        let batch = reader
            .preload(request(5, [file], [], &[(file, chat_a), (file, chat_b)]))
            .await
            .unwrap();
        assert_eq!(batch.files.len(), 2);
        assert_eq!(batch.files.get_keyed(&(file, chat_a)).unwrap().chat, chat_a);
        assert_eq!(batch.files.get_keyed(&(file, chat_b)).unwrap().chat, chat_b);
    }

    #[tokio::test]
    async fn preload_refuses_a_manifest_that_predates_file_scopes() {
        let Some(url) = skip() else { return };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        insert_markers(&pool, space, Some("5"), Some("2")).await;
        let reader = PostgresReader {
            pool: (*pool).clone(),
            space_id: space,
        };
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
        let Some(url) = skip() else { return };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        insert_markers(
            &pool,
            space,
            Some("9"),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
        )
        .await;
        let chat = Id::new();
        let count = PRELOAD_CHUNK * 2 + 1;
        let mut ids = Vec::with_capacity(count);
        for index in 0..count {
            let id = Id::new();
            insert_file(&pool, space, id, chat, index as i64 + 1).await;
            ids.push(id);
        }
        let pairs = ids.iter().map(|id| (*id, chat)).collect::<Vec<_>>();
        let reader = PostgresReader {
            pool: (*pool).clone(),
            space_id: space,
        };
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
        let Some(url) = skip() else { return };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        insert_markers(
            &pool,
            space,
            Some("5"),
            Some(crate::projection::HOT_STATE_MANIFEST_VERSION),
        )
        .await;
        let (chat_a, unrelated_chat) = (Id::new(), Id::new());
        let file = Id::new();
        insert_file(&pool, space, file, chat_a, 1).await;
        insert_file(&pool, space, file, unrelated_chat, 2).await;

        let reader = PostgresReader {
            pool: (*pool).clone(),
            space_id: space,
        };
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
    use serde_json::json;

    use sqlx::{Acquire as _, PgPool, Row as _};

    use neha::seq::Seq;

    use super::read_projection_snapshot;
    use crate::postgres::{space_raw_query, test_pool};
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
        space_raw_query(
            space,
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
        .execute(pool)
        .await
        .unwrap();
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
        space_raw_query(
            space,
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
        .execute(pool)
        .await
        .unwrap();
    }

    async fn insert_question(
        pool: &PgPool,
        space: Id,
        question: Id,
        chat: Id,
        pending: bool,
        seq: i64,
    ) {
        space_raw_query(
            space,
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
        .execute(pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn runtime_projection_reads_are_space_scoped() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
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
        let mut connection = pool.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        // Tiny fixtures do not yield natural index plans; the forced plan
        // proves the pending-Question index is available and used.
        sqlx::query("SET LOCAL enable_seqscan = off")
            .execute(&mut *transaction)
            .await
            .unwrap();
        let plan: Vec<String> = space_raw_query(
            space,
            "EXPLAIN (FORMAT TEXT) SELECT question_id FROM proj_questions \
             WHERE space_id = $1 AND chat_id = $2 AND decision_json IS NULL \
               AND expired = 0 AND closed = 0",
        )
        .bind(*space.as_uuid())
        .bind(chat.to_string())
        .fetch_all(&mut *transaction)
        .await
        .unwrap()
        .iter()
        .map(|row| row.get::<String, _>("QUERY PLAN"))
        .collect();
        assert!(
            plan.join("\n").contains("proj_questions_pending"),
            "{plan:?}"
        );
        transaction.rollback().await.unwrap();
        drop(connection);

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
        space_raw_query(
            space,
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
        .execute(pool)
        .await
        .unwrap();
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
        space_raw_query(
            space,
            "INSERT INTO proj_message_cursors \
             (space_id, chat_id, message_id, seq, at, thread_id, bot_id, author, text) \
             VALUES ($1, $2, $3, $4, 0, $5, $6, '{}', '')",
        )
        .bind(*space.as_uuid())
        .bind(chat.to_string())
        .bind(message.to_string())
        .bind(seq)
        .bind(thread.map(|thread| thread.to_string()))
        .bind(bot.map(|bot| bot.to_string()))
        .execute(pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn the_queue_reads_are_space_scoped() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let (space, other_space) = (Id::new(), Id::new());
        let (chat, bot, acting, thread, other_thread) =
            (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        let (queued, earlier, running, delivery_after, delivery_before) =
            (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        // Repeated Message ID: User cursor at seq 10, Bot rewrite of the SAME
        // ID at seq 20 must not hide the human cursor at 10.
        let repeated_user_msg = Id::new();
        insert_scope_cursor(
            &pool,
            space,
            chat,
            repeated_user_msg,
            10,
            Some(thread),
            None,
        )
        .await;
        insert_scope_cursor(
            &pool,
            space,
            chat,
            repeated_user_msg,
            20,
            Some(thread),
            Some(bot),
        )
        .await;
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
            space_raw_query(
                space,
                "UPDATE proj_runs SET subagent = $2 WHERE space_id = $1 AND run_id = $3",
            )
            .bind(*space.as_uuid())
            .bind(subagent.to_string())
            .bind(run.to_string())
            .execute(&*pool)
            .await
            .unwrap();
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
                include_budget: true,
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
        let other_thread_ctx = read_projection_snapshot(
            &pool,
            space,
            ReadRequest::DeliveryContext(DeliveryContextQuery {
                bot,
                chat,
                acting,
                thread: Some(other_thread),
                include_budget: true,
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
                include_budget: true,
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

        let mut connection = pool.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        sqlx::query("SET LOCAL enable_seqscan = off")
            .execute(&mut *transaction)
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
                "EXPLAIN (FORMAT TEXT) SELECT COALESCE(MAX(seq), 0) FROM proj_message_cursors \
                 WHERE space_id = $1 AND chat_id = $2 AND thread_id = $3 AND bot_id IS NULL",
                "proj_message_cursors_chat_thread_seq",
            ),
        ] {
            let mut query = space_raw_query(space, sql)
                .bind(*space.as_uuid())
                .bind(bot.to_string());
            if sql.contains("$3") {
                query = query.bind(thread.to_string());
            }
            let plan: Vec<String> = query
                .fetch_all(&mut *transaction)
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
        transaction.rollback().await.unwrap();
        drop(connection);

        pool.close().await;
    }

    #[tokio::test]
    async fn the_standing_steer_and_compaction_reads_are_space_scoped() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let (space, other_space) = (Id::new(), Id::new());
        let (chat, bot, acting, work) = (Id::new(), Id::new(), Id::new(), Id::new());
        let t1 = neha::time::Timestamp::from_microseconds(1_000_000).unwrap();
        let t2 = neha::time::Timestamp::from_microseconds(2_000_000).unwrap();

        // Steer Message + chat-scoped File in `space` vs foreign `other_space`.
        let (steer_msg, shared_file) = (Id::new(), Id::new());
        let author = serde_json::to_string(&neha::record::Author::User(acting)).unwrap();
        for (target_space, file_name) in [(space, "ours.txt"), (other_space, "theirs.txt")] {
            space_raw_query(
                target_space,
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
            .execute(&*pool)
            .await
            .unwrap();
            space_raw_query(
                target_space,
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
            .execute(&*pool)
            .await
            .unwrap();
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
            space_raw_query(
                target_space,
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
            .execute(&*pool)
            .await
            .unwrap();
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
        for (id, seq) in [(compacted_msg, 1i64), (boundary_msg, 2), (live_msg, 3)] {
            space_raw_query(
                space,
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
            .execute(&*pool)
            .await
            .unwrap();
        }
        space_raw_query(
            space,
            "INSERT INTO proj_compactions \
             (space_id, chat_id, thread_id, thread_key, bot_id, up_to_seq, summary, seq) \
             VALUES ($1, $2, NULL, '', $3, 2, 'sum', 2)",
        )
        .bind(*space.as_uuid())
        .bind(chat.to_string())
        .bind(bot.to_string())
        .execute(&*pool)
        .await
        .unwrap();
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
        let mut connection = pool.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();
        sqlx::query("SET LOCAL enable_seqscan = off")
            .execute(&mut *transaction)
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
            let plan: Vec<String> = space_raw_query(space, sql)
                .bind(*space.as_uuid())
                .bind(work.to_string())
                .fetch_all(&mut *transaction)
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
        transaction.rollback().await.unwrap();
        drop(connection);
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_non_wakeup_commits_skip_redundant_next_wakeup_writes() {
        use std::sync::Arc;

        use neha::record::{Author, EventDraft, EventKind};
        use neha::time::Timestamp;

        use super::PostgresStore;
        use crate::store::{AppendRequest, ProjectedStore, Store};

        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL wakeup skip test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let pg = Arc::new(PostgresStore::open((*pool).clone(), space).await.unwrap());
        let store = Arc::new(Store::from_backend(
            Arc::clone(&pg) as Arc<dyn crate::store::RecordBackend>,
            None,
        ));
        let projected = ProjectedStore::open(Arc::clone(&store)).await.unwrap();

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
        drop(store);
        pool.close().await;
    }
}

impl PostgresStore {
    /// Stores one connection and its sealed token in one transaction.
    pub(crate) async fn save_channel_connection_with_secret(
        &self,
        row: StoredChannelConnection,
        secret_name: String,
        sealed: Vec<u8>,
    ) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        space_query(
            self.space_id,
            "INSERT INTO space_secrets (name, ciphertext, updated_at) VALUES (?, ?, ?) \
             ON CONFLICT(space_id, name) DO UPDATE SET ciphertext = excluded.ciphertext, \
             updated_at = excluded.updated_at",
        )
        .bind(secret_name)
        .bind(sealed)
        .bind(neha::time::Timestamp::now().as_microseconds())
        .execute(&mut *transaction)
        .await?;
        space_query(
            self.space_id,
            "INSERT INTO channel_connections (id, user_id, channel_kind, target_bot_id, \
             external_bot_id, external_user_id, base_url, sync_cursor, last_context_token, \
             last_inbound_at, sync_mode, status, token_generation, paused_until, last_error, \
             poller_pod_id, poller_lease_until, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(space_id, id) DO UPDATE SET user_id = excluded.user_id, \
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

    /// Removes one connection, its origins, markers, and sealed token together.
    pub(crate) async fn delete_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        for statement in [
            "DELETE FROM channel_run_origins WHERE connection_id = ?",
            "DELETE FROM channel_inbound_messages WHERE connection_id = ?",
            "DELETE FROM channel_approval_tags WHERE connection_id = ?",
            "DELETE FROM channel_connections WHERE id = ?",
        ] {
            space_query(self.space_id, statement)
                .bind(id.to_string())
                .execute(&mut *transaction)
                .await?;
        }
        space_query(self.space_id, "DELETE FROM space_secrets WHERE name = ?")
            .bind(secret_name)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Disables one connection and removes its token and associated rows together.
    pub(crate) async fn disable_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> Result<bool, StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        space_query(self.space_id, "DELETE FROM space_secrets WHERE name = ?")
            .bind(secret_name)
            .execute(&mut *transaction)
            .await?;
        let result = space_query(
            self.space_id,
            "UPDATE channel_connections SET status = 'disabled', last_error = NULL, \
             paused_until = NULL, \
             updated_at = (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT WHERE id = ?",
        )
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
        for statement in [
            "DELETE FROM channel_run_origins WHERE connection_id = ?",
            "DELETE FROM channel_inbound_messages WHERE connection_id = ?",
            "DELETE FROM channel_approval_tags WHERE connection_id = ?",
        ] {
            space_query(self.space_id, statement)
                .bind(id.to_string())
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(result.rows_affected() > 0)
    }
}

impl PostgresStore {
    /// Returns the persisted short tag of one Approval.
    pub(crate) async fn channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
    ) -> Result<Option<String>, StoreError> {
        space_query_scalar(
            self.space_id,
            "SELECT tag FROM channel_approval_tags \
             WHERE connection_id = ? AND approval_id = ?",
        )
        .bind(connection.to_string())
        .bind(approval.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(StoreError::from)
    }

    /// Persists one Approval's final short tag; an existing row wins.
    pub(crate) async fn record_channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
        tag: String,
        created_at: i64,
    ) -> Result<(), StoreError> {
        space_query(
            self.space_id,
            "INSERT INTO channel_approval_tags \
             (connection_id, approval_id, tag, created_at) VALUES (?, ?, ?, ?) \
             ON CONFLICT DO NOTHING",
        )
        .bind(connection.to_string())
        .bind(approval.to_string())
        .bind(tag)
        .bind(created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Resolves one persisted short tag to its Approval.
    pub(crate) async fn channel_approval_for_tag(
        &self,
        connection: Id,
        tag: String,
    ) -> Result<Option<Id>, StoreError> {
        let approval: Option<String> = space_query_scalar(
            self.space_id,
            "SELECT approval_id FROM channel_approval_tags \
             WHERE connection_id = ? AND tag = ?",
        )
        .bind(connection.to_string())
        .bind(tag)
        .fetch_optional(&self.pool)
        .await?;
        parse_id(approval)
    }
}
