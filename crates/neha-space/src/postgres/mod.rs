//! Optional PostgreSQL support.
//!
//! One process shares a business pool and an isolated control pool for a
//! database URL. Space queries carry an
//! explicit `space_id` predicate and set a transaction-local GUC for the
//! forced row-level-security policy. Neither mechanism uses session state, so
//! PgBouncer transaction pooling can reuse any connection.

pub(crate) mod cluster;
pub(crate) mod lease;
mod migrate_schema;
mod query;
mod schema;

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use neha::id::Id;
#[cfg(any(test, feature = "test-support"))]
use sqlx::Connection;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use thiserror::Error;

use crate::config::DeploymentMode;
use crate::config::Storage;
use crate::home::Home;

#[cfg(test)]
pub(crate) use migrate_schema::expand;
pub use migrate_schema::{SchemaMigration, SchemaMigrationReport, migrate_schema};
#[allow(unused_imports)]
pub(crate) use query::{
    PgQuery, pg_query, pg_query_as, pg_query_scalar, space_query, space_query_control,
    space_query_scalar, space_raw_query, space_raw_query_as, space_raw_query_scalar,
};
pub(crate) use schema::{
    RETIRED_SPACE_TABLES, SPACE_TABLES, existing_tables, host_v11_schema_present,
    host_v12_schema_present, initialize, v37_tables_present, v38_tables_present,
    v40_tables_present, v42_tables_present,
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

fn pool_max_connections() -> u32 {
    std::env::var("NEHA_PG_MAX_CONNECTIONS")
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .filter(|value| *value > 0)
        .unwrap_or(10)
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
pub(crate) struct PgPools {
    /// The pool used by Record, Identity, and Hosting queries.
    pub business: Arc<PgPool>,
    /// The two-connection pool used by lease heartbeats and maintenance locks.
    pub control: Arc<PgPool>,
}

/// Reads and validates `NEHA_DATABASE_URL` for the selected topology.
pub async fn database_from_env(deployment: DeploymentMode) -> Result<Database, PostgresError> {
    let Some(value) = std::env::var_os("NEHA_DATABASE_URL") else {
        if deployment.is_cluster() {
            return Err(PostgresError::Config(
                "a Cluster deployment requires NEHA_DATABASE_URL to name PostgreSQL".to_owned(),
            ));
        }
        return Ok(Database::Sqlite);
    };
    let value = value
        .to_str()
        .ok_or_else(|| PostgresError::Config("NEHA_DATABASE_URL is not UTF-8".to_owned()))?;
    let value = value.trim();
    if value.is_empty() || value == "sqlite://" || value.starts_with("sqlite:") {
        if deployment.is_cluster() {
            return Err(PostgresError::Config(
                "a Cluster deployment requires PostgreSQL, not SQLite".to_owned(),
            ));
        }
        return Ok(Database::Sqlite);
    }
    if deployment == DeploymentMode::Local {
        return Err(PostgresError::Config(
            "a Local deployment uses SQLite; PostgreSQL is for Standalone or Cluster".to_owned(),
        ));
    }
    if !(value.starts_with("postgres://") || value.starts_with("postgresql://")) {
        return Err(PostgresError::Config(
            "NEHA_DATABASE_URL must be a postgres:// or postgresql:// URL".to_owned(),
        ));
    }
    let pools = shared_pools(value).await?;
    if let Ok(init_url) = std::env::var("NEHA_PG_INIT_DATABASE_URL") {
        let owner = build_pool(init_url.trim(), None).await?;
        initialize(&owner).await?;
        owner.close().await;
    }
    verify_runtime_role(&pools.business).await?;
    Ok(Database::Postgres(pools))
}

/// Validates the production deployment matrix shared by both server entries.
pub async fn startup_database(
    deployment: DeploymentMode,
    storage: Option<&Storage>,
) -> Result<Database, PostgresError> {
    startup_database_with_resources(deployment, storage, true).await
}

/// Starts the database after validating one Hosting request plane.
pub async fn startup_database_with_resources(
    deployment: DeploymentMode,
    storage: Option<&Storage>,
    space_resources: bool,
) -> Result<Database, PostgresError> {
    crate::config::validate_startup_config_with_resources(deployment, storage, space_resources)
        .map_err(|error| PostgresError::Config(error.to_string()))?;
    let database = database_from_env(deployment).await?;
    verify_schema_versions(match &database {
        Database::Postgres(pools) => &pools.business,
        Database::Sqlite => return Ok(database),
    })
    .await?;
    Ok(database)
}

/// Validates the Cluster-only storage and key-encryption requirements.
#[cfg(test)]
pub fn validate_cluster_config(storage: Option<&Storage>) -> Result<(), PostgresError> {
    crate::config::validate_cluster_storage(storage)
        .map_err(|error| PostgresError::Config(error.to_string()))
}

/// Reads the baseline versions without performing owner DDL.
pub async fn verify_schema_versions(pool: &PgPool) -> Result<(), PostgresError> {
    let mut connection = pool.acquire().await?;
    for (table, supported, current) in [
        (
            "neha_schema",
            crate::schema::build_schema_version(),
            crate::schema::SCHEMA_VERSION,
        ),
        (
            "host_schema",
            crate::hosting::store::build_schema_version(),
            crate::hosting::store::SCHEMA_VERSION,
        ),
    ] {
        let found: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT version FROM {table}")))
                .fetch_one(&mut *connection)
                .await?;
        if found > current {
            return Err(crate::schema::SchemaError::TooNew { found, supported }.into());
        }
        let oldest_supported = if table == "neha_schema" {
            schema::OLDEST_SUPPORTED_SPACE_VERSION
        } else {
            schema::OLDEST_SUPPORTED_HOST_VERSION
        };
        if found < oldest_supported {
            return Err(PostgresError::Config(format!(
                "{table} schema version {found} is older than {oldest_supported}; supported {table} versions are {oldest_supported} through {current}; restore a supported backup or migrate it offline"
            )));
        }
        let has_minimum =
            schema::column_exists(&mut connection, table, "min_reader_version").await?;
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
        if table == "neha_schema"
            && supported == crate::schema::SCHEMA_VERSION
            && (!schema::v37_tables_present(&mut connection).await?
                || !schema::v38_tables_present(&mut connection).await?
                || !schema::v40_tables_present(&mut connection).await?
                || !schema::v42_tables_present(&mut connection).await?)
        {
            return Err(PostgresError::Config(
                "the PostgreSQL schema has no schema 37, 38, 40, or 41 objects; run migrate-schema --expand before startup"
                    .to_owned(),
            ));
        }
        if table == "neha_schema" && supported == crate::schema::SCHEMA_VERSION {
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
        if table == "host_schema" && supported == crate::hosting::store::SCHEMA_VERSION {
            let v11_ready = found != crate::hosting::store::SCHEMA_VERSION - 2
                || schema::host_v11_schema_present(&mut connection).await?;
            if !v11_ready || !schema::host_v12_schema_present(&mut connection).await? {
                return Err(PostgresError::Config(format!(
                    "{table} schema version {found} has no Host schema 11/12 objects; run migrate-schema --expand before startup"
                )));
            }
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

/// Returns the business pool and its physically isolated control pool.
pub async fn shared_pools(url: &str) -> Result<Arc<PgPools>, PostgresError> {
    let business = shared_pool(url).await?;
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

pub(crate) async fn build_pool(
    url: &str,
    options: Option<PgConnectOptions>,
) -> Result<PgPool, PostgresError> {
    let max_connections = match std::env::var("NEHA_PG_MAX_CONNECTIONS") {
        Ok(value) => value.trim().parse::<u32>().map_err(|_| {
            PostgresError::Config("NEHA_PG_MAX_CONNECTIONS must be a positive integer".to_owned())
        })?,
        Err(_) => pool_max_connections(),
    };
    if max_connections < 2 {
        return Err(PostgresError::Config(
            "NEHA_PG_MAX_CONNECTIONS must be at least 2".to_owned(),
        ));
    }
    let statement_cache_capacity = match std::env::var("NEHA_PG_STATEMENT_CACHE") {
        Ok(value) => value.trim().parse::<usize>().map_err(|_| {
            PostgresError::Config(
                "NEHA_PG_STATEMENT_CACHE must be a non-negative integer".to_owned(),
            )
        })?,
        Err(_) => 0,
    };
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
async fn ensure_test_runtime_role(
    connection: &mut sqlx::PgConnection,
) -> Result<(), PostgresError> {
    let role_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_roles WHERE rolname = 'neha_runtime')")
            .fetch_one(&mut *connection)
            .await?;
    if role_exists {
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
    Ok(())
}

/// Creates an isolated schema and pool for contract tests.
#[cfg(any(test, feature = "test-support"))]
pub async fn test_pool(url: &str) -> Result<(Arc<PgPool>, String), PostgresError> {
    let schema = format!("neha_test_{}", uuid::Uuid::new_v4().simple());
    let parsed = url.parse::<PgConnectOptions>()?;
    let admin_options = parsed.clone().statement_cache_capacity(0);
    let mut connection = sqlx::postgres::PgConnection::connect_with(&admin_options).await?;
    ensure_test_runtime_role(&mut connection).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE SCHEMA {schema};\nSET search_path TO {schema}, public;\n"
    )))
    .execute(&mut connection)
    .await?;
    let admin_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut connection)
        .await?;
    assert_eq!(admin_schema, schema);
    schema::initialize_connection(&mut connection).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT USAGE ON SCHEMA {schema} TO neha_runtime;\n\
         GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA {schema} TO neha_runtime;\n\
         GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA {schema} TO neha_runtime;\n\
         GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA {schema} TO neha_runtime;\n\
         REVOKE UPDATE, DELETE ON {schema}.events FROM neha_runtime;\n"
    )))
    .execute(&mut connection)
    .await?;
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

/// Opens an owner-role pool for failure-injection tests in one fixture schema.
#[cfg(any(test, feature = "test-support"))]
pub async fn test_admin_pool(url: &str, schema: &str) -> Result<PgPool, PostgresError> {
    let options = url
        .parse::<PgConnectOptions>()?
        .options([("search_path", format!("{schema},public"))]);
    build_pool(url, Some(options)).await
}

/// Creates one shared contract schema for transaction poolers that do not
/// preserve per-client `options` startup parameters.
#[cfg(test)]
pub async fn test_pool_shared(url: &str) -> Result<(Arc<PgPool>, String), PostgresError> {
    let schema = "neha_contract".to_owned();
    let parsed = url.parse::<PgConnectOptions>()?;
    let admin_base = parsed.clone().statement_cache_capacity(0);
    let mut connection = sqlx::postgres::PgConnection::connect_with(&admin_base).await?;
    ensure_test_runtime_role(&mut connection).await?;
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
    schema::initialize_connection(&mut scoped).await?;
    sqlx::raw_sql(
        "GRANT USAGE ON SCHEMA neha_contract TO neha_runtime;\n\
         GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA neha_contract TO neha_runtime;\n\
         GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA neha_contract TO neha_runtime;\n\
         GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA neha_contract TO neha_runtime;\n\
         REVOKE UPDATE, DELETE ON neha_contract.events FROM neha_runtime;\n",
    )
    .execute(&mut scoped)
    .await?;
    scoped.close().await?;
    let runtime_options = parsed
        .username("neha_runtime")
        .password("neha_runtime")
        .options([("search_path", "neha_contract,public")])
        .statement_cache_capacity(0);
    let pool = Arc::new(build_pool(url, Some(runtime_options)).await?);
    Ok((pool, schema))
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
    use crate::hosting::HostStore;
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
        let host: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
                .fetch_one(&admin)
                .await
                .unwrap();
        assert_eq!(
            space,
            (crate::schema::SCHEMA_VERSION, crate::schema::SCHEMA_VERSION)
        );
        assert_eq!(
            host,
            (
                crate::hosting::store::SCHEMA_VERSION,
                crate::hosting::store::SCHEMA_VERSION
            )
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
        let host: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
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
        assert_eq!(
            host,
            (
                crate::hosting::store::SCHEMA_VERSION,
                crate::hosting::store::SCHEMA_VERSION
            )
        );
    }

    #[tokio::test]
    async fn postgres_login_rechecks_the_password_under_the_account_lock() {
        use sqlx::Connection as _;

        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let store = HostStore::open_postgres((*pool).clone()).await.unwrap();
        let options = url.parse::<PgConnectOptions>().unwrap().options([
            ("search_path", format!("{_schema},public")),
            ("lock_timeout", "100ms".to_owned()),
            ("statement_timeout", "2s".to_owned()),
        ]);
        let blocked_pool = build_pool(&url, Some(options)).await.unwrap();
        let blocked_store = HostStore::open_postgres(blocked_pool.clone())
            .await
            .unwrap();
        let account = store
            .create_account("race@example.com", "Race", "old-hash", false, 1)
            .await
            .unwrap();
        let mut locker = (*pool).clone().acquire().await.unwrap();
        let mut transaction = locker.begin().await.unwrap();
        sqlx::query("SELECT password_hash FROM host_accounts WHERE id = $1 FOR UPDATE")
            .bind(account.id.to_string())
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
        let blocked = blocked_store
            .create_session_checked(account.id, "old-hash", "browser", "", &[12; 32])
            .await
            .unwrap_err();
        match blocked {
            crate::hosting::HostError::Database(sqlx::Error::Database(error)) => {
                assert_eq!(error.code().as_deref(), Some("55P03"), "{error}");
            }
            other => panic!("the checked login must block on the Account lock: {other:?}"),
        }
        sqlx::query("UPDATE host_accounts SET password_hash = 'new-hash' WHERE id = $1")
            .bind(account.id.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let result = store
            .create_session_checked(account.id, "old-hash", "browser", "", &[12; 32])
            .await;
        assert!(matches!(
            result,
            Err(crate::hosting::HostError::AccountDisabled)
        ));
        assert!(store.authenticate(&[12; 32]).await.unwrap().is_none());
        blocked_pool.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn postgres_logout_all_serializes_login_and_reports_only_deleted_roots() {
        use sqlx::Connection as _;

        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let store = HostStore::open_postgres((*pool).clone()).await.unwrap();
        let account = store
            .create_account("logout-race@example.com", "Race", "hash", false, 1)
            .await
            .unwrap();
        let caller = store
            .create_session(account.id, "browser", "", &[20; 32])
            .await
            .unwrap();
        let other = store
            .create_session(account.id, "cli", "Other", &[21; 32])
            .await
            .unwrap();
        let space = Id::new();
        store
            .reserve_space(space, "logout-race", "Race", account.id, 1, None)
            .await
            .unwrap();
        store.activate_space(space).await.unwrap();
        store
            .ensure_space_member(space, account.id, "owner")
            .await
            .unwrap();
        store
            .issue_space_session(space, account.id, caller.id)
            .await
            .unwrap();
        store
            .issue_space_session(space, account.id, other.id)
            .await
            .unwrap();

        let mut locker = (*pool).clone().acquire().await.unwrap();
        let mut transaction = locker.begin().await.unwrap();
        sqlx::query("SELECT id FROM host_accounts WHERE id = $1 FOR UPDATE")
            .bind(account.id.to_string())
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
        let revoke_pool = (*pool).clone();
        let revoke = tokio::spawn(async move {
            let store = HostStore::open_postgres(revoke_pool).await?;
            store.revoke_all_for_caller(account.id, caller.id).await
        });
        let observation = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let blocked: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pg_stat_activity \
                     WHERE wait_event_type = 'Lock' AND pid <> pg_backend_pid())",
                )
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
                if blocked {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        if observation.is_err() {
            let waiting: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
                "SELECT query, wait_event_type, wait_event FROM pg_stat_activity \
                 WHERE wait_event_type IS NOT NULL AND pid <> pg_backend_pid()",
            )
            .fetch_all(&mut *transaction)
            .await
            .unwrap();
            panic!(
                "logout-all must wait for the Account lock; finished={}, waiting={waiting:?}",
                revoke.is_finished()
            );
        }

        let login_pool = (*pool).clone();
        let login = tokio::spawn(async move {
            let store = HostStore::open_postgres(login_pool).await?;
            let session = store
                .create_session_checked(account.id, "hash", "browser", "", &[22; 32])
                .await?;
            let token = store
                .issue_space_session(space, account.id, session.id)
                .await?;
            Ok::<_, crate::hosting::HostError>((session.id, token))
        });
        transaction.commit().await.unwrap();
        let revoked = tokio::time::timeout(std::time::Duration::from_secs(5), revoke)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .unwrap();
        let (survivor, token) = tokio::time::timeout(std::time::Duration::from_secs(5), login)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        for (_, session_id) in &revoked.credentials {
            assert!(
                revoked.sessions.contains(session_id),
                "a notification named a root Session that survived"
            );
        }
        let resolved = store.resolve_space_session(space, &token).await.unwrap();
        if revoked.sessions.contains(&survivor) {
            assert!(resolved.is_none());
        } else {
            assert_eq!(
                resolved.map(|session| session.host_session_id),
                Some(survivor)
            );
        }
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
        let host = HostStore::open_postgres((*pool).clone()).await.unwrap();
        let account = host
            .create_account("host@example.com", "Host", "password-hash", true, 3)
            .await
            .unwrap();
        assert_eq!(
            host.account(account.id)
                .await
                .unwrap()
                .unwrap()
                .email
                .as_deref(),
            Some("host@example.com")
        );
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
        let node = super::cluster::ClusterNode::start(control_pool.clone(), "test".to_owned())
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
        let value: i64 = super::space_query_scalar(other, "SELECT 1")
            .fetch_one(&*pool)
            .await
            .unwrap();
        assert_eq!(value, 1);
        assert!(super::lease::renew_for_test(&lease).await.unwrap());
        lease.release().await.unwrap();
        let heartbeat: i64 = super::pg_query_scalar("SELECT 1")
            .fetch_one(&control_pool)
            .await
            .unwrap();
        assert_eq!(heartbeat, 1);
        drop(held);
    }

    #[tokio::test]
    async fn control_pool_survives_a_full_business_pool() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL control-pool test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let max = super::pool_max_connections() as usize;
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let control_pool = super::control_pool_from(&pool).await.unwrap();
        let first = Id::new();
        let second = Id::new();
        let node = super::cluster::ClusterNode::start(control_pool.clone(), "test".to_owned())
            .await
            .unwrap();
        let first_lease =
            super::lease::SpaceLease::acquire(control_pool.clone(), first, node.clone())
                .await
                .unwrap();
        let second_lease = super::lease::SpaceLease::acquire(control_pool.clone(), second, node)
            .await
            .unwrap();
        let host = crate::hosting::HostStore::open_postgres_with_control(
            (*pool).clone(),
            control_pool.clone(),
        )
        .await
        .unwrap();
        let first_permit = super::space_semaphore(first)
            .clone()
            .acquire_owned()
            .await
            .unwrap();
        let second_permit = super::space_semaphore(second)
            .clone()
            .acquire_owned()
            .await
            .unwrap();
        let mut connections = vec![pool.acquire().await.unwrap(), pool.acquire().await.unwrap()];
        while connections.len() < max {
            connections.push(pool.acquire().await.unwrap());
        }
        let maintenance = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Some(lock) = host.try_maintenance_lock().await.unwrap() {
                    break lock;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("maintenance must not wait for the full business pool");
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                super::lease::renew_for_test(&first_lease).await.unwrap()
                    && super::lease::renew_for_test(&second_lease).await.unwrap()
            })
            .await
            .expect("heartbeats must not wait for the full business pool")
        );
        drop(maintenance);
        drop(connections);
        drop((first_permit, second_permit));
        first_lease.release().await.unwrap();
        second_lease.release().await.unwrap();
    }
}
