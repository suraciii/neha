//! Runtime roles, event-delete guards, RLS, and cross-Space scan functions.

use std::collections::{HashMap, HashSet};

use sqlx::PgConnection;
use sqlx::postgres::PgPool;

use crate::schema::{EVENT_RETENTION_SCHEMA_VERSION, SchemaError};

use super::catalog::{column_exists, current_schema_name, existing_tables, table_exists};
use super::ddl::{
    CREATE_CURRENT_SPACE_ID_FUNCTION_SQL, RETIRED_SPACE_TABLES, SPACE_TABLES,
    current_space_id_function_body,
};

/// Canonical PostgreSQL `to_regprocedure` signatures of the owner-owned
/// `SECURITY DEFINER` functions that guard all `events` deletions.
pub const EVENT_DELETE_GUARD_SIGNATURES: [&str; 3] = [
    "neha_purge_space_events(uuid)",
    "neha_purge_space_events_batch(uuid,integer)",
    "neha_prune_space_events(uuid,bigint,integer)",
];

/// The operational tables owner-owned cross-Space scan functions read.
pub const CROSS_SPACE_SCAN_TABLES: [&str; 4] = [
    "channel_connections",
    "space_leases",
    "space_next_wakeups",
    "space_worker_cleanups",
];

/// The owner-scoped policy that admits cross-Space SELECT scans only while a
/// `SECURITY DEFINER` function sets the transaction-local GUC.
pub const OWNER_CROSS_SPACE_SCAN_POLICY: &str = "neha_owner_cross_space_scan";

/// The canonical signatures of the additive cross-Space maintenance functions.
pub const DUE_WAKEUPS_FUNCTION: &str = "neha_due_wakeups(integer)";
pub const PENDING_WORKER_CLEANUPS_FUNCTION: &str = "neha_pending_worker_cleanups()";
pub const CHANNEL_POLL_CANDIDATES_FUNCTION: &str = "neha_channel_poll_candidates()";
/// Every additive cross-Space maintenance function, in installation order.
pub const CROSS_SPACE_SCAN_FUNCTIONS: [&str; 3] = [
    DUE_WAKEUPS_FUNCTION,
    PENDING_WORKER_CLEANUPS_FUNCTION,
    CHANNEL_POLL_CANDIDATES_FUNCTION,
];

pub const MIGRATE_READER_ROLE: &str = "neha_migrate_reader";
pub const MIGRATE_READER_TABLES: [&str; 4] = [
    "space_cursors",
    "space_leases",
    "space_master_keys",
    "space_next_wakeups",
];

/// Grants the optional read-only migration catalog role access to Space ids.
///
/// The role is a normal NOSUPERUSER/NOBYPASSRLS login. A permissive SELECT
/// policy lets it enumerate ids without weakening the runtime role's forced
/// row-level security. Standalone deployments that do not run `migrate-db` can
/// omit the role; initialization only emits an actionable warning.
pub async fn ensure_migrate_reader(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let role: Option<(bool, bool, bool, bool, bool)> = sqlx::query_as(
        "SELECT rolcanlogin, rolbypassrls, rolsuper, rolcreatedb, rolcreaterole \
         FROM pg_roles WHERE rolname = $1",
    )
    .bind(MIGRATE_READER_ROLE)
    .fetch_optional(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let Some((login, bypass, superuser, createdb, createrole)) = role else {
        tracing::warn!(
            target: "neha::postgres",
            event = "postgres.migrate_reader.missing",
            "neha_migrate_reader is absent; migrate-db needs NEHA_PG_CATALOG_DATABASE_URL and the DBA-created role"
        );
        return Ok(());
    };
    if !login || bypass || superuser || createdb || createrole {
        tracing::warn!(
            target: "neha::postgres",
            event = "postgres.migrate_reader.invalid",
            "neha_migrate_reader must be LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE; migration catalog policies were not installed"
        );
        return Ok(());
    }
    let schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let schema = quote_pg_identifier(&schema);
    let migrate_role = quote_pg_identifier(MIGRATE_READER_ROLE);
    let mut script = format!("GRANT USAGE ON SCHEMA {schema} TO {migrate_role};\n");
    let has_legacy_snapshots = table_exists(connection, "space_snapshots").await?;
    for table in MIGRATE_READER_TABLES
        .into_iter()
        .chain(has_legacy_snapshots.then_some("space_snapshots"))
    {
        let policy = format!("{table}_migrate_read");
        script.push_str(&format!(
            "GRANT SELECT ON {schema}.{table} TO {migrate_role};\n\
             DO $neha$ BEGIN \
               IF NOT EXISTS (SELECT 1 FROM pg_catalog.pg_policy p \
                 JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = current_schema() AND c.relname = '{table}' AND p.polname = '{policy}') THEN \
                 CREATE POLICY {policy} ON {table} FOR SELECT TO {migrate_role} USING (true); \
               END IF; \
             END $neha$;\n"
        ));
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

pub fn quote_pg_identifier(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

/// Validates an optional runtime role name as a simple SQL identifier.
pub fn validate_runtime_role(role: Option<&str>) -> Result<Option<String>, SchemaError> {
    let Some(role) = role else {
        return Ok(None);
    };
    if !valid_role(role) {
        return Err(SchemaError::Database(
            sqlx::Error::Configuration(
                "NEHA_PG_RUNTIME_ROLE must be a simple SQL identifier".into(),
            )
            .to_string(),
        ));
    }
    Ok(Some(role.to_owned()))
}

/// The runtime role named by `NEHA_PG_RUNTIME_ROLE`, when one is configured.
pub fn configured_runtime_role() -> Result<Option<String>, SchemaError> {
    let role = std::env::var("NEHA_PG_RUNTIME_ROLE").ok();
    validate_runtime_role(role.as_deref())
}

/// Keeps `neha_schema` (and `host_schema`, when present) read-only for the
/// runtime role and `PUBLIC`, so only the schema owner can mutate version or
/// rollout-gate metadata.
async fn revoke_schema_version_table_mutation(
    connection: &mut PgConnection,
    current_schema: String,
    role: Option<String>,
) -> Result<(), SchemaError> {
    let mut tables = vec!["neha_schema"];
    if table_exists(connection, "host_schema").await? {
        tables.push("host_schema");
    }
    let quoted_role = role.map(|role| quote_pg_identifier(&role));
    let mut script = String::new();
    for table in tables {
        match &quoted_role {
            Some(quoted_role) => {
                script.push_str(&format!(
                    "REVOKE ALL ON TABLE {current_schema}.{table} FROM PUBLIC, {quoted_role};\n\
                     GRANT SELECT ON TABLE {current_schema}.{table} TO {quoted_role};\n"
                ));
            }
            None => {
                script.push_str(&format!(
                    "REVOKE ALL ON TABLE {current_schema}.{table} FROM PUBLIC;\n"
                ));
            }
        }
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

pub async fn grant_runtime_role(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let role = configured_runtime_role()?;
    grant_runtime_role_for(connection, role.as_deref()).await
}

/// Grants schema, table, sequence, and helper function privileges to an explicit runtime role.
pub async fn grant_runtime_role_for(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
) -> Result<(), SchemaError> {
    grant_gateway_role(connection).await?;
    let Some(role) = validate_runtime_role(runtime_role)? else {
        return Ok(());
    };
    let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let current_schema = quote_pg_identifier(&current_schema);
    let quoted_role = quote_pg_identifier(&role);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT USAGE ON SCHEMA {current_schema} TO {quoted_role};\n\
         GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA {current_schema} TO {quoted_role};\n\
         GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA {current_schema} TO {quoted_role};\n\
         GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA {current_schema} TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_purge_space_events(UUID) TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_purge_space_events_batch(UUID, INT) TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_prune_space_events(UUID, BIGINT, INT) TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_due_wakeups(INT) TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_pending_worker_cleanups() TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_channel_poll_candidates() TO {quoted_role};\n"
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    revoke_schema_version_table_mutation(connection, current_schema.clone(), Some(role.clone()))
        .await?;
    Ok(())
}

/// Whether the event ACL finalization ran for this record.
///
/// Schema version 39 predates the guard, so an old 39 binary and this build
/// share it: the physical version cannot mean finalized. This durable marker is
/// set only by the fresh-baseline finalize and by contract.
async fn ensure_event_guard_marker_column(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    if !column_exists(connection, "neha_schema", "event_guard_finalized").await? {
        sqlx::query(
            "ALTER TABLE neha_schema \
             ADD COLUMN IF NOT EXISTS event_guard_finalized BOOLEAN NOT NULL DEFAULT false",
        )
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

pub async fn event_guard_finalized(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    ensure_event_guard_marker_column(connection).await?;
    let finalized: Option<bool> =
        sqlx::query_scalar("SELECT event_guard_finalized FROM neha_schema")
            .fetch_optional(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    Ok(finalized.unwrap_or(false))
}

async fn mark_event_guard_finalized(connection: &mut PgConnection) -> Result<(), SchemaError> {
    ensure_event_guard_marker_column(connection).await?;
    sqlx::query("UPDATE neha_schema SET event_guard_finalized = true")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Revokes the runtime role's direct event mutation privileges and records the
/// finalization.
///
/// `events` becomes append-only only after every N-1 Pod has exited. Expand
/// keeps the previous binary's `UPDATE`/`DELETE` grant so that binary can still
/// purge an expired Space by direct `DELETE`; contract tightens the grant after
/// the rollout gate passes.
///
/// `require_runtime_role` is set by explicit contract: a missing role cannot
/// remove the runtime grants and must refuse rather than report a finalized
/// rollout. A fresh baseline has no prior runtime grant, so it may finalize
/// without one.
pub async fn finalize_event_delete_guard(
    connection: &mut PgConnection,
    require_runtime_role: bool,
) -> Result<(), SchemaError> {
    let role = configured_runtime_role()?;
    finalize_event_delete_guard_for(connection, require_runtime_role, role.as_deref()).await
}

/// Variant of [`finalize_event_delete_guard`] using an explicit runtime role.
pub async fn finalize_event_delete_guard_for(
    connection: &mut PgConnection,
    require_runtime_role: bool,
    runtime_role: Option<&str>,
) -> Result<(), SchemaError> {
    // Tighten `neha_purge_space_events*` to draining-only (removing the legacy
    // `neha.migration_resume` GUC bypass) before locking down direct event ACLs.
    ensure_event_delete_guard(connection).await?;
    let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let current_schema = quote_pg_identifier(&current_schema);
    // PUBLIC never keeps direct event mutation, even when this owner
    // connection names no runtime role.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "REVOKE UPDATE, DELETE ON {current_schema}.events FROM PUBLIC;"
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let role = validate_runtime_role(runtime_role)?;
    if require_runtime_role && role.is_none() {
        return Err(SchemaError::Database(sqlx::Error::Configuration(
            "finalizing the event-delete guard requires NEHA_PG_RUNTIME_ROLE; the runtime role's direct UPDATE/DELETE on events cannot be revoked without it"
                .into(),
        ).to_string()));
    }
    if let Some(role) = &role {
        revoke_runtime_event_mutation(connection, &current_schema, role).await?;
    }
    revoke_schema_version_table_mutation(connection, current_schema, role).await?;
    mark_event_guard_finalized(connection).await?;
    Ok(())
}

/// Re-applies the finalized ACL after a code path restores broad runtime
/// grants. Nothing changes until the durable marker says finalization ran, so a
/// shared schema 39 remains compatible with an N-1 binary.
pub async fn preserve_finalized_event_delete_guard(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let role = configured_runtime_role()?;
    preserve_finalized_event_delete_guard_for(connection, role.as_deref()).await
}

/// Variant of [`preserve_finalized_event_delete_guard`] using an explicit runtime role.
pub async fn preserve_finalized_event_delete_guard_for(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
) -> Result<(), SchemaError> {
    if !event_guard_finalized(connection).await? {
        return Ok(());
    }
    let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let current_schema = quote_pg_identifier(&current_schema);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "REVOKE UPDATE, DELETE ON {current_schema}.events FROM PUBLIC;"
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if let Some(role) = validate_runtime_role(runtime_role)? {
        revoke_runtime_event_mutation(connection, &current_schema, &role).await?;
    }
    Ok(())
}

async fn revoke_runtime_event_mutation(
    connection: &mut PgConnection,
    current_schema: &str,
    role: &str,
) -> Result<(), SchemaError> {
    let quoted_role = quote_pg_identifier(role);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "REVOKE UPDATE, DELETE ON {current_schema}.events FROM {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_purge_space_events(UUID) TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_purge_space_events_batch(UUID, INT) TO {quoted_role};\n\
         GRANT EXECUTE ON FUNCTION {current_schema}.neha_prune_space_events(UUID, BIGINT, INT) TO {quoted_role};\n"
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Creates the strict owner-owned event-delete guard functions (`draining`
/// Spaces only — no `neha.migration_resume` GUC bypass).
///
/// Once contract finalizes the guard ACL, the runtime role may append events
/// but never update or delete them directly:
/// - `neha_purge_space_events(UUID)` clears a draining Space in one call.
/// - `neha_purge_space_events_batch(UUID, INT)` clears at most `batch_limit`
///   event rows per transaction for a draining Space.
/// - `neha_prune_space_events(UUID, BIGINT, INT)` deletes at most `batch_limit`
///   bounded-retention event rows with `seq <= max_seq` once
///   `neha_schema.min_reader_version >= EVENT_RETENTION_SCHEMA_VERSION` and
///   both `meta.floor_seq` and `meta.projection_seq` are `>= max_seq`.
///
/// Offline `migrate-db --resume` deletes `events` through the owner connection
/// directly and no longer needs any runtime GUC bypass. Every function
/// re-checks the transaction's `neha.space_id` scope against `target_space`
/// and locks `search_path` to `{schema}, pg_catalog, pg_temp`.
/// Canonical `(signature, body)` definitions for the three strict event-delete
/// guard functions. Both [`ensure_event_delete_guard`] and
/// [`space_security_and_grants_converged`] consume this single source of truth
/// so any body change automatically invalidates the read-only fast path.
fn event_delete_guard_bodies() -> [(&'static str, String); 3] {
    let purge = "DECLARE \
           scoped UUID := NULLIF(current_setting('neha.space_id', true), '')::UUID; \
           draining BOOLEAN := false; \
           deleted BIGINT := 0; \
         BEGIN \
           IF scoped IS NULL OR scoped IS DISTINCT FROM target_space THEN \
             RAISE EXCEPTION \
               'neha_purge_space_events: the transaction Space scope does not match the target'; \
           END IF; \
           SELECT COALESCE(bool_or(lease.draining), false) INTO draining \
             FROM space_leases lease WHERE lease.space_id = target_space; \
           IF NOT draining THEN \
             RAISE EXCEPTION \
               'neha_purge_space_events: the Space is not draining'; \
           END IF; \
           DELETE FROM events WHERE space_id = target_space; \
           GET DIAGNOSTICS deleted = ROW_COUNT; \
           RETURN deleted; \
         END"
    .to_owned();
    let purge_batch = "DECLARE \
           scoped UUID := NULLIF(current_setting('neha.space_id', true), '')::UUID; \
           draining BOOLEAN := false; \
           deleted BIGINT := 0; \
         BEGIN \
           IF scoped IS NULL OR scoped IS DISTINCT FROM target_space THEN \
             RAISE EXCEPTION \
               'neha_purge_space_events_batch: the transaction Space scope does not match the target'; \
           END IF; \
           IF batch_limit IS NULL OR batch_limit <= 0 THEN \
             RAISE EXCEPTION \
               'neha_purge_space_events_batch: batch_limit must be positive'; \
           END IF; \
           SELECT COALESCE(bool_or(lease.draining), false) INTO draining \
             FROM space_leases lease WHERE lease.space_id = target_space; \
           IF NOT draining THEN \
             RAISE EXCEPTION \
               'neha_purge_space_events_batch: the Space is not draining'; \
           END IF; \
           WITH doomed AS ( \
             SELECT seq FROM events \
             WHERE space_id = target_space \
             ORDER BY seq ASC \
             LIMIT batch_limit \
           ) \
           DELETE FROM events \
           WHERE space_id = target_space AND seq IN (SELECT seq FROM doomed); \
           GET DIAGNOSTICS deleted = ROW_COUNT; \
           RETURN deleted; \
         END"
        .to_owned();
    let prune = format!(
        "DECLARE \
           scoped UUID := NULLIF(current_setting('neha.space_id', true), '')::UUID; \
           min_reader BIGINT := NULL; \
           current_last BIGINT := NULL; \
           current_floor BIGINT := NULL; \
           current_projection BIGINT := NULL; \
           deleted BIGINT := 0; \
         BEGIN \
           IF scoped IS NULL OR scoped IS DISTINCT FROM target_space THEN \
             RAISE EXCEPTION \
               'neha_prune_space_events: the transaction Space scope does not match the target'; \
           END IF; \
           IF max_seq IS NULL OR max_seq <= 0 THEN \
             RAISE EXCEPTION \
               'neha_prune_space_events: max_seq must be positive'; \
           END IF; \
           IF batch_limit IS NULL OR batch_limit <= 0 THEN \
             RAISE EXCEPTION \
               'neha_prune_space_events: batch_limit must be positive'; \
           END IF; \
           SELECT s.min_reader_version INTO min_reader FROM neha_schema s LIMIT 1; \
           IF min_reader IS NULL OR min_reader < {EVENT_RETENTION_SCHEMA_VERSION} THEN \
             RAISE EXCEPTION \
               'neha_prune_space_events: neha_schema.min_reader_version (%) is below required version %', \
               min_reader, {EVENT_RETENTION_SCHEMA_VERSION}; \
           END IF; \
           SELECT c.last_seq INTO current_last \
             FROM space_cursors c WHERE c.space_id = target_space; \
           IF current_last IS NULL OR current_last < max_seq THEN \
             RAISE EXCEPTION \
               'neha_prune_space_events: space_cursors.last_seq (%) must be >= max_seq (%) before pruning', \
               current_last, max_seq; \
           END IF; \
           SELECT NULLIF(m.value, '')::BIGINT INTO current_floor \
             FROM meta m WHERE m.space_id = target_space AND m.key = 'floor_seq'; \
           IF current_floor IS NULL OR current_floor < max_seq THEN \
             RAISE EXCEPTION \
               'neha_prune_space_events: meta.floor_seq (%) must be >= max_seq (%) before pruning', \
               current_floor, max_seq; \
           END IF; \
           SELECT NULLIF(m.value, '')::BIGINT INTO current_projection \
             FROM meta m WHERE m.space_id = target_space AND m.key = 'projection_seq'; \
           IF current_projection IS NULL OR current_projection < max_seq THEN \
             RAISE EXCEPTION \
               'neha_prune_space_events: meta.projection_seq (%) must be >= max_seq (%) before pruning', \
               current_projection, max_seq; \
           END IF; \
           WITH doomed AS ( \
             SELECT seq FROM events \
             WHERE space_id = target_space AND seq <= max_seq \
             ORDER BY seq ASC \
             LIMIT batch_limit \
           ) \
           DELETE FROM events \
           WHERE space_id = target_space AND seq IN (SELECT seq FROM doomed); \
           GET DIAGNOSTICS deleted = ROW_COUNT; \
           RETURN deleted; \
         END"
    );
    [
        (EVENT_DELETE_GUARD_SIGNATURES[0], purge),
        (EVENT_DELETE_GUARD_SIGNATURES[1], purge_batch),
        (EVENT_DELETE_GUARD_SIGNATURES[2], prune),
    ]
}

pub async fn ensure_event_delete_guard(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let schema = quote_pg_identifier(&schema);
    let [(_, purge_body), (_, purge_batch_body), (_, prune_body)] = event_delete_guard_bodies();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE OR REPLACE FUNCTION {schema}.neha_purge_space_events(target_space UUID) \
         RETURNS BIGINT LANGUAGE plpgsql SECURITY DEFINER \
         SET search_path = {schema}, pg_catalog, pg_temp \
         AS $neha$ {purge_body} $neha$; \
         REVOKE ALL ON FUNCTION {schema}.neha_purge_space_events(UUID) FROM PUBLIC; \
         CREATE OR REPLACE FUNCTION {schema}.neha_purge_space_events_batch(target_space UUID, batch_limit INT) \
         RETURNS BIGINT LANGUAGE plpgsql SECURITY DEFINER \
         SET search_path = {schema}, pg_catalog, pg_temp \
         AS $neha$ {purge_batch_body} $neha$; \
         REVOKE ALL ON FUNCTION {schema}.neha_purge_space_events_batch(UUID, INT) FROM PUBLIC; \
         CREATE OR REPLACE FUNCTION {schema}.neha_prune_space_events(target_space UUID, max_seq BIGINT, batch_limit INT) \
         RETURNS BIGINT LANGUAGE plpgsql SECURITY DEFINER \
         SET search_path = {schema}, pg_catalog, pg_temp \
         AS $neha$ {prune_body} $neha$; \
         REVOKE ALL ON FUNCTION {schema}.neha_prune_space_events(UUID, BIGINT, INT) FROM PUBLIC;"
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(())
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
            .map_err(crate::schema::schema_database)?;
    Ok(exists.then_some(role))
}

/// Grants the separate Gateway role only the Space metadata needed for routing.
async fn grant_gateway_role(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let Some(role) = configured_gateway_role_if_exists(connection).await? else {
        return Ok(());
    };
    grant_gateway_role_for(connection, &role).await
}

pub(crate) async fn grant_gateway_role_for(
    connection: &mut PgConnection,
    role: &str,
) -> Result<(), SchemaError> {
    let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let current_schema = quote_pg_identifier(&current_schema);
    let quoted_role = quote_pg_identifier(role);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT USAGE ON SCHEMA {current_schema} TO {quoted_role};\n\
         GRANT SELECT ON cluster_nodes, space_leases TO {quoted_role};\n\
         DROP POLICY IF EXISTS neha_gateway_routing ON space_leases;\n\
         CREATE POLICY neha_gateway_routing ON space_leases FOR SELECT TO {quoted_role} USING (true);\n"
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(())
}

pub(crate) async fn gateway_role_converged(
    connection: &mut PgConnection,
    role: &str,
) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
        "SELECT pg_catalog.has_schema_privilege($1, current_schema(), 'USAGE') \
           AND (SELECT COUNT(*) \
                FROM pg_catalog.pg_class c \
                JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                WHERE n.nspname = current_schema() \
                  AND c.relname IN ('cluster_nodes', 'space_leases') \
                  AND c.relkind IN ('r', 'p') \
                  AND pg_catalog.has_table_privilege($1, c.oid, 'SELECT')) = 2 \
           AND EXISTS ( \
                SELECT 1 FROM pg_catalog.pg_policy p \
                JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
                JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                JOIN pg_catalog.pg_roles r ON r.rolname = $1 \
                WHERE n.nspname = current_schema() \
                  AND c.relname = 'space_leases' \
                  AND p.polname = 'neha_gateway_routing' \
                  AND p.polcmd = 'r' \
                  AND p.polpermissive \
                  AND p.polroles = ARRAY[r.oid] \
                  AND pg_catalog.pg_get_expr(p.polqual, p.polrelid) = 'true' \
                  AND p.polwithcheck IS NULL \
           )",
    )
    .bind(role)
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)
}

const RESERVED_PG_PSEUDO_ROLES: [&str; 6] = [
    "public",
    "none",
    "current_user",
    "session_user",
    "current_role",
    "user",
];

pub(crate) fn valid_role(role: &str) -> bool {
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

fn strip_enclosing_parens(mut expr: &str) -> &str {
    loop {
        expr = expr.trim();
        let Some(inner) = expr
            .strip_prefix('(')
            .and_then(|rest| rest.strip_suffix(')'))
        else {
            return expr;
        };
        let mut depth = 0usize;
        let mut balanced_outer = true;
        for ch in inner.chars() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    if depth == 0 {
                        balanced_outer = false;
                        break;
                    }
                    depth -= 1;
                }
                _ => {}
            }
        }
        if balanced_outer && depth == 0 {
            expr = inner;
        } else {
            return expr;
        }
    }
}

pub(crate) fn matches_space_isolation_expr(expr: &str, schema: &str) -> bool {
    let expr = strip_enclosing_parens(expr);
    let Some((lhs, rhs)) = expr.split_once('=') else {
        return false;
    };
    let lhs = strip_enclosing_parens(lhs);
    let rhs = strip_enclosing_parens(rhs);
    if lhs != "space_id" {
        return false;
    }
    rhs == "neha_current_space_id()"
        || rhs == format!("{schema}.neha_current_space_id()")
        || rhs == format!("{}.neha_current_space_id()", quote_pg_identifier(schema))
}

pub async fn enable_space_security(connection: &mut PgConnection) -> Result<(), SchemaError> {
    sqlx::query(CREATE_CURRENT_SPACE_ID_FUNCTION_SQL)
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let schema = current_schema_name(connection).await?;
    let quoted_schema = quote_pg_identifier(&schema);
    let existing_retired = existing_tables(connection, &RETIRED_SPACE_TABLES).await?;

    // Process canonical `SPACE_TABLES` FIRST and existing `RETIRED_SPACE_TABLES`
    // SECOND so lock acquisition follows canonical table order, skipping tables
    // that already have forced RLS and the exact `neha_space_isolation` policy.
    let mut target_tables: Vec<&str> =
        Vec::with_capacity(SPACE_TABLES.len() + existing_retired.len());
    target_tables.extend_from_slice(SPACE_TABLES);
    for table in RETIRED_SPACE_TABLES {
        if existing_retired.iter().any(|name| name == table) {
            target_tables.push(table);
        }
    }

    let rls_rows: Vec<(String, bool, bool)> = sqlx::query_as(
        "SELECT c.relname::text, c.relrowsecurity, c.relforcerowsecurity \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p')",
    )
    .bind(target_tables.as_slice())
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let rls_state: HashMap<String, (bool, bool)> = rls_rows
        .into_iter()
        .map(|(name, enabled, forced)| (name, (enabled, forced)))
        .collect();

    let policy_rows: Vec<(String, String, bool, bool, String, String)> = sqlx::query_as(
        "SELECT c.relname::text, \
                p.polcmd::text, \
                p.polpermissive, \
                (p.polroles = ARRAY[0::oid]), \
                COALESCE(pg_catalog.pg_get_expr(p.polqual, p.polrelid), ''), \
                COALESCE(pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid), '') \
         FROM pg_catalog.pg_policy p \
         JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p') \
           AND p.polname = 'neha_space_isolation'",
    )
    .bind(target_tables.as_slice())
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let policy_matches: HashSet<String> = policy_rows
        .into_iter()
        .filter(
            |(_, polcmd, permissive, is_public, polqual, polwithcheck)| {
                polcmd == "*"
                    && *permissive
                    && *is_public
                    && matches_space_isolation_expr(polqual, &schema)
                    && matches_space_isolation_expr(polwithcheck, &schema)
            },
        )
        .map(|(name, ..)| name)
        .collect();

    let assign_triggers: HashSet<String> = sqlx::query_scalar(
        "SELECT c.relname::text \
         FROM pg_catalog.pg_trigger t \
         JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p') \
           AND NOT t.tgisinternal \
           AND t.tgname = 'neha_assign_space_id'",
    )
    .bind(target_tables.as_slice())
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?
    .into_iter()
    .collect();

    let mut script = String::new();
    for table in &target_tables {
        let (enabled, forced) = rls_state.get(*table).copied().unwrap_or((false, false));
        if !enabled {
            script.push_str(&format!(
                "ALTER TABLE {quoted_schema}.{table} ENABLE ROW LEVEL SECURITY;\n"
            ));
        }
        if !forced {
            script.push_str(&format!(
                "ALTER TABLE {quoted_schema}.{table} FORCE ROW LEVEL SECURITY;\n"
            ));
        }
        if !policy_matches.contains(*table) {
            script.push_str(&format!(
                "DROP POLICY IF EXISTS neha_space_isolation ON {quoted_schema}.{table};\n\
                 CREATE POLICY neha_space_isolation ON {quoted_schema}.{table} \
                 USING (space_id = neha_current_space_id()) \
                 WITH CHECK (space_id = neha_current_space_id());\n"
            ));
        }
        if assign_triggers.contains(*table) {
            script.push_str(&format!(
                "DROP TRIGGER IF EXISTS neha_assign_space_id ON {quoted_schema}.{table};\n"
            ));
        }
    }

    // Drop the retired assignment function ONLY AFTER triggers have been dropped
    // from both `SPACE_TABLES` and existing `RETIRED_SPACE_TABLES`.
    let assign_fn_exists: bool = sqlx::query_scalar(
        "SELECT pg_catalog.to_regprocedure( \
             pg_catalog.quote_ident(current_schema()) || '.neha_assign_space_id()') IS NOT NULL",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if assign_fn_exists {
        script.push_str(&format!(
            "DROP FUNCTION IF EXISTS {quoted_schema}.neha_assign_space_id();\n"
        ));
    }

    if !script.is_empty() {
        sqlx::raw_sql(sqlx::AssertSqlSafe(script))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

const OWNER_CROSS_SPACE_SCAN_EXPR: &str = "current_setting('neha.cross_space_scan', true) = '1'";

/// Whether a rendered policy predicate is the owner cross-Space scan gate.
pub(crate) fn matches_owner_cross_space_scan_expr(expr: &str) -> bool {
    let compact: String = strip_enclosing_parens(expr)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    compact.replace("::text", "") == "current_setting('neha.cross_space_scan',true)='1'"
}

/// Installs the owner-only cross-Space SELECT policies and the additive
/// `SECURITY DEFINER` maintenance functions.
///
/// Every Space rollout path (fresh, upgrade, expand, and convergence) calls
/// this so N/N-1 databases converge to the same catalog. Existing matching
/// policies are left untouched, avoiding `ACCESS EXCLUSIVE` locks on the four
/// hot operational tables during startup; the function definitions are
/// replaced idempotently and kept executable only by their owner until
/// [`grant_runtime_role`] grants the runtime role explicitly.
pub async fn ensure_cross_space_scan(connection: &mut PgConnection) -> Result<(), SchemaError> {
    ensure_owner_cross_space_policies(connection).await?;
    ensure_cross_space_functions(connection).await?;
    Ok(())
}

async fn ensure_owner_cross_space_policies(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let schema = current_schema_name(connection).await?;
    let quoted_schema = quote_pg_identifier(&schema);
    let tables: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.relname::text, pg_catalog.pg_get_userbyid(c.relowner)::text \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p')",
    )
    .bind(CROSS_SPACE_SCAN_TABLES.as_slice())
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if tables.is_empty() {
        return Ok(());
    }

    let policy_rows: Vec<(String, String, bool, bool, String, String)> = sqlx::query_as(
        "SELECT c.relname::text, p.polcmd::text, p.polpermissive, \
                (p.polroles = ARRAY[c.relowner]), \
                COALESCE(pg_catalog.pg_get_expr(p.polqual, p.polrelid), ''), \
                COALESCE(pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid), '') \
         FROM pg_catalog.pg_policy p \
         JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p') \
           AND p.polname = $2",
    )
    .bind(CROSS_SPACE_SCAN_TABLES.as_slice())
    .bind(OWNER_CROSS_SPACE_SCAN_POLICY)
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let matching: HashSet<String> = policy_rows
        .into_iter()
        .filter(
            |(_, polcmd, permissive, owner_only, polqual, polwithcheck)| {
                polcmd == "r"
                    && *permissive
                    && *owner_only
                    && polwithcheck.is_empty()
                    && matches_owner_cross_space_scan_expr(polqual)
            },
        )
        .map(|(table, ..)| table)
        .collect();

    let mut script = String::new();
    for (table, owner) in tables {
        if matching.contains(&table) {
            continue;
        }
        let quoted_table = quote_pg_identifier(&table);
        let quoted_owner = quote_pg_identifier(&owner);
        script.push_str(&format!(
            "DROP POLICY IF EXISTS {OWNER_CROSS_SPACE_SCAN_POLICY} ON {quoted_schema}.{quoted_table};\n\
             CREATE POLICY {OWNER_CROSS_SPACE_SCAN_POLICY} ON {quoted_schema}.{quoted_table} \
             FOR SELECT TO {quoted_owner} \
             USING ({OWNER_CROSS_SPACE_SCAN_EXPR});\n"
        ));
    }
    if !script.is_empty() {
        sqlx::raw_sql(sqlx::AssertSqlSafe(script))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Canonical `(signature, body)` definitions for the three additive cross-Space
/// maintenance functions. Both [`ensure_cross_space_functions`] and
/// [`space_security_and_grants_converged`] consume this single source of truth
/// so any body change automatically invalidates the read-only fast path.
fn cross_space_function_bodies(can_set_custom_guc: bool) -> [(&'static str, &'static str); 3] {
    if can_set_custom_guc {
        [
            (
                DUE_WAKEUPS_FUNCTION,
                "SELECT w.space_id \
                 FROM space_next_wakeups w \
                 WHERE w.next_due_at <= (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT \
                   AND NOT EXISTS ( \
                     SELECT 1 FROM space_leases l \
                     JOIN cluster_nodes n ON n.pod_id = l.owner_pod_id \
                     WHERE l.space_id = w.space_id \
                       AND n.last_heartbeat >= now() - make_interval(secs => lease_ttl_secs) \
                   )",
            ),
            (
                PENDING_WORKER_CLEANUPS_FUNCTION,
                "SELECT wc.space_id, wc.epoch, wc.keep_data, sl.fencing_token \
                 FROM space_worker_cleanups wc \
                 JOIN space_leases sl ON sl.space_id = wc.space_id",
            ),
            (
                CHANNEL_POLL_CANDIDATES_FUNCTION,
                "SELECT c.space_id, c.id, c.status, c.paused_until, \
                        c.poller_pod_id, c.poller_lease_until, c.token_generation \
                 FROM channel_connections c",
            ),
        ]
    } else {
        [
            (
                DUE_WAKEUPS_FUNCTION,
                "DECLARE \
                   previous TEXT := current_setting('neha.cross_space_scan', true); \
                 BEGIN \
                   PERFORM set_config('neha.cross_space_scan', '1', true); \
                   RETURN QUERY \
                     SELECT w.space_id \
                     FROM space_next_wakeups w \
                     WHERE w.next_due_at <= (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT \
                       AND NOT EXISTS ( \
                         SELECT 1 FROM space_leases l \
                         JOIN cluster_nodes n ON n.pod_id = l.owner_pod_id \
                         WHERE l.space_id = w.space_id \
                           AND n.last_heartbeat >= now() - make_interval(secs => lease_ttl_secs) \
                       ); \
                   PERFORM set_config( \
                     'neha.cross_space_scan', COALESCE(previous, ''), true); \
                 END",
            ),
            (
                PENDING_WORKER_CLEANUPS_FUNCTION,
                "DECLARE \
                   previous TEXT := current_setting('neha.cross_space_scan', true); \
                 BEGIN \
                   PERFORM set_config('neha.cross_space_scan', '1', true); \
                   RETURN QUERY \
                     SELECT wc.space_id, wc.epoch, wc.keep_data, sl.fencing_token \
                     FROM space_worker_cleanups wc \
                     JOIN space_leases sl ON sl.space_id = wc.space_id; \
                   PERFORM set_config( \
                     'neha.cross_space_scan', COALESCE(previous, ''), true); \
                 END",
            ),
            (
                CHANNEL_POLL_CANDIDATES_FUNCTION,
                "DECLARE \
                   previous TEXT := current_setting('neha.cross_space_scan', true); \
                 BEGIN \
                   PERFORM set_config('neha.cross_space_scan', '1', true); \
                   RETURN QUERY \
                     SELECT c.space_id, c.id, c.status, c.paused_until, \
                            c.poller_pod_id, c.poller_lease_until, c.token_generation \
                     FROM channel_connections c; \
                   PERFORM set_config( \
                     'neha.cross_space_scan', COALESCE(previous, ''), true); \
                 END",
            ),
        ]
    }
}

async fn ensure_cross_space_functions(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let schema = current_schema_name(connection).await?;
    let quoted_schema = quote_pg_identifier(&schema);
    // A function-level SET clause for a custom GUC is a catalog privilege in
    // PostgreSQL: a NOSUPERUSER owner that has not been granted SET on
    // `neha.cross_space_scan` cannot create it (42501). Use the literal SET
    // clause whenever allowed (superuser or explicitly granted role) and fall
    // back to an equivalent transaction-local `set_config` inside a plpgsql
    // SECURITY DEFINER body so a NOSUPERUSER NOBYPASSRLS owner can still
    // install the functions without any superuser-only precondition.
    let can_set_custom_guc: bool = sqlx::query_scalar(
        "SELECT pg_catalog.has_parameter_privilege( \
             current_user, 'neha.cross_space_scan', 'SET')",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let [(_, wakeups_body), (_, cleanups_body), (_, channels_body)] =
        cross_space_function_bodies(can_set_custom_guc);
    let (language, guc_clause) = if can_set_custom_guc {
        ("sql", "SET neha.cross_space_scan = '1' ")
    } else {
        ("plpgsql", "")
    };
    let script = format!(
        "CREATE OR REPLACE FUNCTION {quoted_schema}.neha_due_wakeups(lease_ttl_secs INT) \
         RETURNS TABLE(space_id UUID) \
         LANGUAGE {language} STABLE SECURITY DEFINER \
         SET search_path = {quoted_schema}, pg_catalog, pg_temp \
         {guc_clause}\
         AS $neha$ {wakeups_body} $neha$; \
         REVOKE ALL ON FUNCTION {quoted_schema}.neha_due_wakeups(INT) FROM PUBLIC; \
         CREATE OR REPLACE FUNCTION {quoted_schema}.neha_pending_worker_cleanups() \
         RETURNS TABLE(space_id UUID, epoch BIGINT, keep_data BOOLEAN, current_epoch BIGINT) \
         LANGUAGE {language} STABLE SECURITY DEFINER \
         SET search_path = {quoted_schema}, pg_catalog, pg_temp \
         {guc_clause}\
         AS $neha$ {cleanups_body} $neha$; \
         REVOKE ALL ON FUNCTION {quoted_schema}.neha_pending_worker_cleanups() FROM PUBLIC; \
         CREATE OR REPLACE FUNCTION {quoted_schema}.neha_channel_poll_candidates() \
         RETURNS TABLE(space_id UUID, connection_id TEXT, status TEXT, paused_until BIGINT, \
                       poller_pod_id TEXT, poller_lease_until BIGINT, token_generation BIGINT) \
         LANGUAGE {language} STABLE SECURITY DEFINER \
         SET search_path = {quoted_schema}, pg_catalog, pg_temp \
         {guc_clause}\
         AS $neha$ {channels_body} $neha$; \
         REVOKE ALL ON FUNCTION {quoted_schema}.neha_channel_poll_candidates() FROM PUBLIC;"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Whether the current runtime role can execute one additive cross-Space
/// function resolved in `current_schema()`.
///
/// Callers probe this before opening a transaction that must fall back to the
/// N-1 per-Space path: a missing function or denied `EXECUTE` inside an open
/// transaction would abort it (`25P02`).
pub async fn cross_space_function_available(
    pool: &PgPool,
    signature: &str,
) -> Result<bool, SchemaError> {
    let available: bool = sqlx::query_scalar(
        "SELECT EXISTS( \
           SELECT 1 FROM pg_catalog.pg_proc p \
           WHERE p.oid = pg_catalog.to_regprocedure( \
                 pg_catalog.quote_ident(current_schema()) || '.' || $1) \
             AND p.prosecdef \
             AND pg_catalog.has_function_privilege(current_user, p.oid, 'EXECUTE') \
         )",
    )
    .bind(signature)
    .fetch_one(pool)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(available)
}

/// Whether a database error means an additive cross-Space function is missing
/// or not executable, so the caller must use the N/N-1 per-Space fallback.
pub fn is_cross_space_fallback_error(error: &sqlx::Error) -> bool {
    let code = error
        .as_database_error()
        .and_then(|database| database.code());
    matches!(code.as_deref(), Some("42883" | "42501"))
}

/// Read-only verification that every Space security object (RLS + policies,
/// event-delete guard functions, cross-Space scan policies & functions,
/// migrate-reader policies, gateway grants, and runtime role / version-table /
/// finalized event ACLs) already matches the converged state.
///
/// Any mismatch returns `Ok(false)` so the caller falls through to full
/// convergence and repairs the schema automatically.
pub(super) async fn space_security_and_grants_converged(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
    event_guard_is_finalized: bool,
) -> Result<bool, SchemaError> {
    let role = validate_runtime_role(runtime_role)?;
    let schema = current_schema_name(connection).await?;

    // 1. `neha_current_space_id()` matches this binary's exact SQL definition,
    //    and retired `neha_assign_space_id()` is absent.
    let current_space_src: Option<String> = sqlx::query_scalar(
        "SELECT p.prosrc \
         FROM pg_catalog.pg_proc p \
         JOIN pg_catalog.pg_language l ON l.oid = p.prolang \
         WHERE p.oid = pg_catalog.to_regprocedure( \
                 pg_catalog.quote_ident(current_schema()) || '.neha_current_space_id()') \
           AND NOT p.prosecdef \
           AND p.provolatile = 's' \
           AND l.lanname = 'sql' \
           AND p.proconfig IS NULL \
           AND pg_catalog.to_regprocedure( \
                 pg_catalog.quote_ident(current_schema()) || '.neha_assign_space_id()') IS NULL",
    )
    .fetch_optional(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if current_space_src.as_deref().map(str::trim) != Some(current_space_id_function_body().trim())
    {
        return Ok(false);
    }

    // 2. Forced RLS, `neha_space_isolation` policy, and no `neha_assign_space_id` trigger
    //    on every canonical Space table and any existing retired Space table.
    let existing_retired = existing_tables(connection, &RETIRED_SPACE_TABLES).await?;
    let mut target_tables: Vec<&str> =
        Vec::with_capacity(SPACE_TABLES.len() + existing_retired.len());
    target_tables.extend_from_slice(SPACE_TABLES);
    for table in RETIRED_SPACE_TABLES {
        if existing_retired.iter().any(|name| name == table) {
            target_tables.push(table);
        }
    }
    let rls_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p') \
           AND c.relrowsecurity \
           AND c.relforcerowsecurity",
    )
    .bind(target_tables.as_slice())
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if rls_count != target_tables.len() as i64 {
        return Ok(false);
    }

    let policy_rows: Vec<(String, String, bool, bool, String, String)> = sqlx::query_as(
        "SELECT c.relname::text, \
                p.polcmd::text, \
                p.polpermissive, \
                (p.polroles = ARRAY[0::oid]), \
                COALESCE(pg_catalog.pg_get_expr(p.polqual, p.polrelid), ''), \
                COALESCE(pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid), '') \
         FROM pg_catalog.pg_policy p \
         JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p') \
           AND p.polname = 'neha_space_isolation'",
    )
    .bind(target_tables.as_slice())
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let policy_matches: HashSet<String> = policy_rows
        .into_iter()
        .filter(
            |(_, polcmd, permissive, is_public, polqual, polwithcheck)| {
                polcmd == "*"
                    && *permissive
                    && *is_public
                    && matches_space_isolation_expr(polqual, &schema)
                    && matches_space_isolation_expr(polwithcheck, &schema)
            },
        )
        .map(|(name, ..)| name)
        .collect();
    if policy_matches.len() != target_tables.len() {
        return Ok(false);
    }

    let has_assign_trigger: bool = sqlx::query_scalar(
        "SELECT EXISTS( \
           SELECT 1 \
           FROM pg_catalog.pg_trigger t \
           JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid \
           JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
           WHERE n.nspname = current_schema() \
             AND c.relname = ANY($1) \
             AND c.relkind IN ('r', 'p') \
             AND NOT t.tgisinternal \
             AND t.tgname = 'neha_assign_space_id' \
         )",
    )
    .bind(target_tables.as_slice())
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_assign_trigger {
        return Ok(false);
    }

    // 3. Strict event-delete guard functions (SECURITY DEFINER, plpgsql,
    //    locked search_path, no PUBLIC execute, and exact body match).
    let expected_guards = event_delete_guard_bodies();
    let guard_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT sig, p.prosrc \
         FROM unnest($1::text[]) AS sig \
         JOIN pg_catalog.pg_proc p \
           ON p.oid = pg_catalog.to_regprocedure( \
                pg_catalog.quote_ident(current_schema()) || '.' || sig) \
         JOIN pg_catalog.pg_language l ON l.oid = p.prolang \
         WHERE p.prosecdef \
           AND l.lanname = 'plpgsql' \
           AND p.proconfig = ARRAY[ \
                 pg_catalog.format('search_path=%I, pg_catalog, pg_temp', current_schema()) \
               ] \
           AND NOT pg_catalog.has_function_privilege('public', p.oid, 'EXECUTE')",
    )
    .bind(&EVENT_DELETE_GUARD_SIGNATURES[..])
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let guard_bodies: HashMap<&str, &str> = guard_rows
        .iter()
        .map(|(sig, src)| (sig.as_str(), src.trim()))
        .collect();
    if expected_guards
        .iter()
        .any(|(sig, expected)| guard_bodies.get(sig).copied() != Some(expected.trim()))
    {
        return Ok(false);
    }

    // 4. Owner cross-Space SELECT policies and maintenance functions.
    let cross_policy_rows: Vec<(String, String, bool, bool, String, String)> = sqlx::query_as(
        "SELECT c.relname::text, p.polcmd::text, p.polpermissive, \
                (p.polroles = ARRAY[c.relowner]), \
                COALESCE(pg_catalog.pg_get_expr(p.polqual, p.polrelid), ''), \
                COALESCE(pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid), '') \
         FROM pg_catalog.pg_policy p \
         JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p') \
           AND p.polname = $2",
    )
    .bind(CROSS_SPACE_SCAN_TABLES.as_slice())
    .bind(OWNER_CROSS_SPACE_SCAN_POLICY)
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let cross_policy_matches: HashSet<String> = cross_policy_rows
        .into_iter()
        .filter(
            |(_, polcmd, permissive, owner_only, polqual, polwithcheck)| {
                polcmd == "r"
                    && *permissive
                    && *owner_only
                    && polwithcheck.is_empty()
                    && matches_owner_cross_space_scan_expr(polqual)
            },
        )
        .map(|(table, ..)| table)
        .collect();
    if cross_policy_matches.len() != CROSS_SPACE_SCAN_TABLES.len() {
        return Ok(false);
    }
    let can_set_custom_guc: bool = sqlx::query_scalar(
        "SELECT pg_catalog.has_parameter_privilege( \
             current_user, 'neha.cross_space_scan', 'SET')",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let expected_cross_fns = cross_space_function_bodies(can_set_custom_guc);
    let cross_fn_rows: Vec<(String, String)> = if can_set_custom_guc {
        sqlx::query_as(
            "SELECT sig, p.prosrc \
             FROM unnest($1::text[]) AS sig \
             JOIN pg_catalog.pg_proc p \
               ON p.oid = pg_catalog.to_regprocedure( \
                    pg_catalog.quote_ident(current_schema()) || '.' || sig) \
             JOIN pg_catalog.pg_language l ON l.oid = p.prolang \
             WHERE p.prosecdef \
               AND p.provolatile = 's' \
               AND l.lanname = 'sql' \
               AND p.proconfig @> ARRAY[ \
                     pg_catalog.format('search_path=%I, pg_catalog, pg_temp', current_schema()), \
                     'neha.cross_space_scan=1' \
                   ] \
               AND p.proconfig <@ ARRAY[ \
                     pg_catalog.format('search_path=%I, pg_catalog, pg_temp', current_schema()), \
                     'neha.cross_space_scan=1' \
                   ] \
               AND NOT pg_catalog.has_function_privilege('public', p.oid, 'EXECUTE')",
        )
    } else {
        sqlx::query_as(
            "SELECT sig, p.prosrc \
             FROM unnest($1::text[]) AS sig \
             JOIN pg_catalog.pg_proc p \
               ON p.oid = pg_catalog.to_regprocedure( \
                    pg_catalog.quote_ident(current_schema()) || '.' || sig) \
             JOIN pg_catalog.pg_language l ON l.oid = p.prolang \
             WHERE p.prosecdef \
               AND p.provolatile = 's' \
               AND l.lanname = 'plpgsql' \
               AND p.proconfig = ARRAY[ \
                     pg_catalog.format('search_path=%I, pg_catalog, pg_temp', current_schema()) \
                   ] \
               AND NOT pg_catalog.has_function_privilege('public', p.oid, 'EXECUTE')",
        )
    }
    .bind(&CROSS_SPACE_SCAN_FUNCTIONS[..])
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let cross_fn_bodies: HashMap<&str, &str> = cross_fn_rows
        .iter()
        .map(|(sig, src)| (sig.as_str(), src.trim()))
        .collect();
    if expected_cross_fns
        .iter()
        .any(|(sig, expected)| cross_fn_bodies.get(sig).copied() != Some(expected.trim()))
    {
        return Ok(false);
    }

    // 5. Optional `neha_migrate_reader` role grants and policies (when valid role exists).
    let migrate_role: Option<(bool, bool, bool, bool, bool)> = sqlx::query_as(
        "SELECT rolcanlogin, rolbypassrls, rolsuper, rolcreatedb, rolcreaterole \
         FROM pg_roles WHERE rolname = $1",
    )
    .bind(MIGRATE_READER_ROLE)
    .fetch_optional(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if let Some((true, false, false, false, false)) = migrate_role {
        let mut reader_tables: Vec<&str> = MIGRATE_READER_TABLES.to_vec();
        if table_exists(connection, "space_snapshots").await? {
            reader_tables.push("space_snapshots");
        }
        let migrate_ok: bool = sqlx::query_scalar(
            "SELECT pg_catalog.has_schema_privilege($1, current_schema(), 'USAGE') \
               AND (SELECT COUNT(*) \
                    FROM pg_catalog.pg_class c \
                    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                    WHERE n.nspname = current_schema() \
                      AND c.relname = ANY($2) \
                      AND c.relkind IN ('r', 'p') \
                      AND pg_catalog.has_table_privilege($1, c.oid, 'SELECT') \
                      AND EXISTS ( \
                        SELECT 1 FROM pg_catalog.pg_policy p \
                        WHERE p.polrelid = c.oid \
                          AND p.polname = c.relname || '_migrate_read' \
                      )) = $3",
        )
        .bind(MIGRATE_READER_ROLE)
        .bind(reader_tables.as_slice())
        .bind(reader_tables.len() as i64)
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
        if !migrate_ok {
            return Ok(false);
        }
    }

    // 6. Optional Gateway role grants and `neha_gateway_routing` policy.
    if let Some(gw) = configured_gateway_role_if_exists(connection).await?
        && !gateway_role_converged(connection, &gw).await?
    {
        return Ok(false);
    }

    // 7. PUBLIC revocations on version tables and finalized `events`.
    let public_acls_ok: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS ( \
           SELECT 1 \
           FROM pg_catalog.pg_class c \
           JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
           WHERE n.nspname = current_schema() \
             AND c.relkind IN ('r', 'p') \
             AND ( \
               (c.relname IN ('neha_schema', 'host_schema') \
                AND pg_catalog.has_table_privilege( \
                  'public', c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER')) \
               OR ($1 AND c.relname = 'events' \
                   AND pg_catalog.has_table_privilege('public', c.oid, 'UPDATE, DELETE')) \
             ) \
         )",
    )
    .bind(event_guard_is_finalized)
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if !public_acls_ok {
        return Ok(false);
    }

    // 8. Configured runtime role grants (schema, every table, sequences, functions,
    //    version-table read-only restriction, and finalized `events` append-only ACL).
    if let Some(role) = role.as_deref() {
        let role_exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_roles WHERE rolname = $1)")
                .bind(role)
                .fetch_one(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        if !role_exists {
            return Ok(false);
        }
        let role_acls_ok: bool = sqlx::query_scalar(
            "SELECT pg_catalog.has_schema_privilege($1, current_schema(), 'USAGE') \
               AND NOT EXISTS ( \
                 SELECT 1 \
                 FROM pg_catalog.pg_class c \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = current_schema() \
                   AND c.relkind IN ('r', 'p') \
                   AND ( \
                     (c.relname IN ('neha_schema', 'host_schema') AND ( \
                       NOT pg_catalog.has_table_privilege($1, c.oid, 'SELECT') \
                       OR pg_catalog.has_table_privilege( \
                            $1, c.oid, 'INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') \
                     )) \
                     OR (c.relname = 'events' AND $2 AND ( \
                       NOT pg_catalog.has_table_privilege($1, c.oid, 'SELECT') \
                       OR NOT pg_catalog.has_table_privilege($1, c.oid, 'INSERT') \
                       OR pg_catalog.has_table_privilege($1, c.oid, 'UPDATE, DELETE') \
                     )) \
                     OR (c.relname NOT IN ('neha_schema', 'host_schema') \
                         AND (c.relname <> 'events' OR NOT $2) AND ( \
                       NOT pg_catalog.has_table_privilege($1, c.oid, 'SELECT') \
                       OR NOT pg_catalog.has_table_privilege($1, c.oid, 'INSERT') \
                       OR NOT pg_catalog.has_table_privilege($1, c.oid, 'UPDATE') \
                       OR NOT pg_catalog.has_table_privilege($1, c.oid, 'DELETE') \
                     )) \
                   ) \
               ) \
               AND NOT EXISTS ( \
                 SELECT 1 \
                 FROM pg_catalog.pg_class c \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = current_schema() \
                   AND c.relkind = 'S' \
                   AND ( \
                     NOT pg_catalog.has_sequence_privilege($1, c.oid, 'USAGE') \
                     OR NOT pg_catalog.has_sequence_privilege($1, c.oid, 'SELECT') \
                   ) \
               ) \
               AND NOT EXISTS ( \
                 SELECT 1 \
                 FROM pg_catalog.pg_proc p \
                 JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
                 WHERE n.nspname = current_schema() \
                   AND NOT pg_catalog.has_function_privilege($1, p.oid, 'EXECUTE') \
               )",
        )
        .bind(role)
        .bind(event_guard_is_finalized)
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
        if !role_acls_ok {
            return Ok(false);
        }
    }

    Ok(true)
}
