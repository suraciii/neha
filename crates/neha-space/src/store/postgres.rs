//! PostgreSQL implementation of the Record storage seam.
//!
//! A per-Space cursor row serializes sequence allocation. The same transaction
//! writes commands, events, Vault values, and periodic State snapshots.

use std::collections::HashMap;
use std::sync::Arc;
#[cfg(feature = "test-support")]
use std::sync::atomic::AtomicU32;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::future::BoxFuture;
use neha::event::EventClass;
use neha::id::Id;
use neha::record::{Author, Event, EventDataError, EventDraft, EventKind};
use neha::seq::Seq;
use neha::time::Timestamp;
use sqlx::postgres::{PgConnection, PgPool, PgRow};
use sqlx::{Acquire as _, Row};
use tokio::sync::{Mutex, Semaphore};

use crate::ownership::OwnershipGuard;
use crate::postgres::cluster::{self, ClusterNode};
use crate::postgres::lease::SpaceLease;
use crate::postgres::snapshot;
use crate::postgres::{
    SPACE_TABLES, STATE_FORMAT_VERSION, space_query, space_query_scalar, space_semaphore,
    verify_runtime_role, verify_schema_versions,
};
use crate::state::State;

use super::{
    AppendRequest, AppendResult, CommandRecord, EventPage, Projection, ReadBackend, RecordBackend,
    StoreError, StoredPushSubscription, StoredSecret, StoredVaultValue, VaultValueWrite,
};

const EVENTS: &str = "SELECT seq, kind, class, version, at, author, acting, command, data \
                        FROM events";
const PAGE_SIZE: usize = 256;
const SNAPSHOT_EVENTS: i64 = 5_000;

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
    projection: Mutex<ProjectionState>,
    closed: AtomicBool,
    #[cfg(feature = "test-support")]
    refused_appends: std::sync::Mutex<Vec<String>>,
    #[cfg(feature = "test-support")]
    refused_appends_before_commit: std::sync::Mutex<Vec<String>>,
    #[cfg(feature = "test-support")]
    refused_push_saves: AtomicU32,
}

struct ProjectionState {
    state: State,
    seq: Seq,
    valid: bool,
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
}

impl ReadBackend for PostgresStore {
    fn events_from(
        &self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'_, Result<EventPage, StoreError>> {
        Box::pin(self.events_from(cursor, limit))
    }
}

impl PostgresStore {
    /// Opens a Space, takes its PostgreSQL lease, and restores its projection.
    #[cfg(test)]
    pub async fn open(pool: PgPool, space_id: Id) -> Result<Self, StoreError> {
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
            let (state, seq) = load_projection(&pool, space_id).await?;
            Ok::<Self, StoreError>(Self {
                pool,
                space_id,
                space_scope,
                write_lock: Mutex::new(()),
                semaphore: space_semaphore(space_id),
                lease: lease.clone(),
                projection: Mutex::new(ProjectionState {
                    state,
                    seq,
                    valid: true,
                }),
                closed: AtomicBool::new(false),
                #[cfg(feature = "test-support")]
                refused_appends: std::sync::Mutex::new(Vec::new()),
                #[cfg(feature = "test-support")]
                refused_appends_before_commit: std::sync::Mutex::new(Vec::new()),
                #[cfg(feature = "test-support")]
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
    pub(crate) async fn put_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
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
        .bind(name)
        .bind(ciphertext)
        .bind(Timestamp::now().as_microseconds())
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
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
        for table in ["space_secrets", "vault_values", "authenticators"] {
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
    pub(crate) async fn delete_secrets(&self, prefix: String) -> Result<(), StoreError> {
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        let (mut transaction, _) = self.begin_write().await?;
        space_query(
            self.space_id,
            "DELETE FROM space_secrets WHERE substr(name, 1, ?) = ?",
        )
        .bind(prefix.len() as i64)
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

    /// Appends one command atomically.
    pub async fn append(&self, request: AppendRequest) -> Result<AppendResult, StoreError> {
        if request.events.is_empty() {
            return Err(StoreError::EmptyCommand);
        }
        for draft in &request.events {
            match draft.validate() {
                Ok(()) => {}
                Err(EventDataError::Version(_)) => {
                    return Err(StoreError::UpgradeRequired {
                        kind: draft.kind.as_str().to_owned(),
                    });
                }
                Err(error) => return Err(StoreError::InvalidEvent(error.to_string())),
            }
        }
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
        let mut projection = self.projection.lock().await;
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
            if fingerprint != request.fingerprint {
                return Err(StoreError::IdempotencyConflict(request.command));
            }
            let first: i64 = row.try_get("first_seq")?;
            let last: i64 = row.try_get("last_seq")?;
            let stored: Option<String> = row.try_get("result")?;
            let result = stored
                .map(|text| serde_json::from_str(&text).map_err(|_| corrupt("command result")))
                .transpose()?;
            let events = load_range(&mut transaction, self.space_id, first, last).await?;
            transaction.commit().await?;
            return Ok(AppendResult {
                events,
                existing: true,
                result,
            });
        }

        let mut events = Vec::with_capacity(request.events.len());
        let finished_runs: Vec<String> = request
            .events
            .iter()
            .filter(|draft| draft.kind == EventKind::RunFinished)
            .filter_map(|draft| {
                draft
                    .data
                    .get("run")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .collect();
        for (index, draft) in request.events.into_iter().enumerate() {
            let seq = Seq::from_i64(last + index as i64 + 1)
                .ok_or_else(|| corrupt("sequence exhausted"))?;
            let at = request.at.unwrap_or_else(Timestamp::now);
            insert_event(
                &mut transaction,
                self.space_id,
                seq,
                &draft,
                at,
                request.command,
            )
            .await?;
            events.push(Event {
                seq,
                kind: draft.kind,
                version: draft.version,
                at,
                author: draft.author,
                acting: draft.acting,
                command: Some(request.command),
                data: draft.data,
            });
        }
        let last = events.last().map_or(last, |event| event.seq.as_i64());
        space_query(self.space_id, "UPDATE space_cursors SET last_seq = ?")
            .bind(last)
            .execute(&mut *transaction)
            .await?;
        let stored_result = request
            .result
            .as_ref()
            .map(|result| serde_json::to_string(result).map_err(|_| corrupt("command result")))
            .transpose()?;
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
            let stored = serde_json::to_string(&confirmation.result)
                .map_err(|_| corrupt("confirmed result"))?;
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

        let next_snapshot = (projection.seq.as_i64() / SNAPSHOT_EVENTS + 1) * SNAPSHOT_EVENTS;
        let mut snapshot_state = if projection.valid && last >= next_snapshot {
            let mut state = projection.state.clone();
            let count = usize::try_from(next_snapshot - projection.seq.as_i64()).unwrap_or(0);
            let applied = (|| {
                for event in events.iter().take(count) {
                    state.apply(event).map_err(StoreError::Corrupt)?;
                }
                Ok::<(), StoreError>(())
            })();
            if let Err(error) = applied {
                tracing::warn!(target: "neha::startup", %error, "snapshot projection is unavailable; keeping full replay");
                projection.valid = false;
                None
            } else {
                Some((
                    state,
                    Seq::from_i64(next_snapshot).ok_or_else(|| corrupt("snapshot cursor"))?,
                ))
            }
        } else {
            None
        };
        if let Some((state, seq)) = &snapshot_state {
            write_snapshot(&mut transaction, self.space_id, *seq, state).await?;
        }
        if events.iter().any(|event| event_affects_wakeup(event.kind)) {
            if !projection.valid {
                return Err(corrupt(
                    "the projection needed for the wakeup index is unavailable",
                ));
            }
            let mut projected = projection.state.clone();
            for event in &events {
                projected.apply(event).map_err(StoreError::Corrupt)?;
            }
            let next = crate::standing::next_wakeup_at(&projected, Timestamp::now());
            cluster::write_next_wakeup(&mut transaction, self.space_id, next).await?;
        }
        if refuse_before_commit {
            return Err(StoreError::Corrupt(
                "a test refused this append before commit".to_owned(),
            ));
        }
        transaction.commit().await?;
        if let Some((state, seq)) = snapshot_state.take() {
            projection.state = state;
            projection.seq = seq;
            projection.valid = true;
        }
        for event in &events {
            if event.seq <= projection.seq {
                continue;
            }
            if let Err(error) = projection.state.apply(event) {
                projection.valid = false;
                tracing::warn!(target: "neha::startup", %error, "live snapshot projection is unavailable; keeping full replay");
            }
            projection.seq = event.seq;
        }
        crate::runs::observe_recorded_events(&events);
        Ok(AppendResult {
            events,
            existing: false,
            result: request.result,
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

    /// Restores a snapshot or replays the record into a projection.
    pub async fn replay(&self, projection: &mut dyn Projection) -> Result<Seq, StoreError> {
        let stored = self.projection.lock().await;
        if stored.valid && projection.restore_snapshot(&stored.state).is_ok() {
            return Ok(stored.seq);
        }
        drop(stored);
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
        for table in [
            "sessions",
            "computer_tokens",
            "computer_codes",
            "computer_tickets",
            "device_logins",
            "invitations",
            "invitation_notices",
            "tokens",
        ] {
            space_query(space_id, &format!("DELETE FROM {table}"))
                .execute(&mut *transaction)
                .await?;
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
        let projection = self.projection.lock().await;
        let (mut transaction, _) = self.begin_write().await?;
        if projection.valid {
            write_snapshot(
                &mut transaction,
                self.space_id,
                projection.seq,
                &projection.state,
            )
            .await?;
        }
        transaction.commit().await?;
        drop(projection);
        self.close_without_checkpoint_locked().await
    }

    /// Releases only this Space's lease without writing a snapshot.
    pub async fn close_without_checkpoint(&self) -> Result<(), StoreError> {
        if self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        self.close_without_checkpoint_locked().await
    }

    async fn close_without_checkpoint_locked(&self) -> Result<(), StoreError> {
        if self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.lease.release().await?;
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Writes the final snapshot and wakeup deadline, then releases ownership.
    pub(crate) async fn prepare_passivation(&self) -> Result<(), StoreError> {
        if self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let _write = self.write_lock.lock().await;
        let _permit = self.semaphore.clone().acquire_owned().await.unwrap();
        if self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let projection = self.projection.lock().await;
        if !projection.valid {
            return Err(corrupt(
                "the projection needed for passivation is unavailable",
            ));
        }
        let (mut transaction, _) = self.begin_write().await?;
        write_snapshot(
            &mut transaction,
            self.space_id,
            projection.seq,
            &projection.state,
        )
        .await?;
        let next = crate::standing::next_wakeup_at(&projection.state, Timestamp::now());
        cluster::write_next_wakeup(&mut transaction, self.space_id, next).await?;
        transaction.commit().await?;
        drop(projection);
        self.close_without_checkpoint_locked().await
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

pub(crate) async fn load_projection(
    pool: &PgPool,
    space_id: Id,
) -> Result<(State, Seq), StoreError> {
    let row = space_query(
        space_id,
        "SELECT schema_version, state_format_version, seq, state_blob FROM space_snapshots",
    )
    .fetch_optional(pool)
    .await?;
    let mut state = State::default();
    let mut cursor = Seq::ZERO;
    if let Some(row) = row {
        let schema_version: i64 = row.try_get("schema_version")?;
        let format_version: i32 = row.try_get("state_format_version")?;
        let seq: i64 = row.try_get("seq")?;
        let blob: Vec<u8> = row.try_get("state_blob")?;
        if schema_version <= crate::schema::build_schema_version()
            && format_version == STATE_FORMAT_VERSION
        {
            match snapshot::decode(&blob) {
                Ok(decoded) => {
                    state = decoded;
                    cursor = Seq::from_i64(seq).ok_or_else(|| corrupt("snapshot cursor"))?;
                }
                Err(reason) => {
                    tracing::warn!(target: "neha::startup", reason, "discarding an incompatible Space snapshot");
                }
            }
        } else {
            tracing::warn!(
                target: "neha::startup",
                schema_version,
                format_version,
                "discarding an incompatible Space snapshot"
            );
        }
    }
    loop {
        let page = read_events(pool, space_id, cursor, PAGE_SIZE).await?;
        for event in &page.events {
            state.apply(event).map_err(StoreError::Corrupt)?;
        }
        if page.next <= cursor {
            state.prune_finished_replay_state();
            return Ok((state, cursor));
        }
        cursor = page.next;
    }
}

/// Reads a cold Space projection without taking its writer lease.
pub(crate) async fn read_projection(pool: &PgPool, space_id: Id) -> Result<State, StoreError> {
    load_projection(pool, space_id)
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
            let live: Option<bool> = sqlx::query_scalar(
                "SELECT last_heartbeat >= now() - interval '15 seconds' \
                 FROM cluster_nodes WHERE pod_id = $1",
            )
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
        space_query(space_id, &format!("DELETE FROM {table}"))
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    Ok(())
}

fn purge_tables() -> impl Iterator<Item = &'static str> {
    // The fencing tombstone is written before the purge and must survive it.
    SPACE_TABLES
        .iter()
        .copied()
        .filter(|table| *table != "space_leases")
}

/// Whether an append can change the durable wakeup deadline.
fn event_affects_wakeup(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::StandingWorkAdded
            | EventKind::StandingWorkUpdated
            | EventKind::StandingWorkRemoved
            | EventKind::StandingWorkFired
            | EventKind::StandingWorkFingerprint
            | EventKind::StandingWorkAutoPaused
            | EventKind::StandingWorkStopped
            | EventKind::BotDeleted
            | EventKind::GroupDeleted
            | EventKind::GroupMemberRemoved
            | EventKind::GroupGrantRevoked
            | EventKind::UserRemoved
            | EventKind::SpaceUpdated
            | EventKind::ApprovalRequested
            | EventKind::ApprovalDecided
            | EventKind::ApprovalExpired
            | EventKind::VaultRequested
            | EventKind::VaultSaved
            | EventKind::VaultDeclined
            | EventKind::VaultAnswered
            | EventKind::CredentialExpired
            | EventKind::QuestionRequested
            | EventKind::QuestionDecided
            | EventKind::QuestionExpired
            | EventKind::RunQueued
            | EventKind::RunStarted
            | EventKind::RunWaiting
            | EventKind::RunResumed
            | EventKind::RunFinished
    )
}

async fn write_snapshot(
    transaction: &mut PgConnection,
    space_id: Id,
    seq: Seq,
    state: &State,
) -> Result<(), StoreError> {
    let blob = snapshot::encode(state).map_err(StoreError::Corrupt)?;
    // During an expand rollout the physical baseline stays at N-1. Binding the
    // snapshot to that value keeps a real N-1 binary able to read it after a
    // rollback, while a fresh N baseline still writes N.
    let schema_version: i64 = sqlx::query_scalar("SELECT version FROM neha_schema")
        .fetch_one(&mut *transaction)
        .await?;
    space_query(
        space_id,
        "INSERT INTO space_snapshots (schema_version, state_format_version, seq, state_blob) \
         VALUES (?, ?, ?, ?) \
         ON CONFLICT(space_id) DO UPDATE SET schema_version = excluded.schema_version, \
         state_format_version = excluded.state_format_version, seq = excluded.seq, \
         state_blob = excluded.state_blob",
    )
    .bind(schema_version)
    .bind(STATE_FORMAT_VERSION)
    .bind(seq.as_i64())
    .bind(blob)
    .execute(transaction)
    .await?;
    Ok(())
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

/// Reads one scoped event page without taking a lease or writing a snapshot.
pub(crate) async fn read_events_from(
    connection: &mut PgConnection,
    space_id: Id,
    cursor: Seq,
    limit: usize,
) -> Result<EventPage, StoreError> {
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
        if let Some(event) = decode_event(row)? {
            events.push(event);
        }
        next = seq;
    }
    Ok(EventPage { events, next })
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

fn decode_event(row: &PgRow) -> Result<Option<Event>, StoreError> {
    let kind_text: String = row.try_get("kind")?;
    let class: String = row.try_get("class")?;
    let kind: EventKind = match kind_text.parse() {
        Ok(kind) => kind,
        Err(_) if class == EventClass::Presentation.as_str() => return Ok(None),
        Err(_) => return Err(StoreError::UpgradeRequired { kind: kind_text }),
    };
    let seq = Seq::from_i64(row.try_get("seq")?).ok_or_else(|| corrupt("negative seq"))?;
    let version = u16::try_from(row.try_get::<i64, _>("version")?)
        .map_err(|_| corrupt("version out of range"))?;
    let at = Timestamp::from_microseconds(row.try_get("at")?)
        .ok_or_else(|| corrupt("timestamp out of range"))?;
    let author_text: String = row.try_get("author")?;
    let author: Author =
        serde_json::from_str(&author_text).map_err(|_| corrupt("author is not valid JSON"))?;
    let acting = parse_id(row.try_get("acting")?)?;
    let command = parse_id(row.try_get("command")?)?;
    let data_text: String = row.try_get("data")?;
    let data = serde_json::from_str(&data_text).map_err(|_| corrupt("event data is not JSON"))?;
    kind.check_version(version, &data)
        .map_err(|error| match error {
            EventDataError::Version(_) => StoreError::UpgradeRequired {
                kind: kind.as_str().to_owned(),
            },
            error => corrupt(&error.to_string()),
        })?;
    kind.validate_author(author, acting)
        .map_err(|error| corrupt(&error.to_string()))?;
    kind.decode(&data)
        .map_err(|error| corrupt(&error.to_string()))?;
    Ok(Some(Event {
        seq,
        kind,
        version,
        at,
        author,
        acting,
        command,
        data,
    }))
}

fn parse_id(text: Option<String>) -> Result<Option<Id>, StoreError> {
    text.map(|text| text.parse().map_err(|_| corrupt("id is not a UUID")))
        .transpose()
}

fn corrupt(reason: &str) -> StoreError {
    StoreError::Corrupt(reason.to_owned())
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

    fn secret<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        Box::pin(self.secret(name))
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

    fn delete_secrets(&self, prefix: String) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.delete_secrets(prefix))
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

    fn last_seq(&self) -> BoxFuture<'_, Result<Seq, StoreError>> {
        Box::pin(self.last_seq())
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

    fn set_min_reader_version(&self, version: i64) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.set_min_reader_version(version))
    }

    fn record_bytes(&self) -> BoxFuture<'_, Result<Option<u64>, StoreError>> {
        Box::pin(self.record_bytes())
    }

    fn close(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.close())
    }

    fn close_without_checkpoint(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.close_without_checkpoint())
    }

    #[cfg(feature = "test-support")]
    fn release(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.lease.release())
    }

    fn prepare_passivation(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.prepare_passivation())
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
            transaction.commit().await?;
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

    use crate::schema::SCHEMA_VERSION;
    use neha::record::{Author, EventDraft, EventKind};
    use neha::seq::Seq;
    use serde_json::json;
    use tokio::sync::Notify;

    use super::*;
    use crate::postgres::lease::{
        expire_lease_for_test, fencing_token_for_test, stop_heartbeat_for_test,
    };
    use crate::postgres::{space_query, test_pool};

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

    async fn full_replay(store: &PostgresStore) -> State {
        let mut state = State::default();
        let mut cursor = Seq::ZERO;
        loop {
            let page = store.events_from(cursor, 256).await.unwrap();
            for event in &page.events {
                state.apply(event).unwrap();
            }
            if page.next <= cursor {
                return state;
            }
            cursor = page.next;
        }
    }

    #[tokio::test]
    async fn event_reads_wait_for_the_space_fairness_permit() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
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
    async fn passivation_writes_one_snapshot_and_releases_the_lease() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!("skipping PostgreSQL passivation test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE snapshot_write_count (space_id UUID PRIMARY KEY, writes BIGINT NOT NULL)",
        )
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(
            "CREATE OR REPLACE FUNCTION count_snapshot_write() RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER AS $$ \
             BEGIN \
               INSERT INTO snapshot_write_count (space_id, writes) VALUES (NEW.space_id, 1) \
               ON CONFLICT (space_id) DO UPDATE SET writes = snapshot_write_count.writes + 1; \
               RETURN NEW; \
             END $$",
        )
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TRIGGER count_snapshot_write AFTER INSERT OR UPDATE ON space_snapshots \
             FOR EACH ROW EXECUTE FUNCTION count_snapshot_write()",
        )
        .execute(&admin)
        .await
        .unwrap();

        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        append_events(&store, 1).await;
        store.prepare_passivation().await.unwrap();
        store.close().await.unwrap();

        let writes: i64 =
            sqlx::query_scalar("SELECT writes FROM snapshot_write_count WHERE space_id = $1")
                .bind(space.as_uuid())
                .fetch_one(&admin)
                .await
                .unwrap();
        assert_eq!(
            writes, 1,
            "passivation must not serialize a second snapshot"
        );
        let lease = crate::postgres::cluster::lease_for_test(&pool, space)
            .await
            .unwrap()
            .unwrap();
        assert!(lease.0.is_none(), "passivation releases the writer lease");
        admin.close().await;
    }

    #[tokio::test]
    async fn purge_refuses_a_live_draining_owner_and_accepts_an_expired_one() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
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
    async fn a_second_writer_is_refused_until_the_lease_expires() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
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
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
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
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!("skipping PostgreSQL wakeup test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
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
                thinking: None,
                model: None,
                model_name: None,
                skills: Vec::new(),
                mcps: Vec::new(),
                picture: None,
                response_mode: neha::surface::BotResponseMode::Mentions,
                usage: Default::default(),

                instructions: None,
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
            },
        );
        {
            let mut projection = store.projection.lock().await;
            projection.state = state;
            projection.seq = Seq::ZERO;
            projection.valid = true;
        }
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
        store.close().await.unwrap();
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
    async fn snapshots_bind_the_physical_schema_version_during_expand() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!(
                "skipping PostgreSQL snapshot version test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let user = Id::new();
        let mut state = State::default();
        state.users.insert(
            user,
            crate::state::UserView {
                id: user,
                display_name: "Ada".to_owned(),
                role: neha::role::Role::Owner,
                authenticator: false,
            },
        );

        let mut transaction = (*pool).clone().begin().await.unwrap();
        write_snapshot(&mut transaction, space, Seq::ZERO, &state)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let fresh: i64 = space_query_scalar(space, "SELECT schema_version FROM space_snapshots")
            .fetch_one(&*pool)
            .await
            .unwrap();
        assert_eq!(fresh, SCHEMA_VERSION);

        // The expanded physical baseline is N-1. The snapshot write must read
        // it from this same transaction rather than from the build constant.
        let mut transaction = (*pool).clone().begin().await.unwrap();
        crate::postgres::pg_query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(SCHEMA_VERSION - 1)
            .execute(&mut *transaction)
            .await
            .unwrap();
        write_snapshot(&mut transaction, space, Seq::ZERO, &state)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let expanded: i64 = space_query_scalar(space, "SELECT schema_version FROM space_snapshots")
            .fetch_one(&*pool)
            .await
            .unwrap();
        assert_eq!(expanded, SCHEMA_VERSION - 1);
        let (loaded, cursor) = load_projection(&pool, space).await.unwrap();
        assert_eq!(
            loaded, state,
            "N accepts the N-1 snapshot written during expand"
        );
        assert_eq!(cursor, Seq::ZERO);
    }

    #[tokio::test]
    async fn snapshots_match_full_replay_and_incompatible_ones_fall_back() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!("skipping PostgreSQL snapshot test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let user = Id::new();
        store
            .append(AppendRequest::new(
                Id::new(),
                "snapshot:owner",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
            ))
            .await
            .unwrap();
        for _ in 0..5 {
            let events = (0..1_000).map(|_| event()).collect::<Vec<_>>();
            store
                .append(AppendRequest::new(Id::new(), "snapshot:events", events))
                .await
                .unwrap();
        }
        let expected = serde_json::to_value(full_replay(&store).await).unwrap();
        store.close().await.unwrap();

        let restored = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let mut state = State::default();
        assert_eq!(
            restored.replay(&mut state).await.unwrap(),
            Seq::from_i64(5_001).unwrap()
        );
        assert_eq!(serde_json::to_value(&state).unwrap(), expected);
        restored.close().await.unwrap();

        space_query(space, "UPDATE space_snapshots SET state_format_version = ?")
            .bind(999)
            .execute(&*pool)
            .await
            .unwrap();
        let fallback = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let mut state = State::default();
        fallback.replay(&mut state).await.unwrap();
        assert_eq!(serde_json::to_value(&state).unwrap(), expected);
        fallback.close().await.unwrap();
    }

    #[tokio::test]
    async fn loading_an_old_snapshot_prunes_finished_replay_state() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!("skipping PostgreSQL snapshot prune test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let bot = Id::new();
        let user = Id::new();
        let run = Id::new();
        let reply_message = Id::new();
        let usage = neha::usage::Usage {
            uncached_input: 10,
            cache_read: 2,
            cache_write: 1,
            output: 3,
            reasoning: 4,
        };
        store
            .append(AppendRequest::new(
                Id::new(),
                "snapshot:stale-finished-run",
                vec![
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": Id::new(),
                            "bot": bot,
                            "command": Id::new(),
                            "message": Id::new(),
                        }),
                    )
                    .acting(user),
                    EventDraft::new(
                        EventKind::RunReply,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "step": 1,
                            "content": "done",
                            "calls": [],
                            "usage": usage,
                        }),
                    )
                    .acting(user),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "status": "succeeded",
                            "reply": reply_message,
                            "usage": usage,
                        }),
                    )
                    .acting(user),
                ],
            ))
            .await
            .unwrap();
        let expected = full_replay(&store).await;

        // Simulate a snapshot written before finished Runs released these
        // recovery inputs. The format stays compatible and must be pruned on
        // load rather than invalidated cluster-wide.
        {
            let mut projection = store.projection.lock().await;
            projection.state.replies.insert(
                run,
                vec![neha::record::RunReply {
                    run,
                    step: 1,
                    consumed_steers: Vec::new(),
                    content: Some("done".to_owned()),
                    calls: Vec::new(),
                    usage: Some(usage),
                    decision: None,
                }],
            );
            projection.state.run_steers.insert(run, vec![Id::new()]);
            projection
                .state
                .vault_answers
                .insert((run, 1, "vault-call".to_owned()), "vault answer".to_owned());
            projection.state.memory_answers.insert(
                (run, 1, "memory-call".to_owned()),
                "memory answer".to_owned(),
            );
        }
        store.close().await.unwrap();

        let (loaded, cursor) = load_projection(&pool, space).await.unwrap();
        assert_eq!(cursor, Seq::from_i64(3).unwrap());
        assert!(!loaded.replies.contains_key(&run));
        assert!(!loaded.run_steers.contains_key(&run));
        assert!(loaded.vault_answers.is_empty());
        assert!(loaded.memory_answers.is_empty());
        assert_eq!(loaded.runs[&run].status, crate::state::RunStatus::Succeeded);
        assert_eq!(loaded.runs[&run].reply, Some(reply_message));
        assert_eq!(loaded.runs[&run].usage, Some(usage));
        assert_eq!(loaded, expected, "snapshot pruning agrees with full replay");

        // The snapshot row still holds the old shape. Append a tail event and
        // load again so the snapshot-plus-tail path is covered too.
        let restored = PostgresStore::open((*pool).clone(), space).await.unwrap();
        restored
            .append(AppendRequest::new(
                Id::new(),
                "snapshot:stale-tail",
                vec![event()],
            ))
            .await
            .unwrap();
        let (tail_loaded, tail_cursor) = load_projection(&pool, space).await.unwrap();
        assert_eq!(tail_cursor, Seq::from_i64(4).unwrap());
        assert_eq!(tail_loaded, expected);
        restored.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_snapshot_keeps_event_derived_runtime_fields_across_a_tail() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!(
                "skipping PostgreSQL snapshot runtime test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let user = Id::new();
        let run = Id::new();
        let work = Id::new();
        store
            .append(AppendRequest::new(
                Id::new(),
                "snapshot:runtime-owner",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
            ))
            .await
            .unwrap();
        {
            let mut projection = store.projection.lock().await;
            projection
                .state
                .resume_notes
                .insert(run, "resume".to_owned());
            projection.state.recovered_runs.insert(run);
            projection.state.final_recovered_runs.insert(user);
            projection.state.standing_work.insert(
                work,
                crate::state::StandingWorkView {
                    work,
                    bot: user,
                    conversation: user,
                    creator: user,
                    name: "watch".to_owned(),
                    trigger: neha::record::StandingTrigger::Watch(neha::record::StandingWatch {
                        command: "true".to_owned(),
                        every_seconds: 900,
                    }),
                    prompt: "check".to_owned(),
                    time_zone: "UTC".to_owned(),
                    paused: false,
                    done: false,
                    next_due: None,
                    failures: 2,
                    seq: Seq::from_i64(1).unwrap(),
                    trigger_generation: 9,
                    last_failed_run: Some(run),
                    fingerprint: Some("f".repeat(64)),
                },
            );
        }
        store.close().await.unwrap();

        let restored = PostgresStore::open((*pool).clone(), space).await.unwrap();
        restored
            .append(AppendRequest::new(
                Id::new(),
                "snapshot:runtime-tail",
                vec![event()],
            ))
            .await
            .unwrap();
        let mut state = State::default();
        assert_eq!(
            restored.replay(&mut state).await.unwrap(),
            Seq::from_i64(2).unwrap()
        );
        assert_eq!(state.resume_notes.get(&run), Some(&"resume".to_owned()));
        assert!(state.recovered_runs.contains(&run));
        assert!(state.final_recovered_runs.contains(&user));
        let standing = state.standing_work.get(&work).unwrap();
        assert_eq!(standing.trigger_generation, 9);
        assert_eq!(standing.last_failed_run, Some(run));
        assert_eq!(standing.fingerprint, Some("f".repeat(64)));
        restored.close().await.unwrap();

        let cold = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let mut cold_state = State::default();
        assert_eq!(
            cold.replay(&mut cold_state).await.unwrap(),
            Seq::from_i64(2).unwrap()
        );
        assert_eq!(cold_state.resume_note(run), Some("resume"));
        assert_eq!(cold_state.take_resume_note(run), Some("resume".to_owned()));
        assert!(cold_state.recovered_runs.contains(&run));
        assert_eq!(
            cold_state
                .standing_work
                .get(&work)
                .unwrap()
                .trigger_generation,
            9
        );
        cold.close().await.unwrap();
    }

    #[tokio::test]
    async fn two_spaces_keep_independent_cursor_prefixes() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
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
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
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
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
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
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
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
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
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
    async fn a_newer_host_baseline_refuses_the_read_only_gate() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!("skipping PostgreSQL host-version test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        crate::postgres::pg_query("UPDATE host_schema SET version = ?")
            .bind(99_999)
            .execute(&*pool)
            .await
            .unwrap();
        assert!(matches!(
            crate::postgres::verify_schema_versions(&pool).await,
            Err(crate::postgres::PostgresError::Schema(
                crate::schema::SchemaError::TooNew { found: 99_999, .. }
            ))
        ));
        crate::postgres::pg_query("UPDATE host_schema SET version = ?")
            .bind(crate::hosting::store::SCHEMA_VERSION)
            .execute(&*pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_closed_space_can_be_purged_with_its_host_row() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!("skipping PostgreSQL purge test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let host = crate::hosting::HostStore::open_postgres((*pool).clone())
            .await
            .unwrap();
        let account = host
            .create_account("purge@example.com", "Purge", "hash", true, 1)
            .await
            .unwrap();
        host.insert_space(space, "purge", "Purge", account.id)
            .await
            .unwrap();
        host.activate_space(space).await.unwrap();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        store
            .put_secret("worker:purge".to_owned(), vec![1, 2, 3])
            .await
            .unwrap();
        store.close().await.unwrap();
        let old = Timestamp::now().as_microseconds()
            - i64::try_from(crate::hosting::SPACE_RETENTION.as_micros()).unwrap_or(i64::MAX)
            - 1;
        host.delete_space(space, account.id, "Purge", old)
            .await
            .unwrap();

        let token_before = crate::postgres::cluster::fencing_token_for_test(&pool, space)
            .await
            .unwrap();
        purge(&pool, space).await.unwrap();
        host.delete_space_row(space).await.unwrap();
        assert!(host.space(space).await.unwrap().is_none());
        for table in purge_tables() {
            let count: i64 = space_query_scalar(space, &format!("SELECT COUNT(*) FROM {table}"))
                .fetch_one(&*pool)
                .await
                .unwrap();
            assert_eq!(count, 0, "{table} still has rows for the purged Space");
        }
        let tombstone = crate::postgres::cluster::lease_for_test(&pool, space)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(tombstone.0, None);
        assert_eq!(
            tombstone.1,
            i64::try_from(token_before).unwrap() + 1,
            "purge advances the fencing token"
        );
        assert!(tombstone.2, "purge keeps the fencing tombstone");
    }

    #[tokio::test]
    async fn concurrent_first_owner_creates_have_one_winner() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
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
            identity.create_owner("First", "correct horse battery staple"),
            identity.create_owner("Second", "correct horse battery staple")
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
    async fn first_owner_and_session_complete_with_one_business_permit() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!(
                "skipping PostgreSQL single-permit session test: NEHA_TEST_DATABASE_URL is not set"
            );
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
        let (account, token) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            identity.create_owner("Owner", "correct horse battery staple"),
        )
        .await
        .expect("Owner creation must not wait for a second permit")
        .unwrap();
        assert!(
            identity
                .authenticate_session(&token)
                .await
                .unwrap()
                .is_some_and(|session| session.account.id == account.id)
        );
    }

    #[tokio::test]
    async fn a_failed_first_session_rolls_back_the_owner_row() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!("skipping PostgreSQL Owner rollback test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        sqlx::query("REVOKE INSERT ON sessions FROM neha_runtime")
            .execute(&admin)
            .await
            .unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let identity = crate::identity::Identity::open_postgres_fenced(
            (*pool).clone(),
            space,
            store.space_lease(),
        )
        .await
        .unwrap();
        assert!(
            identity
                .create_owner("Owner", "correct horse battery staple")
                .await
                .is_err()
        );
        let accounts: i64 = space_query_scalar(space, "SELECT COUNT(*) FROM accounts")
            .fetch_one(&*pool)
            .await
            .unwrap();
        assert_eq!(accounts, 0, "the Owner row must roll back with its session");
        sqlx::query("GRANT INSERT ON sessions TO neha_runtime")
            .execute(&admin)
            .await
            .unwrap();
        admin.close().await;
    }

    #[tokio::test]
    async fn concurrent_space_reservations_have_one_quota_winner() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!("skipping PostgreSQL quota race test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let host = Arc::new(
            crate::hosting::HostStore::open_postgres((*pool).clone())
                .await
                .unwrap(),
        );
        let account = host
            .create_account("quota@example.com", "Quota", "hash", true, 1)
            .await
            .unwrap();
        let first_space = Id::new();
        let second_space = Id::new();
        let (first, second) = tokio::join!(
            host.reserve_space(first_space, "first", "First", account.id, 1, None),
            host.reserve_space(second_space, "second", "Second", account.id, 1, None)
        );
        assert_eq!(first.is_ok() as u8 + second.is_ok() as u8, 1);
        assert!(
            matches!(first, Err(crate::hosting::HostError::Quota))
                || matches!(second, Err(crate::hosting::HostError::Quota))
        );
    }

    #[tokio::test]
    async fn concurrent_pairing_starts_obey_the_source_cap() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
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
    async fn concurrent_device_logins_obey_the_source_cap() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!(
                "skipping PostgreSQL device-login race test: NEHA_TEST_DATABASE_URL is not set"
            );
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
        let start = |index: u8| {
            let identity = &identity;
            async move {
                identity
                    .begin_device_login(
                        "same-source",
                        "cli",
                        &[index; 32],
                        &[index.wrapping_add(1); 32],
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
    async fn concurrent_space_reservations_obey_deployment_capacity() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!("skipping PostgreSQL capacity race test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let host = Arc::new(
            crate::hosting::HostStore::open_postgres((*pool).clone())
                .await
                .unwrap(),
        );
        let first_account = host
            .create_account("capacity-a@example.com", "A", "hash", true, 5)
            .await
            .unwrap();
        let second_account = host
            .create_account("capacity-b@example.com", "B", "hash", true, 5)
            .await
            .unwrap();
        let (first, second) = tokio::join!(
            host.reserve_space(Id::new(), "capacity-a", "A", first_account.id, 5, Some(1)),
            host.reserve_space(Id::new(), "capacity-b", "B", second_account.id, 5, Some(1))
        );
        assert_eq!(first.is_ok() as u8 + second.is_ok() as u8, 1);
        assert!(
            matches!(first, Err(crate::hosting::HostError::Capacity))
                || matches!(second, Err(crate::hosting::HostError::Capacity))
        );
    }

    #[tokio::test]
    async fn hosting_maintenance_has_one_cross_process_owner() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!("skipping PostgreSQL maintenance test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let host = crate::hosting::HostStore::open_postgres((*pool).clone())
            .await
            .unwrap();
        let first = host.try_maintenance_lock().await.unwrap().unwrap();
        assert!(host.try_maintenance_lock().await.unwrap().is_none());
        drop(first);
        assert!(host.try_maintenance_lock().await.unwrap().is_some());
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
        let (account, _token) = identity
            .create_owner("Benchmark", "correct horse battery staple")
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
            let mut state = State::default();
            reopened.replay(&mut state).await.unwrap();
            samples.push(started.elapsed());
            drop(secrets);
            Arc::try_unwrap(reopened)
                .unwrap_or_else(|_| panic!("the benchmark still holds its reopened Store"))
                .close()
                .await
                .unwrap();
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
        eprintln!(
            "PostgreSQL 100k-event full replay after KEK load: {:?}",
            replay_started.elapsed()
        );
        unseal_samples.sort();
        secrets_samples.sort();
        samples.sort();
        eprintln!(
            "PostgreSQL 100k-event KEK unseal samples: {unseal_samples:?}; median: {:?}",
            unseal_samples[2]
        );
        eprintln!(
            "PostgreSQL 100k-event Secrets load samples: {secrets_samples:?}; median: {:?}",
            secrets_samples[2]
        );
        eprintln!(
            "PostgreSQL 100k-event cold-start samples: {samples:?}; median: {:?}",
            samples[2]
        );
    }
}
