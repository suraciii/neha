//! Offline Space access for the process-level channel manager.
//!
//! The manager reconciles the whole deployment, so it reads and writes the
//! channel rows of Spaces this process may never open. It must not touch a
//! Space's Record lease: a scanner that claimed the Space writer would steal
//! the Space from its Owner, and a warm Space's lease is not the manager's to
//! take. A PostgreSQL Space therefore exposes only the auxiliary channel
//! tables and the sealed secret rows here, while a SQLite Space uses its
//! ordinary Record handle, whose single-process writer needs no lease.

use std::path::PathBuf;
use std::sync::Arc;

use neha::id::Id;

use super::{secret_name, secret_name_for};

use crate::config::DeploymentMode;
use crate::home::Home;
use crate::secrets::{self, SecretsError};
use neha_crypto::kek::KekProvider;
#[cfg(feature = "postgres")]
use neha_record_sql::db::PgPool;
use neha_record_sql::store::{InboundClaim, Store, StoredChannelConnection};

/// One Space's storage, as the channel manager opens it.
pub enum OfflineBackend {
    /// A Local or Standalone Space kept in its own SQLite database.
    Sqlite {
        /// The Space home that owns the database.
        home: Home,
        /// The Space the manager believes this home holds.
        ///
        /// A SQLite home is one Space's database, so opening it for another
        /// Space's identity must fail instead of reading the wrong record.
        space: Id,
    },
    /// A PostgreSQL Space shared by the deployment.
    #[cfg(feature = "postgres")]
    Postgres {
        /// The business pool that holds the Space Record.
        pool: PgPool,
        /// The Space whose auxiliary rows this opens.
        space: Id,
        /// Standalone local Space root for read-only `secrets/master.key`
        /// fallback when no `NEHA_KEK` is configured. Always `None` in Cluster
        /// deployments so Pods never touch local disk.
        local_root: Option<PathBuf>,
    },
}

/// One Space's channel state opened without a Space runtime or writer lease.
pub struct OfflineSpace {
    inner: Inner,
    /// Optional local Space root for read-only `secrets/master.key` lookup.
    /// Never created or written by offline reads; always `None` in Cluster.
    local_root: Option<PathBuf>,
    deployment: DeploymentMode,
    kek: Option<Arc<dyn KekProvider>>,
}

enum Inner {
    Sqlite(Arc<dyn neha_record_sql::store::RecordBackend>),
    /// The home holds no database, so this Space has no channel state.
    ///
    /// Opening must never create one: a cold Space cleanup reads "no
    /// connections" and stops there.
    Missing,
    #[cfg(feature = "postgres")]
    Postgres(neha_record_sql::offline::PostgresOfflineChannel),
}

impl OfflineSpace {
    /// Opens one Space's channel state, reading deployment mode and KEK once
    /// from the environment.
    pub async fn open(backend: OfflineBackend) -> Result<Self, String> {
        let deployment = DeploymentMode::from_env_lookup(|name| std::env::var_os(name))
            .map_err(|error| error.to_string())?;
        let kek = match (&backend, deployment) {
            #[cfg(feature = "postgres")]
            (OfflineBackend::Postgres { .. }, _) => {
                neha_crypto::kek::from_env().map_err(|error| error.to_string())?
            }
            (_, DeploymentMode::Local) => None,
            _ => neha_crypto::kek::from_env().map_err(|error| error.to_string())?,
        };
        Self::open_inner(backend, deployment, kek).await
    }

    /// Opens one Space's channel state with an already-resolved deployment mode
    /// and optional KEK, without reading environment variables.
    pub async fn open_with_kek(
        backend: OfflineBackend,
        deployment: DeploymentMode,
        kek: Option<Arc<dyn KekProvider>>,
    ) -> Result<Self, String> {
        let kek = if deployment == DeploymentMode::Local {
            None
        } else {
            kek
        };
        Self::open_inner(backend, deployment, kek).await
    }

    async fn open_inner(
        backend: OfflineBackend,
        deployment: DeploymentMode,
        kek: Option<Arc<dyn KekProvider>>,
    ) -> Result<Self, String> {
        match backend {
            OfflineBackend::Sqlite { home, space } => {
                let db_path = home.db_path();
                match std::fs::metadata(&db_path) {
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        return Ok(Self {
                            inner: Inner::Missing,
                            local_root: Some(home.root().to_path_buf()),
                            deployment,
                            kek,
                        });
                    }
                    Err(error) => {
                        // Only an absent database means this Space has no
                        // channel state. Any other stat failure is an I/O
                        // problem, not proof that the database is gone, so it
                        // must not turn into a permanently empty Space.
                        return Err(format!(
                            "the Space database at {} could not be inspected: {error}",
                            db_path.display()
                        ));
                    }
                }
                let scope = space.to_string();
                let store = Store::open_with_space(&home, Some(&scope))
                    .await
                    .map_err(|error| error.to_string())?;
                if store.space_scope() != scope {
                    return Err(format!(
                        "the Space database at {} records another Space; refusing to open it as {scope}",
                        home.db_path().display()
                    ));
                }
                Ok(Self {
                    inner: Inner::Sqlite(store.backend()),
                    local_root: Some(home.root().to_path_buf()),
                    deployment,
                    kek,
                })
            }
            #[cfg(feature = "postgres")]
            OfflineBackend::Postgres {
                pool,
                space,
                local_root,
            } => Ok(Self {
                inner: Inner::Postgres(neha_record_sql::offline::PostgresOfflineChannel::new(
                    pool, space,
                )),
                local_root,
                deployment,
                kek,
            }),
        }
    }

    /// Replaces the deployment mode and preloaded KEK used when opening secrets.
    #[must_use]
    pub fn with_kek(
        mut self,
        deployment: DeploymentMode,
        kek: Option<Arc<dyn KekProvider>>,
    ) -> Self {
        self.deployment = deployment;
        self.kek = if deployment == DeploymentMode::Local {
            None
        } else {
            kek
        };
        self
    }

    /// Returns every connection row of this Space.
    pub async fn connections(&self) -> Result<Vec<StoredChannelConnection>, String> {
        match &self.inner {
            Inner::Missing => Ok(Vec::new()),
            Inner::Sqlite(store) => store
                .channel_connections()
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .connections()
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Returns one connection row of this Space.
    pub async fn connection(&self, id: Id) -> Result<Option<StoredChannelConnection>, String> {
        match &self.inner {
            Inner::Missing => Ok(None),
            Inner::Sqlite(store) => store
                .channel_connection(id)
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .connection(id)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Claims the poller lease for one connection.
    ///
    /// The generation that the caller polls with is read from the row first;
    /// [`Self::claim_generation`] is the exact form for a poller that already
    /// knows the generation it loaded.
    pub async fn claim(&self, id: Id, pod_id: &str, lease_us: i64) -> Result<bool, String> {
        let Some(row) = self.connection(id).await? else {
            return Ok(false);
        };
        self.claim_generation(id, row.token_generation, pod_id, lease_us)
            .await
    }

    /// Claims the poller lease only while the connection still holds
    /// `generation`.
    pub async fn claim_generation(
        &self,
        id: Id,
        generation: i64,
        pod_id: &str,
        lease_us: i64,
    ) -> Result<bool, String> {
        match &self.inner {
            Inner::Missing => Ok(false),
            Inner::Sqlite(store) => store
                .claim_channel_connection(id, generation, pod_id, lease_us)
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .claim_generation(id, generation, pod_id, lease_us)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Releases one connection's poller lease while this Pod and token
    /// generation still own it.
    ///
    /// A draining Pod calls this so another Pod claims the connection at once
    /// instead of waiting for the lease to lapse. `false` means the lease was
    /// already gone or now belongs to a newer generation.
    pub async fn release_poll(
        &self,
        id: Id,
        pod_id: &str,
        generation: i64,
    ) -> Result<bool, String> {
        match &self.inner {
            Inner::Missing => Ok(false),
            Inner::Sqlite(store) => store
                .release_channel_poll(id, pod_id, generation)
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .release_poll(id, pod_id, generation)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Writes one connection's cursor only while its token generation is current.
    pub async fn set_cursor(
        &self,
        id: Id,
        generation: i64,
        pod_id: &str,
        cursor: &str,
    ) -> Result<bool, String> {
        match &self.inner {
            Inner::Missing => Ok(false),
            Inner::Sqlite(store) => store
                .update_channel_cursor(id, generation, pod_id.to_owned(), cursor.to_owned())
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .set_cursor(id, generation, pod_id, cursor)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Resumes one connection only when its pause has expired.
    pub async fn resume_inbound(&self, id: Id, generation: i64, now: i64) -> Result<bool, String> {
        match &self.inner {
            Inner::Missing => Ok(false),
            Inner::Sqlite(store) => store
                .resume_channel_inbound(id, generation, now)
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .resume_inbound(id, generation, now)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Writes one connection's status only while its token generation is current.
    pub async fn set_status(
        &self,
        id: Id,
        generation: i64,
        status: &str,
        last_error: Option<&str>,
        paused_until: Option<i64>,
    ) -> Result<bool, String> {
        match &self.inner {
            Inner::Missing => Ok(false),
            Inner::Sqlite(store) => store
                .update_channel_status(
                    id,
                    generation,
                    status.to_owned(),
                    last_error.map(str::to_owned),
                    paused_until,
                )
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .set_status(id, generation, status, last_error, paused_until)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Writes or clears `last_error` for an active connection of `generation`
    /// while `pod_id` still owns its poller lease, without altering its status
    /// or poller lease.
    pub async fn set_last_error(
        &self,
        id: Id,
        generation: i64,
        pod_id: &str,
        last_error: Option<&str>,
    ) -> Result<bool, String> {
        match &self.inner {
            Inner::Missing => Ok(false),
            Inner::Sqlite(store) => store
                .update_channel_last_error(
                    id,
                    generation,
                    pod_id.to_owned(),
                    last_error.map(str::to_owned),
                )
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .set_last_error(id, generation, pod_id, last_error)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Removes every connection of one Space-local User with its token and
    /// auxiliary rows, returning the identifiers it removed.
    pub async fn disable_user(&self, user: Id) -> Result<Vec<Id>, String> {
        match &self.inner {
            Inner::Missing => Ok(Vec::new()),
            Inner::Sqlite(store) => store
                .delete_channel_connections_for_user(user)
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .disable_user(user)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Reports whether one external message was already routed.
    pub async fn inbound_seen(&self, connection: Id, message_id: &str) -> Result<bool, String> {
        match &self.inner {
            Inner::Missing => Ok(false),
            Inner::Sqlite(store) => store
                .channel_inbound_seen(connection, message_id.to_owned())
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .inbound_seen(connection, message_id)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Claims one external message for delivery.
    ///
    /// A claim left `inflight` past the stale window is taken over by the next
    /// delivery attempt; an unexpired `inflight` claim answers
    /// [`InboundClaim::InflightPending`] and finalized receipts stay
    /// deduplicated as [`InboundClaim::Finalized`].
    pub async fn begin_inbound(
        &self,
        connection: Id,
        message_id: &str,
    ) -> Result<InboundClaim, String> {
        match &self.inner {
            Inner::Missing => Ok(InboundClaim::Finalized),
            Inner::Sqlite(store) => store
                .begin_channel_inbound(
                    connection,
                    message_id.to_owned(),
                    neha::time::Timestamp::now().as_microseconds(),
                )
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .begin_inbound(connection, message_id)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Marks one claimed external message as delivered.
    pub async fn mark_inbound(
        &self,
        connection: Id,
        message_id: &str,
        action: &str,
    ) -> Result<(), String> {
        match &self.inner {
            Inner::Missing => Ok(()),
            Inner::Sqlite(store) => store
                .mark_channel_inbound(
                    connection,
                    message_id.to_owned(),
                    action.to_owned(),
                    neha::time::Timestamp::now().as_microseconds(),
                )
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .mark_inbound(connection, message_id, action)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Forgets one routed-message receipt so a failed delivery retries.
    pub async fn unmark_inbound(&self, connection: Id, message_id: &str) -> Result<(), String> {
        match &self.inner {
            Inner::Missing => Ok(()),
            Inner::Sqlite(store) => store
                .unmark_channel_inbound(connection, message_id.to_owned())
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .unmark_inbound(connection, message_id)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Removes the routed-message records of one connection.
    pub async fn delete_inbound(&self, connection: Id) -> Result<(), String> {
        match &self.inner {
            Inner::Missing => Ok(()),
            Inner::Sqlite(store) => store
                .delete_channel_inbound(connection)
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .delete_inbound(connection)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Removes every Run origin of one connection.
    pub async fn delete_origins(&self, connection: Id) -> Result<u64, String> {
        match &self.inner {
            Inner::Missing => Ok(0),
            Inner::Sqlite(store) => store
                .delete_channel_run_origins(connection)
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .delete_origins(connection)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Removes one connection, its origins, markers, and sealed token together.
    pub async fn delete_connection_with_secret(&self, id: Id) -> Result<(), String> {
        match &self.inner {
            Inner::Missing => Ok(()),
            Inner::Sqlite(store) => {
                let name = match store.channel_connection(id).await {
                    Ok(Some(row)) => secret_name_for(&row.channel_kind, id),
                    _ => secret_name(id),
                };
                store
                    .delete_channel_connection_with_secret(id, name)
                    .await
                    .map_err(|error| error.to_string())
            }
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .delete_connection_with_secret(id)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// Opens one sealed channel token, when this Pod can reach the key.
    pub async fn secret(&self, name: &str) -> Result<Option<String>, SecretsError> {
        match &self.inner {
            Inner::Missing => Ok(None),
            Inner::Sqlite(store) => {
                let Some(local_root) = self.local_root.as_deref() else {
                    return Err(SecretsError::Store(
                        "a SQLite channel Space has no home".to_owned(),
                    ));
                };
                secrets::open_secret_read_only_at(
                    local_root,
                    Arc::clone(store),
                    name,
                    self.deployment,
                    self.kek.as_deref(),
                )
                .await
            }
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => {
                let scope = channel.space_id().to_string();
                let sealed = channel
                    .sealed_secrets(name)
                    .await
                    .map_err(|error| SecretsError::Store(error.to_string()))?;
                let Some(sealed_secret) = sealed.secret else {
                    return Ok(None);
                };
                let key = secrets::resolve_read_only_master_key(
                    self.deployment,
                    &scope,
                    sealed.master_key.as_deref(),
                    self.kek.as_deref(),
                    self.local_root.as_deref(),
                )?
                .ok_or(SecretsError::MissingMasterKey)?;
                secrets::open_auxiliary_secret(&scope, &key, name, &sealed_secret).map(Some)
            }
        }
    }

    /// Removes one sealed channel token.
    pub async fn delete_secret(&self, name: &str) -> Result<(), SecretsError> {
        match &self.inner {
            Inner::Missing => (),
            Inner::Sqlite(store) => store.delete_secret(name.to_owned()).await?,
            #[cfg(feature = "postgres")]
            Inner::Postgres(channel) => channel
                .delete_secret(name)
                .await
                .map_err(|error| SecretsError::Store(error.to_string()))?,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use neha::id::Id;

    use super::{InboundClaim, OfflineBackend, OfflineSpace};
    use crate::config::DeploymentMode;
    use crate::home::Home;
    use crate::secrets::Secrets;
    use neha_crypto::kek::{EnvKek, KekProvider};
    use neha_record_sql::store::Store;

    #[tokio::test]
    async fn offline_space_reads_enveloped_secret_with_preloaded_kek() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = Arc::new(Store::open(&home).await.unwrap());
        let space: Id = store.space_scope().parse().unwrap();
        let scope = store.space_scope().to_owned();
        let kek: Arc<dyn KekProvider> = Arc::new(EnvKek::from_bytes([0x5a_u8; 32]));
        let secrets = Secrets::load_with_kek(
            &home,
            store.backend(),
            scope,
            DeploymentMode::Standalone,
            Some(Arc::clone(&kek)),
        )
        .await
        .unwrap();
        let name = super::secret_name(Id::new());
        let sealed = secrets.seal_named(&name, b"channel-bot-token").unwrap();
        store.put_secret(name.clone(), sealed).await.unwrap();
        drop(secrets);
        Arc::try_unwrap(store)
            .unwrap_or_else(|_| panic!("store still shared"))
            .close()
            .await
            .unwrap();

        let offline = OfflineSpace::open_with_kek(
            OfflineBackend::Sqlite { home, space },
            DeploymentMode::Standalone,
            Some(kek),
        )
        .await
        .unwrap();
        assert_eq!(
            offline.secret(&name).await.unwrap().as_deref(),
            Some("channel-bot-token")
        );
    }

    #[tokio::test]
    async fn a_home_without_a_database_reads_as_no_connections() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::resolve(dir.path()).unwrap();
        let space = Id::new();
        assert!(!home.db_path().exists());

        let offline = OfflineSpace::open_with_kek(
            OfflineBackend::Sqlite {
                home: home.clone(),
                space,
            },
            DeploymentMode::Local,
            None,
        )
        .await
        .unwrap();

        // A cold Space cleanup reads an empty connection set, and every write
        // path answers "nothing to do" instead of opening a database.
        assert!(offline.connections().await.unwrap().is_empty());
        assert!(offline.connection(Id::new()).await.unwrap().is_none());
        assert!(
            !offline
                .claim_generation(Id::new(), 1, "pod-a", 60_000_000)
                .await
                .unwrap()
        );
        assert!(!offline.release_poll(Id::new(), "pod-a", 1).await.unwrap());
        assert_eq!(
            offline.begin_inbound(Id::new(), "message-1").await.unwrap(),
            InboundClaim::Finalized
        );
        assert!(!offline.inbound_seen(Id::new(), "message-1").await.unwrap());
        assert!(
            !offline
                .set_cursor(Id::new(), 1, "pod-a", "cursor")
                .await
                .unwrap()
        );
        assert!(!offline.resume_inbound(Id::new(), 1, 1_000).await.unwrap());
        assert!(
            !offline
                .set_status(Id::new(), 1, "paused", Some("rate limited"), Some(2_000))
                .await
                .unwrap()
        );
        offline
            .mark_inbound(Id::new(), "message-1", "routed")
            .await
            .unwrap();
        offline
            .unmark_inbound(Id::new(), "message-1")
            .await
            .unwrap();
        offline.delete_inbound(Id::new()).await.unwrap();
        assert_eq!(offline.delete_origins(Id::new()).await.unwrap(), 0);
        assert!(offline.secret("channel:missing").await.unwrap().is_none());
        offline.delete_secret("channel:missing").await.unwrap();
        offline
            .delete_connection_with_secret(Id::new())
            .await
            .unwrap();
        assert!(offline.disable_user(Id::new()).await.unwrap().is_empty());

        // Nothing above created the database (or even its directory).
        assert!(!home.db_path().exists());
        assert!(!home.root().join("db").exists());
    }

    #[tokio::test]
    async fn a_database_that_belongs_to_another_space_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = Store::open(&home).await.unwrap();
        store.close().await.unwrap();

        // The database records its own Space identity; opening it as another
        // Space must fail rather than read the wrong record.
        let error = OfflineSpace::open_with_kek(
            OfflineBackend::Sqlite {
                home,
                space: Id::new(),
            },
            DeploymentMode::Local,
            None,
        )
        .await
        .err()
        .expect("another Space's database is refused");
        assert!(error.contains("different Space"), "{error}");
    }

    #[tokio::test]
    async fn a_database_inspection_error_is_not_a_missing_database() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::resolve(dir.path()).unwrap();
        // A regular file where the database directory belongs makes
        // `metadata(db_path)` fail with ENOTDIR, not NotFound. The Space must
        // report the I/O failure instead of considering its channel state
        // permanently absent.
        std::fs::write(home.root().join("db"), b"not a directory").unwrap();

        let error = OfflineSpace::open_with_kek(
            OfflineBackend::Sqlite {
                home,
                space: Id::new(),
            },
            DeploymentMode::Local,
            None,
        )
        .await
        .err()
        .expect("an inspection error is not a missing database");
        assert!(error.contains("could not be inspected"), "{error}");
    }
}
