//! Explicit PostgreSQL expand-and-contract schema rollout.

use std::fmt;

use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha_space::postgres::PostgresError;
use neha_space::postgres::schema::{
    CONCURRENT_INDEX_SESSION_LOCK_KEY, EVENT_DELETE_GUARD_SIGNATURES,
    OLDEST_SUPPORTED_SPACE_VERSION, RETIRED_SPACE_TABLES, acquire_schema_session_lock,
    backfill_message_bot_ids, backfill_run_finished_at, backfill_v54_renamed_tables, column_exists,
    configured_runtime_role, drop_retired_concurrent_space_indexes,
    drop_v54_mirror_functions_for_contract, drop_v54_mirror_triggers_for_contract,
    ensure_concurrent_space_indexes, event_guard_finalized, expand_space_in_tx,
    finalize_event_delete_guard, finalize_v54_expand_mirror, preserve_finalized_event_delete_guard,
    quote_pg_identifier, release_schema_session_lock, table_exists, v37_tables_present,
    v38_tables_present, v40_tables_present, v42_tables_present, v44_tables_present,
    v45_tables_present, v46_schema_present, v48_schema_present, v49_schema_present,
    v50_schema_present, v51_schema_present, v52_schema_present, v54_clean_indexes_valid,
    v54_schema_present, v55_schema_present, v56_schema_present, v57_schema_present,
    v58_schema_present,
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
    host_v16_schema_present, host_v17_schema_present,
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

/// Maximum attempts for TX 1 of `migrate-schema --expand` when PostgreSQL
/// reports a retryable deadlock (`40P01`).
const EXPAND_TX_DEADLOCK_MAX_ATTEMPTS: usize = 5;

fn is_pg_deadlock(error: &PostgresError) -> bool {
    match error {
        PostgresError::Database(db_err) => {
            db_err
                .as_database_error()
                .and_then(|db| db.code())
                .as_deref()
                == Some("40P01")
        }
        PostgresError::Schema(schema_err) => schema_err.is_deadlock(),
        _ => false,
    }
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
            if v57_schema_present(connection).await? {
                backfill_run_finished_at(connection).await?;
            }
        }
        let report = {
            let mut attempt = 0usize;
            loop {
                let mut transaction = connection.begin().await?;
                let tx_outcome = match apply(&mut transaction, phase).await {
                    Ok(report) => transaction
                        .commit()
                        .await
                        .map(|()| report)
                        .map_err(PostgresError::from),
                    Err(err) => {
                        let _ = transaction.rollback().await;
                        Err(err)
                    }
                };
                match tx_outcome {
                    Ok(report) => break report,
                    Err(err)
                        if phase == SchemaMigration::Expand
                            && is_pg_deadlock(&err)
                            && attempt + 1 < EXPAND_TX_DEADLOCK_MAX_ATTEMPTS =>
                    {
                        attempt += 1;
                        tokio::time::sleep(std::time::Duration::from_millis(10 * attempt as u64))
                            .await;
                    }
                    Err(err) => return Err(err),
                }
            }
        };
        match phase {
            SchemaMigration::Expand => {
                backfill_v54_renamed_tables(connection).await?;
                ensure_concurrent_space_indexes(connection).await?;
                finalize_v54_expand_mirror(connection).await?;
                backfill_message_bot_ids(connection).await?;
                backfill_run_finished_at(connection).await?;
            }
            SchemaMigration::Contract => {
                drop_retired_concurrent_space_indexes(connection).await?;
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
                    drop_v54_mirror_triggers_for_contract(connection).await?;
                    drop_retired_space_tables(connection).await?;
                    drop_v54_mirror_functions_for_contract(connection).await?;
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
                    drop_v54_mirror_triggers_for_contract(connection).await?;
                    drop_retired_space_tables(connection).await?;
                    drop_v54_mirror_functions_for_contract(connection).await?;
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
        || !v54_schema_present(connection).await?
        || !v55_schema_present(connection).await?
        || !v56_schema_present(connection).await?
        || !v57_schema_present(connection).await?
        || !v58_schema_present(connection).await?
        || !v54_clean_indexes_valid(connection).await?
        || !host_v11_schema_present(connection).await?
        || !host_v12_schema_present(connection).await?
        || !host_v13_schema_present(connection).await?
        || !host_v14_schema_present(connection).await?
        || !host_v15_schema_present(connection).await?
        || !host_v16_schema_present(connection).await?
        || !host_v17_schema_present(connection).await?
    {
        return Err(PostgresError::Config(
            "contract requires schema 37, 38, 40, 42, 44, 45, 46, 48, 49, 50, 51, 52, 54, 55, 56, 57, 58 (including valid clean indexes and mirror triggers when proj_* exists), and Host schema 11/12/13/14/15/16/17 objects; run migrate-schema --expand first"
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

    use neha_space::postgres::schema::{
        OLDEST_SUPPORTED_SPACE_VERSION, RETIRED_SPACE_TABLES, SPACE_TABLES,
    };
    use neha_space::postgres::{PostgresError, drop_test_schema};
    use neha_space::schema::{
        SCHEMA_VERSION, V37_TABLES, V38_TABLES, V40_TABLES, V44_TABLES, V45_TABLES, V58_TABLES,
    };
    use neha_space::test_support::postgres::purge_space_for_test as purge;
    use sqlx::Connection as _;

    use super::{
        ContractState, SchemaMigration, apply, contract_state, is_pg_deadlock, read_version,
    };
    use crate::postgres::{
        initialize, test_admin_pool, test_database_url, test_pool, verify_schema_versions,
    };
    use neha_host::HOST_SCHEMA_VERSION;

    const PRE_V54_RETIRED_TABLES: [&str; 10] = [
        "space_snapshots",
        "tokens",
        "sessions",
        "device_logins",
        "invitations",
        "invitation_notices",
        "authenticators",
        "passkeys",
        "proj_message_cursors",
        "space_entities",
    ];

    const CREATE_RETIRED_TABLES_SQL: &str = "\
        CREATE TABLE IF NOT EXISTS space_snapshots (space_id UUID PRIMARY KEY, schema_version BIGINT NOT NULL, state_format_version INTEGER NOT NULL, seq BIGINT NOT NULL, state_blob BYTEA NOT NULL);\n\
        CREATE TABLE IF NOT EXISTS tokens (space_id UUID NOT NULL, token_hash BYTEA NOT NULL, account_id TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, token_hash));\n\
        CREATE TABLE IF NOT EXISTS sessions (space_id UUID NOT NULL, id TEXT NOT NULL, token_hash BYTEA NOT NULL, account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, created_at BIGINT NOT NULL, last_seen BIGINT NOT NULL, passkey_id BYTEA, PRIMARY KEY(space_id, id));\n\
        CREATE TABLE IF NOT EXISTS device_logins (space_id UUID NOT NULL, device_id TEXT NOT NULL, code_hash BYTEA NOT NULL, poll_hash BYTEA NOT NULL, token_hash BYTEA NOT NULL, client TEXT NOT NULL, source TEXT NOT NULL DEFAULT '', created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, tries BIGINT NOT NULL, owner TEXT, command TEXT, denied_at BIGINT, PRIMARY KEY(space_id, device_id));\n\
        CREATE TABLE IF NOT EXISTS invitations (space_id UUID NOT NULL, id TEXT NOT NULL, secret_hash BYTEA NOT NULL, created_by TEXT NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, claimed_by TEXT, label TEXT NOT NULL DEFAULT '', PRIMARY KEY(space_id, id));\n\
        CREATE TABLE IF NOT EXISTS invitation_notices (space_id UUID NOT NULL, command_id TEXT NOT NULL, event_command TEXT NOT NULL, author TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, command_id));\n\
        CREATE TABLE IF NOT EXISTS authenticators (space_id UUID NOT NULL, account_id TEXT NOT NULL, sealed BYTEA NOT NULL, confirmed BIGINT NOT NULL, last_step BIGINT NOT NULL DEFAULT -1, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, account_id));\n\
        CREATE TABLE IF NOT EXISTS passkeys (space_id UUID NOT NULL, credential_id BYTEA NOT NULL, account_id TEXT NOT NULL, passkey TEXT NOT NULL, created_at BIGINT NOT NULL, name TEXT, PRIMARY KEY(space_id, credential_id));\n\
        CREATE TABLE IF NOT EXISTS proj_message_cursors (space_id UUID NOT NULL, chat_id TEXT NOT NULL, message_id TEXT NOT NULL, seq BIGINT NOT NULL, at BIGINT NOT NULL, thread_id TEXT, bot_id TEXT, author TEXT NOT NULL, reply_to_id TEXT, handoff_json TEXT, text TEXT NOT NULL, file_id TEXT, card_json TEXT, PRIMARY KEY(space_id, chat_id, message_id, seq));\n\
        CREATE TABLE IF NOT EXISTS space_entities (space_id UUID NOT NULL, kind TEXT NOT NULL, entity_id TEXT NOT NULL, dto_version INTEGER NOT NULL, data_json TEXT NOT NULL, updated_seq BIGINT NOT NULL, PRIMARY KEY(space_id, kind, entity_id));\n";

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
        sqlx::query(
            "INSERT INTO space_entities \
             (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
             VALUES ($1, 'user', 'preserved', 1, '{}', 7)",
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
                "Space expanded from oldest supported",
                OLDEST_SUPPORTED_SPACE_VERSION,
                Some(OLDEST_SUPPORTED_SPACE_VERSION),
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
                OLDEST_SUPPORTED_SPACE_VERSION - 1,
                Some(OLDEST_SUPPORTED_SPACE_VERSION - 1),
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

    #[test]
    fn expand_deadlock_classifier_detects_schema_deadlocks() {
        assert!(is_pg_deadlock(&PostgresError::Schema(
            neha_space::schema::SchemaError::Deadlock("deadlock detected".to_owned()),
        )));
        assert!(!is_pg_deadlock(&PostgresError::Schema(
            neha_space::schema::SchemaError::Database("syntax error".to_owned()),
        )));
        assert!(!is_pg_deadlock(&PostgresError::Config(
            "missing config".to_owned(),
        )));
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
        let baseline = OLDEST_SUPPORTED_SPACE_VERSION;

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
        for table in PRE_V54_RETIRED_TABLES {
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
        let expanded = OLDEST_SUPPORTED_SPACE_VERSION;

        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(OLDEST_SUPPORTED_SPACE_VERSION - 1)
            .execute(&admin)
            .await
            .unwrap();
        let refused = verify_schema_versions(&runtime).await.unwrap_err();
        assert!(
            refused
                .to_string()
                .contains(&format!("older than {OLDEST_SUPPORTED_SPACE_VERSION}")),
            "{refused}"
        );
        let mut transaction = admin.begin().await.unwrap();
        let refused = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains(&format!(
                "Space {OLDEST_SUPPORTED_SPACE_VERSION} through {SCHEMA_VERSION}"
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
            // tests while exercising the configured runtime-role grant, and an
            // isolated database eliminates cross-test VirtualXactLock waits.
            let isolated = crate::postgres::IsolatedTestDatabase::create(&url)
                .await
                .unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "postgres_v39_expand_and_contract_drop_retired_tables_and_advance_versions",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", isolated.url())
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .env_remove("NEHA_PG_GATEWAY_ROLE")
                .output()
                .unwrap();
            isolated.drop_database().await.unwrap();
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
        for table in SPACE_TABLES.iter().copied().chain(PRE_V54_RETIRED_TABLES) {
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

        for table in SPACE_TABLES.iter().copied().chain(PRE_V54_RETIRED_TABLES) {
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
        let pg_fts: bool = sqlx::query_scalar("SELECT to_regclass('messages_fts') IS NULL")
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
        neha_space::postgres::schema::ensure_concurrent_space_indexes(&mut connection)
            .await
            .unwrap();

        for table in SPACE_TABLES.iter().copied().chain(PRE_V54_RETIRED_TABLES) {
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
            for table in PRE_V54_RETIRED_TABLES {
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
        for table in PRE_V54_RETIRED_TABLES {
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
        sqlx::query("DROP TABLE file_scopes")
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

        // 2e) A missing schema 17 Host object is refused before any change.
        sqlx::query("SAVEPOINT missing_v17_object_check")
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE space_invitations DROP COLUMN landing_kind")
            .execute(&mut *transaction)
            .await
            .unwrap();
        let incomplete_host_landing_contract = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap_err();
        assert!(
            incomplete_host_landing_contract
                .to_string()
                .contains("migrate-schema --expand"),
            "{incomplete_host_landing_contract}"
        );
        sqlx::query("ROLLBACK TO SAVEPOINT missing_v17_object_check")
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

        // Put one synthetic row in every new table (and the schema 58 pin
        // table, the newest additive table) so purge proves that the shared
        // catalog, not only the legacy tables, is fully cleared.
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        for table in V37_TABLES.into_iter().chain(V38_TABLES).chain(V58_TABLES) {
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
        let visible: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM meta")
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
        assert_eq!(visible, 0, "a wrong Space scope saw another Space's meta");
        let refused =
            sqlx::query("INSERT INTO meta (space_id, key, value) VALUES ($1, 'wrong-scope', 'x')")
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
        for table in V37_TABLES.into_iter().chain(V38_TABLES).chain(V58_TABLES) {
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

        // After contract (and even after a repeated expand on the contracted
        // 58/58 baseline), `neha.migration_resume` is rejected on non-draining
        // Spaces; only a draining Space lease may invoke the purge guard.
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
        let guc_refused = sqlx::query("SELECT neha_purge_space_events($1::uuid)")
            .bind(*space.as_uuid())
            .execute(&mut *transaction)
            .await
            .unwrap_err();
        assert!(
            guc_refused.to_string().contains("not draining"),
            "contract must remove neha.migration_resume bypass: {guc_refused}"
        );
        transaction.rollback().await.unwrap();

        sqlx::query(
            "INSERT INTO space_leases (space_id, fencing_token, draining) \
             VALUES ($1, 1, true)",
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
    async fn postgres_v57_expand_keeps_migration_resume_and_backfills_finished_at_until_contract() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL v57 rollout test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_V57_ROLLOUT_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "postgres_v57_expand_keeps_migration_resume_and_backfills_finished_at_until_contract",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", &url)
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "v57 rollout child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();

        // Rewind to an authentic N-1 (56/56) baseline predating schema 57.
        for statement in [
            "DROP INDEX IF EXISTS messages_bot_chat",
            "DROP INDEX IF EXISTS messages_handoff_chat",
            "DROP INDEX IF EXISTS file_scopes_author_chat",
            "ALTER TABLE runs DROP COLUMN finished_at",
            "DROP TABLE IF EXISTS library_pins",
        ] {
            sqlx::query(statement).execute(&mut *conn).await.unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(56)
            .execute(&mut *conn)
            .await
            .unwrap();
        assert!(!super::v57_schema_present(&mut conn).await.unwrap());

        // Seed a Space with an unpruned terminal Run and a pruned terminal Run
        // written by an N-1 v56 writer (no `finished_at`).
        let space = neha::id::Id::new();
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 10)")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO events \
                 (space_id, seq, kind, class, version, at, author, command, data) \
                 VALUES ($1, 10, 'run_finished', 'record', 1, 1700000000555000, '{}', NULL, '{}')",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            for (run_id, status, usage_seq) in [
                ("run-pre-expand", "succeeded", 10_i64),
                ("run-pruned", "failed", 2_i64),
            ] {
                sqlx::query(
                    "INSERT INTO runs \
                     (space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                      origin, quiet, status, seq, usage_seq, cwd_writable, \
                      usage_uncached_input, usage_cache_read, usage_cache_write, \
                      usage_output, usage_reasoning, steps_json, plan_json, delivered) \
                     VALUES ($1, $2, 'chat', 'bot', 'user', 'cmd', 'msg', 'user', 0, \
                             $3, $4, $4, 0, 0, 0, 0, 0, 0, '[]', '[]', 0)",
                )
                .bind(*space.as_uuid())
                .bind(run_id)
                .bind(status)
                .bind(usage_seq)
                .execute(tx.conn_mut())
                .await
                .unwrap();
            }
            tx.commit().await.unwrap();
        }

        // 1. Expand adds `runs.finished_at`, builds the 3 v57 indexes
        //    concurrently, backfills `run-pre-expand`, skips `run-pruned`, and
        //    keeps `neha.migration_resume` active while `min_reader_version < 57`.
        let expanded = super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(expanded.space_version, 56);
        assert_eq!(expanded.space_min_reader_version, 56);
        assert!(super::v57_schema_present(&mut conn).await.unwrap());
        assert!(super::v54_clean_indexes_valid(&mut conn).await.unwrap());

        let pre_expand_finished: Option<i64> = sqlx::query_scalar(
            "SELECT finished_at FROM runs WHERE space_id = $1 AND run_id = 'run-pre-expand'",
        )
        .bind(*space.as_uuid())
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(pre_expand_finished, Some(1_700_000_000_555_000));

        // While expanded on 56/56, an N-1 `migrate-db` tool using
        // `neha.migration_resume = 'events'` still succeeds on a separate Space.
        let resume_space = neha::id::Id::new();
        sqlx::query(
            "INSERT INTO events \
             (space_id, seq, kind, class, version, at, author, command, data) \
             VALUES ($1, 1, 'x', 'presentation', 1, 0, '{}', NULL, '{}')",
        )
        .bind(*resume_space.as_uuid())
        .execute(&mut *conn)
        .await
        .unwrap();
        {
            let mut tx = runtime.begin().await.unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(resume_space.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query("SELECT set_config('neha.migration_resume', 'events', true)")
                .execute(&mut *tx)
                .await
                .unwrap();
            let purged: i64 = sqlx::query_scalar("SELECT neha_purge_space_events($1::uuid)")
                .bind(*resume_space.as_uuid())
                .fetch_one(&mut *tx)
                .await
                .expect("expanded 56/56 must keep neha.migration_resume working for N-1 tools");
            assert_eq!(purged, 1);
            tx.commit().await.unwrap();
        }

        // Simulate an N-1 v56 writer finishing another Run during the expanded
        // window (leaving `finished_at = NULL`) so `--contract` delta backfill
        // catches it before advancing to 58/58.
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO events \
                 (space_id, seq, kind, class, version, at, author, command, data) \
                 VALUES ($1, 11, 'run_finished', 'record', 1, 1700000000999000, '{}', NULL, '{}')",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO runs \
                 (space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                  origin, quiet, status, seq, usage_seq, cwd_writable, \
                  usage_uncached_input, usage_cache_read, usage_cache_write, \
                  usage_output, usage_reasoning, steps_json, plan_json, delivered, finished_at) \
                 VALUES ($1, 'run-during-expand', 'chat', 'bot', 'user', 'cmd', 'msg', 'user', 0, \
                         'cancelled', 11, 11, 0, 0, 0, 0, 0, 0, '[]', '[]', 0, NULL)",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        // 2. Contract delta-backfills `run-during-expand`, advances to 58/58,
        //    and removes `neha.migration_resume` permanently (even if `--expand`
        //    is re-run afterwards!).
        let contracted =
            super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
                .await
                .unwrap();
        assert_eq!(contracted.space_version, SCHEMA_VERSION);
        assert_eq!(contracted.space_min_reader_version, SCHEMA_VERSION);
        let during_expand_finished: Option<i64> = sqlx::query_scalar(
            "SELECT finished_at FROM runs WHERE space_id = $1 AND run_id = 'run-during-expand'",
        )
        .bind(*space.as_uuid())
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(
            during_expand_finished,
            Some(1_700_000_000_999_000),
            "contract delta backfill must catch Runs finished by N-1 pods during expand"
        );
        // Re-running expand on contracted 58/58 must NOT reopen `neha.migration_resume`.
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();

        sqlx::query(
            "INSERT INTO events \
             (space_id, seq, kind, class, version, at, author, command, data) \
             VALUES ($1, 2, 'x', 'presentation', 1, 0, '{}', NULL, '{}')",
        )
        .bind(*resume_space.as_uuid())
        .execute(&mut *conn)
        .await
        .unwrap();
        {
            let mut tx = runtime.begin().await.unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(resume_space.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query("SELECT set_config('neha.migration_resume', 'events', true)")
                .execute(&mut *tx)
                .await
                .unwrap();
            let err = sqlx::query("SELECT neha_purge_space_events($1::uuid)")
                .bind(*resume_space.as_uuid())
                .execute(&mut *tx)
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains("not draining"),
                "contracted 58/58 (even after re-expand) must reject neha.migration_resume: {err}"
            );
            tx.rollback().await.unwrap();
        }

        drop(conn);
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
            let isolated = crate::postgres::IsolatedTestDatabase::create(&url)
                .await
                .unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "postgres_migrate_schema_builds_concurrent_indexes_recovers_invalid_and_drops_retired",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", isolated.url())
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .output()
                .unwrap();
            isolated.drop_database().await.unwrap();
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
        // `approvals_run` index by triggering a deterministic unique
        // violation during `CREATE UNIQUE INDEX CONCURRENTLY`.
        sqlx::query("DROP INDEX IF EXISTS messages_text_trgm")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX IF EXISTS approvals_run")
            .execute(&admin)
            .await
            .unwrap();
        for approval_id in [neha::id::Id::new(), neha::id::Id::new()] {
            sqlx::query(
                "INSERT INTO approvals \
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
            "CREATE UNIQUE INDEX CONCURRENTLY approvals_run \
             ON approvals(space_id, run_id)",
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
             WHERE n.nspname = current_schema() AND c.relname = 'approvals_run'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(
            !before_valid,
            "failed CONCURRENTLY build must leave approvals_run indisvalid = false"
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
             ON runs(space_id, standing_work_id, seq DESC)",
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
                "INSERT INTO messages \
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
        // index, builds missing GIN index, backfills `messages.bot_id`,
        // and releases session advisory lock.
        let mut conn = admin.acquire().await.unwrap();
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        for index in [
            "approvals_run",
            "runs_chat_thread_seq",
            "runs_subagent_parent",
            "messages_text_trgm",
            "files_name_trgm",
            "file_scopes_name_trgm",
            "standing_firings_admitted",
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
                "SELECT bot_id FROM messages WHERE space_id = $1 AND message_id = 'm-pre-expand'",
            )
            .bind(*backfill_space.as_uuid())
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            assert_eq!(pre_expand_bot.as_deref(), Some("bot-1"));
            sqlx::query(
                "INSERT INTO messages \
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
        // `messages.bot_id` backfill, drops retired `events_command` and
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
                "SELECT bot_id FROM messages WHERE space_id = $1 AND message_id = 'm-n1-delta'",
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
    async fn v56_expand_preserves_space_entities_and_contract_drops_it_while_refusing_v51() {
        use neha::id::Id;

        let Some(url) = test_database_url() else {
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_MIGRATE_V56_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "v56_expand_preserves_space_entities_and_contract_drops_it_while_refusing_v51",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", &url)
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "v56 migrate-schema child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();

        // 1. An un-contracted `51/51` cluster must be refused by both
        //    `--expand` and `--contract` so operators contract to `52/52`
        //    (zero live `space_entities` dual-writes) before retiring it.
        sqlx::query("UPDATE neha_schema SET version = 51, min_reader_version = 51")
            .execute(&mut *conn)
            .await
            .unwrap();
        let expand_err =
            super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
                .await
                .unwrap_err();
        assert!(
            expand_err.to_string().contains(&format!(
                "Space {OLDEST_SUPPORTED_SPACE_VERSION} through {SCHEMA_VERSION}"
            )),
            "expected v51 expand refusal: {expand_err}"
        );
        let contract_err =
            super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
                .await
                .unwrap_err();
        assert!(
            contract_err.to_string().contains(&format!(
                "Space {OLDEST_SUPPORTED_SPACE_VERSION} through {SCHEMA_VERSION}"
            )),
            "expected v51 contract refusal: {contract_err}"
        );

        // 2. On an oldest-supported contracted cluster that still carries
        //    `space_entities` alongside live canonical rows, `--expand`
        //    preserves `space_entities` with forced RLS and keeps its baseline.
        sqlx::raw_sql(CREATE_RETIRED_TABLES_SQL)
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(OLDEST_SUPPORTED_SPACE_VERSION)
            .execute(&mut *conn)
            .await
            .unwrap();
        let space = Id::new();
        let owner = Id::new();
        sqlx::query(
            "INSERT INTO host_spaces              (id, address, name, owner_account_id, status, created_at)              VALUES ($1, 'v56-retire', 'V56 Retire', 'owner', 'active', 0)",
        )
        .bind(space.to_string())
        .execute(&mut *conn)
        .await
        .unwrap();
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO space_users                  (space_id, user_id, display_name, role, authenticator, updated_seq)                  VALUES ($1, $2, 'Canonical Owner', 'admin', 0, 5)",
            )
            .bind(*space.as_uuid())
            .bind(owner.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO space_entities                  (space_id, kind, entity_id, dto_version, data_json, updated_seq)                  VALUES ($1, 'user', 'stale', 1, '{}', 1)",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        let expanded = super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(expanded.space_version, OLDEST_SUPPORTED_SPACE_VERSION);
        assert_eq!(
            expanded.space_min_reader_version,
            OLDEST_SUPPORTED_SPACE_VERSION
        );
        assert!(
            super::table_exists(&mut conn, "space_entities")
                .await
                .unwrap(),
            "expand must keep space_entities present until contract"
        );
        let (rls_enabled, rls_forced): (bool, bool) = sqlx::query_as(
            "SELECT relrowsecurity, relforcerowsecurity FROM pg_class              WHERE oid = to_regclass('space_entities')",
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert!(
            rls_enabled && rls_forced,
            "expand must keep forced RLS enabled on retired space_entities"
        );

        // 3. `--contract` drops `space_entities`, advances `neha_schema` to the
        //    current version, and preserves all canonical relational entity rows.
        let contracted =
            super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
                .await
                .unwrap();
        assert_eq!(contracted.space_version, SCHEMA_VERSION);
        assert_eq!(contracted.space_min_reader_version, SCHEMA_VERSION);
        assert!(
            !super::table_exists(&mut conn, "space_entities")
                .await
                .unwrap(),
            "contract must drop retired space_entities"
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
            assert_eq!(display_name, "Canonical Owner");
            tx.commit().await.unwrap();
        }

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    /// Rewinds a fresh PostgreSQL schema into the physical shape of the schema
    /// 53 baseline: renames all 14 clean tables + PK constraints + secondary
    /// indexes back to `proj_*` and restores `proj_runs.actions_json`.
    ///
    /// The version row says [`OLDEST_SUPPORTED_SPACE_VERSION`], the oldest
    /// baseline this build expands: the `proj_*` mirror bridge keys on the
    /// legacy tables rather than the version row, so the oldest supported
    /// baseline exercises the same bridge a schema 53 reader once rolled
    /// through.
    async fn rewind_schema_to_v53(conn: &mut sqlx::PgConnection) {
        use std::fmt::Write as _;

        use neha_space::schema::V54_TABLE_RENAMES;

        let clean_tables: Vec<&str> = V54_TABLE_RENAMES.iter().map(|(_, clean)| *clean).collect();
        let indexes: Vec<String> = sqlx::query_scalar(
            "SELECT c.relname::text \
             FROM pg_catalog.pg_index i \
             JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
             JOIN pg_catalog.pg_class t ON t.oid = i.indrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace \
             WHERE n.nspname = current_schema() \
               AND t.relname = ANY($1) \
               AND NOT i.indisprimary",
        )
        .bind(&clean_tables[..])
        .fetch_all(&mut *conn)
        .await
        .unwrap();

        let mut sql = String::new();
        for (legacy, clean) in V54_TABLE_RENAMES {
            writeln!(sql, "ALTER TABLE {clean} RENAME TO {legacy};").unwrap();
            writeln!(
                sql,
                "ALTER TABLE {legacy} RENAME CONSTRAINT {clean}_pkey TO {legacy}_pkey;"
            )
            .unwrap();
        }
        for idx in indexes {
            writeln!(sql, "ALTER INDEX {idx} RENAME TO proj_{idx};").unwrap();
        }
        sql.push_str("ALTER TABLE proj_runs ADD COLUMN actions_json TEXT NOT NULL DEFAULT '[]';\n");
        writeln!(
            sql,
            "UPDATE neha_schema SET version = {OLDEST_SUPPORTED_SPACE_VERSION}, min_reader_version = {OLDEST_SUPPORTED_SPACE_VERSION};"
        )
        .unwrap();

        let mut tx = conn.begin().await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    #[tokio::test]
    async fn v54_expand_backfill_bidirectional_mirror_and_contract_drops_proj_tables() {
        use neha::id::Id;
        use neha_space::schema::V54_TABLE_RENAMES;

        assert_eq!(
            PRE_V54_RETIRED_TABLES.len() + V54_TABLE_RENAMES.len(),
            RETIRED_SPACE_TABLES.len(),
            "RETIRED_SPACE_TABLES must equal pre-v54 retired tables + 14 proj_* tables"
        );

        let Some(url) = test_database_url() else {
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_MIGRATE_V54_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let isolated = crate::postgres::IsolatedTestDatabase::create(&url)
                .await
                .unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "v54_expand_backfill_bidirectional_mirror_and_contract_drops_proj_tables",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", isolated.url())
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .env_remove("NEHA_PG_GATEWAY_ROLE")
                .output()
                .unwrap();
            isolated.drop_database().await.unwrap();
            assert!(
                output.status.success(),
                "v54 migrate-schema child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();

        // 1. Rewind to a genuine v53 schema (only `proj_*` tables + `proj_runs.actions_json`).
        rewind_schema_to_v53(&mut conn).await;
        assert!(
            !super::v54_schema_present(&mut conn).await.unwrap(),
            "unexpanded v53 schema must fail v54_schema_present"
        );
        let unexpanded_verify = verify_schema_versions(&runtime).await.unwrap_err();
        assert!(
            unexpanded_verify
                .to_string()
                .contains("migrate-schema --expand"),
            "{unexpanded_verify}"
        );
        let unexpanded_contract =
            super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
                .await
                .unwrap_err();
        assert!(
            unexpanded_contract
                .to_string()
                .contains("migrate-schema --expand"),
            "{unexpanded_contract}"
        );

        // Seed pre-expand rows across single-PK and composite-PK `proj_*` tables
        // (including `proj_runs` with legacy `actions_json`, `proj_file_scopes`,
        // `proj_page_versions`, `proj_compactions`, `proj_standing_firings`,
        // and `proj_group_bot_activity`).
        let space = Id::new();
        sqlx::query(
            "INSERT INTO host_spaces (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, 'v54-mirror', 'V54 Mirror', 'owner', 'active', 0)",
        )
        .bind(space.to_string())
        .execute(&mut *conn)
        .await
        .unwrap();
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&runtime, space)
                .await
                .unwrap();
            sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 10)")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO proj_messages \
                 (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted, bot_id) \
                 VALUES ($1, 'm-pre', 'c-1', '{\"kind\":\"user\",\"id\":\"u-1\"}', 'hello', 'hello', 100, 1, '[]', '[]', 0, 0, NULL)",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO proj_file_scopes \
                 (space_id, chat_id, file_id, name, name_folded, media_type, sha256, size, author, at, seq) \
                 VALUES ($1, 'c-1', 'f-1', 'a.txt', 'a.txt', 'text/plain', 'abc', 3, 'u-1', 100, 2), \
                        ($1, 'c-1', 'f-del', 'del.txt', 'del.txt', 'text/plain', 'def', 3, 'u-1', 100, 3)",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO proj_runs \
                 (space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                  status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                  usage_cache_write, usage_output, usage_reasoning, steps_json, actions_json, plan_json) \
                 VALUES ($1, 'r-pre', 'c-1', 'b-1', 'u-1', 'cmd-1', 'm-pre', 'user', 0, 'succeeded', \
                         4, 4, 0, 0, 0, 0, 0, 0, '[]', '[]', '[]')",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO proj_page_versions \
                 (space_id, page_id, version, media_type, size, sha256, at, seq) \
                 VALUES ($1, 'p-1', 1, 'text/markdown', 12, 'aaa', 100, 5)",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO proj_compactions \
                 (space_id, chat_id, thread_key, bot_id, up_to_seq, summary, seq) \
                 VALUES ($1, 'c-1', '', 'b-1', 5, 'sum', 6)",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO proj_standing_firings \
                 (space_id, work_id, scheduled_at, fired_at, seq, outcome_json) \
                 VALUES ($1, 'w-1', 1000, 1001, 7, '{}')",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO proj_group_bot_activity \
                 (space_id, group_id, bot_id, last_message_id, last_seq) \
                 VALUES ($1, 'g-1', 'b-1', 'm-pre', 8)",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        // 2. Test Phase 1 -> delete-log composite-PK delete-then-reinsert safety
        //    -> Phase 2 -> Phase 3 -> Phase 4 explicitly, verifying runtime role
        //    cannot read `_neha_v54_delete_log` during Phases 1-3 and that
        //    v54_schema_present stays false until Phase 4 completes.
        {
            let mut tx1 = conn.begin().await.unwrap();
            apply(&mut tx1, SchemaMigration::Expand).await.unwrap();
            tx1.commit().await.unwrap();
        }
        assert!(
            !super::v54_schema_present(&mut conn).await.unwrap(),
            "after Phase 1 only (before Phase 4 reverse triggers), v54_schema_present must be false"
        );
        // Runtime role must be denied access to internal `_neha_v54_delete_log`
        // AND must have zero EXECUTE privilege on all v54 SECURITY DEFINER
        // trigger functions (preventing `pg_temp` trigger attachment).
        let log_denied = sqlx::query("SELECT COUNT(*) FROM _neha_v54_delete_log")
            .execute(&*runtime)
            .await
            .unwrap_err();
        assert_eq!(
            log_denied.as_database_error().unwrap().code().as_deref(),
            Some("42501"),
            "neha_runtime must have zero privileges on _neha_v54_delete_log: {log_denied}"
        );
        for fn_sig in [
            "neha_v54_fn_to_clean_messages()",
            "neha_v54_fn_del_log_messages()",
        ] {
            let can_exec: bool =
                sqlx::query_scalar("SELECT has_function_privilege('neha_runtime', $1, 'EXECUTE')")
                    .bind(fn_sig)
                    .fetch_one(&mut *conn)
                    .await
                    .unwrap();
            assert!(
                !can_exec,
                "neha_runtime must NOT have EXECUTE privilege on {fn_sig}"
            );
        }
        {
            let mut runtime_conn = runtime.acquire().await.unwrap();
            let mut tx = runtime_conn.begin().await.unwrap();
            sqlx::query(
                "CREATE TEMP TABLE pg_temp.v54_probe (space_id UUID, message_id TEXT) ON COMMIT DROP",
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            let attach_err = sqlx::query(
                "CREATE TRIGGER probe_trig AFTER DELETE ON pg_temp.v54_probe \
                 FOR EACH ROW EXECUTE FUNCTION neha_v54_fn_del_log_messages()",
            )
            .execute(&mut *tx)
            .await
            .unwrap_err();
            assert_eq!(
                attach_err.as_database_error().unwrap().code().as_deref(),
                Some("42501"),
                "neha_runtime must be refused attaching v54 trigger function to pg_temp: {attach_err}"
            );
            tx.rollback().await.unwrap();
        }
        // Simulate concurrent N-1 delete-then-reinsert on composite PK `('c-1', 'f-1')`
        // AND a permanent delete of `('c-1', 'f-del')` while backfill runs!
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&runtime, space)
                .await
                .unwrap();
            sqlx::query(
                "DELETE FROM proj_file_scopes WHERE space_id = $1 AND chat_id = 'c-1' AND file_id = 'f-del'",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "DELETE FROM proj_file_scopes WHERE space_id = $1 AND chat_id = 'c-1' AND file_id = 'f-1'",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO proj_file_scopes \
                 (space_id, chat_id, file_id, name, name_folded, media_type, sha256, size, author, at, seq) \
                 VALUES ($1, 'c-1', 'f-1', 'reinserted.txt', 'reinserted.txt', 'text/plain', 'zzz', 9, 'u-1', 200, 9)",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        // Finish Phases 2, 3, 4 through full idempotent `run_migrate_schema_on_connection`.
        let expanded = super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(expanded.space_version, OLDEST_SUPPORTED_SPACE_VERSION);
        assert_eq!(
            expanded.space_min_reader_version,
            OLDEST_SUPPORTED_SPACE_VERSION
        );
        assert!(super::v54_schema_present(&mut conn).await.unwrap());
        assert!(super::v54_clean_indexes_valid(&mut conn).await.unwrap());
        let delete_log_gone: bool =
            sqlx::query_scalar("SELECT to_regclass('_neha_v54_delete_log') IS NULL")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
        assert!(delete_log_gone, "Phase 4 must drop _neha_v54_delete_log");
        for fn_sig in [
            "neha_v54_fn_to_clean_messages()",
            "neha_v54_fn_to_proj_messages()",
        ] {
            let can_exec: bool =
                sqlx::query_scalar("SELECT has_function_privilege('neha_runtime', $1, 'EXECUTE')")
                    .bind(fn_sig)
                    .fetch_one(&mut *conn)
                    .await
                    .unwrap();
            assert!(
                !can_exec,
                "neha_runtime must NOT have EXECUTE privilege on {fn_sig} after Phase 4"
            );
        }
        // Disabled mirror triggers must fail closed in `v54_schema_present`, and
        // repeat `--expand` must heal by re-enabling them cleanly.
        sqlx::query("ALTER TABLE messages DISABLE TRIGGER neha_v54_mirror_to_proj")
            .execute(&mut *conn)
            .await
            .unwrap();
        assert!(
            !super::v54_schema_present(&mut conn).await.unwrap(),
            "v54_schema_present must fail closed when a mirror trigger is disabled"
        );
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        assert!(
            super::v54_schema_present(&mut conn).await.unwrap(),
            "repeat --expand must re-enable a disabled mirror trigger"
        );
        verify_schema_versions(&runtime).await.unwrap();

        // 3. Verify all backfilled rows AND composite-PK delete-then-reinsert result!
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_read(&runtime, space)
                .await
                .unwrap();
            let scopes: Vec<(String, String)> = sqlx::query_as(
                "SELECT file_id, name FROM file_scopes WHERE space_id = $1 ORDER BY file_id",
            )
            .bind(*space.as_uuid())
            .fetch_all(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(
                scopes,
                vec![("f-1".to_owned(), "reinserted.txt".to_owned())],
                "permanent delete must vanish and reinserted composite PK must survive"
            );
            let run_status: String = sqlx::query_scalar(
                "SELECT status FROM runs WHERE space_id = $1 AND run_id = 'r-pre'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(run_status, "succeeded");
            let pv_ver: i32 = sqlx::query_scalar(
                "SELECT version FROM page_versions WHERE space_id = $1 AND page_id = 'p-1'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(pv_ver, 1);
            let comp: String = sqlx::query_scalar(
                "SELECT summary FROM compactions WHERE space_id = $1 AND chat_id = 'c-1' AND thread_key = '' AND bot_id = 'b-1'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(comp, "sum");
            let firing: i64 = sqlx::query_scalar(
                "SELECT fired_at FROM standing_firings WHERE space_id = $1 AND work_id = 'w-1' AND scheduled_at = 1000",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(firing, 1001);
            let act: i64 = sqlx::query_scalar(
                "SELECT last_seq FROM group_bot_activity WHERE space_id = $1 AND group_id = 'g-1' AND bot_id = 'b-1'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(act, 8);
            tx.commit().await.unwrap();
        }

        // 4. Live bidirectional DML mirroring as `neha_runtime` under forced RLS!
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&runtime, space)
                .await
                .unwrap();
            // N-1 writes to `proj_messages` -> mirrored to `messages`
            sqlx::query(
                "INSERT INTO proj_messages \
                 (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted) \
                 VALUES ($1, 'm-n1', 'c-1', '{}', 'from-n1', 'from-n1', 200, 11, '[]', '[]', 0, 0)",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            let mirrored_clean: String = sqlx::query_scalar(
                "SELECT text FROM messages WHERE space_id = $1 AND message_id = 'm-n1'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(mirrored_clean, "from-n1");

            // N writes to `runs` (no `actions_json`) -> mirrored to `proj_runs` with `actions_json = '[]'`!
            sqlx::query(
                "INSERT INTO runs \
                 (space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
                  status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                  usage_cache_write, usage_output, usage_reasoning, steps_json, plan_json) \
                 VALUES ($1, 'r-n', 'c-1', 'b-1', 'u-1', 'cmd-2', 'm-n1', 'user', 0, 'running', \
                         12, 12, 0, 0, 0, 0, 0, 0, '[]', '[]')",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            let (proj_status, proj_actions): (String, String) = sqlx::query_as(
                "SELECT status, actions_json FROM proj_runs WHERE space_id = $1 AND run_id = 'r-n'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(
                (proj_status.as_str(), proj_actions.as_str()),
                ("running", "[]")
            );

            // N updates `runs` -> mirrored to `proj_runs`; N-1 deletes from `proj_messages` -> deleted from `messages`.
            sqlx::query(
                "UPDATE runs SET status = 'succeeded' WHERE space_id = $1 AND run_id = 'r-n'",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            let updated_proj_status: String = sqlx::query_scalar(
                "SELECT status FROM proj_runs WHERE space_id = $1 AND run_id = 'r-n'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(updated_proj_status, "succeeded");

            sqlx::query("DELETE FROM proj_messages WHERE space_id = $1 AND message_id = 'm-n1'")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            let clean_left: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM messages WHERE space_id = $1 AND message_id = 'm-n1'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(clean_left, 0);
            tx.commit().await.unwrap();
        }

        // 5. Drop one clean index -> `--contract` MUST refuse until `--expand` rebuilds it!
        sqlx::query("DROP INDEX messages_chat_seq")
            .execute(&mut *conn)
            .await
            .unwrap();
        let missing_idx_err =
            super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
                .await
                .unwrap_err();
        assert!(
            missing_idx_err
                .to_string()
                .contains("migrate-schema --expand"),
            "contract must refuse when any clean index is missing/invalid: {missing_idx_err}"
        );
        // Repeat `--expand` is idempotent and restores the missing clean index without recreating delete log.
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        assert!(super::v54_clean_indexes_valid(&mut conn).await.unwrap());

        // 6. `--contract` drops all 14 `proj_*` tables + all 28 mirror triggers + all 42 functions
        //    while keeping clean rows & all 53 clean indexes intact!
        let contracted =
            super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
                .await
                .unwrap();
        assert_eq!(contracted.space_version, SCHEMA_VERSION);
        assert_eq!(contracted.space_min_reader_version, SCHEMA_VERSION);
        for (legacy, clean) in V54_TABLE_RENAMES {
            assert!(
                !super::table_exists(&mut conn, legacy).await.unwrap(),
                "contract must drop retired {legacy}"
            );
            assert!(
                super::table_exists(&mut conn, clean).await.unwrap(),
                "contract must keep canonical {clean}"
            );
        }
        let leftover_triggers: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_catalog.pg_trigger t \
             JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND t.tgname LIKE 'neha_v54_%'",
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(leftover_triggers, 0, "contract must drop all v54 triggers");
        let leftover_fns: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_catalog.pg_proc p \
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
             WHERE n.nspname = current_schema() AND p.proname LIKE 'neha_v54_%'",
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(
            leftover_fns, 0,
            "contract must drop all v54 mirror functions"
        );
        assert!(super::v54_schema_present(&mut conn).await.unwrap());
        assert!(super::v54_clean_indexes_valid(&mut conn).await.unwrap());
        // Post-contract runtime writes on clean tables must succeed without any dropped-table trigger error!
        {
            let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&runtime, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO messages \
                 (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted) \
                 VALUES ($1, 'm-post-contract', 'c-1', '{}', 'ok', 'ok', 300, 13, '[]', '[]', 0, 0)",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    /// Repeats the full v53 -> v54 expand + backfill + mirror + contract pass
    /// as a non-superuser `NOSUPERUSER NOBYPASSRLS` table owner, running in its
    /// own isolated database so it overlaps with the superuser pass instead of
    /// stacking 100+ `CREATE INDEX CONCURRENTLY` calls serially.
    #[tokio::test]
    async fn v54_expand_backfill_and_contract_as_non_superuser_nobypassrls_owner() {
        use neha::id::Id;
        use sqlx::postgres::{PgConnectOptions, PgConnection, PgPoolOptions};

        let Some(url) = test_database_url() else {
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_MIGRATE_V54_OWNER_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let isolated = crate::postgres::IsolatedTestDatabase::create(&url)
                .await
                .unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "v54_expand_backfill_and_contract_as_non_superuser_nobypassrls_owner",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", isolated.url())
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .env_remove("NEHA_PG_GATEWAY_ROLE")
                .output()
                .unwrap();
            isolated.drop_database().await.unwrap();
            assert!(
                output.status.success(),
                "v54 non-superuser migrate-schema child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let mut superuser = PgConnection::connect(&url).await.unwrap();
        let (is_super, can_create): (bool, bool) = sqlx::query_as(
            "SELECT rolsuper, rolcreaterole FROM pg_roles WHERE rolname = current_user",
        )
        .fetch_one(&mut superuser)
        .await
        .unwrap();
        if is_super && can_create {
            neha_sql::postgres::ensure_test_runtime_role(&url, &mut superuser)
                .await
                .unwrap();
            let suffix = uuid::Uuid::new_v4().simple().to_string();
            let role = format!("neha_v54_owner_{suffix}");
            let owner_schema = format!("neha_v54_owner_{suffix}");
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "CREATE ROLE {role} LOGIN PASSWORD 'owner-probe' \
                 NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE"
            )))
            .execute(&mut superuser)
            .await
            .unwrap();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "CREATE SCHEMA {owner_schema} AUTHORIZATION {role}"
            )))
            .execute(&mut superuser)
            .await
            .unwrap();
            let options = url
                .parse::<PgConnectOptions>()
                .unwrap()
                .username(&role)
                .password("owner-probe")
                .options([("search_path", format!("{owner_schema},public"))])
                .statement_cache_capacity(0);
            let owner_pool = PgPoolOptions::new()
                .max_connections(2)
                .connect_with(options)
                .await
                .unwrap();
            initialize(&owner_pool).await.unwrap();
            let mut owner_conn = owner_pool.acquire().await.unwrap();
            rewind_schema_to_v53(&mut owner_conn).await;
            let owner_space = Id::new();
            {
                let mut tx = neha_space::db::ScopedPgTx::begin_space_tx(&owner_pool, owner_space)
                    .await
                    .unwrap();
                sqlx::query(
                    "INSERT INTO proj_messages \
                     (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                      runs_json, mentions_json, all_bots, compacted) \
                     VALUES ($1, 'm-owner', 'c-1', '{}', 'nobypass', 'nobypass', 1, 1, '[]', '[]', 0, 0)",
                )
                .bind(*owner_space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
                tx.commit().await.unwrap();
            }
            super::run_migrate_schema_on_connection(&mut owner_conn, SchemaMigration::Expand)
                .await
                .unwrap();
            {
                let mut tx = neha_space::db::ScopedPgTx::begin_read(&owner_pool, owner_space)
                    .await
                    .unwrap();
                let text: String = sqlx::query_scalar(
                    "SELECT text FROM messages WHERE space_id = $1 AND message_id = 'm-owner'",
                )
                .bind(*owner_space.as_uuid())
                .fetch_one(tx.conn_mut())
                .await
                .unwrap();
                assert_eq!(text, "nobypass");
                tx.commit().await.unwrap();
            }
            super::run_migrate_schema_on_connection(&mut owner_conn, SchemaMigration::Contract)
                .await
                .unwrap();
            assert!(
                !super::table_exists(&mut owner_conn, "proj_messages")
                    .await
                    .unwrap()
            );
            drop(owner_conn);
            owner_pool.close().await;
            for statement in [
                format!("DROP SCHEMA {owner_schema} CASCADE"),
                format!("DROP ROLE {role}"),
            ] {
                sqlx::query(sqlx::AssertSqlSafe(statement))
                    .execute(&mut superuser)
                    .await
                    .unwrap();
            }
        }
        superuser.close().await.unwrap();
    }
}
