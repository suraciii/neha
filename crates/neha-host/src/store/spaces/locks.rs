//! Cross-Host Space locks and PostgreSQL cluster control hooks on
//! [`HostStore`].

use neha::id::Id;
#[cfg(feature = "postgres")]
use neha_sql::db::{DbExec, LockKey};

use crate::store::{
    HostError, HostMaintenanceLock, HostSpaceDirectoryLock, HostSpaceTransferLock, HostStore,
    StorePool,
};

impl HostStore {
    // -------------------------------------------------------------------------
    // Cross-Host locks & PostgreSQL cluster control hooks
    // -------------------------------------------------------------------------

    /// Returns the PostgreSQL control pool, when this deployment has one.
    #[cfg(feature = "postgres")]
    pub fn control_pool(&self) -> Option<sqlx::PgPool> {
        match &self.pool {
            StorePool::Sqlite(_) => None,
            StorePool::Postgres { control_pool, .. } => Some(control_pool.clone()),
        }
    }

    /// Takes the cross-process maintenance lease when the backend has one.
    pub async fn try_maintenance_lock(&self) -> Result<Option<HostMaintenanceLock>, HostError> {
        #[cfg(feature = "postgres")]
        {
            self.try_schema_maintenance_lock(LockKey::HostMaintenance)
                .await
        }
        #[cfg(not(feature = "postgres"))]
        {
            let StorePool::Sqlite(_) = &self.pool;
            Ok(Some(HostMaintenanceLock::Local))
        }
    }

    /// Takes the cross-process Push Relay maintenance lease when the backend
    /// has one. Uses a dedicated lock key so Push Relay cleanup never blocks
    /// Host maintenance rounds.
    pub async fn try_push_relay_maintenance_lock(
        &self,
    ) -> Result<Option<HostMaintenanceLock>, HostError> {
        #[cfg(feature = "postgres")]
        {
            self.try_schema_maintenance_lock(LockKey::PushRelayMaintenance)
                .await
        }
        #[cfg(not(feature = "postgres"))]
        {
            let StorePool::Sqlite(_) = &self.pool;
            Ok(Some(HostMaintenanceLock::Local))
        }
    }

    #[cfg(feature = "postgres")]
    async fn try_schema_maintenance_lock(
        &self,
        key: LockKey<'_>,
    ) -> Result<Option<HostMaintenanceLock>, HostError> {
        match &self.pool {
            StorePool::Sqlite(_) => Ok(Some(HostMaintenanceLock::Local)),
            StorePool::Postgres { control_pool, .. } => {
                let mut transaction = control_pool.begin().await?;
                let acquired = DbExec::Postgres {
                    conn: &mut transaction,
                    space_id: None,
                }
                .try_lock(key)
                .await?;
                if acquired {
                    Ok(Some(HostMaintenanceLock::Postgres {
                        _lease: transaction,
                    }))
                } else {
                    let _ = transaction.rollback().await;
                    Ok(None)
                }
            }
        }
    }

    /// Takes the cross-process maintenance lease for one compute pool.
    ///
    /// The default pool keeps the existing `(734_220_099, hashtext(schema))`
    /// lock key, so Pods of the previous release and this one stay mutually
    /// exclusive on the default pool. Every other pool adds its name to the
    /// hash input, so distinct pools run their maintenance concurrently.
    pub async fn try_pool_maintenance_lock(
        &self,
        compute_pool: &str,
    ) -> Result<Option<HostMaintenanceLock>, HostError> {
        match &self.pool {
            StorePool::Sqlite(_) => {
                let _ = compute_pool;
                Ok(Some(HostMaintenanceLock::Local))
            }
            #[cfg(feature = "postgres")]
            StorePool::Postgres { control_pool, .. } => {
                let mut transaction = control_pool.begin().await?;
                let acquired: bool = sqlx::query_scalar(
                    "SELECT pg_try_advisory_xact_lock(734_220_099, \
                       CASE WHEN $1 = $2 \
                            THEN hashtext(COALESCE(current_schema(), '')) \
                            ELSE hashtext(COALESCE(current_schema(), '') || ':' || $1) \
                       END)",
                )
                .bind(compute_pool)
                .bind(neha_host_api::store::default_compute_pool())
                .fetch_one(&mut *transaction)
                .await?;
                if acquired {
                    Ok(Some(HostMaintenanceLock::Postgres {
                        _lease: transaction,
                    }))
                } else {
                    let _ = transaction.rollback().await;
                    Ok(None)
                }
            }
        }
    }

    /// Serializes ownership transfers against Membership departures across Hosts.
    pub async fn lock_space_transfer(
        &self,
        space_id: Id,
    ) -> Result<HostSpaceTransferLock, HostError> {
        match &self.pool {
            StorePool::Sqlite(_) => {
                let _ = space_id;
                Ok(HostSpaceTransferLock::Local)
            }
            #[cfg(feature = "postgres")]
            StorePool::Postgres {
                directory_lock_pool,
                ..
            } => {
                let mut transaction = directory_lock_pool.begin().await?;
                let space_str = space_id.to_string();
                DbExec::Postgres {
                    conn: &mut transaction,
                    space_id: None,
                }
                .lock(LockKey::HostSpaceTransfer(&space_str))
                .await?;
                Ok(HostSpaceTransferLock::Postgres { transaction })
            }
        }
    }

    /// Upgrades a held transfer lock into a directory lock on the same
    /// database transaction without acquiring a second pool connection.
    pub async fn upgrade_transfer_to_directory_lock(
        &self,
        lock: HostSpaceTransferLock,
        space_id: Id,
    ) -> Result<HostSpaceDirectoryLock, HostError> {
        match (&self.pool, lock) {
            (StorePool::Sqlite(_), HostSpaceTransferLock::Local) => {
                let _ = space_id;
                Ok(HostSpaceDirectoryLock::Local)
            }
            #[cfg(feature = "postgres")]
            (StorePool::Postgres { .. }, HostSpaceTransferLock::Postgres { mut transaction }) => {
                let space_str = space_id.to_string();
                DbExec::Postgres {
                    conn: &mut transaction,
                    space_id: None,
                }
                .lock(LockKey::HostSpaceDirectory(&space_str))
                .await?;
                Ok(HostSpaceDirectoryLock::Postgres { transaction })
            }
            #[cfg(feature = "postgres")]
            _ => Err(HostError::Invalid(
                "the PostgreSQL transfer lock is unavailable".to_owned(),
            )),
        }
    }

    /// Serializes one Space's Record read and directory write across Hosts.
    pub async fn lock_space_directory(
        &self,
        space_id: Id,
    ) -> Result<HostSpaceDirectoryLock, HostError> {
        match &self.pool {
            StorePool::Sqlite(_) => {
                let _ = space_id;
                Ok(HostSpaceDirectoryLock::Local)
            }
            #[cfg(feature = "postgres")]
            StorePool::Postgres {
                directory_lock_pool,
                ..
            } => {
                // The business and control pools may both be at their two-connection
                // minimum. Keep ordering leases on a dedicated pool so cold provisioning
                // can still use the control pool for its temporary node registration.
                let mut transaction = directory_lock_pool.begin().await?;
                let space_str = space_id.to_string();
                DbExec::Postgres {
                    conn: &mut transaction,
                    space_id: None,
                }
                .lock(LockKey::HostSpaceDirectory(&space_str))
                .await?;
                Ok(HostSpaceDirectoryLock::Postgres { transaction })
            }
        }
    }

    /// Acquires a cross-Host lifecycle-change advisory lock on the dedicated
    /// directory lock pool.
    ///
    /// The transaction holds the lock until the caller's change ends. Keeping
    /// it off the business pool keeps a nested directory read from starving
    /// the business connections of a two-connection deployment.
    #[cfg(feature = "postgres")]
    pub(crate) async fn lock_lifecycle_change(
        &self,
        namespace: i32,
        key: &str,
    ) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, HostError> {
        match &self.pool {
            StorePool::Sqlite(_) => Err(HostError::Invalid(
                "lifecycle change locks need PostgreSQL".to_owned(),
            )),
            StorePool::Postgres {
                directory_lock_pool,
                ..
            } => {
                let mut transaction = directory_lock_pool.begin().await?;
                sqlx::query("SELECT pg_advisory_xact_lock($1, hashtext($2))")
                    .bind(namespace)
                    .bind(key)
                    .execute(&mut *transaction)
                    .await?;
                Ok(transaction)
            }
        }
    }
}
