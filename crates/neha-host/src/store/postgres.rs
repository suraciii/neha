//! PostgreSQL pool ownership and schema admission for the Host store.

use std::sync::RwLock;
use std::time::Duration;

use super::sessions::TouchCache;
use super::{HostError, HostStore, SCHEMA_VERSION, StorePool};

/// Verifies the Host schema baseline version bounds before opening a store.
///
/// The Deployment startup path additionally verifies the joint Space + Host
/// schema; this Host-only admission keeps standalone recovery commands from
/// opening a database written by an incompatible build.
async fn verify_host_schema_version(control_pool: &sqlx::PgPool) -> Result<i64, HostError> {
    let (found, minimum): (i64, Option<i64>) =
        sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
            .fetch_one(control_pool)
            .await?;
    let current = SCHEMA_VERSION;
    let oldest = current - 2;
    if found > current {
        return Err(HostError::Invalid(format!(
            "host_schema schema version {found} is newer than this build supports ({current})"
        )));
    }
    if found < oldest {
        return Err(HostError::Invalid(format!(
            "host_schema schema version {found} is older than {oldest}; restore a supported backup or migrate it offline"
        )));
    }
    match minimum {
        Some(minimum) if minimum <= current => {}
        Some(minimum) => {
            return Err(HostError::Invalid(format!(
                "host_schema requires reader version {minimum}, newer than this build supports ({current})"
            )));
        }
        None if found < current => {
            return Err(HostError::Invalid(format!(
                "host_schema schema version {found} has no minimum reader version; restore a supported baseline or run owner-side schema setup"
            )));
        }
        None => {}
    }
    Ok(found)
}

/// Builds the dedicated directory lock pool with bounded acquisition and
/// connection lifetimes.
async fn directory_lock_pool_with(
    options: sqlx::postgres::PgConnectOptions,
    max_connections: u32,
) -> Result<sqlx::PgPool, sqlx::Error> {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .idle_timeout(Duration::from_secs(60))
        .max_lifetime(Duration::from_secs(600))
        .connect_with(options)
        .await
}

impl HostStore {
    /// Returns the PostgreSQL control pool, when this deployment has one.
    pub fn control_pool(&self) -> Option<sqlx::PgPool> {
        match &self.pool {
            StorePool::Sqlite(_) => None,
            StorePool::Postgres { control_pool, .. } => Some(control_pool.clone()),
        }
    }

    /// Acquires a cross-Host lifecycle-change advisory lock on the dedicated
    /// directory lock pool.
    ///
    /// The transaction holds the lock until the caller's change ends. Keeping
    /// it off the business pool keeps a nested directory read from starving
    /// the business connections of a two-connection deployment.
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

    /// Opens the deployment tables in the process-wide PostgreSQL pool.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn open_postgres(pool: sqlx::PgPool) -> Result<Self, HostError> {
        let control_pool = neha_sql::postgres::control_pool_from(&pool)
            .await
            .map_err(|error| HostError::Invalid(error.to_string()))?;
        Self::open_postgres_with_control(pool, control_pool).await
    }

    /// Opens the deployment tables with an isolated control pool.
    pub async fn open_postgres_with_control(
        pool: sqlx::PgPool,
        control_pool: sqlx::PgPool,
    ) -> Result<Self, HostError> {
        let schema_version = verify_host_schema_version(&control_pool).await?;
        // Tests open several Hosts and Pods in one process; sixteen idle lock
        // connections per Host multiplied across fixtures and exhausted the
        // shared PostgreSQL server. Production keeps its full pool.
        let directory_lock_connections = if cfg!(any(test, feature = "test-support")) {
            4
        } else {
            16
        };
        let directory_lock_pool = directory_lock_pool_with(
            control_pool.connect_options().as_ref().clone(),
            directory_lock_connections,
        )
        .await?;
        Ok(Self {
            pool: StorePool::Postgres {
                pool,
                control_pool,
                directory_lock_pool,
            },
            subject_key: RwLock::new(None),
            schema_version,
            touch_cache: std::sync::Mutex::new(TouchCache::default()),
            #[cfg(any(test, feature = "test-support"))]
            read_count: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// Replaces the directory lock pool with one of the given size for tests
    /// proving that nested locks cannot exhaust a small pool.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn set_directory_lock_pool_size_for_test(
        &mut self,
        max_connections: u32,
    ) -> Result<(), HostError> {
        let StorePool::Postgres {
            directory_lock_pool,
            ..
        } = &mut self.pool
        else {
            return Ok(());
        };
        let options = directory_lock_pool.connect_options().as_ref().clone();
        *directory_lock_pool = directory_lock_pool_with(options, max_connections).await?;
        Ok(())
    }

    /// Replaces the active PostgreSQL pool for a connection-failure test.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_pool_for_test(&mut self, pool: sqlx::PgPool) {
        match &mut self.pool {
            StorePool::Postgres { pool: current, .. } => *current = pool,
            StorePool::Sqlite(_) => unreachable!("the PostgreSQL login test requires PostgreSQL"),
        }
    }

    /// Opens a PostgreSQL deployment by URL for an offline recovery command.
    pub async fn open_postgres_url(url: &str) -> Result<Self, HostError> {
        let pool = neha_sql::postgres::build_pool(url, None)
            .await
            .map_err(|error| HostError::Invalid(error.to_string()))?;
        let control = neha_sql::postgres::control_pool_from(&pool)
            .await
            .map_err(|error| HostError::Invalid(error.to_string()))?;
        Self::open_postgres_with_control(pool, control).await
    }
}
