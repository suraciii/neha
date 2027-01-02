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
    v83_schema_present, v84_schema_present, v86_schema_present, v87_schema_present,
    validate_runtime_role,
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
        || !v86_schema_present(connection).await?
        || !v87_schema_present(connection).await?
        || !clean_space_indexes_valid(connection).await?
        || !host_rollout_objects_present(connection).await?
    {
        return Err(PostgresError::Config(
            "contract requires Space rollout objects (schema 63/64/65/66/67/68/69/70/71/72/73/74/75/76/77/78/79/80/81/82/83/84/86/87 objects and valid clean indexes) and Host schema 15 through 24 objects; run migrate-schema --expand first"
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
mod tests;
