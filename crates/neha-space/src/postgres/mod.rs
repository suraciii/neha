//! Optional PostgreSQL support.
//!
//! One process shares a business pool and an isolated control pool for a
//! database URL. Space queries carry an
//! explicit `space_id` predicate and set a transaction-local GUC for the
//! forced row-level-security policy. Neither mechanism uses session state, so
//! PgBouncer transaction pooling can reuse any connection.

#[doc(hidden)]
pub mod cluster;
#[doc(hidden)]
pub mod lease;
#[doc(hidden)]
pub mod schema;

use std::collections::HashMap;
#[cfg(any(test, feature = "test-support"))]
use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex};

use neha::id::Id;
#[cfg(any(test, feature = "test-support"))]
use sqlx::Connection;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use thiserror::Error;

use crate::config::DeploymentMode;
use crate::config::Storage;
use crate::home::Home;

#[doc(hidden)]
pub use schema::initialize;
pub(crate) use schema::{RETIRED_SPACE_TABLES, SPACE_TABLES, existing_tables};
pub(crate) use schema::{
    v37_tables_present, v38_tables_present, v40_tables_present, v42_tables_present,
    v44_tables_present, v45_tables_present, v46_schema_present,
};

static POOLS: LazyLock<Mutex<HashMap<String, Arc<PgPool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static CONTROL_POOLS: LazyLock<Mutex<HashMap<String, Arc<PgPool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static SPACE_SEMAPHORES: LazyLock<Mutex<HashMap<Id, Arc<tokio::sync::Semaphore>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Returns the process-wide fairness permit for one Space.
pub fn space_semaphore(space_id: Id) -> Arc<tokio::sync::Semaphore> {
    let mut semaphores = SPACE_SEMAPHORES.lock().expect("Space semaphore registry");
    semaphores
        .entry(space_id)
        .or_insert_with(|| {
            Arc::new(tokio::sync::Semaphore::new(
                pool_max_connections().saturating_sub(2).max(1) as usize,
            ))
        })
        .clone()
}

const DEFAULT_POOL_MAX_CONNECTIONS: u32 = 10;

#[doc(hidden)]
pub fn pool_max_connections() -> u32 {
    std::env::var("NEHA_PG_MAX_CONNECTIONS")
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_POOL_MAX_CONNECTIONS)
}

/// PostgreSQL startup or configuration failed.
#[derive(Debug, Error)]
pub enum PostgresError {
    /// The pool or a query failed.
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    /// An environment value is invalid.
    #[error("{0}")]
    Config(String),
    /// A filesystem operation failed.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// The baseline schema is incompatible.
    #[error("{0}")]
    Schema(#[from] crate::schema::SchemaError),
}

/// The database selected for this process.
pub enum Database {
    /// The default local SQLite database.
    Sqlite,
    /// The process-wide business and control PostgreSQL pools.
    Postgres(Arc<PgPools>),
}

/// Physically separated business and control-plane connection pools.
#[doc(hidden)]
pub struct PgPools {
    /// The pool used by Record, Identity, and Hosting queries.
    pub business: Arc<PgPool>,
    /// The two-connection pool used by lease heartbeats and maintenance locks.
    pub control: Arc<PgPool>,
}

/// Opens the database described by a pre-parsed [`crate::config::DatabasePlan`],
/// running `init_owner` when an owner-role initialization URL is configured.
///
/// This never reads process environment variables.
#[doc(hidden)]
pub async fn open_database_with_init<F, Fut>(
    plan: &crate::config::DatabasePlan,
    init_owner: F,
) -> Result<Database, PostgresError>
where
    F: FnOnce(PgPool) -> Fut,
    Fut: std::future::Future<Output = Result<(), crate::schema::SchemaError>>,
{
    let crate::config::DatabasePlan::Postgres {
        url,
        init_url,
        max_connections,
        statement_cache,
    } = plan
    else {
        return Ok(Database::Sqlite);
    };
    let max_connections = max_connections.unwrap_or(DEFAULT_POOL_MAX_CONNECTIONS);
    let statement_cache = statement_cache.unwrap_or(0);
    let pools = shared_pools_with(url, max_connections, statement_cache).await?;
    if let Some(init_url) = init_url {
        let owner = build_pool_with(init_url, None, max_connections, statement_cache).await?;
        let init_result = init_owner(owner.clone()).await;
        owner.close().await;
        init_result?;
    }
    verify_runtime_role(&pools.business).await?;
    Ok(Database::Postgres(pools))
}

/// Opens the database described by a pre-parsed [`crate::config::DatabasePlan`]
/// for a standalone Space server.
pub async fn open_database(plan: &crate::config::DatabasePlan) -> Result<Database, PostgresError> {
    open_database_with_init(plan, |owner| async move { initialize(&owner).await }).await
}

/// Reads and validates `NEHA_DATABASE_URL` for the selected topology, running
/// `init_owner` when `NEHA_PG_INIT_DATABASE_URL` is configured.
#[doc(hidden)]
pub async fn database_from_env_with_init<F, Fut>(
    deployment: DeploymentMode,
    init_owner: F,
) -> Result<Database, PostgresError>
where
    F: FnOnce(PgPool) -> Fut,
    Fut: std::future::Future<Output = Result<(), crate::schema::SchemaError>>,
{
    let plan = crate::config::DatabasePlan::from_env(deployment).map_err(|error| match error {
        crate::config::ConfigError::Invalid(message) => PostgresError::Config(message),
        other => PostgresError::Config(other.to_string()),
    })?;
    open_database_with_init(&plan, init_owner).await
}

/// Opens and schema-checks the Space database from a pre-parsed [`crate::config::DatabasePlan`].
pub async fn startup_database_from_plan(
    plan: &crate::config::DatabasePlan,
) -> Result<Database, PostgresError> {
    let database = open_database(plan).await?;
    verify_schema_versions(match &database {
        Database::Postgres(pools) => &pools.business,
        Database::Sqlite => return Ok(database),
    })
    .await?;
    Ok(database)
}

/// Validates and starts the Space database for a standalone Space server.
pub async fn startup_database(
    deployment: DeploymentMode,
    storage: Option<&Storage>,
) -> Result<Database, PostgresError> {
    let resources = crate::config::parse_startup_config_with_resources(deployment, storage, true)
        .map_err(|error| PostgresError::Config(error.to_string()))?;
    startup_database_from_plan(&resources.database).await
}

/// Validates the Cluster-only storage and key-encryption requirements.
#[cfg(test)]
pub fn validate_cluster_config(storage: Option<&Storage>) -> Result<(), PostgresError> {
    crate::config::validate_cluster_storage(storage)
        .map_err(|error| PostgresError::Config(error.to_string()))
}

/// Verifies one baseline schema version table and its `min_reader_version` gate.
#[doc(hidden)]
pub async fn verify_version_table(
    connection: &mut sqlx::PgConnection,
    table: &'static str,
    supported: i64,
    current: i64,
    oldest_supported: i64,
) -> Result<i64, PostgresError> {
    let found: i64 =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT version FROM {table}")))
            .fetch_one(&mut *connection)
            .await?;
    if found > current {
        return Err(crate::schema::SchemaError::TooNew { found, supported }.into());
    }
    if found < oldest_supported {
        return Err(PostgresError::Config(format!(
            "{table} schema version {found} is older than {oldest_supported}; supported {table} versions are {oldest_supported} through {current}; restore a supported backup or migrate it offline"
        )));
    }
    let has_minimum = schema::column_exists(connection, table, "min_reader_version").await?;
    if has_minimum {
        let minimum: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT min_reader_version FROM {table}"
        )))
        .fetch_one(&mut *connection)
        .await?;
        match minimum {
            Some(minimum) if minimum <= supported => {}
            Some(minimum) => {
                return Err(crate::schema::SchemaError::ReaderTooNew {
                    found: minimum,
                    supported,
                }
                .into());
            }
            None => {
                return Err(PostgresError::Config(format!(
                    "{table} has no minimum reader version; restore a supported baseline or run owner-side schema setup"
                )));
            }
        }
    } else if found < current {
        return Err(PostgresError::Config(format!(
            "{table} schema version {found} has no minimum reader version; restore a supported baseline or run owner-side schema setup"
        )));
    }
    Ok(found)
}

/// Reads the Space baseline version without performing owner DDL.
pub async fn verify_schema_versions(pool: &PgPool) -> Result<(), PostgresError> {
    let mut connection = pool.acquire().await?;
    let supported = crate::schema::build_schema_version();
    let current = crate::schema::SCHEMA_VERSION;
    verify_version_table(
        &mut connection,
        "neha_schema",
        supported,
        current,
        schema::OLDEST_SUPPORTED_SPACE_VERSION,
    )
    .await?;
    if supported == current {
        if !schema::v37_tables_present(&mut connection).await?
            || !schema::v38_tables_present(&mut connection).await?
            || !schema::v40_tables_present(&mut connection).await?
            || !schema::v42_tables_present(&mut connection).await?
            || !schema::v44_tables_present(&mut connection).await?
            || !schema::v45_tables_present(&mut connection).await?
            || !schema::v46_schema_present(&mut connection).await?
        {
            return Err(PostgresError::Config(
                "the PostgreSQL schema has no schema 37, 38, 40, 42, 44, 45, or 46 objects; run migrate-schema --expand before startup"
                    .to_owned(),
            ));
        }
        // Resolve the guard in the active schema, not through an
        // unqualified search-path lookup that another schema could satisfy.
        let guard: Option<(bool, bool)> = sqlx::query_as(
            "SELECT p.prosecdef, \
                    pg_catalog.has_function_privilege(current_user, p.oid, 'EXECUTE') \
             FROM pg_catalog.pg_proc p \
             WHERE p.oid = pg_catalog.to_regprocedure( \
                 pg_catalog.quote_ident(current_schema()) \
                 || '.neha_purge_space_events(uuid)')",
        )
        .fetch_optional(&mut *connection)
        .await?;
        let Some((security_definer, executable)) = guard else {
            return Err(PostgresError::Config(
                "the active PostgreSQL schema has no event-delete guard; run owner-side schema setup or migrate-schema --expand"
                    .to_owned(),
            ));
        };
        if !security_definer {
            return Err(PostgresError::Config(
                "the PostgreSQL event-delete guard is not SECURITY DEFINER; run owner-side schema setup or migrate-schema --expand"
                    .to_owned(),
            ));
        }
        if !executable {
            return Err(PostgresError::Config(
                "the PostgreSQL runtime role cannot execute the event-delete guard; run owner-side schema setup or migrate-schema --expand"
                    .to_owned(),
            ));
        }
    }
    Ok(())
}

/// Refuses roles that can bypass the Space isolation boundary.
pub async fn verify_runtime_role(pool: &PgPool) -> Result<(), PostgresError> {
    let (superuser, bypass): (bool, bool) =
        sqlx::query_as("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user")
            .fetch_one(pool)
            .await?;
    if superuser || bypass {
        return Err(PostgresError::Config(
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
        return Err(PostgresError::Config(
            "the PostgreSQL runtime role must not own Neha tables; use NEHA_PG_INIT_DATABASE_URL for schema setup".to_owned(),
        ));
    }
    let tables: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM pg_tables WHERE schemaname = current_schema()")
            .fetch_one(pool)
            .await?;
    if tables == 0 {
        return Err(PostgresError::Config(
            "the PostgreSQL schema is not initialized; set NEHA_PG_INIT_DATABASE_URL to an owner role".to_owned(),
        ));
    }
    Ok(())
}

/// Returns the one pool used by every backend for this URL.
pub async fn shared_pool(url: &str) -> Result<Arc<PgPool>, PostgresError> {
    if let Some(pool) = POOLS.lock().expect("PostgreSQL pool registry").get(url) {
        return Ok(Arc::clone(pool));
    }
    let pool = Arc::new(build_pool(url, None).await?);
    let mut pools = POOLS.lock().expect("PostgreSQL pool registry");
    Ok(Arc::clone(pools.entry(url.to_owned()).or_insert(pool)))
}

async fn shared_pool_with(
    url: &str,
    max_connections: u32,
    statement_cache: usize,
) -> Result<Arc<PgPool>, PostgresError> {
    if let Some(pool) = POOLS.lock().expect("PostgreSQL pool registry").get(url) {
        return Ok(Arc::clone(pool));
    }
    let pool = Arc::new(build_pool_with(url, None, max_connections, statement_cache).await?);
    let mut pools = POOLS.lock().expect("PostgreSQL pool registry");
    Ok(Arc::clone(pools.entry(url.to_owned()).or_insert(pool)))
}

async fn shared_pools_with(
    url: &str,
    max_connections: u32,
    statement_cache: usize,
) -> Result<Arc<PgPools>, PostgresError> {
    let business = shared_pool_with(url, max_connections, statement_cache).await?;
    shared_pools_for_business(url, business).await
}

async fn shared_pools_for_business(
    url: &str,
    business: Arc<PgPool>,
) -> Result<Arc<PgPools>, PostgresError> {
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
    Ok(Arc::new(PgPools { business, control }))
}

/// Builds a two-connection pool with the same endpoint and session options.
pub async fn control_pool_from(pool: &PgPool) -> Result<PgPool, PostgresError> {
    Ok(PgPoolOptions::new()
        .max_connections(2)
        .connect_with(pool.connect_options().as_ref().clone())
        .await?)
}

#[doc(hidden)]
pub async fn build_pool(
    url: &str,
    options: Option<PgConnectOptions>,
) -> Result<PgPool, PostgresError> {
    let max_connections = match std::env::var("NEHA_PG_MAX_CONNECTIONS") {
        Ok(value) => value.trim().parse::<u32>().map_err(|_| {
            PostgresError::Config("NEHA_PG_MAX_CONNECTIONS must be a positive integer".to_owned())
        })?,
        Err(_) => pool_max_connections(),
    };
    let statement_cache_capacity = match std::env::var("NEHA_PG_STATEMENT_CACHE") {
        Ok(value) => value.trim().parse::<usize>().map_err(|_| {
            PostgresError::Config(
                "NEHA_PG_STATEMENT_CACHE must be a non-negative integer".to_owned(),
            )
        })?,
        Err(_) => 0,
    };
    build_pool_with(url, options, max_connections, statement_cache_capacity).await
}

async fn build_pool_with(
    url: &str,
    options: Option<PgConnectOptions>,
    max_connections: u32,
    statement_cache_capacity: usize,
) -> Result<PgPool, PostgresError> {
    if max_connections < 2 {
        return Err(PostgresError::Config(
            "NEHA_PG_MAX_CONNECTIONS must be at least 2".to_owned(),
        ));
    }
    let parsed = url.parse::<PgConnectOptions>()?;
    let mut options = options.unwrap_or(parsed);
    options = options.statement_cache_capacity(statement_cache_capacity);
    Ok(PgPoolOptions::new()
        .max_connections(max_connections)
        .connect_with(options)
        .await?)
}

#[cfg(any(test, feature = "test-support"))]
/// Returns the PostgreSQL test database URL, or `None` when none is configured.
///
/// Database-backed tests skip when `NEHA_TEST_DATABASE_URL` is absent. CI and
/// `just test-pg` set `NEHA_TEST_REQUIRE_POSTGRES=1`, where a missing URL is a
/// configuration error: panicking here fails the run instead of silently
/// reporting green with every PostgreSQL case skipped.
pub fn test_database_url() -> Option<String> {
    let database_url = std::env::var("NEHA_TEST_DATABASE_URL").ok();
    let require_postgres = std::env::var("NEHA_TEST_REQUIRE_POSTGRES").ok();
    test_database_url_from(database_url.as_deref(), require_postgres.as_deref())
}

#[cfg(any(test, feature = "test-support"))]
/// Applies the test-database environment policy to raw values.
///
/// Empty and `0` values are placeholders rather than a database URL or an
/// enabled switch, so they are ignored exactly like an unset variable.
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
static TEST_RUNTIME_ROLE_READY: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

#[cfg(any(test, feature = "test-support"))]
async fn ensure_test_runtime_role(
    url: &str,
    connection: &mut sqlx::PgConnection,
) -> Result<(), PostgresError> {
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
    sqlx::query("SELECT pg_advisory_xact_lock(734_220_003)")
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

#[cfg(any(test, feature = "test-support"))]
async fn grant_test_runtime_privileges(
    connection: &mut sqlx::PgConnection,
    schema: &str,
) -> Result<(), PostgresError> {
    // Apply grants and the append-only events revoke atomically so concurrent
    // shared-schema readers never observe a half-granted schema.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "BEGIN;\n\
         GRANT USAGE ON SCHEMA {schema} TO neha_runtime;\n\
         GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA {schema} TO neha_runtime;\n\
         GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA {schema} TO neha_runtime;\n\
         GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA {schema} TO neha_runtime;\n\
         REVOKE UPDATE, DELETE ON {schema}.events FROM neha_runtime;\n\
         COMMIT;\n"
    )))
    .execute(&mut *connection)
    .await?;
    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
async fn shared_space_schema_ready_on_runtime(pool: &PgPool, expected_schema: &str) -> bool {
    let row: Result<(String, i64, Option<i64>), sqlx::Error> = sqlx::query_as(
        "SELECT current_schema()::text, version, min_reader_version FROM neha_schema LIMIT 1",
    )
    .fetch_one(pool)
    .await;
    matches!(
        row,
        Ok((schema, version, Some(min_reader)))
            if schema == expected_schema
                && version == crate::schema::SCHEMA_VERSION
                && min_reader == crate::schema::SCHEMA_VERSION
    )
}

#[cfg(any(test, feature = "test-support"))]
async fn shared_space_schema_ready_on_admin(
    connection: &mut sqlx::PgConnection,
    schema: &str,
) -> Result<bool, PostgresError> {
    let table_exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(format!("{schema}.neha_schema"))
        .fetch_one(&mut *connection)
        .await?;
    if !table_exists {
        return Ok(false);
    }
    let granted: bool =
        sqlx::query_scalar("SELECT has_table_privilege('neha_runtime', $1, 'SELECT')")
            .bind(format!("{schema}.neha_schema"))
            .fetch_one(&mut *connection)
            .await?;
    if !granted {
        return Ok(false);
    }
    let row: Option<(i64, Option<i64>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT version, min_reader_version FROM {schema}.neha_schema LIMIT 1"
    )))
    .fetch_optional(&mut *connection)
    .await?;
    Ok(matches!(
        row,
        Some((version, Some(min_reader)))
            if version == crate::schema::SCHEMA_VERSION
                && min_reader == crate::schema::SCHEMA_VERSION
    ))
}

/// Creates an isolated schema and pool using a caller-supplied owner initializer.
#[cfg(any(test, feature = "test-support"))]
pub async fn test_pool_with<F>(url: &str, init: F) -> Result<(Arc<PgPool>, String), PostgresError>
where
    F: for<'a> FnOnce(
        &'a mut sqlx::PgConnection,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<(), crate::schema::SchemaError>,
    >,
{
    let schema = format!("neha_test_{}", uuid::Uuid::new_v4().simple());
    let parsed = url.parse::<PgConnectOptions>()?;
    let admin_options = parsed.clone().statement_cache_capacity(0);
    let mut connection = sqlx::postgres::PgConnection::connect_with(&admin_options).await?;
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
    grant_test_runtime_privileges(&mut connection, &schema).await?;
    let granted: bool =
        sqlx::query_scalar("SELECT has_table_privilege('neha_runtime', $1, 'SELECT')")
            .bind(format!("{schema}.neha_schema"))
            .fetch_one(&mut connection)
            .await?;
    assert!(granted, "the runtime role must read schema metadata");
    connection.close().await?;
    let runtime_options = parsed
        .username("neha_runtime")
        .password("neha_runtime")
        .options([("search_path", format!("{schema},public"))])
        .statement_cache_capacity(0);
    let pool = Arc::new(build_pool(url, Some(runtime_options)).await?);
    let search_path: String = sqlx::query_scalar("SHOW search_path")
        .fetch_one(&*pool)
        .await?;
    assert_eq!(search_path, format!("{schema},public"));
    Ok((pool, schema))
}

/// Opens a runtime pool pointed at a pre-initialized Space-only schema shared
/// across read-only-schema tests in the same test database.
///
/// The schema name is deterministic per `SCHEMA_VERSION` so separate
/// `cargo nextest` processes share one initialized schema without repeating
/// 160+ DDL statements per test. Callers must isolate rows with fresh random
/// `space_id` values (enforced by RLS) and must never mutate schema DDL,
/// triggers, roles, or schema-global tables. Unlike `test_pool_shared_with`,
/// this helper never runs `ALTER DATABASE`.
#[cfg(any(test, feature = "test-support"))]
pub async fn test_pool_shared_space(url: &str) -> Result<(Arc<PgPool>, String), PostgresError> {
    let schema = format!("neha_test_space_shared_v{}", crate::schema::SCHEMA_VERSION);
    let parsed = url.parse::<PgConnectOptions>()?;
    let runtime_options = parsed
        .clone()
        .username("neha_runtime")
        .password("neha_runtime")
        .options([("search_path", format!("{schema},public"))])
        .statement_cache_capacity(0);

    // Fast path: once another test process has initialized the shared schema,
    // skip the admin connection, advisory lock, and all DDL completely.
    if let Ok(pool) = build_pool(url, Some(runtime_options.clone())).await {
        if shared_space_schema_ready_on_runtime(&pool, &schema).await {
            return Ok((Arc::new(pool), schema));
        }
        pool.close().await;
    }

    let admin_options = parsed.statement_cache_capacity(0);
    let mut connection = sqlx::postgres::PgConnection::connect_with(&admin_options).await?;
    ensure_test_runtime_role(url, &mut connection).await?;
    sqlx::query("SELECT pg_advisory_lock(734_220_006)")
        .execute(&mut connection)
        .await?;
    let init_result: Result<(), PostgresError> = async {
        if !shared_space_schema_ready_on_admin(&mut connection, &schema).await? {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "DROP SCHEMA IF EXISTS {schema} CASCADE;\n\
                 CREATE SCHEMA {schema};\n\
                 SET search_path TO {schema}, public;\n"
            )))
            .execute(&mut connection)
            .await?;
            schema::initialize_connection(&mut connection).await?;
            grant_test_runtime_privileges(&mut connection, &schema).await?;
        }
        Ok(())
    }
    .await;
    let _ = sqlx::query("SELECT pg_advisory_unlock(734_220_006)")
        .execute(&mut connection)
        .await;
    let close_result = connection.close().await;
    init_result?;
    close_result?;

    let pool = Arc::new(build_pool(url, Some(runtime_options)).await?);
    let search_path: String = sqlx::query_scalar("SHOW search_path")
        .fetch_one(&*pool)
        .await?;
    assert_eq!(search_path, format!("{schema},public"));
    Ok((pool, schema))
}

/// Creates an isolated Space-only schema and pool for contract tests.
#[cfg(any(test, feature = "test-support"))]
pub async fn test_pool(url: &str) -> Result<(Arc<PgPool>, String), PostgresError> {
    test_pool_with(url, |connection| {
        Box::pin(schema::initialize_connection(connection))
    })
    .await
}

/// Opens an owner-role pool for failure-injection tests in one fixture schema.
#[cfg(any(test, feature = "test-support"))]
pub async fn test_admin_pool(url: &str, schema: &str) -> Result<PgPool, PostgresError> {
    let options = url
        .parse::<PgConnectOptions>()?
        .options([("search_path", format!("{schema},public"))]);
    build_pool(url, Some(options)).await
}

/// Creates one shared contract schema using a caller-supplied owner initializer.
#[cfg(any(test, feature = "test-support"))]
pub async fn test_pool_shared_with<F>(
    url: &str,
    init: F,
) -> Result<(Arc<PgPool>, String), PostgresError>
where
    F: for<'a> FnOnce(
        &'a mut sqlx::PgConnection,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<(), crate::schema::SchemaError>,
    >,
{
    let schema = "neha_contract".to_owned();
    let parsed = url.parse::<PgConnectOptions>()?;
    let admin_base = parsed.clone().statement_cache_capacity(0);
    let mut connection = sqlx::postgres::PgConnection::connect_with(&admin_base).await?;
    ensure_test_runtime_role(url, &mut connection).await?;
    sqlx::query("CREATE SCHEMA IF NOT EXISTS neha_contract")
        .execute(&mut connection)
        .await?;
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&mut connection)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "ALTER DATABASE \"{}\" SET search_path = neha_contract, public",
        database.replace('"', "\"\"")
    )))
    .execute(&mut connection)
    .await?;
    connection.close().await?;
    let admin_scoped = parsed
        .clone()
        .options([("search_path", "neha_contract,public")])
        .statement_cache_capacity(0);
    let mut scoped = sqlx::postgres::PgConnection::connect_with(&admin_scoped).await?;
    init(&mut scoped).await?;
    grant_test_runtime_privileges(&mut scoped, &schema).await?;
    scoped.close().await?;
    let runtime_options = parsed
        .username("neha_runtime")
        .password("neha_runtime")
        .options([("search_path", "neha_contract,public")])
        .statement_cache_capacity(0);
    let pool = Arc::new(build_pool(url, Some(runtime_options)).await?);
    Ok((pool, schema))
}

#[cfg(test)]
pub(crate) async fn test_pool_shared(url: &str) -> Result<(Arc<PgPool>, String), PostgresError> {
    test_pool_shared_with(url, |connection| {
        Box::pin(schema::initialize_connection(connection))
    })
    .await
}

/// Returns the persistent Space id for a single-Space PostgreSQL deployment.
pub fn space_id_for_home(home: &Home, supplied: Option<&str>) -> Result<Id, PostgresError> {
    if let Some(supplied) = supplied {
        return supplied.parse().map_err(|error| {
            PostgresError::Config(format!("the hosted Space identity is invalid: {error}"))
        });
    }
    let path = home.root().join("state").join("postgres-space-id");
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            return text.trim().parse().map_err(|error| {
                PostgresError::Config(format!(
                    "the stored PostgreSQL Space identity is invalid: {error}"
                ))
            });
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let id = Id::new();
    std::fs::write(&path, format!("{id}\n"))?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::{Author, EventDraft, EventKind};
    use neha::role::Role;
    use neha::seq::Seq;
    use serde_json::json;

    use super::{PgConnectOptions, build_pool, schema, test_pool, verify_runtime_role};
    use crate::identity::Identity;
    use crate::store::{AppendRequest, Store};

    #[test]
    fn cluster_requires_s3_and_a_kek() {
        let error = super::validate_cluster_config(None).unwrap_err();
        assert!(error.to_string().contains("S3"));
        let storage = crate::config::S3Storage {
            bucket: "neha".to_owned(),
            region: "us-east-1".to_owned(),
            endpoint: "http://127.0.0.1:8333".to_owned(),
            prefix: String::new(),
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        };
        let error =
            super::validate_cluster_config(Some(&crate::config::Storage::S3(storage))).unwrap_err();
        assert!(error.to_string().contains("NEHA_KEK"));
    }

    #[tokio::test]
    async fn postgres_fresh_and_expanded_baselines_keep_their_version_matrix() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL version matrix test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (_runtime, schema) = test_pool(&url).await.unwrap();
        let admin = super::test_admin_pool(&url, &schema).await.unwrap();
        let space: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&admin)
                .await
                .unwrap();
        assert_eq!(
            space,
            (crate::schema::SCHEMA_VERSION, crate::schema::SCHEMA_VERSION)
        );

        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(crate::schema::SCHEMA_VERSION - 1)
            .execute(&admin)
            .await
            .unwrap();
        super::schema::initialize(&admin).await.unwrap();
        let expanded: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&admin)
                .await
                .unwrap();
        assert_eq!(
            expanded,
            (
                crate::schema::SCHEMA_VERSION - 1,
                crate::schema::SCHEMA_VERSION - 1
            )
        );
    }

    #[tokio::test]
    async fn postgres_refuses_a_baseline_older_than_the_supported_rollout() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL upgrade: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (_runtime, schema) = test_pool(&url).await.unwrap();
        // The runtime pool owns none of the objects, so the older baseline
        // is rebuilt through the owner's pool.
        let pool = super::test_admin_pool(&url, &schema).await.unwrap();

        // Take the record back to a baseline older than the supported rollout
        // window, the way a Space that started on an unsupported build still is.
        for statement in [
            "DROP TABLE IF EXISTS space_worker_cleanups",
            "UPDATE neha_schema SET version = 34",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&pool)
                .await
                .unwrap();
        }

        let error = super::schema::initialize(&pool).await.unwrap_err();
        let oldest = schema::OLDEST_SUPPORTED_SPACE_VERSION;
        assert!(
            error.to_string().contains(&format!(
                "supported Space versions are {oldest} through {}",
                crate::schema::SCHEMA_VERSION
            )),
            "{error}"
        );
        let error = super::verify_schema_versions(&_runtime).await.unwrap_err();
        assert!(
            error.to_string().contains(&format!("older than {oldest}")),
            "{error}"
        );
        let version: i64 = sqlx::query_scalar("SELECT version FROM neha_schema")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(version, 34, "startup rebased an unsupported database");
        let cleanup_table: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM information_schema.tables \
             WHERE table_schema = current_schema() AND table_name = 'space_worker_cleanups')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(
            !cleanup_table,
            "startup added objects to an unsupported baseline"
        );
    }

    #[tokio::test]
    async fn postgres_record_round_trip_and_fail_closed_isolation() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL contract: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let store = Store::open_postgres((*pool).clone(), space).await.unwrap();
        let identity = Identity::open_postgres_fenced(
            (*pool).clone(),
            space,
            store.space_lease().expect("the Store holds its lease"),
        )
        .await
        .unwrap();
        let account = identity
            .create_delegated_account("neha-host", "test:owner", "Owner", Role::Owner)
            .await
            .unwrap();
        assert_eq!(account.role, Role::Owner);
        let user = Id::new();
        store
            .append(AppendRequest::new(
                Id::new(),
                "postgres:smoke",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
            ))
            .await
            .unwrap();
        assert_eq!(store.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());

        let unscoped: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events")
            .fetch_one(&*pool)
            .await
            .unwrap();
        assert_eq!(
            unscoped, 0,
            "forced RLS must fail closed without a Space scope"
        );
        let mut transaction = (*pool).clone().begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(Id::new().to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        let wrong_scope: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events")
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
        assert_eq!(wrong_scope, 0, "a wrong Space scope must fail closed");
        transaction.rollback().await.unwrap();
        let mut transaction = (*pool).clone().begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(Id::new().to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        let error = sqlx::query("INSERT INTO events (space_id, seq, kind, class, version, at, author, command, data) VALUES ($1, 2, 'x', 'presentation', 1, 0, '{}', NULL, '{}')")
            .bind(*space.as_uuid())
            .execute(&mut *transaction)
            .await
            .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("42501"),
            "RLS must reject an explicit Space that differs from the GUC"
        );
        transaction.rollback().await.unwrap();
        let mut transaction = (*pool).clone().begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("INSERT INTO events (space_id, seq, kind, class, version, at, author, command, data) VALUES ($1, 2, 'x', 'presentation', 1, 0, '{}', NULL, '{}')")
            .bind(*space.as_uuid())
            .execute(&mut *transaction)
            .await
            .unwrap();
        transaction.rollback().await.unwrap();
        assert!(
            sqlx::query("INSERT INTO events (space_id, seq, kind, class, version, at, author, command, data) VALUES (gen_random_uuid(), 1, 'x', 'authority', 1, 0, '{}', NULL, '{}')")
                .execute(&*pool)
                .await
                .is_err()
        );

        store.close().await.unwrap();
        let reopened = Store::open_postgres((*pool).clone(), space).await.unwrap();
        assert_eq!(
            reopened.last_seq().await.unwrap(),
            Seq::from_i64(1).unwrap()
        );
        reopened.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_superuser_cannot_be_the_runtime_role() {
        let Some(url) = crate::postgres::test_database_url() else {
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
        let Some(url) = crate::postgres::test_database_url() else {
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
        let Some(url) = crate::postgres::test_database_url() else {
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
            "CREATE TABLE {table} (id integer)"
        )))
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} OWNER TO {role}"
        )))
        .execute(&admin)
        .await
        .unwrap();
        let options = url
            .parse::<PgConnectOptions>()
            .unwrap()
            .username(&role)
            .password("neha_owner");
        let pool = build_pool(&url, Some(options)).await.unwrap();
        let error = verify_runtime_role(&pool).await.unwrap_err();
        assert!(
            error.to_string().contains("must not own Neha tables"),
            "{error}"
        );
        pool.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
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
        assert_eq!(super::test_database_url_from(None, None), None);
        assert_eq!(super::test_database_url_from(None, Some("0")), None);
        assert_eq!(super::test_database_url_from(None, Some("")), None);
        assert_eq!(super::test_database_url_from(Some(""), Some("0")), None);
        assert_eq!(super::test_database_url_from(Some("0"), Some("0")), None);
        assert_eq!(
            super::test_database_url_from(Some("  postgres://neha@127.0.0.1/neha "), Some("1")),
            Some("postgres://neha@127.0.0.1/neha".to_owned())
        );
    }

    #[test]
    #[should_panic(expected = "NEHA_TEST_REQUIRE_POSTGRES is set")]
    fn postgres_test_database_url_fails_closed_without_a_url_when_required() {
        super::test_database_url_from(None, Some("1"));
    }

    #[test]
    #[should_panic(expected = "NEHA_TEST_REQUIRE_POSTGRES is set")]
    fn postgres_test_database_url_fails_closed_on_an_empty_url_when_required() {
        super::test_database_url_from(Some(""), Some("1"));
    }

    #[test]
    #[should_panic(expected = "NEHA_TEST_REQUIRE_POSTGRES is set")]
    fn postgres_test_database_url_fails_closed_on_a_placeholder_url_when_required() {
        super::test_database_url_from(Some("0"), Some("1"));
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
        super::test_database_url();
        unreachable!("test_database_url returned without a usable URL");
    }

    #[tokio::test]
    async fn startup_verifies_the_guard_in_the_active_schema() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL guard verification test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_GUARD_VERIFY_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            // The owner repair grants EXECUTE only with the production runtime
            // role configured; run it in a child so the environment is not
            // process-global.
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "startup_verifies_the_guard_in_the_active_schema",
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
                "guard verification child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = super::test_admin_pool(&url, &schema).await.unwrap();
        super::verify_schema_versions(&pool).await.unwrap();

        // A same-named function in another schema on the search path must not
        // satisfy the check: the guard must live in the active schema.
        let decoy = format!("neha_decoy_{}", uuid::Uuid::new_v4().simple());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE SCHEMA {decoy};\n\
             GRANT USAGE ON SCHEMA {decoy} TO neha_runtime;\n\
             CREATE FUNCTION {decoy}.neha_purge_space_events(target_space UUID) \
             RETURNS BIGINT LANGUAGE sql SECURITY DEFINER AS 'SELECT 0';\n\
             GRANT EXECUTE ON FUNCTION {decoy}.neha_purge_space_events(UUID) TO neha_runtime;"
        )))
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query("DROP FUNCTION neha_purge_space_events(UUID)")
            .execute(&admin)
            .await
            .unwrap();
        let options = url
            .parse::<PgConnectOptions>()
            .unwrap()
            .username("neha_runtime")
            .password("neha_runtime")
            .options([("search_path", format!("{schema},{decoy},public"))])
            .statement_cache_capacity(0);
        let decoy_pool = build_pool(&url, Some(options)).await.unwrap();
        let error = super::verify_schema_versions(&decoy_pool)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("no event-delete guard"),
            "{error}"
        );
        decoy_pool.close().await;
        super::initialize(&admin).await.unwrap();
        super::verify_schema_versions(&pool).await.unwrap();

        // The guard must be SECURITY DEFINER.
        sqlx::query(
            "CREATE OR REPLACE FUNCTION neha_purge_space_events(target_space UUID) \
             RETURNS BIGINT LANGUAGE sql AS 'SELECT 0'",
        )
        .execute(&admin)
        .await
        .unwrap();
        let error = super::verify_schema_versions(&pool).await.unwrap_err();
        assert!(error.to_string().contains("SECURITY DEFINER"), "{error}");
        super::initialize(&admin).await.unwrap();

        // The configured runtime role must be able to execute the guard.
        sqlx::query("REVOKE EXECUTE ON FUNCTION neha_purge_space_events(UUID) FROM neha_runtime")
            .execute(&admin)
            .await
            .unwrap();
        let error = super::verify_schema_versions(&pool).await.unwrap_err();
        assert!(error.to_string().contains("cannot execute"), "{error}");
        super::initialize(&admin).await.unwrap();
        super::verify_schema_versions(&pool).await.unwrap();

        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {decoy} CASCADE")))
            .execute(&admin)
            .await
            .unwrap();
        pool.close().await;
    }

    #[tokio::test]
    async fn space_permits_reserve_capacity_for_other_spaces_and_heartbeats() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL fairness test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let max = std::env::var("NEHA_PG_MAX_CONNECTIONS")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(10);
        let hot = Id::new();
        let other = Id::new();
        let semaphore = super::space_semaphore(hot);
        assert_eq!(semaphore.available_permits(), max.saturating_sub(2).max(1));
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let control_pool = super::control_pool_from(&pool).await.unwrap();
        let node =
            super::cluster::ClusterNode::start(control_pool.clone(), "test".to_owned(), "default")
                .await
                .unwrap();
        let lease = super::lease::SpaceLease::acquire(control_pool.clone(), hot, node)
            .await
            .unwrap();
        let mut held = Vec::new();
        for _ in 0..max.saturating_sub(2).max(1) {
            let permit = semaphore.clone().acquire_owned().await.unwrap();
            let connection = pool.acquire().await.unwrap();
            held.push((permit, connection));
        }
        let mut other_tx = crate::db::ScopedPgTx::begin_read(&pool, other)
            .await
            .unwrap();
        let value: i32 = sqlx::query_scalar("SELECT 1")
            .fetch_one(other_tx.conn_mut())
            .await
            .unwrap();
        other_tx.commit().await.unwrap();
        assert_eq!(value, 1);
        assert!(super::lease::renew_for_test(&lease).await.unwrap());
        lease.release().await.unwrap();
        let heartbeat: i32 = sqlx::query_scalar("SELECT 1")
            .fetch_one(&control_pool)
            .await
            .unwrap();
        assert_eq!(heartbeat, 1);
        drop(held);
    }

    #[tokio::test]
    async fn shared_space_test_pool_reuses_one_schema_and_keeps_append_only_events() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL shared-space test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let ((first_pool, first_schema), (second_pool, second_schema)) = tokio::try_join!(
            super::test_pool_shared_space(&url),
            super::test_pool_shared_space(&url)
        )
        .unwrap();
        assert_eq!(first_schema, second_schema);
        assert_eq!(
            first_schema,
            format!("neha_test_space_shared_v{}", crate::schema::SCHEMA_VERSION)
        );
        let can_delete: bool =
            sqlx::query_scalar("SELECT has_table_privilege('neha_runtime', $1, 'DELETE')")
                .bind(format!("{first_schema}.events"))
                .fetch_one(&*first_pool)
                .await
                .unwrap();
        assert!(!can_delete, "shared schema keeps events append-only");
        first_pool.close().await;
        second_pool.close().await;
    }
}
