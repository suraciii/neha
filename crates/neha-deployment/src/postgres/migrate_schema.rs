//! Explicit PostgreSQL expand-and-contract schema rollout.

use std::fmt;

use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha_record_sql::postgres::PostgresError;
use neha_record_sql::postgres::schema::{
    BOT_USAGE_COST_TOTALS_BACKFILL_DELETE, BOT_USAGE_COST_TOTALS_BACKFILL_INSERT,
    BOT_USAGE_COST_TOTALS_BACKFILL_LOCKS, BOT_USAGE_TOTALS_BACKFILL_DELETE,
    BOT_USAGE_TOTALS_BACKFILL_INSERT, BOT_USAGE_TOTALS_BACKFILL_LOCKS,
    CONCURRENT_INDEX_SESSION_LOCK_KEY, EVENT_DELETE_GUARD_SIGNATURES,
    OLDEST_SUPPORTED_SPACE_VERSION, RETIRED_SPACE_TABLES, acquire_schema_session_lock,
    baseline_space_catalog_present, clean_space_indexes_valid, column_exists,
    configured_runtime_role, ensure_concurrent_space_indexes, event_guard_finalized,
    expand_space_in_tx, finalize_event_delete_guard, preserve_finalized_event_delete_guard,
    quote_pg_identifier, release_schema_session_lock, space_tables_present, table_exists,
    v63_schema_present, v64_schema_present, v65_schema_present, v66_schema_present,
    v67_schema_present, v68_schema_present, v69_schema_present, v70_schema_present,
    v71_schema_present,
};
use neha_record_sql::schema::{SCHEMA_VERSION, SchemaError, schema_build_label};
use sqlx::Connection as _;
use sqlx::postgres::{PgConnection, PgPoolOptions};
use uuid::Uuid;

use neha_host::HOST_SCHEMA_VERSION;

use super::schema::{
    OLDEST_SUPPORTED_HOST_VERSION, ensure_host_cluster_schema, ensure_host_schema,
    grant_gateway_host_role, host_v15_schema_present, host_v16_schema_present,
    host_v17_schema_present, host_v18_schema_present, host_v19_schema_present,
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

/// Maximum attempts for the transactional phase of `migrate-schema --expand`
/// or `--contract` when PostgreSQL reports a retryable deadlock (`40P01`).
///
/// Contract now takes explicit table locks for the schema 69 usage-total
/// backfill in the live writer's lock order, so it can hit `40P01` just like
/// expand and must retry the whole transaction.
const TX_DEADLOCK_MAX_ATTEMPTS: usize = 5;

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
                        if matches!(phase, SchemaMigration::Expand | SchemaMigration::Contract)
                            && is_pg_deadlock(&err)
                            && attempt + 1 < TX_DEADLOCK_MAX_ATTEMPTS =>
                    {
                        attempt += 1;
                        tokio::time::sleep(std::time::Duration::from_millis(10 * attempt as u64))
                            .await;
                    }
                    Err(err) => return Err(err),
                }
            }
        };
        if phase == SchemaMigration::Expand {
            ensure_concurrent_space_indexes(connection).await?;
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
            let missing_host_baseline = if host_version == HOST_SCHEMA_VERSION - 2 {
                !host_v15_schema_present(connection).await?
                    || !host_v16_schema_present(connection).await?
                    || !host_v17_schema_present(connection).await?
            } else {
                !host_v15_schema_present(connection).await?
                    || !host_v16_schema_present(connection).await?
                    || !host_v17_schema_present(connection).await?
                    || !host_v18_schema_present(connection).await?
            };
            if host_version < HOST_SCHEMA_VERSION && missing_host_baseline {
                return Err(PostgresError::Config(format!(
                    "the PostgreSQL Host schema {} baseline has no schema 15/16/17/18 objects; upgrade through Host {} (with its schema 18 objects) before expanding to Host {}",
                    host_version,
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
                    // Reconcile every idle Space an N-1 Pod wrote during
                    // Expand before flipping `min_reader_version` to 70. The
                    // helper locks each lagging `space_cursors` row FOR UPDATE
                    // and rechecks, serializing with any Schema-70 Pod that is
                    // concurrently opening or appending to an idle Space. It
                    // runs before the usage-total table locks so the lock order
                    // matches live writers (`space_cursors` first).
                    reconcile_workspace_dir_reservations(connection).await?;
                    // Schema 69 advances `min_reader_version` to 69 below, so
                    // every exact usage/cost total must be rebuilt in this same
                    // transaction first when contracting from `< 69`. Live
                    // Schema-69 Pods still write `runs`/`usage_records`; hold
                    // the live writer's lock order (source SHARE, totals
                    // EXCLUSIVE) so no +delta write can interleave and no
                    // concurrent upsert can raise 23505. Once `space_min >= 69`,
                    // totals are already live and exact, so skip the cluster-
                    // wide table lock and full-history scan.
                    if space_min.is_none_or(|version| {
                        version < neha::schema::BOT_USAGE_TOTALS_SCHEMA_VERSION
                    }) {
                        backfill_usage_totals(connection).await?;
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

/// Whether one Space's schema 70 reservation table lags its projection marker.
async fn workspace_dir_table_lagging(
    connection: &mut PgConnection,
    space: Uuid,
) -> Result<bool, PostgresError> {
    let (projection_seq, table_seq): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT \
           (SELECT value FROM meta WHERE space_id = $1::uuid AND key = 'projection_seq'), \
           (SELECT value FROM meta WHERE space_id = $1::uuid AND key = 'workspace_dir_table_seq')",
    )
    .bind(space)
    .fetch_one(&mut *connection)
    .await?;
    Ok(projection_seq != table_seq)
}

/// Reconciles every lagging Space's schema 70 `bot_workspace_dir_reservations`
/// rows from its canonical `bots`/`computers` tables and the legacy
/// `meta.used_bot_workspace_dirs*` markers while `neha_schema.min_reader_version < 70`.
///
/// Once `min_reader_version >= 70` (fresh Schema 70 DBs and post-`--contract`
/// clusters), live writers stop advancing `meta.workspace_dir_table_seq` and the
/// retired legacy `meta.used_bot_workspace_dirs*` keys, so this helper is a
/// strict no-op: otherwise a repeated `--expand` or Host-only `--contract`
/// would rebuild the table from stale/empty legacy `meta` and wipe post-contract
/// deleted-Bot tombstones and moved-Bot reservations.
///
/// A lagging Space takes `space_cursors ... FOR UPDATE` and is rechecked
/// before the rewrite, matching the live writer's lock order and racing safely
/// with a concurrent Schema-70 Pod that opens or appends to an idle Space.
async fn reconcile_workspace_dir_reservations(
    connection: &mut PgConnection,
) -> Result<(), PostgresError> {
    let (_, space_min) = read_version(connection, "neha_schema").await?;
    if space_min.is_some_and(|version| {
        version >= neha::schema::BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION
    }) {
        return Ok(());
    }
    let spaces: Vec<String> = sqlx::query_scalar("SELECT id FROM host_spaces ORDER BY id")
        .fetch_all(&mut *connection)
        .await?;
    for space in spaces {
        let uuid = space.parse::<Uuid>().map_err(|error| {
            PostgresError::Config(format!("host_spaces contains an invalid Space id: {error}"))
        })?;
        set_space_scope(connection, uuid).await?;
        if !workspace_dir_table_lagging(connection, uuid).await? {
            continue;
        }
        let cursor: Option<i64> = sqlx::query_scalar(
            "SELECT last_seq FROM space_cursors WHERE space_id = $1::uuid FOR UPDATE",
        )
        .bind(uuid)
        .fetch_optional(&mut *connection)
        .await?;
        if cursor.is_none() {
            continue;
        }
        if !workspace_dir_table_lagging(connection, uuid).await? {
            continue;
        }
        let mut exec = neha_sql::db::DbExec::Postgres {
            conn: connection,
            space_id: Some(uuid),
        };
        neha_record_sql::schema::backfill_workspace_dir_reservations(&mut exec).await?;
    }
    Ok(())
}

pub(crate) async fn expand(connection: &mut PgConnection) -> Result<(), PostgresError> {
    if !space_tables_present(connection).await?
        || !baseline_space_catalog_present(connection).await?
    {
        return Err(PostgresError::Config(
            "the PostgreSQL Space baseline is missing required baseline objects (tables, columns, or the page_public_links token index); restore a supported backup or rebuild the Space schema"
                .to_owned(),
        ));
    }
    ensure_host_cluster_schema(connection).await?;
    ensure_host_schema(connection).await?;
    expand_space_in_tx(connection).await?;
    reconcile_workspace_dir_reservations(connection).await?;
    grant_gateway_host_role(connection).await?;
    Ok(())
}

async fn verify_contract_objects_present(
    connection: &mut PgConnection,
) -> Result<(), PostgresError> {
    if !space_tables_present(connection).await?
        || !baseline_space_catalog_present(connection).await?
    {
        return Err(PostgresError::Config(
            "contract requires the Space baseline objects (tables, columns, and the page_public_links token index); restore a supported backup or rebuild the Space schema"
                .to_owned(),
        ));
    }
    if !v63_schema_present(connection).await?
        || !v64_schema_present(connection).await?
        || !v65_schema_present(connection).await?
        || !v66_schema_present(connection).await?
        || !v67_schema_present(connection).await?
        || !v68_schema_present(connection).await?
        || !v69_schema_present(connection).await?
        || !v70_schema_present(connection).await?
        || !v71_schema_present(connection).await?
        || !clean_space_indexes_valid(connection).await?
        || !host_v15_schema_present(connection).await?
        || !host_v16_schema_present(connection).await?
        || !host_v17_schema_present(connection).await?
        || !host_v18_schema_present(connection).await?
        || !host_v19_schema_present(connection).await?
    {
        return Err(PostgresError::Config(
            "contract requires Space rollout objects (schema 63/64/65/66/67/68/69/70/71 objects and valid clean indexes) and Host schema 15/16/17/18/19 objects; run migrate-schema --expand first"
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

/// Rebuilds both schema 69 totals tables for every Space in one contract
/// transaction.
///
/// The caller holds the schema owner session lock and is about to advance
/// `min_reader_version` to 69, so the rebuild is the final hand-off from the
/// legacy full scans to the exact totals tables. Table locks follow the live
/// writer order: `runs` SHARE then `bot_usage_totals` EXCLUSIVE for usage, and
/// `usage_records` SHARE then `bot_usage_cost_totals` EXCLUSIVE for cost.
/// Forced row-level security scopes each statement to one Space, so the
/// rebuild walks `host_spaces` and sets `neha.space_id` before each rewrite.
pub(crate) async fn backfill_usage_totals(
    connection: &mut PgConnection,
) -> Result<(), PostgresError> {
    let spaces: Vec<String> = sqlx::query_scalar("SELECT id FROM host_spaces ORDER BY id")
        .fetch_all(&mut *connection)
        .await?;

    sqlx::raw_sql(sqlx::AssertSqlSafe(BOT_USAGE_TOTALS_BACKFILL_LOCKS))
        .execute(&mut *connection)
        .await?;
    for space in &spaces {
        let space = space.parse::<Uuid>().map_err(|error| {
            PostgresError::Config(format!("host_spaces contains an invalid Space id: {error}"))
        })?;
        set_space_scope(connection, space).await?;
        sqlx::query(BOT_USAGE_TOTALS_BACKFILL_DELETE)
            .bind(space)
            .execute(&mut *connection)
            .await?;
        sqlx::query(BOT_USAGE_TOTALS_BACKFILL_INSERT)
            .bind(space)
            .execute(&mut *connection)
            .await?;
    }

    sqlx::raw_sql(sqlx::AssertSqlSafe(BOT_USAGE_COST_TOTALS_BACKFILL_LOCKS))
        .execute(&mut *connection)
        .await?;
    for space in &spaces {
        let space = space.parse::<Uuid>().map_err(|error| {
            PostgresError::Config(format!("host_spaces contains an invalid Space id: {error}"))
        })?;
        set_space_scope(connection, space).await?;
        sqlx::query(BOT_USAGE_COST_TOTALS_BACKFILL_DELETE)
            .bind(space)
            .execute(&mut *connection)
            .await?;
        sqlx::query(BOT_USAGE_COST_TOTALS_BACKFILL_INSERT)
            .bind(space)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

async fn set_space_scope(connection: &mut PgConnection, space: Uuid) -> Result<(), PostgresError> {
    sqlx::query("SELECT set_config('neha.space_id', $1, true)")
        .bind(space.to_string())
        .execute(&mut *connection)
        .await?;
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

    use neha_record_sql::postgres::schema::{
        OLDEST_SUPPORTED_SPACE_VERSION, RETIRED_SPACE_TABLES, SPACE_TABLES,
    };
    use neha_record_sql::postgres::{PostgresError, drop_test_schema};
    use neha_record_sql::schema::{
        SCHEMA_VERSION, V37_TABLES, V38_TABLES, V56_TABLES, V58_TABLES, V59_TABLES, V60_TABLES,
        V61_TABLES, V63_TABLES, V64_TABLES, V65_TABLES, V69_TABLES,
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
            neha_record_sql::schema::SchemaError::Deadlock("deadlock detected".to_owned()),
        )));
        assert!(!is_pg_deadlock(&PostgresError::Schema(
            neha_record_sql::schema::SchemaError::Database("syntax error".to_owned()),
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

        // Start from a pre-contract N-1 baseline carrying retired Space tables
        // and missing the additive schema 65 table and column.
        sqlx::raw_sql(CREATE_RETIRED_TABLES_SQL)
            .execute(&mut *transaction)
            .await
            .unwrap();
        for table in V65_TABLES {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP TABLE IF EXISTS {table} CASCADE"
            )))
            .execute(&mut *transaction)
            .await
            .unwrap();
        }
        sqlx::query("ALTER TABLE bots DROP COLUMN starter_prompts_json")
            .execute(&mut *transaction)
            .await
            .unwrap();
        for statement in [
            "ALTER TABLE space_settings DROP COLUMN web_search_json",
            "ALTER TABLE user_preferences DROP COLUMN web_search_json",
            "ALTER TABLE runs DROP COLUMN usage_web_search_requests",
            "ALTER TABLE usage_records DROP COLUMN web_search_requests",
            "ALTER TABLE computers DROP COLUMN update_policy",
        ] {
            sqlx::query(statement)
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
        let first = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap();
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
        for table in V56_TABLES
            .into_iter()
            .chain(V58_TABLES)
            .chain(V59_TABLES)
            .chain(V60_TABLES)
            .chain(V61_TABLES)
            .chain(V63_TABLES)
            .chain(V64_TABLES)
            .chain(V65_TABLES)
            .chain(V69_TABLES)
        {
            let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
            assert!(
                present,
                "expand left the baseline and schema 63/64/65 table {table} present"
            );
        }
        assert!(
            super::v66_schema_present(&mut transaction).await.unwrap(),
            "expand must add all schema 66 web-search columns"
        );
        assert!(
            super::v67_schema_present(&mut transaction).await.unwrap(),
            "expand must add the schema 67 lookup indexes"
        );
        assert!(
            super::v68_schema_present(&mut transaction).await.unwrap(),
            "expand must add the schema 68 computers.update_policy column"
        );
        assert!(
            super::v69_schema_present(&mut transaction).await.unwrap(),
            "expand must add the schema 69 usage-total objects"
        );
        assert!(
            super::column_exists(&mut transaction, "bots", "starter_prompts_json")
                .await
                .unwrap(),
            "expand must add the schema 65 bots.starter_prompts_json column"
        );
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
        neha_record_sql::postgres::schema::ensure_concurrent_space_indexes(&mut connection)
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
                .contains("contract requires the Space baseline objects")
                && !incomplete_contract.to_string().contains("--expand"),
            "{incomplete_contract}"
        );
        sqlx::query("ROLLBACK TO SAVEPOINT missing_object_check")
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

        // 2f) A missing schema 18 Host column is refused before any change.
        sqlx::query("SAVEPOINT missing_v18_object_check")
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE host_deployment_config DROP COLUMN web_search_json")
            .execute(&mut *transaction)
            .await
            .unwrap();
        let incomplete_host_web_search_contract =
            apply(&mut transaction, SchemaMigration::Contract)
                .await
                .unwrap_err();
        assert!(
            incomplete_host_web_search_contract
                .to_string()
                .contains("migrate-schema --expand"),
            "{incomplete_host_web_search_contract}"
        );
        sqlx::query("ROLLBACK TO SAVEPOINT missing_v18_object_check")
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

        // Put one synthetic row in every new table (including the schema 58
        // pin table and the schema 59 exception table, the newest additive
        // table) so purge proves that the shared catalog, not only the legacy
        // tables, is fully cleared.
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        for table in V37_TABLES
            .into_iter()
            .chain(V38_TABLES)
            .chain(V58_TABLES)
            .chain(V59_TABLES)
            .chain(V60_TABLES)
            .chain(V61_TABLES)
            .chain(V63_TABLES)
            .chain(V64_TABLES)
            .chain(V65_TABLES)
        {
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
                .map(
                    |(name, data_type)| match (table, name.as_str(), data_type.as_str()) {
                        ("labs_overrides", "scope", "text") => "'user'",
                        ("p2p_peers", "kind", "text") => "'client'",
                        (_, _, "text") => "'x'",
                        (_, _, "bigint" | "integer") => "1",
                        (_, _, "bytea") => "'\\x00'",
                        (_, _, other) => panic!("unsupported rollout migration type {other}"),
                    },
                )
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
        for table in V37_TABLES
            .into_iter()
            .chain(V38_TABLES)
            .chain(V58_TABLES)
            .chain(V59_TABLES)
            .chain(V60_TABLES)
            .chain(V61_TABLES)
            .chain(V63_TABLES)
            .chain(V64_TABLES)
            .chain(V65_TABLES)
        {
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

    /// Proves the schema 68/69 rollout end to end on a real PostgreSQL schema:
    /// `--expand` installs the additive schema 68 update policy, schema 69
    /// usage-total tables, and `runs_started_at` index while the physical
    /// baseline stays at the oldest supported version, and `--contract`
    /// rebuilds both exact totals tables from the record in the same
    /// transaction that advances `min_reader_version` to 69.
    #[tokio::test]
    async fn postgres_v67_expand_installs_v68_v69_and_backfills_until_contract() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL v67 rollout test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_V67_ROLLOUT_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "postgres_v67_expand_installs_v68_v69_and_backfills_until_contract",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", &url)
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "v67 rollout child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();

        // Rewind to an authentic N-2 (67/67) baseline predating schema 68/69.
        for table in ["bot_usage_totals", "bot_usage_cost_totals"] {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
        for statement in [
            "DROP INDEX runs_started_at",
            "ALTER TABLE computers DROP COLUMN update_policy",
        ] {
            sqlx::query(statement).execute(&mut *conn).await.unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(OLDEST_SUPPORTED_SPACE_VERSION)
            .execute(&mut *conn)
            .await
            .unwrap();
        assert!(
            super::space_tables_present(&mut conn).await.unwrap(),
            "the schema 67 baseline keeps every baseline table"
        );
        assert!(
            super::baseline_space_catalog_present(&mut conn)
                .await
                .unwrap(),
            "the schema 67 baseline keeps every baseline catalog object"
        );
        assert!(super::v63_schema_present(&mut conn).await.unwrap());
        assert!(super::v64_schema_present(&mut conn).await.unwrap());
        assert!(super::v65_schema_present(&mut conn).await.unwrap());
        assert!(super::v66_schema_present(&mut conn).await.unwrap());
        assert!(
            !super::v68_schema_present(&mut conn).await.unwrap(),
            "the schema 67 baseline lacks the schema 68 update policy"
        );
        assert!(
            !super::v69_schema_present(&mut conn).await.unwrap(),
            "the schema 67 baseline lacks the schema 69 usage-total objects"
        );

        // One Space with a started Run pair whose counters carry, a zero-token
        // started Run, an unstarted Run, and two ledger rows.
        let space = neha::id::Id::new();
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, 'v69-backfill', 'V69 Backfill', 'owner', 'active', 0)",
        )
        .bind(space.to_string())
        .execute(&mut *conn)
        .await
        .unwrap();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            seed_usage_totals_source_rows(tx.conn_mut(), space).await;
            tx.commit().await.unwrap();
        }

        // 1. Expand keeps the N-2 physical baseline and installs the additive
        //    schema 68 update policy plus the schema 69 objects. The totals
        //    tables stay empty until contract, so an N-1 reader keeps scanning
        //    the record.
        let expanded = super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(expanded.space_version, OLDEST_SUPPORTED_SPACE_VERSION);
        assert_eq!(
            expanded.space_min_reader_version,
            OLDEST_SUPPORTED_SPACE_VERSION
        );
        assert!(super::v68_schema_present(&mut conn).await.unwrap());
        assert!(super::v69_schema_present(&mut conn).await.unwrap());
        assert!(super::clean_space_indexes_valid(&mut conn).await.unwrap());
        let expanded_totals = count_space_rows(&mut conn, space, "bot_usage_totals").await;
        assert_eq!(
            expanded_totals, 0,
            "expand must not backfill before the reader gate flips"
        );

        // 2. Contract rebuilds both totals tables in the transaction that
        //    advances `min_reader_version` to 69 and drops retired tables.
        let contracted =
            super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
                .await
                .unwrap();
        assert_eq!(contracted.space_version, SCHEMA_VERSION);
        assert_eq!(contracted.space_min_reader_version, SCHEMA_VERSION);
        for table in RETIRED_SPACE_TABLES {
            let dropped: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NULL")
                .bind(table)
                .fetch_one(&mut *conn)
                .await
                .unwrap();
            assert!(dropped, "contract must drop {table}");
        }
        assert_usage_totals_backfill(&mut conn, space).await;

        // Re-running contract on the contracted 69/69 record leaves the exact
        // totals untouched, and a repeated expand is a no-op.
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap();
        assert_usage_totals_backfill(&mut conn, space).await;
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(
            read_version(&mut conn, "neha_schema").await.unwrap(),
            (SCHEMA_VERSION, Some(SCHEMA_VERSION))
        );
        assert_usage_totals_backfill(&mut conn, space).await;

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    /// Seeds the record rows the schema 69 contract backfill aggregates.
    async fn seed_usage_totals_source_rows(conn: &mut sqlx::PgConnection, space: neha::id::Id) {
        for (run, bot, started_at, usage) in [
            (
                "run-carry-1",
                "bot-carry",
                Some(100_i64),
                [600_000_000_i64, 0, 0, 0, 0, 0],
            ),
            (
                "run-carry-2",
                "bot-carry",
                Some(50),
                [600_000_000, 0, 0, 0, 0, 0],
            ),
            ("run-zero", "bot-zero", Some(10), [0, 0, 0, 0, 0, 0]),
            ("run-unstarted", "bot-unstarted", None, [7, 7, 7, 7, 7, 7]),
            ("run-sat-1", "bot-sat", Some(20), [i64::MAX, 0, 0, 0, 0, 0]),
            ("run-sat-2", "bot-sat", Some(20), [i64::MAX, 0, 0, 0, 0, 0]),
            ("run-sat-3", "bot-sat", Some(20), [i64::MAX, 0, 0, 0, 0, 0]),
        ] {
            sqlx::query(
                "INSERT INTO runs (\
                 space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
                 quiet, status, started_at, seq, usage_seq, cwd_writable, \
                 usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
                 usage_reasoning, usage_web_search_requests, steps_json, plan_json) \
                 VALUES ($1, $2, 'chat-1', $3, 'user-1', 'command-1', 'message-1', 'chat', \
                 0, 'succeeded', $4, 1, 1, 0, $5, $6, $7, $8, $9, $10, '[]', '[]')",
            )
            .bind(*space.as_uuid())
            .bind(run)
            .bind(bot)
            .bind(started_at)
            .bind(usage[0])
            .bind(usage[1])
            .bind(usage[2])
            .bind(usage[3])
            .bind(usage[4])
            .bind(usage[5])
            .execute(&mut *conn)
            .await
            .unwrap();
        }
        for (id, bot, cost, savings) in [
            ("usage-carry-1", Some("bot-carry"), 600_000_000_i64, 5_i64),
            ("usage-carry-2", Some("bot-carry"), 600_000_000, 7),
            ("usage-neg", Some("bot-carry"), -5, -7),
            ("usage-no-bot", None, 9, 9),
        ] {
            sqlx::query(
                "INSERT INTO usage_records (\
                 space_id, id, idempotency_key, created_at, month_key, day_key, \
                 acting_user_id, bot_id, call_kind, provider_scope, provider_id, \
                 provider_name, model_name, uncached_input, cache_read, cache_write, output, \
                 reasoning, cost_micro_usd, cache_savings_micro_usd, pricing_status) \
                 VALUES ($1, $2, $2, 1, '2026-12', '2026-12-01', 'user-1', $3, 'chat', \
                 'deployment', 'provider', 'Provider', 'model', 0, 0, 0, 0, 0, $4, $5, 'priced')",
            )
            .bind(*space.as_uuid())
            .bind(id)
            .bind(bot)
            .bind(cost)
            .bind(savings)
            .execute(&mut *conn)
            .await
            .unwrap();
        }
    }

    async fn count_space_rows(
        conn: &mut sqlx::PgConnection,
        space: neha::id::Id,
        table: &'static str,
    ) -> i64 {
        let mut tx = conn.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM {table} WHERE space_id = $1::uuid"
        )))
        .bind(*space.as_uuid())
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.rollback().await.unwrap();
        count
    }

    /// Asserts the contract backfill produced the exact split totals.
    async fn assert_usage_totals_backfill(conn: &mut sqlx::PgConnection, space: neha::id::Id) {
        let carry: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT since_started_at, uncached_input_hi, uncached_input_lo, cache_read_hi \
             FROM bot_usage_totals WHERE space_id = $1::uuid AND bot_id = 'bot-carry'",
        )
        .bind(*space.as_uuid())
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(
            carry,
            (50, 1, 200_000_000, 0),
            "the remainder carry folds into the high word; since_started_at keeps the MIN"
        );
        let zero: (i64, i64, i64) = sqlx::query_as(
            "SELECT since_started_at, uncached_input_hi, uncached_input_lo \
             FROM bot_usage_totals WHERE space_id = $1::uuid AND bot_id = 'bot-zero'",
        )
        .bind(*space.as_uuid())
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(
            zero,
            (10, 0, 0),
            "a zero-token started Run still establishes since_started_at"
        );
        let saturated: (i64, i64) = sqlx::query_as(
            "SELECT uncached_input_hi, uncached_input_lo FROM bot_usage_totals \
             WHERE space_id = $1::uuid AND bot_id = 'bot-sat'",
        )
        .bind(*space.as_uuid())
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(
            saturated,
            (18_446_744_074, 0),
            "a total past u64::MAX clamps to the exact saturation high word"
        );
        let unstarted: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM bot_usage_totals \
             WHERE space_id = $1::uuid AND bot_id = 'bot-unstarted'",
        )
        .bind(*space.as_uuid())
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(unstarted, 0, "an unstarted Run never contributes usage");
        let costs: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT total_cost_hi, total_cost_lo, cache_savings_hi, cache_savings_lo \
             FROM bot_usage_cost_totals \
             WHERE space_id = $1::uuid AND acting_user_id = 'user-1' AND bot_id = 'bot-carry'",
        )
        .bind(*space.as_uuid())
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(
            costs,
            (1, 200_000_000, 0, 12),
            "negative ledger amounts clamp to zero before the split sum"
        );
        let no_bot: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM bot_usage_cost_totals \
             WHERE space_id = $1::uuid AND bot_id <> 'bot-carry'",
        )
        .bind(*space.as_uuid())
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(no_bot, 0, "ledger rows without a Bot never aggregate");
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
    async fn postgres_migrate_schema_builds_concurrent_indexes_and_recovers_invalid() {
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
                    "postgres_migrate_schema_builds_concurrent_indexes_and_recovers_invalid",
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
        // 2. Run full Expand on an autocommit connection: recovers INVALID
        // index, builds missing GIN index, and releases session advisory lock.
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

        // 3. Run full Contract on an autocommit connection and verify the
        // session advisory lock is released cleanly.
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap();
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

        // 4. Verify session advisory lock `734_220_002` is still released when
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
    async fn contract_refuses_missing_baseline_catalog_objects() {
        let Some(url) = test_database_url() else {
            eprintln!(
                "skipping PostgreSQL baseline contract refusal test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_BASELINE_CONTRACT_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "contract_refuses_missing_baseline_catalog_objects",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", &url)
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "baseline contract refusal child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let (_runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();

        for case in [
            "missing-finished-at",
            "token-nonunique",
            "token-invalid",
            "missing-library-pin-column",
            "missing-approval-exception-column",
            "missing-labs-override-column",
        ] {
            match case {
                "missing-finished-at" => {
                    sqlx::query("ALTER TABLE runs DROP COLUMN finished_at")
                        .execute(&mut *conn)
                        .await
                        .unwrap();
                }
                "token-nonunique" => {
                    sqlx::query("DROP INDEX page_public_links_token")
                        .execute(&mut *conn)
                        .await
                        .unwrap();
                    sqlx::query(
                        "CREATE INDEX page_public_links_token \
                         ON page_public_links(space_id, token_hash)",
                    )
                    .execute(&mut *conn)
                    .await
                    .unwrap();
                }
                "token-invalid" => {
                    sqlx::query(
                        "UPDATE pg_catalog.pg_index SET indisvalid = false \
                         WHERE indexrelid = 'page_public_links_token'::regclass",
                    )
                    .execute(&mut *conn)
                    .await
                    .unwrap();
                }
                "missing-library-pin-column" => {
                    sqlx::query("ALTER TABLE library_pins DROP COLUMN pinned_at")
                        .execute(&mut *conn)
                        .await
                        .unwrap();
                }
                "missing-approval-exception-column" => {
                    sqlx::query("ALTER TABLE approval_exceptions DROP COLUMN effect")
                        .execute(&mut *conn)
                        .await
                        .unwrap();
                }
                "missing-labs-override-column" => {
                    sqlx::query("ALTER TABLE labs_overrides DROP COLUMN updated_seq")
                        .execute(&mut *conn)
                        .await
                        .unwrap();
                }
                other => panic!("unknown baseline catalog case {other}"),
            }
            let expand_error =
                super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
                    .await
                    .unwrap_err();
            assert!(
                matches!(&expand_error, PostgresError::Config(_))
                    && expand_error
                        .to_string()
                        .contains("missing required baseline objects")
                    && !expand_error.to_string().contains("--expand"),
                "{case} expand: {expand_error}"
            );
            let contract_error =
                super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
                    .await
                    .unwrap_err();
            assert!(
                matches!(&contract_error, PostgresError::Config(_))
                    && contract_error
                        .to_string()
                        .contains("contract requires the Space baseline objects")
                    && !contract_error.to_string().contains("--expand"),
                "{case} contract: {contract_error}"
            );
            match case {
                "missing-finished-at" => {
                    sqlx::query("ALTER TABLE runs ADD COLUMN finished_at BIGINT")
                        .execute(&mut *conn)
                        .await
                        .unwrap();
                }
                "token-nonunique" => {
                    sqlx::query("DROP INDEX page_public_links_token")
                        .execute(&mut *conn)
                        .await
                        .unwrap();
                    sqlx::query(
                        "CREATE UNIQUE INDEX page_public_links_token \
                         ON page_public_links(space_id, token_hash)",
                    )
                    .execute(&mut *conn)
                    .await
                    .unwrap();
                }
                "token-invalid" => {
                    sqlx::query(
                        "UPDATE pg_catalog.pg_index SET indisvalid = true \
                         WHERE indexrelid = 'page_public_links_token'::regclass",
                    )
                    .execute(&mut *conn)
                    .await
                    .unwrap();
                }
                "missing-library-pin-column" => {
                    sqlx::query(
                        "ALTER TABLE library_pins ADD COLUMN pinned_at BIGINT NOT NULL DEFAULT 0",
                    )
                    .execute(&mut *conn)
                    .await
                    .unwrap();
                }
                "missing-approval-exception-column" => {
                    sqlx::query(
                        "ALTER TABLE approval_exceptions \
                         ADD COLUMN effect TEXT NOT NULL DEFAULT ''",
                    )
                    .execute(&mut *conn)
                    .await
                    .unwrap();
                }
                "missing-labs-override-column" => {
                    sqlx::query(
                        "ALTER TABLE labs_overrides \
                         ADD COLUMN updated_seq BIGINT NOT NULL DEFAULT 0",
                    )
                    .execute(&mut *conn)
                    .await
                    .unwrap();
                }
                other => panic!("unknown baseline catalog case {other}"),
            }
        }

        // Rollout objects stay expandable: missing schema 65/66/67/68/71
        // objects refuse contract with the expand guidance, and expand installs
        // them again.
        for statement in [
            "DROP TABLE IF EXISTS bot_template_links",
            "ALTER TABLE bots DROP COLUMN starter_prompts_json",
            "ALTER TABLE space_settings DROP COLUMN web_search_json",
            "ALTER TABLE user_preferences DROP COLUMN web_search_json",
            "ALTER TABLE runs DROP COLUMN usage_web_search_requests",
            "ALTER TABLE usage_records DROP COLUMN web_search_requests",
            "ALTER TABLE computers DROP COLUMN update_policy",
            "ALTER TABLE background_processes DROP COLUMN agent_tool",
            "ALTER TABLE background_processes DROP COLUMN agent_session_id",
            "ALTER TABLE background_processes DROP COLUMN conversation_snapshot",
        ] {
            sqlx::query(statement).execute(&mut *conn).await.unwrap();
        }
        let contract_error =
            super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
                .await
                .unwrap_err();
        assert!(
            matches!(&contract_error, PostgresError::Config(_))
                && contract_error
                    .to_string()
                    .contains("schema 63/64/65/66/67/68/69/70/71 objects")
                && contract_error
                    .to_string()
                    .contains("migrate-schema --expand"),
            "rollout contract: {contract_error}"
        );
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        assert!(super::v63_schema_present(&mut conn).await.unwrap());
        assert!(super::v64_schema_present(&mut conn).await.unwrap());
        assert!(super::v65_schema_present(&mut conn).await.unwrap());
        assert!(super::v66_schema_present(&mut conn).await.unwrap());
        assert!(super::v67_schema_present(&mut conn).await.unwrap());
        assert!(super::v68_schema_present(&mut conn).await.unwrap());
        assert!(super::v71_schema_present(&mut conn).await.unwrap());
        assert!(super::clean_space_indexes_valid(&mut conn).await.unwrap());
        drop(conn);
        admin.close().await;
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
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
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
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&admin, space)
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

    #[tokio::test]
    async fn post_contract_expand_and_host_contract_preserve_workspace_dirs_and_skip_v69_backfill()
    {
        use neha::id::Id;
        use serde_json::json;

        let Some(url) = test_database_url() else {
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_W10_FOLLOWUP_ROLLOUT_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "post_contract_expand_and_host_contract_preserve_workspace_dirs_and_skip_v69_backfill",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", &url)
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "w10 followup rollout child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();

        // 1. Online expand_space_in_tx must not create `runs_started_at`
        //    synchronously inside the expand transaction; Phase 3 concurrent
        //    index repair builds it without taking a blocking SHARE lock.
        sqlx::query("DROP INDEX runs_started_at")
            .execute(&mut *conn)
            .await
            .unwrap();
        {
            let mut tx = conn.begin().await.unwrap();
            neha_record_sql::postgres::schema::expand_space_in_tx(&mut tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        let present_before_phase3: bool =
            sqlx::query_scalar("SELECT to_regclass('runs_started_at') IS NOT NULL")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
        assert!(
            !present_before_phase3,
            "expand_space_in_tx must leave runs_started_at for Phase 3 CONCURRENTLY"
        );
        neha_record_sql::postgres::schema::ensure_concurrent_space_indexes(&mut conn)
            .await
            .unwrap();
        assert!(
            super::v69_schema_present(&mut conn).await.unwrap(),
            "Phase 3 concurrent index repair must create runs_started_at"
        );

        // 2. While `min_reader_version == 69`, `--contract` reconciles an idle
        //    Space written by an N-1 Pod (lagging `workspace_dir_table_seq`)
        //    and flips `min_reader_version` to 70.
        sqlx::query("UPDATE neha_schema SET version = 69, min_reader_version = 69")
            .execute(&mut *conn)
            .await
            .unwrap();
        let space = Id::new();
        let computer = Id::new();
        let target_computer = Id::new();
        let live_bot = Id::new();
        let deleted_bot = Id::new();
        let n1_deleted_bot = Id::new();
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, 'w10-followup', 'W10 Followup', 'owner', 'active', 0)",
        )
        .bind(space.to_string())
        .execute(&mut *conn)
        .await
        .unwrap();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 12)")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            for (comp, name) in [(computer, "One"), (target_computer, "Two")] {
                sqlx::query(
                    "INSERT INTO computers \
                     (space_id, computer_id, owner_id, kind, name, sharing, is_space) \
                     VALUES ($1, $2, 'owner', 'local', $3, 'shared', 0)",
                )
                .bind(*space.as_uuid())
                .bind(comp.to_string())
                .bind(name)
                .execute(tx.conn_mut())
                .await
                .unwrap();
            }
            let chat = Id::new();
            sqlx::query(
                "INSERT INTO bots \
                 (space_id, bot_id, owner_id, access_json, manage_bots, name, \
                  workspace_dir, computer_id, chat_id, created, full_access, \
                  grants_json, read_grants_json, computer_access_json, \
                  skills_json, mcps_json, response_mode) \
                 VALUES ($1, $2, 'owner', '\"private\"', 0, 'Alpha', \
                         'Alpha', $3, $4, 0, 0, '[]', '[]', '[]', '[]', '[]', 'always')",
            )
            .bind(*space.as_uuid())
            .bind(live_bot.to_string())
            .bind(computer.to_string())
            .bind(chat.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            for (key, value) in [
                ("projection_seq", "12".to_owned()),
                ("workspace_dir_table_seq", "5".to_owned()),
                ("used_bot_workspace_dirs_complete_seq", "12".to_owned()),
                (
                    "used_bot_workspace_dirs",
                    r#"["alpha","n1-idle-deleted"]"#.to_owned(),
                ),
                (
                    "used_bot_workspace_dirs_by_computer",
                    json!({
                        computer.to_string(): ["alpha", "n1-idle-deleted"],
                    })
                    .to_string(),
                ),
                (
                    "used_bot_workspace_dir_owners_by_computer",
                    json!({
                        computer.to_string(): {
                            "alpha": live_bot.to_string(),
                            "n1-idle-deleted": n1_deleted_bot.to_string(),
                        },
                    })
                    .to_string(),
                ),
            ] {
                sqlx::query("INSERT INTO meta (space_id, key, value) VALUES ($1, $2, $3)")
                    .bind(*space.as_uuid())
                    .bind(key)
                    .bind(value)
                    .execute(tx.conn_mut())
                    .await
                    .unwrap();
            }
            // Seed a sentinel row in `bot_usage_totals` to prove that
            // contracting from 69 -> 70 (space_min == 69 >= 69) skips
            // `backfill_usage_totals`.
            sqlx::query(
                "INSERT INTO bot_usage_totals \
                 (space_id, bot_id, since_started_at, uncached_input_hi, uncached_input_lo) \
                 VALUES ($1, $2, 100, 0, 777)",
            )
            .bind(*space.as_uuid())
            .bind(live_bot.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&admin, space)
                .await
                .unwrap();
            let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
                "SELECT computer_id, folder_name, owner_bot_id \
                 FROM bot_workspace_dir_reservations \
                 WHERE space_id = $1 ORDER BY computer_id, folder_name",
            )
            .bind(*space.as_uuid())
            .fetch_all(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(
                rows,
                vec![
                    (
                        computer.to_string(),
                        "alpha".to_owned(),
                        Some(live_bot.to_string())
                    ),
                    (
                        computer.to_string(),
                        "n1-idle-deleted".to_owned(),
                        Some(n1_deleted_bot.to_string()),
                    ),
                ],
                "contract from 69 -> 70 must reconcile idle N-1 Space reservations"
            );
            let sentinel: i64 = sqlx::query_scalar(
                "SELECT uncached_input_lo FROM bot_usage_totals \
                 WHERE space_id = $1 AND bot_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(live_bot.to_string())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(
                sentinel, 777,
                "contract with space_min >= 69 must not run backfill_usage_totals"
            );
            tx.commit().await.unwrap();
        }

        // 3. Post-contract (min_reader_version == 70): live writers advance
        //    `projection_seq` and write new tombstones/moved reservations into
        //    `bot_workspace_dir_reservations` without updating retired
        //    `workspace_dir_table_seq` or legacy `meta.used_bot_workspace_dirs*`.
        //    A repeated `--expand` AND a Host-only `--contract` must preserve
        //    every post-contract reservation and tombstone untouched.
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query("UPDATE space_cursors SET last_seq = 25 WHERE space_id = $1")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            sqlx::query(
                "UPDATE meta SET value = '25' WHERE space_id = $1 AND key = 'projection_seq'",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "DELETE FROM meta WHERE space_id = $1 AND key IN \
                 ('workspace_dir_table_seq', 'used_bot_workspace_dirs', \
                  'used_bot_workspace_dirs_by_computer', \
                  'used_bot_workspace_dir_owners_by_computer', \
                  'used_bot_workspace_dirs_complete_seq')",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO bot_workspace_dir_reservations \
                 (space_id, computer_id, folder_name, owner_bot_id) VALUES \
                 ($1, $2, 'deleted-after-contract', $3), \
                 ($1, $4, 'moved-from', $5)",
            )
            .bind(*space.as_uuid())
            .bind(computer.to_string())
            .bind(deleted_bot.to_string())
            .bind(target_computer.to_string())
            .bind(live_bot.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        let mut expected_post_contract = vec![
            (
                computer.to_string(),
                "alpha".to_owned(),
                Some(live_bot.to_string()),
            ),
            (
                computer.to_string(),
                "deleted-after-contract".to_owned(),
                Some(deleted_bot.to_string()),
            ),
            (
                computer.to_string(),
                "n1-idle-deleted".to_owned(),
                Some(n1_deleted_bot.to_string()),
            ),
            (
                target_computer.to_string(),
                "moved-from".to_owned(),
                Some(live_bot.to_string()),
            ),
        ];
        expected_post_contract.sort();

        // Repeated `--expand` post-contract.
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        // Host-only `--contract` while Space is already at 70/70.
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
            .bind(HOST_SCHEMA_VERSION - 1)
            .execute(&mut *conn)
            .await
            .unwrap();
        super::run_migrate_schema_on_connection(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap();

        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&admin, space)
                .await
                .unwrap();
            let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
                "SELECT computer_id, folder_name, owner_bot_id \
                 FROM bot_workspace_dir_reservations \
                 WHERE space_id = $1 ORDER BY computer_id, folder_name",
            )
            .bind(*space.as_uuid())
            .fetch_all(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(
                rows, expected_post_contract,
                "post-contract expand and Host-only contract must never wipe schema 70 reservations"
            );
            let sentinel: i64 = sqlx::query_scalar(
                "SELECT uncached_input_lo FROM bot_usage_totals \
                 WHERE space_id = $1 AND bot_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(live_bot.to_string())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(
                sentinel, 777,
                "Host-only contract with space_min == 70 must not overwrite usage totals"
            );
            tx.commit().await.unwrap();
        }

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }
}
