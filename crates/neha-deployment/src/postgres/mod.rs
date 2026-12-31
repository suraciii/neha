//! Host PostgreSQL schema initialization, version admission, and rollout commands.
//!
//! `neha-space` owns only the Space baseline (`neha_schema` and Space tables).
//! This module layers the Control Plane schema (`host_schema` and Host tables)
//! on top in the same owner transaction, so Space and Host initialize, upgrade,
//! expand, and contract atomically while keeping Host schema changes decoupled
//! from `neha-space`.

pub mod migrate_schema;
pub(crate) mod schema;

#[cfg(any(test, feature = "test-support"))]
use std::sync::Arc;

use neha_record_sql::postgres::{Database, PostgresError, open_database_with_init};
use sqlx::postgres::PgPool;

pub use migrate_schema::{SchemaMigration, SchemaMigrationReport, migrate_schema};
#[cfg(test)]
pub(crate) use schema::{
    HOST_SCHEMA, HOST_V16_SCHEMA, host_v15_schema_present, host_v16_schema_present,
    host_v17_schema_present, host_v18_schema_present, host_v19_schema_present,
    host_v20_schema_present, host_v21_schema_present, host_v22_schema_present,
    host_v23_schema_present, host_v24_schema_present,
};
pub(crate) use schema::{
    backfill_account_credits_from_spaces_pg, host_rollout_objects_present, initialize_with_outcome,
};
pub use schema::{initialize, initialize_connection};

#[cfg(any(test, feature = "test-support"))]
pub use neha_record_sql::postgres::{control_pool_from, test_admin_pool, test_database_url};

/// Returns the Host schema version this build claims to understand, tracking
/// any test override applied to [`neha_record_sql::schema::build_schema_version`].
#[must_use]
pub fn host_build_schema_version() -> i64 {
    let space = neha_record_sql::schema::build_schema_version();
    (neha_host::HOST_SCHEMA_VERSION - (neha_record_sql::schema::SCHEMA_VERSION - space)).max(1)
}

/// Opens and schema-checks the Host and Space PostgreSQL database from a
/// pre-parsed [`neha_space::DatabasePlan`], without re-reading environment
/// variables or re-running startup validation.
pub(crate) async fn startup_database_with_plan(
    plan: &neha_space::DatabasePlan,
    deployment: neha_space::DeploymentMode,
) -> Result<Database, PostgresError> {
    let database = open_database_with_init(plan, |owner| async move {
        match deployment {
            neha_space::DeploymentMode::Standalone => schema::initialize_standalone(&owner).await,
            neha_space::DeploymentMode::Cluster | neha_space::DeploymentMode::Local => {
                schema::initialize(&owner).await
            }
        }
    })
    .await?;
    verify_schema_versions(match &database {
        Database::Postgres(pools) => &pools.business,
        Database::Sqlite => return Ok(database),
    })
    .await?;
    Ok(database)
}

/// Reads both the Space and Host baseline versions without performing owner DDL.
pub async fn verify_schema_versions(pool: &PgPool) -> Result<(), PostgresError> {
    #[cfg(any(test, feature = "test-support"))]
    let cache_key = {
        // Shared read-only Host test schemas never drift within one throwaway
        // PostgreSQL instance; skip repeated catalog probes across nextest
        // processes after the first successful verification.
        let mut connection = pool.acquire().await?;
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
        let key = neha_record_sql::postgres::shared_verify_cache::host_key(
            options.get_host(),
            options.get_port(),
            &database,
            &schema,
            &schema_oid,
            &user,
            &postmaster_start,
            neha_record_sql::schema::build_schema_version(),
            neha_record_sql::schema::SCHEMA_VERSION,
            host_build_schema_version(),
            neha_host::HOST_SCHEMA_VERSION,
        );
        if let Some(key) = &key
            && neha_record_sql::postgres::shared_verify_cache::contains(key)
        {
            return Ok(());
        }
        key
    };
    neha_record_sql::postgres::verify_schema_versions(pool).await?;
    let mut connection = pool.acquire().await?;
    let supported = host_build_schema_version();
    let current = neha_host::HOST_SCHEMA_VERSION;
    let found = neha_record_sql::postgres::verify_version_table(
        &mut connection,
        "host_schema",
        supported,
        current,
        schema::OLDEST_SUPPORTED_HOST_VERSION,
    )
    .await?;
    if supported == current && !host_rollout_objects_present(&mut connection).await? {
        return Err(PostgresError::Config(format!(
            "host_schema schema version {found} is missing Host rollout objects; run migrate-schema --expand before startup"
        )));
    }
    #[cfg(any(test, feature = "test-support"))]
    if let Some(key) = cache_key {
        neha_record_sql::postgres::shared_verify_cache::insert(key);
    }
    Ok(())
}

/// Compile-time fingerprint of the joint Space + Host PostgreSQL schema
/// definitions so any schema change invalidates cached template databases
/// automatically.
#[cfg(any(test, feature = "test-support"))]
const fn host_schema_template_fingerprint() -> u64 {
    let hash = neha_record_sql::postgres::space_schema_template_fingerprint();
    let hash = neha_host::store::schema::postgres::host_store_schema_template_fingerprint(hash);
    neha_sql::postgres::fnv1a_64_step(hash, include_bytes!("schema.rs"))
}

/// Creates a fresh isolated Space + Host schema inside the base database
/// (always running full fresh-baseline DDL without cloning a template DB).
#[cfg(any(test, feature = "test-support"))]
pub async fn test_pool_in_schema(url: &str) -> Result<(Arc<PgPool>, String), PostgresError> {
    neha_record_sql::postgres::test_pool_with(url, |connection| {
        Box::pin(schema::initialize_connection(connection))
    })
    .await
}

/// Creates an isolated Space + Host fixture cloned from a pre-initialized
/// template database (falling back to [`test_pool_in_schema`] when the role
/// lacks `CREATEDB`, when role env overrides are set, or when the build schema
/// version is overridden).
#[cfg(any(test, feature = "test-support"))]
pub async fn test_pool(url: &str) -> Result<(Arc<PgPool>, String), PostgresError> {
    if neha_record_sql::schema::build_schema_version() != neha_record_sql::schema::SCHEMA_VERSION {
        return test_pool_in_schema(url).await;
    }
    let prefix = format!(
        "neha_tpl_host_v{}_{}",
        neha_record_sql::schema::SCHEMA_VERSION,
        neha_host::HOST_SCHEMA_VERSION
    );
    neha_sql::postgres::test_pool_from_template_with::<_, PostgresError>(
        url,
        &prefix,
        host_schema_template_fingerprint(),
        &["neha_schema", "host_schema"],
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

/// Creates one shared Space + Host contract schema for transaction poolers that
/// do not preserve per-client `options` startup parameters.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub async fn test_pool_shared(url: &str) -> Result<(Arc<PgPool>, String), PostgresError> {
    neha_record_sql::postgres::test_pool_shared_with(url, |connection| {
        Box::pin(schema::initialize_connection(connection))
    })
    .await
}

/// Creates or reuses one deterministic read-only Host + Space test schema.
///
/// Callers must isolate rows with fresh random keys (`space_id`, `account_id`,
/// `email`, `pod_id`, unique `compute_pool` names) and must never mutate
/// schema DDL, triggers, roles, or schema-global tables. Schema initialization
/// runs once under an advisory lock and reaches the schema through a
/// per-connection `search_path`, never `ALTER DATABASE`.
#[cfg(any(test, feature = "test-support"))]
pub async fn test_pool_shared_host(url: &str) -> Result<(Arc<PgPool>, String), PostgresError> {
    let schema = format!(
        "neha_test_host_shared_v{}_{}",
        neha_record_sql::schema::SCHEMA_VERSION,
        neha_host::HOST_SCHEMA_VERSION
    );
    neha_record_sql::postgres::test_pool_shared_schema_with(
        url,
        &schema,
        neha_sql::advisory_locks::TEST_SHARED_HOST_SCHEMA_LOCK,
        &[
            ("neha_schema", neha_record_sql::schema::SCHEMA_VERSION),
            ("host_schema", neha_host::HOST_SCHEMA_VERSION),
        ],
        &["events"],
        |connection| Box::pin(async move { schema::initialize_connection(connection).await }),
    )
    .await
}

/// Ephemeral PostgreSQL database on the same throwaway server for tests that
/// execute `CREATE/DROP INDEX CONCURRENTLY`.
///
/// PostgreSQL's `CONCURRENTLY` index builds wait on `VirtualXactLock` for every
/// open transaction in the *same database* (even across unrelated schemas). An
/// isolated database eliminates cross-test lock stalls without changing any
/// assertion. Falls back to the shared database when the test role lacks
/// `CREATEDB`.
#[cfg(test)]
pub(crate) struct IsolatedTestDatabase {
    admin_url: String,
    db_name: Option<String>,
    url: String,
}

#[cfg(test)]
impl IsolatedTestDatabase {
    pub(crate) async fn create(url: &str) -> Result<Self, PostgresError> {
        use sqlx::Connection as _;

        let admin_options = url
            .parse::<sqlx::postgres::PgConnectOptions>()?
            .statement_cache_capacity(0);
        let mut admin = sqlx::postgres::PgConnection::connect_with(&admin_options).await?;
        let (can_create_db, can_create_role): (bool, bool) = sqlx::query_as(
            "SELECT rolsuper OR rolcreatedb, rolsuper OR rolcreaterole \
             FROM pg_roles WHERE rolname = current_user",
        )
        .fetch_one(&mut admin)
        .await?;
        // Ensure the cluster-wide `neha_runtime` test role exists using the
        // shared base database's advisory lock before any isolated-DB test runs,
        // because advisory locks are per-database while `pg_roles` is cluster-wide.
        if can_create_role {
            neha_sql::postgres::ensure_test_runtime_role(url, &mut admin).await?;
        }
        if !can_create_db {
            admin.close().await?;
            return Ok(Self {
                admin_url: url.to_owned(),
                db_name: None,
                url: url.to_owned(),
            });
        }
        let Ok(mut parsed) = reqwest::Url::parse(url) else {
            admin.close().await?;
            return Ok(Self {
                admin_url: url.to_owned(),
                db_name: None,
                url: url.to_owned(),
            });
        };
        let db_name = format!(
            "{}{}",
            neha_sql::postgres::TEST_TEMPLATE_DB_PREFIX,
            uuid::Uuid::new_v4().simple()
        );
        // Serialize `CREATE DATABASE` against `template1` across parallel test
        // processes so two concurrent database creations never collide.
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(neha_sql::postgres::TEST_DB_CREATE_LOCK_KEY)
            .execute(&mut admin)
            .await?;
        let create_result = sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {db_name}")))
            .execute(&mut admin)
            .await;
        let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(neha_sql::postgres::TEST_DB_CREATE_LOCK_KEY)
            .execute(&mut admin)
            .await;
        admin.close().await?;
        create_result?;

        parsed.set_path(&format!("/{db_name}"));
        let isolated_url = parsed.to_string();
        let guard = Self {
            admin_url: url.to_owned(),
            db_name: Some(db_name),
            url: isolated_url.clone(),
        };
        // Pre-install search extensions in `public` just like the shared test
        // database so non-superuser owner tests can resolve them without needing
        // `CREATE` on `public`.
        let setup_result: Result<(), PostgresError> = async {
            let iso_options = isolated_url
                .parse::<sqlx::postgres::PgConnectOptions>()?
                .statement_cache_capacity(0);
            let mut iso = sqlx::postgres::PgConnection::connect_with(&iso_options).await?;
            let ext_result = sqlx::raw_sql(
                "CREATE EXTENSION IF NOT EXISTS pg_trgm SCHEMA public;\n\
                 CREATE EXTENSION IF NOT EXISTS btree_gin SCHEMA public;\n",
            )
            .execute(&mut iso)
            .await;
            let _ = iso.close().await;
            ext_result?;
            Ok(())
        }
        .await;
        if let Err(err) = setup_result {
            let _ = guard.drop_database().await;
            return Err(err);
        }
        Ok(guard)
    }

    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    pub(crate) async fn drop_database(self) -> Result<(), PostgresError> {
        let Some(db_name) = self.db_name else {
            return Ok(());
        };
        Ok(neha_sql::postgres::drop_test_database(&self.admin_url, &db_name).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        initialize_with_outcome, test_admin_pool, test_database_url, test_pool,
        verify_schema_versions,
    };
    use neha_record_sql::postgres::drop_test_schema;

    #[tokio::test]
    async fn postgres_fresh_and_expanded_baselines_keep_their_version_matrix() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL version matrix test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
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
            (
                neha_record_sql::schema::SCHEMA_VERSION,
                neha_record_sql::schema::SCHEMA_VERSION
            )
        );
        assert_eq!(
            host,
            (
                neha_host::HOST_SCHEMA_VERSION,
                neha_host::HOST_SCHEMA_VERSION
            )
        );

        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(neha_record_sql::schema::SCHEMA_VERSION - 1)
            .execute(&admin)
            .await
            .unwrap();
        let fast = initialize_with_outcome(&admin).await.unwrap();
        assert!(
            !fast.changed,
            "an already-converged expanded baseline should take the read-only fast path"
        );
        assert_eq!(
            fast.space_version,
            neha_record_sql::schema::SCHEMA_VERSION - 1
        );
        assert_eq!(fast.host_version, neha_host::HOST_SCHEMA_VERSION);
        sqlx::query("DROP INDEX host_spaces_custom_host")
            .execute(&admin)
            .await
            .unwrap();
        let healed = initialize_with_outcome(&admin).await.unwrap();
        assert!(
            healed.changed,
            "a damaged expanded baseline must fall through and self-heal"
        );
        assert_eq!(
            healed.space_version,
            neha_record_sql::schema::SCHEMA_VERSION - 1
        );
        assert_eq!(healed.host_version, neha_host::HOST_SCHEMA_VERSION);
        let fast_again = initialize_with_outcome(&admin).await.unwrap();
        assert!(
            !fast_again.changed,
            "the self-healed expanded baseline returns to the read-only fast path"
        );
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
                neha_record_sql::schema::SCHEMA_VERSION - 1,
                neha_record_sql::schema::SCHEMA_VERSION - 1
            )
        );
        assert_eq!(
            host,
            (
                neha_host::HOST_SCHEMA_VERSION,
                neha_host::HOST_SCHEMA_VERSION
            )
        );
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn a_newer_host_baseline_refuses_the_read_only_gate() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL host-version test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        sqlx::query("UPDATE host_schema SET version = $1")
            .bind(99_999_i64)
            .execute(&*pool)
            .await
            .unwrap();
        assert!(matches!(
            verify_schema_versions(&pool).await,
            Err(neha_record_sql::postgres::PostgresError::Schema(
                neha_record_sql::schema::SchemaError::TooNew { found: 99_999, .. }
            ))
        ));
        sqlx::query("UPDATE host_schema SET version = $1")
            .bind(neha_host::HOST_SCHEMA_VERSION)
            .execute(&*pool)
            .await
            .unwrap();
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }
}
