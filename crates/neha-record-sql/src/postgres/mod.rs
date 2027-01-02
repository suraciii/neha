//! Optional PostgreSQL support.
//!
//! One process shares a business pool and an isolated control pool for a
//! database URL. Space queries carry an
//! explicit `space_id` predicate and set a transaction-local GUC for the
//! forced row-level-security policy. Neither mechanism uses session state, so
//! PgBouncer transaction pooling can reuse any connection.
//!
//! The generic pool, role, RLS, and advisory-lock primitives live in
//! `neha-sql`; this module re-exports them alongside this crate's PostgreSQL
//! startup, schema admission, and test fixtures. `neha-space` keeps a
//! compatibility facade that forwards to this module.

pub mod cluster;
pub mod lease;
pub mod schema;

use std::sync::Arc;

#[cfg(any(test, feature = "test-support"))]
use sqlx::Connection;
use sqlx::postgres::{PgConnectOptions, PgPool};
use thiserror::Error;

use neha_sql::postgres::{DEFAULT_POOL_MAX_CONNECTIONS, build_pool_with, shared_pools_with};

pub use schema::initialize;
pub use schema::{RETIRED_SPACE_TABLES, SPACE_TABLES, existing_tables};
pub use schema::{
    baseline_space_catalog_present, clean_space_indexes_valid, space_tables_present,
    v63_schema_present, v64_schema_present, v65_schema_present, v66_schema_present,
    v67_schema_present, v68_schema_present, v69_schema_present, v70_schema_present,
    v71_schema_present, v72_schema_present, v73_schema_present, v74_schema_present,
    v75_schema_present, v76_schema_present, v77_schema_present, v78_schema_present,
    v79_schema_present, v80_schema_present, v81_schema_present, v82_schema_present,
    v83_schema_present, v84_schema_present, v86_schema_present, v87_schema_present,
};

#[cfg(any(test, feature = "test-support"))]
pub use schema::clean_space_indexes_valid_excluding;

pub use neha_sql::postgres::{Database, space_semaphore};
pub use neha_sql::postgres::{PgPools, pool_max_connections};
#[cfg(any(test, feature = "test-support"))]
pub use neha_sql::postgres::{test_database_url, test_schema_name};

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

impl From<neha_sql::postgres::PgError> for PostgresError {
    fn from(error: neha_sql::postgres::PgError) -> Self {
        match error {
            neha_sql::postgres::PgError::Database(error) => Self::Database(error),
            neha_sql::postgres::PgError::Config(message) => Self::Config(message),
        }
    }
}

/// Opens the database described by a pre-parsed [`neha::config::DatabasePlan`],
/// running `init_owner` when an owner-role initialization URL is configured.
///
/// This never reads process environment variables.
pub async fn open_database_with_init<F, Fut>(
    plan: &neha::config::DatabasePlan,
    init_owner: F,
) -> Result<Database, PostgresError>
where
    F: FnOnce(PgPool) -> Fut,
    Fut: std::future::Future<Output = Result<(), crate::schema::SchemaError>>,
{
    let neha::config::DatabasePlan::Postgres {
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

/// Opens the database described by a pre-parsed [`neha::config::DatabasePlan`]
/// for a standalone Space server.
pub async fn open_database(plan: &neha::config::DatabasePlan) -> Result<Database, PostgresError> {
    open_database_with_init(plan, |owner| async move { initialize(&owner).await }).await
}

/// Opens and schema-checks the Space database from a pre-parsed [`neha::config::DatabasePlan`].
pub async fn startup_database_from_plan(
    plan: &neha::config::DatabasePlan,
) -> Result<Database, PostgresError> {
    let database = open_database(plan).await?;
    verify_schema_versions(match &database {
        Database::Postgres(pools) => &pools.business,
        Database::Sqlite => return Ok(database),
    })
    .await?;
    Ok(database)
}

/// Verifies one baseline schema version table and its `min_reader_version` gate.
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
            Some(minimum) if minimum < oldest_supported => {
                return Err(PostgresError::Config(format!(
                    "{table} min_reader_version {minimum} is older than {oldest_supported}; supported {table} minimum reader versions are {oldest_supported} through {current}; restore a supported backup or migrate it offline"
                )));
            }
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
    #[cfg(any(test, feature = "test-support"))]
    let cache_key = {
        // Shared read-only test schemas are initialized once per test run and
        // cannot drift under a single PostgreSQL instance; skip the full
        // catalog probe after the first successful verification across
        // nextest processes.
        let options = pool.connect_options();
        let (database, schema, schema_oid, user, postmaster_start): (
            String,
            String,
            String,
            String,
            String,
        ) = sqlx::query_as(
            "SELECT current_database()::text, current_schema()::text, \
                    COALESCE((SELECT n.oid::text FROM pg_catalog.pg_namespace n WHERE n.nspname = current_schema()), ''), \
                    current_user::text, pg_postmaster_start_time()::text",
        )
        .fetch_one(&mut *connection)
        .await?;
        let key = shared_verify_cache::space_key(
            options.get_host(),
            options.get_port(),
            &database,
            &schema,
            &schema_oid,
            &user,
            &postmaster_start,
            supported,
            current,
        );
        if let Some(key) = &key
            && shared_verify_cache::contains(key)
        {
            return Ok(());
        }
        key
    };
    verify_version_table(
        &mut connection,
        "neha_schema",
        supported,
        current,
        schema::OLDEST_SUPPORTED_SPACE_VERSION,
    )
    .await?;
    if supported == current {
        if !schema::space_tables_present(&mut connection).await?
            || !schema::baseline_space_catalog_present(&mut connection).await?
        {
            return Err(PostgresError::Config(
                "the PostgreSQL schema is missing required Space baseline objects (tables, columns, or the page_public_links token index); restore a supported backup or rebuild the Space schema"
                    .to_owned(),
            ));
        }
        if !schema::v63_schema_present(&mut connection).await?
            || !schema::v64_schema_present(&mut connection).await?
            || !schema::v65_schema_present(&mut connection).await?
            || !schema::v66_schema_present(&mut connection).await?
            || !schema::v67_schema_present(&mut connection).await?
            || !schema::v68_schema_present(&mut connection).await?
            || !schema::v69_schema_present(&mut connection).await?
            || !schema::v70_schema_present(&mut connection).await?
            || !schema::v71_schema_present(&mut connection).await?
            || !schema::v72_schema_present(&mut connection).await?
            || !schema::v73_schema_present(&mut connection).await?
            || !schema::v74_schema_present(&mut connection).await?
            || !schema::v75_schema_present(&mut connection).await?
            || !schema::v76_schema_present(&mut connection).await?
            || !schema::v77_schema_present(&mut connection).await?
            || !schema::v78_schema_present(&mut connection).await?
            || !schema::v79_schema_present(&mut connection).await?
            || !schema::v80_schema_present(&mut connection).await?
            || !schema::v81_schema_present(&mut connection).await?
            || !schema::v82_schema_present(&mut connection).await?
            || !schema::v83_schema_present(&mut connection).await?
            || !schema::v84_schema_present(&mut connection).await?
            || !schema::v86_schema_present(&mut connection).await?
            || !schema::v87_schema_present(&mut connection).await?
            || !schema::clean_space_indexes_valid(&mut connection).await?
        {
            return Err(PostgresError::Config(
                "the PostgreSQL schema is missing schema 63/64/65/66 objects, schema 67 indexes, schema 68 update policy, schema 69 usage-total objects, schema 70 reservation table, schema 71 conversation columns, schema 72 message source column, schema 73 task title/group archive columns, schema 74 read-watermark table, schema 75 background-process origin column, schema 76 memory-tombstone table, schema 77 event-fact columns and run-steers table, schema 78 command actor column, schema 79 Workspace archive multipart upload column, schema 80 space limits column, schema 81 task state columns, schema 82 application policy columns, schema 83 deferred wakes, schema 84 thread/task archive columns, schema 86 per-member MCP OAuth client overrides, schema 87 work progress columns, or valid clean indexes; run migrate-schema --expand before startup"
                    .to_owned(),
            ));
        }
        // Resolve every event-delete guard function in the active schema, not
        // through an unqualified search-path lookup that another schema could satisfy.
        for signature in schema::EVENT_DELETE_GUARD_SIGNATURES {
            let guard: Option<(bool, bool)> = sqlx::query_as(
                "SELECT p.prosecdef, \
                        pg_catalog.has_function_privilege(current_user, p.oid, 'EXECUTE') \
                 FROM pg_catalog.pg_proc p \
                 WHERE p.oid = pg_catalog.to_regprocedure( \
                     pg_catalog.quote_ident(current_schema()) || '.' || $1)",
            )
            .bind(signature)
            .fetch_optional(&mut *connection)
            .await?;
            let Some((security_definer, executable)) = guard else {
                return Err(PostgresError::Config(format!(
                    "the active PostgreSQL schema has no event-delete guard ({signature}); run owner-side schema setup or migrate-schema --expand"
                )));
            };
            if !security_definer {
                return Err(PostgresError::Config(format!(
                    "the PostgreSQL event-delete guard ({signature}) is not SECURITY DEFINER; run owner-side schema setup or migrate-schema --expand"
                )));
            }
            if !executable {
                return Err(PostgresError::Config(format!(
                    "the PostgreSQL runtime role cannot execute the event-delete guard ({signature}); run owner-side schema setup or migrate-schema --expand"
                )));
            }
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    if let Some(key) = cache_key {
        shared_verify_cache::insert(key);
    }
    Ok(())
}

/// In-process and cross-process (`$TMPDIR`) verification cache for read-only
/// shared PostgreSQL test schemas.
///
/// `cargo nextest` runs each test in its own process, so an in-memory set only
/// helps within one binary. Writing an atomic stamp file in `TMPDIR` keyed by
/// endpoint, database, schema, role, `pg_postmaster_start_time()`, and schema
/// versions lets subsequent test processes skip the ~20 `pg_catalog` probes
/// while failing closed whenever a fresh PostgreSQL instance or schema version
/// appears.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod shared_verify_cache {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, OnceLock};

    use neha::id::Id;

    static COMPLETED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

    fn fnv1a_64(bytes: &[u8]) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    pub(crate) fn stamp_path_in(dir: &Path, key: &str) -> PathBuf {
        let hash = fnv1a_64(key.as_bytes());
        dir.join(format!("neha-test-pg-verified-{hash:016x}.stamp"))
    }

    pub(crate) fn stamp_matches_in(dir: &Path, key: &str) -> bool {
        std::fs::read(stamp_path_in(dir, key)).ok().as_deref() == Some(key.as_bytes())
    }

    pub(crate) fn write_stamp_in(dir: &Path, key: &str) {
        if stamp_matches_in(dir, key) {
            return;
        }
        let target = stamp_path_in(dir, key);
        let hash = fnv1a_64(key.as_bytes());
        let unique = Id::new();
        let tmp = dir.join(format!(
            "neha-test-pg-verified-{hash:016x}-{}-{unique}.stamp",
            std::process::id()
        ));
        if std::fs::write(&tmp, key.as_bytes()).is_err() || std::fs::rename(&tmp, &target).is_err()
        {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn space_key(
        host: &str,
        port: u16,
        database: &str,
        schema: &str,
        schema_oid: &str,
        user: &str,
        postmaster_start: &str,
        supported: i64,
        current: i64,
    ) -> Option<String> {
        (!schema_oid.is_empty()
            && (schema.starts_with("neha_test_space_shared_")
                || schema.starts_with("neha_test_host_shared_")))
        .then(|| {
            format!(
                "space|{host}:{port}/{database}/{schema}#{schema_oid}|{user}|{postmaster_start}|{supported}/{current}"
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn host_key(
        host: &str,
        port: u16,
        database: &str,
        schema: &str,
        schema_oid: &str,
        user: &str,
        postmaster_start: &str,
        space_supported: i64,
        space_current: i64,
        host_supported: i64,
        host_current: i64,
    ) -> Option<String> {
        (!schema_oid.is_empty() && schema.starts_with("neha_test_host_shared_")).then(|| {
            format!(
                "host|{host}:{port}/{database}/{schema}#{schema_oid}|{user}|{postmaster_start}|{space_supported}/{space_current}|{host_supported}/{host_current}"
            )
        })
    }

    pub fn contains(key: &str) -> bool {
        let mut set = COMPLETED
            .get_or_init(|| Mutex::new(HashSet::new()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if set.contains(key) {
            return true;
        }
        if stamp_matches_in(&std::env::temp_dir(), key) {
            set.insert(key.to_owned());
            return true;
        }
        false
    }

    pub fn insert(key: String) {
        write_stamp_in(&std::env::temp_dir(), &key);
        COMPLETED
            .get_or_init(|| Mutex::new(HashSet::new()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(key);
    }
}

/// Refuses roles that can bypass the Space isolation boundary.
pub async fn verify_runtime_role(pool: &PgPool) -> Result<(), PostgresError> {
    Ok(neha_sql::postgres::verify_runtime_role(pool).await?)
}

/// Returns the one pool used by every backend for this URL.
pub async fn shared_pool(url: &str) -> Result<Arc<PgPool>, PostgresError> {
    Ok(neha_sql::postgres::shared_pool(url).await?)
}

/// Builds the four-connection control pool with the same endpoint and session options.
pub async fn control_pool_from(pool: &PgPool) -> Result<PgPool, PostgresError> {
    Ok(neha_sql::postgres::control_pool_from(pool).await?)
}

/// Builds the dedicated Pod-heartbeat pool with the same endpoint and session
/// options.
pub async fn heartbeat_pool_from(pool: &PgPool) -> Result<PgPool, PostgresError> {
    Ok(neha_sql::postgres::heartbeat_pool_from(pool).await?)
}

/// Builds a PostgreSQL pool from the process environment settings.
pub async fn build_pool(
    url: &str,
    options: Option<PgConnectOptions>,
) -> Result<PgPool, PostgresError> {
    Ok(neha_sql::postgres::build_pool(url, options).await?)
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
    neha_sql::postgres::test_pool_with::<_, PostgresError>(
        url,
        &["neha_schema"],
        &["events"],
        |connection| {
            let future = init(connection);
            Box::pin(async move { future.await.map_err(PostgresError::from) })
        },
    )
    .await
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
    test_pool_shared_schema_with(
        url,
        &schema,
        neha_sql::advisory_locks::TEST_SHARED_SPACE_SCHEMA_LOCK,
        &[("neha_schema", crate::schema::SCHEMA_VERSION)],
        &["events"],
        |connection| Box::pin(async move { schema::initialize_connection(connection).await }),
    )
    .await
}

/// Opens a runtime pool on one deterministic shared test schema.
///
/// The schema is initialized once under an advisory lock and reached through a
/// per-connection `search_path` startup option, never `ALTER DATABASE`. Once
/// another process has initialized the schema, a runtime probe skips the admin
/// connection, lock, and all DDL.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub async fn test_pool_shared_schema_with<F>(
    url: &str,
    schema: &str,
    lock_key: i64,
    version_tables: &[(&str, i64)],
    append_only_tables: &[&str],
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
    assert!(
        schema
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'),
        "invalid shared test schema name {schema:?}"
    );
    let parsed = url.parse::<PgConnectOptions>()?;
    let runtime_options = parsed
        .clone()
        .username("neha_runtime")
        .password("neha_runtime")
        .options([("search_path", format!("{schema},public"))])
        .statement_cache_capacity(0);

    // Fast path: once another test process has initialized the shared schema,
    // skip the admin connection, advisory lock, and all DDL completely.
    if let Ok(pool) = neha_sql::postgres::build_pool(url, Some(runtime_options.clone())).await {
        let ready = match pool.acquire().await {
            Ok(mut connection) => {
                shared_schema_ready_on_runtime(&mut connection, schema, version_tables).await
            }
            Err(_) => false,
        };
        if ready {
            return Ok((Arc::new(pool), schema.to_owned()));
        }
        pool.close().await;
    }

    let admin_options = parsed.statement_cache_capacity(0);
    let mut connection = sqlx::postgres::PgConnection::connect_with(&admin_options).await?;
    neha_sql::postgres::ensure_test_runtime_role(url, &mut connection).await?;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(lock_key)
        .execute(&mut connection)
        .await?;
    let init_result: Result<(), PostgresError> = async {
        if !shared_schema_ready_on_admin(&mut connection, schema, version_tables).await? {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "DROP SCHEMA IF EXISTS {schema} CASCADE;\n\
                 CREATE SCHEMA {schema};\n\
                 SET search_path TO {schema}, public;\n"
            )))
            .execute(&mut connection)
            .await?;
            init(&mut connection).await.map_err(PostgresError::from)?;
            neha_sql::postgres::grant_test_runtime_privileges(
                &mut connection,
                schema,
                append_only_tables,
            )
            .await?;
        }
        Ok(())
    }
    .await;
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(lock_key)
        .execute(&mut connection)
        .await;
    let close_result = connection.close().await;
    init_result?;
    close_result?;

    let pool = Arc::new(neha_sql::postgres::build_pool(url, Some(runtime_options)).await?);
    let search_path: String = sqlx::query_scalar("SHOW search_path")
        .fetch_one(&*pool)
        .await?;
    assert_eq!(search_path, format!("{schema},public"));
    Ok((pool, schema.to_owned()))
}

/// Compile-time fingerprint of the Space PostgreSQL schema definitions so any
/// DDL, index, RLS, or grant change invalidates cached template databases
/// automatically.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
#[must_use]
pub const fn space_schema_template_fingerprint() -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    hash = neha_sql::postgres::fnv1a_64_step(hash, include_bytes!("../schema.rs"));
    hash = neha_sql::postgres::fnv1a_64_step(hash, include_bytes!("schema/catalog.rs"));
    hash = neha_sql::postgres::fnv1a_64_step(hash, include_bytes!("schema/ddl.rs"));
    hash = neha_sql::postgres::fnv1a_64_step(hash, include_bytes!("schema/indexes.rs"));
    hash = neha_sql::postgres::fnv1a_64_step(hash, include_bytes!("schema/security.rs"));
    hash = neha_sql::postgres::fnv1a_64_step(hash, include_bytes!("schema/upgrades.rs"));
    hash
}

/// Drops one isolated test schema or template-cloned test database.
///
/// Tests call this explicitly at the end of DDL-mutating cases: `nextest` runs
/// each test in its own process, so a synchronous `Drop` cannot await
/// PostgreSQL cleanup. Keeping leaked schemas and databases out of the shared
/// server stops catalog bloat and connection/disk accumulation.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub async fn drop_test_schema(url: &str, schema: &str) -> Result<(), PostgresError> {
    if schema.starts_with(neha_sql::postgres::TEST_TEMPLATE_DB_PREFIX) {
        return Ok(neha_sql::postgres::drop_test_database(url, schema).await?);
    }
    assert!(
        schema.starts_with("neha_test_")
            && schema
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'),
        "refusing to drop non-test schema {schema:?}"
    );
    let options = url.parse::<PgConnectOptions>()?.statement_cache_capacity(0);
    let mut connection = sqlx::postgres::PgConnection::connect_with(&options).await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP SCHEMA IF EXISTS {schema} CASCADE"
    )))
    .execute(&mut connection)
    .await?;
    connection.close().await?;
    Ok(())
}

/// Creates a fresh isolated Space-only schema inside the base database (always
/// executing the full fresh-baseline DDL path without cloning a template DB).
#[cfg(any(test, feature = "test-support"))]
pub async fn test_pool_in_schema(url: &str) -> Result<(Arc<PgPool>, String), PostgresError> {
    test_pool_with(url, |connection| {
        Box::pin(schema::initialize_connection(connection))
    })
    .await
}

/// Creates an isolated Space-only fixture cloned from a pre-initialized
/// template database (falling back to [`test_pool_in_schema`] when the role
/// lacks `CREATEDB`, when role env overrides are set, or when the build schema
/// version is overridden).
#[cfg(any(test, feature = "test-support"))]
pub async fn test_pool(url: &str) -> Result<(Arc<PgPool>, String), PostgresError> {
    if crate::schema::build_schema_version() != crate::schema::SCHEMA_VERSION {
        return test_pool_in_schema(url).await;
    }
    let prefix = format!("neha_tpl_space_v{}", crate::schema::SCHEMA_VERSION);
    neha_sql::postgres::test_pool_from_template_with::<_, PostgresError>(
        url,
        &prefix,
        space_schema_template_fingerprint(),
        &["neha_schema"],
        &["events"],
        |connection| {
            Box::pin(async move {
                schema::initialize_connection(connection)
                    .await
                    .map_err(PostgresError::from)
            })
        },
    )
    .await
}

/// Opens an owner-role pool for failure-injection tests in one fixture schema.
#[cfg(any(test, feature = "test-support"))]
pub async fn test_admin_pool(url: &str, schema: &str) -> Result<PgPool, PostgresError> {
    Ok(neha_sql::postgres::test_admin_pool(url, schema).await?)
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
    neha_sql::postgres::test_pool_shared_with::<_, PostgresError>(
        url,
        "neha_contract",
        &["events"],
        |connection| {
            let future = init(connection);
            Box::pin(async move { future.await.map_err(PostgresError::from) })
        },
    )
    .await
}

#[cfg(any(test, feature = "test-support"))]
pub async fn test_pool_shared(url: &str) -> Result<(Arc<PgPool>, String), PostgresError> {
    test_pool_shared_with(url, |connection| {
        Box::pin(schema::initialize_connection(connection))
    })
    .await
}

#[cfg(any(test, feature = "test-support"))]
async fn shared_schema_ready_on_runtime(
    connection: &mut sqlx::PgConnection,
    expected_schema: &str,
    version_tables: &[(&str, i64)],
) -> bool {
    let current: Result<String, sqlx::Error> = sqlx::query_scalar("SELECT current_schema()::text")
        .fetch_one(&mut *connection)
        .await;
    if !matches!(current, Ok(schema) if schema == expected_schema) {
        return false;
    }
    for (table, expected) in version_tables {
        let row: Result<Option<(i64, Option<i64>)>, sqlx::Error> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT version, min_reader_version FROM {table} LIMIT 1"
            )))
            .fetch_optional(&mut *connection)
            .await;
        if !matches!(
            row,
            Ok(Some((version, Some(min_reader))))
                if version == *expected && min_reader == *expected
        ) {
            return false;
        }
    }
    true
}

#[cfg(any(test, feature = "test-support"))]
async fn shared_schema_ready_on_admin(
    connection: &mut sqlx::PgConnection,
    schema: &str,
    version_tables: &[(&str, i64)],
) -> Result<bool, PostgresError> {
    for (table, expected) in version_tables {
        let table_exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("{schema}.{table}"))
            .fetch_one(&mut *connection)
            .await?;
        if !table_exists {
            return Ok(false);
        }
        let granted: bool =
            sqlx::query_scalar("SELECT has_table_privilege('neha_runtime', $1, 'SELECT')")
                .bind(format!("{schema}.{table}"))
                .fetch_one(&mut *connection)
                .await?;
        if !granted {
            return Ok(false);
        }
        let row: Option<(i64, Option<i64>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT version, min_reader_version FROM {schema}.{table} LIMIT 1"
        )))
        .fetch_optional(&mut *connection)
        .await?;
        if !matches!(
            row,
            Some((version, Some(min_reader)))
                if version == *expected && min_reader == *expected
        ) {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{
        PgConnectOptions, build_pool, drop_test_schema, schema, test_pool, test_pool_shared_space,
    };
    use neha::id::Id;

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
        admin.close().await;
        _runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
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
            "SELECT EXISTS(SELECT 1 \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
               AND c.relname = 'space_worker_cleanups' \
               AND c.relkind IN ('r', 'p'))",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(
            !cleanup_table,
            "startup added objects to an unsupported baseline"
        );
        pool.close().await;
        _runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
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

        let (pool, schema) = super::test_pool_in_schema(&url).await.unwrap();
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
        restore_event_delete_guard(&admin).await;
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
        restore_event_delete_guard(&admin).await;

        // The configured runtime role must be able to execute the guard.
        sqlx::query("REVOKE EXECUTE ON FUNCTION neha_purge_space_events(UUID) FROM neha_runtime")
            .execute(&admin)
            .await
            .unwrap();
        let error = super::verify_schema_versions(&pool).await.unwrap_err();
        assert!(error.to_string().contains("cannot execute"), "{error}");
        restore_event_delete_guard(&admin).await;
        super::verify_schema_versions(&pool).await.unwrap();

        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {decoy} CASCADE")))
            .execute(&admin)
            .await
            .unwrap();
        pool.close().await;
        admin.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    /// Re-applies the owner-side event-delete guard without re-running the
    /// whole schema convergence on the already-initialized fixture schema.
    async fn restore_event_delete_guard(admin: &super::PgPool) {
        let mut connection = admin.acquire().await.unwrap();
        super::schema::ensure_event_delete_guard(&mut connection)
            .await
            .unwrap();
        super::schema::grant_runtime_role(&mut connection)
            .await
            .unwrap();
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
        let permits = (max / 2).max(1);
        assert!(
            permits < max,
            "a Space must leave pool capacity for other Spaces and bookkeeping"
        );
        assert_eq!(semaphore.available_permits(), permits);
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let control_pool = super::control_pool_from(&pool).await.unwrap();
        let node =
            super::cluster::ClusterNode::start(control_pool.clone(), "test".to_owned(), "default")
                .await
                .unwrap();
        let lease = super::lease::SpaceLease::acquire(control_pool.clone(), hot, node)
            .await
            .unwrap();
        let mut held = Vec::new();
        for _ in 0..permits {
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

    #[tokio::test]
    async fn template_test_pool_clones_concurrently_and_drops_cleanly() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL template-clone test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let ((pool_a, db_a), (pool_b, db_b)) =
            tokio::try_join!(super::test_pool(&url), super::test_pool(&url)).unwrap();
        assert_ne!(db_a, db_b);
        let active_a: String = sqlx::query_scalar("SELECT current_database()::text")
            .fetch_one(&*pool_a)
            .await
            .unwrap();
        let active_b: String = sqlx::query_scalar("SELECT current_database()::text")
            .fetch_one(&*pool_b)
            .await
            .unwrap();
        if db_a.starts_with(neha_sql::postgres::TEST_TEMPLATE_DB_PREFIX) {
            assert_eq!(active_a, db_a);
            assert_eq!(active_b, db_b);
        }
        let schema_a = super::test_schema_name(&db_a);
        let can_delete: bool =
            sqlx::query_scalar("SELECT has_table_privilege('neha_runtime', $1, 'DELETE')")
                .bind(format!("{schema_a}.events"))
                .fetch_one(&*pool_a)
                .await
                .unwrap();
        assert!(!can_delete, "template clone keeps events append-only");
        pool_a.close().await;
        pool_b.close().await;
        drop_test_schema(&url, &db_a).await.unwrap();
        drop_test_schema(&url, &db_b).await.unwrap();
        if db_a.starts_with(neha_sql::postgres::TEST_TEMPLATE_DB_PREFIX) {
            let admin = build_pool(&url, None).await.unwrap();
            let remaining: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM pg_database WHERE datname = ANY($1)")
                    .bind(&[db_a.as_str(), db_b.as_str()][..])
                    .fetch_one(&admin)
                    .await
                    .unwrap();
            assert_eq!(remaining, 0, "dropped template clones must not leak");
            admin.close().await;
        }
    }

    #[test]
    fn shared_verify_stamp_writes_atomically_and_keys_by_instance() {
        let dir = tempfile::tempdir().unwrap();
        let space_a = super::shared_verify_cache::space_key(
            "127.0.0.1",
            5432,
            "neha",
            "neha_test_space_shared_v71",
            "16384",
            "neha_runtime",
            "2026-12-24 12:00:00+00",
            71,
            71,
        )
        .expect("shared space schema gets a key");
        let space_b = super::shared_verify_cache::space_key(
            "127.0.0.1",
            5432,
            "neha",
            "neha_test_space_shared_v71",
            "16384",
            "neha_runtime",
            "2026-12-24 12:05:00+00",
            71,
            71,
        )
        .expect("restarted postmaster gets a distinct key");
        let space_recreated = super::shared_verify_cache::space_key(
            "127.0.0.1",
            5432,
            "neha",
            "neha_test_space_shared_v71",
            "16385",
            "neha_runtime",
            "2026-12-24 12:00:00+00",
            71,
            71,
        )
        .expect("recreated schema OID gets a distinct key");
        assert!(
            super::shared_verify_cache::space_key(
                "127.0.0.1",
                5432,
                "neha",
                "neha_test_isolated_abc",
                "16384",
                "neha_runtime",
                "2026-12-24 12:00:00+00",
                71,
                71,
            )
            .is_none(),
            "isolated schemas must never use the shared verification cache"
        );
        assert!(
            super::shared_verify_cache::space_key(
                "127.0.0.1",
                5432,
                "neha",
                "neha_test_space_shared_v71",
                "",
                "neha_runtime",
                "2026-12-24 12:00:00+00",
                71,
                71,
            )
            .is_none(),
            "unresolved schema OID must fail closed"
        );
        assert_ne!(
            super::shared_verify_cache::stamp_path_in(dir.path(), &space_a),
            super::shared_verify_cache::stamp_path_in(dir.path(), &space_b),
        );
        assert_ne!(
            super::shared_verify_cache::stamp_path_in(dir.path(), &space_a),
            super::shared_verify_cache::stamp_path_in(dir.path(), &space_recreated),
        );

        let stamp = super::shared_verify_cache::stamp_path_in(dir.path(), &space_a);
        // Empty or mismatched stamp contents must never count as a cache hit.
        std::fs::write(&stamp, b"").unwrap();
        assert!(!super::shared_verify_cache::stamp_matches_in(
            dir.path(),
            &space_a
        ));
        std::fs::write(&stamp, b"corrupt-or-colliding-key").unwrap();
        assert!(!super::shared_verify_cache::stamp_matches_in(
            dir.path(),
            &space_a
        ));

        super::shared_verify_cache::write_stamp_in(dir.path(), &space_a);
        assert!(super::shared_verify_cache::stamp_matches_in(
            dir.path(),
            &space_a
        ));
        assert!(!super::shared_verify_cache::stamp_matches_in(
            dir.path(),
            &space_recreated
        ));
        let entries: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries.len(), 1, "no stray temp sibling files left behind");
        assert!(
            entries[0]
                .to_string_lossy()
                .starts_with("neha-test-pg-verified-")
        );
    }
}
