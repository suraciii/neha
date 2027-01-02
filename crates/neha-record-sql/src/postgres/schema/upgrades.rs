//! Fresh-install, expand, converge, and cluster schema initialization.

use sqlx::postgres::PgPool;
use sqlx::{Connection, PgConnection};

use crate::schema::{
    SCHEMA_VERSION, SchemaError, V63_TABLES, V64_TABLES, V65_TABLES, V69_TABLES, V70_TABLES,
    V77_TABLES,
};

use super::catalog::{
    acquire_init_lock, baseline_space_catalog_present, check_version, column_exists,
    existing_column_count, existing_table_count, space_tables_present, table_exists, table_version,
    unique_index_valid,
};
use super::ddl::{
    BASELINE_SPACE_DDL_SQL, BASELINE_SPACE_INDEXES_SQL, FRESH_BASELINE_INDEX_NAMES,
    FRESH_BASELINE_SQL, OLDEST_SUPPORTED_SPACE_VERSION, V63_SCHEMA, V64_SCHEMA, V65_SCHEMA,
    V66_SCHEMA, V68_SCHEMA, V69_SCHEMA, V69_TABLE_SCHEMA, V70_SCHEMA, V71_SCHEMA, V72_SCHEMA,
    V73_SCHEMA, V74_SCHEMA, V75_SCHEMA, V76_SCHEMA, V77_SCHEMA, V78_SCHEMA, V79_SCHEMA, V80_SCHEMA,
    V81_SCHEMA, V82_SCHEMA, V83_SCHEMA, V84_SCHEMA, V86_SCHEMA, V87_SCHEMA,
};
use super::indexes::{
    CLEAN_TABLE_TRGM_INDEXES, V62_ACTIVE_BOT_CHAT_INDEX, all_concurrent_space_indexes_valid,
    clean_space_indexes_valid, ensure_concurrent_space_indexes_locked,
    ensure_search_extensions_in_tx, search_extensions_available, search_extensions_ready,
    trgm_index_ddl,
};
use super::security::{
    configured_runtime_role, enable_space_security, ensure_cross_space_scan,
    ensure_event_delete_guard, ensure_migrate_reader, finalize_event_delete_guard_for,
    grant_runtime_role, grant_runtime_role_for, preserve_finalized_event_delete_guard,
    space_security_and_grants_converged,
};

/// Returns whether the active PostgreSQL schema has no tables or views yet.
pub async fn schema_is_empty(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT 1 \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relkind IN ('r', 'p', 'v', 'f'))",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)
}

/// Installs the fresh Space baseline DDL, version row, and RLS policies inside
/// an existing owner transaction.
pub async fn install_fresh_space_tables_in_tx(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let ext = ensure_search_extensions_in_tx(connection).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(FRESH_BASELINE_SQL.as_str()))
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    if let Some(ext) = ext {
        for (index_name, table, col) in CLEAN_TABLE_TRGM_INDEXES {
            let ddl = trgm_index_ddl(false, index_name, table, col, &ext);
            sqlx::query(sqlx::AssertSqlSafe(ddl))
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }
    Ok(())
}

/// Installs the event-delete guard, migration reader, runtime/gateway grants,
/// and immediate event ACL finalization for a fresh schema inside an owner
/// transaction.
pub async fn finalize_fresh_space_in_tx(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let role = configured_runtime_role()?;
    finalize_fresh_space_in_tx_for(connection, role.as_deref()).await
}

/// Variant of [`finalize_fresh_space_in_tx`] using an explicit runtime role.
pub async fn finalize_fresh_space_in_tx_for(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
) -> Result<(), SchemaError> {
    ensure_event_delete_guard(connection).await?;
    ensure_migrate_reader(connection).await?;
    ensure_cross_space_scan(connection).await?;
    grant_runtime_role_for(connection, runtime_role).await?;
    // A fresh baseline has no N-1 Pod to keep compatible; make its event
    // log append-only immediately.
    finalize_event_delete_guard_for(connection, false, runtime_role).await?;
    Ok(())
}

/// Verifies the Space baseline tables, columns, and token index before startup
/// converges or expands the schema.
///
/// A missing baseline object is a damaged or partial schema; a rollout cannot
/// recreate it and `migrate-schema --expand` cannot repair it.
pub async fn verify_space_baseline_objects_in_tx(
    connection: &mut PgConnection,
    space: i64,
) -> Result<(), SchemaError> {
    if !space_tables_present(connection).await?
        || !baseline_space_catalog_present(connection).await?
    {
        return Err(SchemaError::Database(
            sqlx::Error::Configuration(
                format!(
                    "the PostgreSQL schema {space} is missing required Space baseline objects (tables, columns, or the page_public_links token index); restore a supported backup or rebuild the Space schema"
                )
                .into(),
            )
            .to_string(),
        ));
    }
    Ok(())
}

/// Verifies that an existing pre-current Space baseline already has its
/// required rollout objects before owner startup converges it.
pub async fn verify_existing_space_objects_in_tx(
    connection: &mut PgConnection,
    space: i64,
) -> Result<(), SchemaError> {
    verify_space_baseline_objects_in_tx(connection, space).await?;
    if !v63_schema_present(connection).await?
        || !v64_schema_present(connection).await?
        || !v65_schema_present(connection).await?
        || !v66_schema_present(connection).await?
        || !v68_schema_present(connection).await?
        || !v69_schema_present(connection).await?
        || !v70_schema_present(connection).await?
        || !v71_schema_present(connection).await?
        || !v72_schema_present(connection).await?
        || !v73_schema_present(connection).await?
        || !v74_schema_present(connection).await?
        || !v75_schema_present(connection).await?
        || !v76_schema_present(connection).await?
        || !v77_schema_present(connection).await?
        || !v78_schema_present(connection).await?
        || !v79_schema_present(connection).await?
        || !v80_schema_present(connection).await?
        || !v81_schema_present(connection).await?
        || !v82_schema_present(connection).await?
        || !v83_schema_present(connection).await?
        || !v84_schema_present(connection).await?
        || !v86_schema_present(connection).await?
        || !v87_schema_present(connection).await?
        || !clean_space_indexes_valid(connection).await?
    {
        return Err(SchemaError::Database(
            sqlx::Error::Configuration(
                format!(
                    "the PostgreSQL schema {space} baseline is missing schema 63/64/65/66 objects, schema 67 indexes, schema 68 update policy, schema 69 usage-total objects, schema 70 reservation table, schema 71 conversation columns, schema 72 message source column, schema 73 task title/group archive columns, schema 74 read-watermark table, schema 75 background-process origin column, schema 76 memory-tombstone table, schema 77 event-fact columns and run-steers table, schema 78 command actor column, schema 79 Workspace archive multipart upload column, schema 80 space limits column, schema 81 task state columns, schema 82 application policy columns, schema 83 deferred wakes, schema 84 thread/task archive columns, schema 86 per-member MCP OAuth client overrides, schema 87 work progress columns, or valid clean indexes; run migrate-schema --expand before startup"
                )
                .into(),
            )
            .to_string(),
        ));
    }
    Ok(())
}

/// Applies idempotent Space-side object upgrades and security policies inside
/// an existing owner transaction without changing `neha_schema.version`.
pub async fn upgrade_space_tables_in_tx(connection: &mut PgConnection) -> Result<(), SchemaError> {
    ensure_cluster_schema(connection).await?;
    ensure_v62_schema(connection).await?;
    ensure_v63_schema(connection).await?;
    ensure_v64_schema(connection).await?;
    ensure_v65_schema(connection).await?;
    ensure_v66_schema(connection).await?;
    ensure_v68_schema(connection).await?;
    ensure_v69_schema(connection).await?;
    ensure_v70_schema(connection).await?;
    ensure_v71_schema(connection).await?;
    ensure_v72_schema(connection).await?;
    ensure_v73_schema(connection).await?;
    ensure_v74_schema(connection).await?;
    ensure_v75_schema(connection).await?;
    ensure_v76_schema(connection).await?;
    ensure_v77_schema(connection).await?;
    ensure_v78_schema(connection).await?;
    ensure_v79_schema(connection).await?;
    ensure_v80_schema(connection).await?;
    ensure_v81_schema(connection).await?;
    ensure_v82_schema(connection).await?;
    ensure_v83_schema(connection).await?;
    ensure_v84_schema(connection).await?;
    ensure_v86_schema(connection).await?;
    ensure_v87_schema(connection).await?;
    ensure_event_delete_guard(connection).await?;
    ensure_migrate_reader(connection).await?;
    enable_space_security(connection).await?;
    ensure_cross_space_scan(connection).await?;
    Ok(())
}

/// Runs the Space-side expand steps inside an owner transaction.
pub async fn expand_space_in_tx(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let role = configured_runtime_role()?;
    expand_space_in_tx_for(connection, role.as_deref()).await
}

/// Variant of [`expand_space_in_tx`] using an explicit runtime role.
pub async fn expand_space_in_tx_for(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
) -> Result<(), SchemaError> {
    if !space_tables_present(connection).await?
        || !baseline_space_catalog_present(connection).await?
    {
        return Err(SchemaError::Database(
            sqlx::Error::Configuration(
                "the PostgreSQL Space baseline is missing required baseline objects (tables, columns, or the page_public_links token index); restore a supported backup or rebuild the Space schema"
                    .into(),
            )
            .to_string(),
        ));
    }
    ensure_cluster_schema(connection).await?;
    ensure_v62_schema(connection).await?;
    ensure_v63_schema(connection).await?;
    ensure_v64_schema(connection).await?;
    ensure_v65_schema(connection).await?;
    ensure_v66_schema(connection).await?;
    ensure_v68_schema(connection).await?;
    ensure_v69_tables_in_tx(connection).await?;
    ensure_v70_schema(connection).await?;
    ensure_v71_schema(connection).await?;
    ensure_v72_schema(connection).await?;
    ensure_v73_schema(connection).await?;
    ensure_v74_schema(connection).await?;
    ensure_v75_schema(connection).await?;
    ensure_v76_schema(connection).await?;
    ensure_v77_schema(connection).await?;
    ensure_v78_schema(connection).await?;
    ensure_v79_schema(connection).await?;
    ensure_v80_schema(connection).await?;
    ensure_v81_schema(connection).await?;
    ensure_v82_schema(connection).await?;
    ensure_v83_schema(connection).await?;
    ensure_v84_schema(connection).await?;
    ensure_v86_schema(connection).await?;
    ensure_v87_schema(connection).await?;
    ensure_event_delete_guard(connection).await?;
    ensure_migrate_reader(connection).await?;
    enable_space_security(connection).await?;
    ensure_cross_space_scan(connection).await?;
    grant_runtime_role_for(connection, runtime_role).await?;
    Ok(())
}

/// Converges all Space-side tables, indexes, version metadata, and RLS policies
/// inside an existing owner transaction.
pub async fn converge_space_tables_in_tx(connection: &mut PgConnection) -> Result<(), SchemaError> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(BASELINE_SPACE_DDL_SQL.as_str()))
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    ensure_v62_schema(connection).await?;
    ensure_v63_schema(connection).await?;
    ensure_v64_schema(connection).await?;
    ensure_v65_schema(connection).await?;
    ensure_v66_schema(connection).await?;
    ensure_v68_schema(connection).await?;
    ensure_v69_schema(connection).await?;
    ensure_v70_schema(connection).await?;
    ensure_v71_schema(connection).await?;
    ensure_v72_schema(connection).await?;
    ensure_v73_schema(connection).await?;
    ensure_v74_schema(connection).await?;
    ensure_v75_schema(connection).await?;
    ensure_v76_schema(connection).await?;
    ensure_v77_schema(connection).await?;
    ensure_v78_schema(connection).await?;
    ensure_v79_schema(connection).await?;
    ensure_v80_schema(connection).await?;
    ensure_v81_schema(connection).await?;
    ensure_v82_schema(connection).await?;
    ensure_v83_schema(connection).await?;
    ensure_v84_schema(connection).await?;
    ensure_v86_schema(connection).await?;
    ensure_v87_schema(connection).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(BASELINE_SPACE_INDEXES_SQL.as_str()))
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let ext = ensure_search_extensions_in_tx(connection).await?;
    if let Some(ext) = ext {
        for (index_name, table, col) in CLEAN_TABLE_TRGM_INDEXES {
            let ddl = trgm_index_ddl(false, index_name, table, col, &ext);
            sqlx::query(sqlx::AssertSqlSafe(ddl))
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }
    ensure_cluster_schema(connection).await?;
    ensure_event_delete_guard(connection).await?;
    check_version(connection, "neha_schema", SCHEMA_VERSION).await?;
    ensure_migrate_reader(connection).await?;
    enable_space_security(connection).await?;
    ensure_cross_space_scan(connection).await?;
    Ok(())
}

/// Creates or verifies the Space baseline schema in one transaction.
pub async fn initialize(pool: &PgPool) -> Result<(), SchemaError> {
    let mut connection = pool
        .acquire()
        .await
        .map_err(crate::schema::schema_database)?;
    initialize_connection(&mut connection).await
}

pub(crate) async fn initialize_connection(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let mut transaction = connection
        .begin()
        .await
        .map_err(crate::schema::schema_database)?;
    acquire_init_lock(&mut transaction).await?;
    if schema_is_empty(&mut transaction).await? {
        install_fresh_space_tables_in_tx(&mut transaction).await?;
        finalize_fresh_space_in_tx(&mut transaction).await?;
        transaction
            .commit()
            .await
            .map_err(crate::schema::schema_database)?;
        return Ok(());
    }
    if let Some(space) = table_version(&mut transaction, "neha_schema").await? {
        if space > SCHEMA_VERSION {
            return Err(SchemaError::TooNew {
                found: space,
                supported: SCHEMA_VERSION,
            });
        }
        if space < OLDEST_SUPPORTED_SPACE_VERSION {
            return Err(SchemaError::Database(sqlx::Error::Configuration(
                format!(
                    "unsupported PostgreSQL baseline Space {space}; supported Space versions are {} through {}; restore a supported backup or migrate it offline",
                    OLDEST_SUPPORTED_SPACE_VERSION,
                    SCHEMA_VERSION,
                )
                .into(),
            ).to_string()));
        }
        if space < SCHEMA_VERSION {
            verify_existing_space_objects_in_tx(&mut transaction, space).await?;
            let role = configured_runtime_role()?;
            if current_space_schema_converged_in_tx(&mut transaction, role.as_deref()).await? {
                transaction
                    .commit()
                    .await
                    .map_err(crate::schema::schema_database)?;
                return Ok(());
            }
            // Existing baselines keep their physical version and minimum reader
            // versions. The presence gates above prevent startup from installing
            // missing rollout tables or columns.
            upgrade_space_tables_in_tx(&mut transaction).await?;
            grant_runtime_role(&mut transaction).await?;
            // A shared schema 39 is not proof that contract finalized the
            // event ACL; only the durable marker is.
            preserve_finalized_event_delete_guard(&mut transaction).await?;
            transaction
                .commit()
                .await
                .map_err(crate::schema::schema_database)?;
            ensure_concurrent_space_indexes_locked(connection).await?;
            return Ok(());
        }
        verify_space_baseline_objects_in_tx(&mut transaction, space).await?;
        let role = configured_runtime_role()?;
        if current_space_schema_converged_in_tx(&mut transaction, role.as_deref()).await? {
            transaction
                .commit()
                .await
                .map_err(crate::schema::schema_database)?;
            return Ok(());
        }
    }
    initialize_convergence(&mut transaction).await?;
    transaction
        .commit()
        .await
        .map_err(crate::schema::schema_database)?;
    ensure_concurrent_space_indexes_locked(connection).await?;
    Ok(())
}

/// Read-only verification that a Space schema (at `SCHEMA_VERSION` or an
/// already-expanded pre-current baseline) has every table, additive column,
/// valid index (including concurrent and trigram indexes when search extensions
/// are installed), cluster metadata column, RLS policy, guard function,
/// cross-Space function, and role grant already converged.
///
/// Returning `Ok(false)` on any discrepancy lets the caller fall through to
/// full convergence + concurrent index repair so production self-healing stays
/// intact.
pub async fn current_space_schema_converged_in_tx(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
) -> Result<bool, SchemaError> {
    // 1. `neha_schema` rollout metadata columns and non-null values.
    if existing_column_count(
        connection,
        "neha_schema",
        &["min_reader_version", "event_guard_finalized"],
    )
    .await?
        != 2
    {
        return Ok(false);
    }
    let meta_row: Option<(bool, bool)> = sqlx::query_as(
        "SELECT min_reader_version IS NOT NULL, event_guard_finalized FROM neha_schema LIMIT 1",
    )
    .fetch_optional(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let Some((has_min_reader, event_guard_is_finalized)) = meta_row else {
        return Ok(false);
    };
    if !has_min_reader {
        return Ok(false);
    }

    // 2. Additive rollout probes v63..v80.
    if !v63_schema_present(connection).await?
        || !v64_schema_present(connection).await?
        || !v65_schema_present(connection).await?
        || !v66_schema_present(connection).await?
        || !v67_schema_present(connection).await?
        || !v68_schema_present(connection).await?
        || !v69_schema_present(connection).await?
        || !v70_schema_present(connection).await?
        || !v71_schema_present(connection).await?
        || !v72_schema_present(connection).await?
        || !v73_schema_present(connection).await?
        || !v74_schema_present(connection).await?
        || !v75_schema_present(connection).await?
        || !v76_schema_present(connection).await?
        || !v77_schema_present(connection).await?
        || !v78_schema_present(connection).await?
        || !v79_schema_present(connection).await?
        || !v80_schema_present(connection).await?
        || !v81_schema_present(connection).await?
        || !v82_schema_present(connection).await?
        || !v83_schema_present(connection).await?
        || !v84_schema_present(connection).await?
        || !v86_schema_present(connection).await?
        || !v87_schema_present(connection).await?
    {
        return Ok(false);
    }

    // 3. Cluster schema columns and exact `cluster_nodes_compute_pool` index shape.
    let cluster_columns_ok: bool = sqlx::query_scalar(
        "SELECT EXISTS( \
           SELECT 1 FROM pg_catalog.pg_attribute a \
           JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
           JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
           JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
           WHERE n.nspname = current_schema() \
             AND c.relname = 'cluster_nodes' AND c.relkind IN ('r', 'p') \
             AND a.attname = 'compute_pool' AND a.attnum > 0 AND NOT a.attisdropped \
             AND a.attnotnull \
             AND pg_catalog.pg_get_expr(d.adbin, d.adrelid) = '''default''::text' \
         ) \
         AND EXISTS( \
           SELECT 1 FROM pg_catalog.pg_attribute a \
           JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
           JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
           WHERE n.nspname = current_schema() \
             AND c.relname = 'cluster_nodes' AND c.relkind IN ('r', 'p') \
             AND a.attname = 'app_version' AND a.attnum > 0 AND NOT a.attisdropped \
         ) \
         AND (SELECT COUNT(*) FROM pg_catalog.pg_attribute a \
              JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
              JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
              WHERE n.nspname = current_schema() \
                AND c.relname = 'space_leases' AND c.relkind IN ('r', 'p') \
                AND a.attname IN ('owner_pod_id', 'draining') \
                AND a.attnum > 0 AND NOT a.attisdropped) = 2",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if !cluster_columns_ok {
        return Ok(false);
    }
    let compute_pool_index_ok: bool = sqlx::query_scalar(CLUSTER_COMPUTE_POOL_INDEX_PRESENT)
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    if !compute_pool_index_ok {
        return Ok(false);
    }

    // 4. Every baseline index in `FRESH_BASELINE_SQL` and every concurrent/trigram index.
    let baseline_index_names: &[String] = &FRESH_BASELINE_INDEX_NAMES;
    let valid_baseline_indexes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND i.indisvalid",
    )
    .bind(baseline_index_names)
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if valid_baseline_indexes != baseline_index_names.len() as i64 {
        return Ok(false);
    }
    if !search_extensions_ready(connection).await?
        && search_extensions_available(connection).await?
    {
        return Ok(false);
    }
    if !all_concurrent_space_indexes_valid(connection).await? {
        return Ok(false);
    }

    // 5. Security: RLS, policies, guard functions, cross-Space functions, and role ACLs.
    space_security_and_grants_converged(connection, runtime_role, event_guard_is_finalized).await
}

pub(crate) async fn initialize_convergence(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    converge_space_tables_in_tx(connection).await?;
    grant_runtime_role(connection).await?;
    preserve_finalized_event_delete_guard(connection).await?;
    Ok(())
}

/// The server-local rollout DDL shared by fresh Space baselines and
/// `--expand` convergence: cluster placement, lease ownership, cleanup
/// bookkeeping, and the `neha_schema` reader/event-guard columns.
pub(crate) const CLUSTER_SCHEMA_SQL: &str = "CREATE TABLE IF NOT EXISTS cluster_nodes (pod_id UUID PRIMARY KEY, pod_addr TEXT NOT NULL DEFAULT '', last_heartbeat TIMESTAMPTZ NOT NULL, draining BOOLEAN NOT NULL DEFAULT false, app_version TEXT, compute_pool TEXT NOT NULL DEFAULT 'default');\n\
     ALTER TABLE cluster_nodes ADD COLUMN IF NOT EXISTS app_version TEXT;\n\
     ALTER TABLE cluster_nodes ADD COLUMN IF NOT EXISTS compute_pool TEXT NOT NULL DEFAULT 'default';\n\
     ALTER TABLE cluster_nodes ALTER COLUMN compute_pool SET DEFAULT 'default';\n\
     ALTER TABLE cluster_nodes ALTER COLUMN compute_pool SET NOT NULL;\n\
     CREATE TABLE IF NOT EXISTS space_next_wakeups (space_id UUID PRIMARY KEY, next_due_at BIGINT NOT NULL);\n\
     CREATE INDEX IF NOT EXISTS space_next_wakeups_due ON space_next_wakeups(next_due_at);\n\
     ALTER TABLE space_leases ADD COLUMN IF NOT EXISTS owner_pod_id UUID;\n\
     ALTER TABLE space_leases ADD COLUMN IF NOT EXISTS draining BOOLEAN NOT NULL DEFAULT false;\n\
     CREATE TABLE IF NOT EXISTS space_worker_cleanups (space_id UUID PRIMARY KEY, epoch BIGINT NOT NULL, keep_data BOOLEAN NOT NULL, created_at BIGINT NOT NULL);\n\
     ALTER TABLE neha_schema ADD COLUMN IF NOT EXISTS min_reader_version BIGINT;\n\
     UPDATE neha_schema SET min_reader_version = version WHERE min_reader_version IS NULL;\n\
     ALTER TABLE neha_schema ADD COLUMN IF NOT EXISTS event_guard_finalized BOOLEAN NOT NULL DEFAULT false;\n\
     CREATE INDEX IF NOT EXISTS cluster_nodes_app_version ON cluster_nodes(app_version);\n\
     CREATE INDEX IF NOT EXISTS cluster_nodes_compute_pool ON cluster_nodes(compute_pool);\n";

/// Adds the Space Cluster placement tables without rewriting an existing baseline.
pub async fn ensure_cluster_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    sqlx::raw_sql(CLUSTER_SCHEMA_SQL)
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    ensure_cluster_compute_pool_index(connection).await?;
    Ok(())
}

/// The exact `cluster_nodes_compute_pool` index shape schema 46 requires.
const CLUSTER_COMPUTE_POOL_INDEX_PRESENT: &str = "SELECT EXISTS(SELECT 1 \
     FROM pg_catalog.pg_index i \
     JOIN pg_catalog.pg_class idx ON idx.oid = i.indexrelid \
     JOIN pg_catalog.pg_class tbl ON tbl.oid = i.indrelid \
     JOIN pg_catalog.pg_namespace n ON n.oid = tbl.relnamespace \
     JOIN pg_catalog.pg_attribute a ON a.attrelid = tbl.oid AND a.attnum = i.indkey[0] \
     WHERE n.nspname = current_schema() \
       AND idx.relname = 'cluster_nodes_compute_pool' \
       AND tbl.relname = 'cluster_nodes' \
       AND i.indisvalid AND i.indpred IS NULL AND i.indexprs IS NULL \
       AND i.indnatts = 1 AND a.attname = 'compute_pool')";

/// Repairs the `cluster_nodes_compute_pool` index if an older or partial
/// baseline created it under the right name with the wrong key.
async fn ensure_cluster_compute_pool_index(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let correct: bool = sqlx::query_scalar(CLUSTER_COMPUTE_POOL_INDEX_PRESENT)
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    if correct {
        return Ok(());
    }
    sqlx::query("DROP INDEX IF EXISTS cluster_nodes_compute_pool")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS cluster_nodes_compute_pool ON cluster_nodes(compute_pool)",
    )
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Creates the additive schema 62 `runs_active_bot_chat` partial index without
/// changing the baseline.
pub(crate) async fn ensure_v62_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "runs").await? {
        return Ok(());
    }
    sqlx::query(V62_ACTIVE_BOT_CHAT_INDEX)
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Creates the additive schema 63 `digest_watermarks` preference table without
/// changing the baseline.
pub(crate) async fn ensure_v63_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "events").await? {
        return Ok(());
    }
    for statement in V63_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}
/// Checks whether the schema 63 `digest_watermarks` preference table and its
/// four columns are present and accessible to the active role.
pub async fn v63_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V63_TABLES).await? != V63_TABLES.len() {
        return Ok(false);
    }
    Ok(existing_column_count(
        connection,
        "digest_watermarks",
        &["space_id", "user_id", "seen_seq", "seen_at"],
    )
    .await?
        == 4)
}

/// Creates the additive schema 64 `p2p_peers` auxiliary table and its indexes
/// without changing the baseline.
pub(crate) async fn ensure_v64_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "events").await? {
        return Ok(());
    }
    for statement in V64_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 64 `p2p_peers` auxiliary table and all its columns
/// are present and accessible to the active role.
pub async fn v64_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V64_TABLES).await? != V64_TABLES.len() {
        return Ok(false);
    }
    Ok(existing_column_count(
        connection,
        "p2p_peers",
        &[
            "space_id",
            "peer_endpoint_id",
            "kind",
            "owner_user_id",
            "session_id",
            "computer_id",
            "device_name",
            "created_at",
            "revoked_at",
        ],
    )
    .await?
        == 9)
}

/// Creates the additive schema 65 `bot_template_links` projection table, its
/// unique token index, and the nullable `bots.starter_prompts_json` column
/// without changing the baseline.
pub(crate) async fn ensure_v65_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "events").await? {
        return Ok(());
    }
    for statement in V65_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 65 `bot_template_links` projection table, its
/// columns and valid unique token index, and the nullable
/// `bots.starter_prompts_json` column are present and accessible to the active
/// role.
pub async fn v65_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V65_TABLES).await? != V65_TABLES.len() {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "bot_template_links",
        &[
            "space_id",
            "bot_id",
            "token_hash",
            "published_at",
            "updated_at",
            "revoked_at",
            "seq",
        ],
    )
    .await?
        != 7
    {
        return Ok(false);
    }
    if !column_exists(connection, "bots", "starter_prompts_json").await? {
        return Ok(false);
    }
    unique_index_valid(connection, "bot_template_links", "bot_template_links_token").await
}

/// Creates the additive schema 66 web-search configuration and usage columns
/// without changing the physical baseline version.
pub(crate) async fn ensure_v66_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "events").await? {
        return Ok(());
    }
    for statement in V66_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether all four schema 66 columns are present and accessible to the
/// active role.
pub async fn v66_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    for (table, column) in [
        ("space_settings", "web_search_json"),
        ("user_preferences", "web_search_json"),
        ("runs", "usage_web_search_requests"),
        ("usage_records", "web_search_requests"),
    ] {
        if !column_exists(connection, table, column).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Checks whether the seven schema 67 lookup indexes exist and are valid in
/// the active schema.
pub async fn v67_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    let names = [
        "approvals_bot",
        "compactions_bot",
        "library_pins_item",
        "library_pins_scope",
        "background_processes_owner_key",
        "p2p_peers_owner",
        "usage_records_bot_created",
    ];
    let valid_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND i.indisvalid",
    )
    .bind(&names[..])
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(valid_count == names.len() as i64)
}

/// Creates the additive schema 68 `computers.update_policy` column without
/// changing the physical baseline version.
pub(crate) async fn ensure_v68_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "computers").await? {
        return Ok(());
    }
    for statement in V68_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 68 `computers.update_policy` column is present
/// and accessible to the active role.
pub async fn v68_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    Ok(existing_column_count(connection, "computers", &["update_policy"]).await? == 1)
}

/// Creates only the additive schema 69 `bot_usage_totals` and
/// `bot_usage_cost_totals` projection tables inside `--expand`, leaving
/// `runs_started_at` for Phase 3 `ensure_concurrent_space_indexes` so an online
/// expand never holds a blocking `SHARE` lock on `runs`.
pub(crate) async fn ensure_v69_tables_in_tx(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    if !table_exists(connection, "runs").await? {
        return Ok(());
    }
    for statement in V69_TABLE_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Creates the additive schema 69 `bot_usage_totals` and
/// `bot_usage_cost_totals` projection tables and the `runs_started_at` index
/// without changing the physical baseline version.
pub(crate) async fn ensure_v69_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "runs").await? {
        return Ok(());
    }
    for statement in V69_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether both schema 69 projection tables carry all their columns and
/// the `runs_started_at` index exists and is valid in the active schema.
pub async fn v69_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V69_TABLES).await? != V69_TABLES.len() {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "bot_usage_totals",
        &[
            "space_id",
            "bot_id",
            "since_started_at",
            "uncached_input_hi",
            "uncached_input_lo",
            "cache_read_hi",
            "cache_read_lo",
            "cache_write_hi",
            "cache_write_lo",
            "output_hi",
            "output_lo",
            "reasoning_hi",
            "reasoning_lo",
            "web_search_requests_hi",
            "web_search_requests_lo",
        ],
    )
    .await?
        != 15
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "bot_usage_cost_totals",
        &[
            "space_id",
            "acting_user_id",
            "bot_id",
            "total_cost_hi",
            "total_cost_lo",
            "cache_savings_hi",
            "cache_savings_lo",
        ],
    )
    .await?
        != 7
    {
        return Ok(false);
    }
    let valid_index: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = 'runs_started_at' \
           AND i.indisvalid",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(valid_index == 1)
}

/// Creates the additive schema 70 `bot_workspace_dir_reservations` projection
/// table without changing the physical baseline version.
pub(crate) async fn ensure_v70_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "events").await? {
        return Ok(());
    }
    for statement in V70_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 70 `bot_workspace_dir_reservations` projection
/// table carries every column and is accessible to the active role.
pub async fn v70_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V70_TABLES).await? != V70_TABLES.len() {
        return Ok(false);
    }
    Ok(existing_column_count(
        connection,
        "bot_workspace_dir_reservations",
        &["space_id", "computer_id", "folder_name", "owner_bot_id"],
    )
    .await?
        == 4)
}

/// Creates the additive schema 71 coding-conversation columns on
/// `background_processes` without changing the physical baseline version.
pub(crate) async fn ensure_v71_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "background_processes").await? {
        return Ok(());
    }
    for statement in V71_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 71 coding-conversation columns are present and
/// accessible to the active role.
pub async fn v71_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    Ok(existing_column_count(
        connection,
        "background_processes",
        &["agent_tool", "agent_session_id", "conversation_snapshot"],
    )
    .await?
        == 3)
}

/// Creates the additive schema 72 `messages.source_channel` column without
/// changing the physical baseline version.
pub(crate) async fn ensure_v72_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "messages").await? {
        return Ok(());
    }
    for statement in V72_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 72 `messages.source_channel` column is present
/// and accessible to the active role.
pub async fn v72_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    Ok(existing_column_count(connection, "messages", &["source_channel"]).await? == 1)
}

/// Creates the additive schema 73 `tasks.title` and `groups.archived` columns
/// without changing the physical baseline version.
pub(crate) async fn ensure_v73_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "tasks").await? || !table_exists(connection, "groups").await? {
        return Ok(());
    }
    for statement in V73_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 73 `tasks.title` and `groups.archived` columns
/// are present and accessible to the active role.
pub async fn v73_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    Ok(
        existing_column_count(connection, "tasks", &["title"]).await? == 1
            && existing_column_count(connection, "groups", &["archived"]).await? == 1,
    )
}

/// Creates the additive schema 74 `read_watermarks` preference table without
/// changing the physical baseline version.
pub(crate) async fn ensure_v74_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "events").await? {
        return Ok(());
    }
    for statement in V74_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 74 `read_watermarks` preference table and its
/// seven columns are present and accessible to the active role.
pub async fn v74_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &crate::schema::V74_TABLES).await?
        != crate::schema::V74_TABLES.len()
    {
        return Ok(false);
    }
    Ok(existing_column_count(
        connection,
        "read_watermarks",
        &[
            "space_id",
            "user_id",
            "conversation_id",
            "thread_id",
            "read_seq",
            "manual_unread",
            "updated_at",
        ],
    )
    .await?
        == 7)
}

/// Creates the additive schema 75 `background_processes.origin_run_id` column
/// without changing the physical baseline version.
pub(crate) async fn ensure_v75_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "background_processes").await? {
        return Ok(());
    }
    for statement in V75_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 75 `background_processes.origin_run_id` and
/// `background_processes.externally_tainted` columns are present and
/// accessible to the active role.
pub async fn v75_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    Ok(existing_column_count(
        connection,
        "background_processes",
        &["origin_run_id", "externally_tainted"],
    )
    .await?
        == 2)
}

/// Creates the additive schema 76 `memory_tombstones` projection table and its
/// scope lookup index without changing the physical baseline version.
pub(crate) async fn ensure_v76_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "events").await? {
        return Ok(());
    }
    for statement in V76_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 76 `memory_tombstones` projection table carries
/// every column and its valid scope lookup index is present and accessible to
/// the active role.
pub async fn v76_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &crate::schema::V76_TABLES).await?
        != crate::schema::V76_TABLES.len()
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "memory_tombstones",
        &[
            "space_id",
            "bot_id",
            "scope",
            "scope_id",
            "acting_user_id",
            "match_hash",
            "text",
            "removed_seq",
        ],
    )
    .await?
        != 8
    {
        return Ok(false);
    }
    let valid_index: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = 'memory_tombstones_scope_seq' \
           AND i.indisvalid",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(valid_index == 1)
}

/// Creates the additive schema 77 event-fact columns, `run_steers` projection
/// table, and bounded-run indexes without changing the physical baseline
/// version.
pub(crate) async fn ensure_v77_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "tasks").await? || !table_exists(connection, "runs").await? {
        return Ok(());
    }
    for statement in V77_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 77 event-fact columns, `run_steers` projection
/// table, and its indexes are present and accessible to the active role.
pub async fn v77_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V77_TABLES).await? != V77_TABLES.len() {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "run_steers",
        &["space_id", "run_id", "message_id", "seq"],
    )
    .await?
        != 4
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "tasks",
        &["external_taint", "origin_message_id"],
    )
    .await?
        != 2
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "runs",
        &["origin_automation_id", "queued_at", "locale"],
    )
    .await?
        != 3
    {
        return Ok(false);
    }
    let valid_indexes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname IN ('run_steers_seq', 'runs_queued_at') \
           AND i.indisvalid",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(valid_indexes == 2)
}

/// Adds the nullable schema 78 `commands.actor_id` column without changing
/// the physical baseline version.
///
/// Only the column is installed: an N-1 writer may still insert receipts
/// without it, so the backfill from the legacy `result["user"]` marker runs at
/// contract and offline migration, never here.
pub(crate) async fn ensure_v78_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "commands").await? {
        return Ok(());
    }
    for statement in V78_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 78 `commands.actor_id` column is present and
/// accessible to the active role.
pub async fn v78_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    Ok(table_exists(connection, "commands").await?
        && existing_column_count(connection, "commands", &["actor_id"]).await? == 1)
}
/// Adds the nullable schema 79
/// `computer_workspace_archives.multipart_upload_id` column without changing
/// the physical baseline version.
///
/// Only the column is installed: a schema 78 writer keeps its explicit column
/// lists, and a schema-79 writer starts a multipart upload only once
/// `min_reader_version` reaches 79.
pub(crate) async fn ensure_v79_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "computer_workspace_archives").await? {
        return Ok(());
    }
    for statement in V79_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 79 Workspace archive multipart upload column is
/// present and accessible to the active role.
pub async fn v79_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    Ok(
        table_exists(connection, "computer_workspace_archives").await?
            && existing_column_count(
                connection,
                "computer_workspace_archives",
                &["multipart_upload_id"],
            )
            .await?
                == 1,
    )
}

/// Adds the nullable schema 80 `space_settings.limits_json` column without
/// changing the physical baseline version.
pub(crate) async fn ensure_v80_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "space_settings").await? {
        return Ok(());
    }
    for statement in V80_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 80 `space_settings.limits_json` column is present
/// and accessible to the active role.
pub async fn v80_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    Ok(table_exists(connection, "space_settings").await?
        && existing_column_count(connection, "space_settings", &["limits_json"]).await? == 1)
}

/// Adds the nullable schema 81 `tasks.state_reason` and
/// `tasks.state_history_json` columns without changing the physical baseline
/// version.
pub(crate) async fn ensure_v81_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "tasks").await? {
        return Ok(());
    }
    for statement in V81_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 81 Task state columns are present and accessible
/// to the active role.
pub async fn v81_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    Ok(table_exists(connection, "tasks").await?
        && existing_column_count(connection, "tasks", &["state_reason", "state_history_json"])
            .await?
            == 2)
}

/// Adds the nullable schema 82 `computers.app_grants_json` and
/// `computers.require_foreground_consent` application policy columns without
/// changing the physical baseline version.
pub(crate) async fn ensure_v82_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "computers").await? {
        return Ok(());
    }
    for statement in V82_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 82 application policy columns are present and
/// accessible to the active role.
pub async fn v82_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    Ok(table_exists(connection, "computers").await?
        && existing_column_count(
            connection,
            "computers",
            &["app_grants_json", "require_foreground_consent"],
        )
        .await?
            == 2)
}
/// Creates the additive schema 83 `deferred_wakes` auxiliary table and its
/// indexes without changing the physical baseline version.
pub(crate) async fn ensure_v83_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "events").await? {
        return Ok(());
    }
    for statement in V83_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 83 `deferred_wakes` auxiliary table carries every
/// column and its valid indexes are present and accessible to the active role.
pub async fn v83_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &crate::schema::V83_TABLES).await?
        != crate::schema::V83_TABLES.len()
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "deferred_wakes",
        &[
            "space_id",
            "bot_id",
            "chat_id",
            "thread_key",
            "thread_id",
            "acting_user_id",
            "origin_run_id",
            "origin_message_id",
            "origin_automation_id",
            "origin_attended",
            "externally_tainted",
            "reason",
            "due_at",
            "consecutive_wakes",
            "status",
            "created_at",
            "updated_at",
        ],
    )
    .await?
        != 17
    {
        return Ok(false);
    }
    let valid_indexes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname IN ('deferred_wakes_due', 'deferred_wakes_chat') \
           AND i.indisvalid",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(valid_indexes == 2)
}

/// Adds the nullable schema 84 Thread/Task archive columns and Task
/// state-change timestamp without changing the physical baseline version.
pub(crate) async fn ensure_v84_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "threads").await? || !table_exists(connection, "tasks").await? {
        return Ok(());
    }
    for statement in V84_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 84 Thread/Task archive columns are present and
/// accessible to the active role.
pub async fn v84_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    Ok(table_exists(connection, "threads").await?
        && table_exists(connection, "tasks").await?
        && existing_column_count(connection, "threads", &["archived_at"]).await? == 1
        && existing_column_count(connection, "tasks", &["archived_at", "state_changed_at"]).await?
            == 2)
}

/// Adds the nullable schema 86 per-member MCP OAuth client override column
/// without changing the physical baseline version.
pub(crate) async fn ensure_v86_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "mcps").await? {
        return Ok(());
    }
    for statement in V86_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 86 per-member MCP OAuth client override column is
/// present and accessible to the active role.
pub async fn v86_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    Ok(table_exists(connection, "mcps").await?
        && existing_column_count(connection, "mcps", &["user_oauth_clients_json"]).await? == 1)
}

/// Adds the nullable schema 87 work progress columns on Threads and 1:1 Chats
/// without changing the physical baseline version.
pub(crate) async fn ensure_v87_schema(connection: &mut PgConnection) -> Result<(), SchemaError> {
    if !table_exists(connection, "threads").await? || !table_exists(connection, "chats").await? {
        return Ok(());
    }
    for statement in V87_SCHEMA {
        sqlx::query(*statement)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Checks whether the schema 87 work progress columns are present and
/// accessible to the active role.
pub async fn v87_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    Ok(table_exists(connection, "threads").await?
        && table_exists(connection, "chats").await?
        && existing_column_count(
            connection,
            "threads",
            &["plan_json", "plan_updated_at", "plan_updated_by"],
        )
        .await?
            == 3
        && existing_column_count(
            connection,
            "chats",
            &["work_plan_json", "work_plan_updated_at"],
        )
        .await?
            == 2)
}
