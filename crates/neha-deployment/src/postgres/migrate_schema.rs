//! Explicit PostgreSQL expand-and-contract schema rollout.

use std::fmt;

use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha_record_sql::postgres::PostgresError;
use neha_record_sql::postgres::schema::{
    BOT_USAGE_COST_TOTALS_BACKFILL_DELETE, BOT_USAGE_COST_TOTALS_BACKFILL_INSERT,
    BOT_USAGE_COST_TOTALS_BACKFILL_LOCKS, BOT_USAGE_TOTALS_BACKFILL_DELETE,
    BOT_USAGE_TOTALS_BACKFILL_INSERT, BOT_USAGE_TOTALS_BACKFILL_LOCKS,
    CONCURRENT_INDEX_SESSION_LOCK_KEY, EVENT_DELETE_GUARD_SIGNATURES,
    OLDEST_MIGRATABLE_SPACE_VERSION, OLDEST_SUPPORTED_SPACE_VERSION, RETIRED_SPACE_TABLES,
    acquire_schema_session_lock, baseline_space_catalog_present, clean_space_indexes_valid,
    column_exists, configured_runtime_role, event_guard_finalized, expand_space_in_tx_for,
    finalize_event_delete_guard_for, preserve_finalized_event_delete_guard_for,
    quote_pg_identifier, release_schema_session_lock, space_tables_present, table_exists,
    v63_schema_present, v64_schema_present, v65_schema_present, v66_schema_present,
    v67_schema_present, v68_schema_present, v69_schema_present, v70_schema_present,
    v71_schema_present, v72_schema_present, v73_schema_present, v74_schema_present,
    v75_schema_present, v76_schema_present, v77_schema_present, v78_schema_present,
    v79_schema_present, v80_schema_present, v81_schema_present, v82_schema_present,
    v83_schema_present, v84_schema_present, validate_runtime_role,
};
use neha_record_sql::schema::{SCHEMA_VERSION, SchemaError, schema_build_label};
use neha_record_sql::store::SqlError;
use sqlx::Connection as _;
use sqlx::postgres::{PgConnection, PgPoolOptions};
use uuid::Uuid;

use neha_host::HOST_SCHEMA_VERSION;

use super::schema::{
    HOST_V20_INITIAL_SEED_LOCKS, OLDEST_MIGRATABLE_HOST_VERSION, OLDEST_SUPPORTED_HOST_VERSION,
    backfill_account_credits_from_spaces_pg, ensure_concurrent_indexes, ensure_host_cluster_schema,
    ensure_host_schema, grant_gateway_host_role, host_rollout_objects_present,
    host_v15_schema_present, host_v16_schema_present, host_v17_schema_present,
    host_v18_schema_present, host_v19_schema_present, host_v20_schema_present,
    reconcile_v20_account_credits_delta_pg,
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
    /// Upgrade and contract a stopped deployment in one maintenance-window
    /// command across multiple schema versions from the Required Upgrade Stop.
    Offline,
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

async fn run_tx_with_deadlock_retry<T, F>(
    connection: &mut PgConnection,
    mut body: F,
) -> Result<T, PostgresError>
where
    F: for<'a> FnMut(
        &'a mut PgConnection,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<T, PostgresError>> + Send + 'a>,
    >,
{
    let mut attempt = 0usize;
    loop {
        let mut transaction = connection.begin().await?;
        let tx_outcome = match body(&mut transaction).await {
            Ok(value) => transaction
                .commit()
                .await
                .map(|()| value)
                .map_err(PostgresError::from),
            Err(err) => {
                let _ = transaction.rollback().await;
                Err(err)
            }
        };
        match tx_outcome {
            Ok(value) => return Ok(value),
            Err(err) if is_pg_deadlock(&err) && attempt + 1 < TX_DEADLOCK_MAX_ATTEMPTS => {
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_millis(10 * attempt as u64)).await;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Runs one explicit expand, contract, or offline rollout on `connection` under
/// the session-level advisory lock [`CONCURRENT_INDEX_SESSION_LOCK_KEY`],
/// keeping transactional DDL inside transactions and running
/// `CREATE/DROP INDEX CONCURRENTLY` outside transactions.
pub(crate) async fn run_migrate_schema_on_connection(
    connection: &mut PgConnection,
    phase: SchemaMigration,
) -> Result<SchemaMigrationReport, PostgresError> {
    let role = configured_runtime_role()?;
    run_migrate_schema_on_connection_with_role(connection, phase, role.as_deref()).await
}

pub(crate) async fn run_migrate_schema_on_connection_with_role(
    connection: &mut PgConnection,
    phase: SchemaMigration,
    runtime_role: Option<&str>,
) -> Result<SchemaMigrationReport, PostgresError> {
    let initialized = table_exists(connection, "neha_schema").await?
        && table_exists(connection, "host_schema").await?;
    if !initialized {
        super::schema::initialize_connection_with_role(connection, runtime_role).await?;
    }
    // Keep the legacy 1-arg advisory lock on `public` (and 2-arg on non-public
    // schemas) using session-level `CONCURRENT_INDEX_SESSION_LOCK_KEY` so mixed
    // N/N-1 rollout jobs, offline migrations, and startup concurrent-index
    // repairs remain mutually exclusive across BOTH transactional DDL and the
    // autocommit CONCURRENTLY index phase.
    let lock = acquire_schema_session_lock(connection, CONCURRENT_INDEX_SESSION_LOCK_KEY).await?;
    let outcome = match phase {
        SchemaMigration::Offline => run_offline_locked_with_role(connection, runtime_role).await,
        SchemaMigration::Expand | SchemaMigration::Contract => {
            async {
                let role = runtime_role.map(str::to_owned);
                let report = run_tx_with_deadlock_retry(connection, |tx| {
                    let role = role.clone();
                    Box::pin(async move { apply_with_role(tx, phase, role.as_deref()).await })
                })
                .await?;
                if phase == SchemaMigration::Expand {
                    ensure_concurrent_indexes(connection).await?;
                }
                Ok::<SchemaMigrationReport, PostgresError>(report)
            }
            .await
        }
    };
    let unlock = release_schema_session_lock(connection, lock).await;
    match (outcome, unlock) {
        (Ok(report), Ok(())) => Ok(report),
        (Err(err), _) => Err(err),
        (Ok(_), Err(err)) => Err(err.into()),
    }
}

async fn run_offline_locked_with_role(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
) -> Result<SchemaMigrationReport, PostgresError> {
    let Some(role) = validate_runtime_role(runtime_role)? else {
        return Err(PostgresError::Config(
            "offline migration requires NEHA_PG_RUNTIME_ROLE so the runtime role's grants and event-delete guard can be finalized; set it and rerun migrate-schema --offline"
                .to_owned(),
        ));
    };
    // Phase 1: idempotent additive DDL & role grants without advancing
    // `neha_schema`/`host_schema` versions, so an interrupted index build
    // retries safely without skipping pre-contract backfills.
    run_tx_with_deadlock_retry(connection, |tx| {
        let role = role.clone();
        Box::pin(async move { apply_offline_expand_with_role(tx, Some(role.as_str())).await })
    })
    .await?;
    // Phase 2: build/repair Space and Host indexes outside transactions.
    ensure_concurrent_indexes(connection).await?;
    // Phase 3: verify zero active nodes, verify all objects/indexes, run
    // version-gated backfills, drop retired tables, advance versions, and lock
    // down the event-delete guard.
    run_tx_with_deadlock_retry(connection, |tx| {
        let role = role.clone();
        Box::pin(async move { apply_offline_contract_with_role(tx, Some(role.as_str())).await })
    })
    .await
}

async fn host_baseline_tables_present(
    connection: &mut PgConnection,
) -> Result<bool, PostgresError> {
    for table in neha_host::store::schema::HOST_SHARED_TABLES {
        if matches!(
            table,
            "host_plugin_settings"
                | "host_mcp_oauth_clients"
                | "host_account_credits"
                | "host_account_credit_grants"
                | "push_relay_channels"
                | "push_relay_messages"
        ) {
            continue;
        }
        if !table_exists(connection, table).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn ensure_offline_preconditions(
    connection: &mut PgConnection,
) -> Result<(i64, Option<i64>, i64, Option<i64>), PostgresError> {
    let (space_version, space_min) = read_version(connection, "neha_schema").await?;
    let (host_version, host_min) = read_version(connection, "host_schema").await?;
    if space_version > SCHEMA_VERSION {
        return Err(SchemaError::TooNew {
            found: space_version,
            supported: SCHEMA_VERSION,
        }
        .into());
    }
    if host_version > HOST_SCHEMA_VERSION {
        return Err(SchemaError::TooNew {
            found: host_version,
            supported: HOST_SCHEMA_VERSION,
        }
        .into());
    }
    if let Some(minimum) = space_min.filter(|&version| version > SCHEMA_VERSION) {
        return Err(SchemaError::ReaderTooNew {
            found: minimum,
            supported: SCHEMA_VERSION,
        }
        .into());
    }
    if let Some(minimum) = host_min.filter(|&version| version > HOST_SCHEMA_VERSION) {
        return Err(SchemaError::ReaderTooNew {
            found: minimum,
            supported: HOST_SCHEMA_VERSION,
        }
        .into());
    }
    if space_version < OLDEST_MIGRATABLE_SPACE_VERSION
        || host_version < OLDEST_MIGRATABLE_HOST_VERSION
    {
        return Err(PostgresError::Config(format!(
            "offline migration supports Space {} through {} and Host {} through {}; found Space {}/Host {}; upgrade through an intermediate release or restore a supported backup",
            OLDEST_MIGRATABLE_SPACE_VERSION,
            SCHEMA_VERSION,
            OLDEST_MIGRATABLE_HOST_VERSION,
            HOST_SCHEMA_VERSION,
            space_version,
            host_version
        )));
    }
    let active_nodes = any_active_nodes(connection).await?;
    if active_nodes != 0 {
        return Err(PostgresError::Config(format!(
            "offline migration refused: {active_nodes} active Pod(s) still heartbeat; stop all Neha Pods and wait up to {CLUSTER_LEASE_TTL_SECS}s for heartbeats to expire before retrying"
        )));
    }
    Ok((space_version, space_min, host_version, host_min))
}

async fn apply_offline_expand_with_role(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
) -> Result<(), PostgresError> {
    ensure_offline_preconditions(connection).await?;
    if !host_baseline_tables_present(connection).await? {
        return Err(PostgresError::Config(
            "the PostgreSQL Host baseline is missing required baseline tables; restore a supported backup or rebuild the Host schema"
                .to_owned(),
        ));
    }
    expand_with_role(connection, runtime_role).await?;
    preserve_finalized_event_delete_guard_for(connection, runtime_role).await?;
    Ok(())
}

async fn apply_offline_contract_with_role(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
) -> Result<SchemaMigrationReport, PostgresError> {
    let (space_version, space_min, host_version, host_min) =
        ensure_offline_preconditions(connection).await?;
    verify_contract_objects_present(connection).await?;
    ensure_pre_retirement_postgres_trust(connection).await?;
    let effective_space_min = space_min.unwrap_or(space_version).min(space_version);
    let effective_host_min = host_min.unwrap_or(host_version).min(host_version);
    if effective_space_min < neha::schema::THREAD_ARCHIVE_SCHEMA_VERSION {
        reconcile_space_rollouts(connection, true).await?;
    }
    if effective_space_min < neha::schema::BOT_USAGE_TOTALS_SCHEMA_VERSION {
        backfill_usage_totals(connection).await?;
    }
    if effective_host_min < 20 {
        reconcile_v20_account_credits_delta_pg(connection).await?;
    }
    drop_retired_space_tables(connection).await?;
    write_versions(connection, SCHEMA_VERSION, HOST_SCHEMA_VERSION).await?;
    let updated_spaces = align_space_meta(connection, SCHEMA_VERSION).await?;
    finalize_event_delete_guard_for(connection, true, runtime_role).await?;
    Ok(SchemaMigrationReport {
        phase: "offline",
        space_version: SCHEMA_VERSION,
        host_version: HOST_SCHEMA_VERSION,
        space_min_reader_version: SCHEMA_VERSION,
        host_min_reader_version: HOST_SCHEMA_VERSION,
        updated_spaces,
        old_nodes: 0,
    })
}

async fn apply_with_role(
    connection: &mut PgConnection,
    phase: SchemaMigration,
    runtime_role: Option<&str>,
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
                let hint = if space_version >= OLDEST_MIGRATABLE_SPACE_VERSION
                    && host_version >= OLDEST_MIGRATABLE_HOST_VERSION
                {
                    format!(
                        "; for multi-version upgrades within Space {} through {} and Host {} through {}, stop all Neha Pods and run migrate-schema --offline",
                        OLDEST_MIGRATABLE_SPACE_VERSION,
                        SCHEMA_VERSION,
                        OLDEST_MIGRATABLE_HOST_VERSION,
                        HOST_SCHEMA_VERSION,
                    )
                } else {
                    "; upgrade through an intermediate release or restore a supported backup"
                        .to_owned()
                };
                return Err(PostgresError::Config(format!(
                    "expand supports Space {} through {} and Host {} through {}; found Space {}/Host {}{hint}",
                    OLDEST_SUPPORTED_SPACE_VERSION,
                    SCHEMA_VERSION,
                    OLDEST_SUPPORTED_HOST_VERSION,
                    HOST_SCHEMA_VERSION,
                    space_version,
                    host_version
                )));
            }
            if host_version < HOST_SCHEMA_VERSION
                && (!host_v15_schema_present(connection).await?
                    || !host_v16_schema_present(connection).await?
                    || !host_v17_schema_present(connection).await?
                    || !host_v18_schema_present(connection).await?
                    || !host_v19_schema_present(connection).await?
                    || !host_v20_schema_present(connection).await?)
            {
                return Err(PostgresError::Config(format!(
                    "the PostgreSQL Host schema {} baseline has no schema 15/16/17/18/19/20 objects; upgrade through Host {} (with its schema 20 objects) before expanding to Host {}",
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
            expand_with_role(connection, runtime_role).await?;
            // A repeated expand must not reopen the direct event grant once
            // contract marked the record finalized. An unmarked shared 39
            // baseline still belongs to the N-1 binary and keeps the grant.
            preserve_finalized_event_delete_guard_for(connection, runtime_role).await?;
            (space_minimum, host_minimum, 0, 0)
        }
        SchemaMigration::Contract => {
            if validate_runtime_role(runtime_role)?.is_none() {
                return Err(PostgresError::Config(
                    "contract requires NEHA_PG_RUNTIME_ROLE so the runtime role's direct UPDATE/DELETE on events can be revoked; set it and rerun contract"
                        .to_owned(),
                ));
            }
            match contract_state(space_version, space_min, host_version, host_min) {
                ContractState::TooOld => {
                    let hint = if space_version >= OLDEST_MIGRATABLE_SPACE_VERSION
                        && host_version >= OLDEST_MIGRATABLE_HOST_VERSION
                    {
                        "stop all Neha Pods and run migrate-schema --offline"
                    } else {
                        "upgrade through an intermediate release or restore a supported backup"
                    };
                    return Err(PostgresError::Config(format!(
                        "contract requires Space {} through {} and Host {} through {}; found Space {}/Host {}; {hint}",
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
                    ensure_pre_retirement_postgres_trust(connection).await?;
                    drop_retired_space_tables(connection).await?;
                    let updated_spaces = align_space_meta(connection, SCHEMA_VERSION).await?;
                    finalize_event_delete_guard_for(connection, true, runtime_role).await?;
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
                    // Verify every pre-78 Space's saved projection markers before
                    // any backfill, table drop, or `min_reader_version` promotion
                    // retires `projection_seq`. Runs before usage-total table locks
                    // so the lock order matches live writers (`space_cursors` first).
                    ensure_pre_retirement_postgres_trust(connection).await?;
                    // Reconcile every idle Space an N-1 Pod wrote during Expand
                    // before flipping `min_reader_version`, seed the schema 76
                    // `memory_tombstones` rows while the gate is still below
                    // 76, backfill the schema 77 event-fact columns and
                    // `run_steers` table while the gate is still below 77, and
                    // backfill the schema 78 `commands.actor_id` column from the
                    // legacy `result["user"]` marker while the gate is still
                    // below 78. The helper locks each Space's
                    // `space_cursors` row FOR UPDATE once, serializing with any
                    // Pod that is concurrently opening or appending to an idle
                    // Space. It runs before the usage-total table locks so the
                    // lock order matches live writers (`space_cursors` first).
                    reconcile_space_rollouts(connection, true).await?;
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
                    if host_min.is_none_or(|version| version < 20) {
                        reconcile_v20_account_credits_delta_pg(connection).await?;
                    }
                    drop_retired_space_tables(connection).await?;
                    write_versions(connection, SCHEMA_VERSION, HOST_SCHEMA_VERSION).await?;
                    let updated_spaces = align_space_meta(connection, SCHEMA_VERSION).await?;
                    // The N-1 Pods are gone, so the direct event-delete grant
                    // that kept them compatible may now be revoked.
                    finalize_event_delete_guard_for(connection, true, runtime_role).await?;
                    (SCHEMA_VERSION, HOST_SCHEMA_VERSION, updated_spaces, 0)
                }
            }
        }
        SchemaMigration::Offline => {
            return Err(PostgresError::Config(
                "offline migration must run through run_migrate_schema_on_connection".to_owned(),
            ));
        }
    };

    Ok(SchemaMigrationReport {
        phase: match phase {
            SchemaMigration::Expand => "expand",
            SchemaMigration::Contract => "contract",
            SchemaMigration::Offline => "offline",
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

/// Refuses to advance any pre-78 PostgreSQL Space across the marker
/// retirement gate when its saved markers are missing, lagging, or interrupted.
///
/// Spaces whose per-Space `meta.min_reader_version` is already `>= 78` are
/// skipped with zero row locks. Every other Space locks `space_cursors FOR
/// UPDATE` (matching the live writer lock order) and rechecks `meta` under
/// that lock before certifying its markers.
async fn ensure_pre_retirement_postgres_trust(
    connection: &mut PgConnection,
) -> Result<(), PostgresError> {
    let spaces: Vec<String> = sqlx::query_scalar("SELECT id FROM host_spaces ORDER BY id")
        .fetch_all(&mut *connection)
        .await?;
    for space in spaces {
        let uuid = space.parse::<Uuid>().map_err(|error| {
            PostgresError::Config(format!("host_spaces contains an invalid Space id: {error}"))
        })?;
        set_space_scope(connection, uuid).await?;
        let stored_min: Option<String> = sqlx::query_scalar(
            "SELECT value FROM meta WHERE space_id = $1::uuid AND key = 'min_reader_version'",
        )
        .bind(uuid)
        .fetch_optional(&mut *connection)
        .await?;
        let parsed_min = stored_min
            .as_deref()
            .map(|value| {
                value
                    .parse::<i64>()
                    .map_err(|_| SchemaError::InvalidMinReaderVersion)
            })
            .transpose()?;
        if neha_record::projection::projection_markers_retired(parsed_min) {
            continue;
        }
        let cursor: Option<i64> = sqlx::query_scalar(
            "SELECT last_seq FROM space_cursors WHERE space_id = $1::uuid FOR UPDATE",
        )
        .bind(uuid)
        .fetch_optional(&mut *connection)
        .await?;
        let last_seq = match cursor {
            Some(raw) => neha::seq::Seq::from_i64(raw).ok_or_else(|| {
                SchemaError::Refused("the saved last_seq is unreadable".to_owned())
            })?,
            None => neha::seq::Seq::ZERO,
        };
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT key, value FROM meta \
             WHERE space_id = $1::uuid \
               AND key IN ('min_reader_version', 'floor_seq', 'projection_seq', 'rebuild_cursor')",
        )
        .bind(uuid)
        .fetch_all(&mut *connection)
        .await?;
        let mut min_reader_raw: Option<String> = None;
        let mut floor_seq_raw: Option<String> = None;
        let mut projection_seq_raw: Option<String> = None;
        let mut rebuild_cursor: Option<String> = None;
        for (key, value) in rows {
            match key.as_str() {
                "min_reader_version" => min_reader_raw = Some(value),
                "floor_seq" => floor_seq_raw = Some(value),
                "projection_seq" => projection_seq_raw = Some(value),
                "rebuild_cursor" => rebuild_cursor = Some(value),
                _ => {}
            }
        }
        let parsed_min = min_reader_raw
            .as_deref()
            .map(|value| {
                value
                    .parse::<i64>()
                    .map_err(|_| SchemaError::InvalidMinReaderVersion)
            })
            .transpose()?;
        if neha_record::projection::projection_markers_retired(parsed_min) {
            continue;
        }
        neha_record_sql::schema::verify_pre_retirement_trust_markers(
            last_seq,
            floor_seq_raw.as_deref(),
            projection_seq_raw.as_deref(),
            rebuild_cursor.as_deref(),
        )?;
    }
    Ok(())
}

/// Whether one Space's schema 70 reservation table lags its record cursor.
async fn workspace_dir_table_lagging(
    connection: &mut PgConnection,
    space: Uuid,
) -> Result<bool, PostgresError> {
    let (last_seq, table_seq): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT \
           (SELECT last_seq::text FROM space_cursors WHERE space_id = $1::uuid), \
           (SELECT value FROM meta WHERE space_id = $1::uuid AND key = 'workspace_dir_table_seq')",
    )
    .bind(space)
    .fetch_one(&mut *connection)
    .await?;
    Ok(last_seq != table_seq)
}

/// Reconciles every Space's schema rollout backfills whose reader gate has not
/// flipped yet: the schema 70 `bot_workspace_dir_reservations` rows from its
/// canonical `bots`/`computers` tables and legacy `meta.used_bot_workspace_dirs*`
/// markers while `neha_schema.min_reader_version < 70`, and, when
/// `seed_rollout_backfills` is set (contract and offline rollouts), the schema
/// 76 `memory_tombstones` rows while `min_reader_version < 76` and the schema
/// 77 event-fact columns and `run_steers` rows from the retained events while
/// `min_reader_version < 77`, and the schema 78 `commands.actor_id` column from
/// the legacy `result["user"]` marker while `min_reader_version < 78`, and the
/// schema 84 `tasks.state_changed_at` fallback from each bound Thread's last
/// activity while `min_reader_version < 84`.
///
/// Once `min_reader_version >= 84`, live writers own every table and column,
/// so this helper is a strict no-op: otherwise a repeated `--expand`,
/// offline run, or Host-only `--contract` would rebuild from stale/empty
/// legacy metadata or rewrite post-contract facts.
///
/// Each Space takes `space_cursors ... FOR UPDATE` once before the rewrites,
/// matching the live writer's lock order and racing safely with a concurrent
/// Pod that opens or appends to an idle Space; the workspace-dir marker is
/// rechecked under that lock. Spaces without a cursor row were never opened and
/// have no events to project.
async fn reconcile_space_rollouts(
    connection: &mut PgConnection,
    seed_rollout_backfills: bool,
) -> Result<(), PostgresError> {
    let (space_version, space_min) = read_version(connection, "neha_schema").await?;
    let effective_min = space_min.unwrap_or(space_version).min(space_version);
    let reconcile_dirs =
        effective_min < neha::schema::BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION;
    let backfill_tombstones =
        seed_rollout_backfills && effective_min < neha::schema::MEMORY_TOMBSTONES_SCHEMA_VERSION;
    let backfill_event_facts =
        seed_rollout_backfills && effective_min < neha::schema::EVENT_FACTS_SCHEMA_VERSION;
    let backfill_command_actors =
        seed_rollout_backfills && effective_min < neha::schema::COMMAND_ACTOR_SCHEMA_VERSION;
    let backfill_task_state_changed_at =
        seed_rollout_backfills && effective_min < neha::schema::THREAD_ARCHIVE_SCHEMA_VERSION;
    if !reconcile_dirs
        && !backfill_tombstones
        && !backfill_event_facts
        && !backfill_command_actors
        && !backfill_task_state_changed_at
    {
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
        if reconcile_dirs
            && !backfill_tombstones
            && !backfill_event_facts
            && !backfill_command_actors
            && !backfill_task_state_changed_at
            && !workspace_dir_table_lagging(connection, uuid).await?
        {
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
        if reconcile_dirs && workspace_dir_table_lagging(connection, uuid).await? {
            let mut exec = neha_sql::db::DbExec::Postgres {
                conn: connection,
                space_id: Some(uuid),
            };
            neha_record_sql::schema::backfill_workspace_dir_reservations(&mut exec).await?;
        }
        if backfill_tombstones {
            let mut exec = neha_sql::db::DbExec::Postgres {
                conn: connection,
                space_id: Some(uuid),
            };
            neha_record_sql::projection::backfill_memory_tombstones(&mut exec)
                .await
                .map_err(|error| match error {
                    SqlError::Database(error) => PostgresError::Database(error),
                    other => PostgresError::Schema(SchemaError::Database(other.to_string())),
                })?;
        }
        if backfill_event_facts {
            let mut exec = neha_sql::db::DbExec::Postgres {
                conn: connection,
                space_id: Some(uuid),
            };
            neha_record_sql::projection::backfill_event_facts(&mut exec)
                .await
                .map_err(|error| match error {
                    SqlError::Database(error) => PostgresError::Database(error),
                    other => PostgresError::Schema(SchemaError::Database(other.to_string())),
                })?;
            neha_record_sql::projection::backfill_run_steers(&mut exec)
                .await
                .map_err(|error| match error {
                    SqlError::Database(error) => PostgresError::Database(error),
                    other => PostgresError::Schema(SchemaError::Database(other.to_string())),
                })?;
        }
        if backfill_command_actors {
            let mut exec = neha_sql::db::DbExec::Postgres {
                conn: connection,
                space_id: Some(uuid),
            };
            neha_record_sql::store::backfill_command_actor_ids(&mut exec)
                .await
                .map_err(|error| match error {
                    SqlError::Database(error) => PostgresError::Database(error),
                    other => PostgresError::Schema(SchemaError::Database(other.to_string())),
                })?;
        }
        if backfill_task_state_changed_at {
            let mut exec = neha_sql::db::DbExec::Postgres {
                conn: connection,
                space_id: Some(uuid),
            };
            neha_record_sql::schema::backfill_task_state_changed_at(&mut exec).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) async fn expand(connection: &mut PgConnection) -> Result<(), PostgresError> {
    let role = configured_runtime_role()?;
    let mut tx = connection.begin().await?;
    expand_with_role(&mut tx, role.as_deref()).await?;
    tx.commit().await?;
    ensure_concurrent_indexes(connection).await?;
    Ok(())
}

/// Runs transactional expand DDL and backfills inside the caller's active
/// PostgreSQL transaction (matching `expand_space_in_tx_for`).
async fn expand_with_role(
    connection: &mut PgConnection,
    runtime_role: Option<&str>,
) -> Result<(), PostgresError> {
    if !space_tables_present(connection).await?
        || !baseline_space_catalog_present(connection).await?
    {
        return Err(PostgresError::Config(
            "the PostgreSQL Space baseline is missing required baseline objects (tables, columns, or the page_public_links token index); restore a supported backup or rebuild the Space schema"
                .to_owned(),
        ));
    }
    let (host_version, host_min) = read_version(connection, "host_schema").await?;
    let effective_host_min = host_min.unwrap_or(host_version).min(host_version);
    let needs_v20_reconcile = effective_host_min < 20;
    let had_v20 = if needs_v20_reconcile {
        host_v20_schema_present(connection).await?
    } else {
        true
    };
    ensure_host_cluster_schema(connection).await?;
    ensure_host_schema(connection).await?;
    if needs_v20_reconcile {
        if !had_v20 {
            sqlx::raw_sql(HOST_V20_INITIAL_SEED_LOCKS)
                .execute(&mut *connection)
                .await?;
            backfill_account_credits_from_spaces_pg(connection).await?;
        } else {
            reconcile_v20_account_credits_delta_pg(connection).await?;
        }
    }
    expand_space_in_tx_for(connection, runtime_role).await?;
    reconcile_space_rollouts(connection, false).await?;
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
        || !clean_space_indexes_valid(connection).await?
        || !host_rollout_objects_present(connection).await?
    {
        return Err(PostgresError::Config(
            "contract requires Space rollout objects (schema 63/64/65/66/67/68/69/70/71/72/73/74/75/76/77/78/79/80/81/82/83/84 objects and valid clean indexes) and Host schema 15 through 24 objects; run migrate-schema --expand first"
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

pub(crate) async fn any_active_nodes(connection: &mut PgConnection) -> Result<u64, PostgresError> {
    if !table_exists(connection, "cluster_nodes").await? {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*) FROM cluster_nodes \
         WHERE last_heartbeat >= now() - interval '{CLUSTER_LEASE_TTL_SECS} seconds'",
    )))
    .fetch_one(&mut *connection)
    .await?;
    Ok(u64::try_from(count).unwrap_or(0))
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
    use std::collections::BTreeMap;

    use neha_record_sql::postgres::schema::{
        CONCURRENT_INDEX_SESSION_LOCK_KEY, OLDEST_SUPPORTED_SPACE_VERSION, RETIRED_SPACE_TABLES,
        SPACE_TABLES,
    };
    use neha_record_sql::postgres::{PostgresError, drop_test_schema};
    use neha_record_sql::schema::{
        SCHEMA_VERSION, V37_TABLES, V38_TABLES, V56_TABLES, V58_TABLES, V59_TABLES, V60_TABLES,
        V61_TABLES, V63_TABLES, V64_TABLES, V65_TABLES, V69_TABLES,
    };
    use neha_space::test_support::postgres::purge_space_for_test as purge;
    use sqlx::Connection as _;

    use super::{
        ContractState, SchemaMigration, SchemaMigrationReport, contract_state, is_pg_deadlock,
        read_version, v78_schema_present, v79_schema_present, v80_schema_present,
        v81_schema_present, v82_schema_present, v83_schema_present, v84_schema_present,
    };
    use crate::postgres::{test_admin_pool, test_database_url, test_pool, verify_schema_versions};
    use neha_host::HOST_SCHEMA_VERSION;

    async fn apply(
        connection: &mut sqlx::PgConnection,
        phase: SchemaMigration,
    ) -> Result<SchemaMigrationReport, PostgresError> {
        super::apply_with_role(connection, phase, Some("neha_runtime")).await
    }

    async fn run_migrate_schema(
        connection: &mut sqlx::PgConnection,
        phase: SchemaMigration,
    ) -> Result<SchemaMigrationReport, PostgresError> {
        super::run_migrate_schema_on_connection_with_role(connection, phase, Some("neha_runtime"))
            .await
    }

    struct OfflineRlsFixture {
        schema: String,
        owner_role: String,
        owner: sqlx::PgPool,
        admin: sqlx::PgPool,
    }

    impl OfflineRlsFixture {
        async fn new(url: &str) -> Self {
            let suffix = uuid::Uuid::new_v4().simple().to_string();
            let schema = format!("neha_test_w19_offline_{suffix}");
            let owner_role = format!("neha_w19_owner_{suffix}");
            let mut superuser = sqlx::PgConnection::connect(url).await.unwrap();
            neha_sql::postgres::ensure_test_runtime_role(url, &mut superuser)
                .await
                .unwrap();
            // A NOSUPERUSER owner cannot install extensions; make the fixture
            // independent of whichever parallel test initialized the database.
            let mut extension_tx = superuser.begin().await.unwrap();
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(neha_sql::advisory_locks::SEARCH_EXTENSIONS_LOCK)
                .execute(&mut *extension_tx)
                .await
                .unwrap();
            for extension in ["pg_trgm", "btree_gin"] {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "CREATE EXTENSION IF NOT EXISTS {extension} SCHEMA public"
                )))
                .execute(&mut *extension_tx)
                .await
                .unwrap();
            }
            extension_tx.commit().await.unwrap();
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "CREATE ROLE {owner_role} LOGIN PASSWORD 'w19-owner' \
                 NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE;\n\
                 CREATE SCHEMA {schema} AUTHORIZATION {owner_role};\n"
            )))
            .execute(&mut superuser)
            .await
            .unwrap();
            superuser.close().await.unwrap();
            let owner_options = url
                .parse::<sqlx::postgres::PgConnectOptions>()
                .unwrap()
                .username(&owner_role)
                .password("w19-owner")
                .options([("search_path", format!("{schema},public"))])
                .statement_cache_capacity(0);
            let owner = sqlx::postgres::PgPoolOptions::new()
                .max_connections(2)
                .connect_with(owner_options)
                .await
                .unwrap();
            let admin = test_admin_pool(url, &schema).await.unwrap();
            crate::postgres::schema::initialize_with_role(&owner, Some("neha_runtime"))
                .await
                .unwrap();
            let bypass: bool = sqlx::query_scalar(
                "SELECT rolbypassrls FROM pg_roles WHERE rolname = current_user",
            )
            .fetch_one(&owner)
            .await
            .unwrap();
            assert!(!bypass, "the offline owner role must remain NOBYPASSRLS");
            Self {
                schema,
                owner_role,
                owner,
                admin,
            }
        }

        async fn cleanup(self, url: &str) {
            self.owner.close().await;
            self.admin.close().await;
            drop_test_schema(url, &self.schema).await.unwrap();
            let mut connection = sqlx::PgConnection::connect(url).await.unwrap();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP ROLE IF EXISTS {}",
                self.owner_role
            )))
            .execute(&mut connection)
            .await
            .unwrap();
            connection.close().await.unwrap();
        }
    }

    /// Rewinds the fixture to `release`, seeds legacy rows whose
    /// `state_changed_at` is absent, and proves the `--offline` migration
    /// fills them under a NOBYPASSRLS owner role.
    async fn assert_offline_backfills_task_state_changed_at(release: i64) {
        let Some(url) = test_database_url() else {
            return;
        };
        let fixture = OfflineRlsFixture::new(&url).await;
        let mut admin = fixture.admin.acquire().await.unwrap();
        let mut statements = vec![
            "DROP INDEX IF EXISTS threads_group_archived_activity".to_owned(),
            "DROP INDEX IF EXISTS tasks_group_archived".to_owned(),
            "ALTER TABLE threads DROP COLUMN IF EXISTS archived_at".to_owned(),
            "ALTER TABLE tasks DROP COLUMN IF EXISTS archived_at".to_owned(),
            "ALTER TABLE tasks DROP COLUMN IF EXISTS state_changed_at".to_owned(),
        ];
        if release < 79 {
            statements.push(
                "ALTER TABLE computer_workspace_archives \
                 DROP COLUMN IF EXISTS multipart_upload_id"
                    .to_owned(),
            );
        }
        if release < 80 {
            statements
                .push("ALTER TABLE space_settings DROP COLUMN IF EXISTS limits_json".to_owned());
        }
        if release < 81 {
            statements.push("ALTER TABLE tasks DROP COLUMN IF EXISTS state_reason".to_owned());
            statements
                .push("ALTER TABLE tasks DROP COLUMN IF EXISTS state_history_json".to_owned());
        }
        if release < 82 {
            statements
                .push("ALTER TABLE computers DROP COLUMN IF EXISTS app_grants_json".to_owned());
            statements.push(
                "ALTER TABLE computers DROP COLUMN IF EXISTS require_foreground_consent".to_owned(),
            );
        }
        if release < 83 {
            statements.push("DROP TABLE IF EXISTS deferred_wakes".to_owned());
        }
        for statement in statements {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&mut *admin)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(release)
            .execute(&mut *admin)
            .await
            .unwrap();

        let space = neha::id::Id::new();
        let (with_thread, without_thread, thread) = (
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
        );
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, $2, 'Offline Archive', 'owner', 'active', 0)",
        )
        .bind(space.to_string())
        .bind(format!("w19-offline-{release}"))
        .execute(&mut *admin)
        .await
        .unwrap();
        sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 4)")
            .bind(*space.as_uuid())
            .execute(&mut *admin)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, 'min_reader_version', $2)",
        )
        .bind(*space.as_uuid())
        .bind(release.to_string())
        .execute(&mut *admin)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO threads \
             (space_id, thread_id, group_id, author, preview, created, created_seq, \
              reply_count, participants_json, last_activity, last_activity_seq, last_run_status) \
             VALUES ($1, $2, 'g1', '{\"kind\":\"user\",\"id\":\"u1\"}', 'Legacy thread', \
                     100, 1, 0, '[]', 555, 1, 'idle')",
        )
        .bind(*space.as_uuid())
        .bind(thread.to_string())
        .execute(&mut *admin)
        .await
        .unwrap();
        for (task, thread_id, created) in [
            (with_thread, thread.to_string(), 100_i64),
            (without_thread, "missing-thread".to_owned(), 200_i64),
        ] {
            sqlx::query(
                "INSERT INTO tasks \
                 (space_id, task_id, group_id, root_message_id, thread_id, owner_id, state, \
                  created, changed_seq, tags_json, needs_json) \
                 VALUES ($1, $2, 'g1', $3, $3, 'u1', 'ready', $4, 1, '[]', '[]')",
            )
            .bind(*space.as_uuid())
            .bind(task.to_string())
            .bind(thread_id)
            .bind(created)
            .execute(&mut *admin)
            .await
            .unwrap();
        }

        let mut owner = fixture.owner.acquire().await.unwrap();
        if release >= 82 {
            run_migrate_schema(&mut owner, SchemaMigration::Expand)
                .await
                .unwrap();
            assert!(
                v84_schema_present(&mut owner).await.unwrap(),
                "--expand installs the schema 84 columns"
            );
            let before: Option<i64> = sqlx::query_scalar(
                "SELECT state_changed_at FROM tasks \
                 WHERE space_id = $1::uuid AND task_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(with_thread.to_string())
            .fetch_one(&mut *admin)
            .await
            .unwrap();
            assert!(
                before.is_none(),
                "--expand must not run the unscoped state_changed_at backfill"
            );
        }
        let report = run_migrate_schema(&mut owner, SchemaMigration::Offline)
            .await
            .unwrap();
        assert_eq!(report.phase, "offline");
        assert!(v84_schema_present(&mut owner).await.unwrap());
        drop(owner);

        let rows: Vec<(String, Option<i64>)> =
            sqlx::query_as("SELECT task_id, state_changed_at FROM tasks WHERE space_id = $1::uuid")
                .bind(*space.as_uuid())
                .fetch_all(&mut *admin)
                .await
                .unwrap();
        let values: BTreeMap<_, _> = rows.into_iter().collect();
        assert_eq!(
            values[&with_thread.to_string()],
            Some(555),
            "release {release}: the backfill inherits the Thread's last activity"
        );
        assert_eq!(
            values[&without_thread.to_string()],
            Some(200),
            "release {release}: a Task without a Thread falls back to its creation time"
        );
        drop(admin);
        fixture.cleanup(&url).await;
    }

    #[tokio::test]
    async fn offline_migration_backfills_schema_84_task_state_changed_at_from_schema_83() {
        assert_offline_backfills_task_state_changed_at(83).await;
    }

    #[tokio::test]
    async fn offline_migration_backfills_schema_84_task_state_changed_at_from_schema_78() {
        assert_offline_backfills_task_state_changed_at(78).await;
    }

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
    async fn postgres_expand_and_contract_refuse_unsupported_host_and_space_baselines() {
        let Some(url) = test_database_url() else {
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();

        // 1. An un-contracted Space 51/51 cluster must be refused by both
        //    `--expand` and `--contract`.
        {
            let mut conn = admin.acquire().await.unwrap();
            sqlx::query("UPDATE neha_schema SET version = 51, min_reader_version = 51")
                .execute(&mut *conn)
                .await
                .unwrap();
            let expand_err = run_migrate_schema(&mut conn, SchemaMigration::Expand)
                .await
                .unwrap_err();
            assert!(
                expand_err.to_string().contains(&format!(
                    "Space {OLDEST_SUPPORTED_SPACE_VERSION} through {SCHEMA_VERSION}"
                )),
                "expected v51 expand refusal: {expand_err}"
            );
            let contract_err = run_migrate_schema(&mut conn, SchemaMigration::Contract)
                .await
                .unwrap_err();
            assert!(
                contract_err.to_string().contains(&format!(
                    "Space {OLDEST_SUPPORTED_SPACE_VERSION} through {SCHEMA_VERSION}"
                )),
                "expected v51 contract refusal: {contract_err}"
            );
            sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                .bind(SCHEMA_VERSION)
                .execute(&mut *conn)
                .await
                .unwrap();
        }

        // 2. Host H-2 without required schema 15/16 baseline objects is refused.
        {
            let mut transaction = admin.begin().await.unwrap();
            for statement in [
                "ALTER TABLE host_spaces DROP COLUMN IF EXISTS compute_pool",
                "DROP TABLE IF EXISTS host_plugin_settings",
                "DROP TABLE IF EXISTS host_mcp_oauth_clients",
            ] {
                sqlx::query(sqlx::AssertSqlSafe(statement))
                    .execute(&mut *transaction)
                    .await
                    .unwrap();
            }
            sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
                .bind(HOST_SCHEMA_VERSION - 2)
                .execute(&mut *transaction)
                .await
                .unwrap();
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
        }

        // 3. Host 10 is refused by both startup version verification and expand.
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
    async fn postgres_v39_expand_and_contract_drop_retired_tables_and_advance_versions() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL schema rollout: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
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
            "ALTER TABLE space_settings DROP COLUMN limits_json",
            "ALTER TABLE user_preferences DROP COLUMN web_search_json",
            "ALTER TABLE runs DROP COLUMN usage_web_search_requests",
            "ALTER TABLE usage_records DROP COLUMN web_search_requests",
            "ALTER TABLE computers DROP COLUMN update_policy",
            "ALTER TABLE computers DROP COLUMN app_grants_json",
            "ALTER TABLE computers DROP COLUMN require_foreground_consent",
            "DROP TABLE IF EXISTS memory_tombstones",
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

        let refused = crate::postgres::schema::initialize_with_role(&admin, Some("neha_runtime"))
            .await
            .unwrap_err();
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
            super::v82_schema_present(&mut transaction).await.unwrap(),
            "expand must add the schema 82 computers application policy columns"
        );
        assert!(
            super::v83_schema_present(&mut transaction).await.unwrap(),
            "expand must add the schema 83 deferred_wakes table"
        );
        assert!(
            super::v84_schema_present(&mut transaction).await.unwrap(),
            "expand must add the schema 84 thread/task archive columns"
        );
        assert!(
            super::v69_schema_present(&mut transaction).await.unwrap(),
            "expand must add the schema 69 usage-total objects"
        );
        assert!(
            super::v76_schema_present(&mut transaction).await.unwrap(),
            "expand must add the schema 76 memory-tombstones table and scope index"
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
        crate::postgres::schema::initialize_with_role(&admin, Some("neha_runtime"))
            .await
            .unwrap();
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

    /// Proves the schema 70/71 rollout end to end on a real PostgreSQL schema
    /// from the oldest supported baseline: `--expand` installs the additive
    /// schema 70 reservation table and schema 71 coding-conversation columns
    /// while the physical baseline stays at `OLDEST_SUPPORTED_SPACE_VERSION`,
    /// and `--contract` advances `min_reader_version` to the current schema
    /// without rebuilding the schema 69 exact usage/cost totals, which the
    /// supported baseline already keeps live and exact.
    #[tokio::test]
    async fn postgres_v69_expand_installs_v70_v71_and_keeps_exact_totals_until_contract() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL v69 rollout test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };

        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();

        // Rewind to an authentic N-2 (69/69) baseline predating the additive
        // schema 70 reservation table and schema 71 conversation columns. The
        // schema 69 usage-total tables belong to that supported baseline, so
        // they are never dropped here.
        for statement in [
            "DROP TABLE bot_workspace_dir_reservations",
            "ALTER TABLE background_processes DROP COLUMN agent_tool",
            "ALTER TABLE background_processes DROP COLUMN agent_session_id",
            "ALTER TABLE background_processes DROP COLUMN conversation_snapshot",
            "DROP TABLE IF EXISTS memory_tombstones",
            "ALTER TABLE tasks DROP COLUMN state_reason",
            "ALTER TABLE tasks DROP COLUMN state_history_json",
            "ALTER TABLE tasks DROP COLUMN archived_at",
            "ALTER TABLE tasks DROP COLUMN state_changed_at",
            "ALTER TABLE threads DROP COLUMN archived_at",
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
            "the oldest supported baseline keeps every baseline table"
        );
        assert!(
            super::baseline_space_catalog_present(&mut conn)
                .await
                .unwrap(),
            "the oldest supported baseline keeps every baseline catalog object"
        );
        assert!(super::v63_schema_present(&mut conn).await.unwrap());
        assert!(super::v64_schema_present(&mut conn).await.unwrap());
        assert!(super::v65_schema_present(&mut conn).await.unwrap());
        assert!(super::v66_schema_present(&mut conn).await.unwrap());
        assert!(super::v67_schema_present(&mut conn).await.unwrap());
        assert!(super::v68_schema_present(&mut conn).await.unwrap());
        assert!(
            super::v69_schema_present(&mut conn).await.unwrap(),
            "the supported baseline keeps the schema 69 exact usage-total tables"
        );
        assert!(
            !super::v70_schema_present(&mut conn).await.unwrap(),
            "the oldest supported baseline lacks the schema 70 reservation table"
        );
        assert!(
            !super::v71_schema_present(&mut conn).await.unwrap(),
            "the oldest supported baseline lacks the schema 71 conversation columns"
        );
        assert!(
            !super::v76_schema_present(&mut conn).await.unwrap(),
            "the oldest supported baseline lacks the schema 76 memory-tombstone table"
        );

        // One Space carrying one sentinel row in each schema 69 exact totals
        // table. These rows carry distinctive values no backfill would ever
        // produce, and a schema 69 contract rewrite would delete them first.
        let space = neha::id::Id::new();
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, 'v69-window', 'V69 Window', 'owner', 'active', 0)",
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
                "INSERT INTO bot_usage_totals \
                 (space_id, bot_id, since_started_at, uncached_input_hi, uncached_input_lo, \
                  cache_read_hi, cache_read_lo, cache_write_hi, cache_write_lo, output_hi, \
                  output_lo, reasoning_hi, reasoning_lo, web_search_requests_hi, \
                  web_search_requests_lo) \
                 VALUES ($1, 'sentinel-bot', 100, 7, 654321001, 8, 654321002, 9, 654321003, \
                         10, 654321004, 11, 654321005, 12, 654321006)",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO bot_usage_cost_totals \
                 (space_id, acting_user_id, bot_id, total_cost_hi, total_cost_lo, \
                  cache_savings_hi, cache_savings_lo) \
                 VALUES ($1, 'sentinel-user', 'sentinel-bot', 13, 654321007, 14, 654321008)",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        let totals_baseline = read_exact_usage_totals(&mut conn, space).await;
        assert!(
            totals_baseline.0.contains("sentinel-bot"),
            "the seeded usage-total sentinel must be readable: {}",
            totals_baseline.0
        );
        assert!(
            totals_baseline.1.contains("sentinel-bot"),
            "the seeded cost-total sentinel must be readable: {}",
            totals_baseline.1
        );

        // 1. Expand keeps the N-2 physical baseline and installs the additive
        //    schema 70 reservation table plus the schema 71 conversation
        //    columns. The schema 69 totals stay exactly as written, so an N-2
        //    reader keeps serving the live exact totals.
        let expanded = run_migrate_schema(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(expanded.space_version, OLDEST_SUPPORTED_SPACE_VERSION);
        assert_eq!(
            expanded.space_min_reader_version,
            OLDEST_SUPPORTED_SPACE_VERSION
        );
        assert!(
            super::v70_schema_present(&mut conn).await.unwrap(),
            "expand must install the schema 70 reservation table"
        );
        assert!(
            super::v71_schema_present(&mut conn).await.unwrap(),
            "expand must install the schema 71 conversation columns"
        );
        assert!(
            super::v76_schema_present(&mut conn).await.unwrap(),
            "expand must install the schema 76 memory-tombstone table and scope index"
        );
        assert!(super::clean_space_indexes_valid(&mut conn).await.unwrap());
        assert_eq!(
            read_exact_usage_totals(&mut conn, space).await,
            totals_baseline,
            "expand must not rewrite the live exact totals"
        );

        // 2. Contract advances both versions to `SCHEMA_VERSION` and drops the
        //    retired tables. `space_min_reader_version` was already 69, so the
        //    schema 69 backfill is skipped and both sentinel rows survive
        //    byte-for-byte.
        let contracted = run_migrate_schema(&mut conn, SchemaMigration::Contract)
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
        assert_eq!(
            read_exact_usage_totals(&mut conn, space).await,
            totals_baseline,
            "contract from a supported baseline must not rebuild the exact totals"
        );
        assert_eq!(
            count_space_rows(&mut conn, space, "bot_usage_totals").await,
            1,
            "contract must not add or duplicate usage-total rows"
        );
        assert_eq!(
            count_space_rows(&mut conn, space, "bot_usage_cost_totals").await,
            1,
            "contract must not add or duplicate cost-total rows"
        );

        // 3. A repeated contract on the contracted record and a repeated
        //    expand are both strict no-ops for the exact totals.
        run_migrate_schema(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap();
        assert_eq!(
            read_exact_usage_totals(&mut conn, space).await,
            totals_baseline,
            "a repeated contract must not rebuild the exact totals"
        );
        run_migrate_schema(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(
            read_version(&mut conn, "neha_schema").await.unwrap(),
            (SCHEMA_VERSION, Some(SCHEMA_VERSION))
        );
        assert_eq!(
            read_exact_usage_totals(&mut conn, space).await,
            totals_baseline,
            "a post-contract expand must not rewrite the exact totals"
        );

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    /// A schema 75 writer predates the Memory tombstone projection. Online
    /// expand no longer reaches it (the window is the previous two schemas),
    /// so its deletions are caught up by the offline contract, which still
    /// serves every supported source.
    #[tokio::test]
    async fn offline_contract_catches_up_memory_deletions_from_a_previous_writer() {
        use neha::id::Id;
        use neha::memory::MemoryScope;
        use neha::record::{Author, EventDraft, EventKind};
        use neha_record_sql::store::{AppendRequest, Store};
        use serde_json::json;
        use std::sync::Arc;

        let Some(url) = test_database_url() else {
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();
        let (space, bot, user, memory) = (Id::new(), Id::new(), Id::new(), Id::new());
        sqlx::query(
            "INSERT INTO host_spaces (id, address, name, owner_account_id, status, created_at) \
                     VALUES ($1, 'memories', 'Memories', 'owner', 'active', 0)",
        )
        .bind(*space.as_uuid())
        .execute(&mut *conn)
        .await
        .unwrap();
        // Establish the live Bot and User that the memory belongs to before
        // rewinding to the previous release's schema gate.
        let (computer, chat) = (Id::new(), Id::new());
        let store = Arc::new(
            Store::open_postgres((*runtime).clone(), space)
                .await
                .unwrap(),
        );
        {
            let projected = store.open_projected().await.unwrap();
            projected
                .append(AppendRequest::new(
                    Id::new(),
                    "old-memory-writer:setup",
                    vec![
                        EventDraft::new(
                            EventKind::UserJoined,
                            Author::User(user),
                            json!({"display_name": "Ada", "is_admin": true}),
                        ),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(user),
                            json!({
                                "computer": computer,
                                "owner": user,
                                "kind": "hosted",
                                "workspace": "/tmp/workspace",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::BotCreated,
                            Author::User(user),
                            json!({
                                "bot": bot,
                                "owner": user,
                                "name": "Scout",
                                "computer": computer,
                                "chat": chat,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ChatCreated,
                            Author::User(user),
                            json!({"chat": chat, "owner": user, "bot": bot}),
                        ),
                    ],
                ))
                .await
                .unwrap();
        }
        drop(store);
        // A pre-76 writer records the memory events without updating the new
        // table. Rewind the schema gate and seed them the way its append left
        // them, after the live setup rows exist.
        sqlx::query("UPDATE neha_schema SET version = 75, min_reader_version = 75")
            .execute(&mut *conn)
            .await
            .unwrap();
        let last_seq: i64 =
            sqlx::query_scalar("SELECT last_seq FROM space_cursors WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_one(&mut *conn)
                .await
                .unwrap();
        let events = [
            (
                EventKind::MemoryAdded,
                Author::Bot(bot),
                Some(user),
                json!({
                    "memory":memory, "bot":bot, "kind":"note", "scope":"owner",
                    "acting":user, "author":bot, "author_bot":true, "source":Id::new(),
                    "source_kind":"run", "text":"removed during rollout"
                }),
            ),
            (
                EventKind::MemoryRemoved,
                Author::User(user),
                None,
                json!({"memory":memory}),
            ),
        ];
        let event_count = events.len() as i64;
        {
            let mut tx = conn.begin().await.unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(space.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            for (offset, (kind, author, acting, data)) in events.into_iter().enumerate() {
                let seq = last_seq + offset as i64 + 1;
                sqlx::query(
                    "INSERT INTO events (space_id, seq, kind, class, version, at, author, acting, command, data) \
                     VALUES ($1, $2, $3, $4, $5, 0, $6, $7, $8, $9)",
                )
                .bind(*space.as_uuid())
                .bind(seq)
                .bind(kind.as_str())
                .bind(kind.class().as_str())
                .bind(i64::from(neha::record::KIND_VERSION))
                .bind(serde_json::to_string(&author).unwrap())
                .bind(acting.map(|id| id.to_string()))
                .bind(Id::new().to_string())
                .bind(serde_json::to_string(&data).unwrap())
                .execute(&mut *tx)
                .await
                .unwrap();
            }
            sqlx::query("UPDATE space_cursors SET last_seq = $2 WHERE space_id = $1")
                .bind(*space.as_uuid())
                .bind(last_seq + event_count)
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        // Offline migration requires every Pod stopped; the setup Store's
        // lease row is the only live heartbeat in this disposable database.
        sqlx::query("DELETE FROM cluster_nodes")
            .execute(&mut *conn)
            .await
            .unwrap();
        assert_eq!(
            count_space_rows(&mut conn, space, "memory_tombstones").await,
            0
        );
        run_migrate_schema(&mut conn, SchemaMigration::Offline)
            .await
            .unwrap();
        assert_eq!(
            count_space_rows(&mut conn, space, "memory_tombstones").await,
            1
        );
        let store = Store::open_postgres((*runtime).clone(), space)
            .await
            .unwrap();
        let reader = store.reader();
        assert_eq!(
            reader
                .user_removed_memories(bot, MemoryScope::Owner, None, user, 1)
                .await
                .unwrap(),
            ["removed during rollout"]
        );
        drop(store);
        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn offline_upgrade_backfills_event_facts_and_run_steers_from_a_schema_76_writer() {
        use neha::id::Id;
        use neha::record::{Author, EventDraft, EventKind};
        use neha::time::Timestamp;
        use neha_record_sql::store::{AppendRequest, Store};
        use serde_json::json;

        let Some(url) = test_database_url() else {
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();
        // Seed a partially expanded v76 database. The current Store can only
        // open the fixture before we rewind the reader gate below N-2.
        let space = Id::new();
        let owner = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let root = Id::new();
        let origin_message = Id::new();
        let task_clean = Id::new();
        let task_clean2 = Id::new();
        let task_tainted = Id::new();
        let work = Id::new();
        let work2 = Id::new();
        let pruned_work = Id::new();
        let watch_work = Id::new();
        let run1 = Id::new();
        let run2 = Id::new();
        let run3 = Id::new();
        let run4 = Id::new();
        let run5 = Id::new();
        let steer = Id::new();
        let deleted_run = Id::new();
        let deleted_steer = Id::new();
        let sentinel_author = Id::new();
        let due = Timestamp::from_microseconds(4_102_444_800_000_000).unwrap();
        let schedule_trigger =
            serde_json::to_string(&json!({"kind": "schedule", "at": due})).unwrap();
        let watch_trigger = serde_json::to_string(
            &json!({"kind": "watch", "command": "echo ok", "every_seconds": 300}),
        )
        .unwrap();
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, 'event-facts', 'Event Facts', 'owner', 'active', 0)",
        )
        .bind(space.to_string())
        .execute(&mut *conn)
        .await
        .unwrap();

        let store = Store::open_postgres((*runtime).clone(), space)
            .await
            .unwrap();
        let appended = store
            .append(AppendRequest::new(
                Id::new(),
                "old-event-facts-writer",
                vec![
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({
                            "task": task_clean,
                            "group": group,
                            "root_message": root,
                            "owner": owner,
                            "state": "ready",
                            "origin_message": origin_message,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({
                            "task": task_clean2,
                            "group": group,
                            "root_message": root,
                            "owner": owner,
                            "state": "ready",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({
                            "task": task_tainted,
                            "group": group,
                            "root_message": root,
                            "owner": owner,
                            "state": "ready",
                            "external_taint": true,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        json!({
                            "work": work,
                            "bot": bot,
                            "conversation": chat,
                            "creator": owner,
                            "name": "scheduled",
                            "trigger": {"kind": "schedule", "at": due},
                            "prompt": "work prompt",
                            "time_zone": "UTC",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run1,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root,
                            "origin": "automation",
                            "automation": work,
                            "locale": "zh-CN",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run": run1, "status": "succeeded"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run2,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root,
                            "origin": "subagent",
                            "subagent_parent": run1,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunSteered,
                        Author::User(owner),
                        json!({"run": run1, "message": steer}),
                    ),
                    EventDraft::new(
                        EventKind::RunSteered,
                        Author::User(owner),
                        json!({"run": deleted_run, "message": deleted_steer}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run3,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root,
                            "origin": "automation",
                            "automation": pruned_work,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run": run3, "status": "succeeded"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run4,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root,
                            "origin": "subagent_delivery",
                            "subagent_parent": run3,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run5,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root,
                            "origin": "automation",
                            "automation": watch_work,
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
        let event = |kind: EventKind, field: &str, id: Id| {
            appended
                .events
                .iter()
                .find(|event| event.kind == kind && event.data.get(field) == Some(&json!(id)))
                .unwrap_or_else(|| panic!("the batch recorded {kind:?} naming {id}"))
        };
        let run1_queued = event(EventKind::RunQueued, "run", run1);
        let run2_queued = event(EventKind::RunQueued, "run", run2);
        let run1_finished = event(EventKind::RunFinished, "run", run1);
        let run3_queued = event(EventKind::RunQueued, "run", run3);
        let run3_finished = event(EventKind::RunFinished, "run", run3);
        let run4_queued = event(EventKind::RunQueued, "run", run4);
        let run5_queued = event(EventKind::RunQueued, "run", run5);
        let steer_event = event(EventKind::RunSteered, "message", steer);
        let last_seq = appended.events.last().unwrap().seq.as_i64();
        drop(store);

        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            for task in [task_clean, task_clean2, task_tainted] {
                sqlx::query(
                    "INSERT INTO tasks \
                     (space_id, task_id, group_id, root_message_id, thread_id, owner_id, \
                      state, created, changed_seq, tags_json, needs_json) \
                     VALUES ($1, $2, $3, $4, $4, $5, 'ready', 0, 0, '[]', '[]')",
                )
                .bind(*space.as_uuid())
                .bind(task.to_string())
                .bind(group.to_string())
                .bind(root.to_string())
                .bind(owner.to_string())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            }
            for (standing, prompt_author, trigger) in [
                (work, None, schedule_trigger.as_str()),
                (
                    work2,
                    Some(sentinel_author.to_string()),
                    schedule_trigger.as_str(),
                ),
                (pruned_work, None, schedule_trigger.as_str()),
                (watch_work, None, watch_trigger.as_str()),
            ] {
                sqlx::query(
                    "INSERT INTO standing_works \
                     (space_id, work_id, bot_id, conversation_id, creator_id, name, \
                      trigger_json, prompt, prompt_author_id, time_zone, paused, done, \
                      failures, seq, trigger_generation) \
                     VALUES ($1, $2, $3, $4, $5, 'test', $6, 'prompt', $7, 'UTC', \
                             0, 0, 0, 0, 0)",
                )
                .bind(*space.as_uuid())
                .bind(standing.to_string())
                .bind(bot.to_string())
                .bind(chat.to_string())
                .bind(owner.to_string())
                .bind(trigger)
                .bind(prompt_author)
                .execute(tx.conn_mut())
                .await
                .unwrap();
            }
            for (run, origin, automation_work, parent, status, seq, usage_seq) in [
                (
                    run1,
                    "automation",
                    Some(work),
                    None,
                    "succeeded",
                    run1_queued.seq.as_i64(),
                    run1_finished.seq.as_i64(),
                ),
                (
                    run2,
                    "subagent",
                    None,
                    Some(run1),
                    "running",
                    run2_queued.seq.as_i64(),
                    0,
                ),
                (
                    run3,
                    "automation",
                    Some(pruned_work),
                    None,
                    "succeeded",
                    run3_queued.seq.as_i64(),
                    run3_finished.seq.as_i64(),
                ),
                (
                    run4,
                    "subagent_delivery",
                    None,
                    Some(run3),
                    "running",
                    run4_queued.seq.as_i64(),
                    0,
                ),
                (
                    run5,
                    "automation",
                    Some(watch_work),
                    None,
                    "running",
                    run5_queued.seq.as_i64(),
                    0,
                ),
            ] {
                sqlx::query(
                    "INSERT INTO runs \
                     (space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                      origin, quiet, standing_work_id, subagent_parent, status, seq, \
                      usage_seq, cwd_writable, usage_uncached_input, usage_cache_read, \
                      usage_cache_write, usage_output, usage_reasoning, steps_json, \
                      plan_json, finished_at) \
                     VALUES ($1, $2, $3, $4, $5, 'cmd', 'msg', $6, 0, $7, $8, $9, $10, \
                             $11, 0, 0, 0, 0, 0, 0, '[]', '[]', NULL)",
                )
                .bind(*space.as_uuid())
                .bind(run.to_string())
                .bind(chat.to_string())
                .bind(bot.to_string())
                .bind(owner.to_string())
                .bind(origin)
                .bind(automation_work.map(|work| work.to_string()))
                .bind(parent.map(|parent| parent.to_string()))
                .bind(status)
                .bind(seq)
                .bind(usage_seq)
                .execute(tx.conn_mut())
                .await
                .unwrap();
            }
            sqlx::query(
                "INSERT INTO meta (space_id, key, value) VALUES ($1, 'projection_seq', $2) \
                 ON CONFLICT (space_id, key) DO UPDATE SET value = EXCLUDED.value",
            )
            .bind(*space.as_uuid())
            .bind(last_seq.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            // A schema 77 writer during the rollout already recorded a few
            // facts; migration must keep those values and fill only NULLs.
            sqlx::query("UPDATE tasks SET external_taint = 1 WHERE space_id = $1 AND task_id = $2")
                .bind(*space.as_uuid())
                .bind(task_clean.to_string())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            sqlx::query("UPDATE runs SET locale = 'keep' WHERE space_id = $1 AND run_id = $2")
                .bind(*space.as_uuid())
                .bind(run1.to_string())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }

        // A v76 writer is no longer eligible for rolling expand. Refusing
        // it must leave the partially populated facts untouched.
        sqlx::query("UPDATE neha_schema SET version = 76, min_reader_version = 76")
            .execute(&mut *conn)
            .await
            .unwrap();
        let refusal = run_migrate_schema(&mut conn, SchemaMigration::Expand)
            .await
            .expect_err("schema 76 requires offline migration");
        assert!(refusal.to_string().contains("--offline"), "{refusal}");
        assert_eq!(
            count_space_rows(&mut conn, space, "run_steers").await,
            0,
            "expand must not seed run_steers before contract"
        );
        let run1_facts: (Option<i64>, Option<String>, Option<String>, Option<i64>) =
            sqlx::query_as(
                "SELECT queued_at, locale, origin_automation_id, finished_at \
                 FROM runs WHERE space_id = $1 AND run_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(run1.to_string())
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert_eq!(
            run1_facts,
            (None, Some("keep".to_owned()), None, None),
            "expand must not backfill schema 77 event facts before contract"
        );

        // The setup Store was the only live node in this isolated schema.
        sqlx::query("DELETE FROM cluster_nodes")
            .execute(&mut *conn)
            .await
            .unwrap();
        run_migrate_schema(&mut conn, SchemaMigration::Offline)
            .await
            .unwrap();
        for (task, expected) in [
            (task_clean, (Some(1), Some(origin_message.to_string()))),
            (task_clean2, (Some(0), None)),
            (task_tainted, (Some(1), None)),
        ] {
            let actual: (Option<i32>, Option<String>) = sqlx::query_as(
                "SELECT external_taint, origin_message_id FROM tasks \
                 WHERE space_id = $1 AND task_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(task.to_string())
            .fetch_one(&mut *conn)
            .await
            .unwrap();
            assert_eq!(
                (actual.0.map(i64::from), actual.1),
                expected,
                "Task {task} event facts"
            );
        }
        for (run, expected, message) in [
            (
                run1,
                (
                    Some(run1_queued.at.as_microseconds()),
                    Some("keep".to_owned()),
                    Some(work.to_string()),
                    Some(run1_finished.at.as_microseconds()),
                ),
                "run1 keeps the recorded locale and backfills its missing facts",
            ),
            (
                run2,
                (
                    Some(run2_queued.at.as_microseconds()),
                    None,
                    Some(work.to_string()),
                    None,
                ),
                "run2 inherits the Schedule lineage from its parent Run",
            ),
            (
                run3,
                (
                    Some(run3_queued.at.as_microseconds()),
                    None,
                    Some(pruned_work.to_string()),
                    Some(run3_finished.at.as_microseconds()),
                ),
                "run3 matches the Schedule seeded from standing_works after its AutomationAdded was pruned",
            ),
            (
                run4,
                (
                    Some(run4_queued.at.as_microseconds()),
                    None,
                    Some(pruned_work.to_string()),
                    None,
                ),
                "run4 inherits the seeded Schedule lineage through its parent Run",
            ),
            (
                run5,
                (Some(run5_queued.at.as_microseconds()), None, None, None),
                "a Watcher standing_works row must not grant Schedule lineage",
            ),
        ] {
            let actual: (Option<i64>, Option<String>, Option<String>, Option<i64>) =
                sqlx::query_as(
                    "SELECT queued_at, locale, origin_automation_id, finished_at \
                     FROM runs WHERE space_id = $1 AND run_id = $2",
                )
                .bind(*space.as_uuid())
                .bind(run.to_string())
                .fetch_one(&mut *conn)
                .await
                .unwrap();
            assert_eq!(actual, expected, "{message}");
        }
        let authors: Vec<(String, Option<String>)> = sqlx::query_as(
            "SELECT work_id, prompt_author_id FROM standing_works \
             WHERE space_id = $1 ORDER BY work_id",
        )
        .bind(*space.as_uuid())
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        let mut expected_authors = vec![
            (work.to_string(), Some(owner.to_string())),
            (work2.to_string(), Some(sentinel_author.to_string())),
            (pruned_work.to_string(), None),
            (watch_work.to_string(), None),
        ];
        expected_authors.sort();
        assert_eq!(authors, expected_authors);
        let steers: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT run_id, message_id, seq FROM run_steers \
             WHERE space_id = $1 ORDER BY run_id, message_id",
        )
        .bind(*space.as_uuid())
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        assert_eq!(
            steers,
            vec![(
                run1.to_string(),
                steer.to_string(),
                steer_event.seq.as_i64()
            )],
            "offline migration seeds live run_steers rows and drops a deleted Run's steer"
        );
        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn offline_and_contract_preserve_space_limits_from_a_previous_writer() {
        use neha::id::Id;

        let Some(url) = test_database_url() else {
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();
        sqlx::query("ALTER TABLE space_settings DROP COLUMN limits_json")
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query("UPDATE neha_schema SET version = 79, min_reader_version = 79")
            .execute(&mut *conn)
            .await
            .unwrap();

        let space = Id::new();
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, 'space-limits-contract', 'Space Limits', 'owner', 'active', 0)",
        )
        .bind(space.to_string())
        .execute(&mut *conn)
        .await
        .unwrap();

        // The schema-79 writer names no limits_json column, leaving NULL.
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO space_settings \
                 (space_id, singleton, standing_work_paused, user_order_json, \
                  computer_order_json, group_order_json, updated_seq) \
                 VALUES ($1, 'singleton', 0, '[]', '[]', '[]', 7)",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        // A schema-79 source is below the rolling window (80 through 82), so
        // it upgrades offline in one pass.
        run_migrate_schema(&mut conn, SchemaMigration::Offline)
            .await
            .unwrap();
        assert!(super::v80_schema_present(&mut conn).await.unwrap());
        assert!(super::v81_schema_present(&mut conn).await.unwrap());
        assert!(super::v82_schema_present(&mut conn).await.unwrap());
        assert!(super::v83_schema_present(&mut conn).await.unwrap());
        assert!(super::v84_schema_present(&mut conn).await.unwrap());

        // A writer that still names no limits_json column leaves it NULL;
        // contract preserves both rows.
        let limits = serde_json::json!({"max_concurrent_runs_per_bot": 5}).to_string();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query("UPDATE space_settings SET limits_json = $2 WHERE space_id = $1")
                .bind(*space.as_uuid())
                .bind(&limits)
                .execute(tx.conn_mut())
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        run_migrate_schema(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            let stored: Option<String> =
                sqlx::query_scalar("SELECT limits_json FROM space_settings WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            assert_eq!(
                stored.as_deref(),
                Some(limits.as_str()),
                "expand keeps the previous writer's limits JSON"
            );
            tx.commit().await.unwrap();
        }

        run_migrate_schema(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap();
        let versions: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
        assert_eq!(
            versions,
            (
                neha_record_sql::schema::SCHEMA_VERSION,
                neha_record_sql::schema::SCHEMA_VERSION
            )
        );
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            let stored: Option<String> =
                sqlx::query_scalar("SELECT limits_json FROM space_settings WHERE space_id = $1")
                    .bind(*space.as_uuid())
                    .fetch_one(tx.conn_mut())
                    .await
                    .unwrap();
            assert_eq!(
                stored.as_deref(),
                Some(limits.as_str()),
                "contract never rewrites or clears limits_json"
            );
            tx.commit().await.unwrap();
        }

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    /// `--expand` installs the schema 83 deferred wakes and schema 84 archive
    /// objects without touching the rows an N-1 writer keeps inserting;
    /// `--contract` preserves every application policy value a schema-82
    /// writer stored.
    #[tokio::test]
    async fn expand_and_contract_preserve_computer_app_policy_from_a_previous_writer() {
        use neha::id::Id;

        let Some(url) = test_database_url() else {
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();
        sqlx::query("DROP TABLE IF EXISTS deferred_wakes")
            .execute(&mut *conn)
            .await
            .unwrap();
        for statement in [
            "DROP INDEX IF EXISTS threads_group_archived_activity",
            "DROP INDEX IF EXISTS tasks_group_archived",
            "ALTER TABLE threads DROP COLUMN archived_at",
            "ALTER TABLE tasks DROP COLUMN archived_at",
            "ALTER TABLE tasks DROP COLUMN state_changed_at",
        ] {
            sqlx::query(statement).execute(&mut *conn).await.unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = 82, min_reader_version = 82")
            .execute(&mut *conn)
            .await
            .unwrap();

        let space = Id::new();
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, 'space-app-policy-contract', 'Space App Policy', 'owner', 'active', 0)",
        )
        .bind(space.to_string())
        .execute(&mut *conn)
        .await
        .unwrap();

        // A schema-82 writer may leave the application policy columns NULL;
        // schema 83 deferred wakes and schema 84 archive columns are absent.
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO computers \
                 (space_id, computer_id, owner_id, kind, workspace, name, sharing, is_space) \
                 VALUES ($1, 'pre81-computer', 'owner', 'local', '/tmp', 'Laptop', 'shared', 0)",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        run_migrate_schema(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        assert!(super::v82_schema_present(&mut conn).await.unwrap());
        assert!(super::v83_schema_present(&mut conn).await.unwrap());
        assert!(super::v84_schema_present(&mut conn).await.unwrap());

        // A schema-82 writer records grants and the foreground policy while
        // expand installs the newer objects without rewriting them.
        let grants = r#"[{"app_id":"com.example.notes","app_name":"Notes","allow_foreground":true,"granted_at":1700000000000000}]"#;
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query(
                "UPDATE computers \
                 SET app_grants_json = $2, require_foreground_consent = 0 \
                 WHERE space_id = $1 AND computer_id = 'pre81-computer'",
            )
            .bind(*space.as_uuid())
            .bind(grants)
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        run_migrate_schema(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            let stored: (Option<String>, Option<i32>) = sqlx::query_as(
                "SELECT app_grants_json, require_foreground_consent FROM computers \
                 WHERE space_id = $1 AND computer_id = 'pre81-computer'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(
                stored,
                (Some(grants.to_owned()), Some(0)),
                "expand keeps the previous writer's application policy"
            );
            tx.commit().await.unwrap();
        }

        run_migrate_schema(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap();
        let versions: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
        assert_eq!(
            versions,
            (
                neha_record_sql::schema::SCHEMA_VERSION,
                neha_record_sql::schema::SCHEMA_VERSION
            )
        );
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            let stored: (Option<String>, Option<i32>) = sqlx::query_as(
                "SELECT app_grants_json, require_foreground_consent FROM computers \
                 WHERE space_id = $1 AND computer_id = 'pre81-computer'",
            )
            .bind(*space.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(
                stored,
                (Some(grants.to_owned()), Some(0)),
                "contract never rewrites or clears the application policy"
            );
            tx.commit().await.unwrap();
        }

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    /// `--expand` installs the nullable schema 78 `commands.actor_id` column
    /// without touching the rows an N-1 writer keeps inserting; `--contract`
    /// seeds each legacy receipt's actor from its `result["user"]` marker once
    /// those writers drained, and never overwrites a value a new writer stored.
    #[tokio::test]
    async fn offline_migration_backfills_schema_78_command_actors_from_a_previous_writer() {
        use neha::id::Id;

        let Some(url) = test_database_url() else {
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();
        sqlx::query("ALTER TABLE commands DROP COLUMN actor_id")
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE computer_workspace_archives DROP COLUMN multipart_upload_id")
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE space_settings DROP COLUMN limits_json")
            .execute(&mut *conn)
            .await
            .unwrap();
        for column in ["app_grants_json", "require_foreground_consent"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE computers DROP COLUMN {column}"
            )))
            .execute(&mut *conn)
            .await
            .unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = 77, min_reader_version = 77")
            .execute(&mut *conn)
            .await
            .unwrap();

        let space = Id::new();
        let owner = Id::new();
        let stored_actor = Id::new();
        let legacy_owned = Id::new();
        let legacy_malformed = Id::new();
        let legacy_markerless = Id::new();
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, 'command-actors', 'Command Actors', 'owner', 'active', 0)",
        )
        .bind(space.to_string())
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 4)")
            .bind(*space.as_uuid())
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query("INSERT INTO meta (space_id, key, value) VALUES ($1, 'projection_seq', '4')")
            .bind(*space.as_uuid())
            .execute(&mut *conn)
            .await
            .unwrap();

        // The previous writer named only the columns it knew and recorded the
        // acting User inside the result JSON.
        for (command, result) in [
            (
                legacy_owned,
                serde_json::json!({"user": owner, "status": "done"}).to_string(),
            ),
            (
                legacy_malformed,
                serde_json::json!({"user": "not-an-id"}).to_string(),
            ),
            (
                legacy_markerless,
                serde_json::json!({"status": "done"}).to_string(),
            ),
        ] {
            sqlx::query(
                "INSERT INTO commands (space_id, command_id, fingerprint, first_seq, last_seq, result) \
                 VALUES ($1, $2, 'legacy', 0, 0, $3)",
            )
            .bind(*space.as_uuid())
            .bind(command.to_string())
            .bind(result)
            .execute(&mut *conn)
            .await
            .unwrap();
        }

        // Schema 77 is below the rolling window, so `--expand` must point to
        // the offline migration, which installs the newer columns and backfills
        // command actors in one pass.
        let expand_err = run_migrate_schema(&mut conn, SchemaMigration::Expand)
            .await
            .expect_err("schema 77 requires offline migration");
        assert!(
            expand_err.to_string().contains("--offline"),
            "{expand_err:?}"
        );
        run_migrate_schema(&mut conn, SchemaMigration::Offline)
            .await
            .unwrap();
        assert!(
            v78_schema_present(&mut conn).await.unwrap(),
            "offline migration installs the command actor column"
        );
        assert!(
            v79_schema_present(&mut conn).await.unwrap(),
            "offline migration installs the archive multipart upload column"
        );
        assert!(
            v80_schema_present(&mut conn).await.unwrap(),
            "offline migration installs the space limits column"
        );
        assert!(
            v81_schema_present(&mut conn).await.unwrap(),
            "offline migration installs the Task state columns"
        );
        assert!(
            v82_schema_present(&mut conn).await.unwrap(),
            "offline migration installs the application policy columns"
        );
        assert!(
            v83_schema_present(&mut conn).await.unwrap(),
            "offline migration installs the deferred_wakes table"
        );
        assert!(
            v84_schema_present(&mut conn).await.unwrap(),
            "offline migration installs the thread/task archive columns"
        );
        let actors = actor_map(read_command_actors(&mut conn, space).await);
        assert_eq!(
            actors,
            actor_map(vec![
                (legacy_markerless.to_string(), None),
                (legacy_malformed.to_string(), None),
                (legacy_owned.to_string(), Some(owner.to_string())),
            ]),
            "offline migration seeds a valid legacy marker and skips the rest"
        );

        // A value a schema 78+ writer stored survives a repeated migration.
        sqlx::query("UPDATE commands SET actor_id = $2 WHERE space_id = $1 AND command_id = $3")
            .bind(*space.as_uuid())
            .bind(stored_actor.to_string())
            .bind(legacy_markerless.to_string())
            .execute(&mut *conn)
            .await
            .unwrap();
        run_migrate_schema(&mut conn, SchemaMigration::Offline)
            .await
            .unwrap();
        let actors = actor_map(read_command_actors(&mut conn, space).await);
        assert_eq!(
            actors,
            actor_map(vec![
                (
                    legacy_markerless.to_string(),
                    Some(stored_actor.to_string())
                ),
                (legacy_malformed.to_string(), None),
                (legacy_owned.to_string(), Some(owner.to_string())),
            ]),
            "repeated offline migration keeps a stored actor"
        );

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    fn actor_map(actors: Vec<(String, Option<String>)>) -> BTreeMap<String, Option<String>> {
        actors.into_iter().collect()
    }

    /// Reads one Space's `(command_id, actor_id)` receipts in command order.
    async fn read_command_actors(
        conn: &mut sqlx::PgConnection,
        space: neha::id::Id,
    ) -> Vec<(String, Option<String>)> {
        sqlx::query_as(
            "SELECT command_id, actor_id FROM commands \
             WHERE space_id = $1::uuid ORDER BY command_id",
        )
        .bind(space.to_string())
        .fetch_all(&mut *conn)
        .await
        .unwrap()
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

    /// Reads every exact usage/cost total row for one Space as canonical text
    /// so a rollout that rewrites or adds any row is detectable.
    async fn read_exact_usage_totals(
        conn: &mut sqlx::PgConnection,
        space: neha::id::Id,
    ) -> (String, String) {
        let mut tx = conn.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        let usage: String = sqlx::query_scalar(
            "SELECT COALESCE(string_agg(to_jsonb(totals)::text, '|' ORDER BY totals.bot_id), '') \
             FROM bot_usage_totals totals WHERE totals.space_id = $1::uuid",
        )
        .bind(*space.as_uuid())
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let cost: String = sqlx::query_scalar(
            "SELECT COALESCE(string_agg(to_jsonb(totals)::text, '|' \
             ORDER BY totals.acting_user_id, totals.bot_id), '') \
             FROM bot_usage_cost_totals totals WHERE totals.space_id = $1::uuid",
        )
        .bind(*space.as_uuid())
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.rollback().await.unwrap();
        (usage, cost)
    }

    #[tokio::test]
    async fn postgres_contract_requires_the_runtime_role_before_finalizing() {
        let Some(url) = test_database_url() else {
            eprintln!("skipping PostgreSQL contract-role test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };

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
        let refused = super::apply_with_role(&mut transaction, SchemaMigration::Contract, None)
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
        // An interrupted Host index build must also be repaired, not just
        // skipped because an object with the expected name exists.
        sqlx::raw_sql(
            "DROP INDEX push_relay_channels_last_seen;
             INSERT INTO push_relay_channels(id,account_id,stream_token_hash,created_at,last_seen)
             VALUES ('a','account','a',1,1),('b','account','b',1,1)",
        )
        .execute(&admin)
        .await
        .unwrap();
        let invalid = sqlx::query("CREATE UNIQUE INDEX CONCURRENTLY push_relay_channels_last_seen ON push_relay_channels(last_seen)")
            .execute(&admin).await.unwrap_err();
        assert_eq!(
            invalid.as_database_error().unwrap().code().as_deref(),
            Some("23505")
        );
        // 2. Run full Expand on an autocommit connection: recovers INVALID
        // index, builds missing GIN index, and releases session advisory lock.
        let mut conn = admin.acquire().await.unwrap();
        run_migrate_schema(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        for index in [
            "approvals_run",
            "push_relay_channels_last_seen",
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
        // Verify session advisory lock `CONCURRENT_INDEX_SESSION_LOCK_KEY` was
        // cleanly released by trying to acquire it from a separate connection.
        let session_lock_key = i32::try_from(CONCURRENT_INDEX_SESSION_LOCK_KEY).unwrap();
        let mut peer = admin.acquire().await.unwrap();
        let locked_by_peer: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_lock($1, hashtext(current_schema()))")
                .bind(session_lock_key)
                .fetch_one(&mut *peer)
                .await
                .unwrap();
        assert!(
            locked_by_peer,
            "session advisory lock ({CONCURRENT_INDEX_SESSION_LOCK_KEY}) must be released after expand"
        );
        sqlx::query("SELECT pg_advisory_unlock($1, hashtext(current_schema()))")
            .bind(session_lock_key)
            .execute(&mut *peer)
            .await
            .unwrap();
        drop(peer);

        // 3. Run full Contract on an autocommit connection and verify the
        // session advisory lock is released cleanly.
        run_migrate_schema(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap();
        let mut peer = admin.acquire().await.unwrap();
        let locked_after_contract: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_lock($1, hashtext(current_schema()))")
                .bind(session_lock_key)
                .fetch_one(&mut *peer)
                .await
                .unwrap();
        assert!(
            locked_after_contract,
            "session advisory lock ({CONCURRENT_INDEX_SESSION_LOCK_KEY}) must be released after contract"
        );
        sqlx::query("SELECT pg_advisory_unlock($1, hashtext(current_schema()))")
            .bind(session_lock_key)
            .execute(&mut *peer)
            .await
            .unwrap();
        drop(peer);

        // 4. Verify session advisory lock `CONCURRENT_INDEX_SESSION_LOCK_KEY`
        // is still released when `apply()` returns an error (explicit rollback
        // before unlock).
        sqlx::query("UPDATE neha_schema SET version = $1")
            .bind(SCHEMA_VERSION - 3)
            .execute(&mut *conn)
            .await
            .unwrap();
        let failed = run_migrate_schema(&mut conn, SchemaMigration::Contract)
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
                .bind(session_lock_key)
                .fetch_one(&mut *peer)
                .await
                .unwrap();
        assert!(
            locked_after_error,
            "session advisory lock ({CONCURRENT_INDEX_SESSION_LOCK_KEY}) must be released after apply() error"
        );
        sqlx::query("SELECT pg_advisory_unlock($1, hashtext(current_schema()))")
            .bind(session_lock_key)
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
            let expand_error = run_migrate_schema(&mut conn, SchemaMigration::Expand)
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
            let contract_error = run_migrate_schema(&mut conn, SchemaMigration::Contract)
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

        // Rollout objects stay expandable: missing schema 65/66/67/68/71/72/73
        // plus 74/75/76 objects refuse contract with the expand guidance, and
        // expand installs them again.
        for statement in [
            "DROP TABLE IF EXISTS bot_template_links",
            "ALTER TABLE bots DROP COLUMN starter_prompts_json",
            "ALTER TABLE space_settings DROP COLUMN web_search_json",
            "ALTER TABLE space_settings DROP COLUMN limits_json",
            "ALTER TABLE user_preferences DROP COLUMN web_search_json",
            "ALTER TABLE runs DROP COLUMN usage_web_search_requests",
            "ALTER TABLE usage_records DROP COLUMN web_search_requests",
            "ALTER TABLE computers DROP COLUMN update_policy",
            "ALTER TABLE computers DROP COLUMN app_grants_json",
            "ALTER TABLE computers DROP COLUMN require_foreground_consent",
            "ALTER TABLE threads DROP COLUMN archived_at",
            "ALTER TABLE tasks DROP COLUMN archived_at",
            "ALTER TABLE tasks DROP COLUMN state_changed_at",
            "ALTER TABLE background_processes DROP COLUMN agent_tool",
            "ALTER TABLE background_processes DROP COLUMN agent_session_id",
            "ALTER TABLE background_processes DROP COLUMN conversation_snapshot",
            "ALTER TABLE messages DROP COLUMN source_channel",
            "ALTER TABLE tasks DROP COLUMN title",
            "ALTER TABLE groups DROP COLUMN archived",
            "DROP TABLE IF EXISTS read_watermarks",
            "ALTER TABLE background_processes DROP COLUMN origin_run_id",
            "ALTER TABLE background_processes DROP COLUMN externally_tainted",
            "DROP TABLE IF EXISTS memory_tombstones",
        ] {
            sqlx::query(statement).execute(&mut *conn).await.unwrap();
        }
        let contract_error = run_migrate_schema(&mut conn, SchemaMigration::Contract)
            .await
            .unwrap_err();
        assert!(
            matches!(&contract_error, PostgresError::Config(_))
                && contract_error.to_string().contains(
                    "schema 63/64/65/66/67/68/69/70/71/72/73/74/75/76/77/78/79/80/81/82/83/84 objects"
                )
                && contract_error
                    .to_string()
                    .contains("migrate-schema --expand"),
            "rollout contract: {contract_error}"
        );
        run_migrate_schema(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        assert!(super::v63_schema_present(&mut conn).await.unwrap());
        assert!(super::v64_schema_present(&mut conn).await.unwrap());
        assert!(super::v65_schema_present(&mut conn).await.unwrap());
        assert!(super::v66_schema_present(&mut conn).await.unwrap());
        assert!(super::v67_schema_present(&mut conn).await.unwrap());
        assert!(super::v68_schema_present(&mut conn).await.unwrap());
        assert!(super::v71_schema_present(&mut conn).await.unwrap());
        assert!(super::v72_schema_present(&mut conn).await.unwrap());
        assert!(super::v73_schema_present(&mut conn).await.unwrap());
        assert!(super::v74_schema_present(&mut conn).await.unwrap());
        assert!(super::v75_schema_present(&mut conn).await.unwrap());
        assert!(super::v76_schema_present(&mut conn).await.unwrap());
        assert!(super::v79_schema_present(&mut conn).await.unwrap());
        assert!(super::v80_schema_present(&mut conn).await.unwrap());
        assert!(super::v81_schema_present(&mut conn).await.unwrap());
        assert!(super::v82_schema_present(&mut conn).await.unwrap());
        assert!(super::v83_schema_present(&mut conn).await.unwrap());
        assert!(super::v84_schema_present(&mut conn).await.unwrap());
        assert!(super::clean_space_indexes_valid(&mut conn).await.unwrap());
        drop(conn);
        admin.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn post_contract_expand_and_host_contract_preserve_workspace_dirs() {
        use neha::id::Id;
        use serde_json::json;

        let Some(url) = test_database_url() else {
            return;
        };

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
            neha_record_sql::postgres::schema::expand_space_in_tx_for(
                &mut tx,
                Some("neha_runtime"),
            )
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

        // 2. While the Space schema is expanded at the oldest supported
        //    baseline, `--contract` advances to the current schema and keeps
        //    the authoritative schema 70 reservation table rows untouched.
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(OLDEST_SUPPORTED_SPACE_VERSION)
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
            // Seed the authoritative schema 70 reservations and a sentinel in
            // `bot_usage_totals` to prove that contracting from 70
            // (space_min == 70 >= 69) skips `backfill_usage_totals`.
            sqlx::query(
                "INSERT INTO bot_workspace_dir_reservations \
                 (space_id, computer_id, folder_name, owner_bot_id) VALUES \
                 ($1, $2, 'alpha', $3), ($1, $2, 'n1-idle-deleted', $4)",
            )
            .bind(*space.as_uuid())
            .bind(computer.to_string())
            .bind(live_bot.to_string())
            .bind(n1_deleted_bot.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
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

        run_migrate_schema(&mut conn, SchemaMigration::Contract)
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
                "contract must keep the schema 70 reservations"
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

        // 3. Post-contract (min_reader_version == SCHEMA_VERSION): live writers
        //    advance the canonical cursor, leave any legacy projection marker
        //    stale, and write new tombstones/moved reservations into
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
            sqlx::query(
                "INSERT INTO memory_tombstones \
                 (space_id, bot_id, scope, scope_id, acting_user_id, match_hash, text, removed_seq) \
                 VALUES ($1, $2, 'owner', '', $3, 'post-contract-sentinel', 'Keep post-contract tombstone', 25)",
            )
            .bind(*space.as_uuid())
            .bind(live_bot.to_string())
            .bind(Id::new().to_string())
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
        run_migrate_schema(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap();
        // Host-only `--contract` while the Space is already at the current schema.
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
            .bind(HOST_SCHEMA_VERSION - 1)
            .execute(&mut *conn)
            .await
            .unwrap();
        run_migrate_schema(&mut conn, SchemaMigration::Contract)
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
                "Host-only contract with the Space already current must not overwrite usage totals"
            );
            let tombstone_sentinel: Option<String> = sqlx::query_scalar(
                "SELECT text FROM memory_tombstones \
                 WHERE space_id = $1 AND bot_id = $2 AND match_hash = 'post-contract-sentinel'",
            )
            .bind(*space.as_uuid())
            .bind(live_bot.to_string())
            .fetch_optional(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(
                tombstone_sentinel.as_deref(),
                Some("Keep post-contract tombstone"),
                "post-contract expand and Host-only contract must never wipe schema 76 memory_tombstones"
            );
            tx.commit().await.unwrap();
        }

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn offline_migration_jumps_from_space_68_and_space_63_host_15_with_backfills_and_guards()
    {
        use neha::id::Id;
        use neha_record_sql::postgres::schema::OLDEST_MIGRATABLE_SPACE_VERSION;
        use serde_json::json;

        let Some(url) = test_database_url() else {
            return;
        };

        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();

        // 1. Simulate a Space 68 / Host 19 deployment with real runs, usage
        //    records, and legacy workspace-dir metadata, minus v69/v70/v71 DDL.
        let space = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, 'offline-v68', 'Offline V68', 'owner', 'active', 0)",
        )
        .bind(space.to_string())
        .execute(&mut *conn)
        .await
        .unwrap();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 10)")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO computers \
                 (space_id, computer_id, owner_id, kind, name, sharing, is_space) \
                 VALUES ($1, $2, 'owner', 'local', 'Dev', 'shared', 0)",
            )
            .bind(*space.as_uuid())
            .bind(computer.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO bots \
                 (space_id, bot_id, owner_id, access_json, manage_bots, name, \
                  workspace_dir, computer_id, chat_id, created, full_access, \
                  grants_json, read_grants_json, computer_access_json, \
                  skills_json, mcps_json, response_mode) \
                 VALUES ($1, $2, 'owner', '\"private\"', 0, 'Worker', \
                         'Worker', $3, $4, 0, 0, '[]', '[]', '[]', '[]', '[]', 'always')",
            )
            .bind(*space.as_uuid())
            .bind(bot.to_string())
            .bind(computer.to_string())
            .bind(chat.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO runs \
                 (space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                  origin, quiet, status, started_at, seq, usage_seq, cwd_writable, \
                  usage_uncached_input, usage_cache_read, usage_cache_write, \
                  usage_output, usage_reasoning, usage_web_search_requests, \
                  steps_json, plan_json) \
                 VALUES ($1, $2, $3, $4, 'owner', 'cmd-1', 'msg-1', \
                         'user', 0, 'succeeded', 1700000000, 3, 3, 0, \
                         120, 30, 10, 45, 5, 2, '[]', '[]')",
            )
            .bind(*space.as_uuid())
            .bind(run.to_string())
            .bind(chat.to_string())
            .bind(bot.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO usage_records \
                 (space_id, id, idempotency_key, created_at, month_key, day_key, \
                  acting_user_id, bot_id, run_id, call_kind, provider_scope, \
                  provider_id, provider_name, model_name, uncached_input, cache_read, \
                  cache_write, output, reasoning, web_search_requests, \
                  cost_micro_usd, cache_savings_micro_usd, pricing_status) \
                 VALUES ($1, $2, 'idem-1', 1700000000, '2026-12', '2026-12-24', \
                         'owner', $3, $4, 'chat', 'space', 'prov', 'Provider', 'gpt', \
                         120, 30, 10, 45, 5, 2, 4200, 300, 'exact')",
            )
            .bind(*space.as_uuid())
            .bind(Id::new().to_string())
            .bind(bot.to_string())
            .bind(run.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            for (key, value) in [
                ("projection_seq", "10".to_owned()),
                ("used_bot_workspace_dirs_complete_seq", "10".to_owned()),
                (
                    "used_bot_workspace_dirs",
                    r#"["worker","retired-dir"]"#.to_owned(),
                ),
                (
                    "used_bot_workspace_dirs_by_computer",
                    json!({ computer.to_string(): ["worker", "retired-dir"] }).to_string(),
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
            tx.commit().await.unwrap();
        }
        for ddl in [
            "DROP TABLE IF EXISTS bot_usage_totals",
            "DROP TABLE IF EXISTS bot_usage_cost_totals",
            "DROP INDEX IF EXISTS runs_started_at",
            "DROP TABLE IF EXISTS bot_workspace_dir_reservations",
            "ALTER TABLE background_processes DROP COLUMN IF EXISTS agent_tool",
            "ALTER TABLE background_processes DROP COLUMN IF EXISTS agent_session_id",
            "ALTER TABLE background_processes DROP COLUMN IF EXISTS conversation_snapshot",
            "DROP TABLE IF EXISTS memory_tombstones",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(ddl))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = 68, min_reader_version = 68")
            .execute(&mut *conn)
            .await
            .unwrap();

        // Online `--expand` refuses Space 68 and points directly to `--offline`.
        let expand_err = run_migrate_schema(&mut conn, SchemaMigration::Expand)
            .await
            .unwrap_err();
        assert!(
            expand_err.to_string().contains("migrate-schema --offline"),
            "expected --offline hint on Space 68 expand refusal: {expand_err}"
        );

        // An active Pod heartbeat (even with the CURRENT build label!) must block `--offline`.
        let active_pod = uuid::Uuid::new_v4();
        sqlx::query(
            "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining, app_version) \
             VALUES ($1, '127.0.0.1:7337', now(), false, $2)",
        )
        .bind(active_pod)
        .bind(neha_record_sql::schema::schema_build_label())
        .execute(&mut *conn)
        .await
        .unwrap();
        let active_err = run_migrate_schema(&mut conn, SchemaMigration::Offline)
            .await
            .unwrap_err();
        assert!(
            active_err
                .to_string()
                .contains("active Pod(s) still heartbeat"),
            "expected active node guard on --offline: {active_err}"
        );
        sqlx::query("DELETE FROM cluster_nodes WHERE pod_id = $1")
            .bind(active_pod)
            .execute(&mut *conn)
            .await
            .unwrap();

        // Run `--offline`: jumps 68 -> 71 with all DDL, indexes, and backfills.
        let report = run_migrate_schema(&mut conn, SchemaMigration::Offline)
            .await
            .unwrap();
        assert_eq!(report.phase, "offline");
        assert_eq!(report.space_version, SCHEMA_VERSION);
        assert_eq!(report.space_min_reader_version, SCHEMA_VERSION);
        assert_eq!(report.host_version, HOST_SCHEMA_VERSION);
        assert_eq!(report.host_min_reader_version, HOST_SCHEMA_VERSION);
        verify_schema_versions(&runtime).await.unwrap();
        assert!(
            super::v76_schema_present(&mut conn).await.unwrap(),
            "offline migration must install the schema 76 memory-tombstone table"
        );

        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&admin, space)
                .await
                .unwrap();
            let (uncached_lo, output_lo, web_lo): (i64, i64, i64) = sqlx::query_as(
                "SELECT uncached_input_lo, output_lo, web_search_requests_lo \
                 FROM bot_usage_totals WHERE space_id = $1 AND bot_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(bot.to_string())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!((uncached_lo, output_lo, web_lo), (120, 45, 2));
            let (cost_lo, savings_lo): (i64, i64) = sqlx::query_as(
                "SELECT total_cost_lo, cache_savings_lo FROM bot_usage_cost_totals \
                 WHERE space_id = $1 AND bot_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(bot.to_string())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!((cost_lo, savings_lo), (4200, 300));
            let reserved: Vec<String> = sqlx::query_scalar(
                "SELECT folder_name FROM bot_workspace_dir_reservations \
                 WHERE space_id = $1 ORDER BY folder_name",
            )
            .bind(*space.as_uuid())
            .fetch_all(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(reserved, vec!["retired-dir", "worker"]);
            tx.commit().await.unwrap();
        }

        // Re-running `--offline` on an already-current DB is idempotent and
        // preserves post-contract rows without re-running backfills.
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query(
                "UPDATE bot_usage_totals SET uncached_input_lo = 999 \
                 WHERE space_id = $1 AND bot_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(bot.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        let repeat = run_migrate_schema(&mut conn, SchemaMigration::Offline)
            .await
            .unwrap();
        assert_eq!(repeat.space_version, SCHEMA_VERSION);
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&admin, space)
                .await
                .unwrap();
            let sentinel: i64 = sqlx::query_scalar(
                "SELECT uncached_input_lo FROM bot_usage_totals \
                 WHERE space_id = $1 AND bot_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(bot.to_string())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!(sentinel, 999);
            tx.commit().await.unwrap();
        }

        // 2. Full jump from Required Upgrade Stop (Space 63 / Host 15) -> current,
        //    including v66 web-search columns and v67 lookup indexes.
        for ddl in [
            "DROP TABLE IF EXISTS p2p_peers",
            "DROP TABLE IF EXISTS bot_template_links",
            "ALTER TABLE bots DROP COLUMN IF EXISTS starter_prompts_json",
            "ALTER TABLE space_settings DROP COLUMN IF EXISTS web_search_json",
            "ALTER TABLE space_settings DROP COLUMN IF EXISTS limits_json",
            "ALTER TABLE user_preferences DROP COLUMN IF EXISTS web_search_json",
            "ALTER TABLE runs DROP COLUMN IF EXISTS usage_web_search_requests",
            "ALTER TABLE usage_records DROP COLUMN IF EXISTS web_search_requests",
            "DROP INDEX IF EXISTS approvals_bot",
            "DROP INDEX IF EXISTS compactions_bot",
            "DROP INDEX IF EXISTS library_pins_item",
            "DROP INDEX IF EXISTS library_pins_scope",
            "DROP INDEX IF EXISTS background_processes_owner_key",
            "DROP INDEX IF EXISTS usage_records_bot_created",
            "ALTER TABLE computers DROP COLUMN IF EXISTS update_policy",
            "ALTER TABLE computers DROP COLUMN IF EXISTS app_grants_json",
            "ALTER TABLE computers DROP COLUMN IF EXISTS require_foreground_consent",
            "DROP TABLE IF EXISTS bot_usage_totals",
            "DROP TABLE IF EXISTS bot_usage_cost_totals",
            "DROP INDEX IF EXISTS runs_started_at",
            "DROP TABLE IF EXISTS bot_workspace_dir_reservations",
            "ALTER TABLE background_processes DROP COLUMN IF EXISTS agent_tool",
            "ALTER TABLE background_processes DROP COLUMN IF EXISTS agent_session_id",
            "ALTER TABLE background_processes DROP COLUMN IF EXISTS conversation_snapshot",
            "DROP TABLE IF EXISTS host_plugin_settings",
            "DROP TABLE IF EXISTS host_mcp_oauth_clients",
            "ALTER TABLE space_invitations DROP COLUMN IF EXISTS landing_kind",
            "ALTER TABLE space_invitations DROP COLUMN IF EXISTS landing_id",
            "ALTER TABLE host_deployment_config DROP COLUMN IF EXISTS web_search_json",
            "ALTER TABLE host_deployment_config DROP COLUMN IF EXISTS sealed_web_search_api_key",
            "ALTER TABLE host_deployment_usage DROP COLUMN IF EXISTS web_search_requests",
            "DROP INDEX IF EXISTS host_spaces_custom_host",
            "ALTER TABLE host_spaces DROP COLUMN IF EXISTS custom_host",
            "DROP TABLE IF EXISTS host_account_credit_grants",
            "DROP TABLE IF EXISTS host_account_credits",
            "DROP INDEX IF EXISTS host_deployment_usage_account_created",
            "DROP INDEX IF EXISTS host_deployment_compute_usage_account_created",
            "ALTER TABLE host_deployment_usage DROP COLUMN IF EXISTS account_id",
            "ALTER TABLE host_deployment_compute_usage DROP COLUMN IF EXISTS account_id",
            "DROP TABLE IF EXISTS push_relay_messages",
            "DROP TABLE IF EXISTS push_relay_channels",
            "ALTER TABLE host_deployment_config DROP COLUMN IF EXISTS catalog_credits_per_usd",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(ddl))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(OLDEST_MIGRATABLE_SPACE_VERSION)
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
            .bind(super::OLDEST_MIGRATABLE_HOST_VERSION)
            .execute(&mut *conn)
            .await
            .unwrap();

        let stop_report = run_migrate_schema(&mut conn, SchemaMigration::Offline)
            .await
            .unwrap();
        assert_eq!(stop_report.space_version, SCHEMA_VERSION);
        assert_eq!(stop_report.host_version, HOST_SCHEMA_VERSION);
        verify_schema_versions(&runtime).await.unwrap();
        assert!(
            super::v76_schema_present(&mut conn).await.unwrap(),
            "the Required Upgrade Stop jump must install the schema 76 memory-tombstone table"
        );

        // 3. A raised `min_reader_version` newer than this build must fail closed
        //    with `ReaderTooNew` instead of being downgraded.
        sqlx::query("UPDATE neha_schema SET min_reader_version = $1")
            .bind(SCHEMA_VERSION + 1)
            .execute(&mut *conn)
            .await
            .unwrap();
        let reader_too_new = run_migrate_schema(&mut conn, SchemaMigration::Offline)
            .await
            .unwrap_err();
        assert!(
            matches!(
                reader_too_new,
                PostgresError::Schema(neha_record_sql::schema::SchemaError::ReaderTooNew {
                    found,
                    supported,
                }) if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION
            ),
            "expected ReaderTooNew refusal on --offline: {reader_too_new}"
        );
        assert_eq!(
            read_version(&mut conn, "neha_schema").await.unwrap(),
            (SCHEMA_VERSION, Some(SCHEMA_VERSION + 1))
        );

        // 4. Versions below the Required Upgrade Stop remain refused fail-closed.
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(OLDEST_MIGRATABLE_SPACE_VERSION - 1)
            .execute(&mut *conn)
            .await
            .unwrap();
        let too_old = run_migrate_schema(&mut conn, SchemaMigration::Offline)
            .await
            .unwrap_err();
        assert!(
            too_old.to_string().contains(&format!(
                "Space {OLDEST_MIGRATABLE_SPACE_VERSION} through {SCHEMA_VERSION}"
            )),
            "expected Required Upgrade Stop refusal: {too_old}"
        );

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn standalone_startup_auto_upgrades_while_cluster_startup_stays_strict() {
        use std::time::Duration;

        use neha::id::Id;

        let Some(url) = test_database_url() else {
            return;
        };

        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();

        let space = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, 'standalone-v68', 'Standalone V68', 'owner', 'active', 0)",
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
                "INSERT INTO runs \
                 (space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, \
                  origin, quiet, status, started_at, seq, usage_seq, cwd_writable, \
                  usage_uncached_input, usage_cache_read, usage_cache_write, \
                  usage_output, usage_reasoning, usage_web_search_requests, \
                  steps_json, plan_json) \
                 VALUES ($1, $2, $3, $4, 'owner', 'cmd-2', 'msg-2', \
                         'user', 0, 'succeeded', 1700000000, 1, 1, 0, \
                         55, 0, 0, 22, 0, 0, '[]', '[]')",
            )
            .bind(*space.as_uuid())
            .bind(Id::new().to_string())
            .bind(chat.to_string())
            .bind(bot.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        for ddl in [
            "DROP TABLE IF EXISTS bot_usage_totals",
            "DROP TABLE IF EXISTS bot_usage_cost_totals",
            "DROP INDEX IF EXISTS runs_started_at",
            "DROP TABLE IF EXISTS bot_workspace_dir_reservations",
            "ALTER TABLE background_processes DROP COLUMN IF EXISTS agent_tool",
            "ALTER TABLE background_processes DROP COLUMN IF EXISTS agent_session_id",
            "ALTER TABLE background_processes DROP COLUMN IF EXISTS conversation_snapshot",
            "DROP TABLE IF EXISTS memory_tombstones",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(ddl))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = 68, min_reader_version = 68")
            .execute(&mut *conn)
            .await
            .unwrap();

        // Cluster startup (`initialize`) refuses Space 68 without mutating versions.
        let cluster_err =
            crate::postgres::schema::initialize_with_role(&admin, Some("neha_runtime"))
                .await
                .unwrap_err();
        assert!(
            cluster_err.to_string().contains("migrate-schema --offline"),
            "expected Cluster refusal with --offline hint: {cluster_err}"
        );
        assert_eq!(
            read_version(&mut conn, "neha_schema").await.unwrap(),
            (68, Some(68))
        );

        // Standalone startup fails closed while another active Pod is heartbeating.
        let pod_id = uuid::Uuid::new_v4();
        sqlx::query(
            "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining, app_version) \
             VALUES ($1, '127.0.0.1:7337', now(), false, $2)",
        )
        .bind(pod_id)
        .bind(neha_record_sql::schema::schema_build_label())
        .execute(&mut *conn)
        .await
        .unwrap();
        let active_err = crate::postgres::schema::initialize_standalone_with_wait_and_role(
            &admin,
            Duration::ZERO,
            Some("neha_runtime"),
        )
        .await
        .unwrap_err();
        assert!(
            active_err
                .to_string()
                .contains("active Pod(s) still heartbeat"),
            "expected Standalone refusal with active heartbeat: {active_err}"
        );

        // Simulate a just-stopped container whose heartbeat is 1s away from expiry;
        // Standalone waits for expiry and upgrades automatically to current.
        sqlx::query(
            "UPDATE cluster_nodes SET last_heartbeat = now() - interval '14 seconds', draining = true \
             WHERE pod_id = $1",
        )
        .bind(pod_id)
        .execute(&mut *conn)
        .await
        .unwrap();
        drop(conn);

        crate::postgres::schema::initialize_standalone_with_wait_and_role(
            &admin,
            Duration::from_secs(5),
            Some("neha_runtime"),
        )
        .await
        .unwrap();

        let mut conn = admin.acquire().await.unwrap();
        assert_eq!(
            read_version(&mut conn, "neha_schema").await.unwrap(),
            (SCHEMA_VERSION, Some(SCHEMA_VERSION))
        );
        assert_eq!(
            read_version(&mut conn, "host_schema").await.unwrap(),
            (HOST_SCHEMA_VERSION, Some(HOST_SCHEMA_VERSION))
        );
        verify_schema_versions(&runtime).await.unwrap();
        assert!(
            super::v76_schema_present(&mut conn).await.unwrap(),
            "Standalone auto-upgrade must install the schema 76 memory-tombstone table"
        );

        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(&admin, space)
                .await
                .unwrap();
            let (uncached_lo, output_lo): (i64, i64) = sqlx::query_as(
                "SELECT uncached_input_lo, output_lo FROM bot_usage_totals \
                 WHERE space_id = $1 AND bot_id = $2",
            )
            .bind(*space.as_uuid())
            .bind(bot.to_string())
            .fetch_one(tx.conn_mut())
            .await
            .unwrap();
            assert_eq!((uncached_lo, output_lo), (55, 22));
            tx.commit().await.unwrap();
        }

        // A raised `min_reader_version` newer than this build must fail closed
        // on Standalone startup without downgrading the gate.
        sqlx::query("UPDATE neha_schema SET min_reader_version = $1")
            .bind(SCHEMA_VERSION + 1)
            .execute(&mut *conn)
            .await
            .unwrap();
        let reader_err = crate::postgres::schema::initialize_standalone_with_wait_and_role(
            &admin,
            Duration::ZERO,
            Some("neha_runtime"),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(
                reader_err,
                neha_record_sql::schema::SchemaError::ReaderTooNew { found, supported }
                    if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION
            ),
            "expected Standalone ReaderTooNew refusal: {reader_err}"
        );
        assert_eq!(
            read_version(&mut conn, "neha_schema").await.unwrap(),
            (SCHEMA_VERSION, Some(SCHEMA_VERSION + 1))
        );

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn host_v19_to_v20_expand_reconcile_and_contract_is_exact_and_idempotent() {
        use super::run_migrate_schema_on_connection_with_role;

        let Some(url) = test_database_url() else {
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();

        // Roll the Host schema back to v19 (no Account-credit tables or account_id columns).
        for ddl in [
            "DROP TABLE IF EXISTS host_account_credit_grants",
            "DROP TABLE IF EXISTS host_account_credits",
            "ALTER TABLE host_deployment_usage DROP COLUMN IF EXISTS account_id",
            "ALTER TABLE host_deployment_compute_usage DROP COLUMN IF EXISTS account_id",
            "DROP TABLE IF EXISTS push_relay_messages",
            "DROP TABLE IF EXISTS push_relay_channels",
            "ALTER TABLE host_deployment_config DROP COLUMN IF EXISTS catalog_credits_per_usd",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(ddl))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE host_schema SET version = 19, min_reader_version = 19")
            .execute(&mut *conn)
            .await
            .unwrap();

        // Pre-expand v19 baseline state:
        // - acct-a owns active space_1 (granted 10_000, spent 2_000, compute_spent 500)
        //   and deleted space_2 (granted 50_000 -> must be excluded from Account credit).
        // - acct-b owns active space_3 (suspended = 1, zero grants/spend).
        let space_1 = neha::id::Id::new().to_string();
        let space_2 = neha::id::Id::new().to_string();
        let space_3 = neha::id::Id::new().to_string();
        let space_4 = neha::id::Id::new().to_string();
        let space_5 = neha::id::Id::new().to_string();
        sqlx::query(
            "INSERT INTO host_spaces (id, address, name, owner_account_id, status, created_at, deleted_at) VALUES \
             ($1, 'one', 'One', 'acct-a', 'active', 100, NULL), \
             ($2, 'two', 'Two', 'acct-a', 'deleted', 100, 150), \
             ($3, 'three', 'Three', 'acct-b', 'active', 100, NULL), \
             ($4, 'four', 'Four', 'acct-c', 'active', 100, NULL), \
             ($5, 'five', 'Five', 'acct-d', 'active', 100, NULL)",
        )
        .bind(&space_1)
        .bind(&space_2)
        .bind(&space_3)
        .bind(&space_4)
        .bind(&space_5)
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO host_space_credits (space_id, granted_micro_usd, spent_micro_usd, compute_spent_micro_usd, suspended, updated_at) VALUES \
             ($1, 10000, 2000, 500, 0, 200), \
             ($2, 50000, 0, 0, 0, 150), \
             ($3, 0, 0, 0, 1, 210)",
        )
        .bind(&space_1)
        .bind(&space_2)
        .bind(&space_3)
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO host_space_credit_grants (id, space_id, kind, amount_micro_usd, note, created_by, created_at) VALUES \
             ('g-init-1', $1, 'grant', 10000, 'seed', 'op', 100), \
             ('g-del-1', $2, 'grant', 50000, 'deleted', 'op', 100)",
        )
        .bind(&space_1)
        .bind(&space_2)
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO host_deployment_usage \
             (id, idempotency_key, space_id, provider_id, model_id, model_name, \
              uncached_input, cache_read, cache_write, output, reasoning, \
              cost_micro_usd, cache_savings_micro_usd, created_at, month_key, day_key) \
             VALUES ('u-pre-1', 'k-pre-1', $1, 'p1', 'm1', 'm', 10, 0, 0, 10, 0, 1500, 0, 180, '2026-12', '2026-12-25')",
        )
        .bind(&space_1)
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO host_deployment_compute_usage \
             (id, idempotency_key, space_id, computer_id, session_id, slice_index, \
              duration_seconds, rate_micro_usd_per_hour, cost_micro_usd, created_at, month_key, day_key) \
             VALUES ('c-pre-1', 'kc-pre-1', $1, 'comp-1', 'sess-1', 0, 60, 60000, 500, 190, '2026-12', '2026-12-25')",
        )
        .bind(&space_1)
        .execute(&mut *conn)
        .await
        .unwrap();

        async fn fetch_credit(
            conn: &mut sqlx::PgConnection,
            account_id: &str,
        ) -> (i64, i64, i64, i64) {
            sqlx::query_as::<_, (i64, i64, i64, i64)>(
                "SELECT granted_micro_usd, spent_micro_usd, compute_spent_micro_usd, suspended \
                 FROM host_account_credits WHERE account_id = $1",
            )
            .bind(account_id)
            .fetch_one(conn)
            .await
            .unwrap()
        }

        // 1. At Host schema 22, v19 is outside the 2-version online rolling
        //    expand window (20..=22) and must upgrade via --offline.
        let refused = run_migrate_schema_on_connection_with_role(
            &mut conn,
            SchemaMigration::Expand,
            Some("neha_runtime"),
        )
        .await
        .expect_err("Host v19 must require --offline once HOST_SCHEMA_VERSION >= 22");
        assert!(
            refused.to_string().contains("migrate-schema --offline"),
            "{refused}"
        );

        // 2. First --offline on an unexpanded v19 baseline runs the one-time
        //    initial snapshot seed and advances host_schema to HOST_SCHEMA_VERSION.
        //    To also prove delta reconciliation on a pre-expanded v19 baseline,
        //    install the v20 objects and run the initial backfill first, then
        //    apply concurrent N-1 and v20 writes before running --offline.
        crate::postgres::schema::ensure_host_schema(&mut conn)
            .await
            .unwrap();
        crate::postgres::schema::backfill_account_credits_from_spaces_pg(&mut conn)
            .await
            .unwrap();
        assert_eq!(
            fetch_credit(&mut conn, "acct-a").await,
            (10_000, 2_000, 500, 0)
        );
        assert_eq!(fetch_credit(&mut conn, "acct-b").await, (0, 0, 0, 1));

        // 3. Rolling window on a previously expanded v19 baseline: N-1 writes
        //    grants, negative revokes, deleted-space grant, model/compute debits
        //    with account_id IS NULL, new Account grant+debit, and a suspended-only
        //    Account; concurrently a v20 Pod writes directly to host_account_credits
        //    (+2_000 grant and +400 model debit with account_id='acct-a').
        sqlx::query(
            "INSERT INTO host_space_credit_grants (id, space_id, kind, amount_micro_usd, note, created_by, created_at) VALUES \
             ('g-n1-grant', $1, 'grant', 5000, 'n1 grant', 'op', 300), \
             ('g-n1-revoke', $1, 'revoke', -3000, 'n1 revoke', 'op', 310), \
             ('g-n1-del', $2, 'grant', 9000, 'n1 deleted', 'op', 315), \
             ('g-n1-c', $3, 'grant', 4000, 'n1 new acct', 'op', 320)",
        )
        .bind(&space_1)
        .bind(&space_2)
        .bind(&space_4)
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO host_space_credits (space_id, granted_micro_usd, spent_micro_usd, compute_spent_micro_usd, suspended, updated_at) \
             VALUES ($1, 0, 0, 0, 1, 325)",
        )
        .bind(&space_5)
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO host_deployment_usage \
             (id, idempotency_key, space_id, account_id, provider_id, model_id, model_name, \
              uncached_input, cache_read, cache_write, output, reasoning, \
              cost_micro_usd, cache_savings_micro_usd, created_at, month_key, day_key) VALUES \
             ('u-n1-1', 'k-n1-1', $1, NULL, 'p1', 'm1', 'm', 10, 0, 0, 10, 0, 1200, 0, 330, '2026-12', '2026-12-25'), \
             ('u-n1-c', 'k-n1-c', $2, NULL, 'p1', 'm1', 'm', 10, 0, 0, 10, 0, 300, 0, 335, '2026-12', '2026-12-25'), \
             ('u-v20-1', 'k-v20-1', $1, 'acct-a', 'p1', 'm1', 'm', 10, 0, 0, 10, 0, 400, 0, 340, '2026-12', '2026-12-25')",
        )
        .bind(&space_1)
        .bind(&space_4)
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO host_deployment_compute_usage \
             (id, idempotency_key, space_id, account_id, computer_id, session_id, slice_index, \
              duration_seconds, rate_micro_usd_per_hour, cost_micro_usd, created_at, month_key, day_key) \
             VALUES ('c-n1-1', 'kc-n1-1', $1, NULL, 'comp-1', 'sess-1', 1, 60, 60000, 800, 350, '2026-12', '2026-12-25')",
        )
        .bind(&space_1)
        .execute(&mut *conn)
        .await
        .unwrap();
        // v20 Pod applied its own +2_000 grant and +400 debit directly.
        sqlx::query(
            "UPDATE host_account_credits \
             SET granted_micro_usd = granted_micro_usd + 2000, \
                 spent_micro_usd = spent_micro_usd + 400, \
                 updated_at = 340 \
             WHERE account_id = 'acct-a'",
        )
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO host_account_credit_grants (id, account_id, kind, amount_micro_usd, note, created_by, created_at) \
             VALUES ('g-v20-1', 'acct-a', 'grant', 2000, 'v20 grant', 'op', 340)",
        )
        .execute(&mut *conn)
        .await
        .unwrap();

        // 4. Explicit delta reconciliation folds unmarked deltas without touching v20 writes.
        crate::postgres::schema::reconcile_v20_account_credits_delta_pg(&mut conn)
            .await
            .unwrap();
        assert_eq!(
            fetch_credit(&mut conn, "acct-a").await,
            (14_000, 4_400, 1_300, 0),
            "acct-a: granted=10000+2000+5000-3000, spent=2000+400+1200+800, compute=500+800"
        );
        assert_eq!(fetch_credit(&mut conn, "acct-c").await, (4_000, 300, 0, 0));
        assert_eq!(fetch_credit(&mut conn, "acct-d").await, (0, 0, 0, 1));

        // 5. Final N-1 writes right before --offline: -1_000 revoke and +250 compute debit.
        sqlx::query(
            "INSERT INTO host_space_credit_grants (id, space_id, kind, amount_micro_usd, note, created_by, created_at) \
             VALUES ('g-n1-revoke-2', $1, 'revoke', -1000, 'late revoke', 'op', 400)",
        )
        .bind(&space_1)
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO host_deployment_compute_usage \
             (id, idempotency_key, space_id, account_id, computer_id, session_id, slice_index, \
              duration_seconds, rate_micro_usd_per_hour, cost_micro_usd, created_at, month_key, day_key) \
             VALUES ('c-n1-2', 'kc-n1-2', $1, NULL, 'comp-1', 'sess-1', 2, 30, 60000, 250, 410, '2026-12', '2026-12-25')",
        )
        .bind(&space_1)
        .execute(&mut *conn)
        .await
        .unwrap();

        // 6. --offline reconciles final deltas and advances host_schema to HOST_SCHEMA_VERSION.
        let offline = run_migrate_schema_on_connection_with_role(
            &mut conn,
            SchemaMigration::Offline,
            Some("neha_runtime"),
        )
        .await
        .unwrap();
        assert_eq!(offline.host_version, HOST_SCHEMA_VERSION);
        assert_eq!(offline.host_min_reader_version, HOST_SCHEMA_VERSION);
        assert_eq!(
            fetch_credit(&mut conn, "acct-a").await,
            (13_000, 4_650, 1_550, 0)
        );
        let null_model: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM host_deployment_usage WHERE account_id IS NULL",
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        let null_compute: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM host_deployment_compute_usage WHERE account_id IS NULL",
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!((null_model, null_compute), (0, 0));

        // 7. Once host_min >= 20, repeated --expand / --contract is a strict no-op
        //    even if a stale legacy row exists in host_space_credit_grants.
        sqlx::query(
            "INSERT INTO host_space_credit_grants (id, space_id, kind, amount_micro_usd, note, created_by, created_at) \
             VALUES ('g-post-contract-ignored', $1, 'grant', 77777, 'stale', 'op', 500)",
        )
        .bind(&space_1)
        .execute(&mut *conn)
        .await
        .unwrap();
        run_migrate_schema_on_connection_with_role(
            &mut conn,
            SchemaMigration::Expand,
            Some("neha_runtime"),
        )
        .await
        .unwrap();
        run_migrate_schema_on_connection_with_role(
            &mut conn,
            SchemaMigration::Contract,
            Some("neha_runtime"),
        )
        .await
        .unwrap();
        assert_eq!(
            fetch_credit(&mut conn, "acct-a").await,
            (13_000, 4_650, 1_550, 0),
            "post-contract expand/contract must be a strict no-op"
        );

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn host_v20_requires_offline_to_install_push_relay_tables() {
        use super::run_migrate_schema_on_connection_with_role;

        let Some(url) = test_database_url() else {
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();

        // Roll the Host schema back to v20 (no Push Relay tables or indexes).
        for ddl in [
            "DROP TABLE IF EXISTS push_relay_messages",
            "DROP TABLE IF EXISTS push_relay_channels",
            "ALTER TABLE host_deployment_config DROP COLUMN IF EXISTS catalog_credits_per_usd",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(ddl))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE host_schema SET version = 20, min_reader_version = 20")
            .execute(&mut *conn)
            .await
            .unwrap();

        // The previous online floor remains a supported offline baseline.
        sqlx::query(
            "INSERT INTO host_accounts \
             (id, email, display_name, password_hash, is_operator, space_quota, status, \
              email_verified, created_at) \
             VALUES ('owner-v20', 'v20@example.com', 'Owner', 'hash', 1, 1, 'active', 1, 100)",
        )
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO host_sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen) \
             VALUES ('session-v20', $1, 'owner-v20', 'browser', 'Phone', 100, 100)",
        )
        .bind([3_u8; 32].as_slice())
        .execute(&mut *conn)
        .await
        .unwrap();

        let refused = run_migrate_schema_on_connection_with_role(
            &mut conn,
            SchemaMigration::Expand,
            Some("neha_runtime"),
        )
        .await
        .unwrap_err();
        assert!(refused.to_string().contains("--offline"), "{refused}");
        let offline = run_migrate_schema_on_connection_with_role(
            &mut conn,
            SchemaMigration::Offline,
            Some("neha_runtime"),
        )
        .await
        .unwrap();
        assert_eq!(offline.host_version, HOST_SCHEMA_VERSION);
        assert!(
            super::super::host_v21_schema_present(&mut conn)
                .await
                .unwrap(),
            "offline migration installs the v21 Push Relay tables and indexes"
        );

        // A migrated Host can create a channel and store ciphertext.
        sqlx::query(
            "INSERT INTO push_relay_channels \
             (id, account_id, host_session_id, space_id, stream_token_hash, created_at, last_seen) \
             VALUES ('channel_v21_owner_001', 'owner-v20', 'session-v20', NULL, $1, 200, 200)",
        )
        .bind([9_u8; 32].as_slice())
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO push_relay_messages \
             (id, channel_id, payload, encoding, ttl, created_at, expires_at) \
             VALUES ('message_v21_001', 'channel_v21_owner_001', $1, 'aes128gcm', 60, 200, 200)",
        )
        .bind(vec![7_u8; 64].as_slice())
        .execute(&mut *conn)
        .await
        .unwrap();

        // Rewind just the v23 indexes. The v22 Host can keep reading and
        // writing while --expand builds them without advancing either marker.
        for (name, _) in neha_host::store::schema::PUSH_RELAY_INDEXES {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX {name}")))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE host_schema SET version = 22, min_reader_version = 22")
            .execute(&mut *conn)
            .await
            .unwrap();
        assert!(
            crate::postgres::verify_schema_versions(&runtime)
                .await
                .is_err()
        );
        assert!(
            run_migrate_schema_on_connection_with_role(
                &mut conn,
                SchemaMigration::Contract,
                Some("neha_runtime")
            )
            .await
            .is_err()
        );
        let expand = run_migrate_schema_on_connection_with_role(
            &mut conn,
            SchemaMigration::Expand,
            Some("neha_runtime"),
        )
        .await
        .unwrap();
        assert_eq!(
            (expand.host_version, expand.host_min_reader_version),
            (22, 22)
        );
        crate::postgres::verify_schema_versions(&runtime)
            .await
            .unwrap();
        let contract = run_migrate_schema_on_connection_with_role(
            &mut conn,
            SchemaMigration::Contract,
            Some("neha_runtime"),
        )
        .await
        .unwrap();
        assert_eq!(contract.host_version, HOST_SCHEMA_VERSION);
        assert_eq!(contract.host_min_reader_version, HOST_SCHEMA_VERSION);

        // Contract keeps the existing rows, and a repeated
        // expand/contract pair is a strict no-op.
        let messages: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM push_relay_messages WHERE id = 'message_v21_001'",
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(messages, 1);
        run_migrate_schema_on_connection_with_role(
            &mut conn,
            SchemaMigration::Expand,
            Some("neha_runtime"),
        )
        .await
        .unwrap();
        run_migrate_schema_on_connection_with_role(
            &mut conn,
            SchemaMigration::Contract,
            Some("neha_runtime"),
        )
        .await
        .unwrap();
        assert!(
            super::super::host_v21_schema_present(&mut conn)
                .await
                .unwrap()
        );
        assert_eq!(
            read_version(&mut conn, "host_schema").await.unwrap(),
            (HOST_SCHEMA_VERSION, Some(HOST_SCHEMA_VERSION))
        );

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn host_v21_requires_offline_to_install_catalog_credits_per_usd() {
        use super::run_migrate_schema_on_connection_with_role;

        let Some(url) = test_database_url() else {
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();

        sqlx::query(
            "ALTER TABLE host_deployment_config DROP COLUMN IF EXISTS catalog_credits_per_usd",
        )
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query("UPDATE host_schema SET version = 21, min_reader_version = 21")
            .execute(&mut *conn)
            .await
            .unwrap();
        assert!(
            !super::super::host_v22_schema_present(&mut conn)
                .await
                .unwrap()
        );

        let refused = run_migrate_schema_on_connection_with_role(
            &mut conn,
            SchemaMigration::Expand,
            Some("neha_runtime"),
        )
        .await
        .unwrap_err();
        assert!(refused.to_string().contains("--offline"), "{refused}");
        let offline = run_migrate_schema_on_connection_with_role(
            &mut conn,
            SchemaMigration::Offline,
            Some("neha_runtime"),
        )
        .await
        .unwrap();
        assert_eq!(offline.host_version, HOST_SCHEMA_VERSION);
        assert!(
            super::super::host_v22_schema_present(&mut conn)
                .await
                .unwrap()
        );

        sqlx::query(
            "INSERT INTO host_deployment_config \
             (config_key, managed_models_paused, hosted_compute_rate_micro_usd_per_hour, \
              hosted_compute_rate_configured, hosted_compute_paused, \
              default_initial_credit_micro_usd, catalog_credits_per_usd, updated_at) \
             VALUES ('default', 0, 0, 0, 0, 0, 720, 200) \
             ON CONFLICT (config_key) DO UPDATE SET catalog_credits_per_usd = 720",
        )
        .execute(&mut *conn)
        .await
        .unwrap();

        let contract = run_migrate_schema_on_connection_with_role(
            &mut conn,
            SchemaMigration::Contract,
            Some("neha_runtime"),
        )
        .await
        .unwrap();
        assert_eq!(contract.host_version, HOST_SCHEMA_VERSION);
        assert_eq!(contract.host_min_reader_version, HOST_SCHEMA_VERSION);

        let persisted: Option<i64> = sqlx::query_scalar(
            "SELECT catalog_credits_per_usd FROM host_deployment_config WHERE config_key = 'default'",
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(persisted, Some(720));

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn host_v23_to_v24_expand_and_contract_install_session_indexes() {
        use super::run_migrate_schema_on_connection_with_role;

        let Some(url) = test_database_url() else {
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();

        sqlx::query(
            "INSERT INTO host_sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen) \
             VALUES ('session-v23', $1, 'account-v23', 'browser', 'Web', 1, 2)",
        )
        .bind([3_u8; 32].as_slice())
        .execute(&mut *conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO space_sessions \
             (id, token_hash, space_id, account_id, host_session_id, created_at, last_seen) \
             VALUES ('space-session-v23', $1, 'space-v23', 'account-v23', 'session-v23', 1, 2)",
        )
        .bind([4_u8; 32].as_slice())
        .execute(&mut *conn)
        .await
        .unwrap();

        // A v23 Host reads and writes while `--expand` builds the new indexes
        // without advancing either marker.
        for (name, _) in neha_host::store::schema::SESSION_INDEXES {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX {name}")))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE host_schema SET version = 23, min_reader_version = 23")
            .execute(&mut *conn)
            .await
            .unwrap();
        assert!(
            !super::super::host_v24_schema_present(&mut conn)
                .await
                .unwrap()
        );

        let expand = run_migrate_schema_on_connection_with_role(
            &mut conn,
            SchemaMigration::Expand,
            Some("neha_runtime"),
        )
        .await
        .unwrap();
        assert_eq!(expand.host_version, 23);
        assert_eq!(expand.host_min_reader_version, 23);
        assert!(
            super::super::host_v24_schema_present(&mut conn)
                .await
                .unwrap()
        );

        let contract = run_migrate_schema_on_connection_with_role(
            &mut conn,
            SchemaMigration::Contract,
            Some("neha_runtime"),
        )
        .await
        .unwrap();
        assert_eq!(contract.host_version, HOST_SCHEMA_VERSION);
        assert_eq!(contract.host_min_reader_version, HOST_SCHEMA_VERSION);
        assert!(
            super::super::host_v23_schema_present(&mut conn)
                .await
                .unwrap()
        );
        assert!(
            super::super::host_v24_schema_present(&mut conn)
                .await
                .unwrap()
        );

        let host_sessions: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM host_sessions WHERE id = 'session-v23'")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
        assert_eq!(host_sessions, 1, "contract keeps existing Sessions");
        let space_sessions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM space_sessions WHERE id = 'space-session-v23'",
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(
            space_sessions, 1,
            "contract keeps existing Space credentials"
        );

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }

    #[tokio::test]
    async fn contract_and_offline_refuse_lagging_pre_78_space_before_retiring_markers() {
        use neha::id::Id;

        let Some(url) = test_database_url() else {
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut conn = admin.acquire().await.unwrap();
        sqlx::query("UPDATE neha_schema SET version = 77, min_reader_version = 77")
            .execute(&mut *conn)
            .await
            .unwrap();

        let space = Id::new();
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, 'lagging-pre78', 'Lagging Pre78', 'owner', 'active', 0)",
        )
        .bind(space.to_string())
        .execute(&mut *conn)
        .await
        .unwrap();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 5)")
                .bind(*space.as_uuid())
                .execute(tx.conn_mut())
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO meta (space_id, key, value) VALUES ($1, 'projection_seq', '2')",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        // A schema 77 Space is below the rolling window, so `--contract`
        // refuses it and points at the offline migration.
        let contract_err = run_migrate_schema(&mut conn, SchemaMigration::Contract)
            .await
            .expect_err("contract must refuse a schema 77 Space");
        assert!(
            matches!(contract_err, PostgresError::Config(_))
                && contract_err.to_string().contains(&format!(
                    "Space {OLDEST_SUPPORTED_SPACE_VERSION} through {SCHEMA_VERSION}"
                ))
                && contract_err
                    .to_string()
                    .contains("migrate-schema --offline"),
            "contract must direct a schema 77 Space to offline migration: {contract_err:?}"
        );

        // `--offline` must also refuse while the Space's pre-78 projection_seq lags.
        let offline_err = run_migrate_schema(&mut conn, SchemaMigration::Offline).await;
        assert!(
            matches!(
                offline_err,
                Err(PostgresError::Schema(neha::schema::SchemaError::Refused(_)))
            ),
            "offline migration must refuse a lagging pre-78 Space: {offline_err:?}"
        );

        // Confirm neither migration advanced `neha_schema.min_reader_version`
        // or the Space's `meta.min_reader_version`.
        let (version, min_reader): (i64, Option<i64>) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
        assert_eq!(version, 77);
        assert_eq!(min_reader, Some(77));

        let mut tx = neha_sql::db::ScopedPgTx::begin_read(&admin, space)
            .await
            .unwrap();
        let space_min: Option<String> = sqlx::query_scalar(
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(*space.as_uuid())
        .fetch_optional(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(space_min, None);

        // Catching up `projection_seq` still leaves `--contract` refusing a
        // schema 77 Space, while `--offline` advances it to the current schema.
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
                .await
                .unwrap();
            sqlx::query(
                "UPDATE meta SET value = '5' WHERE space_id = $1 AND key = 'projection_seq'",
            )
            .bind(*space.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        let contract_err = run_migrate_schema(&mut conn, SchemaMigration::Contract)
            .await
            .expect_err("contract must keep refusing a schema 77 Space");
        assert!(
            contract_err
                .to_string()
                .contains("migrate-schema --offline")
        );
        let report = run_migrate_schema(&mut conn, SchemaMigration::Offline)
            .await
            .unwrap();
        assert_eq!(report.space_min_reader_version, SCHEMA_VERSION);

        drop(conn);
        admin.close().await;
        runtime.close().await;
        drop_test_schema(&url, &schema).await.unwrap();
    }
}
