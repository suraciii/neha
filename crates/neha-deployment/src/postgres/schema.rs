//! Unified Space + Host PostgreSQL schema initialization and rollout.
//!
//! `neha-space` owns only the Space baseline (`neha_schema` and Space tables)
//! and `neha-host` owns the Host schema definitions and pure Host helpers.
//! This module layers the Control Plane schema (`host_schema` and Host tables)
//! on top in the same owner transaction, so Space and Host initialize, upgrade,
//! expand, and contract atomically while keeping Host schema changes decoupled
//! from `neha-space`.

use std::time::{Duration, Instant};

use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha_record_sql::postgres::PostgresError;
use neha_record_sql::postgres::schema as space_schema;
use neha_record_sql::schema::{SCHEMA_VERSION, SchemaError, schema_database};
use sqlx::postgres::PgPool;
use sqlx::{Connection, PgConnection};

use neha_host::HOST_SCHEMA_VERSION;
use neha_host::store::schema::PUSH_RELAY_INDEXES;

// Re-export the Host-owned catalog, versions, probes, and Host-only operations
// at their historical deployment paths.
#[allow(unused_imports)]
pub(crate) use neha_host::store::schema::postgres::{
    FRESH_HOST_BASELINE_SQL, HOST_SCHEMA, HOST_SCHEMA_SQL, HOST_V15_SCHEMA, HOST_V16_SCHEMA,
    HOST_V17_SCHEMA, HOST_V18_SCHEMA, HOST_V19_SCHEMA, HOST_V20_INITIAL_SEED_LOCKS,
    HOST_V20_SCHEMA, HOST_V21_SCHEMA, HOST_V22_SCHEMA, OLDEST_MIGRATABLE_HOST_VERSION,
    OLDEST_STARTUP_HOST_VERSION, OLDEST_SUPPORTED_HOST_VERSION,
    backfill_account_credits_from_spaces_pg, ensure_host_cluster_schema, ensure_host_schema,
    grant_gateway_host_role, host_rollout_objects_present, host_schema_converged_in_tx,
    host_v15_schema_present, host_v16_schema_present, host_v17_schema_present,
    host_v18_schema_present, host_v19_schema_present, host_v20_schema_present,
    host_v21_schema_present, host_v22_schema_present, host_v23_schema_present,
    reconcile_v20_account_credits_delta_pg, relay_index_status,
};

use super::migrate_schema::{self, SchemaMigration};

/// Called in autocommit mode under the same session lock as the Space indexes.
pub(super) async fn ensure_concurrent_indexes(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    space_schema::ensure_concurrent_space_indexes(connection).await?;
    let indexes = relay_index_status(connection).await?;
    for (name, target) in PUSH_RELAY_INDEXES {
        if let Some((_, valid)) = indexes.iter().find(|(index, _)| index == name) {
            if *valid {
                continue;
            }
            // A failed concurrent build leaves an INVALID index behind.
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP INDEX CONCURRENTLY {name}"
            )))
            .execute(&mut *connection)
            .await
            .map_err(schema_database)?;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE INDEX CONCURRENTLY IF NOT EXISTS {name} ON {target}"
        )))
        .execute(&mut *connection)
        .await
        .map_err(schema_database)?;
    }
    Ok(())
}

async fn repair_concurrent_indexes(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if host_v23_schema_present(connection).await? {
        return space_schema::ensure_concurrent_space_indexes_locked(connection).await;
    }
    let lock = space_schema::acquire_schema_session_lock(
        connection,
        space_schema::CONCURRENT_INDEX_SESSION_LOCK_KEY,
    )
    .await?;
    let result = ensure_concurrent_indexes(connection).await;
    let unlock = space_schema::release_schema_session_lock(connection, lock).await;
    result.and(unlock)
}

pub(crate) struct InitOutcome {
    /// Whether initialization executed DDL/grants (as opposed to taking the
    /// read-only already-converged fast path).
    pub(crate) changed: bool,
    pub(crate) space_version: i64,
    pub(crate) host_version: i64,
}

/// Creates or verifies both the Space and Host baseline schemas in one transaction.
pub async fn initialize(pool: &PgPool) -> Result<(), SchemaError> {
    let _ = initialize_with_outcome(pool).await?;
    Ok(())
}

/// Creates or verifies both the Space and Host baseline schemas, reporting
/// whether DDL ran and the resulting physical Space/Host schema versions.
pub(crate) async fn initialize_with_outcome(pool: &PgPool) -> Result<InitOutcome, SchemaError> {
    let mut connection = pool.acquire().await.map_err(schema_database)?;
    let role = space_schema::configured_runtime_role()?;
    initialize_connection_with_role_outcome(&mut connection, role.as_deref()).await
}

fn postgres_error_to_schema_error(error: PostgresError) -> SchemaError {
    match error {
        PostgresError::Schema(schema) => schema,
        PostgresError::Database(db) => schema_database(db),
        PostgresError::Config(message) => SchemaError::Database(message),
        PostgresError::Io(io) => SchemaError::Database(io.to_string()),
    }
}

async fn read_optional_min_reader(
    connection: &mut PgConnection,
    table: &'static str,
) -> Result<Option<i64>, SchemaError> {
    if !space_schema::column_exists(connection, table, "min_reader_version").await? {
        return Ok(None);
    }
    sqlx::query_scalar::<_, Option<i64>>(sqlx::AssertSqlSafe(format!(
        "SELECT min_reader_version FROM {table}"
    )))
    .fetch_one(&mut *connection)
    .await
    .map_err(schema_database)
}

/// Initializes a Standalone PostgreSQL database, automatically running the
/// single-shot offline upgrade when an existing schema is behind this build.
pub(crate) async fn initialize_standalone(pool: &PgPool) -> Result<(), SchemaError> {
    let wait = Duration::from_secs(u64::try_from(CLUSTER_LEASE_TTL_SECS).unwrap_or(15) + 2);
    initialize_standalone_with_wait(pool, wait).await
}

pub(crate) async fn initialize_standalone_with_wait(
    pool: &PgPool,
    max_heartbeat_wait: Duration,
) -> Result<(), SchemaError> {
    let role = space_schema::configured_runtime_role()?;
    initialize_standalone_with_wait_and_role(pool, max_heartbeat_wait, role.as_deref()).await
}

pub(crate) async fn initialize_standalone_with_wait_and_role(
    pool: &PgPool,
    max_heartbeat_wait: Duration,
    runtime_role: Option<&str>,
) -> Result<(), SchemaError> {
    let mut connection = pool.acquire().await.map_err(schema_database)?;
    if space_schema::schema_is_empty(&mut connection).await? {
        return initialize_connection_with_role(&mut connection, runtime_role).await;
    }
    let space_version = space_schema::table_version(&mut connection, "neha_schema").await?;
    let host_version = space_schema::table_version(&mut connection, "host_schema").await?;
    let (Some(space), Some(host)) = (space_version, host_version) else {
        return initialize_connection_with_role(&mut connection, runtime_role).await;
    };
    if space > SCHEMA_VERSION {
        return Err(SchemaError::TooNew {
            found: space,
            supported: SCHEMA_VERSION,
        });
    }
    if host > HOST_SCHEMA_VERSION {
        return Err(SchemaError::TooNew {
            found: host,
            supported: HOST_SCHEMA_VERSION,
        });
    }
    let space_min = read_optional_min_reader(&mut connection, "neha_schema").await?;
    let host_min = read_optional_min_reader(&mut connection, "host_schema").await?;
    if let Some(minimum) = space_min.filter(|&version| version > SCHEMA_VERSION) {
        return Err(SchemaError::ReaderTooNew {
            found: minimum,
            supported: SCHEMA_VERSION,
        });
    }
    if let Some(minimum) = host_min.filter(|&version| version > HOST_SCHEMA_VERSION) {
        return Err(SchemaError::ReaderTooNew {
            found: minimum,
            supported: HOST_SCHEMA_VERSION,
        });
    }
    if space == SCHEMA_VERSION
        && space_min == Some(SCHEMA_VERSION)
        && host == HOST_SCHEMA_VERSION
        && host_min == Some(HOST_SCHEMA_VERSION)
    {
        return initialize_connection_with_role(&mut connection, runtime_role).await;
    }
    if space < space_schema::OLDEST_MIGRATABLE_SPACE_VERSION
        || host < OLDEST_MIGRATABLE_HOST_VERSION
    {
        return Err(SchemaError::Database(format!(
            "unsupported PostgreSQL baseline Space {space}/Host {host}; Standalone automatic upgrade supports Space {} through {} and Host {} through {}; upgrade through an intermediate release or restore a supported backup",
            space_schema::OLDEST_MIGRATABLE_SPACE_VERSION,
            SCHEMA_VERSION,
            OLDEST_MIGRATABLE_HOST_VERSION,
            HOST_SCHEMA_VERSION,
        )));
    }
    if space_schema::validate_runtime_role(runtime_role)?.is_none() {
        return Err(SchemaError::Database(
            "offline migration requires NEHA_PG_RUNTIME_ROLE so the runtime role's grants and event-delete guard can be finalized; set it and restart"
                .to_owned(),
        ));
    }
    // After `docker compose up -d`, the just-stopped container's `cluster_nodes`
    // heartbeat row stays within `CLUSTER_LEASE_TTL_SECS` for a few seconds.
    // Wait up to one lease window for a stopped instance to expire; a live
    // Cluster Pod keeps renewing every 3s, so Standalone still fails closed.
    let deadline = Instant::now() + max_heartbeat_wait;
    let mut logged_wait = false;
    loop {
        let active = migrate_schema::any_active_nodes(&mut connection)
            .await
            .map_err(postgres_error_to_schema_error)?;
        if active == 0 {
            break;
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        if !logged_wait {
            tracing::info!(
                active_nodes = active,
                max_wait_secs = max_heartbeat_wait.as_secs(),
                from_space = space,
                from_host = host,
                "waiting for previous instance heartbeats to expire before upgrading Standalone PostgreSQL schema"
            );
            logged_wait = true;
        }
        let sleep = Duration::from_millis(500).min(deadline.saturating_duration_since(now));
        tokio::time::sleep(sleep).await;
    }
    let report = migrate_schema::run_migrate_schema_on_connection_with_role(
        &mut connection,
        SchemaMigration::Offline,
        runtime_role,
    )
    .await
    .map_err(postgres_error_to_schema_error)?;
    tracing::info!(
        from_space = space,
        from_host = host,
        to_space = report.space_version,
        to_host = report.host_version,
        updated_spaces = report.updated_spaces,
        "standalone PostgreSQL schema upgraded automatically on startup"
    );
    Ok(())
}

#[cfg(test)]
pub(crate) async fn initialize_with_role(
    pool: &PgPool,
    runtime_role: Option<&str>,
) -> Result<(), SchemaError> {
    let mut connection = pool.acquire().await.map_err(schema_database)?;
    initialize_connection_with_role(&mut connection, runtime_role).await
}

/// Creates or verifies both the Space and Host baseline schemas on one owner connection.
pub async fn initialize_connection(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let role = space_schema::configured_runtime_role()?;
    initialize_connection_with_role(connection, role.as_deref()).await
}

pub(crate) async fn initialize_connection_with_role(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
) -> Result<(), SchemaError> {
    let _ = initialize_connection_with_role_outcome(connection, runtime_role).await?;
    Ok(())
}

async fn initialize_connection_with_role_outcome(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
) -> Result<InitOutcome, SchemaError> {
    let mut transaction = connection.begin().await.map_err(schema_database)?;
    space_schema::acquire_init_lock(&mut transaction).await?;
    if space_schema::schema_is_empty(&mut transaction).await? {
        space_schema::install_fresh_space_tables_in_tx(&mut transaction).await?;
        sqlx::raw_sql(sqlx::AssertSqlSafe(FRESH_HOST_BASELINE_SQL.as_str()))
            .execute(&mut *transaction)
            .await
            .map_err(schema_database)?;
        space_schema::finalize_fresh_space_in_tx_for(&mut transaction, runtime_role).await?;
        grant_gateway_host_role(&mut transaction).await?;
        transaction.commit().await.map_err(schema_database)?;
        return Ok(InitOutcome {
            changed: true,
            space_version: SCHEMA_VERSION,
            host_version: HOST_SCHEMA_VERSION,
        });
    }
    let space_version = space_schema::table_version(&mut transaction, "neha_schema").await?;
    let host_version = space_schema::table_version(&mut transaction, "host_schema").await?;
    match (space_version, host_version) {
        (Some(space), Some(host)) => {
            if space > SCHEMA_VERSION || host > HOST_SCHEMA_VERSION {
                return Err(SchemaError::TooNew {
                    found: space.max(host),
                    supported: SCHEMA_VERSION.max(HOST_SCHEMA_VERSION),
                });
            }
            if space < space_schema::OLDEST_SUPPORTED_SPACE_VERSION
                || host < OLDEST_STARTUP_HOST_VERSION
            {
                let action = if space >= space_schema::OLDEST_MIGRATABLE_SPACE_VERSION
                    && host >= OLDEST_MIGRATABLE_HOST_VERSION
                {
                    "stop all Neha Pods and run migrate-schema --offline, or restore a supported backup"
                } else {
                    "restore a supported backup or migrate it offline"
                };
                return Err(SchemaError::Database(sqlx::Error::Configuration(
                    format!(
                        "unsupported PostgreSQL baseline Space {space}/Host {host}; supported Space versions are {} through {} and Host versions are {} through {}; {action}",
                        space_schema::OLDEST_SUPPORTED_SPACE_VERSION,
                        SCHEMA_VERSION,
                        OLDEST_STARTUP_HOST_VERSION,
                        HOST_SCHEMA_VERSION
                    )
                    .into(),
                ).to_string()));
            }
            if space < SCHEMA_VERSION || host < HOST_SCHEMA_VERSION {
                space_schema::verify_existing_space_objects_in_tx(&mut transaction, space).await?;
                if host < HOST_SCHEMA_VERSION
                    && !host_rollout_objects_present(&mut transaction).await?
                {
                    return Err(SchemaError::Database(
                        sqlx::Error::Configuration(
                            format!(
                                "the PostgreSQL Host schema {host} baseline is missing rollout objects; run migrate-schema --expand before startup"
                            )
                            .into(),
                        )
                        .to_string(),
                    ));
                }
                if space_schema::current_space_schema_converged_in_tx(
                    &mut transaction,
                    runtime_role,
                )
                .await?
                    && host_schema_converged_in_tx(&mut transaction).await?
                {
                    transaction.commit().await.map_err(schema_database)?;
                    return Ok(InitOutcome {
                        changed: false,
                        space_version: space,
                        host_version: host,
                    });
                }
                // Existing baselines keep their physical version and minimum reader
                // versions. The presence gates above prevent startup from installing
                // missing rollout tables or columns.
                space_schema::upgrade_space_tables_in_tx(&mut transaction).await?;
                ensure_host_cluster_schema(&mut transaction).await?;
                ensure_host_schema(&mut transaction).await?;
                space_schema::grant_runtime_role_for(&mut transaction, runtime_role).await?;
                grant_gateway_host_role(&mut transaction).await?;
                // A shared schema 39 is not proof that contract finalized the
                // event ACL; only the durable marker is.
                space_schema::preserve_finalized_event_delete_guard_for(
                    &mut transaction,
                    runtime_role,
                )
                .await?;
                transaction.commit().await.map_err(schema_database)?;
                repair_concurrent_indexes(connection).await?;
                return Ok(InitOutcome {
                    changed: true,
                    space_version: space,
                    host_version: host,
                });
            }
            space_schema::verify_space_baseline_objects_in_tx(&mut transaction, space).await?;
            if space_schema::current_space_schema_converged_in_tx(&mut transaction, runtime_role)
                .await?
                && host_schema_converged_in_tx(&mut transaction).await?
            {
                transaction.commit().await.map_err(schema_database)?;
                return Ok(InitOutcome {
                    changed: false,
                    space_version: space,
                    host_version: host,
                });
            }
        }
        (None, None) => {}
        _ => {
            return Err(SchemaError::Database(
                sqlx::Error::Configuration("the PostgreSQL baseline is incomplete".into())
                    .to_string(),
            ));
        }
    }
    initialize_convergence_with_role(&mut transaction, runtime_role).await?;
    transaction.commit().await.map_err(schema_database)?;
    repair_concurrent_indexes(connection).await?;
    Ok(InitOutcome {
        changed: true,
        space_version: SCHEMA_VERSION,
        host_version: HOST_SCHEMA_VERSION,
    })
}

#[cfg(test)]
async fn initialize_convergence(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let role = space_schema::configured_runtime_role()?;
    initialize_convergence_with_role(connection, role.as_deref()).await
}

async fn initialize_convergence_with_role(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
) -> Result<(), SchemaError> {
    space_schema::converge_space_tables_in_tx(connection).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(HOST_SCHEMA_SQL.as_str()))
        .execute(&mut *connection)
        .await
        .map_err(schema_database)?;
    ensure_host_schema(connection).await?;
    ensure_host_cluster_schema(connection).await?;
    space_schema::check_version(connection, "host_schema", HOST_SCHEMA_VERSION).await?;
    space_schema::grant_runtime_role_for(connection, runtime_role).await?;
    grant_gateway_host_role(connection).await?;
    space_schema::preserve_finalized_event_delete_guard_for(connection, runtime_role).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        HOST_SCHEMA, HOST_SCHEMA_VERSION, ensure_host_schema, host_v15_schema_present,
        host_v16_schema_present, host_v17_schema_present, host_v18_schema_present,
        host_v19_schema_present, host_v20_schema_present, host_v21_schema_present,
        host_v22_schema_present, initialize, initialize_convergence,
    };
    use crate::postgres::{test_admin_pool, test_database_url, test_pool, verify_schema_versions};
    use neha_record_sql::postgres::drop_test_schema;

    #[test]
    fn host_schema_names_do_not_collide_with_space_tables() {
        for statement in HOST_SCHEMA {
            assert!(!statement.contains("CREATE TABLE IF NOT EXISTS accounts"));
            assert!(!statement.contains("CREATE TABLE IF NOT EXISTS sessions"));
            assert!(!statement.contains("CREATE TABLE IF NOT EXISTS spaces"));
        }
    }

    #[tokio::test]
    async fn postgres_host_oldest_supported_without_expanded_objects_is_refused() {
        let Some(url) = test_database_url() else {
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        for statement in [
            "ALTER TABLE host_deployment_config DROP COLUMN IF EXISTS web_search_json",
            "ALTER TABLE host_deployment_config DROP COLUMN IF EXISTS sealed_web_search_api_key",
            "ALTER TABLE host_deployment_usage DROP COLUMN IF EXISTS web_search_requests",
            "DROP TABLE IF EXISTS host_deployment_usage",
            "DROP TABLE IF EXISTS host_account_credit_grants",
            "DROP TABLE IF EXISTS host_account_credits",
            "DROP TABLE IF EXISTS push_relay_messages",
            "DROP TABLE IF EXISTS push_relay_channels",
            "DROP TABLE IF EXISTS host_space_credit_grants",
            "DROP TABLE IF EXISTS host_account_initial_credits",
            "DROP TABLE IF EXISTS host_space_credits",
            "DROP TABLE IF EXISTS host_models",
            "DROP TABLE IF EXISTS host_providers",
            "DROP TABLE IF EXISTS host_deployment_config",
            "DROP TABLE IF EXISTS host_device_logins",
            "DROP TABLE IF EXISTS host_authenticators",
            "DROP TABLE IF EXISTS host_passkeys",
            "DROP TABLE IF EXISTS host_deployment_compute_usage",
            "DROP TABLE IF EXISTS host_account_identities",
            "DROP TABLE IF EXISTS host_plugin_settings",
            "DROP TABLE IF EXISTS host_mcp_oauth_clients",
            "ALTER TABLE host_spaces DROP COLUMN IF EXISTS custom_host",
            "ALTER TABLE host_spaces DROP COLUMN IF EXISTS compute_pool",
            "ALTER TABLE space_invitations DROP COLUMN IF EXISTS landing_kind",
            "ALTER TABLE space_invitations DROP COLUMN IF EXISTS landing_id",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&admin)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
            .bind(HOST_SCHEMA_VERSION - 2)
            .execute(&admin)
            .await
            .unwrap();
        let error = initialize(&admin).await.unwrap_err();
        assert!(
            error.to_string().contains("run migrate-schema --expand"),
            "{error}"
        );
        let error = verify_schema_versions(&pool).await.unwrap_err();
        assert!(
            error.to_string().contains("run migrate-schema --expand"),
            "{error}"
        );
        pool.close().await;
        admin.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn postgres_host_v15_through_v19_probes_detect_drops_and_restore() {
        use sqlx::Connection as _;

        let Some(url) = test_database_url() else {
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut connection = admin.acquire().await.unwrap();

        // v15: compute_pool column, DEFAULT 'default', and NOT NULL contract.
        assert!(
            host_v15_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have the schema 15 compute_pool contract"
        );
        for (label, statement) in [
            (
                "missing compute_pool column",
                "ALTER TABLE host_spaces DROP COLUMN compute_pool",
            ),
            (
                "compute_pool without DEFAULT 'default'",
                "ALTER TABLE host_spaces ALTER COLUMN compute_pool DROP DEFAULT",
            ),
            (
                "nullable compute_pool column",
                "ALTER TABLE host_spaces ALTER COLUMN compute_pool DROP NOT NULL",
            ),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&mut *connection)
                .await
                .unwrap();
            assert!(
                !host_v15_schema_present(&mut connection).await.unwrap(),
                "{label} must fail the v15 probe"
            );
            ensure_host_schema(&mut connection).await.unwrap();
            assert!(
                host_v15_schema_present(&mut connection).await.unwrap(),
                "ensure_host_schema restores {label}"
            );
        }

        // v16: both plugin tables, unique OAuth client URL, and settings columns.
        assert!(
            host_v16_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have both schema 16 plugin tables"
        );
        for table in ["host_plugin_settings", "host_mcp_oauth_clients"] {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
                .execute(&mut *connection)
                .await
                .unwrap();
            assert!(
                !host_v16_schema_present(&mut connection).await.unwrap(),
                "a Host without {table} must fail the v16 probe"
            );
            ensure_host_schema(&mut connection).await.unwrap();
            assert!(
                host_v16_schema_present(&mut connection).await.unwrap(),
                "ensure_host_schema restores {table}"
            );
        }
        {
            let mut tx = connection.begin().await.unwrap();
            sqlx::query(
                "ALTER TABLE host_mcp_oauth_clients DROP CONSTRAINT host_mcp_oauth_clients_url_key",
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            assert!(
                !host_v16_schema_present(&mut tx).await.unwrap(),
                "a Host without the unique OAuth client URL must fail the v16 probe"
            );
            tx.rollback().await.unwrap();
        }
        {
            let mut tx = connection.begin().await.unwrap();
            sqlx::query("ALTER TABLE host_plugin_settings DROP COLUMN oauth_clients_configured")
                .execute(&mut *tx)
                .await
                .unwrap();
            assert!(
                !host_v16_schema_present(&mut tx).await.unwrap(),
                "a Host without a schema 16 column must fail the v16 probe"
            );
            tx.rollback().await.unwrap();
        }

        // v17: space_invitations landing columns and their text type.
        assert!(
            host_v17_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have the schema 17 landing columns"
        );
        for column in ["landing_kind", "landing_id"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE space_invitations DROP COLUMN {column}"
            )))
            .execute(&mut *connection)
            .await
            .unwrap();
            assert!(
                !host_v17_schema_present(&mut connection).await.unwrap(),
                "a Host without {column} must fail the v17 probe"
            );
            ensure_host_schema(&mut connection).await.unwrap();
            assert!(
                host_v17_schema_present(&mut connection).await.unwrap(),
                "ensure_host_schema restores {column}"
            );
        }
        {
            let mut tx = connection.begin().await.unwrap();
            sqlx::query(
                "ALTER TABLE space_invitations ALTER COLUMN landing_kind TYPE BIGINT USING NULL",
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            assert!(
                !host_v17_schema_present(&mut tx).await.unwrap(),
                "a non-text landing column must fail the v17 probe"
            );
            tx.rollback().await.unwrap();
        }

        // v18: web-search columns on host_deployment_config and host_deployment_usage.
        assert!(
            host_v18_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have the schema 18 web-search columns"
        );
        for (table, column) in [
            ("host_deployment_config", "web_search_json"),
            ("host_deployment_config", "sealed_web_search_api_key"),
            ("host_deployment_usage", "web_search_requests"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE {table} DROP COLUMN {column}"
            )))
            .execute(&mut *connection)
            .await
            .unwrap();
            assert!(
                !host_v18_schema_present(&mut connection).await.unwrap(),
                "a Host without {table}.{column} must fail the v18 probe"
            );
            ensure_host_schema(&mut connection).await.unwrap();
            assert!(
                host_v18_schema_present(&mut connection).await.unwrap(),
                "ensure_host_schema restores {table}.{column}"
            );
        }

        // v19: custom_host column and unique index on host_spaces.
        assert!(
            host_v19_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have the schema 19 custom_host column and index"
        );
        for (label, statement) in [
            (
                "host_spaces_custom_host",
                "DROP INDEX host_spaces_custom_host",
            ),
            (
                "host_spaces.custom_host",
                "ALTER TABLE host_spaces DROP COLUMN custom_host",
            ),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&mut *connection)
                .await
                .unwrap();
            assert!(
                !host_v19_schema_present(&mut connection).await.unwrap(),
                "a Host without {label} must fail the v19 probe"
            );
            ensure_host_schema(&mut connection).await.unwrap();
            assert!(
                host_v19_schema_present(&mut connection).await.unwrap(),
                "ensure_host_schema restores {label}"
            );
        }

        // v20: Account-bound credit tables and account_id attribution columns.
        assert!(
            host_v20_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have the schema 20 Account-credit objects"
        );
        for (label, statement) in [
            ("host_account_credits", "DROP TABLE host_account_credits"),
            (
                "host_account_credit_grants",
                "DROP TABLE host_account_credit_grants",
            ),
            (
                "host_deployment_usage.account_id",
                "ALTER TABLE host_deployment_usage DROP COLUMN account_id",
            ),
            (
                "host_deployment_compute_usage.account_id",
                "ALTER TABLE host_deployment_compute_usage DROP COLUMN account_id",
            ),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&mut *connection)
                .await
                .unwrap();
            assert!(
                !host_v20_schema_present(&mut connection).await.unwrap(),
                "a Host without {label} must fail the v20 probe"
            );
            ensure_host_schema(&mut connection).await.unwrap();
            assert!(
                host_v20_schema_present(&mut connection).await.unwrap(),
                "ensure_host_schema restores {label}"
            );
        }

        // v21: Push Relay channel and message tables with their indexes.
        assert!(
            host_v21_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have the schema 21 Push Relay tables and indexes"
        );
        for (label, statement) in [
            ("push_relay_messages", "DROP TABLE push_relay_messages"),
            ("push_relay_channels", "DROP TABLE push_relay_channels"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&mut *connection)
                .await
                .unwrap();
            assert!(
                !host_v21_schema_present(&mut connection).await.unwrap(),
                "a Host without {label} must fail the v21 probe"
            );
            ensure_host_schema(&mut connection).await.unwrap();
            assert!(
                host_v21_schema_present(&mut connection).await.unwrap(),
                "ensure_host_schema restores {label}"
            );
        }

        // v22: host_deployment_config.catalog_credits_per_usd column.
        assert!(
            host_v22_schema_present(&mut connection).await.unwrap(),
            "a fresh Host baseline must have the schema 22 catalog_credits_per_usd column"
        );
        sqlx::query("ALTER TABLE host_deployment_config DROP COLUMN catalog_credits_per_usd")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !host_v22_schema_present(&mut connection).await.unwrap(),
            "a Host without catalog_credits_per_usd must fail the v22 probe"
        );
        ensure_host_schema(&mut connection).await.unwrap();
        assert!(
            host_v22_schema_present(&mut connection).await.unwrap(),
            "ensure_host_schema restores catalog_credits_per_usd"
        );

        drop(connection);
        admin.close().await;
        pool.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn postgres_fresh_baseline_matches_full_convergence() {
        use sqlx::Connection as _;

        let Some(base_url) = test_database_url() else {
            return;
        };
        let isolated = crate::postgres::IsolatedTestDatabase::create(&base_url)
            .await
            .unwrap();
        let url = isolated.url().to_owned();
        let (runtime, fresh_schema) = test_pool(&url).await.unwrap();
        let fresh_admin = test_admin_pool(&url, &fresh_schema).await.unwrap();

        let converged_schema = format!("neha_host_converge_{}", uuid::Uuid::new_v4().simple());
        let mut conn = sqlx::PgConnection::connect(&url).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE SCHEMA {converged_schema};\nSET search_path TO {converged_schema}, public;\n"
        )))
        .execute(&mut conn)
        .await
        .unwrap();
        let mut tx = conn.begin().await.unwrap();
        initialize_convergence(&mut tx).await.unwrap();
        tx.commit().await.unwrap();
        super::ensure_concurrent_indexes(&mut conn).await.unwrap();
        conn.close().await.unwrap();
        let converged_admin = test_admin_pool(&url, &converged_schema).await.unwrap();

        #[derive(Debug, Eq, PartialEq)]
        struct CatalogSnapshot {
            columns: Vec<(String, String, String, bool, String)>,
            constraints: Vec<(String, String, String, String)>,
            indexes: Vec<(String, String)>,
            rls: Vec<(String, String, String, bool, bool, String, String)>,
            space_version: (i64, i64),
            host_version: (i64, i64),
        }

        async fn snapshot_catalog(pool: &sqlx::PgPool, schema: &str) -> CatalogSnapshot {
            let schema_prefix = format!("{schema}.");
            let columns: Vec<(String, String, String, bool, String)> = sqlx::query_as(
                "SELECT c.relname::text, a.attname::text, \
                        pg_catalog.format_type(a.atttypid, a.atttypmod), a.attnotnull, \
                        COALESCE(pg_catalog.pg_get_expr(ad.adbin, ad.adrelid), '') \
                 FROM pg_catalog.pg_attribute a \
                 JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 LEFT JOIN pg_catalog.pg_attrdef ad \
                   ON ad.adrelid = a.attrelid AND ad.adnum = a.attnum \
                 WHERE n.nspname = current_schema() \
                   AND c.relkind IN ('r', 'p') \
                   AND a.attnum > 0 AND NOT a.attisdropped \
                 ORDER BY c.relname, a.attnum",
            )
            .fetch_all(pool)
            .await
            .unwrap();
            let constraints: Vec<(String, String, String, String)> = sqlx::query_as(
                "SELECT c.relname::text, con.conname::text, con.contype::text, \
                        pg_catalog.pg_get_constraintdef(con.oid) \
                 FROM pg_catalog.pg_constraint con \
                 JOIN pg_catalog.pg_class c ON c.oid = con.conrelid \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = current_schema() \
                 ORDER BY c.relname, con.conname",
            )
            .fetch_all(pool)
            .await
            .unwrap();
            let indexes: Vec<(String, String)> = sqlx::query_as(
                "SELECT indexname::text, indexdef::text \
                 FROM pg_indexes WHERE schemaname = current_schema() \
                 ORDER BY indexname",
            )
            .fetch_all(pool)
            .await
            .unwrap()
            .into_iter()
            .map(|(name, def): (String, String)| (name, def.replace(&schema_prefix, "<schema>.")))
            .collect();
            let rls: Vec<(String, String, String, bool, bool, String, String)> = sqlx::query_as(
                "SELECT c.relname::text, COALESCE(p.polname::text, ''), \
                        COALESCE(p.polcmd::text, ''), \
                        c.relrowsecurity, c.relforcerowsecurity, \
                        COALESCE(pg_catalog.pg_get_expr(p.polqual, p.polrelid), ''), \
                        COALESCE(pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid), '') \
                 FROM pg_catalog.pg_class c \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 LEFT JOIN pg_catalog.pg_policy p ON p.polrelid = c.oid \
                 WHERE n.nspname = current_schema() AND c.relkind IN ('r', 'p') \
                 ORDER BY c.relname, p.polname",
            )
            .fetch_all(pool)
            .await
            .unwrap();
            let space_version: (i64, i64) =
                sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                    .fetch_one(pool)
                    .await
                    .unwrap();
            let host_version: (i64, i64) =
                sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
                    .fetch_one(pool)
                    .await
                    .unwrap();
            CatalogSnapshot {
                columns,
                constraints,
                indexes,
                rls,
                space_version,
                host_version,
            }
        }

        let fresh_snap = snapshot_catalog(&fresh_admin, &fresh_schema).await;
        let converged_snap = snapshot_catalog(&converged_admin, &converged_schema).await;
        assert_eq!(
            fresh_snap, converged_snap,
            "fresh Space+Host baseline fast path must match full convergence bidirectionally"
        );

        initialize(&fresh_admin).await.unwrap();
        let after_reinit = snapshot_catalog(&fresh_admin, &fresh_schema).await;
        assert_eq!(
            fresh_snap, after_reinit,
            "re-running initialize on a fresh baseline must be idempotent"
        );
        // Confirm the read-only fast path accepts the healthy converged baseline
        // and falls through to self-heal whenever a Space or Host object or
        // runtime-role ACL is damaged at the current version.
        {
            let mut conn = fresh_admin.acquire().await.unwrap();
            assert!(
                super::space_schema::current_space_schema_converged_in_tx(&mut conn, None)
                    .await
                    .unwrap()
                    && super::host_schema_converged_in_tx(&mut conn).await.unwrap(),
                "a freshly initialized baseline must satisfy the read-only fast path"
            );
            let role = Some("neha_runtime");
            super::initialize_connection_with_role(&mut conn, role)
                .await
                .unwrap();
            assert!(
                super::space_schema::current_space_schema_converged_in_tx(&mut conn, role)
                    .await
                    .unwrap()
                    && super::host_schema_converged_in_tx(&mut conn).await.unwrap(),
                "a baseline initialized with runtime_role must satisfy the read-only fast path"
            );
            let mutated_guard = format!(
                "CREATE OR REPLACE FUNCTION neha_purge_space_events(target_space UUID) \
                 RETURNS BIGINT LANGUAGE plpgsql SECURITY DEFINER \
                 SET search_path = \"{fresh_schema}\", pg_catalog, pg_temp \
                 AS $neha$ BEGIN RETURN 0; END $neha$;\n\
                 REVOKE ALL ON FUNCTION neha_purge_space_events(UUID) FROM PUBLIC;\n\
                 GRANT EXECUTE ON FUNCTION neha_purge_space_events(UUID) TO neha_runtime;"
            );
            let mutated_cross_fn = format!(
                "CREATE OR REPLACE FUNCTION neha_pending_worker_cleanups() \
                 RETURNS TABLE(space_id UUID, epoch BIGINT, keep_data BOOLEAN, current_epoch BIGINT) \
                 LANGUAGE sql STABLE SECURITY DEFINER \
                 SET search_path = \"{fresh_schema}\", pg_catalog, pg_temp \
                 SET neha.cross_space_scan = '1' \
                 AS $neha$ SELECT wc.space_id, wc.epoch, wc.keep_data, 0::BIGINT FROM space_worker_cleanups wc $neha$;\n\
                 REVOKE ALL ON FUNCTION neha_pending_worker_cleanups() FROM PUBLIC;\n\
                 GRANT EXECUTE ON FUNCTION neha_pending_worker_cleanups() TO neha_runtime;"
            );
            let damages = [
                ("dropped Host index", "DROP INDEX host_spaces_custom_host"),
                (
                    "dropped relay index",
                    "DROP INDEX push_relay_channels_session",
                ),
                (
                    "dropped Space concurrent index",
                    "DROP INDEX runs_started_at",
                ),
                (
                    "dropped Space v75 column",
                    "ALTER TABLE background_processes DROP COLUMN externally_tainted",
                ),
                (
                    "dropped event-delete guard",
                    "DROP FUNCTION neha_purge_space_events(UUID)",
                ),
                (
                    "unlocked event-delete guard search_path",
                    "ALTER FUNCTION neha_purge_space_events(UUID) RESET search_path",
                ),
                ("mutated event-delete guard body", mutated_guard.as_str()),
                (
                    "mutated neha_current_space_id body",
                    "CREATE OR REPLACE FUNCTION neha_current_space_id() RETURNS UUID \
                     LANGUAGE sql STABLE AS $$ SELECT NULL::UUID $$",
                ),
                (
                    "mutated cross-Space function body",
                    mutated_cross_fn.as_str(),
                ),
                (
                    "dropped RLS policy",
                    "DROP POLICY neha_space_isolation ON events",
                ),
                (
                    "re-granted DELETE on finalized events",
                    "GRANT DELETE ON events TO neha_runtime",
                ),
            ];
            // Verify every single damage trips the read-only fast path in
            // isolation using transactional DDL rollbacks.
            for (label, damage) in &damages {
                let mut tx = sqlx::Connection::begin(&mut *conn).await.unwrap();
                sqlx::raw_sql(sqlx::AssertSqlSafe(*damage))
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                let converged =
                    super::space_schema::current_space_schema_converged_in_tx(&mut tx, role)
                        .await
                        .unwrap()
                        && super::host_schema_converged_in_tx(&mut tx).await.unwrap();
                assert!(
                    !converged,
                    "read-only fast path must detect {label} and fall through to convergence"
                );
                tx.rollback().await.unwrap();
            }
            // Group non-overlapping damages into three full convergence passes
            // (splitting the three mutually-overlapping mutations of
            // `neha_purge_space_events(UUID)`) so every object's self-heal is
            // verified without repeating ten identical full convergences.
            let heal_passes: [(&str, &[usize]); 3] = [
                (
                    "all independent baseline damages",
                    &[0, 1, 2, 3, 6, 7, 8, 9],
                ),
                ("unlocked event-delete guard search_path", &[4]),
                ("mutated event-delete guard body", &[5]),
            ];
            for (pass_label, indices) in heal_passes {
                for &index in indices {
                    sqlx::raw_sql(sqlx::AssertSqlSafe(damages[index].1))
                        .execute(&mut *conn)
                        .await
                        .unwrap();
                }
                let converged =
                    super::space_schema::current_space_schema_converged_in_tx(&mut conn, role)
                        .await
                        .unwrap()
                        && super::host_schema_converged_in_tx(&mut conn).await.unwrap();
                assert!(
                    !converged,
                    "read-only fast path must detect {pass_label} and fall through to convergence"
                );
                super::initialize_connection_with_role(&mut conn, role)
                    .await
                    .unwrap();
                assert!(
                    super::space_schema::current_space_schema_converged_in_tx(&mut conn, role)
                        .await
                        .unwrap()
                        && super::host_schema_converged_in_tx(&mut conn).await.unwrap(),
                    "initialize must self-heal {pass_label}"
                );
            }
        }
        assert_eq!(
            fresh_snap,
            snapshot_catalog(&fresh_admin, &fresh_schema).await,
            "self-healed baseline must match full convergence bit-for-bit"
        );
        verify_schema_versions(&runtime).await.unwrap();

        converged_admin.close().await;
        fresh_admin.close().await;
        runtime.close().await;
        let mut cleanup = sqlx::PgConnection::connect(&url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA {converged_schema} CASCADE"
        )))
        .execute(&mut cleanup)
        .await
        .unwrap();
        cleanup.close().await.unwrap();
        drop_test_schema(&url, &fresh_schema).await.unwrap();
        isolated.drop_database().await.unwrap();
    }
}
