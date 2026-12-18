//! Explicit PostgreSQL expand-and-contract schema rollout.

use std::fmt;

use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha_space::postgres::PostgresError;
use neha_space::postgres::schema::{
    CONCURRENT_INDEX_SESSION_LOCK_KEY, EVENT_DELETE_GUARD_SIGNATURES,
    OLDEST_SUPPORTED_SPACE_VERSION, RETIRED_SPACE_TABLES, acquire_schema_session_lock,
    backfill_message_bot_ids, backfill_v50_large_collections, backfill_v51_core_entities,
    backfill_v52_config_entities, column_exists, configured_runtime_role,
    drain_retired_v50_space_entities, drain_retired_v51_space_entities,
    drain_retired_v52_space_entities, drop_retired_concurrent_space_indexes,
    ensure_concurrent_space_indexes, event_guard_finalized, expand_space_in_tx,
    finalize_event_delete_guard, preserve_finalized_event_delete_guard, quote_pg_identifier,
    release_schema_session_lock, table_exists, v37_tables_present, v38_tables_present,
    v40_tables_present, v42_tables_present, v44_tables_present, v45_tables_present,
    v46_schema_present, v48_schema_present, v49_schema_present, v50_schema_present,
    v51_schema_present, v52_schema_present,
};
use neha_space::schema::{SCHEMA_VERSION, SchemaError, schema_build_label};
use sqlx::Connection as _;
use sqlx::postgres::{PgConnection, PgPoolOptions};
use uuid::Uuid;

use neha_host::HOST_SCHEMA_VERSION;

use super::schema::{
    OLDEST_SUPPORTED_HOST_VERSION, ensure_host_cluster_schema, ensure_host_schema,
    grant_gateway_host_role, host_v11_schema_present, host_v12_schema_present,
    host_v13_schema_present, host_v14_schema_present, host_v15_schema_present,
    host_v16_schema_present,
};

/// The rollout phase to run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SchemaMigration {
    /// Add backward-compatible objects and admit the previous build without
    /// advancing the physical baseline version.
    Expand,
    /// Retire the previous build after every old Pod has exited, then advance
    /// the physical baseline version.
    Contract,
}

/// The durable versions and safety checks completed by one migration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SchemaMigrationReport {
    /// The phase that ran.
    pub phase: &'static str,
    /// Space schema version after the transaction.
    pub space_version: i64,
    /// Host schema version after the transaction.
    pub host_version: i64,
    /// Oldest accepted Space build after the transaction.
    pub space_min_reader_version: i64,
    /// Oldest accepted Host build after the transaction.
    pub host_min_reader_version: i64,
    /// Space `meta.min_reader_version` rows aligned with the global gate.
    pub updated_spaces: u64,
    /// Active N-1 nodes that prevented a contract, when any.
    pub old_nodes: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ContractState {
    AlreadyContracted,
    Ready,
    TooOld,
    NotExpanded,
}

fn contract_state(
    space_version: i64,
    space_minimum: Option<i64>,
    host_version: i64,
    host_minimum: Option<i64>,
) -> ContractState {
    if space_version < OLDEST_SUPPORTED_SPACE_VERSION
        || host_version < OLDEST_SUPPORTED_HOST_VERSION
    {
        return ContractState::TooOld;
    }
    let at_target = |version, minimum, target| version == target && minimum == Some(target);
    let expanded = |version, minimum, oldest, target| {
        version >= oldest && version < target && minimum == Some(version)
    };
    if at_target(space_version, space_minimum, SCHEMA_VERSION)
        && at_target(host_version, host_minimum, HOST_SCHEMA_VERSION)
    {
        ContractState::AlreadyContracted
    } else if (at_target(space_version, space_minimum, SCHEMA_VERSION)
        || expanded(
            space_version,
            space_minimum,
            OLDEST_SUPPORTED_SPACE_VERSION,
            SCHEMA_VERSION,
        ))
        && (at_target(host_version, host_minimum, HOST_SCHEMA_VERSION)
            || expanded(
                host_version,
                host_minimum,
                OLDEST_SUPPORTED_HOST_VERSION,
                HOST_SCHEMA_VERSION,
            ))
    {
        ContractState::Ready
    } else {
        ContractState::NotExpanded
    }
}

impl fmt::Display for SchemaMigrationReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "PostgreSQL schema {} complete.", self.phase)?;
        writeln!(
            formatter,
            "  Space schema: {}; minimum reader: {}",
            self.space_version, self.space_min_reader_version
        )?;
        writeln!(
            formatter,
            "  Host schema: {}; minimum reader: {}",
            self.host_version, self.host_min_reader_version
        )?;
        write!(
            formatter,
            "  Space version rows aligned: {}",
            self.updated_spaces
        )
    }
}

/// Runs one explicit schema rollout transaction with the owner connection.
pub async fn migrate_schema(
    phase: SchemaMigration,
) -> Result<SchemaMigrationReport, PostgresError> {
    let url = std::env::var("NEHA_PG_INIT_DATABASE_URL")
        .ok()
        .or_else(|| std::env::var("NEHA_DATABASE_URL").ok())
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            PostgresError::Config(
                "migrate-schema requires NEHA_PG_INIT_DATABASE_URL or NEHA_DATABASE_URL".to_owned(),
            )
        })?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await?;
    let mut connection = pool.acquire().await?;
    run_migrate_schema_on_connection(&mut connection, phase).await
}

/// Runs one explicit expand-or-contract rollout on `connection` under the
/// session-level advisory lock `734_220_002`, keeping transactional DDL inside
/// one transaction and running `CREATE/DROP INDEX CONCURRENTLY` after commit.
pub(crate) async fn run_migrate_schema_on_connection(
    connection: &mut PgConnection,
    phase: SchemaMigration,
) -> Result<SchemaMigrationReport, PostgresError> {
    let initialized = table_exists(connection, "neha_schema").await?
        && table_exists(connection, "host_schema").await?;
    if !initialized {
        super::schema::initialize_connection(connection).await?;
    }
    // Keep the legacy 1-arg advisory lock on `public` (and 2-arg on non-public
    // schemas) using session-level `pg_advisory_lock(734_220_002)` so mixed
    // N/N-1 rollout jobs and startup concurrent-index repairs remain mutually
    // exclusive across BOTH the transactional DDL phase and the autocommit
    // CONCURRENTLY index phase.
    let lock = acquire_schema_session_lock(connection, CONCURRENT_INDEX_SESSION_LOCK_KEY).await?;
    let outcome = async {
        // Run final delta backfills BEFORE the contract transaction raises
        // `neha_schema.min_reader_version` once no N-1 pods remain alive.
        if phase == SchemaMigration::Contract
            && table_exists(connection, "cluster_nodes").await?
            && column_exists(connection, "cluster_nodes", "app_version").await?
            && old_active_nodes(connection).await? == 0
        {
            if v49_schema_present(connection).await? {
                backfill_message_bot_ids(connection).await?;
            }
            let (_, space_min) = read_version(connection, "neha_schema").await?;
            if v50_schema_present(connection).await?
                && space_min
                    .is_some_and(|min| min < neha::schema::LARGE_COLLECTIONS_SOT_SCHEMA_VERSION)
            {
                backfill_v50_large_collections(connection).await?;
            }
            if v51_schema_present(connection).await?
                && space_min.is_some_and(|min| min < neha::schema::CORE_ENTITIES_SOT_SCHEMA_VERSION)
            {
                backfill_v51_core_entities(connection).await?;
            }
            if v52_schema_present(connection).await?
                && space_min
                    .is_some_and(|min| min < neha::schema::CONFIG_ENTITIES_SOT_SCHEMA_VERSION)
            {
                backfill_v52_config_entities(connection).await?;
            }
        }
        let mut transaction = connection.begin().await?;
        let report = match apply(&mut transaction, phase).await {
            Ok(report) => report,
            Err(err) => {
                let _ = transaction.rollback().await;
                return Err(err);
            }
        };
        transaction.commit().await?;
        match phase {
            SchemaMigration::Expand => {
                ensure_concurrent_space_indexes(connection).await?;
                backfill_message_bot_ids(connection).await?;
                if report.space_min_reader_version
                    < neha::schema::LARGE_COLLECTIONS_SOT_SCHEMA_VERSION
                {
                    backfill_v50_large_collections(connection).await?;
                }
                if report.space_min_reader_version < neha::schema::CORE_ENTITIES_SOT_SCHEMA_VERSION
                {
                    backfill_v51_core_entities(connection).await?;
                }
                if report.space_min_reader_version
                    < neha::schema::CONFIG_ENTITIES_SOT_SCHEMA_VERSION
                {
                    backfill_v52_config_entities(connection).await?;
                }
            }
            SchemaMigration::Contract => {
                drop_retired_concurrent_space_indexes(connection).await?;
                drain_retired_v50_space_entities(connection).await?;
                drain_retired_v51_space_entities(connection).await?;
                drain_retired_v52_space_entities(connection).await?;
            }
        }
        Ok::<SchemaMigrationReport, PostgresError>(report)
    }
    .await;
    let unlock = release_schema_session_lock(connection, lock).await;
    match (outcome, unlock) {
        (Ok(report), Ok(())) => Ok(report),
        (Err(err), _) => Err(err),
        (Ok(_), Err(err)) => Err(err.into()),
    }
}

async fn apply(
    connection: &mut PgConnection,
    phase: SchemaMigration,
) -> Result<SchemaMigrationReport, PostgresError> {
    let (space_version, space_min) = read_version(connection, "neha_schema").await?;
    let (host_version, host_min) = read_version(connection, "host_schema").await?;
    if space_version > SCHEMA_VERSION || host_version > HOST_SCHEMA_VERSION {
        return Err(SchemaError::TooNew {
            found: space_version.max(host_version),
            supported: SCHEMA_VERSION.max(HOST_SCHEMA_VERSION),
        }
        .into());
    }

    let (space_minimum, host_minimum, updated_spaces, old_nodes) = match phase {
        SchemaMigration::Expand => {
            if space_version < OLDEST_SUPPORTED_SPACE_VERSION
                || host_version < OLDEST_SUPPORTED_HOST_VERSION
            {
                return Err(PostgresError::Config(format!(
                    "expand supports Space {} through {} and Host {} through {}; found Space {}/Host {}",
                    OLDEST_SUPPORTED_SPACE_VERSION,
                    SCHEMA_VERSION,
                    OLDEST_SUPPORTED_HOST_VERSION,
                    HOST_SCHEMA_VERSION,
                    space_version,
                    host_version
                )));
            }
            if host_version == HOST_SCHEMA_VERSION - 2
                && !host_v15_schema_present(connection).await?
            {
                return Err(PostgresError::Config(format!(
                    "the PostgreSQL Host schema {} baseline has no schema {} objects; upgrade through Host {} (with its schema {} objects) before expanding to Host {}",
                    HOST_SCHEMA_VERSION - 2,
                    HOST_SCHEMA_VERSION - 1,
                    HOST_SCHEMA_VERSION - 1,
                    HOST_SCHEMA_VERSION - 1,
                    HOST_SCHEMA_VERSION
                )));
            }
            let space_minimum = space_min.ok_or_else(|| {
                PostgresError::Config(
                    "neha_schema has no minimum reader version; expand preserves the existing rollout gate"
                        .to_owned(),
                )
            })?;
            let host_minimum = host_min.ok_or_else(|| {
                PostgresError::Config(
                    "host_schema has no minimum reader version; expand preserves the existing rollout gate"
                        .to_owned(),
                )
            })?;
            expand(connection).await?;
            // A repeated expand must not reopen the direct event grant once
            // contract marked the record finalized. An unmarked shared 39
            // baseline still belongs to the N-1 binary and keeps the grant.
            preserve_finalized_event_delete_guard(connection).await?;
            (space_minimum, host_minimum, 0, 0)
        }
        SchemaMigration::Contract => {
            if configured_runtime_role()?.is_none() {
                return Err(PostgresError::Config(
                    "contract requires NEHA_PG_RUNTIME_ROLE so the runtime role's direct UPDATE/DELETE on events can be revoked; set it and rerun contract"
                        .to_owned(),
                ));
            }
            match contract_state(space_version, space_min, host_version, host_min) {
                ContractState::TooOld => {
                    return Err(PostgresError::Config(format!(
                        "contract requires Space {} through {} and Host {} through {}; found Space {}/Host {}; run migrate-schema --expand first",
                        OLDEST_SUPPORTED_SPACE_VERSION,
                        SCHEMA_VERSION,
                        OLDEST_SUPPORTED_HOST_VERSION,
                        HOST_SCHEMA_VERSION,
                        space_version,
                        host_version
                    )));
                }
                ContractState::NotExpanded => {
                    return Err(PostgresError::Config(
                        "contract requires the expanded minimum reader versions; run migrate-schema --expand first"
                            .to_owned(),
                    ));
                }
                ContractState::AlreadyContracted => {
                    verify_contract_objects_present(connection).await?;
                    // Physical 39 is shared with the old binary, so a record
                    // that never finalized still needs the same N-1 Pod gate
                    // before contract may tighten the event ACL.
                    let old_nodes = if event_guard_finalized(connection).await? {
                        0
                    } else {
                        let old_nodes = old_active_nodes(connection).await?;
                        if old_nodes != 0 {
                            return Err(PostgresError::Config(format!(
                                "contract refused: {old_nodes} active N-1 Cluster Pods still heartbeat"
                            )));
                        }
                        old_nodes
                    };
                    drop_retired_space_tables(connection).await?;
                    let updated_spaces = align_space_meta(connection, SCHEMA_VERSION).await?;
                    finalize_event_delete_guard(connection, true).await?;
                    (
                        SCHEMA_VERSION,
                        HOST_SCHEMA_VERSION,
                        updated_spaces,
                        old_nodes,
                    )
                }
                ContractState::Ready => {
                    verify_contract_objects_present(connection).await?;
                    let old_nodes = old_active_nodes(connection).await?;
                    if old_nodes != 0 {
                        return Err(PostgresError::Config(format!(
                            "contract refused: {old_nodes} active N-1 Cluster Pods still heartbeat"
                        )));
                    }
                    drop_retired_space_tables(connection).await?;
                    write_versions(connection, SCHEMA_VERSION, HOST_SCHEMA_VERSION).await?;
                    let updated_spaces = align_space_meta(connection, SCHEMA_VERSION).await?;
                    // The N-1 Pods are gone, so the direct event-delete grant
                    // that kept them compatible may now be revoked.
                    finalize_event_delete_guard(connection, true).await?;
                    (SCHEMA_VERSION, HOST_SCHEMA_VERSION, updated_spaces, 0)
                }
            }
        }
    };

    Ok(SchemaMigrationReport {
        phase: match phase {
            SchemaMigration::Expand => "expand",
            SchemaMigration::Contract => "contract",
        },
        space_version: if phase == SchemaMigration::Contract {
            SCHEMA_VERSION
        } else {
            space_version
        },
        host_version: if phase == SchemaMigration::Contract {
            HOST_SCHEMA_VERSION
        } else {
            host_version
        },
        space_min_reader_version: space_minimum,
        host_min_reader_version: host_minimum,
        updated_spaces,
        old_nodes,
    })
}

pub(crate) async fn expand(connection: &mut PgConnection) -> Result<(), PostgresError> {
    ensure_host_cluster_schema(connection).await?;
    ensure_host_schema(connection).await?;
    expand_space_in_tx(connection).await?;
    grant_gateway_host_role(connection).await?;
    Ok(())
}

async fn verify_contract_objects_present(
    connection: &mut PgConnection,
) -> Result<(), PostgresError> {
    if !v37_tables_present(connection).await?
        || !v38_tables_present(connection).await?
        || !v40_tables_present(connection).await?
        || !v42_tables_present(connection).await?
        || !v44_tables_present(connection).await?
        || !v45_tables_present(connection).await?
        || !v46_schema_present(connection).await?
        || !v48_schema_present(connection).await?
        || !v49_schema_present(connection).await?
        || !v50_schema_present(connection).await?
        || !v51_schema_present(connection).await?
        || !v52_schema_present(connection).await?
        || !host_v11_schema_present(connection).await?
        || !host_v12_schema_present(connection).await?
        || !host_v13_schema_present(connection).await?
        || !host_v14_schema_present(connection).await?
        || !host_v15_schema_present(connection).await?
        || !host_v16_schema_present(connection).await?
    {
        return Err(PostgresError::Config(
            "contract requires schema 37, 38, 40, 42, 44, 45, 46, 48, 49, 50, 51, 52, and Host schema 11/12/13/14/15/16 objects; run migrate-schema --expand first"
                .to_owned(),
        ));
    }
    // Contract must never tighten the event ACL without every owner-owned guard
    // function in the active schema so a same-named function elsewhere cannot
    // satisfy this check.
    for signature in EVENT_DELETE_GUARD_SIGNATURES {
        let guard: Option<bool> = sqlx::query_scalar(
            "SELECT p.prosecdef \
             FROM pg_catalog.pg_proc p \
             WHERE p.oid = pg_catalog.to_regprocedure( \
                 pg_catalog.quote_ident(current_schema()) || '.' || $1)",
        )
        .bind(signature)
        .fetch_optional(&mut *connection)
        .await?;
        match guard {
            None => {
                return Err(PostgresError::Config(format!(
                    "contract requires the owner-owned {signature} guard; run migrate-schema --expand first"
                )));
            }
            Some(false) => {
                return Err(PostgresError::Config(format!(
                    "contract requires {signature} to be SECURITY DEFINER; run migrate-schema --expand first"
                )));
            }
            Some(true) => {}
        }
    }
    Ok(())
}

async fn drop_retired_space_tables(connection: &mut PgConnection) -> Result<(), PostgresError> {
    let schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await?;
    let schema = quote_pg_identifier(&schema);
    for table in RETIRED_SPACE_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP TABLE IF EXISTS {schema}.{table}"
        )))
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

async fn write_versions(
    connection: &mut PgConnection,
    space_minimum: i64,
    host_minimum: i64,
) -> Result<(), PostgresError> {
    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $2")
        .bind(SCHEMA_VERSION)
        .bind(space_minimum)
        .execute(&mut *connection)
        .await?;
    sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $2")
        .bind(HOST_SCHEMA_VERSION)
        .bind(host_minimum)
        .execute(&mut *connection)
        .await?;
    Ok(())
}

async fn align_space_meta(
    connection: &mut PgConnection,
    minimum: i64,
) -> Result<u64, PostgresError> {
    let spaces: Vec<String> = sqlx::query_scalar("SELECT id FROM host_spaces ORDER BY id")
        .fetch_all(&mut *connection)
        .await?;
    let mut updated = 0;
    for space in spaces {
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(&space)
            .execute(&mut *connection)
            .await?;
        let result = sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, 'min_reader_version', $2) \
             ON CONFLICT(space_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(space.parse::<Uuid>().map_err(|error| {
            PostgresError::Config(format!("host_spaces contains an invalid Space id: {error}"))
        })?)
        .bind(minimum.to_string())
        .execute(&mut *connection)
        .await?;
        updated += result.rows_affected();
    }
    Ok(updated)
}

async fn old_active_nodes(connection: &mut PgConnection) -> Result<u64, PostgresError> {
    let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*) FROM cluster_nodes \
         WHERE last_heartbeat >= now() - interval '{CLUSTER_LEASE_TTL_SECS} seconds' \
         AND (app_version IS NULL OR app_version <> $1)",
    )))
    .bind(schema_build_label())
    .fetch_one(&mut *connection)
    .await?;
    Ok(u64::try_from(count).unwrap_or(0))
}

async fn read_version(
    connection: &mut PgConnection,
    table: &'static str,
) -> Result<(i64, Option<i64>), PostgresError> {
    let version: i64 =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT version FROM {table}")))
            .fetch_one(&mut *connection)
            .await?;
    let has_minimum = column_exists(connection, table, "min_reader_version").await?;
    let minimum = if has_minimum {
        sqlx::query_scalar::<_, Option<i64>>(sqlx::AssertSqlSafe(format!(
            "SELECT min_reader_version FROM {table}"
        )))
        .fetch_one(&mut *connection)
        .await?
    } else {
        None
    };
    Ok((version, minimum))
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use neha_space::postgres::schema::{RETIRED_SPACE_TABLES, SPACE_TABLES};
    use neha_space::postgres::{PostgresError, drop_test_schema};
    use neha_space::schema::{
        SCHEMA_VERSION, V37_TABLES, V38_TABLES, V40_TABLES, V44_TABLES, V45_TABLES,
    };
    use neha_space::test_support::postgres::purge_space_for_test as purge;
    use sqlx::Connection as _;

    use super::{ContractState, SchemaMigration, apply, contract_state, read_version};
    use crate::postgres::{
        initialize, test_admin_pool, test_database_url, test_pool, verify_schema_versions,
    };
    use neha_host::HOST_SCHEMA_VERSION;

    const CREATE_RETIRED_TABLES_SQL: &str = "\
        CREATE TABLE IF NOT EXISTS space_snapshots (space_id UUID PRIMARY KEY, schema_version BIGINT NOT NULL, state_format_version INTEGER NOT NULL, seq BIGINT NOT NULL, state_blob BYTEA NOT NULL);\n\
        CREATE TABLE IF NOT EXISTS tokens (space_id UUID NOT NULL, token_hash BYTEA NOT NULL, account_id TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, token_hash));\n\
        CREATE TABLE IF NOT EXISTS sessions (space_id UUID NOT NULL, id TEXT NOT NULL, token_hash BYTEA NOT NULL, account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, created_at BIGINT NOT NULL, last_seen BIGINT NOT NULL, passkey_id BYTEA, PRIMARY KEY(space_id, id));\n\
        CREATE TABLE IF NOT EXISTS device_logins (space_id UUID NOT NULL, device_id TEXT NOT NULL, code_hash BYTEA NOT NULL, poll_hash BYTEA NOT NULL, token_hash BYTEA NOT NULL, client TEXT NOT NULL, source TEXT NOT NULL DEFAULT '', created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, tries BIGINT NOT NULL, owner TEXT, command TEXT, denied_at BIGINT, PRIMARY KEY(space_id, device_id));\n\
        CREATE TABLE IF NOT EXISTS invitations (space_id UUID NOT NULL, id TEXT NOT NULL, secret_hash BYTEA NOT NULL, created_by TEXT NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, claimed_by TEXT, label TEXT NOT NULL DEFAULT '', PRIMARY KEY(space_id, id));\n\
        CREATE TABLE IF NOT EXISTS invitation_notices (space_id UUID NOT NULL, command_id TEXT NOT NULL, event_command TEXT NOT NULL, author TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, command_id));\n\
        CREATE TABLE IF NOT EXISTS authenticators (space_id UUID NOT NULL, account_id TEXT NOT NULL, sealed BYTEA NOT NULL, confirmed BIGINT NOT NULL, last_step BIGINT NOT NULL DEFAULT -1, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, account_id));\n\
        CREATE TABLE IF NOT EXISTS passkeys (space_id UUID NOT NULL, credential_id BYTEA NOT NULL, account_id TEXT NOT NULL, passkey TEXT NOT NULL, created_at BIGINT NOT NULL, name TEXT, PRIMARY KEY(space_id, credential_id));\n\
        CREATE TABLE IF NOT EXISTS proj_message_cursors (space_id UUID NOT NULL, chat_id TEXT NOT NULL, message_id TEXT NOT NULL, seq BIGINT NOT NULL, at BIGINT NOT NULL, thread_id TEXT, bot_id TEXT, author TEXT NOT NULL, reply_to_id TEXT, handoff_json TEXT, text TEXT NOT NULL, file_id TEXT, card_json TEXT, PRIMARY KEY(space_id, chat_id, message_id, seq));\n";

    async fn seed_retired_space_rows(tx: &mut sqlx::PgConnection, space: neha::id::Id) {
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        let space_uuid = *space.as_uuid();
        sqlx::query(
            "INSERT INTO space_snapshots (space_id, schema_version, state_format_version, seq, state_blob) \
             VALUES ($1, 37, 6, 1, $2)",
        )
        .bind(space_uuid)
        .bind(b"legacy".as_slice())
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO tokens (space_id, token_hash, account_id, created_at) VALUES ($1, $2, 'acc', 1)",
        )
        .bind(space_uuid)
        .bind([1_u8; 32].as_slice())
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO sessions (space_id, id, token_hash, account_id, kind, name, created_at, last_seen) \
             VALUES ($1, 'sess', $2, 'acc', 'browser', '', 1, 1)",
        )
        .bind(space_uuid)
        .bind([2_u8; 32].as_slice())
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO device_logins (space_id, device_id, code_hash, poll_hash, token_hash, client, created_at, expires_at, tries) \
             VALUES ($1, 'dev', $2, $3, $4, 'cli', 1, 2, 0)",
        )
        .bind(space_uuid)
        .bind([3_u8; 32].as_slice())
        .bind([4_u8; 32].as_slice())
        .bind([5_u8; 32].as_slice())
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO invitations (space_id, id, secret_hash, created_by, created_at, expires_at) \
             VALUES ($1, 'inv', $2, 'acc', 1, 2)",
        )
        .bind(space_uuid)
        .bind([6_u8; 32].as_slice())
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO invitation_notices (space_id, command_id, event_command, author, created_at) \
             VALUES ($1, 'cmd', 'evt', 'acc', 1)",
        )
        .bind(space_uuid)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO authenticators (space_id, account_id, sealed, confirmed, last_step, created_at) \
             VALUES ($1, 'acc', $2, 1, 0, 1)",
        )
        .bind(space_uuid)
        .bind([7_u8; 32].as_slice())
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO passkeys (space_id, credential_id, account_id, passkey, created_at, name) \
             VALUES ($1, $2, 'acc', '{}', 1, 'Key')",
        )
        .bind(space_uuid)
        .bind([8_u8; 32].as_slice())
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO proj_message_cursors \
             (space_id, chat_id, message_id, seq, at, author, text) \
             VALUES ($1, 'chat', 'msg', 1, 1, '{}', 'hi')",
        )
        .bind(space_uuid)
        .execute(&mut *tx)
        .await
        .unwrap();
    }

    #[test]
    fn contract_gate_tracks_space_and_host_independently() {
        let space = SCHEMA_VERSION;
        let host = HOST_SCHEMA_VERSION;
        let cases = [
            (
                "Space-only expanded",
                space - 1,
                Some(space - 1),
                host,
                Some(host),
                ContractState::Ready,
            ),
            (
                "Host-only expanded",
                space,
                Some(space),
                host - 1,
                Some(host - 1),
                ContractState::Ready,
            ),
            (
                "both expanded",
                space - 1,
                Some(space - 1),
                host - 1,
                Some(host - 1),
                ContractState::Ready,
            ),
            (
                "already contracted",
                space,
                Some(space),
                host,
                Some(host),
                ContractState::AlreadyContracted,
            ),
            (
                "current Space with an expanded minimum",
                space,
                Some(space - 1),
                host,
                Some(host),
                ContractState::NotExpanded,
            ),
            (
                "current Host with an expanded minimum",
                space - 1,
                Some(space - 1),
                host,
                Some(host - 1),
                ContractState::NotExpanded,
            ),
            (
                "Space expanded from N-2",
                space - 2,
                Some(space - 2),
                host,
                Some(host),
                ContractState::Ready,
            ),
            (
                "Host expanded from H-2",
                space,
                Some(space),
                host - 2,
                Some(host - 2),
                ContractState::Ready,
            ),
            (
                "Space too old",
                space - 3,
                Some(space - 3),
                host,
                Some(host),
                ContractState::TooOld,
            ),
            (
                "Host too old",
                space,
                Some(space),
                host - 3,
                Some(host - 3),
                ContractState::TooOld,
            ),
            (
                "Space minimum missing",
                space - 1,
                None,
                host,
                Some(host),
                ContractState::NotExpanded,
            ),
            (
                "Host minimum missing",
                space - 1,
                Some(space - 1),
                host - 1,
                None,
                ContractState::NotExpanded,
            ),
        ];
        for (name, space_version, space_minimum, host_version, host_minimum, expected) in cases {
            assert_eq!(
                contract_state(space_version, space_minimum, host_version, host_minimum),
                expected,
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn postgres_expand_refuses_host_ten() {
        let Some(url) = test_database_url() else {
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        for statement in [
            "UPDATE host_schema SET version = 10, min_reader_version = 10",
            "ALTER TABLE host_sessions DROP COLUMN passkey_id",
            "ALTER TABLE space_invitations DROP COLUMN label",
            "DROP INDEX host_accounts_username",
            "ALTER TABLE host_accounts DROP CONSTRAINT host_accounts_identifier",
            "ALTER TABLE host_accounts DROP COLUMN username",
            "ALTER TABLE host_accounts ALTER COLUMN email SET NOT NULL",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&admin)
                .await
                .unwrap();
        }
        let refused = verify_schema_versions(&runtime).await.unwrap_err();
        assert!(
            refused
                .to_string()
                .contains(&format!("older than {}", HOST_SCHEMA_VERSION - 2)),
            "{refused}"
        );

        let mut transaction = admin.begin().await.unwrap();
        let refused = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains(&format!(
                "Host {} through {}",
                HOST_SCHEMA_VERSION - 2,
                HOST_SCHEMA_VERSION
            )),
            "{refused}"
        );
        transaction.rollback().await.unwrap();
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn postgres_expand_refuses_host_fourteen_without_host_fifteen_objects() {
        let Some(url) = test_database_url() else {
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        for statement in [
            "ALTER TABLE host_spaces DROP COLUMN IF EXISTS compute_pool",
            "DROP TABLE IF EXISTS host_plugin_settings",
            "DROP TABLE IF EXISTS host_mcp_oauth_clients",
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

        let mut transaction = admin.begin().await.unwrap();
        let refused = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap_err();
        assert!(
            refused
                .to_string()
                .contains(&format!("upgrade through Host {}", HOST_SCHEMA_VERSION - 1)),
            "{refused}"
        );
        transaction.rollback().await.unwrap();
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn postgres_v40_expand_preserves_previously_expanded_v38() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL v38 rollout: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let space = neha::id::Id::new();
        let baseline = SCHEMA_VERSION - 2;

        for table in V40_TABLES {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table} CASCADE")))
                .execute(&admin)
                .await
                .unwrap();
        }
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, 'preserved', 'Preserved', 'owner', 'active', 0)",
        )
        .bind(space.to_string())
        .execute(&admin)
        .await
        .unwrap();
        sqlx::raw_sql(CREATE_RETIRED_TABLES_SQL)
            .execute(&admin)
            .await
            .unwrap();
        {
            let mut tx = admin.begin().await.unwrap();
            seed_retired_space_rows(&mut tx, space).await;
            tx.commit().await.unwrap();
        }
        sqlx::query(
            "INSERT INTO space_entities \
             (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
             VALUES ($1, 'user', 'preserved', 1, '{}', 7)",
        )
        .bind(*space.as_uuid())
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, 'min_reader_version', $2)",
        )
        .bind(*space.as_uuid())
        .bind(baseline.to_string())
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(baseline)
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
            .bind(HOST_SCHEMA_VERSION)
            .execute(&admin)
            .await
            .unwrap();

        let error = initialize(&admin).await.unwrap_err();
        assert!(
            error.to_string().contains("migrate-schema --expand"),
            "{error}"
        );
        let error = verify_schema_versions(&runtime).await.unwrap_err();
        assert!(
            error.to_string().contains("migrate-schema --expand"),
            "{error}"
        );

        let mut transaction = admin.begin().await.unwrap();
        let report = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(report.space_version, baseline);
        assert_eq!(report.space_min_reader_version, baseline);
        assert_eq!(report.host_version, HOST_SCHEMA_VERSION);
        assert_eq!(report.host_min_reader_version, HOST_SCHEMA_VERSION);
        assert_eq!(report.updated_spaces, 0);
        assert_eq!(
            read_version(&mut transaction, "neha_schema").await.unwrap(),
            (baseline, Some(baseline))
        );
        assert_eq!(
            read_version(&mut transaction, "host_schema").await.unwrap(),
            (HOST_SCHEMA_VERSION, Some(HOST_SCHEMA_VERSION))
        );
        let preserved_space: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM host_spaces WHERE id = $1 AND address = 'preserved'",
        )
        .bind(space.to_string())
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(preserved_space, 1, "expand replaced the existing Space");
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        for table in RETIRED_SPACE_TABLES {
            let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {table} WHERE space_id = $1"
            )))
            .bind(*space.as_uuid())
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
            assert_eq!(count, 1, "expand must preserve pre-contract {table} rows");
        }
        let entity: (String, i64) = sqlx::query_as(
            "SELECT data_json, updated_seq FROM space_entities \
             WHERE space_id = $1 AND kind = 'user' AND entity_id = 'preserved'",
        )
        .bind(*space.as_uuid())
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(entity, ("{}".to_owned(), 7));
        let minimum: String = sqlx::query_scalar(
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(*space.as_uuid())
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(
            minimum,
            baseline.to_string(),
            "expand rewrote the Space minimum reader"
        );
        for table in V40_TABLES {
            let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
            assert!(present, "expand did not create {table}");
        }
        transaction.commit().await.unwrap();

        initialize(&admin).await.unwrap();
        let mut connection = admin.acquire().await.unwrap();
        assert_eq!(
            read_version(&mut connection, "neha_schema").await.unwrap(),
            (baseline, Some(baseline)),
            "startup rebased an expanded v38 database"
        );
        assert_eq!(
            read_version(&mut connection, "host_schema").await.unwrap(),
            (HOST_SCHEMA_VERSION, Some(HOST_SCHEMA_VERSION))
        );
        drop(connection);
        verify_schema_versions(&admin).await.unwrap();

        // A current baseline is a version-preserving no-op as well.
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(SCHEMA_VERSION)
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE meta SET value = $2 WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(*space.as_uuid())
        .bind(SCHEMA_VERSION.to_string())
        .execute(&admin)
        .await
        .unwrap();
        let mut transaction = admin.begin().await.unwrap();
        let report = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(report.space_version, SCHEMA_VERSION);
        assert_eq!(report.space_min_reader_version, SCHEMA_VERSION);
        assert_eq!(report.updated_spaces, 0);
        transaction.commit().await.unwrap();
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn postgres_v43_expand_refuses_v40_and_installs_missing_objects_on_v41() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL v37/v38 expand: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let expanded = SCHEMA_VERSION - 2;

        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(SCHEMA_VERSION - 3)
            .execute(&admin)
            .await
            .unwrap();
        let refused = verify_schema_versions(&runtime).await.unwrap_err();
        assert!(
            refused
                .to_string()
                .contains(&format!("older than {}", SCHEMA_VERSION - 2)),
            "{refused}"
        );
        let mut transaction = admin.begin().await.unwrap();
        let refused = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains(&format!(
                "Space {} through {}",
                SCHEMA_VERSION - 2,
                SCHEMA_VERSION
            )),
            "{refused}"
        );
        transaction.rollback().await.unwrap();

        // The previous baseline is expanded with its own objects but predates
        // the schema 40 ledger.
        for table in V40_TABLES {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table} CASCADE")))
                .execute(&admin)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(expanded)
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
            .bind(HOST_SCHEMA_VERSION)
            .execute(&admin)
            .await
            .unwrap();

        let mut transaction = admin.begin().await.unwrap();
        let report = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(report.space_version, expanded);
        assert_eq!(report.space_min_reader_version, expanded);
        assert_eq!(report.updated_spaces, 0);
        for table in V40_TABLES {
            let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
            assert!(present, "expand did not install {table} on v41");
        }
        transaction.commit().await.unwrap();
        verify_schema_versions(&admin).await.unwrap();
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn postgres_v39_expand_and_contract_drop_retired_tables_and_advance_versions() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL schema rollout: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_SCHEMA_ROLLOUT_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            // Process-local environment avoids racing the other PostgreSQL
            // tests while exercising the configured runtime-role grant.
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "postgres_v39_expand_and_contract_drop_retired_tables_and_advance_versions",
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
                "schema rollout child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut connection = admin.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();

        // Start from a pre-contract v38 baseline carrying all retired Space tables.
        sqlx::raw_sql(CREATE_RETIRED_TABLES_SQL)
            .execute(&mut *transaction)
            .await
            .unwrap();
        for table in V37_TABLES
            .iter()
            .copied()
            .chain(V38_TABLES)
            .chain(V40_TABLES)
            .chain(V44_TABLES)
            .chain(V45_TABLES)
            .chain(["space_worker_cleanups"])
        {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP TABLE IF EXISTS {table} CASCADE"
            )))
            .execute(&mut *transaction)
            .await
            .unwrap();
        }
        sqlx::query(
            "UPDATE neha_schema \
             SET version = $1, min_reader_version = $1, event_guard_finalized = false",
        )
        .bind(SCHEMA_VERSION - 1)
        .execute(&mut *transaction)
        .await
        .unwrap();
        sqlx::query("UPDATE host_schema SET min_reader_version = $1")
            .bind(HOST_SCHEMA_VERSION)
            .execute(&mut *transaction)
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        let refused = initialize(&admin).await.unwrap_err();
        assert!(
            refused.to_string().contains("run migrate-schema --expand"),
            "{refused}"
        );
        assert_eq!(
            read_version(&mut connection, "neha_schema").await.unwrap(),
            (SCHEMA_VERSION - 1, Some(SCHEMA_VERSION - 1))
        );
        let refused = verify_schema_versions(&runtime).await.unwrap_err();
        assert!(
            refused.to_string().contains("run migrate-schema --expand"),
            "{refused}"
        );

        let mut transaction = admin.begin().await.unwrap();
        let unexpanded_contract = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap_err();
        assert!(
            unexpanded_contract
                .to_string()
                .contains("migrate-schema --expand"),
            "{unexpanded_contract}"
        );
        transaction.rollback().await.unwrap();

        let mut transaction = admin.begin().await.unwrap();
        sqlx::query("DROP TABLE IF EXISTS space_worker_cleanups")
            .execute(&mut *transaction)
            .await
            .unwrap();

        let first = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap();
        let cleanup_table: bool =
            sqlx::query_scalar("SELECT to_regclass('space_worker_cleanups') IS NOT NULL")
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
        assert!(
            cleanup_table,
            "expand did not create durable Worker cleanup intents"
        );
        let prefix_index: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'space_entities_entity_c'",
        )
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert!(prefix_index.contains("COLLATE \"C\""), "{prefix_index}");
        sqlx::query(
            "CREATE FUNCTION neha_assign_space_id() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN NEW.space_id = neha_current_space_id(); RETURN NEW; END $$",
        )
        .execute(&mut *transaction)
        .await
        .unwrap();
        for trigger_table in ["space_entities", "space_snapshots", "sessions"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "CREATE TRIGGER neha_assign_space_id BEFORE INSERT ON {trigger_table} \
                 FOR EACH ROW EXECUTE FUNCTION neha_assign_space_id()"
            )))
            .execute(&mut *transaction)
            .await
            .unwrap();
        }
        for table in SPACE_TABLES.iter().copied().chain(RETIRED_SPACE_TABLES) {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "REVOKE ALL ON TABLE {table} FROM neha_runtime"
            )))
            .execute(&mut *transaction)
            .await
            .unwrap();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE {table} DISABLE ROW LEVEL SECURITY"
            )))
            .execute(&mut *transaction)
            .await
            .unwrap();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP POLICY IF EXISTS neha_space_isolation ON {table}"
            )))
            .execute(&mut *transaction)
            .await
            .unwrap();
        }
        let second = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(first, second, "expand must be idempotent");
        assert_eq!(first.space_version, SCHEMA_VERSION - 1);
        assert_eq!(first.space_min_reader_version, SCHEMA_VERSION - 1);
        assert_eq!(first.host_version, HOST_SCHEMA_VERSION);
        assert_eq!(first.host_min_reader_version, HOST_SCHEMA_VERSION);
        assert_eq!(
            first.updated_spaces, 0,
            "expand must not rewrite Space metadata"
        );

        for table in SPACE_TABLES.iter().copied().chain(RETIRED_SPACE_TABLES) {
            let (enabled, forced): (bool, bool) = sqlx::query_as(
                "SELECT relrowsecurity, relforcerowsecurity FROM pg_class \
                 WHERE oid = to_regclass($1)",
            )
            .bind(table)
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
            assert!(
                enabled && forced,
                "{table} must have forced RLS after expand"
            );
            let policies: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM pg_policies \
                 WHERE schemaname = current_schema() AND tablename = $1 \
                 AND policyname = 'neha_space_isolation'",
            )
            .bind(table)
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
            assert_eq!(policies, 1, "{table} must have one isolation policy");
            let stale_triggers: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM pg_trigger \
                 WHERE tgrelid = to_regclass($1) AND tgname = 'neha_assign_space_id'",
            )
            .bind(table)
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
            assert_eq!(stale_triggers, 0, "{table} kept a stale assignment trigger");
        }
        for table in V37_TABLES
            .into_iter()
            .chain(V38_TABLES)
            .chain(V40_TABLES)
            .chain(V44_TABLES)
            .chain(V45_TABLES)
        {
            let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
            assert!(present, "expand did not create {table}");
        }
        let pg_fts: bool = sqlx::query_scalar("SELECT to_regclass('proj_messages_fts') IS NULL")
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
        assert!(pg_fts, "PostgreSQL must not create the SQLite FTS table");
        let assignment_function: bool =
            sqlx::query_scalar("SELECT to_regprocedure('neha_assign_space_id()') IS NULL")
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
        assert!(
            assignment_function,
            "expand kept the stale assignment function"
        );
        transaction.commit().await.unwrap();

        for table in SPACE_TABLES.iter().copied().chain(RETIRED_SPACE_TABLES) {
            let (select, insert, update, delete): (bool, bool, bool, bool) = sqlx::query_as(
                "SELECT has_table_privilege('neha_runtime', $1, 'SELECT'), \
                 has_table_privilege('neha_runtime', $1, 'INSERT'), \
                 has_table_privilege('neha_runtime', $1, 'UPDATE'), \
                 has_table_privilege('neha_runtime', $1, 'DELETE')",
            )
            .bind(table)
            .fetch_one(&*runtime)
            .await
            .unwrap();
            assert!(
                select && insert && update && delete,
                "expand did not preserve the N-1 runtime grants on {table}"
            );
            let count: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(&*runtime)
                    .await
                    .unwrap();
            assert_eq!(count, 0, "runtime role saw rows in RLS-scoped {table}");
        }

        // Verify pre-contract credential invalidation clears both live and retired credential tables.
        let pre_contract_restored = neha::id::Id::new();
        {
            let mut tx = admin.begin().await.unwrap();
            seed_retired_space_rows(&mut tx, pre_contract_restored).await;
            sqlx::query(
                "INSERT INTO computer_tokens (space_id, token_hash, computer_id, created_at) \
                 VALUES ($1, $2, 'comp', 1)",
            )
            .bind(*pre_contract_restored.as_uuid())
            .bind([9_u8; 32].as_slice())
            .execute(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        {
            let mut tx = runtime.begin().await.unwrap();
            neha_space::test_support::postgres::invalidate_restored_credentials_in_for_test(
                &mut tx,
                pre_contract_restored,
            )
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        {
            let mut tx = admin.begin().await.unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(pre_contract_restored.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            for table in [
                "computer_tokens",
                "sessions",
                "device_logins",
                "invitations",
                "invitation_notices",
                "tokens",
            ] {
                let remaining: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT COUNT(*) FROM {table} WHERE space_id = $1"
                )))
                .bind(*pre_contract_restored.as_uuid())
                .fetch_one(&mut *tx)
                .await
                .unwrap();
                assert_eq!(
                    remaining, 0,
                    "pre-contract credential invalidation must clear {table}"
                );
            }
            tx.commit().await.unwrap();
        }

        // Verify pre-contract cold-Space purge clears all 8 retired Space tables.
        let pre_contract_purged = neha::id::Id::new();
        {
            let mut tx = admin.begin().await.unwrap();
            seed_retired_space_rows(&mut tx, pre_contract_purged).await;
            tx.commit().await.unwrap();
        }
        purge(&runtime, pre_contract_purged).await.unwrap();
        {
            let mut tx = admin.begin().await.unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(pre_contract_purged.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            for table in RETIRED_SPACE_TABLES {
                let remaining: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT COUNT(*) FROM {table} WHERE space_id = $1"
                )))
                .bind(*pre_contract_purged.as_uuid())
                .fetch_one(&mut *tx)
                .await
                .unwrap();
                assert_eq!(
                    remaining, 0,
                    "pre-contract purge must delete retired {table} rows"
                );
            }
            tx.commit().await.unwrap();
        }

        let space = neha::id::Id::new();
        let mut transaction = admin.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, 'contracted', 'Contracted', 'owner', 'active', 0)",
        )
        .bind(space.to_string())
        .execute(&mut *transaction)
        .await
        .unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, 'min_reader_version', $2)",
        )
        .bind(*space.as_uuid())
        .bind((SCHEMA_VERSION - 1).to_string())
        .execute(&mut *transaction)
        .await
        .unwrap();
        // An active N-1 pod blocks contract and leaves versions and all retired tables intact.
        let old_pod = uuid::Uuid::new_v4();
        sqlx::query(
            "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining, app_version) \
             VALUES ($1, '10.0.0.2:8080', now(), false, '0.0.0-old')",
        )
        .bind(old_pod)
        .execute(&mut *transaction)
        .await
        .unwrap();
        let blocked = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap_err();
        assert!(matches!(
            blocked,
            PostgresError::Config(ref message)
                if message.contains("active N-1 Cluster Pods still heartbeat")
        ));
        assert_eq!(
            read_version(&mut transaction, "neha_schema").await.unwrap(),
            (SCHEMA_VERSION - 1, Some(SCHEMA_VERSION - 1))
        );
        for table in RETIRED_SPACE_TABLES {
            let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
            assert!(present, "refused contract must keep {table}");
        }

        // Once N-1 pods drain and expire, contract drops all 8 retired Space tables,
        // advances versions, aligns per-Space meta, and is idempotent.
        sqlx::query("DELETE FROM cluster_nodes WHERE pod_id = $1")
            .bind(old_pod)
            .execute(&mut *transaction)
            .await
            .unwrap();
        let contracted = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap();
        assert_eq!(contracted.space_version, SCHEMA_VERSION);
        assert_eq!(contracted.space_min_reader_version, SCHEMA_VERSION);
        assert_eq!(contracted.host_version, HOST_SCHEMA_VERSION);
        assert_eq!(contracted.host_min_reader_version, HOST_SCHEMA_VERSION);
        assert_eq!(contracted.updated_spaces, 1);
        assert_eq!(
            read_version(&mut transaction, "neha_schema").await.unwrap(),
            (SCHEMA_VERSION, Some(SCHEMA_VERSION))
        );
        assert_eq!(
            read_version(&mut transaction, "host_schema").await.unwrap(),
            (HOST_SCHEMA_VERSION, Some(HOST_SCHEMA_VERSION))
        );
        for table in RETIRED_SPACE_TABLES {
            let dropped: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NULL")
                .bind(table)
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
            assert!(dropped, "contract must drop {table}");
        }
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        let aligned: String = sqlx::query_scalar(
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(*space.as_uuid())
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(aligned, SCHEMA_VERSION.to_string());
        let repeated = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap();
        assert_eq!(repeated, contracted, "contract must be idempotent");

        // On an already-contracted 39/39 + 13/13 database:
        // 1) Any lingering retired tables are dropped idempotently.
        sqlx::raw_sql(CREATE_RETIRED_TABLES_SQL)
            .execute(&mut *transaction)
            .await
            .unwrap();
        let cleaned = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap();
        assert_eq!(cleaned, contracted);
        for table in RETIRED_SPACE_TABLES {
            let dropped: bool = !super::table_exists(&mut transaction, table).await.unwrap();
            assert!(
                dropped,
                "already-contracted --contract must drop lingering {table}"
            );
        }
        // 2) Missing required objects are refused even at 39/39 + 13/13.
        sqlx::query("SAVEPOINT missing_object_check")
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("DROP TABLE proj_file_scopes")
            .execute(&mut *transaction)
            .await
            .unwrap();
        let incomplete_contract = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap_err();
        assert!(
            incomplete_contract
                .to_string()
                .contains("migrate-schema --expand"),
            "{incomplete_contract}"
        );
        sqlx::query("ROLLBACK TO SAVEPOINT missing_object_check")
            .execute(&mut *transaction)
            .await
            .unwrap();

        // 2b) A missing schema 14 Host object is refused before any change.
        sqlx::query("SAVEPOINT missing_v14_object_check")
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE space_invitations DROP COLUMN declined_at")
            .execute(&mut *transaction)
            .await
            .unwrap();
        let incomplete_host_contract = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap_err();
        assert!(
            incomplete_host_contract
                .to_string()
                .contains("migrate-schema --expand"),
            "{incomplete_host_contract}"
        );
        sqlx::query("ROLLBACK TO SAVEPOINT missing_v14_object_check")
            .execute(&mut *transaction)
            .await
            .unwrap();

        // 2c) A missing schema 15 Host object is refused before any change.
        sqlx::query("SAVEPOINT missing_v15_object_check")
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE host_spaces DROP COLUMN compute_pool")
            .execute(&mut *transaction)
            .await
            .unwrap();
        let incomplete_host_pool_contract = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap_err();
        assert!(
            incomplete_host_pool_contract
                .to_string()
                .contains("migrate-schema --expand"),
            "{incomplete_host_pool_contract}"
        );
        sqlx::query("ROLLBACK TO SAVEPOINT missing_v15_object_check")
            .execute(&mut *transaction)
            .await
            .unwrap();

        // 2d) A missing schema 16 Host object is refused before any change.
        sqlx::query("SAVEPOINT missing_v16_object_check")
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("DROP TABLE host_plugin_settings")
            .execute(&mut *transaction)
            .await
            .unwrap();
        let incomplete_host_plugins_contract = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap_err();
        assert!(
            incomplete_host_plugins_contract
                .to_string()
                .contains("migrate-schema --expand"),
            "{incomplete_host_plugins_contract}"
        );
        sqlx::query("ROLLBACK TO SAVEPOINT missing_v16_object_check")
            .execute(&mut *transaction)
            .await
            .unwrap();

        // 3) A contract without the event-delete guard is refused before any
        //    schema change instead of failing on a raw missing function.
        sqlx::query("SAVEPOINT missing_guard_check")
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("DROP FUNCTION neha_purge_space_events(UUID)")
            .execute(&mut *transaction)
            .await
            .unwrap();
        let guardless_contract = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap_err();
        assert!(
            guardless_contract
                .to_string()
                .contains("neha_purge_space_events")
                && guardless_contract
                    .to_string()
                    .contains("migrate-schema --expand"),
            "{guardless_contract}"
        );
        sqlx::query("ROLLBACK TO SAVEPOINT missing_guard_check")
            .execute(&mut *transaction)
            .await
            .unwrap();

        // 4) A SECURITY INVOKER guard is not acceptable either.
        sqlx::query("SAVEPOINT invoker_guard_check")
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query(
            "CREATE OR REPLACE FUNCTION neha_purge_space_events(target_space UUID) \
             RETURNS BIGINT LANGUAGE sql AS 'SELECT 0'",
        )
        .execute(&mut *transaction)
        .await
        .unwrap();
        let invoker_contract = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap_err();
        assert!(
            invoker_contract.to_string().contains("SECURITY DEFINER")
                && invoker_contract
                    .to_string()
                    .contains("migrate-schema --expand"),
            "{invoker_contract}"
        );
        sqlx::query("ROLLBACK TO SAVEPOINT invoker_guard_check")
            .execute(&mut *transaction)
            .await
            .unwrap();

        // Put one synthetic row in every new table so purge proves that the
        // shared catalog, not only the legacy tables, is fully cleared.
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        for table in V37_TABLES.into_iter().chain(V38_TABLES) {
            let columns: Vec<(String, String)> = sqlx::query_as(
                "SELECT column_name, data_type FROM information_schema.columns \
                 WHERE table_schema = current_schema() AND table_name = $1 \
                 AND column_name <> 'space_id' ORDER BY ordinal_position",
            )
            .bind(table)
            .fetch_all(&mut *transaction)
            .await
            .unwrap();
            let names = columns
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let values = columns
                .iter()
                .map(|(_, data_type)| match data_type.as_str() {
                    "text" => "'x'",
                    "bigint" | "integer" => "1",
                    "bytea" => "'\\x00'",
                    other => panic!("unsupported rollout migration type {other}"),
                })
                .collect::<Vec<_>>()
                .join(", ");
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "INSERT INTO {table} (space_id, {names}) VALUES ($1, {values})"
            )))
            .bind(*space.as_uuid())
            .execute(&mut *transaction)
            .await
            .unwrap();
        }
        transaction.commit().await.unwrap();

        let wrong_space = neha::id::Id::new();
        let mut transaction = runtime.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(wrong_space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        let visible: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_entities")
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
        assert_eq!(
            visible, 0,
            "a wrong Space scope saw another Space's entities"
        );
        let refused = sqlx::query(
            "INSERT INTO space_entities (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
             VALUES ($1, 'user', 'wrong-scope', 1, '{}', 1)",
        )
        .bind(*space.as_uuid())
        .execute(&mut *transaction)
        .await
        .unwrap_err();
        assert_eq!(
            refused.as_database_error().unwrap().code().as_deref(),
            Some("42501"),
            "RLS must reject a row for a different Space"
        );
        transaction.rollback().await.unwrap();

        purge(&admin, space).await.unwrap();
        for table in V37_TABLES.into_iter().chain(V38_TABLES) {
            let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {table} WHERE space_id = $1"
            )))
            .bind(*space.as_uuid())
            .fetch_one(&admin)
            .await
            .unwrap();
            assert_eq!(count, 0, "purge left rows in {table}");
        }
        let tombstone: (i64, bool) =
            sqlx::query_as("SELECT fencing_token, draining FROM space_leases WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_one(&admin)
                .await
                .unwrap();
        assert_eq!(tombstone, (1, true), "purge keeps the fencing tombstone");
        drop(connection);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn postgres_event_delete_guard_defers_revocation_until_contract() {
        let Some(url) = test_database_url() else {
            eprintln!(
                "skipping PostgreSQL event-delete rollout: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_EVENT_DELETE_ROLLOUT_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            // The configured runtime role is production owner configuration;
            // run the rollout in a child so the environment is process-local.
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "postgres_event_delete_guard_defers_revocation_until_contract",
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
                "event-delete rollout child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();

        // Simulate a real N-1 schema 39 database: the old binary shares this
        // physical version, has no guard, no finalization marker, and restores
        // the prior direct event grant.
        sqlx::query("DROP FUNCTION neha_purge_space_events(UUID)")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE neha_schema DROP COLUMN event_guard_finalized")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("GRANT UPDATE, DELETE ON events TO neha_runtime")
            .execute(&admin)
            .await
            .unwrap();

        // New-build startup convergence on the shared 39 baseline must also
        // keep the N-1 direct grant; only the marker may finalize.
        initialize(&admin).await.unwrap();
        let finalized: bool = sqlx::query_scalar("SELECT event_guard_finalized FROM neha_schema")
            .fetch_one(&admin)
            .await
            .unwrap();
        assert!(!finalized, "startup convergence marked the shared 39 final");
        let mut transaction = runtime.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(neha::id::Id::new().to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("DELETE FROM events WHERE space_id = $1")
            .bind(uuid::Uuid::nil())
            .execute(&mut *transaction)
            .await
            .expect("startup convergence must keep the N-1 direct event delete");
        transaction.rollback().await.unwrap();

        // New --expand on the shared 39 baseline keeps the N-1 direct grant.
        let mut transaction = admin.begin().await.unwrap();
        apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let mut connection = admin.acquire().await.unwrap();
        assert_eq!(
            read_version(&mut connection, "neha_schema").await.unwrap(),
            (SCHEMA_VERSION, Some(SCHEMA_VERSION)),
            "expand advanced the shared schema 39 baseline"
        );
        drop(connection);
        let finalized: bool = sqlx::query_scalar("SELECT event_guard_finalized FROM neha_schema")
            .fetch_one(&admin)
            .await
            .unwrap();
        assert!(!finalized, "expand must not mark the shared 39 final");

        // Even though the physical version is 39, an unfinalized record still
        // refuses contract while a real N-1 Pod heartbeats.
        let old_pod = uuid::Uuid::new_v4();
        sqlx::query(
            "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining, app_version) \
             VALUES ($1, '10.0.0.9:8080', now(), false, '0.0.0-old')",
        )
        .bind(old_pod)
        .execute(&admin)
        .await
        .unwrap();
        let mut transaction = admin.begin().await.unwrap();
        let refused = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap_err();
        transaction.rollback().await.unwrap();
        assert!(
            refused
                .to_string()
                .contains("active N-1 Cluster Pods still heartbeat"),
            "{refused}"
        );
        let finalized: bool = sqlx::query_scalar("SELECT event_guard_finalized FROM neha_schema")
            .fetch_one(&admin)
            .await
            .unwrap();
        assert!(!finalized, "refused contract marked the shared 39 final");
        sqlx::query("DELETE FROM cluster_nodes WHERE pod_id = $1")
            .bind(old_pod)
            .execute(&admin)
            .await
            .unwrap();

        // An N-1 binary still purges an expired Space with a direct DELETE.
        let space = neha::id::Id::new();
        sqlx::query(
            "INSERT INTO events \
             (space_id, seq, kind, class, version, at, author, command, data) \
             VALUES ($1, 1, 'x', 'presentation', 1, 0, '{}', NULL, '{}')",
        )
        .bind(*space.as_uuid())
        .execute(&admin)
        .await
        .unwrap();
        let mut transaction = runtime.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        let deleted = sqlx::query("DELETE FROM events WHERE space_id = $1")
            .bind(*space.as_uuid())
            .execute(&mut *transaction)
            .await
            .expect("expand must keep the N-1 direct event-delete purge working");
        assert_eq!(deleted.rows_affected(), 1);
        transaction.commit().await.unwrap();

        // Contract on the same 39 baseline finalizes and revokes the grant.
        let mut transaction = admin.begin().await.unwrap();
        let contracted = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        assert_eq!(contracted.space_version, SCHEMA_VERSION);
        assert_eq!(contracted.space_min_reader_version, SCHEMA_VERSION);
        assert_eq!(contracted.host_version, HOST_SCHEMA_VERSION);
        assert_eq!(contracted.host_min_reader_version, HOST_SCHEMA_VERSION);
        let finalized: bool = sqlx::query_scalar("SELECT event_guard_finalized FROM neha_schema")
            .fetch_one(&admin)
            .await
            .unwrap();
        assert!(finalized, "contract must record finalization durably");
        verify_schema_versions(&runtime).await.unwrap();

        // A repeated expand on the finalized shared 39 baseline must not reopen
        // the direct event grant.
        let mut transaction = admin.begin().await.unwrap();
        apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        // Contract tightens the ACL: a direct DELETE is denied.
        sqlx::query(
            "INSERT INTO events \
             (space_id, seq, kind, class, version, at, author, command, data) \
             VALUES ($1, 2, 'x', 'presentation', 1, 0, '{}', NULL, '{}')",
        )
        .bind(*space.as_uuid())
        .execute(&admin)
        .await
        .unwrap();
        let mut transaction = runtime.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        let refused = sqlx::query("DELETE FROM events WHERE space_id = $1")
            .bind(*space.as_uuid())
            .execute(&mut *transaction)
            .await
            .unwrap_err();
        assert_eq!(
            refused.as_database_error().unwrap().code().as_deref(),
            Some("42501"),
            "contract must revoke the runtime's direct event delete: {refused}"
        );
        transaction.rollback().await.unwrap();

        // The SECURITY DEFINER guard remains the supported purge path.
        let mut transaction = runtime.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("SELECT set_config('neha.migration_resume', 'events', true)")
            .execute(&mut *transaction)
            .await
            .unwrap();
        let deleted: i64 = sqlx::query_scalar("SELECT neha_purge_space_events($1::uuid)")
            .bind(*space.as_uuid())
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
        assert_eq!(deleted, 1);
        transaction.commit().await.unwrap();
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn postgres_contract_requires_the_runtime_role_before_finalizing() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL contract-role test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_CONTRACT_NO_ROLE_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "postgres_contract_requires_the_runtime_role_before_finalizing",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", &url)
                .env_remove("NEHA_PG_RUNTIME_ROLE")
                .env_remove("NEHA_PG_GATEWAY_ROLE")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "contract-role child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        // Simulate an expanded N-1 Space and Host record with no guard, no
        // finalization marker, and the prior runtime event grant.
        sqlx::query("DROP FUNCTION neha_purge_space_events(UUID)")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE neha_schema DROP COLUMN event_guard_finalized")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(SCHEMA_VERSION - 1)
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
            .bind(HOST_SCHEMA_VERSION - 1)
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("GRANT UPDATE, DELETE ON events TO neha_runtime")
            .execute(&admin)
            .await
            .unwrap();

        let mut transaction = admin.begin().await.unwrap();
        let refused = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap_err();
        transaction.rollback().await.unwrap();
        assert!(
            refused.to_string().contains("NEHA_PG_RUNTIME_ROLE"),
            "{refused}"
        );

        // The refusal changed neither the version nor the runtime grant and
        // did not record finalization.
        let mut connection = admin.acquire().await.unwrap();
        assert_eq!(
            read_version(&mut connection, "neha_schema").await.unwrap(),
            (SCHEMA_VERSION - 1, Some(SCHEMA_VERSION - 1))
        );
        assert_eq!(
            read_version(&mut connection, "host_schema").await.unwrap(),
            (HOST_SCHEMA_VERSION - 1, Some(HOST_SCHEMA_VERSION - 1))
        );
        drop(connection);
        let (update, delete): (bool, bool) = sqlx::query_as(
            "SELECT has_table_privilege('neha_runtime', 'events', 'UPDATE'), \
                    has_table_privilege('neha_runtime', 'events', 'DELETE')",
        )
        .fetch_one(&*runtime)
        .await
        .unwrap();
        assert!(
            update && delete,
            "refused contract changed the runtime's event grant"
        );
        let marker: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = 'neha_schema' \
               AND column_name = 'event_guard_finalized')",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(!marker, "refused contract wrote the finalization marker");
        let guard: bool = sqlx::query_scalar(
            "SELECT to_regprocedure('neha_purge_space_events(uuid)') IS NOT NULL",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(!guard, "refused contract created the event-delete guard");
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn postgres_migrate_schema_builds_concurrent_indexes_recovers_invalid_and_drops_retired()
    {
        let Some(url) = test_database_url() else {
            eprintln!(
                "skipping PostgreSQL concurrent-index migrate-schema test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_MIGRATE_CONCURRENT_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "postgres_migrate_schema_builds_concurrent_indexes_recovers_invalid_and_drops_retired",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", &url)
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "concurrent-index migrate-schema child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let space = neha::id::Id::new();
        let run_id = neha::id::Id::new().to_string();

        // 1. Drop one GIN index and create a genuine `indisvalid = false`
        // `proj_approvals_run` index by triggering a deterministic unique
        // violation during `CREATE UNIQUE INDEX CONCURRENTLY`.
        sqlx::query("DROP INDEX IF EXISTS proj_messages_text_trgm")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX IF EXISTS proj_approvals_run")
            .execute(&admin)
            .await
            .unwrap();
        for approval_id in [neha::id::Id::new(), neha::id::Id::new()] {
            sqlx::query(
                "INSERT INTO proj_approvals \
                 (space_id, approval_id, run_id, chat_id, bot_id, action_id, tool, \
                  summary, reason, expired, seq, handoff, card_json) \
                 VALUES ($1, $2, $3, 'ch', 'b', 'a', 'shell', '', 'policy', 0, 1, 0, '{}')",
            )
            .bind(*space.as_uuid())
            .bind(approval_id.to_string())
            .bind(&run_id)
            .execute(&admin)
            .await
            .unwrap();
        }
        let invalid_err = sqlx::query(
            "CREATE UNIQUE INDEX CONCURRENTLY proj_approvals_run \
             ON proj_approvals(space_id, run_id)",
        )
        .execute(&admin)
        .await
        .unwrap_err();
        assert_eq!(
            invalid_err.as_database_error().unwrap().code().as_deref(),
            Some("23505"),
            "expected deterministic duplicate-key failure leaving an INVALID index: {invalid_err}"
        );
        let before_valid: bool = sqlx::query_scalar(
            "SELECT i.indisvalid \
             FROM pg_index i \
             JOIN pg_class c ON c.oid = i.indexrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND c.relname = 'proj_approvals_run'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(
            !before_valid,
            "failed CONCURRENTLY build must leave proj_approvals_run indisvalid = false"
        );
        // Recreate retired legacy `events_command` and `proj_runs_standing_seq`
        // to prove Contract drops both concurrently, and plant a pre-expand Bot
        // message with `bot_id IS NULL` to prove Expand backfills it.
        sqlx::query("CREATE INDEX IF NOT EXISTS events_command ON events(space_id, command)")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS proj_runs_standing_seq \
             ON proj_runs(space_id, standing_work_id, seq DESC)",
        )
        .execute(&admin)
        .await
        .unwrap();
        let backfill_space = neha::id::Id::new();
        {
            let mut tx = admin.begin().await.unwrap();
            sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 1)")
                .bind(*backfill_space.as_uuid())
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(backfill_space.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO proj_messages \
                 (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted, bot_id) \
                 VALUES ($1, 'm-pre-expand', 'chat', '{\"kind\":\"bot\",\"id\":\"bot-1\"}', 'hi', 'hi', 1, 1, '[]', '[]', 0, 0, NULL)",
            )
            .bind(*backfill_space.as_uuid())
            .execute(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        // 2. Run full Expand on an autocommit connection: recovers INVALID
        // index, builds missing GIN index, backfills `proj_messages.bot_id`,
        // and releases session advisory lock.
        let mut conn = admin.acquire().await.unwrap();
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        for index in [
            "proj_approvals_run",
            "proj_runs_chat_thread_seq",
            "proj_runs_subagent_parent",
            "proj_messages_text_trgm",
            "proj_files_name_trgm",
            "proj_file_scopes_name_trgm",
            "proj_standing_firings_admitted",
        ] {
            let valid: Option<bool> = sqlx::query_scalar(
                "SELECT i.indisvalid \
                 FROM pg_index i \
                 JOIN pg_class c ON c.oid = i.indexrelid \
                 JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = current_schema() AND c.relname = $1",
            )
            .bind(index)
            .fetch_optional(&mut *conn)
            .await
            .unwrap();
            assert_eq!(
                valid,
                Some(true),
                "{index} must exist and be indisvalid = true after migrate-schema expand"
            );
        }
        // Verify expand backfilled the pre-existing Bot message, then plant a
        // post-expand N-1 delta Bot message (`bot_id IS NULL`) to prove Contract
        // finishes the delta backfill before raising `min_reader_version`.
        {
            let mut tx = admin.begin().await.unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(backfill_space.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            let pre_expand_bot: Option<String> = sqlx::query_scalar(
                "SELECT bot_id FROM proj_messages WHERE space_id = $1 AND message_id = 'm-pre-expand'",
            )
            .bind(*backfill_space.as_uuid())
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            assert_eq!(pre_expand_bot.as_deref(), Some("bot-1"));
            sqlx::query(
                "INSERT INTO proj_messages \
                 (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted, bot_id) \
                 VALUES ($1, 'm-n1-delta', 'chat', '{\"kind\":\"bot\",\"id\":\"bot-2\"}', 'hi', 'hi', 2, 2, '[]', '[]', 0, 0, NULL)",
            )
            .bind(*backfill_space.as_uuid())
            .execute(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        // Verify session advisory lock `734_220_002` was cleanly released by
        // trying to acquire it from a separate connection.
        let mut peer = admin.acquire().await.unwrap();
        let locked_by_peer: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_lock($1, hashtext(current_schema()))")
                .bind(734_220_002_i32)
                .fetch_one(&mut *peer)
                .await
                .unwrap();
        assert!(
            locked_by_peer,
            "session advisory lock 734_220_002 must be released after expand"
        );
        sqlx::query("SELECT pg_advisory_unlock($1, hashtext(current_schema()))")
            .bind(734_220_002_i32)
            .execute(&mut *peer)
            .await
            .unwrap();
        drop(peer);

        // 3. Run full Contract on an autocommit connection: finishes delta
        // `proj_messages.bot_id` backfill, drops retired `events_command` and
        // `proj_runs_standing_seq` concurrently, and releases advisory lock.
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap();
        {
            let mut tx = admin.begin().await.unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(backfill_space.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            let delta_bot: Option<String> = sqlx::query_scalar(
                "SELECT bot_id FROM proj_messages WHERE space_id = $1 AND message_id = 'm-n1-delta'",
            )
            .bind(*backfill_space.as_uuid())
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            assert_eq!(delta_bot.as_deref(), Some("bot-2"));
            tx.commit().await.unwrap();
        }
        for retired in ["events_command", "proj_runs_standing_seq"] {
            let retired_exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_indexes \
                 WHERE schemaname = current_schema() AND indexname = $1)",
            )
            .bind(retired)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
            assert!(
                !retired_exists,
                "retired {retired} index must be dropped concurrently"
            );
        }
        let mut peer = admin.acquire().await.unwrap();
        let locked_after_contract: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_lock($1, hashtext(current_schema()))")
                .bind(734_220_002_i32)
                .fetch_one(&mut *peer)
                .await
                .unwrap();
        assert!(
            locked_after_contract,
            "session advisory lock 734_220_002 must be released after contract"
        );
        sqlx::query("SELECT pg_advisory_unlock($1, hashtext(current_schema()))")
            .bind(734_220_002_i32)
            .execute(&mut *peer)
            .await
            .unwrap();
        drop(peer);

        // 4. Verify `DROP INDEX CONCURRENTLY` is schema-qualified and does not
        // fall through `search_path` to drop a decoy `events_command` in a
        // later schema on `search_path`.
        let decoy_schema = format!("neha_decoy_{}", uuid::Uuid::new_v4().simple());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE SCHEMA {decoy_schema};\n\
             CREATE TABLE {decoy_schema}.events (space_id UUID NOT NULL, command TEXT);\n\
             CREATE INDEX events_command ON {decoy_schema}.events(space_id, command);\n"
        )))
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "SET search_path TO {schema}, {decoy_schema}, public"
        )))
        .execute(&mut *conn)
        .await
        .unwrap();
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap();
        let decoy_preserved: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pg_indexes \
             WHERE schemaname = $1 AND indexname = 'events_command')",
        )
        .bind(&decoy_schema)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert!(
            decoy_preserved,
            "contracting a schema without events_command must not fall through search_path to drop another schema's index"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "SET search_path TO {schema}, public;\nDROP SCHEMA {decoy_schema} CASCADE;\n"
        )))
        .execute(&mut *conn)
        .await
        .unwrap();

        // 5. Verify session advisory lock `734_220_002` is still released when
        // `apply()` returns an error (explicit rollback before unlock).
        sqlx::query("UPDATE neha_schema SET version = $1")
            .bind(SCHEMA_VERSION - 3)
            .execute(&mut *conn)
            .await
            .unwrap();
        let failed = super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap_err();
        assert!(
            matches!(failed, PostgresError::Config(_))
                && failed.to_string().contains("contract requires"),
            "expected TooOld Config error: {failed}"
        );
        let mut peer = admin.acquire().await.unwrap();
        let locked_after_error: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_lock($1, hashtext(current_schema()))")
                .bind(734_220_002_i32)
                .fetch_one(&mut *peer)
                .await
                .unwrap();
        assert!(
            locked_after_error,
            "session advisory lock 734_220_002 must be released after apply() error"
        );
        sqlx::query("SELECT pg_advisory_unlock($1, hashtext(current_schema()))")
            .bind(734_220_002_i32)
            .execute(&mut *peer)
            .await
            .unwrap();
        drop(peer);
        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn v50_expand_backfill_and_contract_drain_retired_space_entities_under_rls() {
        use neha::id::Id;
        use serde_json::json;

        let Some(url) = test_database_url() else {
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_MIGRATE_V50_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "v50_expand_backfill_and_contract_drain_retired_space_entities_under_rls",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", &url)
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "v50 migrate-schema child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();

        // Starting from the oldest supported schema 50 baseline (`50/50`) with
        // native rows already in `memories`/`vault_requests`/`vault_uses` plus
        // straggler retired v50 rows left in `space_entities`, `--expand` must
        // restore missing v50 indexes and preserve native rows without
        // clobbering them from `space_entities`, and `--contract` must drain
        // every retired v50 row under RLS while keeping 100% of canonical rows.
        let space = Id::new();
        let owner = Id::new();
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let mem1 = Id::new();
        let mem2 = Id::new();
        let req1 = Id::new();
        let entry1 = Id::new();

        for idx in [
            "proj_tasks_group_thread",
            "proj_tasks_bound",
            "proj_tasks_assignee",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX IF EXISTS {idx}")))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = 50, min_reader_version = 50")
            .execute(&mut *conn)
            .await
            .unwrap();

        let mem_json = |id: Id, text: &str, seq: i64| {
            json!({
                "entity": "memory",
                "memory": id,
                "bot": bot,
                "kind": "note",
                "scope": "owner",
                "scope_id": null,
                "author": bot,
                "author_bot": true,
                "acting": owner,
                "source": run,
                "source_kind": "run",
                "text": text,
                "at": neha::time::Timestamp::from_microseconds(1_000_000).unwrap(),
                "seq": neha::seq::Seq::from_i64(seq).unwrap(),
                "superseded": false,
                "superseded_by": null,
                "ordinal": 0,
            })
            .to_string()
        };
        let req_json = json!({
            "entity": "vault_request",
            "request": req1,
            "run": run,
            "chat": chat,
            "bot": bot,
            "acting": owner,
            "step": 1,
            "index": 0,
            "call": "c1",
            "kind": "secret",
            "name": "k1",
            "label": "K1",
            "purpose": "p",
            "replace": null,
            "template": null,
            "schema": null,
            "defaults": null,
            "ephemeral_only": false,
            "granted_entry": null,
            "granted_persistent": false,
            "saved": false,
            "declined": false,
            "expired": false,
            "answered": false,
            "expires_at": null,
            "seq": neha::seq::Seq::from_i64(4).unwrap(),
        })
        .to_string();
        let use_json = json!({
            "entity": "vault_use",
            "entry": entry1,
            "computer": computer,
        })
        .to_string();

        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 5)")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO meta (space_id, key, value) VALUES ($1, 'projection_seq', '5')",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO memories \
                 (space_id, memory_id, bot_id, kind, scope, scope_id, author_id, author_bot, \
                  acting_id, source_id, source_kind, text, at, seq, superseded, superseded_by) \
                 VALUES ($1, $2, $3, 'note', 'owner', NULL, $3, 1, $4, $5, 'run', \
                         'native 50 memory', 1000000, 3, 0, NULL)",
            )
            .bind(*space.as_uuid())
            .bind(mem1.to_string())
            .bind(bot.to_string())
            .bind(owner.to_string())
            .bind(run.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO vault_requests \
                 (space_id, request_id, run_id, chat_id, bot_id, acting_id, step, call_index, \
                  call_id, kind, name, label, purpose, replace_id, template, schema_json, \
                  defaults_json, ephemeral_only, granted_entry_id, granted_persistent, saved, \
                  declined, expired, answered, expires_at, seq) \
                 VALUES ($1, $2, $3, $4, $5, $6, 1, 0, 'c1', 'secret', 'k1', 'K1', 'p', \
                         NULL, NULL, NULL, NULL, 0, NULL, 0, 0, 0, 0, 0, NULL, 4)",
            )
            .bind(*space.as_uuid())
            .bind(req1.to_string())
            .bind(run.to_string())
            .bind(chat.to_string())
            .bind(bot.to_string())
            .bind(owner.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO vault_uses (space_id, entry_id, computer_id) VALUES ($1, $2, $3)",
            )
            .bind(*space.as_uuid())
            .bind(entry1.to_string())
            .bind(computer.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO space_entities (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
                 VALUES ($1, 'memory', $2, 1, $3, 3), \
                        ($1, 'vault_request', $4, 1, $5, 4), \
                        ($1, 'vault_use', $6, 1, $7, 5)",
            )
            .bind(*space.as_uuid())
            .bind(mem1.to_string())
            .bind(mem_json(mem1, "stale straggler memory", 3))
            .bind(req1.to_string())
            .bind(&req_json)
            .bind(format!("{entry1}:{computer}"))
            .bind(&use_json)
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        // 1. `--expand` restores missing v50 indexes, preserves native rows
        //    without clobbering them from `space_entities`, and leaves
        //    `space_entities` untouched until `--contract`.
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        assert!(
            neha_space::postgres::v50_schema_present(&mut conn)
                .await
                .unwrap()
        );
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_read(&admin, space)
                .await
                .unwrap();
            let mem_text: String = sqlx::query_scalar(
                "SELECT text FROM memories WHERE space_id = $1 AND memory_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(mem1.to_string())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(mem_text, "native 50 memory");
            let req_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM vault_requests WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            let use_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM vault_uses WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            let legacy_kept: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM space_entities \
                 WHERE space_id = $1 AND kind IN ('memory', 'vault_request', 'vault_use')",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!((req_count, use_count, legacy_kept), (1, 1, 3));
            tx.commit().await.unwrap();
        }

        // 2. `--contract` drains all straggler retired v50 rows from
        //    `space_entities` while preserving native canonical v50 rows.
        let contracted =
            super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
                .await
                .unwrap();
        assert_eq!(contracted.space_version, SCHEMA_VERSION);
        assert_eq!(contracted.space_min_reader_version, SCHEMA_VERSION);
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_read(&admin, space)
                .await
                .unwrap();
            let mem_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            let legacy_drained: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM space_entities \
                 WHERE space_id = $1 AND kind IN ('memory', 'vault_request', 'vault_use')",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(mem_count, 1, "contract must preserve native memories");
            assert_eq!(
                legacy_drained, 0,
                "contract must drain all retired v50 rows from space_entities"
            );
            tx.commit().await.unwrap();
        }

        // 3. On an already-contracted `50/50` cluster (where `space_entities`
        //    has 0 retired rows and `meta.v50_tables_seq` is absent), re-running
        //    `--expand`, re-running `--contract`, and retrying an interrupted
        //    `--contract` with a straggler retired row must preserve 100% of
        //    `memories`, `vault_requests`, and `vault_uses`.
        let mem_native = Id::new();
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO memories \
                 (space_id, memory_id, bot_id, kind, scope, scope_id, author_id, author_bot, \
                  acting_id, source_id, source_kind, text, at, seq, superseded, superseded_by) \
                 VALUES ($1, $2, $3, 'note', 'owner', NULL, $3, 1, $4, $5, 'run', \
                         'native 50/50 memory', 2000000, 7, 0, NULL)",
            )
            .bind(*space.as_uuid())
            .bind(mem_native.to_string())
            .bind(bot.to_string())
            .bind(owner.to_string())
            .bind(run.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "UPDATE meta SET value = '7' WHERE space_id = $1 AND key = 'projection_seq'",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query("UPDATE space_cursors SET last_seq = 7 WHERE space_id = $1")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }

        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap();
        // Simulate an interrupted `--contract` that committed `50/50` with a
        // straggler retired row still present in `space_entities`, then retry.
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO space_entities (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
                 VALUES ($1, 'memory', $2, 1, $3, 6)",
            )
            .bind(*space.as_uuid())
            .bind(mem2.to_string())
            .bind(mem_json(mem2, "straggler row", 6))
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap();
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_read(&admin, space)
                .await
                .unwrap();
            let mem_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            let req_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM vault_requests WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            let use_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM vault_uses WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            let legacy_drained: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM space_entities \
                 WHERE space_id = $1 AND kind IN ('memory', 'vault_request', 'vault_use')",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            let v50_marker_count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM meta WHERE space_id = $1 AND key = 'v50_tables_seq'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(
                (
                    mem_count,
                    req_count,
                    use_count,
                    legacy_drained,
                    v50_marker_count
                ),
                (2, 1, 1, 0, 0),
                "50/50 re-runs of expand and contract must never wipe canonical v50 tables and must drain straggler rows"
            );
            tx.commit().await.unwrap();
        }

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn v51_expand_backfill_reconcile_and_contract_drain_under_rls() {
        use neha::id::Id;
        use serde_json::json;

        let Some(url) = test_database_url() else {
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_MIGRATE_V51_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "v51_expand_backfill_reconcile_and_contract_drain_under_rls",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", &url)
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "v51 migrate-schema child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();

        // Roll the schema back to an unexpanded schema 50 baseline: drop all 9
        // v51 tables, recreate `proj_message_cursors` with RLS + runtime grant,
        // and seed all 7 retired Batch 1 kinds in `space_entities`.
        let space = Id::new();
        let owner = Id::new();
        let member2 = Id::new();
        let member3 = Id::new();
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let board = Id::new();
        let work = Id::new();

        for table in [
            "board_grants",
            "group_members",
            "boards",
            "groups",
            "chats",
            "computer_grants",
            "computers",
            "bots",
            "standing_works",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
        sqlx::query(
            "CREATE TABLE proj_message_cursors (\
                 space_id UUID NOT NULL, chat_id TEXT NOT NULL, message_id TEXT NOT NULL, \
                 seq BIGINT NOT NULL, at BIGINT NOT NULL, thread_id TEXT, bot_id TEXT, \
                 author TEXT NOT NULL, reply_to_id TEXT, handoff_json TEXT, text TEXT NOT NULL, \
                 file_id TEXT, card_json TEXT, \
                 PRIMARY KEY(space_id, chat_id, message_id, seq))",
        )
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query("ALTER TABLE proj_message_cursors ENABLE ROW LEVEL SECURITY")
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE proj_message_cursors FORCE ROW LEVEL SECURITY")
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query(
            "CREATE POLICY neha_space_isolation ON proj_message_cursors \
             USING (space_id = neha_current_space_id()) \
             WITH CHECK (space_id = neha_current_space_id())",
        )
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query("GRANT SELECT, INSERT, UPDATE, DELETE ON proj_message_cursors TO neha_runtime")
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query("UPDATE neha_schema SET version = 50, min_reader_version = 50")
            .execute(&mut *conn)
            .await
            .unwrap();

        let bot_json = json!({
            "entity": "bot",
            "id": bot,
            "owner": owner,
            "access": {"kind": "everyone"},
            "manage_bots": true,
            "name": "Scout",
            "computer": computer,
            "chat": chat,
            "created": neha::time::Timestamp::from_microseconds(1_000_000).unwrap(),
            "full_access": false,
            "grants": ["/work"],
            "read_grants": ["/docs"],
            "computer_access": {},
            "skills": [],
            "mcps": [],
            "response_mode": "mentions",
        })
        .to_string();
        let computer_json = json!({
            "entity": "computer",
            "id": computer,
            "owner": owner,
            "kind": "local",
            "workspace": "/home/ada/Neha",
            "name": "Laptop",
            "sharing": "shared",
            "space": false,
            "execution_policy": "ask_every",
        })
        .to_string();
        let grant_id = json!([computer, bot]).to_string();
        let grant_json = json!({
            "entity": "computer_grant",
            "computer": computer,
            "bot": bot,
        })
        .to_string();
        let chat_json = json!({
            "entity": "chat",
            "id": chat,
            "owner": owner,
            "bot": bot,
            "status": "idle",
            "failed": true,
        })
        .to_string();
        let group_json_for = |second_member: Id| {
            json!({
                "entity": "group",
                "id": group,
                "owner": owner,
                "name": "Core",
                "created": neha::time::Timestamp::from_microseconds(2_000_000).unwrap(),
                "members": [
                    {"member": {"kind": "user", "id": owner}, "role": "manage"},
                    {"member": {"kind": "user", "id": second_member}, "role": "post", "added_by": owner},
                ],
                "everyone": "read",
                "status": "idle",
                "active_runs": [],
                "deleted_bots": [],
                "failed": true,
            })
            .to_string()
        };
        let board_json = json!({
            "entity": "board",
            "board": board,
            "owner": owner,
            "name": "Launch",
            "claimants": [bot],
            "tags": ["p0"],
            "created": neha::time::Timestamp::from_microseconds(3_000_000).unwrap(),
            "standalone": true,
            "members": [
                {"member": {"kind": "user", "id": owner}, "role": "manage"},
                {"member": {"kind": "user", "id": member2}, "role": "post", "added_by": owner},
            ],
            "everyone": null,
            "archived": false,
            "deleted_bots": [],
            "failed": true,
        })
        .to_string();
        let work_json = json!({
            "entity": "standing_work",
            "work": work,
            "bot": bot,
            "conversation": chat,
            "creator": owner,
            "name": "Hourly check",
            "trigger": {"kind": "schedule", "every_seconds": 3600},
            "prompt": "Check status",
            "time_zone": "UTC",
            "paused": false,
            "done": false,
            "next_due": neha::time::Timestamp::from_microseconds(4_000_000).unwrap(),
            "failures": 2,
            "seq": neha::seq::Seq::from_i64(7).unwrap(),
            "trigger_generation": 3,
        })
        .to_string();

        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 7)")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO meta (space_id, key, value) VALUES ($1, 'projection_seq', '7')",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            let initial_rows = [
                ("bot", bot.to_string(), bot_json.clone(), 1_i64),
                ("computer", computer.to_string(), computer_json, 2),
                ("computer_grant", grant_id.clone(), grant_json, 3),
                ("chat", chat.to_string(), chat_json, 4),
                ("group", group.to_string(), group_json_for(member2), 5),
                ("board", board.to_string(), board_json, 6),
                ("standing_work", work.to_string(), work_json, 7),
            ];
            for (kind, entity_id, data_json, seq) in initial_rows {
                sqlx::query(
                    "INSERT INTO space_entities (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
                     VALUES ($1, $2, $3, 1, $4, $5)",
                )
                .bind(*space.as_uuid())
                .bind(kind)
                .bind(entity_id)
                .bind(data_json)
                .bind(seq)
                .execute(tx.conn_mut())
                .await
                .unwrap();
            }
            tx.commit().await.unwrap();
        }

        // 1. `--expand` creates all 9 v51 tables, keeps `proj_message_cursors`
        //    for live N-1 schema 50 pods, backfills every Batch 1 table under
        //    RLS, and preserves `space_entities` rows for N-1 readers.
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        assert!(
            neha_space::postgres::v51_schema_present(&mut conn)
                .await
                .unwrap()
        );
        assert!(
            super::table_exists(&mut conn, "proj_message_cursors")
                .await
                .unwrap(),
            "expand must keep proj_message_cursors for live N-1 schema 50 pods"
        );
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_read(&admin, space)
                .await
                .unwrap();
            let members: Vec<(String, Option<String>, i32)> = sqlx::query_as(
                "SELECT member_id, added_by, ordinal FROM group_members \
                 WHERE space_id = $1 AND group_id = $2 ORDER BY ordinal ASC",
            )
            .bind(*space.as_uuid())
            .bind(group.to_string())
            .fetch_all(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(
                members,
                vec![
                    (owner.to_string(), None, 0),
                    (member2.to_string(), Some(owner.to_string()), 1),
                ]
            );
            let grants: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM computer_grants WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            assert_eq!(grants, 1);
            let chat_failed: i32 =
                sqlx::query_scalar("SELECT failed FROM chats WHERE space_id = $1 AND chat_id = $2")
                    .bind(*space.as_uuid())
                    .bind(chat.to_string())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            assert_eq!(chat_failed, 1);
            let legacy_kept: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM space_entities \
                 WHERE space_id = $1 \
                   AND kind IN ('bot', 'computer', 'computer_grant', 'chat', 'group', 'board', 'standing_work')",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(legacy_kept, 7);
            tx.commit().await.unwrap();
        }

        // 2. Simulate an N-1 schema 50 pod updating the group (swapping
        //    member2 -> member3) and deleting the computer_grant during the
        //    rollout window without updating `v51_tables_seq`.
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query(
                "UPDATE space_entities SET data_json = $2, updated_seq = 8 \
                 WHERE space_id = $1 AND kind = 'group' AND entity_id = $3",
            )
            .bind(*space.as_uuid())
            .bind(group_json_for(member3))
            .bind(group.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "DELETE FROM space_entities \
                 WHERE space_id = $1 AND kind = 'computer_grant' AND entity_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(&grant_id)
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "UPDATE meta SET value = '8' WHERE space_id = $1 AND key = 'projection_seq'",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query("UPDATE space_cursors SET last_seq = 8 WHERE space_id = $1")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }

        let contracted =
            super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
                .await
                .unwrap();
        assert_eq!(contracted.space_version, SCHEMA_VERSION);
        assert_eq!(contracted.space_min_reader_version, SCHEMA_VERSION);
        assert!(
            !super::table_exists(&mut conn, "proj_message_cursors")
                .await
                .unwrap(),
            "contract must drop retired proj_message_cursors"
        );
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_read(&admin, space)
                .await
                .unwrap();
            let members: Vec<(String, Option<String>, i32)> = sqlx::query_as(
                "SELECT member_id, added_by, ordinal FROM group_members \
                 WHERE space_id = $1 AND group_id = $2 ORDER BY ordinal ASC",
            )
            .bind(*space.as_uuid())
            .bind(group.to_string())
            .fetch_all(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(
                members,
                vec![
                    (owner.to_string(), None, 0),
                    (member3.to_string(), Some(owner.to_string()), 1),
                ],
                "contract must reconcile N-1 group member swaps before draining"
            );
            let grants: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM computer_grants WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            assert_eq!(
                grants, 0,
                "contract must prune computer_grants deleted by N-1 pods"
            );
            let legacy_drained: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM space_entities \
                 WHERE space_id = $1 \
                   AND kind IN ('bot', 'computer', 'computer_grant', 'chat', 'group', 'board', 'standing_work')",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(legacy_drained, 0);
            let v51_marker: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM meta WHERE space_id = $1 AND key = 'v51_tables_seq'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(v51_marker, 0);
            tx.commit().await.unwrap();
        }

        // 3. On an already-contracted `51/51` cluster, insert a native `51/51`
        //    Bot into `bots` (with 0 `'bot'` rows in `space_entities`), re-run
        //    `--expand`, `--contract`, and an interrupted-`--contract` retry
        //    with a straggler retired row: 100% of canonical rows must survive
        //    and 0 retired rows may remain in `space_entities`.
        let native_bot = Id::new();
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO bots \
                 (space_id, bot_id, owner_id, access_json, manage_bots, name, computer_id, chat_id, \
                  created, full_access, grants_json, read_grants_json, computer_access_json, \
                  skills_json, mcps_json, response_mode) \
                 VALUES ($1, $2, $3, '{\"kind\":\"owner_only\"}', 0, 'Native', $4, $5, \
                         5000000, 0, '[]', '[]', '{}', '[]', '[]', 'mentions')",
            )
            .bind(*space.as_uuid())
            .bind(native_bot.to_string())
            .bind(owner.to_string())
            .bind(computer.to_string())
            .bind(chat.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "UPDATE meta SET value = '9' WHERE space_id = $1 AND key = 'projection_seq'",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query("UPDATE space_cursors SET last_seq = 9 WHERE space_id = $1")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap();
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO space_entities (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
                 VALUES ($1, 'bot', $2, 1, $3, 1)",
            )
            .bind(*space.as_uuid())
            .bind(bot.to_string())
            .bind(&bot_json)
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap();
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_read(&admin, space)
                .await
                .unwrap();
            let bot_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM bots WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            let legacy_drained: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM space_entities \
                 WHERE space_id = $1 \
                   AND kind IN ('bot', 'computer', 'computer_grant', 'chat', 'group', 'board', 'standing_work')",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(
                (bot_count, legacy_drained),
                (2, 0),
                "51/51 re-runs must preserve native canonical rows and drain straggler retired rows"
            );
            tx.commit().await.unwrap();
        }

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn v52_expand_backfill_reconcile_and_contract_drain_under_rls() {
        use neha::id::Id;
        use serde_json::json;

        let Some(url) = test_database_url() else {
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_V52_ROLLOUT_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "v52_expand_backfill_reconcile_and_contract_drain_under_rls",
                    "--exact",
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
                "v52 rollout child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();

        // Roll the isolated schema back to an N-1 (51/51) baseline: drop all
        // 18 v52 tables and the 3 additive `proj_questions` columns.
        for table in neha_space::schema::V52_TABLES.iter().rev() {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
                .execute(&admin)
                .await
                .unwrap();
        }
        sqlx::query("DROP INDEX IF EXISTS proj_questions_run")
            .execute(&admin)
            .await
            .unwrap();
        for column in [
            "call_index",
            "answer_app_context_seq",
            "answer_app_context_json",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE proj_questions DROP COLUMN IF EXISTS {column}"
            )))
            .execute(&admin)
            .await
            .unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = 51, min_reader_version = 51")
            .execute(&admin)
            .await
            .unwrap();

        let (space, owner, bot, skill, vault, run, question) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        let owner_json = |name: &str| {
            json!({
                "entity": "user",
                "id": owner,
                "display_name": name,
                "role": "owner",
                "authenticator": true,
            })
            .to_string()
        };
        let settings_json = json!({
            "entity": "space_settings",
            "standing_work_paused": false,
            "user_order": [owner],
            "computer_order": [],
            "group_order": [],
        })
        .to_string();
        let skill_json = json!({
            "entity": "skill",
            "id": skill,
            "library": "space",
            "name": "v51-skill",
            "description": "Pre-expand skill",
            "body": "Body",
            "scripts": [],
            "references": [],
            "assets": [],
            "by": owner,
            "seq": neha::seq::Seq::from_i64(2).unwrap(),
            "ordinal": 0,
        })
        .to_string();
        let vault_json = json!({
            "entity": "vault_entry",
            "entry": vault,
            "owner": owner,
            "kind": "secret",
            "name": "token",
            "label": "Token",
            "hint": "secret",
            "bots": "all",
            "seq": neha::seq::Seq::from_i64(3).unwrap(),
            "ordinal": 0,
        })
        .to_string();
        let vault_last_use_json = json!({
            "entity": "vault_last_use",
            "entry": vault,
            "at": neha::time::Timestamp::from_microseconds(7_000_000).unwrap(),
            "bot": bot,
        })
        .to_string();
        let question_json = json!({
            "entity": "question",
            "question": question,
            "message": Id::new(),
            "run": run,
            "chat": Id::new(),
            "bot": bot,
            "acting": owner,
            "step": 1,
            "index": 2,
            "call": "call-q",
            "input": {"text": "Continue?"},
            "expired": false,
            "closed": false,
            "seq": neha::seq::Seq::from_i64(4).unwrap(),
            "answer_app_context_seq": neha::seq::Seq::from_i64(5).unwrap(),
            "answer_app_context": [{"message": Id::new(), "text": "Editor"}],
        })
        .to_string();

        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 5)")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO meta (space_id, key, value) VALUES \
                 ($1, 'projection_seq', '5'), ($1, 'min_reader_version', '51')",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            for (kind, entity_id, data, seq) in [
                (
                    "space_settings",
                    "singleton".to_owned(),
                    settings_json,
                    1_i64,
                ),
                ("user", owner.to_string(), owner_json("Ada"), 1),
                ("skill", skill.to_string(), skill_json.clone(), 2),
                ("vault_entry", vault.to_string(), vault_json, 3),
                ("vault_last_use", vault.to_string(), vault_last_use_json, 4),
                ("question", question.to_string(), question_json, 5),
            ] {
                sqlx::query(
                    "INSERT INTO space_entities \
                     (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
                     VALUES ($1, $2, $3, 1, $4, $5)",
                )
                .bind(*space.as_uuid())
                .bind(kind)
                .bind(entity_id)
                .bind(data)
                .bind(seq)
                .execute(tx.conn_mut())
                .await
                .unwrap();
            }
            tx.commit().await.unwrap();
        }

        let mut conn = admin.acquire().await.unwrap();
        // 1. `--expand` creates all 18 v52 tables + 3 `proj_questions` columns,
        //    backfills them under RLS, and preserves `space_entities` for N-1 pods.
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        assert!(
            neha_space::postgres::v52_schema_present(&mut conn)
                .await
                .unwrap()
        );
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_read(&admin, space)
                .await
                .unwrap();
            let display_name: String = sqlx::query_scalar(
                "SELECT display_name FROM space_users WHERE space_id = $1 AND user_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(owner.to_string())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(display_name, "Ada");
            let last_used: Option<i64> = sqlx::query_scalar(
                "SELECT last_used_at FROM vault_entries WHERE space_id = $1 AND entry_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(vault.to_string())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(last_used, Some(7_000_000));
            let (call_index, ctx_seq): (i32, Option<i64>) = sqlx::query_as(
                "SELECT call_index, answer_app_context_seq FROM proj_questions \
                 WHERE space_id = $1 AND question_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(question.to_string())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!((call_index, ctx_seq), (2, Some(5)));
            let legacy_kept: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM space_entities WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            assert_eq!(legacy_kept, 6);
            tx.commit().await.unwrap();
        }

        // 2. Simulate an N-1 schema 51 pod renaming `owner` and deleting `skill`
        //    in `space_entities` without updating `v52_tables_seq`.
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query(
                "UPDATE space_entities SET data_json = $2, updated_seq = 6 \
                 WHERE space_id = $1 AND kind = 'user' AND entity_id = $3",
            )
            .bind(*space.as_uuid())
            .bind(owner_json("Ada Updated"))
            .bind(owner.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "DELETE FROM space_entities \
                 WHERE space_id = $1 AND kind = 'skill' AND entity_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(skill.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "UPDATE meta SET value = '6' WHERE space_id = $1 AND key = 'projection_seq'",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query("UPDATE space_cursors SET last_seq = 6 WHERE space_id = $1")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }

        // 3. `--contract` reconciles N-1 updates/deletes, advances schema to 52/52,
        //    and drains all retired rows from `space_entities`.
        let contracted =
            super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
                .await
                .unwrap();
        assert_eq!(contracted.space_version, SCHEMA_VERSION);
        assert_eq!(contracted.space_min_reader_version, SCHEMA_VERSION);
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_read(&admin, space)
                .await
                .unwrap();
            let display_name: String = sqlx::query_scalar(
                "SELECT display_name FROM space_users WHERE space_id = $1 AND user_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(owner.to_string())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(display_name, "Ada Updated");
            let skills_left: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM skills WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            assert_eq!(
                skills_left, 0,
                "contract must prune skills deleted by N-1 pods"
            );
            let legacy_drained: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM space_entities WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            assert_eq!(legacy_drained, 0);
            let v52_marker: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM meta WHERE space_id = $1 AND key = 'v52_tables_seq'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(v52_marker, 0);
            tx.commit().await.unwrap();
        }

        // 4. On contracted `52/52`, insert a native `space_users` row (with 0
        //    rows in `space_entities`) and re-run `--expand` + `--contract`:
        //    native canonical rows MUST survive untouched.
        let native_member = Id::new();
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO space_users \
                 (space_id, user_id, display_name, role, authenticator, updated_seq) \
                 VALUES ($1, $2, 'Native', 'member', 0, 7)",
            )
            .bind(*space.as_uuid())
            .bind(native_member.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "UPDATE meta SET value = '7' WHERE space_id = $1 AND key = 'projection_seq'",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query("UPDATE space_cursors SET last_seq = 7 WHERE space_id = $1")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap();
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_read(&admin, space)
                .await
                .unwrap();
            let user_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM space_users WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            assert_eq!(
                user_count, 2,
                "52/52 re-runs must preserve native canonical rows"
            );
            tx.commit().await.unwrap();
        }

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }
}
