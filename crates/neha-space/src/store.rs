//! The Space's record handle over the Record domain's backend contracts.
//!
//! The backend traits and their request/result types live in `neha-record`.
//! The SQLite and PostgreSQL implementations and the storage-migration seam
//! live in `neha-record-sql`; this facade composes them with Space-owned home
//! paths, test hooks, and app-level behavior.

#![allow(hidden_glob_reexports)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::{OnceLock, Weak};

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::seq::Seq;

pub use neha_record::store::*;
pub use neha_record_sql::store::SqlError;

/// Borrows the Space's raw `Store` facade from a live projection.
///
/// The production Space and its test fixtures always open a `ProjectedStore`
/// over a `Store`; tests that seed historical record rows append through this
/// raw handle, not through the projection.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn raw_store(projected: &ProjectedStore) -> &Store {
    projected
        .backend()
        .as_any()
        .downcast_ref::<Store>()
        .expect("a Space projection wraps a Store")
}
#[cfg(feature = "postgres")]
pub use neha_record_sql::store::postgres;
pub use neha_record_sql::store::{
    append, archive, auxiliary, background, billing, channel, projection_metadata, read, reads,
    rows, sql_error, sqlite,
};

use neha_record::store::archive::WorkspaceArchiveRow;
use neha_record::store::background::BackgroundProcessRow;
use neha_record::store::rows::{
    ComputeUsageRecordRow, RunCostTotals, StoredMemberQuota, StoredQuotaPolicy, UsageRecordRow,
};

use std::collections::HashMap;

use crate::config::WorkspaceArchivePolicy;
use crate::ownership::OwnershipGuard;
use crate::projection::ProjectionMetadata;
use crate::state::State;

use crate::home::Home;
#[cfg(feature = "postgres")]
use crate::postgres::lease::SpaceLease;

pub(crate) mod preload;
pub(crate) mod projected;
#[cfg(test)]
mod sqlite_history_test;

/// A Space's record.
#[derive(Clone)]
pub struct Store {
    backend: Arc<dyn RecordBackend>,
    database_path: Option<PathBuf>,
    #[cfg(any(test, feature = "test-support"))]
    projected: Arc<OnceLock<Weak<ProjectedStore>>>,
}

/// PostgreSQL-only handles recovered from the `ProjectedStore`'s record.
#[cfg(feature = "postgres")]
pub(crate) trait ProjectedStorePostgresExt {
    /// Returns the Pod membership for heartbeat-driven self-fencing.
    fn cluster_node(&self) -> Option<Arc<crate::postgres::cluster::ClusterNode>>;
    /// Returns the exact PostgreSQL lease shared with the Identity backend.
    fn space_lease(&self) -> Option<SpaceLease>;
}

#[cfg(feature = "postgres")]
impl ProjectedStorePostgresExt for ProjectedStore {
    fn cluster_node(&self) -> Option<Arc<crate::postgres::cluster::ClusterNode>> {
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

/// Set by a test to make the next background-row write fail.
#[cfg(any(test, feature = "test-support"))]
static REFUSE_BACKGROUND_INSERT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Makes the next background-row insert fail once, for a test.
#[cfg(test)]
pub(crate) fn refuse_next_background_insert_for_test() {
    REFUSE_BACKGROUND_INSERT.store(true, std::sync::atomic::Ordering::SeqCst);
}

// The concrete `Store` keeps the backend-neutral compatibility API that the
// Space and its tests used before the domain split; trait dispatch covers the
// remaining callers.
#[allow(dead_code)]
impl Store {
    /// Opens the record in a home, creating or migrating it as needed.
    pub async fn open(home: &Home) -> Result<Self, StoreError> {
        Ok(Self::from_backend(
            Arc::new(sqlite::SqliteStore::open(&home.db_path()).await?),
            Some(home.db_path()),
        ))
    }

    /// Opens the record, using a known hosted Space identity on first open.
    pub async fn open_with_space(home: &Home, space_id: Option<&str>) -> Result<Self, StoreError> {
        Ok(Self::from_backend(
            Arc::new(sqlite::SqliteStore::open_with_space(&home.db_path(), space_id).await?),
            Some(home.db_path()),
        ))
    }

    /// Opens a Space in the process-wide PostgreSQL pool.
    #[cfg(feature = "postgres")]
    #[cfg(test)]
    pub(crate) async fn open_postgres(
        pool: sqlx::PgPool,
        space_id: Id,
    ) -> Result<Self, StoreError> {
        Ok(Self::from_backend(
            Arc::new(postgres::PostgresStore::open(pool, space_id).await?),
            None,
        ))
    }

    /// Opens a Space under an existing Pod membership row.
    #[cfg(feature = "postgres")]
    pub(crate) async fn open_postgres_with_node(
        pool: sqlx::PgPool,
        control_pool: sqlx::PgPool,
        space_id: Id,
        node: Option<Arc<crate::postgres::cluster::ClusterNode>>,
    ) -> Result<Self, StoreError> {
        Ok(Self::from_backend(
            Arc::new(
                postgres::PostgresStore::open_postgres_with_control(
                    pool,
                    control_pool,
                    space_id,
                    node,
                )
                .await?,
            ),
            None,
        ))
    }

    /// Wraps an already opened backend.
    pub(crate) fn from_backend(
        backend: Arc<dyn RecordBackend>,
        database_path: Option<PathBuf>,
    ) -> Self {
        Self {
            backend,
            database_path,
            #[cfg(any(test, feature = "test-support"))]
            projected: Arc::new(OnceLock::new()),
        }
    }

    /// Returns the database file the metrics gauge measures, when the backend
    /// keeps one on local disk.
    pub(crate) fn database_file(&self) -> Option<&Path> {
        self.database_path.as_deref()
    }

    /// Returns the durable byte gauge for the selected backend.
    pub(crate) async fn record_bytes(&self) -> Result<Option<u64>, StoreError> {
        self.backend.record_bytes().await
    }

    /// Returns a reader that can read the record without the writer.
    #[must_use]
    pub fn reader(&self) -> StoreReader {
        self.backend.reader()
    }

    /// Returns the backend handle behind this record.
    #[must_use]
    pub fn backend(&self) -> Arc<dyn RecordBackend> {
        Arc::clone(&self.backend)
    }

    /// Returns the stable scope bound into auxiliary-secret ciphertext.
    #[must_use]
    pub fn space_scope(&self) -> &str {
        self.backend.space_scope()
    }

    /// Returns the active single-writer proof for teardown and Worker epochs.
    pub(crate) fn ownership_guard(&self) -> Option<Arc<dyn OwnershipGuard>> {
        self.backend.ownership_guard()
    }

    /// Returns the Pod membership for heartbeat-driven self-fencing.
    #[cfg(feature = "postgres")]
    pub(crate) fn cluster_node(&self) -> Option<Arc<crate::postgres::cluster::ClusterNode>> {
        self.backend
            .as_any()
            .downcast_ref::<postgres::PostgresStore>()
            .map(postgres::PostgresStore::cluster_node)
    }

    /// Returns the exact PostgreSQL lease shared with this Space's Identity backend.
    #[cfg(feature = "postgres")]
    pub(crate) fn space_lease(&self) -> Option<SpaceLease> {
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
    pub(crate) fn attach_projected_for_test(&self, projected: &Arc<ProjectedStore>) {
        let _ = self.projected.set(Arc::downgrade(projected));
    }

    /// Returns the live projection for test-support callers that hold a Record.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn projected_for_test(&self) -> Option<Arc<ProjectedStore>> {
        self.projected.get().and_then(Weak::upgrade)
    }

    /// Appends through a backend transaction after validating a commit plan.
    pub(crate) async fn append_planned(
        &self,
        request: AppendRequest,
        planner: AppendPlanner,
    ) -> Result<PlannedAppend, StoreError> {
        self.backend.append_planned(request, planner).await
    }

    /// Reads up to `limit` events after a cursor.
    pub async fn events_from(&self, cursor: Seq, limit: usize) -> Result<EventPage, StoreError> {
        self.backend.events_from(cursor, limit).await
    }

    /// Returns the cursor of the last recorded event.
    pub async fn last_seq(&self) -> Result<Seq, StoreError> {
        self.backend.last_seq().await
    }

    /// Reads the trust markers and required entity DTOs in one snapshot.
    pub(crate) async fn projection_metadata(&self) -> Result<ProjectionMetadata, StoreError> {
        self.backend.projection_metadata().await
    }

    /// Rebuilds entities and all projection tables from seq0 under the
    /// backend's normal writer fence.
    pub(crate) async fn rebuild_projections(&self) -> Result<(State, Seq), StoreError> {
        self.backend.rebuild_projections().await
    }

    /// Replays the whole record into a projection.
    pub async fn replay(&self, projection: &mut impl Projection) -> Result<Seq, StoreError> {
        self.backend.replay(projection).await
    }

    /// Returns a recorded command, if the record holds it.
    pub async fn command(&self, command: Id) -> Result<Option<CommandRecord>, StoreError> {
        self.backend.command(command).await
    }

    /// Reads the current values of the named Vault entries.
    pub async fn vault_values_for(
        &self,
        entries: &[Id],
    ) -> Result<HashMap<Id, StoredVaultValue>, StoreError> {
        self.backend.vault_values_for(entries).await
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

    /// Returns the provider-native state recorded for one run step.
    pub async fn continuation(
        &self,
        run: Id,
        step: u32,
    ) -> Result<Option<neha_loop::Continuation>, StoreError> {
        self.backend.continuation(run, step).await
    }

    /// Returns one Run step's stored reasoning text.
    pub async fn reasoning(
        &self,
        run: Id,
        step: u32,
    ) -> Result<Option<StoredReasoning>, StoreError> {
        self.backend.reasoning(run, step).await
    }

    /// Returns reasoning display metadata for the requested steps without text.
    pub async fn reasoning_summaries(
        &self,
        run: Id,
        steps: &[u32],
    ) -> Result<HashMap<u32, ReasoningSummary>, StoreError> {
        self.backend.reasoning_summaries(run, steps).await
    }

    /// Returns the bounded stored reasoning text for several Steps in one
    /// batch, without one query per inline field.
    pub async fn reasoning_texts(
        &self,
        run: Id,
        steps: &[u32],
    ) -> Result<HashMap<u32, String>, StoreError> {
        self.backend.reasoning_texts(run, steps).await
    }

    /// Returns Model metadata and reasoning presence for the requested Runs.
    pub async fn run_metadata(
        &self,
        runs: &[Id],
    ) -> Result<HashMap<Id, StoredRunMetadata>, StoreError> {
        self.backend.run_metadata(runs).await
    }

    /// Reads only the identity, Thread anchor, and status used by Hot gates.
    pub(crate) async fn run_identity(
        &self,
        run: Id,
    ) -> Result<Option<read::RunIdentity>, StoreError> {
        self.reader().run_identity(run).await
    }

    /// Reads one Run of any status with its projected actions.
    pub(crate) async fn run_snapshot(
        &self,
        run: Id,
    ) -> Result<Option<read::RunSnapshot>, StoreError> {
        self.reader().run_snapshot(run).await
    }

    /// Reads one terminal Run page and its active markers.
    pub(crate) async fn run_page(
        &self,
        query: read::RunListQuery,
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.reader().run_page(query).await
    }

    /// Reads the child Runs one trace header lists.
    pub(crate) async fn run_children(
        &self,
        parent: Id,
        acting: Id,
        chat: Id,
        limit: usize,
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.reader()
            .run_children(parent, acting, chat, limit)
            .await
    }

    /// Reads the named Runs needed to fill Message summaries.
    pub(crate) async fn runs_by_ids(
        &self,
        runs: &[Id],
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.reader().runs_by_ids(runs).await
    }

    /// Reads Subagent history without scanning Hot Runs or Messages.
    pub(crate) async fn subagent_runs(
        &self,
        query: read::SubagentQuery,
    ) -> Result<read::SubagentBatch, StoreError> {
        self.reader().subagent_runs(query).await
    }

    /// Settles a command claimed before its effect ran.
    pub async fn settle_command(
        &self,
        command: Id,
        result: serde_json::Value,
    ) -> Result<(), StoreError> {
        self.backend.settle_command(command, result).await
    }

    /// Stores one sealed auxiliary secret, replacing its previous value.
    pub(crate) async fn put_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> Result<(), StoreError> {
        self.backend.put_secret(name, ciphertext).await
    }

    /// Replaces one sealed auxiliary secret only while it still holds
    /// `expected`.
    ///
    /// The compare and the write are one statement, so a caller that read the
    /// row earlier cannot overwrite a concurrent rotation, sign-in, or delete
    /// that landed in between.
    pub(crate) async fn replace_secret(
        &self,
        name: &str,
        expected: &[u8],
        ciphertext: Vec<u8>,
    ) -> Result<bool, StoreError> {
        self.backend
            .replace_secret(name, expected, ciphertext)
            .await
    }

    /// Returns the stored ciphertext for one auxiliary secret.
    pub(crate) async fn secret(&self, name: &str) -> Result<Option<Vec<u8>>, StoreError> {
        self.backend.secret(name).await
    }

    /// Returns the stored ciphertexts for a batch of auxiliary secret names.
    pub(crate) async fn secrets_for(
        &self,
        names: &[String],
    ) -> Result<HashMap<String, Vec<u8>>, StoreError> {
        if names.is_empty() {
            return Ok(HashMap::new());
        }
        self.backend.secrets_for(names).await
    }

    /// Returns the KEK-sealed master key, when this Space already has one.
    pub(crate) async fn master_key(&self) -> Result<Option<Vec<u8>>, StoreError> {
        self.backend.master_key(self.space_scope()).await
    }

    /// Inserts a sealed master key only when this Space has none, then returns
    /// the winning ciphertext.
    pub(crate) async fn get_or_create_master_key(
        &self,
        space_scope: String,
        ciphertext: Vec<u8>,
    ) -> Result<Vec<u8>, StoreError> {
        if space_scope != self.space_scope() {
            return Err(StoreError::Corrupt(
                "the master-key scope does not belong to this Space".to_owned(),
            ));
        }
        self.backend
            .get_or_create_master_key(space_scope, ciphertext)
            .await
    }

    /// Returns whether any master-key-encrypted table holds a row.
    pub(crate) async fn has_encrypted_rows(&self) -> Result<bool, StoreError> {
        self.backend.has_encrypted_rows().await
    }

    /// Returns whether the one-time legacy auxiliary import committed.
    pub(crate) async fn legacy_import_done(&self) -> Result<bool, StoreError> {
        self.backend.legacy_import_done().await
    }

    /// Inserts a sealed secret only when its name is absent.
    pub(crate) async fn get_or_create_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> Result<Vec<u8>, StoreError> {
        self.backend.get_or_create_secret(name, ciphertext).await
    }

    /// Removes one auxiliary secret.
    pub(crate) async fn delete_secret(&self, name: String) -> Result<(), StoreError> {
        self.backend.delete_secret(name).await
    }

    /// Removes every auxiliary secret whose name starts with `prefix`.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) async fn delete_secrets(&self, prefix: String) -> Result<(), StoreError> {
        self.backend.delete_secrets(prefix).await
    }

    /// Returns every external channel connection of this Space.
    pub(crate) async fn channel_connections(
        &self,
    ) -> Result<Vec<StoredChannelConnection>, StoreError> {
        self.backend.channel_connections().await
    }

    /// Returns one external channel connection.
    #[allow(dead_code)]
    // Read by the Store contract tests; runtime paths patch single fields.
    pub(crate) async fn channel_connection(
        &self,
        id: Id,
    ) -> Result<Option<StoredChannelConnection>, StoreError> {
        self.backend.channel_connection(id).await
    }

    /// Inserts or replaces one external channel connection.
    // Used by the Store contract tests; runtime paths use the atomic forms.
    #[allow(dead_code)]
    pub(crate) async fn save_channel_connection(
        &self,
        connection: StoredChannelConnection,
    ) -> Result<(), StoreError> {
        self.backend.save_channel_connection(connection).await
    }

    /// Removes one external channel connection.
    // Used by the Store contract tests; runtime paths use the atomic forms.
    #[allow(dead_code)]
    pub(crate) async fn delete_channel_connection(&self, id: Id) -> Result<(), StoreError> {
        self.backend.delete_channel_connection(id).await
    }

    /// Claims the poller lease for one connection.
    pub(crate) async fn claim_channel_connection(
        &self,
        id: Id,
        generation: i64,
        pod_id: &str,
        lease_us: i64,
    ) -> Result<bool, StoreError> {
        self.backend
            .claim_channel_connection(id, generation, pod_id, lease_us)
            .await
    }

    /// Releases one connection's poller lease while this Pod still owns it.
    pub(crate) async fn release_channel_poll(
        &self,
        id: Id,
        pod_id: &str,
        generation: i64,
    ) -> Result<bool, StoreError> {
        self.backend
            .release_channel_poll(id, pod_id, generation)
            .await
    }

    /// Writes one connection's poll cursor only while its token generation is current.
    pub(crate) async fn update_channel_cursor(
        &self,
        id: Id,
        generation: i64,
        pod_id: String,
        cursor: String,
    ) -> Result<bool, StoreError> {
        self.backend
            .update_channel_cursor(id, generation, pod_id, cursor)
            .await
    }

    /// Resumes one connection only when its pause has expired.
    pub(crate) async fn resume_channel_inbound(
        &self,
        id: Id,
        generation: i64,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.backend
            .resume_channel_inbound(id, generation, now)
            .await
    }

    /// Writes one connection's status only while its token generation is current.
    pub(crate) async fn update_channel_status(
        &self,
        id: Id,
        generation: i64,
        status: String,
        last_error: Option<String>,
        paused_until: Option<i64>,
    ) -> Result<bool, StoreError> {
        self.backend
            .update_channel_status(id, generation, status, last_error, paused_until)
            .await
    }

    /// Changes one connection's target and/or sync mode without touching poll
    /// state.
    pub(crate) async fn update_channel_settings(
        &self,
        id: Id,
        target: Option<Option<Id>>,
        sync_mode: Option<String>,
    ) -> Result<bool, StoreError> {
        self.backend
            .update_channel_settings(id, target, sync_mode)
            .await
    }

    /// Records one inbound message's reply context without touching the cursor.
    pub(crate) async fn record_channel_inbound(
        &self,
        id: Id,
        context_token: String,
        last_inbound_at: i64,
        updated_at: i64,
    ) -> Result<bool, StoreError> {
        self.backend
            .record_channel_inbound(id, context_token, last_inbound_at, updated_at)
            .await
    }

    /// Reports whether one external message was already routed.
    pub(crate) async fn channel_inbound_seen(
        &self,
        connection: Id,
        message_id: String,
    ) -> Result<bool, StoreError> {
        self.backend
            .channel_inbound_seen(connection, message_id)
            .await
    }

    /// Stores one connection and its sealed token in one transaction.
    pub(crate) async fn save_channel_connection_with_secret(
        &self,
        row: StoredChannelConnection,
        secret_name: String,
        sealed: Vec<u8>,
    ) -> Result<(), StoreError> {
        self.backend
            .save_channel_connection_with_secret(row, secret_name, sealed)
            .await
    }

    /// Removes one connection, its origins, markers, and sealed token together.
    pub(crate) async fn delete_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> Result<(), StoreError> {
        self.backend
            .delete_channel_connection_with_secret(id, secret_name)
            .await
    }

    /// Returns the persisted short tag of one Approval.
    pub(crate) async fn channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
    ) -> Result<Option<String>, StoreError> {
        self.backend
            .channel_approval_tag(connection, approval)
            .await
    }

    /// Persists one Approval's final short tag; an existing row wins.
    pub(crate) async fn record_channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
        tag: String,
        created_at: i64,
    ) -> Result<(), StoreError> {
        self.backend
            .record_channel_approval_tag(connection, approval, tag, created_at)
            .await
    }

    /// Resolves one persisted short tag to its Approval.
    pub(crate) async fn channel_approval_for_tag(
        &self,
        connection: Id,
        tag: String,
    ) -> Result<Option<Id>, StoreError> {
        self.backend.channel_approval_for_tag(connection, tag).await
    }

    /// Claims one external message for delivery; false means it was claimed.
    pub(crate) async fn begin_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        created_at: i64,
    ) -> Result<bool, StoreError> {
        self.backend
            .begin_channel_inbound(connection, message_id, created_at)
            .await
    }

    /// Records that one external message was routed.
    pub(crate) async fn mark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        action: String,
        created_at: i64,
    ) -> Result<(), StoreError> {
        self.backend
            .mark_channel_inbound(connection, message_id, action, created_at)
            .await
    }

    /// Forgets one routed-message receipt so a failed delivery retries.
    pub(crate) async fn unmark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
    ) -> Result<(), StoreError> {
        self.backend
            .unmark_channel_inbound(connection, message_id)
            .await
    }

    /// Removes the routed-message records of one connection.
    pub(crate) async fn delete_channel_inbound(&self, connection: Id) -> Result<(), StoreError> {
        self.backend.delete_channel_inbound(connection).await
    }

    /// Returns the connection that started one Run, when a channel did.
    pub(crate) async fn channel_run_origin(&self, run: Id) -> Result<Option<Id>, StoreError> {
        self.backend.channel_run_origin(run).await
    }

    /// Records the connection that started one Run, idempotently.
    pub(crate) async fn record_channel_run_origin(
        &self,
        run: Id,
        connection: Id,
    ) -> Result<(), StoreError> {
        self.backend
            .record_channel_run_origin(run, connection)
            .await
    }

    /// Removes every Run origin of one connection.
    pub(crate) async fn delete_channel_run_origins(
        &self,
        connection: Id,
    ) -> Result<u64, StoreError> {
        self.backend.delete_channel_run_origins(connection).await
    }

    /// Removes the Run origin of one terminal Run.
    pub(crate) async fn delete_channel_run_origin(&self, run: Id) -> Result<(), StoreError> {
        self.backend.delete_channel_run_origin(run).await
    }

    /// Removes every connection of one User and returns their identifiers.
    pub(crate) async fn delete_channel_connections_for_user(
        &self,
        user: Id,
    ) -> Result<Vec<Id>, StoreError> {
        self.backend.delete_channel_connections_for_user(user).await
    }

    // The background-process methods are called by the persistent-terminal
    // runtime slice. Until that slice lands, the store contract tests are their
    // only callers, so the crate would otherwise flag them as dead code.

    /// Reports whether this backend may persist background processes yet.
    #[allow(dead_code)]
    pub(crate) async fn background_processes_ready(&self) -> Result<bool, StoreError> {
        self.backend.background_processes_ready().await
    }

    /// Inserts or replaces one background process.
    #[allow(dead_code)]
    pub(crate) async fn insert_background_process(
        &self,
        row: BackgroundProcessRow,
    ) -> Result<(), StoreError> {
        // A test can make the next durable write fail to prove that a start
        // which cannot be recorded is stopped again instead of running as an
        // orphan no read, cascade, or wake can reach.
        #[cfg(any(test, feature = "test-support"))]
        if REFUSE_BACKGROUND_INSERT.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Err(StoreError::Corrupt(
                "a test refused this background row".to_owned(),
            ));
        }
        self.backend.insert_background_process(row).await
    }

    /// Returns one background process, when this Space records it.
    #[allow(dead_code)]
    pub(crate) async fn background_process(
        &self,
        computer: Id,
        session: String,
    ) -> Result<Option<BackgroundProcessRow>, StoreError> {
        self.backend.background_process(computer, session).await
    }

    /// Returns every background process one owner holds in one Bot.
    #[allow(dead_code)]
    pub(crate) async fn background_processes_for_owner(
        &self,
        bot: Id,
        owner_key: String,
    ) -> Result<Vec<BackgroundProcessRow>, StoreError> {
        self.backend
            .background_processes_for_owner(bot, owner_key)
            .await
    }

    /// Returns every background process one Bot started.
    #[allow(dead_code)]
    pub(crate) async fn background_processes_for_bot(
        &self,
        bot: Id,
    ) -> Result<Vec<BackgroundProcessRow>, StoreError> {
        self.backend.background_processes_for_bot(bot).await
    }

    /// Returns every background process one Computer holds.
    #[allow(dead_code)]
    pub(crate) async fn background_processes_for_computer(
        &self,
        computer: Id,
    ) -> Result<Vec<BackgroundProcessRow>, StoreError> {
        self.backend
            .background_processes_for_computer(computer)
            .await
    }

    /// Returns every background process this Space records.
    #[allow(dead_code)]
    pub(crate) async fn background_processes_all(
        &self,
    ) -> Result<Vec<BackgroundProcessRow>, StoreError> {
        self.backend.background_processes_all().await
    }

    /// Records that one background process exited.
    #[allow(dead_code)]
    pub(crate) async fn mark_background_process_exited(
        &self,
        computer: Id,
        session: String,
        exit_code: Option<i32>,
        exited_at: i64,
    ) -> Result<(), StoreError> {
        self.backend
            .mark_background_process_exited(computer, session, exit_code, exited_at)
            .await
    }

    /// Replaces one background process's armed silence watch.
    #[allow(dead_code)]
    pub(crate) async fn update_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: Option<u64>,
        watch_idle_secs: Option<u32>,
        watch_max_secs: Option<u32>,
    ) -> Result<(), StoreError> {
        self.backend
            .update_background_process_watch(
                computer,
                session,
                watch_id,
                watch_idle_secs,
                watch_max_secs,
            )
            .await
    }

    /// Increments one process's automatic-wake count and returns the new value.
    #[allow(dead_code)]
    pub(crate) async fn bump_background_process_auto_wakes(
        &self,
        computer: Id,
        session: String,
    ) -> Result<u32, StoreError> {
        self.backend
            .bump_background_process_auto_wakes(computer, session)
            .await
    }

    /// Clears one armed silence watch when it is still `watch_id`.
    #[allow(dead_code)]
    pub(crate) async fn clear_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: u64,
    ) -> Result<u64, StoreError> {
        self.backend
            .clear_background_process_watch(computer, session, watch_id)
            .await
    }

    /// Clears the automatic-wake budget of every running process one owner
    /// holds.
    #[allow(dead_code)]
    pub(crate) async fn reset_background_process_auto_wakes(
        &self,
        owner_key: String,
    ) -> Result<u64, StoreError> {
        self.backend
            .reset_background_process_auto_wakes(owner_key)
            .await
    }

    /// Removes one background process.
    #[allow(dead_code)]
    pub(crate) async fn delete_background_process(
        &self,
        computer: Id,
        session: String,
    ) -> Result<(), StoreError> {
        self.backend
            .delete_background_process(computer, session)
            .await
    }

    /// Reports whether this backend may use the Workspace archive ledger.
    #[allow(dead_code)]
    pub(crate) async fn workspace_archives_ready(&self) -> Result<bool, StoreError> {
        self.backend.workspace_archives_ready().await
    }

    /// Sets the number of silent days before an eligible Workspace is
    /// archived. Zero disables archiving.
    #[allow(dead_code)]
    pub(crate) fn set_workspace_archive_idle_days(&self, idle_days: u32) {
        let mut policy = self.backend.workspace_archive_policy();
        policy.idle_days = idle_days;
        self.backend.set_workspace_archive_policy(policy);
    }

    /// Enables or disables archiving. An `NEHA_WORKER_ALWAYS_ON=1` deployment
    /// disables it so no archive deadline is ever scheduled or acted on.
    #[allow(dead_code)]
    pub(crate) fn set_workspace_archive_enabled(&self, enabled: bool) {
        let mut policy = self.backend.workspace_archive_policy();
        policy.enabled = enabled;
        self.backend.set_workspace_archive_policy(policy);
    }

    /// Returns the installed Workspace archive policy.
    #[allow(dead_code)]
    pub(crate) fn workspace_archive_policy(&self) -> WorkspaceArchivePolicy {
        self.backend.workspace_archive_policy()
    }

    /// Inserts or replaces one Workspace archive row.
    #[allow(dead_code)]
    pub(crate) async fn upsert_workspace_archive(
        &self,
        row: WorkspaceArchiveRow,
    ) -> Result<(), StoreError> {
        self.backend.upsert_workspace_archive(row).await
    }

    /// Returns one Hosted Computer's archive row.
    #[allow(dead_code)]
    pub(crate) async fn computer_workspace_archive(
        &self,
        computer: Id,
    ) -> Result<Option<WorkspaceArchiveRow>, StoreError> {
        self.backend.computer_workspace_archive(computer).await
    }

    /// Returns every Workspace archive row this Space records.
    #[allow(dead_code)]
    pub(crate) async fn computer_workspace_archives(
        &self,
    ) -> Result<Vec<WorkspaceArchiveRow>, StoreError> {
        self.backend.computer_workspace_archives().await
    }

    /// Records a wake or activity of one Hosted Computer.
    ///
    /// A deployment with archiving disabled (`idle_days == 0` or an
    /// always-on Worker policy) skips this tracking write entirely: no ledger
    /// row is created and no transaction runs. Once archiving is enabled, the
    /// first wake or Bot removal creates the row that tracking would have
    /// kept. State-machine transitions (`begin`/`complete`/`fail`/`delete`)
    /// still operate on rows written before the switch was turned off.
    #[allow(dead_code)]
    pub(crate) async fn record_workspace_awake(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<(), StoreError> {
        if !self.backend.workspace_archive_policy().is_active() {
            return Ok(());
        }
        self.backend.record_workspace_awake(computer, now).await
    }

    /// Records that the last Bot was removed from one Hosted Computer.
    ///
    /// Skipped while archiving is disabled, like `record_workspace_awake`.
    #[allow(dead_code)]
    pub(crate) async fn record_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<(), StoreError> {
        if !self.backend.workspace_archive_policy().is_active() {
            return Ok(());
        }
        self.backend.record_computer_unassigned(computer, now).await
    }

    /// Clears `unassigned_since` when a Bot is assigned to one Computer.
    ///
    /// Skipped while archiving is disabled, like `record_workspace_awake`.
    #[allow(dead_code)]
    pub(crate) async fn clear_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<(), StoreError> {
        if !self.backend.workspace_archive_policy().is_active() {
            return Ok(());
        }
        self.backend.clear_computer_unassigned(computer, now).await
    }

    /// Refreshes one existing archive row's activity time atomically.
    ///
    /// Only `last_awake_at` and `updated_at` move; `unassigned_since`,
    /// `state`, generation, and object metadata are preserved, so a stop
    /// cannot overwrite a concurrent Bot removal's `unassigned_since` with a
    /// stale full-row snapshot. A missing row returns `false` without
    /// creating anything. A deployment with archiving disabled is a no-op
    /// (`false`), matching the tracking writers.
    #[allow(dead_code)]
    pub(crate) async fn record_workspace_activity(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<bool, StoreError> {
        if !self.backend.workspace_archive_policy().is_active() {
            return Ok(false);
        }
        self.backend.record_workspace_activity(computer, now).await
    }

    /// Atomically starts archiving one active Workspace and returns the new
    /// archive generation, or `None` when no active row exists.
    ///
    /// `object_key` is the nonce-bearing object the transfer will upload. It
    /// is persisted on the `active -> archiving` CAS before any Job starts, so
    /// a crash leaves the exact pending object addressable. An empty key is
    /// refused before any write.
    #[allow(dead_code)]
    pub(crate) async fn begin_workspace_archive(
        &self,
        computer: Id,
        now: i64,
        object_key: &str,
    ) -> Result<Option<i64>, StoreError> {
        if object_key.is_empty() {
            return Err(StoreError::Corrupt(
                "a Workspace archive object key must not be empty".to_owned(),
            ));
        }
        self.backend
            .begin_workspace_archive(computer, now, object_key.to_owned())
            .await
    }

    /// Moves one active Workspace's archive deadline to the next idle window.
    ///
    /// Only `active` rows are updated (`last_awake_at = now`,
    /// `unassigned_since = NULL`, `updated_at = now`); state, generation, and
    /// object metadata are preserved. A missing row or a policy-off deployment
    /// is a no-op returning `false`. The PostgreSQL backend refreshes
    /// `space_next_wakeups` in the same fenced transaction.
    #[allow(dead_code)]
    pub(crate) async fn defer_workspace_archive(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<bool, StoreError> {
        if !self.backend.workspace_archive_policy().is_active() {
            return Ok(false);
        }
        self.backend.defer_workspace_archive(computer, now).await
    }

    /// Records a verified archive object and moves `archiving -> archived`.
    #[allow(dead_code)]
    pub(crate) async fn complete_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        object_key: String,
        sha256: String,
        bytes: i64,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.backend
            .complete_workspace_archive(computer, generation, object_key, sha256, bytes, now)
            .await
    }

    /// Rolls a failed archive attempt back from `archiving -> active`.
    #[allow(dead_code)]
    pub(crate) async fn fail_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.backend
            .fail_workspace_archive(computer, generation, now)
            .await
    }

    /// Moves one verified archived Workspace into `restoring`.
    #[allow(dead_code)]
    pub(crate) async fn begin_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.backend.begin_workspace_restore(computer, now).await
    }

    /// Completes a restore: `restoring -> active`, awake now.
    #[allow(dead_code)]
    pub(crate) async fn complete_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.backend.complete_workspace_restore(computer, now).await
    }

    /// Rolls a failed restore back to `archived`, optionally advancing the
    /// restore generation.
    #[allow(dead_code)]
    pub(crate) async fn fail_workspace_restore(
        &self,
        computer: Id,
        bump_generation: bool,
        now: i64,
    ) -> Result<Option<WorkspaceArchiveRow>, StoreError> {
        self.backend
            .fail_workspace_restore(computer, bump_generation, now)
            .await
    }

    /// Removes one Computer's archive row.
    #[allow(dead_code)]
    pub(crate) async fn delete_computer_workspace_archive(
        &self,
        computer: Id,
    ) -> Result<(), StoreError> {
        self.backend
            .delete_computer_workspace_archive(computer)
            .await?;
        Ok(())
    }

    /// Removes an archived Computer's ledger row and settles the reset command
    /// in one transaction.
    ///
    /// The PostgreSQL backend also refreshes `space_next_wakeups` in that
    /// transaction (when the archive gate is open). A missing command follows
    /// the ordinary `settle_command` semantics (`UnclaimedCommand`), rolling
    /// the whole transaction back so the ledger row remains for a retry. An
    /// already-settled command is idempotent. Returns whether the ledger row
    /// was removed.
    #[allow(dead_code)]
    pub(crate) async fn settle_archived_reset(
        &self,
        computer: Id,
        command: Id,
        result: serde_json::Value,
    ) -> Result<bool, StoreError> {
        self.backend
            .settle_archived_reset(computer, command, result)
            .await
    }

    /// Returns the earliest archive deadline across this Space's active rows.
    #[allow(dead_code)]
    pub(crate) async fn earliest_archive_due_at(
        &self,
    ) -> Result<Option<neha::time::Timestamp>, StoreError> {
        self.backend.earliest_archive_due_at().await
    }

    /// Attaches or clears the live projection context used to refresh the
    /// wakeup index after a Workspace archive ledger mutation.
    pub(crate) fn set_wakeup_context(&self, context: Option<WakeupContext>) {
        self.backend.set_wakeup_context(context);
    }

    /// Recomputes `space_next_wakeups` from the live projection base and the
    /// archive ledger through the one authoritative wakeup calculation.
    #[allow(dead_code)]
    pub(crate) async fn refresh_wakeup(&self) -> Result<(), StoreError> {
        self.backend.refresh_wakeup().await
    }

    /// Returns every stored Web Push subscription.
    pub(crate) async fn push_subscriptions(
        &self,
    ) -> Result<Vec<StoredPushSubscription>, StoreError> {
        self.backend.push_subscriptions().await
    }

    /// Replaces the complete Web Push subscription set in one transaction.
    pub(crate) async fn save_push_subscriptions(
        &self,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> Result<(), StoreError> {
        self.backend.save_push_subscriptions(subscriptions).await
    }

    /// Makes the next Push subscription save fail before commit, once.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn fail_next_push_subscription_save_for_test(&self) {
        self.backend.fail_next_push_subscription_save_for_test();
    }

    /// Imports legacy files without replacing rows the database already owns.
    pub(crate) async fn import_legacy_state(
        &self,
        secrets: Vec<StoredSecret>,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> Result<(), StoreError> {
        self.backend
            .import_legacy_state(secrets, subscriptions)
            .await
    }

    /// Clears credentials that must not survive an offline deployment restore.
    pub(crate) async fn invalidate_restored_credentials(&self) -> Result<(), StoreError> {
        self.backend.invalidate_restored_credentials().await
    }

    /// Records the oldest reader version the writer declares.
    #[cfg(test)]
    pub(crate) async fn set_min_reader_version(&self, version: i64) -> Result<(), StoreError> {
        self.backend.set_min_reader_version(version).await
    }

    /// Makes the next append whose fingerprint starts with `prefix` fail,
    /// once, before the record transaction starts.
    #[cfg(feature = "test-support")]
    pub fn refuse_next_append_matching_for_test(&self, prefix: impl Into<String>) {
        self.backend
            .refuse_next_append_matching_for_test(prefix.into());
    }

    /// Makes the next append whose fingerprint starts with `prefix` fail just
    /// before commit, once.
    #[cfg(feature = "test-support")]
    pub fn refuse_next_append_before_commit_for_test(&self, prefix: impl Into<String>) {
        self.backend
            .refuse_next_append_before_commit_for_test(prefix.into());
    }

    /// Makes the legacy import marker read fail for one test database.
    #[cfg(feature = "test-support")]
    pub fn fail_legacy_import_done_for_test(path: &std::path::Path) {
        neha_record_sql::store::fail_legacy_import_done_for_test(path);
    }

    /// Restores legacy import marker reads after a test failure injection.
    #[cfg(feature = "test-support")]
    pub fn reset_legacy_import_done_for_test(path: &std::path::Path) {
        neha_record_sql::store::reset_legacy_import_done_for_test(path);
    }

    /// Stops the writer and closes the record.
    pub async fn close(self) -> Result<(), StoreError> {
        self.backend.close().await
    }

    /// Closes the backend without writing a caller-owned projection snapshot.
    pub(crate) async fn close_without_checkpoint(&self) -> Result<(), StoreError> {
        self.backend.close().await
    }

    /// Updates the wakeup index, verifies projection continuity, and closes.
    pub(crate) async fn close_projected(
        &self,
        seq: Seq,
        next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> Result<(), StoreError> {
        self.backend.close_projected(seq, next_wakeup_at).await
    }

    /// Checkpoints the wakeup index and releases the writer lease atomically.
    pub(crate) async fn close_projected_releasing_lease(
        &self,
        seq: Seq,
        next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> Result<(), StoreError> {
        self.backend
            .close_projected_releasing_lease(seq, next_wakeup_at)
            .await
    }

    /// Writes a due-now handoff wakeup and releases the writer lease atomically.
    pub(crate) async fn settle_handoff(
        &self,
        now: neha::time::Timestamp,
    ) -> Result<(), StoreError> {
        self.backend.settle_handoff(now).await
    }

    /// Persists one immutable usage billing row idempotently.
    pub async fn record_usage(&self, row: &UsageRecordRow) -> Result<(), StoreError> {
        self.backend.record_usage(row.clone()).await
    }

    /// Reads immutable usage ledger rows filtered by Acting User, time bound, and scope.
    pub async fn usage_records(
        &self,
        acting_user: Option<Id>,
        since_micros: Option<i64>,
        exclude_personal: bool,
    ) -> Result<Vec<UsageRecordRow>, StoreError> {
        self.backend
            .usage_records(acting_user, since_micros, exclude_personal)
            .await
    }

    /// Sums one Member's Space-provided (Space + Deployment) spend in `month_key`.
    pub async fn member_month_space_spend(
        &self,
        user: Id,
        month_key: &str,
    ) -> Result<u64, StoreError> {
        self.backend
            .member_month_space_spend(user, month_key.to_owned())
            .await
    }

    /// Sums every Member's Space-provided spend in `month_key`.
    pub async fn all_members_month_space_spend(
        &self,
        month_key: &str,
    ) -> Result<HashMap<Id, u64>, StoreError> {
        self.backend
            .all_members_month_space_spend(month_key.to_owned())
            .await
    }

    /// Sums recorded ledger cost and scope for each requested Run id.
    pub async fn run_costs(&self, runs: &[Id]) -> Result<HashMap<Id, RunCostTotals>, StoreError> {
        if runs.is_empty() {
            return Ok(HashMap::new());
        }
        self.backend.run_costs(runs.to_vec()).await
    }

    /// Reads the Space's monthly Member quota policy and optional Deployment default.
    pub async fn quota_policy(&self) -> Result<StoredQuotaPolicy, StoreError> {
        self.backend.quota_policy().await
    }

    /// Saves the Space's monthly Member quota policy and optional Deployment default.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn set_quota_policy(&self, policy: &StoredQuotaPolicy) -> Result<(), StoreError> {
        self.backend.set_quota_policy(policy.clone()).await
    }

    /// Applies one targeted `space_quota_policy` update and records its command
    /// result in one atomic transaction.
    ///
    /// Returns `Ok(Some(record))` when `command` was already recorded with a
    /// matching fingerprint, leaving `space_quota_policy` untouched.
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

    /// Lists all per-Member monthly quota overrides.
    pub async fn member_quotas(&self) -> Result<Vec<StoredMemberQuota>, StoreError> {
        self.backend.member_quotas().await
    }

    /// Upserts one Member's monthly quota override.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn set_member_quota(&self, quota: &StoredMemberQuota) -> Result<(), StoreError> {
        self.backend.set_member_quota(quota.clone()).await
    }

    /// Removes one Member's override so they inherit the Space default.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn delete_member_quota(&self, user: Id) -> Result<(), StoreError> {
        self.backend.delete_member_quota(user).await
    }

    /// Applies one per-Member quota mutation and records its command result in
    /// one atomic transaction.
    ///
    /// Returns `Ok(Some(record))` when `command` was already recorded with a
    /// matching fingerprint, leaving `space_member_quotas` untouched.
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

    /// Lists Deployment ledger rows whose Control Plane debit has not yet confirmed.
    pub async fn unsynced_deployment_usage(&self) -> Result<Vec<UsageRecordRow>, StoreError> {
        self.backend.unsynced_deployment_usage().await
    }

    /// Returns whether any Model or Hosted Compute ledger row still awaits its
    /// Control Plane debit.
    pub async fn unsynced_deployment_pending(&self) -> Result<bool, StoreError> {
        self.backend.unsynced_deployment_pending().await
    }

    /// Sums local Deployment ledger costs whose Control Plane debit has not yet confirmed.
    pub async fn unsynced_deployment_spend_micro_usd(&self) -> Result<u64, StoreError> {
        self.backend.unsynced_deployment_spend_micro_usd().await
    }

    /// Marks one Deployment ledger row synced after the Control Plane confirms its debit.
    pub async fn mark_deployment_usage_synced(&self, id: Id) -> Result<(), StoreError> {
        self.backend.mark_deployment_usage_synced(id).await
    }

    /// Records one immutable Hosted Compute ledger row.
    pub async fn record_compute_usage(&self, row: ComputeUsageRecordRow) -> Result<(), StoreError> {
        self.backend.record_compute_usage(row).await
    }

    /// Lists Hosted Compute ledger rows since a bound, optionally for one owner.
    pub async fn compute_usage_records(
        &self,
        since: Option<i64>,
        owner: Option<Id>,
    ) -> Result<Vec<ComputeUsageRecordRow>, StoreError> {
        self.backend.compute_usage_records(since, owner).await
    }

    /// Lists Hosted Compute ledger rows whose Control Plane debit has not yet confirmed.
    pub async fn unsynced_compute_usage(&self) -> Result<Vec<ComputeUsageRecordRow>, StoreError> {
        self.backend.unsynced_compute_usage().await
    }

    /// Marks one Hosted Compute ledger row synced after the Control Plane confirms its debit.
    pub async fn mark_compute_usage_synced(&self, id: Id) -> Result<(), StoreError> {
        self.backend.mark_compute_usage_synced(id).await
    }

    /// Releases this Store's ownership proof after its runtime unloaded.
    #[cfg(feature = "test-support")]
    pub(crate) async fn release(&self) -> Result<(), StoreError> {
        self.backend.release().await
    }

    /// Writes a wakeup deadline through the normal fenced transaction path.
    #[cfg(feature = "test-support")]
    pub(crate) async fn set_next_wakeup_for_test(
        &self,
        at: Option<neha::time::Timestamp>,
    ) -> Result<(), StoreError> {
        self.backend.set_next_wakeup_for_test(at).await
    }

    /// Simulates process death without running the Drop release safety net.
    #[cfg(feature = "test-support")]
    pub(crate) async fn simulate_crash_for_test(&self) {
        self.backend.simulate_crash_for_test().await;
    }

    /// Makes the next planned append use the production marker gate even in a
    /// test-support build, whose raw fixtures otherwise bypass that gate.
    #[cfg(feature = "test-support")]
    #[allow(dead_code)]
    pub(crate) fn enforce_projection_marker_guard_for_test(&self) {
        self.backend.enforce_projection_marker_guard_for_test();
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
    fn routing_for<'a>(
        &'a self,
        ids: &'a RoutingIds,
    ) -> BoxFuture<'a, Result<Routing, StoreError>> {
        self.backend.routing_for(ids)
    }
    fn standing_prompt_source(
        &self,
        _work: Id,
    ) -> BoxFuture<'_, Result<Option<(String, Id)>, StoreError>> {
        self.backend.standing_prompt_source(_work)
    }
    fn projection_read(
        &self,
        _request: read::ReadRequest,
    ) -> BoxFuture<'_, Result<read::ReadResponse, StoreError>> {
        self.backend.projection_read(_request)
    }
    fn preload(
        &self,
        _request: preload::PreloadRequest,
    ) -> BoxFuture<'_, Result<preload::PreloadBatch, preload::PreloadError>> {
        self.backend.preload(_request)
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
    fn database_file(&self) -> Option<&std::path::Path> {
        self.database_path.as_deref()
    }
    fn build_schema_version(&self) -> i64 {
        crate::schema::build_schema_version()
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
        Box::pin(async move {
            if names.is_empty() {
                return Ok(HashMap::new());
            }
            self.backend.secrets_for(names).await
        })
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
        Box::pin(
            async move { Store::get_or_create_master_key(self, space_scope, ciphertext).await },
        )
    }
    fn has_encrypted_rows(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.has_encrypted_rows()
    }
    fn legacy_import_done(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.legacy_import_done()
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
    fn delete_secrets(&self, _prefix: String) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.delete_secrets(_prefix)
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
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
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
    fn background_processes_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.background_processes_ready()
    }
    fn insert_background_process(
        &self,
        row: BackgroundProcessRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move { Store::insert_background_process(self, row).await })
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
    fn background_processes_all(
        &self,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        self.backend.background_processes_all()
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
    fn workspace_archives_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.backend.workspace_archives_ready()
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
        Box::pin(async move { Store::record_workspace_awake(self, computer, now).await })
    }
    fn record_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move { Store::record_computer_unassigned(self, computer, now).await })
    }
    fn clear_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move { Store::clear_computer_unassigned(self, computer, now).await })
    }
    fn record_workspace_activity(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move { Store::record_workspace_activity(self, computer, now).await })
    }
    fn begin_workspace_archive(
        &self,
        computer: Id,
        now: i64,
        object_key: String,
    ) -> BoxFuture<'_, Result<Option<i64>, StoreError>> {
        Box::pin(
            async move { Store::begin_workspace_archive(self, computer, now, &object_key).await },
        )
    }
    fn defer_workspace_archive(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move { Store::defer_workspace_archive(self, computer, now).await })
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
    fn import_legacy_state(
        &self,
        secrets: Vec<StoredSecret>,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.import_legacy_state(secrets, subscriptions)
    }
    fn refuse_next_append_matching_for_test(&self, _prefix: String) {
        self.backend.refuse_next_append_matching_for_test(_prefix)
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
    fn rebuild_projections(&self) -> BoxFuture<'_, Result<(State, Seq), StoreError>> {
        self.backend.rebuild_projections()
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
    fn continuation(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<neha_loop::Continuation>, StoreError>> {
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
    fn member_month_space_spend(
        &self,
        user: Id,
        month_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        self.backend.member_month_space_spend(user, month_key)
    }
    fn all_members_month_space_spend(
        &self,
        month_key: String,
    ) -> BoxFuture<'_, Result<HashMap<Id, u64>, StoreError>> {
        self.backend.all_members_month_space_spend(month_key)
    }
    fn run_costs(
        &self,
        runs: Vec<Id>,
    ) -> BoxFuture<'_, Result<HashMap<Id, RunCostTotals>, StoreError>> {
        self.backend.run_costs(runs)
    }
    fn quota_policy(&self) -> BoxFuture<'_, Result<StoredQuotaPolicy, StoreError>> {
        self.backend.quota_policy()
    }
    fn set_quota_policy(
        &self,
        _policy: StoredQuotaPolicy,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.set_quota_policy(_policy)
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
    fn set_member_quota(&self, _quota: StoredMemberQuota) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.set_member_quota(_quota)
    }
    fn delete_member_quota(&self, _user: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.delete_member_quota(_user)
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
    fn unsynced_deployment_spend_micro_usd(&self) -> BoxFuture<'_, Result<u64, StoreError>> {
        self.backend.unsynced_deployment_spend_micro_usd()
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
    fn refuse_next_append_before_commit_for_test(&self, _prefix: String) {
        self.backend
            .refuse_next_append_before_commit_for_test(_prefix)
    }
    fn enforce_projection_marker_guard_for_test(&self) {
        self.backend.enforce_projection_marker_guard_for_test()
    }
    fn set_min_reader_version(&self, _version: i64) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.set_min_reader_version(_version)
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
        _seq: Seq,
        _next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.backend.close_projected(_seq, _next_wakeup_at)
    }
    fn close_projected_releasing_lease<'a>(
        &'a self,
        seq: Seq,
        next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.backend
            .close_projected_releasing_lease(seq, next_wakeup_at)
    }
    fn settle_handoff(&self, _now: neha::time::Timestamp) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.settle_handoff(_now)
    }
    fn release(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.release()
    }
    fn set_next_wakeup_for_test(
        &self,
        _at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.set_next_wakeup_for_test(_at)
    }
    fn set_wakeup_context(&self, _context: Option<WakeupContext>) {
        self.backend.set_wakeup_context(_context)
    }
    fn refresh_wakeup(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        self.backend.refresh_wakeup()
    }
    fn simulate_crash_for_test(&self) -> BoxFuture<'_, ()> {
        self.backend.simulate_crash_for_test()
    }
}

#[cfg(test)]
mod projection_recovery;
#[cfg(test)]
mod tests;

#[cfg(all(test, feature = "test-support"))]
mod contract;
