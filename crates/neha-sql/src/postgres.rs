//! Optional PostgreSQL support shared by every SQL-backed crate.
//!
//! One process shares a business pool and an isolated control pool for a
//! database URL. Scoped queries carry an explicit `space_id` predicate and set
//! a transaction-local GUC for the forced row-level-security policy. Neither
//! mechanism uses session state, so PgBouncer transaction pooling can reuse any
//! connection.
//!
//! This module owns no schema: callers initialize their own schemas and pass
//! enforceable role, table, and privilege names through these primitives.

use std::collections::HashMap;
#[cfg(any(test, feature = "test-support"))]
use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};
use std::time::Duration;

use neha::id::Id;
use neha::schema::SchemaError;
#[cfg(any(test, feature = "test-support"))]
use sqlx::Connection;
use sqlx::postgres::{PgConnectOptions, PgConnection, PgPool, PgPoolOptions};
use thiserror::Error;

/// Re-export of the shared SQL error → schema error mapping.
pub use crate::db::schema_database;

#[cfg(any(test, feature = "test-support"))]
use futures_util::future::BoxFuture;

/// PostgreSQL pool or configuration operation failed.
#[derive(Debug, Error)]
pub enum PgError {
    /// The pool or a query failed.
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    /// An environment value is invalid.
    #[error("{0}")]
    Config(String),
}

static POOLS: LazyLock<Mutex<HashMap<String, Arc<PgPool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static CONTROL_POOLS: LazyLock<Mutex<HashMap<String, Arc<PgPool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static HEARTBEAT_POOLS: LazyLock<Mutex<HashMap<String, Arc<PgPool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static SPACE_SEMAPHORES: LazyLock<SpaceSemaphoreRegistry> =
    LazyLock::new(SpaceSemaphoreRegistry::new);

struct SpaceSemaphoreRegistry {
    semaphores: Mutex<HashMap<Id, Weak<tokio::sync::Semaphore>>>,
    configured_pool_max: AtomicU32,
}

impl SpaceSemaphoreRegistry {
    fn new() -> Self {
        Self {
            semaphores: Mutex::new(HashMap::new()),
            configured_pool_max: AtomicU32::new(0),
        }
    }

    fn set_pool_max_connections(&self, max_connections: u32) {
        self.configured_pool_max
            .store(max_connections, Ordering::Relaxed);
    }

    fn configured_pool_max(&self) -> u32 {
        self.configured_pool_max.load(Ordering::Relaxed)
    }

    fn permits(&self, fallback_pool_max: u32, configured_override: Option<usize>) -> usize {
        let configured = self.configured_pool_max();
        let max_connections = if configured > 0 {
            configured
        } else {
            fallback_pool_max
        };
        space_semaphore_permits_for(max_connections, configured_override)
    }

    fn get(
        &self,
        space_id: Id,
        fallback_pool_max: u32,
        configured_override: Option<usize>,
    ) -> Arc<tokio::sync::Semaphore> {
        let mut semaphores = self.semaphores.lock().expect("Space semaphore registry");
        if let Some(existing) = semaphores.get(&space_id).and_then(Weak::upgrade) {
            return existing;
        }
        semaphores.retain(|_, weak| weak.strong_count() > 0);
        let semaphore = Arc::new(tokio::sync::Semaphore::new(
            self.permits(fallback_pool_max, configured_override),
        ));
        semaphores.insert(space_id, Arc::downgrade(&semaphore));
        semaphore
    }
}

/// How long a runtime business query waits for a connection.
const RUNTIME_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a control query waits for a connection.
const CONTROL_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);
/// The connection budget of the control pool shared by background scans,
/// leases, maintenance locks, and heartbeats.
pub const CONTROL_POOL_MAX_CONNECTIONS: u32 = 4;
/// How long a heartbeat query waits for its dedicated connection.
const HEARTBEAT_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long an idle runtime connection stays pooled before the pool retires it.
const RUNTIME_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a runtime connection may live before the pool replaces it.
const RUNTIME_MAX_LIFETIME: Duration = Duration::from_secs(600);
/// Transaction-local statement timeout for scoped Space transactions.
///
/// It is set through `set_space_config` instead of a startup `options`
/// parameter so pooled connections stay compatible with PgBouncer transaction
/// pooling, which rejects the `options` startup parameter.
pub(crate) const SPACE_STATEMENT_TIMEOUT_MS: u32 = 30_000;

/// The default per-Space fairness permit count for a pool size.
///
/// Half the pool stays available to other Spaces and bookkeeping, and even a
/// two-connection pool keeps one permit for the Space.
fn default_space_semaphore_permits(max_connections: u32) -> usize {
    (max_connections / 2).max(1) as usize
}

/// The largest a Space's permit count may be, keeping one connection for the
/// rest of the process.
fn max_space_semaphore_permits(max_connections: u32) -> usize {
    max_connections.saturating_sub(1).max(1) as usize
}

/// Parses the optional `NEHA_PG_SPACE_MAX_CONCURRENCY` override leniently.
fn parse_space_semaphore_override(configured: Option<&str>) -> Option<usize> {
    configured
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|permits| *permits > 0)
}

/// Clamps a parsed override to the pool-derived permit range.
fn space_semaphore_permits_for(max_connections: u32, configured: Option<usize>) -> usize {
    let ceiling = max_space_semaphore_permits(max_connections);
    configured
        .map(|permits| permits.clamp(1, ceiling))
        .unwrap_or_else(|| default_space_semaphore_permits(max_connections).min(ceiling))
}

/// Parses `NEHA_PG_SPACE_MAX_CONCURRENCY` once per process.
fn configured_space_semaphore_permits() -> Option<usize> {
    static CONFIGURED: OnceLock<Option<usize>> = OnceLock::new();
    *CONFIGURED.get_or_init(|| {
        let value = std::env::var("NEHA_PG_SPACE_MAX_CONCURRENCY").ok();
        parse_space_semaphore_override(value.as_deref())
    })
}

/// Returns the process-wide fairness permit for one Space id.
pub fn space_semaphore(space_id: Id) -> Arc<tokio::sync::Semaphore> {
    SPACE_SEMAPHORES.get(
        space_id,
        pool_max_connections(),
        configured_space_semaphore_permits(),
    )
}

/// The default number of connections in a PostgreSQL pool.
pub const DEFAULT_POOL_MAX_CONNECTIONS: u32 = 10;

/// Returns the configured PostgreSQL pool size.
pub fn pool_max_connections() -> u32 {
    std::env::var("NEHA_PG_MAX_CONNECTIONS")
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_POOL_MAX_CONNECTIONS)
}

/// The database selected for this process.
pub enum Database {
    /// The default local SQLite database.
    Sqlite,
    /// The process-wide business and control PostgreSQL pools.
    Postgres(Arc<PgPools>),
}

/// Physically separated business and control-plane connection pools.
pub struct PgPools {
    /// The pool used by foreground queries.
    pub business: Arc<PgPool>,
    /// The four-connection pool used by background scans, leases, and maintenance locks.
    pub control: Arc<PgPool>,
    /// The dedicated pool the Pod heartbeat uses so maintenance cannot starve it.
    pub heartbeat: Arc<PgPool>,
}

/// Refuses roles that can bypass the row-level-security isolation boundary.
pub async fn verify_runtime_role(pool: &PgPool) -> Result<(), PgError> {
    let (superuser, bypass): (bool, bool) =
        sqlx::query_as("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user")
            .fetch_one(pool)
            .await?;
    if superuser || bypass {
        return Err(PgError::Config(
            "the PostgreSQL runtime role must not be a superuser or have BYPASSRLS".to_owned(),
        ));
    }
    let owned: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pg_tables \
         WHERE schemaname = current_schema() AND tableowner = current_user)",
    )
    .fetch_one(pool)
    .await?;
    if owned {
        return Err(PgError::Config(
            "the PostgreSQL runtime role must not own Neha tables; use NEHA_PG_INIT_DATABASE_URL for schema setup".to_owned(),
        ));
    }
    let tables: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM pg_tables WHERE schemaname = current_schema()")
            .fetch_one(pool)
            .await?;
    if tables == 0 {
        return Err(PgError::Config(
            "the PostgreSQL schema is not initialized; set NEHA_PG_INIT_DATABASE_URL to an owner role".to_owned(),
        ));
    }
    Ok(())
}

/// Returns the one pool used by every backend for this URL.
pub async fn shared_pool(url: &str) -> Result<Arc<PgPool>, PgError> {
    if let Some(pool) = POOLS.lock().expect("PostgreSQL pool registry").get(url) {
        return Ok(Arc::clone(pool));
    }
    let max_connections = max_connections_from_env()?;
    let statement_cache_capacity = statement_cache_from_env()?;
    shared_pool_with(url, max_connections, statement_cache_capacity).await
}

async fn shared_pool_with(
    url: &str,
    max_connections: u32,
    statement_cache: usize,
) -> Result<Arc<PgPool>, PgError> {
    if let Some(pool) = POOLS.lock().expect("PostgreSQL pool registry").get(url) {
        return Ok(Arc::clone(pool));
    }
    let options = url
        .parse::<PgConnectOptions>()?
        .statement_cache_capacity(statement_cache);
    let pool =
        Arc::new(build_runtime_pool(options, max_connections, RUNTIME_ACQUIRE_TIMEOUT).await?);
    let mut pools = POOLS.lock().expect("PostgreSQL pool registry");
    let pool = match pools.entry(url.to_owned()) {
        std::collections::hash_map::Entry::Occupied(entry) => Arc::clone(entry.get()),
        std::collections::hash_map::Entry::Vacant(entry) => {
            SPACE_SEMAPHORES.set_pool_max_connections(max_connections);
            Arc::clone(entry.insert(pool))
        }
    };
    Ok(pool)
}

/// Returns the process-wide business and control pools for a URL.
pub async fn shared_pools_with(
    url: &str,
    max_connections: u32,
    statement_cache: usize,
) -> Result<Arc<PgPools>, PgError> {
    let business = shared_pool_with(url, max_connections, statement_cache).await?;
    shared_pools_for_business(url, business).await
}

async fn shared_pools_for_business(
    url: &str,
    business: Arc<PgPool>,
) -> Result<Arc<PgPools>, PgError> {
    let control = {
        let pools = CONTROL_POOLS
            .lock()
            .expect("PostgreSQL control pool registry");
        pools.get(url).cloned()
    };
    let control = if let Some(pool) = control {
        pool
    } else {
        let pool = Arc::new(control_pool_from(&business).await?);
        CONTROL_POOLS
            .lock()
            .expect("PostgreSQL control pool registry")
            .insert(url.to_owned(), Arc::clone(&pool));
        pool
    };
    let heartbeat = {
        let pools = HEARTBEAT_POOLS
            .lock()
            .expect("PostgreSQL heartbeat pool registry");
        pools.get(url).cloned()
    };
    let heartbeat = if let Some(pool) = heartbeat {
        pool
    } else {
        let pool = Arc::new(heartbeat_pool_from(&business).await?);
        HEARTBEAT_POOLS
            .lock()
            .expect("PostgreSQL heartbeat pool registry")
            .entry(url.to_owned())
            .or_insert(pool)
            .clone()
    };
    Ok(Arc::new(PgPools {
        business,
        control,
        heartbeat,
    }))
}

/// Builds the four-connection control pool with the same endpoint and session options.
pub async fn control_pool_from(pool: &PgPool) -> Result<PgPool, PgError> {
    build_runtime_pool(
        pool.connect_options().as_ref().clone(),
        CONTROL_POOL_MAX_CONNECTIONS,
        CONTROL_ACQUIRE_TIMEOUT,
    )
    .await
}

/// Builds the dedicated Pod-heartbeat pool with the same endpoint and session
/// options.
///
/// The heartbeat owns this pool alone, so a saturated control pool (for
/// example while `maintenance_round` holds its locks) can never starve the Pod
/// heartbeat and trigger a false self-fence.
pub async fn heartbeat_pool_from(pool: &PgPool) -> Result<PgPool, PgError> {
    build_runtime_pool(
        pool.connect_options().as_ref().clone(),
        2,
        HEARTBEAT_ACQUIRE_TIMEOUT,
    )
    .await
}

/// Builds a runtime pool with bounded acquisition and a bounded connection
/// lifetime.
///
/// No `statement_timeout` startup option is sent: server-side statement
/// timeouts are set transaction-locally through `set_space_config` (and every
/// heartbeat/control/drain step is also bounded by client timeouts), keeping
/// the pool compatible with PgBouncer transaction pooling.
async fn build_runtime_pool(
    options: PgConnectOptions,
    max_connections: u32,
    acquire_timeout: Duration,
) -> Result<PgPool, PgError> {
    validate_max_connections(max_connections)?;
    Ok(PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(acquire_timeout)
        .idle_timeout(RUNTIME_IDLE_TIMEOUT)
        .max_lifetime(RUNTIME_MAX_LIFETIME)
        .connect_with(options)
        .await?)
}

/// Builds a PostgreSQL pool from `NEHA_PG_MAX_CONNECTIONS` and
/// `NEHA_PG_STATEMENT_CACHE`.
pub async fn build_pool(url: &str, options: Option<PgConnectOptions>) -> Result<PgPool, PgError> {
    let max_connections = max_connections_from_env()?;
    let statement_cache_capacity = statement_cache_from_env()?;
    build_pool_with(url, options, max_connections, statement_cache_capacity).await
}

/// Reads `NEHA_PG_MAX_CONNECTIONS`, defaulting to the shared pool size.
fn max_connections_from_env() -> Result<u32, PgError> {
    Ok(match std::env::var("NEHA_PG_MAX_CONNECTIONS") {
        Ok(value) => value.trim().parse::<u32>().map_err(|_| {
            PgError::Config("NEHA_PG_MAX_CONNECTIONS must be a positive integer".to_owned())
        })?,
        Err(_) => pool_max_connections(),
    })
}

/// Reads `NEHA_PG_STATEMENT_CACHE`, defaulting to no statement cache.
fn statement_cache_from_env() -> Result<usize, PgError> {
    Ok(match std::env::var("NEHA_PG_STATEMENT_CACHE") {
        Ok(value) => value.trim().parse::<usize>().map_err(|_| {
            PgError::Config("NEHA_PG_STATEMENT_CACHE must be a non-negative integer".to_owned())
        })?,
        Err(_) => 0,
    })
}

/// Builds a PostgreSQL pool with explicit size and statement-cache settings.
pub async fn build_pool_with(
    url: &str,
    options: Option<PgConnectOptions>,
    max_connections: u32,
    statement_cache_capacity: usize,
) -> Result<PgPool, PgError> {
    validate_max_connections(max_connections)?;
    let parsed = url.parse::<PgConnectOptions>()?;
    let mut options = options.unwrap_or(parsed);
    options = options.statement_cache_capacity(statement_cache_capacity);
    Ok(PgPoolOptions::new()
        .max_connections(max_connections)
        .connect_with(options)
        .await?)
}

/// Refuses pool sizes that cannot serve both a query and its bookkeeping.
fn validate_max_connections(max_connections: u32) -> Result<(), PgError> {
    if max_connections < 2 {
        return Err(PgError::Config(
            "NEHA_PG_MAX_CONNECTIONS must be at least 2".to_owned(),
        ));
    }
    Ok(())
}

/// Returns the PostgreSQL test database URL, or `None` when none is configured.
///
/// Database-backed tests skip when `NEHA_TEST_DATABASE_URL` is absent. CI and
/// `just test-pg` set `NEHA_TEST_REQUIRE_POSTGRES=1`, where a missing URL is a
/// configuration error: panicking here fails the run instead of silently
/// reporting green with every PostgreSQL case skipped.
#[cfg(any(test, feature = "test-support"))]
pub fn test_database_url() -> Option<String> {
    let database_url = std::env::var("NEHA_TEST_DATABASE_URL").ok();
    let require_postgres = std::env::var("NEHA_TEST_REQUIRE_POSTGRES").ok();
    test_database_url_from(database_url.as_deref(), require_postgres.as_deref())
}

/// Applies the test-database environment policy to raw values.
///
/// Empty and `0` values are placeholders rather than a database URL or an
/// enabled switch, so they are ignored exactly like an unset variable.
#[cfg(any(test, feature = "test-support"))]
fn test_database_url_from(
    database_url: Option<&str>,
    require_postgres: Option<&str>,
) -> Option<String> {
    let url = database_url.map(str::trim).filter(|value| {
        !value.is_empty()
            && *value != "0"
            && (value.starts_with("postgres://") || value.starts_with("postgresql://"))
    });
    let required = require_postgres
        .map(str::trim)
        .is_some_and(|value| !value.is_empty() && value != "0");
    assert!(
        url.is_some() || !required,
        "NEHA_TEST_REQUIRE_POSTGRES is set but NEHA_TEST_DATABASE_URL is missing; \
         PostgreSQL tests must not silently skip"
    );
    url.map(str::to_owned)
}

#[cfg(any(test, feature = "test-support"))]
const TEST_RUNTIME_ROLE: &str = "neha_runtime";

#[cfg(any(test, feature = "test-support"))]
const TEST_RUNTIME_PASSWORD: &str = "neha_runtime";

#[cfg(any(test, feature = "test-support"))]
static TEST_RUNTIME_ROLE_READY: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/// Creates the shared test runtime role once per test database URL.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub async fn ensure_test_runtime_role(
    url: &str,
    connection: &mut PgConnection,
) -> Result<(), PgError> {
    if TEST_RUNTIME_ROLE_READY
        .lock()
        .expect("runtime role cache")
        .contains(url)
    {
        return Ok(());
    }
    let role_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_roles WHERE rolname = 'neha_runtime')")
            .fetch_one(&mut *connection)
            .await?;
    if role_exists {
        TEST_RUNTIME_ROLE_READY
            .lock()
            .expect("runtime role cache")
            .insert(url.to_owned());
        return Ok(());
    }
    let mut setup = connection.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(crate::advisory_locks::TEST_RUNTIME_ROLE_LOCK)
        .execute(&mut *setup)
        .await?;
    let role_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_roles WHERE rolname = 'neha_runtime')")
            .fetch_one(&mut *setup)
            .await?;
    if !role_exists {
        sqlx::query("CREATE ROLE neha_runtime LOGIN PASSWORD 'neha_runtime'")
            .execute(&mut *setup)
            .await?;
    }
    setup.commit().await?;
    TEST_RUNTIME_ROLE_READY
        .lock()
        .expect("runtime role cache")
        .insert(url.to_owned());
    Ok(())
}

/// Grants the test runtime role privileges on `schema` and revokes
/// `UPDATE`/`DELETE` on each append-only table named by the caller.
///
/// The grants and revokes run in one transaction so concurrent shared-schema
/// readers never observe a half-granted schema.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub async fn grant_test_runtime_privileges(
    connection: &mut PgConnection,
    schema: &str,
    append_only_tables: &[&str],
) -> Result<(), PgError> {
    let mut batch = format!(
        "BEGIN;\n\
         GRANT USAGE ON SCHEMA {schema} TO {TEST_RUNTIME_ROLE};\n\
         GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA {schema} TO {TEST_RUNTIME_ROLE};\n\
         GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA {schema} TO {TEST_RUNTIME_ROLE};\n\
         GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA {schema} TO {TEST_RUNTIME_ROLE};\n"
    );
    for table in append_only_tables {
        batch.push_str(&format!(
            "REVOKE UPDATE, DELETE ON {schema}.{table} FROM {TEST_RUNTIME_ROLE};\n"
        ));
    }
    batch.push_str("COMMIT;\n");
    sqlx::raw_sql(sqlx::AssertSqlSafe(batch))
        .execute(&mut *connection)
        .await?;
    Ok(())
}

/// Creates an isolated schema and runtime pool using a caller-supplied owner
/// initializer.
///
/// The runtime role receives table privileges and loses `UPDATE`/`DELETE` on
/// every table in `append_only_tables`. Each table in `required_runtime_reads`
/// must be readable by the runtime role after initialization.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub async fn test_pool_with<F, E>(
    url: &str,
    required_runtime_reads: &[&str],
    append_only_tables: &[&str],
    init: F,
) -> Result<(Arc<PgPool>, String), E>
where
    F: for<'a> FnOnce(&'a mut PgConnection) -> BoxFuture<'a, Result<(), E>>,
    E: From<PgError> + From<sqlx::Error>,
{
    let schema = format!("neha_test_{}", uuid::Uuid::new_v4().simple());
    let parsed = url.parse::<PgConnectOptions>()?;
    let admin_options = parsed.clone().statement_cache_capacity(0);
    let mut connection = PgConnection::connect_with(&admin_options).await?;
    ensure_test_runtime_role(url, &mut connection).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE SCHEMA {schema};\nSET search_path TO {schema}, public;\n"
    )))
    .execute(&mut connection)
    .await?;
    let admin_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut connection)
        .await?;
    assert_eq!(admin_schema, schema);
    init(&mut connection).await?;
    grant_test_runtime_privileges(&mut connection, &schema, append_only_tables).await?;
    for table in required_runtime_reads {
        let granted: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT has_table_privilege('{TEST_RUNTIME_ROLE}', $1, 'SELECT')"
        )))
        .bind(format!("{schema}.{table}"))
        .fetch_one(&mut connection)
        .await?;
        assert!(granted, "the runtime role must read {table}");
    }
    connection.close().await?;
    let runtime_options = parsed
        .username(TEST_RUNTIME_ROLE)
        .password(TEST_RUNTIME_PASSWORD)
        .options([("search_path", format!("{schema},public"))])
        .statement_cache_capacity(0);
    let pool = Arc::new(build_pool(url, Some(runtime_options)).await?);
    let search_path: String = sqlx::query_scalar("SHOW search_path")
        .fetch_one(&*pool)
        .await?;
    assert_eq!(search_path, format!("{schema},public"));
    Ok((pool, schema))
}

/// Prefix identifying ephemeral test databases cloned from a pre-initialized
/// template database.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub const TEST_TEMPLATE_DB_PREFIX: &str = "neha_test_db_";

/// Fixed schema name inside every pre-initialized template database and its
/// clones. Extensions (`pg_trgm`, `btree_gin`) stay in `public`.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub const TEST_TEMPLATE_SCHEMA: &str = "neha_fixture";

/// Advisory lock key serializing `CREATE DATABASE` (both against `template1`
/// and against pre-initialized test templates) across parallel test processes.
/// PostgreSQL forbids concurrent `CREATE DATABASE ... TEMPLATE <src>` from the
/// same source database.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub use crate::advisory_locks::TEST_DB_CREATE_LOCK_KEY;

/// Advisory lock key serializing shared contract schema initialization across
/// threads and parallel test processes.
#[cfg(any(test, feature = "test-support"))]
use crate::advisory_locks::TEST_SHARED_CONTRACT_LOCK_KEY;

/// Returns the active PostgreSQL schema name for a fixture handle returned by
/// `test_pool*`. Template-cloned databases use [`TEST_TEMPLATE_SCHEMA`];
/// same-database schema fixtures return the handle itself.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
#[must_use]
pub fn test_schema_name(schema_or_db: &str) -> &str {
    if schema_or_db.starts_with(TEST_TEMPLATE_DB_PREFIX) {
        TEST_TEMPLATE_SCHEMA
    } else {
        schema_or_db
    }
}

/// Folds `bytes` into an FNV-1a 64-bit hash at compile time or runtime.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
#[must_use]
pub const fn fnv1a_64_step(mut hash: u64, bytes: &[u8]) -> u64 {
    let mut index = 0;
    while index < bytes.len() {
        hash ^= bytes[index] as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        index += 1;
    }
    hash
}

#[cfg(any(test, feature = "test-support"))]
fn is_sqlstate(error: &sqlx::Error, code: &str) -> bool {
    matches!(
        error,
        sqlx::Error::Database(db_err) if db_err.code().as_deref() == Some(code)
    )
}

#[cfg(any(test, feature = "test-support"))]
async fn wait_for_zero_backends(admin: &mut PgConnection, db_name: &str) -> Result<(), PgError> {
    for attempt in 0..25 {
        let active: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_stat_activity \
             WHERE datname = $1 AND pid <> pg_backend_pid()",
        )
        .bind(db_name)
        .fetch_one(&mut *admin)
        .await?;
        if active == 0 {
            return Ok(());
        }
        if attempt >= 2 {
            let _ = sqlx::query(
                "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
                 WHERE datname = $1 AND pid <> pg_backend_pid()",
            )
            .bind(db_name)
            .execute(&mut *admin)
            .await;
        }
        let _ = sqlx::query("SELECT pg_sleep(0.005)")
            .execute(&mut *admin)
            .await;
    }
    Ok(())
}

/// Clones `db_name` from `template_db` using `STRATEGY FILE_COPY` (falling back
/// to the default strategy on PostgreSQL < 15 where `STRATEGY` is unsupported).
///
/// The caller must hold [`TEST_DB_CREATE_LOCK_KEY`] on `admin`.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub async fn create_database_from_template(
    admin: &mut PgConnection,
    db_name: &str,
    template_db: &str,
) -> Result<(), PgError> {
    let mut use_strategy = true;
    for attempt in 0..6 {
        let sql = if use_strategy {
            format!("CREATE DATABASE {db_name} TEMPLATE {template_db} STRATEGY FILE_COPY")
        } else {
            format!("CREATE DATABASE {db_name} TEMPLATE {template_db}")
        };
        match sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut *admin)
            .await
        {
            Ok(_) => return Ok(()),
            Err(err) if use_strategy && is_sqlstate(&err, "42601") => {
                use_strategy = false;
            }
            Err(err) if is_sqlstate(&err, "55006") && attempt < 5 => {
                wait_for_zero_backends(admin, template_db).await?;
                let _ = sqlx::query("SELECT pg_sleep(0.01)")
                    .execute(&mut *admin)
                    .await;
            }
            Err(err) => return Err(err.into()),
        }
    }
    unreachable!("loop returns on final attempt")
}

/// Drops one ephemeral test database created with [`TEST_TEMPLATE_DB_PREFIX`].
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub async fn drop_test_database(url: &str, db_name: &str) -> Result<(), PgError> {
    assert!(
        db_name.starts_with(TEST_TEMPLATE_DB_PREFIX)
            && db_name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'),
        "refusing to drop non-test database {db_name:?}"
    );
    let options = url.parse::<PgConnectOptions>()?.statement_cache_capacity(0);
    let mut admin = PgConnection::connect_with(&options).await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"
    )))
    .execute(&mut admin)
    .await?;
    admin.close().await?;
    Ok(())
}

/// Creates an isolated database cloned from a deterministic pre-initialized
/// template database and opens a runtime pool against it.
///
/// The template database is initialized once per `(template_prefix,
/// schema_fingerprint, gateway_role_present, current_user)` into a staging
/// database and atomically published via `ALTER DATABASE ... RENAME TO`, then
/// cloned with `CREATE DATABASE ... TEMPLATE ... STRATEGY FILE_COPY` under
/// [`TEST_DB_CREATE_LOCK_KEY`].
///
/// Falls back to [`test_pool_with`] (an isolated schema in the base database)
/// when the connecting role lacks `CREATEDB` or when custom role environment
/// overrides (`NEHA_PG_RUNTIME_ROLE`, `NEHA_PG_GATEWAY_ROLE`) are set.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub async fn test_pool_from_template_with<F, E>(
    url: &str,
    template_prefix: &str,
    schema_fingerprint: u64,
    required_runtime_reads: &[&str],
    append_only_tables: &[&str],
    init: F,
) -> Result<(Arc<PgPool>, String), E>
where
    F: for<'a> FnOnce(&'a mut PgConnection) -> BoxFuture<'a, Result<(), E>>,
    E: From<PgError> + From<sqlx::Error>,
{
    if std::env::var_os("NEHA_PG_RUNTIME_ROLE").is_some()
        || std::env::var_os("NEHA_PG_GATEWAY_ROLE").is_some()
    {
        return test_pool_with(url, required_runtime_reads, append_only_tables, init).await;
    }

    let parsed = url.parse::<PgConnectOptions>()?;
    let admin_options = parsed.clone().statement_cache_capacity(0);
    let mut admin = PgConnection::connect_with(&admin_options).await?;
    let (can_create_db, can_create_role, current_user): (bool, bool, String) = sqlx::query_as(
        "SELECT rolsuper OR rolcreatedb, \
                rolsuper OR rolcreaterole, \
                current_user::text \
         FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&mut admin)
    .await?;

    if can_create_role {
        ensure_test_runtime_role(url, &mut admin).await?;
    }
    if !can_create_db {
        admin.close().await?;
        return test_pool_with(url, required_runtime_reads, append_only_tables, init).await;
    }

    let db_name = format!("{TEST_TEMPLATE_DB_PREFIX}{}", uuid::Uuid::new_v4().simple());

    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(TEST_DB_CREATE_LOCK_KEY)
        .execute(&mut admin)
        .await?;

    let clone_result: Result<(), E> = async {
        let has_gateway_role: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pg_roles WHERE rolname = 'neha_gateway')",
        )
        .fetch_one(&mut admin)
        .await?;
        let mut template_hash = schema_fingerprint;
        for table in append_only_tables {
            template_hash = fnv1a_64_step(template_hash, b"|ao:");
            template_hash = fnv1a_64_step(template_hash, table.as_bytes());
        }
        template_hash = fnv1a_64_step(
            template_hash,
            if has_gateway_role { b"|gw1|" } else { b"|gw0|" },
        );
        template_hash = fnv1a_64_step(template_hash, current_user.as_bytes());
        let template_db = format!("{template_prefix}_{template_hash:016x}");
        assert!(
            template_db.len() <= 63
                && template_db
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'),
            "invalid template database name {template_db:?}"
        );

        let template_exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_database WHERE datname = $1)")
                .bind(&template_db)
                .fetch_one(&mut admin)
                .await?;

        if !template_exists {
            let staging_db = format!("neha_tpl_tmp_{}", uuid::Uuid::new_v4().simple());
            sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {staging_db}")))
                .execute(&mut admin)
                .await?;

            let build_result: Result<(), E> = async {
                let staging_options = parsed
                    .clone()
                    .database(&staging_db)
                    .statement_cache_capacity(0);
                let mut staging = PgConnection::connect_with(&staging_options).await?;
                let inner_result: Result<(), E> = async {
                    sqlx::raw_sql(
                        "CREATE EXTENSION IF NOT EXISTS pg_trgm SCHEMA public;\n\
                         CREATE EXTENSION IF NOT EXISTS btree_gin SCHEMA public;\n",
                    )
                    .execute(&mut staging)
                    .await?;
                    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                        "CREATE SCHEMA {TEST_TEMPLATE_SCHEMA};\n\
                         SET search_path TO {TEST_TEMPLATE_SCHEMA}, public;\n"
                    )))
                    .execute(&mut staging)
                    .await?;
                    let admin_schema: String = sqlx::query_scalar("SELECT current_schema()")
                        .fetch_one(&mut staging)
                        .await?;
                    assert_eq!(admin_schema, TEST_TEMPLATE_SCHEMA);
                    init(&mut staging).await?;
                    grant_test_runtime_privileges(
                        &mut staging,
                        TEST_TEMPLATE_SCHEMA,
                        append_only_tables,
                    )
                    .await?;
                    for table in required_runtime_reads {
                        let granted: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                            "SELECT has_table_privilege('{TEST_RUNTIME_ROLE}', $1, 'SELECT')"
                        )))
                        .bind(format!("{TEST_TEMPLATE_SCHEMA}.{table}"))
                        .fetch_one(&mut staging)
                        .await?;
                        assert!(granted, "the runtime role must read {table}");
                    }
                    Ok(())
                }
                .await;
                let close_result = staging.close().await;
                inner_result?;
                close_result?;

                wait_for_zero_backends(&mut admin, &staging_db).await?;
                let mut renamed = false;
                for attempt in 0..6 {
                    match sqlx::query(sqlx::AssertSqlSafe(format!(
                        "ALTER DATABASE {staging_db} RENAME TO {template_db}"
                    )))
                    .execute(&mut admin)
                    .await
                    {
                        Ok(_) => {
                            renamed = true;
                            break;
                        }
                        Err(err) if is_sqlstate(&err, "55006") && attempt < 5 => {
                            wait_for_zero_backends(&mut admin, &staging_db).await?;
                            let _ = sqlx::query("SELECT pg_sleep(0.01)")
                                .execute(&mut admin)
                                .await;
                        }
                        Err(err) => return Err(err.into()),
                    }
                }
                assert!(renamed, "failed to publish template database {template_db}");
                // Flush the new template's dirty pages once so subsequent
                // `STRATEGY FILE_COPY` clones hit steady-state latency.
                let _ = sqlx::query("CHECKPOINT").execute(&mut admin).await;
                Ok(())
            }
            .await;

            if let Err(err) = build_result {
                let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DROP DATABASE IF EXISTS {staging_db} WITH (FORCE)"
                )))
                .execute(&mut admin)
                .await;
                return Err(err);
            }
        }

        create_database_from_template(&mut admin, &db_name, &template_db).await?;
        Ok(())
    }
    .await;

    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(TEST_DB_CREATE_LOCK_KEY)
        .execute(&mut admin)
        .await;
    let close_result = admin.close().await;
    clone_result?;
    close_result?;

    let runtime_options = parsed
        .database(&db_name)
        .username(TEST_RUNTIME_ROLE)
        .password(TEST_RUNTIME_PASSWORD)
        .options([("search_path", format!("{TEST_TEMPLATE_SCHEMA},public"))])
        .statement_cache_capacity(0);
    let pool_result: Result<PgPool, PgError> = async {
        let pool = build_pool(url, Some(runtime_options)).await?;
        let search_path: String = sqlx::query_scalar("SHOW search_path")
            .fetch_one(&pool)
            .await?;
        assert_eq!(search_path, format!("{TEST_TEMPLATE_SCHEMA},public"));
        Ok(pool)
    }
    .await;
    match pool_result {
        Ok(pool) => Ok((Arc::new(pool), db_name)),
        Err(err) => {
            let _ = drop_test_database(url, &db_name).await;
            Err(err.into())
        }
    }
}

/// Creates one shared schema and runtime pool using a caller-supplied owner
/// initializer.
///
/// `schema` names the shared schema and is returned to the caller. The runtime
/// role loses `UPDATE`/`DELETE` on every table in `append_only_tables`.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub async fn test_pool_shared_with<F, E>(
    url: &str,
    schema: &str,
    append_only_tables: &[&str],
    init: F,
) -> Result<(Arc<PgPool>, String), E>
where
    F: for<'a> FnOnce(&'a mut PgConnection) -> BoxFuture<'a, Result<(), E>>,
    E: From<PgError> + From<sqlx::Error>,
{
    let schema = schema.to_owned();
    let parsed = url.parse::<PgConnectOptions>()?;
    let admin_base = parsed.clone().statement_cache_capacity(0);
    let mut connection = PgConnection::connect_with(&admin_base).await?;
    ensure_test_runtime_role(url, &mut connection).await?;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(TEST_SHARED_CONTRACT_LOCK_KEY)
        .execute(&mut connection)
        .await?;
    let init_result: Result<(), E> = async {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE SCHEMA IF NOT EXISTS {schema}"
        )))
        .execute(&mut connection)
        .await?;
        let database: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(&mut connection)
            .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER DATABASE \"{}\" SET search_path = {schema}, public",
            database.replace('"', "\"\"")
        )))
        .execute(&mut connection)
        .await?;
        let admin_scoped = parsed
            .clone()
            .options([("search_path", format!("{schema},public"))])
            .statement_cache_capacity(0);
        let mut scoped = PgConnection::connect_with(&admin_scoped).await?;
        let scoped_result: Result<(), E> = async {
            init(&mut scoped).await?;
            grant_test_runtime_privileges(&mut scoped, &schema, append_only_tables).await?;
            Ok(())
        }
        .await;
        let scoped_close = scoped.close().await;
        scoped_result?;
        scoped_close?;
        Ok(())
    }
    .await;
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(TEST_SHARED_CONTRACT_LOCK_KEY)
        .execute(&mut connection)
        .await;
    let close_result = connection.close().await;
    init_result?;
    close_result?;
    let runtime_options = parsed
        .username(TEST_RUNTIME_ROLE)
        .password(TEST_RUNTIME_PASSWORD)
        .options([("search_path", format!("{schema},public"))])
        .statement_cache_capacity(0);
    let pool = Arc::new(build_pool(url, Some(runtime_options)).await?);
    Ok((pool, schema))
}

/// Opens an owner-role pool that searches a test fixture schema (or an
/// isolated template-cloned database when `schema` carries
/// [`TEST_TEMPLATE_DB_PREFIX`]).
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub async fn test_admin_pool(url: &str, schema: &str) -> Result<PgPool, PgError> {
    let parsed = url.parse::<PgConnectOptions>()?;
    let options = if schema.starts_with(TEST_TEMPLATE_DB_PREFIX) {
        parsed
            .database(schema)
            .options([("search_path", format!("{TEST_TEMPLATE_SCHEMA},public"))])
    } else {
        parsed.options([("search_path", format!("{schema},public"))])
    };
    build_pool(url, Some(options)).await
}

/// Quotes a PostgreSQL identifier as a double-quoted name.
pub fn quote_pg_identifier(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

const RESERVED_PG_PSEUDO_ROLES: [&str; 6] = [
    "public",
    "none",
    "current_user",
    "session_user",
    "current_role",
    "user",
];

/// Whether `role` is a simple, non-reserved PostgreSQL role identifier.
pub fn valid_role(role: &str) -> bool {
    !role.is_empty()
        && !RESERVED_PG_PSEUDO_ROLES
            .iter()
            .any(|reserved| role.eq_ignore_ascii_case(reserved))
        && role.bytes().enumerate().all(|(index, byte)| {
            if index == 0 {
                byte.is_ascii_alphabetic() || byte == b'_'
            } else {
                byte.is_ascii_alphanumeric() || byte == b'_'
            }
        })
}

/// Checks whether a table or view visible to `current_user` exists in
/// `current_schema()`, matching `information_schema.tables` privilege rules.
pub async fn table_exists(connection: &mut PgConnection, table: &str) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = $1 \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') \
                OR pg_catalog.has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE, REFERENCES')))",
    )
    .bind(table)
    .fetch_one(&mut *connection)
    .await
    .map_err(schema_database)
}

/// Returns which tables in `tables` exist and are visible to `current_user` in
/// `current_schema()`, matching `information_schema.tables` privilege rules.
pub async fn existing_tables(
    connection: &mut PgConnection,
    tables: &[&str],
) -> Result<Vec<String>, SchemaError> {
    sqlx::query_scalar(
        "SELECT c.relname::text \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') \
                OR pg_catalog.has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE, REFERENCES'))",
    )
    .bind(tables)
    .fetch_all(&mut *connection)
    .await
    .map_err(schema_database)
}

/// Checks whether a live column visible to `current_user` exists on a table or
/// view in `current_schema()`, matching `information_schema.columns` rules.
pub async fn column_exists(
    connection: &mut PgConnection,
    table: &str,
    column: &str,
) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = $1 \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND a.attname = $2 \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES')))",
    )
    .bind(table)
    .bind(column)
    .fetch_one(&mut *connection)
    .await
    .map_err(schema_database)
}

/// Returns the configured Gateway role name when that PostgreSQL role exists.
pub async fn configured_gateway_role_if_exists(
    connection: &mut PgConnection,
) -> Result<Option<String>, SchemaError> {
    let role = std::env::var("NEHA_PG_GATEWAY_ROLE").unwrap_or_else(|_| "neha_gateway".to_owned());
    if !valid_role(&role) {
        return Err(SchemaError::Database(
            sqlx::Error::Configuration(
                "NEHA_PG_GATEWAY_ROLE must be a simple SQL identifier".into(),
            )
            .to_string(),
        ));
    }
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_roles WHERE rolname = $1)")
            .bind(&role)
            .fetch_one(&mut *connection)
            .await
            .map_err(schema_database)?;
    Ok(exists.then_some(role))
}

#[cfg(test)]
mod tests {
    use super::{
        PgConnectOptions, build_pool, test_database_url, test_database_url_from,
        verify_runtime_role,
    };

    #[test]
    fn space_semaphores_reuse_one_fairness_registry_per_space() {
        let registry = super::SpaceSemaphoreRegistry::new();
        let space = neha::id::Id::new();
        let first = registry.get(space, super::DEFAULT_POOL_MAX_CONNECTIONS, None);
        let second = registry.get(space, super::DEFAULT_POOL_MAX_CONNECTIONS, None);
        assert!(std::sync::Arc::ptr_eq(&first, &second));
        assert_eq!(
            first.available_permits(),
            (super::DEFAULT_POOL_MAX_CONNECTIONS / 2).max(1) as usize
        );

        let shared_space = neha::id::Id::new();
        let global_first = super::space_semaphore(shared_space);
        let global_second = super::space_semaphore(shared_space);
        assert!(std::sync::Arc::ptr_eq(&global_first, &global_second));
    }

    #[test]
    fn space_semaphores_evict_dropped_entries_on_miss() {
        let registry = super::SpaceSemaphoreRegistry::new();
        let ephemeral = neha::id::Id::new();
        let semaphore = registry.get(ephemeral, super::DEFAULT_POOL_MAX_CONNECTIONS, None);
        assert!(registry.semaphores.lock().unwrap().contains_key(&ephemeral));
        drop(semaphore);

        let active = neha::id::Id::new();
        let _active_semaphore = registry.get(active, super::DEFAULT_POOL_MAX_CONNECTIONS, None);
        let map = registry.semaphores.lock().unwrap();
        assert!(
            !map.contains_key(&ephemeral),
            "dropped Space semaphores must be evicted from SPACE_SEMAPHORES"
        );
        assert!(map.contains_key(&active));
    }

    #[test]
    fn space_semaphores_sync_with_configured_pool_max_connections() {
        let registry = super::SpaceSemaphoreRegistry::new();
        registry.set_pool_max_connections(20);
        let semaphore = registry.get(
            neha::id::Id::new(),
            super::DEFAULT_POOL_MAX_CONNECTIONS,
            None,
        );
        assert_eq!(semaphore.available_permits(), 10);

        registry.set_pool_max_connections(4);
        let half = registry.get(
            neha::id::Id::new(),
            super::DEFAULT_POOL_MAX_CONNECTIONS,
            None,
        );
        assert_eq!(half.available_permits(), 2);

        registry.set_pool_max_connections(2);
        let minimum = registry.get(
            neha::id::Id::new(),
            super::DEFAULT_POOL_MAX_CONNECTIONS,
            None,
        );
        assert_eq!(minimum.available_permits(), 1);

        registry.set_pool_max_connections(3);
        let odd = registry.get(
            neha::id::Id::new(),
            super::DEFAULT_POOL_MAX_CONNECTIONS,
            None,
        );
        assert_eq!(odd.available_permits(), 1);
    }

    #[test]
    fn space_semaphore_permits_are_half_the_pool_with_a_one_permit_floor() {
        for (max_connections, expected) in [(2, 1), (3, 1), (4, 2), (5, 2), (10, 5), (20, 10)] {
            assert_eq!(
                super::space_semaphore_permits_for(max_connections, None),
                expected,
                "pool size {max_connections}"
            );
        }
    }

    #[test]
    fn space_semaphore_permits_clamp_and_ignore_invalid_overrides() {
        let permits = |max_connections, configured| {
            super::space_semaphore_permits_for(
                max_connections,
                super::parse_space_semaphore_override(configured),
            )
        };
        assert_eq!(permits(10, Some(" 7 ")), 7);
        assert_eq!(permits(10, Some("99")), 9);
        assert_eq!(permits(2, Some("9")), 1);
        assert_eq!(permits(10, Some("0")), 5);
        assert_eq!(permits(10, Some("abc")), 5);
        assert_eq!(permits(10, Some("-3")), 5);
        assert_eq!(permits(10, Some("")), 5);
        assert_eq!(permits(10, None), 5);
    }

    #[test]
    fn space_semaphore_permits_read_and_clamp_the_environment() {
        const CHILD_ENV: &str = "NEHA_SPACE_SEMAPHORE_CHILD";
        const EXPECTED_ENV: &str = "NEHA_SPACE_SEMAPHORE_EXPECTED";
        if std::env::var_os(CHILD_ENV).is_none() {
            let run = |max: &str, space: Option<&str>, expected: usize| {
                let mut command = std::process::Command::new(std::env::current_exe().unwrap());
                command
                    .args([
                        "space_semaphore_permits_read_and_clamp_the_environment",
                        "--nocapture",
                    ])
                    .env(CHILD_ENV, "1")
                    .env(EXPECTED_ENV, expected.to_string())
                    .env("NEHA_PG_MAX_CONNECTIONS", max);
                match space {
                    Some(value) => {
                        command.env("NEHA_PG_SPACE_MAX_CONCURRENCY", value);
                    }
                    None => {
                        command.env_remove("NEHA_PG_SPACE_MAX_CONCURRENCY");
                    }
                }
                let output = command.output().unwrap();
                assert!(
                    output.status.success(),
                    "child Space permit check failed for max={max}, space={space:?}, expected={expected}:\n{}",
                    String::from_utf8_lossy(&output.stderr)
                );
            };
            run("6", Some("99"), 5);
            run("6", Some("2"), 2);
            run("6", Some("invalid"), 3);
            run("2", None, 1);
            return;
        }
        let expected: usize = std::env::var(EXPECTED_ENV).unwrap().parse().unwrap();
        let permits = super::space_semaphore(neha::id::Id::new()).available_permits();
        assert_eq!(permits, expected);
    }

    #[tokio::test]
    async fn runtime_pool_construction_refuses_less_than_two_connections() {
        let err = super::shared_pool_with("postgres://127.0.0.1:1/unused", 1, 0)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, super::PgError::Config(message) if message.contains("at least 2")),
            "{err}"
        );
        assert_ne!(
            super::SPACE_SEMAPHORES.configured_pool_max(),
            1,
            "rejected pool sizes must never overwrite configured_pool_max"
        );
        let options = "postgres://127.0.0.1:1/unused"
            .parse::<PgConnectOptions>()
            .unwrap();
        let err = super::build_runtime_pool(options, 0, std::time::Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, super::PgError::Config(message) if message.contains("at least 2")),
            "{err}"
        );
    }

    #[tokio::test]
    async fn runtime_connections_keep_statement_timeout_out_of_startup_options() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL startup-option test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let pool = build_pool(&url, None).await.unwrap();
        // No startup `options=-c statement_timeout=...` is sent (PgBouncer
        // transaction pooling would reject it): a fresh runtime connection
        // keeps the server default.
        let mut conn = pool.acquire().await.unwrap();
        let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert_eq!(timeout, "0", "the runtime pool sent a startup option");
        drop(conn);

        // Scoped transactions set the RLS Space id and a local 30s timeout in
        // the same statement; the timeout disappears with the transaction.
        let mut tx = pool.begin().await.unwrap();
        let space = uuid::Uuid::new_v4();
        crate::db::set_space_config(&mut tx, space).await.unwrap();
        let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(timeout, "30s");
        let configured: String = sqlx::query_scalar("SELECT current_setting('neha.space_id')")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(configured, space.to_string());
        tx.rollback().await.unwrap();
        let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
            .fetch_one(&mut *pool.acquire().await.unwrap())
            .await
            .unwrap();
        assert_eq!(timeout, "0");
        pool.close().await;
    }

    #[tokio::test]
    async fn a_superuser_cannot_be_the_runtime_role() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL role test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let pool = build_pool(&url, None).await.unwrap();
        let error = verify_runtime_role(&pool).await.unwrap_err();
        assert!(error.to_string().contains("superuser"), "{error}");
        pool.close().await;
    }

    #[tokio::test]
    async fn a_bypassrls_role_cannot_be_the_runtime_role() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL BYPASSRLS test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let admin = build_pool(&url, None).await.unwrap();
        let role = format!("neha_bypass_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE ROLE {role} LOGIN PASSWORD 'neha_bypass' BYPASSRLS"
        )))
        .execute(&admin)
        .await
        .unwrap();
        let options = url
            .parse::<PgConnectOptions>()
            .unwrap()
            .username(&role)
            .password("neha_bypass");
        let pool = build_pool(&url, Some(options)).await.unwrap();
        let error = verify_runtime_role(&pool).await.unwrap_err();
        assert!(error.to_string().contains("BYPASSRLS"), "{error}");
        pool.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE {role}")))
            .execute(&admin)
            .await
            .unwrap();
        admin.close().await;
    }

    #[tokio::test]
    async fn a_table_owner_cannot_be_the_runtime_role() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL table-owner test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let admin = build_pool(&url, None).await.unwrap();
        let role = format!("neha_owner_{}", uuid::Uuid::new_v4().simple());
        let table = format!("neha_owner_probe_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE ROLE {role} LOGIN PASSWORD 'neha_owner'"
        )))
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE TABLE public.{table} (id integer)"
        )))
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE public.{table} OWNER TO {role}"
        )))
        .execute(&admin)
        .await
        .unwrap();
        let options = url
            .parse::<PgConnectOptions>()
            .unwrap()
            .username(&role)
            .password("neha_owner")
            .options([("search_path", "public")]);
        let pool = build_pool(&url, Some(options)).await.unwrap();
        let error = verify_runtime_role(&pool).await.unwrap_err();
        assert!(
            error.to_string().contains("must not own Neha tables"),
            "{error}"
        );
        pool.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE public.{table}")))
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE {role}")))
            .execute(&admin)
            .await
            .unwrap();
        admin.close().await;
    }

    #[test]
    fn postgres_test_database_url_ignores_placeholder_values() {
        assert_eq!(test_database_url_from(None, None), None);
        assert_eq!(test_database_url_from(None, Some("0")), None);
        assert_eq!(test_database_url_from(None, Some("")), None);
        assert_eq!(test_database_url_from(Some(""), Some("0")), None);
        assert_eq!(test_database_url_from(Some("0"), Some("0")), None);
        assert_eq!(
            test_database_url_from(Some("  postgres://neha@127.0.0.1/neha "), Some("1")),
            Some("postgres://neha@127.0.0.1/neha".to_owned())
        );
    }

    #[test]
    #[should_panic(expected = "NEHA_TEST_REQUIRE_POSTGRES is set")]
    fn postgres_test_database_url_fails_closed_without_a_url_when_required() {
        test_database_url_from(None, Some("1"));
    }

    #[test]
    #[should_panic(expected = "NEHA_TEST_REQUIRE_POSTGRES is set")]
    fn postgres_test_database_url_fails_closed_on_an_empty_url_when_required() {
        test_database_url_from(Some(""), Some("1"));
    }

    #[test]
    #[should_panic(expected = "NEHA_TEST_REQUIRE_POSTGRES is set")]
    fn postgres_test_database_url_fails_closed_on_a_placeholder_url_when_required() {
        test_database_url_from(Some("0"), Some("1"));
    }

    #[test]
    fn postgres_test_database_url_fails_closed_from_the_environment() {
        const CHILD_ENV: &str = "NEHA_TEST_DATABASE_URL_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let run = |database_url: Option<&str>| {
                let mut command = std::process::Command::new(std::env::current_exe().unwrap());
                command
                    .args([
                        "postgres_test_database_url_fails_closed_from_the_environment",
                        "--nocapture",
                    ])
                    .env(CHILD_ENV, "1")
                    .env("NEHA_TEST_REQUIRE_POSTGRES", "1");
                match database_url {
                    Some(value) => {
                        command.env("NEHA_TEST_DATABASE_URL", value);
                    }
                    None => {
                        command.env_remove("NEHA_TEST_DATABASE_URL");
                    }
                }
                let output = command.output().unwrap();
                assert!(
                    !output.status.success(),
                    "test_database_url returned without a usable URL: {database_url:?}"
                );
                let stderr = String::from_utf8_lossy(&output.stderr);
                assert!(
                    stderr.contains(
                        "NEHA_TEST_REQUIRE_POSTGRES is set but NEHA_TEST_DATABASE_URL is missing"
                    ),
                    "{stderr}"
                );
            };
            // Missing, empty, and placeholder URLs are all unusable when the
            // requirement switch is on; each must panic rather than skip.
            run(None);
            run(Some(""));
            run(Some("0"));
            return;
        }
        test_database_url();
        unreachable!("test_database_url returned without a usable URL");
    }
}
