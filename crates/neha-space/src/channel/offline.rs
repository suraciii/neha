//! Offline Space access for the process-level channel manager.
//!
//! The manager reconciles the whole deployment, so it reads and writes the
//! channel rows of Spaces this process may never open. It must not touch a
//! Space's Record lease: a scanner that claimed the Space writer would steal
//! the Space from its Owner, and a warm Space's lease is not the manager's to
//! take. A PostgreSQL Space therefore exposes only the auxiliary channel
//! tables and the sealed secret rows here, while a SQLite Space uses its
//! ordinary Record handle, whose single-process writer needs no lease.

use std::sync::Arc;

use neha::id::Id;

use super::secret_name;

use crate::config::DeploymentMode;
#[cfg(feature = "postgres")]
use crate::db::ScopedPgTx;
use crate::home::Home;
use crate::kek::KekProvider;
use crate::secrets::{self, SecretsError};
use crate::store::{Store, StoredChannelConnection};

/// One Space's storage, as the channel manager opens it.
pub enum OfflineBackend {
    /// A Local or Standalone Space kept in its own SQLite database.
    Sqlite {
        /// The Space home that owns the database.
        home: Home,
    },
    /// A PostgreSQL Space shared by the deployment.
    #[cfg(feature = "postgres")]
    Postgres {
        /// The Space home; a Standalone deployment may hold its master key here.
        home: Home,
        /// The business pool that holds the Space Record.
        pool: sqlx::PgPool,
        /// The Space whose auxiliary rows this opens.
        space: Id,
    },
}

/// One Space's channel state opened without a Space runtime or writer lease.
pub struct OfflineSpace {
    inner: Inner,
    home: Home,
    deployment: DeploymentMode,
    kek: Option<Arc<dyn KekProvider>>,
}

enum Inner {
    Sqlite(Arc<Store>),
    #[cfg(feature = "postgres")]
    Postgres {
        pool: sqlx::PgPool,
        space: Id,
    },
}

impl OfflineSpace {
    /// Opens one Space's channel state, reading deployment mode and KEK once
    /// from the environment.
    pub async fn open(backend: OfflineBackend) -> Result<Self, String> {
        let deployment = DeploymentMode::from_env().map_err(|error| error.to_string())?;
        let kek = match (&backend, deployment) {
            #[cfg(feature = "postgres")]
            (OfflineBackend::Postgres { .. }, _) => {
                crate::kek::from_env().map_err(|error| error.to_string())?
            }
            (_, DeploymentMode::Local) => None,
            _ => crate::kek::from_env().map_err(|error| error.to_string())?,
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
            OfflineBackend::Sqlite { home } => {
                let store = Store::open(&home)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(Self {
                    inner: Inner::Sqlite(Arc::new(store)),
                    home,
                    deployment,
                    kek,
                })
            }
            #[cfg(feature = "postgres")]
            OfflineBackend::Postgres { home, pool, space } => Ok(Self {
                inner: Inner::Postgres { pool, space },
                home,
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
            Inner::Sqlite(store) => store
                .channel_connections()
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres { pool, space } => {
                let mut tx = ScopedPgTx::begin_read(pool, *space)
                    .await
                    .map_err(|error| error.to_string())?;
                let rows = crate::store::channel::channel_connections(&mut tx.exec())
                    .await
                    .map_err(|error| error.to_string())?;
                tx.commit().await.map_err(|error| error.to_string())?;
                Ok(rows)
            }
        }
    }

    /// Claims the poller lease for one connection.
    pub async fn claim(&self, id: Id, pod_id: &str, lease_us: i64) -> Result<bool, String> {
        match &self.inner {
            Inner::Sqlite(store) => store
                .claim_channel_connection(id, pod_id, lease_us)
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres { pool, space } => {
                let mut tx = ScopedPgTx::begin_space_tx(pool, *space)
                    .await
                    .map_err(|error| error.to_string())?;
                let claimed = crate::store::channel::claim_channel_connection(
                    &mut tx.exec(),
                    id,
                    pod_id,
                    lease_us,
                )
                .await
                .map_err(|error| error.to_string())?;
                tx.commit().await.map_err(|error| error.to_string())?;
                Ok(claimed)
            }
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
            Inner::Sqlite(store) => store
                .update_channel_cursor(id, generation, pod_id.to_owned(), cursor.to_owned())
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres { pool, space } => {
                let mut tx = ScopedPgTx::begin_space_tx(pool, *space)
                    .await
                    .map_err(|error| error.to_string())?;
                let updated = crate::store::channel::update_channel_cursor(
                    &mut tx.exec(),
                    id,
                    generation,
                    pod_id,
                    cursor,
                )
                .await
                .map_err(|error| error.to_string())?;
                tx.commit().await.map_err(|error| error.to_string())?;
                Ok(updated)
            }
        }
    }

    /// Resumes one connection only when its pause has expired.
    pub async fn resume_inbound(&self, id: Id, generation: i64, now: i64) -> Result<bool, String> {
        match &self.inner {
            Inner::Sqlite(store) => store
                .resume_channel_inbound(id, generation, now)
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres { pool, space } => {
                let mut tx = ScopedPgTx::begin_space_tx(pool, *space)
                    .await
                    .map_err(|error| error.to_string())?;
                let resumed = crate::store::channel::resume_channel_inbound(
                    &mut tx.exec(),
                    id,
                    generation,
                    now,
                )
                .await
                .map_err(|error| error.to_string())?;
                tx.commit().await.map_err(|error| error.to_string())?;
                Ok(resumed)
            }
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
            Inner::Postgres { pool, space } => {
                let mut tx = ScopedPgTx::begin_space_tx(pool, *space)
                    .await
                    .map_err(|error| error.to_string())?;
                let updated = crate::store::channel::update_channel_status(
                    &mut tx.exec(),
                    id,
                    generation,
                    status,
                    last_error,
                    paused_until,
                )
                .await
                .map_err(|error| error.to_string())?;
                tx.commit().await.map_err(|error| error.to_string())?;
                Ok(updated)
            }
        }
    }

    /// Removes every connection of one Space-local User and returns their ids.
    pub async fn disable_user(&self, user: Id) -> Result<Vec<Id>, String> {
        match &self.inner {
            Inner::Sqlite(store) => store
                .disable_channel_connections_for_user(user)
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres { pool, space } => {
                let mut tx = ScopedPgTx::begin_space_tx(pool, *space)
                    .await
                    .map_err(|error| error.to_string())?;
                let ids = crate::store::channel::disable_channel_connections_for_user(
                    &mut tx.exec(),
                    user,
                )
                .await
                .map_err(|error| error.to_string())?;
                tx.commit().await.map_err(|error| error.to_string())?;
                Ok(ids)
            }
        }
    }

    /// Reports whether one external message was already routed.
    pub async fn inbound_seen(&self, connection: Id, message_id: &str) -> Result<bool, String> {
        match &self.inner {
            Inner::Sqlite(store) => store
                .channel_inbound_seen(connection, message_id.to_owned())
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres { pool, space } => {
                let mut tx = ScopedPgTx::begin_read(pool, *space)
                    .await
                    .map_err(|error| error.to_string())?;
                let seen = crate::store::channel::channel_inbound_seen(
                    &mut tx.exec(),
                    connection,
                    message_id,
                )
                .await
                .map_err(|error| error.to_string())?;
                tx.commit().await.map_err(|error| error.to_string())?;
                Ok(seen)
            }
        }
    }

    /// Claims one external message for delivery; false means it was claimed.
    pub async fn begin_inbound(&self, connection: Id, message_id: &str) -> Result<bool, String> {
        match &self.inner {
            Inner::Sqlite(store) => store
                .begin_channel_inbound(
                    connection,
                    message_id.to_owned(),
                    neha::time::Timestamp::now().as_microseconds(),
                )
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres { pool, space } => {
                let mut tx = ScopedPgTx::begin_space_tx(pool, *space)
                    .await
                    .map_err(|error| error.to_string())?;
                let claimed = crate::store::channel::begin_channel_inbound(
                    &mut tx.exec(),
                    connection,
                    message_id,
                    neha::time::Timestamp::now().as_microseconds(),
                )
                .await
                .map_err(|error| error.to_string())?;
                tx.commit().await.map_err(|error| error.to_string())?;
                Ok(claimed)
            }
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
            Inner::Postgres { pool, space } => {
                let mut tx = ScopedPgTx::begin_space_tx(pool, *space)
                    .await
                    .map_err(|error| error.to_string())?;
                crate::store::channel::mark_channel_inbound(
                    &mut tx.exec(),
                    connection,
                    message_id,
                    action,
                    neha::time::Timestamp::now().as_microseconds(),
                )
                .await
                .map_err(|error| error.to_string())?;
                tx.commit().await.map_err(|error| error.to_string())?;
                Ok(())
            }
        }
    }

    /// Forgets one routed-message receipt so a failed delivery retries.
    pub async fn unmark_inbound(&self, connection: Id, message_id: &str) -> Result<(), String> {
        match &self.inner {
            Inner::Sqlite(store) => store
                .unmark_channel_inbound(connection, message_id.to_owned())
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres { pool, space } => {
                let mut tx = ScopedPgTx::begin_space_tx(pool, *space)
                    .await
                    .map_err(|error| error.to_string())?;
                crate::store::channel::unmark_channel_inbound(
                    &mut tx.exec(),
                    connection,
                    message_id,
                )
                .await
                .map_err(|error| error.to_string())?;
                tx.commit().await.map_err(|error| error.to_string())?;
                Ok(())
            }
        }
    }

    /// Removes the routed-message records of one connection.
    pub async fn delete_inbound(&self, connection: Id) -> Result<(), String> {
        match &self.inner {
            Inner::Sqlite(store) => store
                .delete_channel_inbound(connection)
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres { pool, space } => {
                let mut tx = ScopedPgTx::begin_space_tx(pool, *space)
                    .await
                    .map_err(|error| error.to_string())?;
                crate::store::channel::delete_channel_inbound(&mut tx.exec(), connection)
                    .await
                    .map_err(|error| error.to_string())?;
                tx.commit().await.map_err(|error| error.to_string())?;
                Ok(())
            }
        }
    }

    /// Removes every Run origin of one connection.
    pub async fn delete_origins(&self, connection: Id) -> Result<u64, String> {
        match &self.inner {
            Inner::Sqlite(store) => store
                .delete_channel_run_origins(connection)
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres { pool, space } => {
                let mut tx = ScopedPgTx::begin_space_tx(pool, *space)
                    .await
                    .map_err(|error| error.to_string())?;
                let deleted =
                    crate::store::channel::delete_channel_run_origins(&mut tx.exec(), connection)
                        .await
                        .map_err(|error| error.to_string())?;
                tx.commit().await.map_err(|error| error.to_string())?;
                Ok(deleted)
            }
        }
    }

    /// Disables one connection, removes its token and associated rows together.
    pub async fn disable_connection_with_secret(&self, id: Id) -> Result<bool, String> {
        match &self.inner {
            Inner::Sqlite(store) => store
                .disable_channel_connection_with_secret(id, secret_name(id))
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres { pool, space } => {
                let mut tx = ScopedPgTx::begin_space_tx(pool, *space)
                    .await
                    .map_err(|error| error.to_string())?;
                let disabled = crate::store::channel::disable_channel_connection_with_secret(
                    &mut tx.exec(),
                    id,
                    &secret_name(id),
                )
                .await
                .map_err(|error| error.to_string())?;
                tx.commit().await.map_err(|error| error.to_string())?;
                Ok(disabled)
            }
        }
    }

    /// Removes one connection, its origins, markers, and sealed token together.
    pub async fn delete_connection_with_secret(&self, id: Id) -> Result<(), String> {
        match &self.inner {
            Inner::Sqlite(store) => store
                .delete_channel_connection_with_secret(id, secret_name(id))
                .await
                .map_err(|error| error.to_string()),
            #[cfg(feature = "postgres")]
            Inner::Postgres { pool, space } => {
                let mut tx = ScopedPgTx::begin_space_tx(pool, *space)
                    .await
                    .map_err(|error| error.to_string())?;
                crate::store::channel::delete_channel_connection_with_secret(
                    &mut tx.exec(),
                    id,
                    &secret_name(id),
                )
                .await
                .map_err(|error| error.to_string())?;
                tx.commit().await.map_err(|error| error.to_string())?;
                Ok(())
            }
        }
    }

    /// Opens one sealed channel token, when this Pod can reach the key.
    pub async fn secret(&self, name: &str) -> Result<Option<String>, SecretsError> {
        match &self.inner {
            Inner::Sqlite(store) => {
                secrets::open_secret_read_only_with_kek(
                    &self.home,
                    Arc::clone(store),
                    name,
                    self.deployment,
                    self.kek.as_deref(),
                )
                .await
            }
            #[cfg(feature = "postgres")]
            Inner::Postgres { pool, space } => {
                let scope = space.to_string();
                let mut tx = ScopedPgTx::begin_read(pool, *space)
                    .await
                    .map_err(|error| SecretsError::Store(error.to_string()))?;
                let sealed_master = crate::store::aux::master_key(&mut tx.exec(), &scope)
                    .await
                    .map_err(|error| SecretsError::Store(error.to_string()))?;
                let sealed_secret = crate::store::aux::secret(&mut tx.exec(), name)
                    .await
                    .map_err(|error| SecretsError::Store(error.to_string()))?;
                tx.commit()
                    .await
                    .map_err(|error| SecretsError::Store(error.to_string()))?;
                let key = match sealed_master {
                    Some(sealed) => match secrets::open_enveloped_master_key_with_kek(
                        &scope,
                        &sealed,
                        self.kek.as_deref(),
                    )? {
                        Some(key) => key,
                        None => secrets::existing_master_key(&self.home)?
                            .ok_or(SecretsError::MissingMasterKey)?,
                    },
                    None => secrets::existing_master_key(&self.home)?
                        .ok_or(SecretsError::MissingMasterKey)?,
                };
                let Some(sealed) = sealed_secret else {
                    return Ok(None);
                };
                secrets::open_auxiliary_secret(&scope, &key, name, &sealed).map(Some)
            }
        }
    }

    /// Removes one sealed channel token.
    pub async fn delete_secret(&self, name: &str) -> Result<(), SecretsError> {
        match &self.inner {
            Inner::Sqlite(store) => store.delete_secret(name.to_owned()).await?,
            #[cfg(feature = "postgres")]
            Inner::Postgres { pool, space } => {
                let mut tx = ScopedPgTx::begin_space_tx(pool, *space)
                    .await
                    .map_err(|error| SecretsError::Store(error.to_string()))?;
                crate::store::aux::delete_secret(&mut tx.exec(), name)
                    .await
                    .map_err(|error| SecretsError::Store(error.to_string()))?;
                tx.commit()
                    .await
                    .map_err(|error| SecretsError::Store(error.to_string()))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use neha::id::Id;

    use super::{OfflineBackend, OfflineSpace};
    use crate::config::DeploymentMode;
    use crate::home::Home;
    use crate::kek::{EnvKek, KekProvider};
    use crate::secrets::Secrets;
    use crate::store::Store;

    #[tokio::test]
    async fn offline_space_reads_enveloped_secret_with_preloaded_kek() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = Arc::new(Store::open(&home).await.unwrap());
        let scope = store.space_scope().to_owned();
        let kek: Arc<dyn KekProvider> = Arc::new(EnvKek::from_bytes([0x5a_u8; 32]));
        let secrets = Secrets::load_with_kek(
            &home,
            Arc::clone(&store),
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
            OfflineBackend::Sqlite { home },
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
}
