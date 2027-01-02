//! Offline logical migration from a SQLite deployment to PostgreSQL.
//!
//! This module migrates the Control Plane Host database and orchestrates
//! multi-Space deployments, delegating Space-internal replay, projection
//! verification, checksums, and key transfer to `neha_space::migration`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use neha::id::Id;
use sqlx::Connection as _;
use sqlx::postgres::{PgConnection, PgPool};

use neha_crypto::kek::{EnvKek, FileKek, KekProvider};
use neha_host::store::schema::HOST_SHARED_TABLES;
use neha_host::store::{
    DATABASE_FILE as HOST_DATABASE_FILE, SCHEMA_VERSION as HOST_SCHEMA_VERSION, valid_compute_pool,
};
use neha_record_sql::migration::{
    SpaceSource, TablePlan, copy_table, count_sqlite, count_target_host,
    ensure_target_spaces_not_running, existing_tables, list_tables, open_sqlite,
    read_target_version, table_columns, table_exists, target_columns_map, target_space_catalog_ids,
    target_spaces_have_data, validate_source_plan, validate_spaces_resume, verify_catalog_identity,
    verify_runtime_identity, verify_target_space_objects, verify_target_space_version,
    version_label,
};
use neha_record_sql::postgres;
use neha_record_sql::schema::SCHEMA_VERSION;
use neha_space::config::WorkspaceArchivePolicy;
pub use neha_space::migration::{MigrationError, MigrationReport};
use neha_space::migration::{
    SpaceKeyConfig, SpaceMigrationOptions, invalid, load_space_source, lock_space_roots,
    migrate_space, parse_id, path_present, quote_ident, regular_file, render_space_source_only,
    require, require_source_database_present, validate_space_keys, verify_space_read_only,
};

fn sql_database(error: sqlx::Error) -> MigrationError {
    MigrationError::Database(error.to_string())
}

/// Host tables a stopped older source may predate.
///
/// A source database written before Hosted Compute exists has no
/// `host_deployment_compute_usage`, and one written before external sign-in
/// exists has no `host_account_identities`. One written before the Deployment
/// plugin directory exists has neither `host_plugin_settings` nor
/// `host_mcp_oauth_clients`. One written before Host schema v20 has neither
/// `host_account_credits` nor `host_account_credit_grants` (backfilled on
/// PostgreSQL from `host_space_credits` after table copy), and one written
/// before Host schema v21 has neither Push Relay table. The target starts each
/// absent source table empty instead of refusing the migration.
const OPTIONAL_HOST_SOURCE_TABLES: [&str; 8] = [
    "host_deployment_compute_usage",
    "host_account_identities",
    "host_plugin_settings",
    "host_mcp_oauth_clients",
    "host_account_credits",
    "host_account_credit_grants",
    "push_relay_channels",
    "push_relay_messages",
];

/// Migrates a stopped SQLite Home or deployment into PostgreSQL.
///
/// `NEHA_PG_INIT_DATABASE_URL` names the schema owner. `NEHA_DATABASE_URL` names
/// the restricted runtime connection, and `NEHA_PG_RUNTIME_ROLE` must name that
/// connection's role. `NEHA_KEK` or `NEHA_KEK_FILE` selects the target KEK.
/// `NEHA_SOURCE_KEK` or `NEHA_SOURCE_KEK_FILE` overrides the source envelope KEK
/// when it differs from the target KEK.
pub async fn migrate_database(
    data: &Path,
    dry_run: bool,
    resume: bool,
) -> Result<MigrationReport, MigrationError> {
    let started = Instant::now();
    let config = MigrationConfig::from_env()?;
    let roots = source_roots(data)?;
    // Hold every source Home lock before opening a SQLite connection. A start
    // cannot begin between the offline check and the final read. Dry runs use
    // the same lock so their source snapshot cannot change underneath them.
    let _locks = lock_space_roots(&roots)?;
    let source = SourceLayout::load(data).await?;
    migrate_locked(source, config, dry_run, resume, started).await
}

fn source_roots(data: &Path) -> Result<Vec<PathBuf>, MigrationError> {
    let metadata = fs::symlink_metadata(data)
        .map_err(|error| invalid(format!("cannot inspect source {}: {error}", data.display())))?;
    require(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        || format!("source is not a real directory: {}", data.display()),
    )?;
    let root = fs::canonicalize(data)?;
    let host_database = root.join("host").join(HOST_DATABASE_FILE);
    if path_present(&host_database)? {
        require(regular_file(&host_database)?, || {
            format!(
                "Host database is not a regular file: {}",
                host_database.display()
            )
        })?;
        return Ok(space_directories(&root)?.into_values().collect());
    }
    let spaces = root.join("spaces");
    require(!path_present(&spaces)?, || {
        "source has a spaces directory but no Host database".to_owned()
    })?;
    Ok(vec![root])
}

async fn migrate_locked(
    source: SourceLayout,
    config: MigrationConfig,
    dry_run: bool,
    resume: bool,
    started: Instant,
) -> Result<MigrationReport, MigrationError> {
    let owner = postgres::build_pool(&config.owner_url, None).await?;
    let runtime = match postgres::build_pool(&config.runtime_url, None).await {
        Ok(pool) => pool,
        Err(error) => {
            owner.close().await;
            return Err(error.into());
        }
    };
    let catalog = match postgres::build_pool(&config.catalog_url, None).await {
        Ok(pool) => pool,
        Err(error) => {
            runtime.close().await;
            owner.close().await;
            return Err(error.into());
        }
    };
    let result = migrate_locked_with_pools(
        &source, &config, &owner, &runtime, &catalog, dry_run, resume, started,
    )
    .await;
    runtime.close().await;
    catalog.close().await;
    owner.close().await;
    result
}

#[allow(clippy::too_many_arguments)]
async fn migrate_locked_with_pools(
    source: &SourceLayout,
    config: &MigrationConfig,
    owner: &PgPool,
    runtime: &PgPool,
    catalog: &PgPool,
    dry_run: bool,
    resume: bool,
    started: Instant,
) -> Result<MigrationReport, MigrationError> {
    verify_runtime_identity(runtime, &config.runtime_role).await?;
    verify_catalog_identity(catalog).await?;
    let mut owner_connection = owner.acquire().await.map_err(sql_database)?;
    let owner_role: String = sqlx::query_scalar("SELECT current_user")
        .fetch_one(&mut *owner_connection)
        .await
        .map_err(sql_database)?;
    require(owner_role != config.runtime_role, || {
        "NEHA_PG_INIT_DATABASE_URL and NEHA_DATABASE_URL must use different owner and runtime roles"
            .to_owned()
    })?;
    let initialized = target_initialized(&mut owner_connection).await?;
    let existing_target = if initialized {
        Some(verify_target_versions(&mut owner_connection).await?)
    } else {
        None
    };
    require_authenticator_target(source, existing_target)?;
    let source_ids = source
        .spaces
        .iter()
        .map(SpaceSource::id)
        .collect::<BTreeSet<_>>();
    let mut preflight = owner_connection.begin().await.map_err(sql_database)?;
    let target_ids = target_space_ids(&mut preflight, catalog).await?;
    let scoped_ids = source_ids
        .union(&target_ids)
        .copied()
        .collect::<BTreeSet<_>>();
    ensure_target_spaces_not_running(&mut preflight, &scoped_ids).await?;
    let has_data = target_has_data(&mut preflight, &scoped_ids).await?;
    if !dry_run {
        if has_data && !resume {
            return Err(invalid(
                "the PostgreSQL target already contains Neha data; use --resume only for a partial migration of the same source Spaces",
            ));
        }
        if resume {
            validate_resume_target(&mut preflight, source, catalog).await?;
        }
    } else if initialized {
        postgres::verify_runtime_role(runtime).await?;
    }
    preflight.commit().await.map_err(sql_database)?;

    let target_versions = if !dry_run {
        let init = crate::postgres::initialize_with_outcome(owner).await?;
        postgres::verify_runtime_role(runtime).await?;
        let versions = match existing_target {
            Some(existing)
                if !init.changed
                    && existing.space_version == init.space_version
                    && existing.host_version == init.host_version =>
            {
                existing
            }
            _ => {
                let versions = verify_target_versions(&mut owner_connection).await?;
                require_authenticator_target(source, Some(versions))?;
                if existing_target.is_some_and(|existing| existing != versions) {
                    return Err(invalid(
                        "unsupported PostgreSQL target schema: initialize changed the target version matrix"
                            .to_owned(),
                    ));
                }
                versions
            }
        };
        Some(versions)
    } else {
        None
    };

    let mut report = String::new();
    writeln!(report, "Neha database migration").ok();
    writeln!(report, "Source: {}", source.root.display()).ok();
    writeln!(
        report,
        "Mode: {}",
        if source.host.is_some() {
            "multi-Space deployment"
        } else {
            "single Space"
        }
    )
    .ok();
    writeln!(report, "Target: PostgreSQL role {}", config.runtime_role).ok();
    writeln!(report, "Dry run: {dry_run}").ok();
    writeln!(report).ok();

    let space_keys = SpaceKeyConfig {
        source_kek_bytes: config.source_kek_bytes,
        target_kek_bytes: config.target_kek_bytes,
    };

    if dry_run {
        let mut transaction = owner_connection.begin().await.map_err(sql_database)?;
        sqlx::query("SET TRANSACTION READ ONLY")
            .execute(&mut *transaction)
            .await
            .map_err(sql_database)?;
        for space in &source.spaces {
            validate_space_keys(space, &space_keys, source.host.is_none()).await?;
        }
        let initialized = target_initialized(&mut transaction).await?;
        let target_ids = target_space_ids(&mut transaction, catalog).await?;
        require(target_ids.is_subset(&source_ids), || {
            "the PostgreSQL target contains Space ids absent from the source".to_owned()
        })?;
        let scoped_ids = source_ids
            .union(&target_ids)
            .copied()
            .collect::<BTreeSet<_>>();
        let has_data = target_has_data(&mut transaction, &scoped_ids).await?;
        if !initialized {
            render_source_only(&mut report, source)?;
            writeln!(
                report,
                "Target schema is not initialized; dry run wrote nothing."
            )
            .ok();
        } else {
            if existing_target.is_none() {
                verify_target_versions(&mut transaction).await?;
            }
            let host_plans = if let Some(host) = &source.host {
                build_host_plans(&mut transaction, &host.columns).await?
            } else {
                Vec::new()
            };
            if let Some(host) = &source.host {
                for plan in &host_plans {
                    validate_source_plan(plan, &host.columns)?;
                }
            }
            for space in &source.spaces {
                let space_plans = space.build_plans(&mut transaction).await?;
                space.validate_plans(&space_plans)?;
                if has_data {
                    verify_space_read_only(
                        space,
                        &space_plans,
                        &space_keys,
                        source.host.is_none(),
                        config.archive_policy,
                        &mut transaction,
                        &mut report,
                    )
                    .await?;
                }
            }
            if has_data {
                if let Some(host) = &source.host {
                    verify_host_read_only(host, &host_plans, &mut transaction, &mut report).await?;
                }
                writeln!(report, "Existing target verified; dry run wrote nothing.").ok();
            } else {
                render_planned(&mut report, source)?;
                writeln!(report, "Target is empty; dry run wrote nothing.").ok();
            }
        }
        transaction.rollback().await.map_err(sql_database)?;
        drop(owner_connection);
    } else {
        let target_versions =
            target_versions.expect("non-dry-run target versions were verified before preflight");
        let host_plans = if let Some(host) = &source.host {
            build_host_plans(&mut owner_connection, &host.columns).await?
        } else {
            Vec::new()
        };
        if let Some(host) = &source.host {
            for plan in &host_plans {
                validate_source_plan(plan, &host.columns)?;
            }
        }
        if let Some(host) = &source.host {
            migrate_host(
                host,
                &host_plans,
                runtime,
                &mut owner_connection,
                target_versions,
                resume,
                &mut report,
            )
            .await?;
            if !host.columns.contains_key("host_account_credits") {
                crate::postgres::backfill_account_credits_from_spaces_pg(&mut owner_connection)
                    .await
                    .map_err(|error| MigrationError::Invalid(error.to_string()))?;
            }
        }
        drop(owner_connection);
        for space in &source.spaces {
            let space_plans = {
                let mut connection = owner.acquire().await.map_err(sql_database)?;
                space.build_plans(&mut connection).await?
            };
            space.validate_plans(&space_plans)?;
            migrate_space(
                space,
                &space_plans,
                owner,
                runtime,
                &space_keys,
                target_versions.space_min_reader_version,
                SpaceMigrationOptions {
                    resume,
                    persist_space_id: source.host.is_none(),
                    archive_policy: config.archive_policy,
                },
                &mut report,
            )
            .await?;
        }
        writeln!(report, "Migration and verification completed.").ok();
    }

    writeln!(report, "Elapsed: {} ms", started.elapsed().as_millis()).ok();
    Ok(MigrationReport::new(report))
}

/// Refuses to copy a confirmed Authenticator onto a Host baseline an older
/// binary can still serve with password-only sign-in.
fn require_authenticator_target(
    source: &SourceLayout,
    target: Option<TargetVersions>,
) -> Result<(), MigrationError> {
    if source
        .host
        .as_ref()
        .is_some_and(|host| host.has_confirmed_authenticator)
        && let Some(target) = target
    {
        require(
            target.host_version == HOST_SCHEMA_VERSION
                && target.host_min_reader_version == HOST_SCHEMA_VERSION,
            || {
                format!(
                    "confirmed Host Authenticators require a fresh Host {HOST_SCHEMA_VERSION}/{HOST_SCHEMA_VERSION} target; found Host {}/{}; complete the Host schema upgrade before migration",
                    target.host_version, target.host_min_reader_version
                )
            },
        )?;
    }
    Ok(())
}

struct MigrationConfig {
    owner_url: String,
    runtime_url: String,
    catalog_url: String,
    runtime_role: String,
    source_kek_bytes: Option<[u8; 32]>,
    target_kek_bytes: Option<[u8; 32]>,
    archive_policy: WorkspaceArchivePolicy,
}

impl MigrationConfig {
    fn from_env() -> Result<Self, MigrationError> {
        let owner_url = required_database_url("NEHA_PG_INIT_DATABASE_URL")?;
        let runtime_url = required_database_url("NEHA_DATABASE_URL")?;
        let catalog_url = required_database_url("NEHA_PG_CATALOG_DATABASE_URL")?;
        let runtime_role = required_env("NEHA_PG_RUNTIME_ROLE")?;
        let target_kek = load_kek("NEHA_KEK", "NEHA_KEK_FILE")?;
        let source_kek =
            load_kek("NEHA_SOURCE_KEK", "NEHA_SOURCE_KEK_FILE")?.or_else(|| target_kek.clone());
        let target_kek_bytes = target_kek
            .as_ref()
            .map(|provider| provider.load())
            .transpose()?;
        let source_kek_bytes = source_kek
            .as_ref()
            .map(|provider| provider.load())
            .transpose()?;
        let archive_policy = neha_space::config::workspace_archive_policy_from_env()
            .map_err(|error| invalid(error.to_string()))?;
        Ok(Self {
            owner_url,
            runtime_url,
            catalog_url,
            runtime_role,
            source_kek_bytes,
            target_kek_bytes,
            archive_policy,
        })
    }
}

fn required_env(name: &str) -> Result<String, MigrationError> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => Ok(value.trim().to_owned()),
        Ok(_) => Err(invalid(format!("{name} is empty"))),
        Err(std::env::VarError::NotPresent) => Err(invalid(format!("{name} is required"))),
        Err(error) => Err(invalid(format!("{name} is not usable: {error}"))),
    }
}

fn required_database_url(name: &str) -> Result<String, MigrationError> {
    let value = required_env(name)?;
    if !(value.starts_with("postgres://") || value.starts_with("postgresql://")) {
        return Err(invalid(format!(
            "{name} must be a postgres:// or postgresql:// URL"
        )));
    }
    Ok(value)
}

fn load_kek(environment: &str, file: &str) -> Result<Option<Arc<dyn KekProvider>>, MigrationError> {
    if let Some(value) = std::env::var_os(environment) {
        let text = value
            .to_str()
            .ok_or_else(|| invalid(format!("{environment} is not UTF-8")))?;
        return Ok(Some(Arc::new(EnvKek::from_text(text)?)));
    }
    if let Some(value) = std::env::var_os(file) {
        if value.is_empty() {
            return Err(invalid(format!("{file} must name a file")));
        }
        return Ok(Some(Arc::new(FileKek::new(PathBuf::from(value)))));
    }
    Ok(None)
}

struct SourceLayout {
    root: PathBuf,
    host: Option<SourceHost>,
    spaces: Vec<SpaceSource>,
}

struct SourceHost {
    path: PathBuf,
    counts: BTreeMap<String, i64>,
    columns: BTreeMap<String, BTreeSet<String>>,
    space_ids: BTreeSet<Id>,
    has_confirmed_authenticator: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TargetVersions {
    space_version: i64,
    space_min_reader_version: i64,
    host_version: i64,
    host_min_reader_version: i64,
}

impl SourceLayout {
    async fn load(data: &Path) -> Result<Self, MigrationError> {
        let metadata = fs::symlink_metadata(data).map_err(|error| {
            invalid(format!("cannot inspect source {}: {error}", data.display()))
        })?;
        require(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            || format!("source is not a real directory: {}", data.display()),
        )?;
        let root = fs::canonicalize(data)?;
        let host_database = root.join("host").join(HOST_DATABASE_FILE);
        if path_present(&host_database)? {
            require(regular_file(&host_database)?, || {
                format!(
                    "Host database is not a regular file: {}",
                    host_database.display()
                )
            })?;
            let host = SourceHost::load(&host_database).await?;
            let directories = space_directories(&root)?;
            require(
                directories.keys().copied().collect::<BTreeSet<_>>() == host.space_ids,
                || "the Host space directory and spaces/<id> directories do not match".to_owned(),
            )?;
            let mut spaces = Vec::with_capacity(directories.len());
            for (id, directory) in directories {
                spaces.push(load_space_source(&directory, Some(id)).await?);
            }
            return Ok(Self {
                root,
                host: Some(host),
                spaces,
            });
        }

        let spaces = root.join("spaces");
        require(!path_present(&spaces)?, || {
            "source has a spaces directory but no Host database".to_owned()
        })?;
        require_source_database_present(&root)?;
        let space = load_space_source(&root, None).await?;
        Ok(Self {
            root,
            host: None,
            spaces: vec![space],
        })
    }
}

fn space_directories(root: &Path) -> Result<BTreeMap<Id, PathBuf>, MigrationError> {
    let spaces = root.join("spaces");
    if !path_present(&spaces)? {
        return Ok(BTreeMap::new());
    }
    require(fs::symlink_metadata(&spaces)?.is_dir(), || {
        "spaces is not a real directory".to_owned()
    })?;
    let mut directories = BTreeMap::new();
    for entry in fs::read_dir(&spaces)? {
        let entry = entry?;
        let metadata = fs::symlink_metadata(entry.path())?;
        require(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            || {
                format!(
                    "spaces contains a non-directory or symlink: {}",
                    entry.path().display()
                )
            },
        )?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| invalid("a Space directory has no UTF-8 identifier"))?;
        let id = parse_id(name)?;
        require(directories.insert(id, entry.path()).is_none(), || {
            format!("duplicate Space directory {id}")
        })?;
    }
    Ok(directories)
}

impl SourceHost {
    async fn load(path: &Path) -> Result<Self, MigrationError> {
        let mut connection = open_sqlite(path).await?;
        // A stopped source from the previous Host schema is the ordinary
        // case: its security, billing, and sign-in tables were added in place.
        // Host sources may be two minor versions behind the target because
        // every column added since is covered by OPTIONAL_HOST_SOURCE_COLUMNS.
        let found: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut connection)
            .await
            .map_err(sql_database)?;
        let oldest = HOST_SCHEMA_VERSION - 2;
        require(found >= oldest && found <= HOST_SCHEMA_VERSION, || {
            format!(
                "Host schema version {found} is not a supported baseline {oldest} through {HOST_SCHEMA_VERSION}; open it with this build before migrating"
            )
        })?;
        let tables = list_tables(&mut connection).await?;
        for table in HOST_SHARED_TABLES {
            if OPTIONAL_HOST_SOURCE_TABLES.contains(&table) && !tables.contains(table) {
                continue;
            }
            require(tables.contains(table), || {
                format!("Host database is missing table {table}")
            })?;
        }
        for table in &tables {
            require(
                HOST_SHARED_TABLES.contains(&table.as_str()) || table.starts_with("sqlite_"),
                || {
                    format!(
                        "Host database has unknown table {table}; upgrade Neha before migrating"
                    )
                },
            )?;
        }
        let mut columns = BTreeMap::new();
        let mut counts = BTreeMap::new();
        for table in HOST_SHARED_TABLES {
            if !tables.contains(table) {
                continue;
            }
            columns.insert(
                table.to_owned(),
                table_columns(&mut connection, table).await?,
            );
            counts.insert(
                table.to_owned(),
                count_sqlite(&mut connection, table).await?,
            );
        }
        let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM host_spaces")
            .fetch_all(&mut connection)
            .await
            .map_err(sql_database)?;
        if columns
            .get("host_spaces")
            .is_some_and(|present| present.contains("compute_pool"))
        {
            let pools: Vec<Option<String>> =
                sqlx::query_scalar("SELECT DISTINCT compute_pool FROM host_spaces")
                    .fetch_all(&mut connection)
                    .await
                    .map_err(sql_database)?;
            for pool in pools {
                require(pool.as_deref().is_some_and(valid_compute_pool), || {
                    "host_spaces.compute_pool contains an invalid compute pool name".to_owned()
                })?;
            }
        }
        let space_ids = ids
            .into_iter()
            .map(|id| parse_id(&id))
            .collect::<Result<_, _>>()?;
        let has_confirmed_authenticator: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM host_authenticators WHERE confirmed <> 0)",
        )
        .fetch_one(&mut connection)
        .await
        .map_err(sql_database)?;
        Ok(Self {
            path: path.to_path_buf(),
            counts,
            columns,
            space_ids,
            has_confirmed_authenticator,
        })
    }
}

/// Additive Host columns that an older stopped SQLite source may lack. When
/// absent from the source, PostgreSQL supplies `NULL` or the mutable column's
/// default and backfills lazily on demand; when present, migration copies them
/// faithfully.
const OPTIONAL_HOST_SOURCE_COLUMNS: [(&str, &str); 18] = [
    ("host_spaces", "directory_synced_seq"),
    ("host_spaces", "compute_pool"),
    ("host_spaces", "custom_host"),
    ("space_members", "subject"),
    (
        "host_deployment_config",
        "hosted_compute_rate_micro_usd_per_hour",
    ),
    ("host_deployment_config", "hosted_compute_paused"),
    ("host_deployment_config", "hosted_compute_rate_configured"),
    ("host_deployment_config", "web_search_json"),
    ("host_deployment_config", "sealed_web_search_api_key"),
    ("host_deployment_config", "catalog_credits_per_usd"),
    ("host_deployment_usage", "web_search_requests"),
    ("host_deployment_usage", "account_id"),
    ("host_deployment_compute_usage", "account_id"),
    ("host_space_credits", "compute_spent_micro_usd"),
    ("space_invitations", "recipient_identifier"),
    ("space_invitations", "declined_at"),
    ("space_invitations", "landing_kind"),
    ("space_invitations", "landing_id"),
];

async fn build_host_plans(
    connection: &mut PgConnection,
    source_columns: &BTreeMap<String, BTreeSet<String>>,
) -> Result<Vec<TablePlan>, MigrationError> {
    let tables: Vec<&str> = HOST_SHARED_TABLES
        .into_iter()
        .filter(|table| source_columns.contains_key(*table))
        .collect();
    let mut columns_by_table = target_columns_map(connection, &tables).await?;
    let mut plans = Vec::with_capacity(tables.len());
    for table in tables {
        let source_table_columns = &source_columns[table];
        let columns = columns_by_table
            .remove(table)
            .ok_or_else(|| MigrationError::Invalid(format!("PostgreSQL table {table} is missing")))?
            .into_iter()
            .filter(|column| {
                let present = source_table_columns.contains(column.name.as_str());
                present || !OPTIONAL_HOST_SOURCE_COLUMNS.contains(&(table, column.name.as_str()))
            })
            .collect();
        plans.push(TablePlan {
            source: table.to_owned(),
            target: table.to_owned(),
            columns,
            space: false,
            synthetic: false,
        });
    }
    Ok(plans)
}

async fn target_initialized(connection: &mut PgConnection) -> Result<bool, MigrationError> {
    let space = table_exists(connection, "neha_schema").await?;
    let host = table_exists(connection, "host_schema").await?;
    require(space == host, || {
        "unsupported PostgreSQL target schema: only one of neha_schema and host_schema exists"
            .to_owned()
    })?;
    Ok(space && host)
}

async fn verify_target_versions(
    connection: &mut PgConnection,
) -> Result<TargetVersions, MigrationError> {
    let (space_version, space_minimum, space_supported) =
        verify_target_space_version(connection).await?;
    let (host_version, host_minimum) = read_target_version(connection, "host_schema").await?;
    let host_schema_ready = crate::postgres::host_rollout_objects_present(connection).await?;
    let host_supported = host_schema_ready
        && ((host_version == HOST_SCHEMA_VERSION && host_minimum == Some(HOST_SCHEMA_VERSION))
            || (host_version == HOST_SCHEMA_VERSION - 1
                && host_minimum == Some(HOST_SCHEMA_VERSION - 1))
            || (host_version == HOST_SCHEMA_VERSION - 2
                && host_minimum == Some(HOST_SCHEMA_VERSION - 2)));
    require(space_supported && host_supported, || {
        format!(
            "unsupported PostgreSQL target schema versions: Space {}/{}, Host {}/{}; expected Space {}/{} or expanded {}/{} and Host {}/{} or expanded {}/{} or {}/{} with all rollout objects; run migrate-schema --expand before migration",
            space_version,
            version_label(space_minimum),
            host_version,
            version_label(host_minimum),
            SCHEMA_VERSION,
            SCHEMA_VERSION,
            SCHEMA_VERSION - 1,
            SCHEMA_VERSION - 1,
            HOST_SCHEMA_VERSION,
            HOST_SCHEMA_VERSION,
            HOST_SCHEMA_VERSION - 1,
            HOST_SCHEMA_VERSION - 1,
            HOST_SCHEMA_VERSION - 2,
            HOST_SCHEMA_VERSION - 2
        )
    })?;
    let space_min_reader_version = space_minimum.expect("supported Space minimum");
    verify_target_space_objects(connection, space_version, space_min_reader_version).await?;
    Ok(TargetVersions {
        space_version,
        space_min_reader_version,
        host_version,
        host_min_reader_version: host_minimum.expect("supported Host minimum"),
    })
}

async fn target_has_data(
    connection: &mut PgConnection,
    space_ids: &BTreeSet<Id>,
) -> Result<bool, MigrationError> {
    if target_host_has_data(connection).await? {
        return Ok(true);
    }
    target_spaces_have_data(connection, space_ids)
        .await
        .map_err(MigrationError::from)
}

async fn target_host_has_data(connection: &mut PgConnection) -> Result<bool, MigrationError> {
    let present = existing_tables(connection, &HOST_SHARED_TABLES).await?;
    let checks: Vec<String> = HOST_SHARED_TABLES
        .into_iter()
        .filter(|table| present.contains(*table))
        .map(|table| format!("EXISTS(SELECT 1 FROM {})", quote_ident(table)))
        .collect();
    if checks.is_empty() {
        return Ok(false);
    }
    let sql = format!("SELECT {}", checks.join(" OR "));
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_one(&mut *connection)
        .await
        .map_err(sql_database)
}

async fn validate_resume_target(
    connection: &mut PgConnection,
    source: &SourceLayout,
    catalog: &PgPool,
) -> Result<(), MigrationError> {
    let target_ids = target_space_ids(connection, catalog).await?;
    let source_ids = source
        .spaces
        .iter()
        .map(SpaceSource::id)
        .collect::<BTreeSet<_>>();
    require(target_ids.is_subset(&source_ids), || {
        "the PostgreSQL target contains Space ids absent from the source".to_owned()
    })?;
    validate_spaces_resume(connection, &source_ids).await?;
    if let Some(host) = &source.host {
        require(target_ids.is_subset(&host.space_ids), || {
            "the PostgreSQL Host contains Space ids absent from the source".to_owned()
        })?;
    } else {
        require(!target_host_has_data(connection).await?, || {
            "a single-Space migration cannot resume into a database that contains Host data"
                .to_owned()
        })?;
    }
    Ok(())
}

async fn target_space_ids(
    connection: &mut PgConnection,
    catalog: &PgPool,
) -> Result<BTreeSet<Id>, MigrationError> {
    let mut ids = BTreeSet::new();
    if table_exists(connection, "host_spaces").await? {
        let host_ids: Vec<String> = sqlx::query_scalar("SELECT id FROM host_spaces")
            .fetch_all(&mut *connection)
            .await
            .map_err(sql_database)?;
        ids.extend(
            host_ids
                .into_iter()
                .map(|id| parse_id(&id))
                .collect::<Result<Vec<_>, _>>()?,
        );
    }
    ids.extend(target_space_catalog_ids(connection, catalog).await?);
    Ok(ids)
}

async fn delete_host_rows(
    target: &mut PgConnection,
    plans: &[TablePlan],
) -> Result<(), MigrationError> {
    for plan in plans {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {}",
            quote_ident(&plan.target)
        )))
        .execute(&mut *target)
        .await
        .map_err(sql_database)?;
    }
    Ok(())
}

/// A source with a stored rate but no configured marker predates the marker:
/// every row's rate is an explicit Operator choice.
fn source_rate_is_authoritative(columns: Option<&std::collections::BTreeSet<String>>) -> bool {
    columns.is_some_and(|columns| {
        columns.contains("hosted_compute_rate_micro_usd_per_hour")
            && !columns.contains("hosted_compute_rate_configured")
    })
}

async fn migrate_host(
    source: &SourceHost,
    plans: &[TablePlan],
    runtime: &PgPool,
    owner: &mut PgConnection,
    target: TargetVersions,
    resume: bool,
    report: &mut String,
) -> Result<(), MigrationError> {
    let mut source_connection = open_sqlite(&source.path).await?;
    for plan in plans {
        validate_source_plan(plan, &source.columns)?;
    }
    let mut transaction = runtime.begin().await.map_err(sql_database)?;
    if resume {
        delete_host_rows(&mut transaction, plans).await?;
    }
    for plan in plans {
        if source.counts[&plan.source] == 0 {
            continue;
        }
        copy_table(&mut source_connection, &mut transaction, plan, None).await?;
    }
    // A #731-era source has the rate column but not the configured marker.
    // Every stored rate there is an Operator choice, including `$0`, so keep
    // it authoritative instead of letting the current environment default
    // turn an upgraded Free Deployment into a paid one.
    if source_rate_is_authoritative(source.columns.get("host_deployment_config")) {
        sqlx::query("UPDATE host_deployment_config SET hosted_compute_rate_configured = 1")
            .execute(&mut *transaction)
            .await
            .map_err(sql_database)?;
    }
    let mut counts = Vec::new();
    for plan in plans {
        let target = count_target_host(&mut transaction, &plan.target).await?;
        let expected = source.counts[&plan.source];
        require(target == expected, || {
            format!(
                "Host table {} row count differs: source {expected}, target {target}",
                plan.target
            )
        })?;
        counts.push((plan.target.clone(), expected, target));
    }
    transaction.commit().await.map_err(sql_database)?;
    // `host_schema` is read-only for the runtime role; align its version row
    // using the owner connection once the Host table copy has committed.
    let mut owner_tx = owner.begin().await.map_err(sql_database)?;
    sqlx::query(
        "INSERT INTO host_schema (version, min_reader_version) VALUES ($1, $2) \
         ON CONFLICT (version) DO UPDATE SET min_reader_version = EXCLUDED.min_reader_version",
    )
    .bind(target.host_version)
    .bind(target.host_min_reader_version)
    .execute(&mut *owner_tx)
    .await
    .map_err(sql_database)?;
    sqlx::query("DELETE FROM host_schema WHERE version <> $1")
        .bind(target.host_version)
        .execute(&mut *owner_tx)
        .await
        .map_err(sql_database)?;
    owner_tx.commit().await.map_err(sql_database)?;
    writeln!(report, "Host tables:").ok();
    for (table, source, target) in counts {
        writeln!(report, "  {table}: {source} -> {target}").ok();
    }
    writeln!(
        report,
        "  host_schema.version/min_reader_version: {}/{}",
        target.host_version, target.host_min_reader_version
    )
    .ok();
    writeln!(report).ok();
    Ok(())
}

async fn verify_host_read_only(
    source: &SourceHost,
    plans: &[TablePlan],
    connection: &mut PgConnection,
    report: &mut String,
) -> Result<(), MigrationError> {
    for plan in plans {
        validate_source_plan(plan, &source.columns)?;
    }
    let mut counts = Vec::new();
    for plan in plans {
        let source_count = source.counts[&plan.source];
        let target = count_target_host(connection, &plan.target).await?;
        require(target == source_count, || {
            format!(
                "Host table {} row count differs: source {source_count}, target {target}",
                plan.target
            )
        })?;
        counts.push((plan.target.clone(), source_count, target));
    }
    writeln!(report, "Host tables:").ok();
    for (table, source_count, target) in counts {
        writeln!(report, "  {table}: {source_count} -> {target}").ok();
    }
    writeln!(report, "  host_schema.version: {HOST_SCHEMA_VERSION}").ok();
    writeln!(report).ok();
    Ok(())
}

fn render_source_only(report: &mut String, source: &SourceLayout) -> Result<(), MigrationError> {
    if let Some(host) = &source.host {
        writeln!(report, "Host tables:").ok();
        for (table, count) in &host.counts {
            writeln!(report, "  {table}: {count} -> -").ok();
        }
        writeln!(report, "  host_schema.version: {HOST_SCHEMA_VERSION} -> -").ok();
        writeln!(report).ok();
    }
    for space in &source.spaces {
        render_space_source_only(space, report);
    }
    Ok(())
}

fn render_planned(report: &mut String, source: &SourceLayout) -> Result<(), MigrationError> {
    render_source_only(report, source)?;
    writeln!(
        report,
        "Target rows are empty; the lists above show source counts."
    )
    .ok();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::Duration;

    use neha::record::{
        Author, AutomationAdded, AutomationFired, AutomationOutcome, AutomationSchedule,
        AutomationTrigger, EventDraft, EventKind,
    };
    use neha::seq::Seq;
    use neha::time::Timestamp;
    use neha::usage::{PricingStatus, ProviderScope, Usage, UsageCallKind};
    use neha_host::HostStore;
    use neha_record::store::rows::UsageRecordRow;
    use neha_record_sql::store::RecordBackend;
    use neha_record_sql::store::postgres::PostgresStore;
    use neha_space::test_support::postgres::{
        RETIRED_V39_TABLES, V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES, V44_TABLES,
        V45_TABLES, due_wakeups_in, try_wake_scanner_lock,
    };
    use neha_space::{DeploymentMode, Home, Secrets, Store};
    use serde_json::json;
    use sqlx::SqliteConnection;
    use sqlx::sqlite::SqliteConnectOptions;
    use uuid::Uuid;

    const PASSWORD: &str = "correct horse battery staple";
    const BACKFILLED_MEMORY_TEXT: &str = "remember the harbor code";

    #[test]
    fn a_source_with_a_rate_but_no_marker_keeps_its_rate_authoritative() {
        let mut columns = std::collections::BTreeSet::new();
        columns.insert("hosted_compute_rate_micro_usd_per_hour".to_owned());
        assert!(source_rate_is_authoritative(Some(&columns)));
        columns.insert("hosted_compute_rate_configured".to_owned());
        assert!(!source_rate_is_authoritative(Some(&columns)));
        assert!(!source_rate_is_authoritative(None));
    }

    struct Seed {
        root: PathBuf,
        space: Id,
        account: Id,
        provider: Id,
        vault_entry: Id,
        vault_generation: Id,
        vault_ciphertext: Vec<u8>,
        master_key: Vec<u8>,
    }

    struct HostSeed {
        space: Id,
        owner: Id,
    }

    async fn open_sqlite_rw(path: &Path) -> SqliteConnection {
        SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(false),
        )
        .await
        .unwrap()
    }

    async fn open_test_space_store(home: &Home, space: Id) -> Store {
        Store::open_with_options(
            home,
            Some(&space.to_string()),
            neha_record_sql::store::SqliteOpenOptions::fast_for_test(),
        )
        .await
        .unwrap()
    }

    async fn seed_space(root: &Path, id: Id) -> Seed {
        let home = Home::open(root).unwrap();
        let store = Arc::new(open_test_space_store(&home, id).await);
        let account = Id::new();
        let db = sqlx::SqlitePool::connect(&format!("sqlite://{}", home.db_path().display()))
            .await
            .unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        sqlx::query(
            "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
             VALUES (?1, 'Ada', ?2, 1, ?3)",
        )
        .bind(account.to_string())
        .bind(neha_host::test_support::password_hash(PASSWORD))
        .bind(now)
        .execute(&db)
        .await
        .unwrap();
        db.close().await;
        let projected = store.open_projected().await.unwrap();
        projected
            .append(neha_space::AppendRequest::new(
                Id::new(),
                "migration:fixture",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(account),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
            ))
            .await
            .unwrap();
        drop(projected);
        let secrets = Secrets::load(&home, store.backend(), store.space_scope().to_owned())
            .await
            .unwrap();
        let provider = Id::new();
        secrets
            .store_provider_key(provider, "provider-secret")
            .await
            .unwrap();
        secrets.worker_token(Id::new()).await.unwrap();
        let entry = Id::new();
        let generation = Id::new();
        let ciphertext = secrets
            .seal_vault_value(entry, account, generation, "vault-secret")
            .unwrap();
        let mut database = open_sqlite_rw(&home.db_path()).await;
        sqlx::query(
            "INSERT INTO vault_values (entry, owner, sealed, ciphertext) VALUES (?, ?, ?, ?)",
        )
        .bind(entry.to_string())
        .bind(account.to_string())
        .bind(generation.to_string())
        .bind(&ciphertext)
        .execute(&mut database)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO push_subscriptions \
             (endpoint, account_id, session_id, p256dh, auth, created_at) \
             VALUES ('https://push.example/one', ?, NULL, 'p256dh', 'auth', 1)",
        )
        .bind(account.to_string())
        .execute(&mut database)
        .await
        .unwrap();
        database.close().await.unwrap();
        drop(secrets);
        Arc::try_unwrap(store)
            .ok()
            .expect("the store is no longer shared")
            .close()
            .await
            .unwrap();
        let mut checkpoint = open_sqlite_rw(&home.db_path()).await;
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(&mut checkpoint)
            .await
            .unwrap();
        checkpoint.close().await.unwrap();
        let master_key = fs::read(root.join("secrets").join("master.key")).unwrap();
        Seed {
            root: root.to_path_buf(),
            space: id,
            account,
            provider,
            vault_entry: entry,
            vault_generation: generation,
            vault_ciphertext: ciphertext,
            master_key,
        }
    }

    /// Rebuilds every canonical projection table from the retained record
    /// through the explicit offline helper and certifies the cursor marker.
    async fn materialize_sqlite_projections(root: &Path, space: Id) {
        let home = Home::open(root).unwrap();
        let store = open_test_space_store(&home, space).await;
        store.close().await.unwrap();
        let mut connection = open_sqlite_rw(&home.db_path()).await;
        let mut transaction = sqlx::Connection::begin(&mut connection).await.unwrap();
        neha_record_sql::store::projection_metadata::rebuild_projections_in_tx(
            &mut neha_record_sql::db::DbExec::Sqlite(&mut transaction),
        )
        .await
        .unwrap();
        transaction.commit().await.unwrap();
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(&mut connection)
            .await
            .unwrap();
        connection.close().await.unwrap();
    }

    async fn assert_backfilled_memory_tombstone(
        target: &TestTarget,
        space: Id,
        owner: Id,
        bot: Id,
        removed_seq: i64,
        text: &str,
    ) {
        let expected = neha_record::projection::MemoryTombstoneRow::new(
            bot,
            neha::memory::MemoryScope::Owner,
            None,
            owner,
            text,
            Seq::from_i64(removed_seq).unwrap(),
        )
        .expect("removed memory text has a tombstone");
        let rows: Vec<(String, String, String, String, String, String, i64)> = sqlx::query_as(
            "SELECT bot_id, scope, scope_id, acting_user_id, match_hash, text, removed_seq \
             FROM memory_tombstones WHERE space_id = $1::uuid",
        )
        .bind(*space.as_uuid())
        .fetch_all(&target.admin)
        .await
        .unwrap();
        assert_eq!(
            rows,
            vec![(
                expected.bot_id,
                expected.scope,
                expected.scope_id,
                expected.acting_user_id,
                expected.match_hash,
                expected.text,
                expected.removed_seq,
            )],
            "a schema 75 source backfills its stored Memory removal intent"
        );
    }

    async fn append_rich_migration_corpus(seed: &Seed) -> i64 {
        let home = Home::open(&seed.root).unwrap();
        let store = open_test_space_store(&home, seed.space).await;
        let owner = seed.account;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let file = Id::new();
        let root = Id::new();
        let run = Id::new();
        let action = Id::new();
        let approval = Id::new();
        let question = Id::new();
        let card_message = Id::new();
        let page = Id::new();
        let group = Id::new();
        let group_root = Id::new();
        let group_message = Id::new();
        let task = Id::new();
        let work = Id::new();
        let memory = Id::new();
        let scheduled = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let run_data = json!({
            "run":run,"chat":chat,"bot":bot,"command":Id::new(),"message":root,
        });
        let work_data = AutomationAdded {
            work,
            bot,
            conversation: chat,
            creator: owner,
            name: "migration-standing".to_owned(),
            trigger: AutomationTrigger::Schedule(AutomationSchedule {
                at: Some(scheduled),
                ..AutomationSchedule::default()
            }),
            prompt: "do the automation".to_owned(),
            time_zone: "UTC".to_owned(),
        };
        let drafts = vec![
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/migration"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot":bot,"owner":owner,"name":"Scout","computer":computer,"chat":chat}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat":chat,"owner":owner,"bot":bot}),
            ),
            EventDraft::new(
                EventKind::FileAdded,
                Author::User(owner),
                json!({"file":file,"chat":chat,"name":"Grüße.csv","media_type":"text/csv","size":7,"sha256":"a".repeat(64)}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message":root,"chat":chat,"text":"Grüße Σ 中文 %_\\"}),
            ),
            EventDraft::new(EventKind::RunQueued, Author::Bot(bot), run_data.clone()).acting(owner),
            EventDraft::new(EventKind::RunStarted, Author::Bot(bot), run_data.clone()).acting(owner),
            EventDraft::new(
                EventKind::RunAccess,
                Author::Bot(bot),
                json!({"run":run,"full_access":false,"grants":[],"cwd_writable":false}),
            ).acting(owner),
            EventDraft::new(
                EventKind::RunReply,
                Author::Bot(bot),
                json!({"run":run,"step":1,"content":"Working","calls":[{"call":"call-1","tool":"shell","arguments":{"command":"true"}}],"usage":{"uncached_input":3,"cache_read":4,"cache_write":5,"output":6,"reasoning":7}}),
            ).acting(owner),
            EventDraft::new(
                EventKind::RunStep,
                Author::Bot(bot),
                json!({"run":run,"step":1,"tool_calls":1}),
            ).acting(owner),
            EventDraft::new(
                EventKind::ActionStarted,
                Author::Bot(bot),
                json!({"run":run,"step":1,"action":action,"tool":"shell","arguments":{"command":"true"}}),
            ).acting(owner),
            EventDraft::new(
                EventKind::ActionFinished,
                Author::Bot(bot),
                json!({"run":run,"step":1,"action":action,"tool":"shell","status":"succeeded","output":"ok","shell":{"exit_code":0,"stdout_sha256":"b".repeat(64),"stdout":"ok","stdout_truncated":false,"stdout_complete":true}}),
            ).acting(owner),
            EventDraft::new(
                EventKind::ApprovalRequested,
                Author::Bot(bot),
                json!({
                    "approval":approval,"run":run,"bot":bot,"computer":computer,
                    "chat":chat,"acting":owner,"action":action,"index":0,"step":1,
                    "call":"call-1","tool":"shell","arguments":{"command":"true"},
                    "summary":"shell: true","reason":"first_use_local","lasting_scope":null,
                    "cautions":["not_undoable"],"handoff":true,
                }),
            ).acting(owner),
            EventDraft::new(
                EventKind::ApprovalDecided,
                Author::User(owner),
                json!({"approval":approval,"run":run,"allow":true,"lasting":false,"user":owner}),
            ).acting(owner),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(bot),
                json!({"message":card_message,"chat":chat,"text":"Continue?","run":run,"card":{"kind":"question","question":question,"input":{"text":"Continue?"}}}),
            ).acting(owner),
            EventDraft::new(
                EventKind::QuestionRequested,
                Author::Bot(bot),
                json!({"question":question,"message":card_message,"run":run,"chat":chat,"bot":bot,"acting":owner,"step":1,"index":0,"call":"call-1","input":{"text":"Continue?"},"expires_at":null}),
            ).acting(owner),
            EventDraft::new(
                EventKind::PageCreated,
                Author::Bot(bot),
                json!({"page":page,"owner":owner,"bot":bot,"source_chat":chat,"title":"Report"}),
            ).acting(owner),
            EventDraft::new(
                EventKind::PageSaved,
                Author::Bot(bot),
                json!({"page":page,"version":1,"media_type":"text/html","size":5,"sha256":"c".repeat(64)}),
            ).acting(owner),
            EventDraft::new(
                EventKind::ChatCompacted,
                Author::Bot(bot),
                json!({"chat":chat,"bot":bot,"up_to_seq":Seq::from_i64(6).unwrap(),"summary":"Summary"}),
            ).acting(owner),
            EventDraft::new(
                EventKind::GroupCreated,
                Author::User(owner),
                json!({"group":group,"owner":owner,"name":"Migration"}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message":group_root,"chat":group,"text":"Group root"}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(bot),
                json!({"message":group_message,"chat":group,"text":"Bot activity","reply_to":group_root}),
            ).acting(owner),
            EventDraft::new(
                EventKind::TaskCreated,
                Author::User(owner),
                json!({"task":task,"group":group,"root_message":group_root,"owner":owner,"state":"ready"}),
            ),
            EventDraft::new(
                EventKind::AutomationAdded,
                Author::Bot(bot),
                serde_json::to_value(work_data).unwrap(),
            ).acting(owner),
            EventDraft::new(
                EventKind::AutomationFired,
                Author::Bot(bot),
                json!({"work":work,"scheduled_at":scheduled,"outcome":{"kind":"started","run":run}}),
            ).acting(owner),
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(bot),
                json!({"run":run,"status":"succeeded","error":null,"usage":null,"reply":null}),
            ).acting(owner),
            EventDraft::new(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                json!({
                    "memory": memory,
                    "bot": bot,
                    "kind": "rule",
                    "scope": "owner",
                    "scope_id": null,
                    "author": owner,
                    "author_bot": false,
                    "acting": owner,
                    "source": root,
                    "source_kind": "message",
                    "text": BACKFILLED_MEMORY_TEXT,
                    "replaces": [],
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::MemoryRemoved,
                Author::User(owner),
                json!({"memory": memory}),
            ),
        ];
        let appended = store
            .append(neha_space::AppendRequest::new(
                Id::new(),
                "migration:rich".to_owned(),
                drafts,
            ))
            .await
            .unwrap();
        let last = appended.events.last().unwrap().seq.as_i64();
        store.close().await.unwrap();
        last
    }

    struct EventFactsSeed {
        bot: Id,
        chat: Id,
        clean_task: Id,
        tainted_task: Id,
        origin_message: Id,
        work: Id,
        pruned_work: Id,
        watch_work: Id,
        run1: Id,
        run2: Id,
        run3: Id,
        run4: Id,
        run5: Id,
        steer: Id,
        run1_queued_at: i64,
        run1_finished_at: i64,
        run2_queued_at: i64,
        run3_queued_at: i64,
        run3_finished_at: i64,
        run4_queued_at: i64,
        run5_queued_at: i64,
        steer_seq: i64,
    }

    async fn append_event_facts_corpus(seed: &Seed) -> EventFactsSeed {
        let home = Home::open(&seed.root).unwrap();
        let store = open_test_space_store(&home, seed.space).await;
        let owner = seed.account;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let root = Id::new();
        let group_root = Id::new();
        let steer = Id::new();
        let clean_task = Id::new();
        let tainted_task = Id::new();
        let work = Id::new();
        let pruned_work = Id::new();
        let watch_work = Id::new();
        let run1 = Id::new();
        let run2 = Id::new();
        let run3 = Id::new();
        let run4 = Id::new();
        let run5 = Id::new();
        let command1 = Id::new();
        let command2 = Id::new();
        let due = Timestamp::from_microseconds(4_102_444_800_000_000).unwrap();
        let run1_data = json!({
            "run": run1,
            "chat": chat,
            "bot": bot,
            "command": command1,
            "message": root,
        });
        let drafts = vec![
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/event-facts"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot":bot,"owner":owner,"name":"Scout","computer":computer,"chat":chat}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat":chat,"owner":owner,"bot":bot}),
            ),
            EventDraft::new(
                EventKind::GroupCreated,
                Author::User(owner),
                json!({"group":group,"owner":owner,"name":"Event Facts"}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message":root,"chat":chat,"text":"Start"}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message":group_root,"chat":group,"text":"Group root"}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message":steer,"chat":chat,"text":"Steer"}),
            ),
            EventDraft::new(
                EventKind::TaskCreated,
                Author::User(owner),
                json!({
                    "task": tainted_task,
                    "group": group,
                    "root_message": group_root,
                    "owner": owner,
                    "state": "ready",
                    "origin_message": group_root,
                    "external_taint": true,
                }),
            ),
            EventDraft::new(
                EventKind::TaskCreated,
                Author::User(owner),
                json!({
                    "task": clean_task,
                    "group": group,
                    "root_message": group_root,
                    "owner": owner,
                    "state": "ready",
                }),
            ),
            EventDraft::new(
                EventKind::AutomationAdded,
                Author::Bot(bot),
                serde_json::to_value(AutomationAdded {
                    work,
                    bot,
                    conversation: chat,
                    creator: owner,
                    name: "event-facts-standing".to_owned(),
                    trigger: AutomationTrigger::Schedule(AutomationSchedule {
                        at: Some(due),
                        ..AutomationSchedule::default()
                    }),
                    prompt: "do the work".to_owned(),
                    time_zone: "UTC".to_owned(),
                })
                .unwrap(),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": run1,
                    "chat": chat,
                    "bot": bot,
                    "command": command1,
                    "message": root,
                    "origin": "automation",
                    "automation": work,
                    "locale": "zh-CN",
                }),
            )
            .acting(owner),
            EventDraft::new(EventKind::RunStarted, Author::Bot(bot), run1_data.clone())
                .acting(owner),
            EventDraft::new(
                EventKind::RunSteered,
                Author::User(owner),
                json!({"run": run1, "message": steer}),
            ),
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(bot),
                json!({"run": run1, "status": "succeeded"}),
            )
            .acting(owner),
            // The parent Run already ended, so only the backfill can recover
            // the derivation child's Schedule lineage from retained events.
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": run2,
                    "chat": chat,
                    "bot": bot,
                    "command": command2,
                    "message": root,
                    "origin": "subagent",
                    "subagent_parent": run1,
                }),
            )
            .acting(owner),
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
        ];
        let appended = store
            .append(neha_space::AppendRequest::new(
                Id::new(),
                "migration:event-facts".to_owned(),
                drafts,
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
        let run1_finished = event(EventKind::RunFinished, "run", run1);
        let run2_queued = event(EventKind::RunQueued, "run", run2);
        let run3_queued = event(EventKind::RunQueued, "run", run3);
        let run3_finished = event(EventKind::RunFinished, "run", run3);
        let run4_queued = event(EventKind::RunQueued, "run", run4);
        let run5_queued = event(EventKind::RunQueued, "run", run5);
        let steer_event = event(EventKind::RunSteered, "message", steer);
        let facts = EventFactsSeed {
            bot,
            chat,
            clean_task,
            tainted_task,
            origin_message: group_root,
            work,
            pruned_work,
            watch_work,
            run1,
            run2,
            run3,
            run4,
            run5,
            steer,
            run1_queued_at: run1_queued.at.as_microseconds(),
            run1_finished_at: run1_finished.at.as_microseconds(),
            run2_queued_at: run2_queued.at.as_microseconds(),
            run3_queued_at: run3_queued.at.as_microseconds(),
            run3_finished_at: run3_finished.at.as_microseconds(),
            run4_queued_at: run4_queued.at.as_microseconds(),
            run5_queued_at: run5_queued.at.as_microseconds(),
            steer_seq: steer_event.seq.as_i64(),
        };
        store.close().await.unwrap();
        facts
    }

    async fn seed_automation(seed: &Seed) -> Timestamp {
        let home = Home::open(&seed.root).unwrap();
        let store = open_test_space_store(&home, seed.space).await;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let work = Id::new();
        let due = Timestamp::from_microseconds(4_102_444_800_000_000).unwrap();
        let work_data = AutomationAdded {
            work,
            bot,
            conversation: chat,
            creator: seed.account,
            name: "future".to_owned(),
            trigger: AutomationTrigger::Schedule(AutomationSchedule {
                at: Some(due),
                ..AutomationSchedule::default()
            }),
            prompt: "do the work".to_owned(),
            time_zone: "UTC".to_owned(),
        };
        store
            .append(neha_space::AppendRequest::new(
                Id::new(),
                "migration:automation",
                vec![
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(seed.account),
                        json!({
                            "computer": computer,
                            "owner": seed.account,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace"
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(seed.account),
                        json!({
                            "bot": bot,
                            "owner": seed.account,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(seed.account),
                        json!({"chat": chat, "owner": seed.account, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        serde_json::to_value(&work_data).unwrap(),
                    )
                    .acting(seed.account),
                ],
            ))
            .await
            .unwrap();
        store.close().await.unwrap();
        materialize_sqlite_projections(&seed.root, seed.space).await;
        due
    }

    async fn seed_overdue_automation_run(seed: &Seed, scheduled_at: Timestamp) {
        let home = Home::open(&seed.root).unwrap();
        let store = open_test_space_store(&home, seed.space).await;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let work = Id::new();
        let run = Id::new();
        let work_data = AutomationAdded {
            work,
            bot,
            conversation: chat,
            creator: seed.account,
            name: "overdue".to_owned(),
            trigger: AutomationTrigger::Schedule(AutomationSchedule {
                at: Some(scheduled_at),
                ..AutomationSchedule::default()
            }),
            prompt: "do the work".to_owned(),
            time_zone: "UTC".to_owned(),
        };
        let firing = AutomationFired {
            work,
            scheduled_at,
            manual: false,
            outcome: AutomationOutcome::Started { run, check: None },
        };
        store
            .append(neha_space::AppendRequest::new(
                Id::new(),
                "migration:overdue-automation",
                vec![
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(seed.account),
                        json!({
                            "computer": computer,
                            "owner": seed.account,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace"
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(seed.account),
                        json!({
                            "bot": bot,
                            "owner": seed.account,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(seed.account),
                        json!({"chat": chat, "owner": seed.account, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        serde_json::to_value(&work_data).unwrap(),
                    )
                    .acting(seed.account),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": Id::new(),
                            "settles_command": false,
                            "origin": "automation",
                            "automation": work,
                            "quiet": true,
                            "automation_scheduled_at": scheduled_at
                        }),
                    )
                    .acting(seed.account),
                    EventDraft::new(
                        EventKind::AutomationFired,
                        Author::Bot(bot),
                        serde_json::to_value(&firing).unwrap(),
                    )
                    .acting(seed.account),
                ],
            ))
            .await
            .unwrap();
        store.close().await.unwrap();
        materialize_sqlite_projections(&seed.root, seed.space).await;
    }

    async fn seed_host_deployment(
        root: &Path,
        email: &str,
        address: &str,
        pool: Option<&str>,
        credit: Option<u64>,
    ) -> HostSeed {
        let host = HostStore::open_fast_for_test(root).await.unwrap();
        let owner = host
            .create_account(
                email,
                "Owner",
                &neha_host::test_support::password_hash(PASSWORD),
                true,
                1,
            )
            .await
            .unwrap();
        let space = Id::new();
        if let Some(pool) = pool {
            host.insert_space_in_pool(space, address, "Space", owner.id, pool)
                .await
                .unwrap();
        } else {
            host.insert_space(space, address, "Space", owner.id)
                .await
                .unwrap();
        }
        host.activate_space(space).await.unwrap();
        host.ensure_space_member(space, owner.id, "owner")
            .await
            .unwrap();
        if let Some(credit) = credit {
            host.grant_account_credit(owner.id, credit, Some("seed"), owner.id)
                .await
                .unwrap();
        }
        seed_space(&root.join("spaces").join(space.to_string()), space).await;
        drop(host);
        HostSeed {
            space,
            owner: owner.id,
        }
    }

    async fn restore_sqlite_legacy_markers(source: &mut SqliteConnection) {
        let last_seq: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'last_seq'")
            .fetch_one(&mut *source)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO meta (key, value) VALUES \
             ('projection_seq', ?1), \
             ('hot_state_manifest_version', ?2), \
             ('max_authority_kind_version', ?3) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(&last_seq)
        .bind(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
        .bind(neha_record::projection::MAX_AUTHORITY_KIND_VERSION.to_string())
        .execute(&mut *source)
        .await
        .unwrap();
    }

    async fn set_source_space_version(root: &Path, space: Id, version: i64) {
        let mut source = open_sqlite_rw(
            &root
                .join("spaces")
                .join(space.to_string())
                .join("db")
                .join(neha_space::SPACE_DATABASE_FILE),
        )
        .await;
        rewind_source(&mut source, version).await;
        source.close().await.unwrap();
    }

    // Recreate the physical source as well as its declared reader version.
    // The caller supplies any pre-77 event-fact rewind needed by its corpus.
    async fn rewind_source(source: &mut SqliteConnection, version: i64) {
        if version < neha::schema::MCP_USER_OAUTH_CLIENTS_SCHEMA_VERSION {
            sqlx::query("ALTER TABLE mcps DROP COLUMN user_oauth_clients_json")
                .execute(&mut *source)
                .await
                .unwrap();
        }
        if version < neha::schema::THREAD_ARCHIVE_SCHEMA_VERSION {
            for index in ["threads_group_archived_activity", "tasks_group_archived"] {
                sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX IF EXISTS {index}")))
                    .execute(&mut *source)
                    .await
                    .unwrap();
            }
            for (table, column) in [
                ("threads", "archived_at"),
                ("tasks", "archived_at"),
                ("tasks", "state_changed_at"),
            ] {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "ALTER TABLE {table} DROP COLUMN {column}"
                )))
                .execute(&mut *source)
                .await
                .unwrap();
            }
        }
        if version < neha::schema::COMPUTER_APP_POLICY_SCHEMA_VERSION {
            for column in ["app_grants_json", "require_foreground_consent"] {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "ALTER TABLE computers DROP COLUMN {column}"
                )))
                .execute(&mut *source)
                .await
                .unwrap();
            }
        }
        if version < neha::schema::SPACE_LIMITS_SCHEMA_VERSION {
            sqlx::query("ALTER TABLE space_settings DROP COLUMN limits_json")
                .execute(&mut *source)
                .await
                .unwrap();
        }
        if version < neha::schema::TASK_STATUS_HONESTY_SCHEMA_VERSION {
            sqlx::query("ALTER TABLE tasks DROP COLUMN state_reason")
                .execute(&mut *source)
                .await
                .unwrap();
            sqlx::query("ALTER TABLE tasks DROP COLUMN state_history_json")
                .execute(&mut *source)
                .await
                .unwrap();
        }
        if version < neha::schema::WORKSPACE_ARCHIVE_MULTIPART_SCHEMA_VERSION {
            sqlx::query("ALTER TABLE computer_workspace_archives DROP COLUMN multipart_upload_id")
                .execute(&mut *source)
                .await
                .unwrap();
        }
        if version < neha::schema::COMMAND_ACTOR_SCHEMA_VERSION {
            sqlx::query("ALTER TABLE commands DROP COLUMN actor_id")
                .execute(&mut *source)
                .await
                .unwrap();
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {version}"
        )))
        .execute(&mut *source)
        .await
        .unwrap();
        sqlx::query("UPDATE meta SET value = ? WHERE key = 'min_reader_version'")
            .bind(version.to_string())
            .execute(&mut *source)
            .await
            .unwrap();
        if version < neha_record::projection::MARKER_RETIREMENT_SCHEMA_VERSION {
            restore_sqlite_legacy_markers(source).await;
        }
    }

    async fn ensure_pg_fixtures(url: &str) {
        static READY: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
        READY
            .get_or_init(|| async {
                let mut connection = PgConnection::connect(url).await.unwrap();
                let reader_ready: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pg_roles \
                     WHERE rolname = 'neha_migrate_reader' \
                       AND rolcanlogin AND NOT rolsuper AND NOT rolbypassrls \
                       AND NOT rolcreatedb AND NOT rolcreaterole)",
                )
                .fetch_one(&mut connection)
                .await
                .unwrap();
                if !reader_ready {
                    let reader_lock = neha_sql::advisory_locks::TEST_MIGRATE_READER_ROLE_LOCK;
                    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                        "DO $$ BEGIN PERFORM pg_advisory_xact_lock({reader_lock}); \
                         IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_migrate_reader') THEN \
                         CREATE ROLE neha_migrate_reader LOGIN PASSWORD 'neha_migrate' NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE; \
                         END IF; \
                         ALTER ROLE neha_migrate_reader LOGIN PASSWORD 'neha_migrate' NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE; \
                         END $$"
                    )))
                    .execute(&mut connection)
                    .await
                    .unwrap();
                }
                let runtime_ready: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pg_roles WHERE rolname = 'neha_runtime')",
                )
                .fetch_one(&mut connection)
                .await
                .unwrap();
                if !runtime_ready {
                    let runtime_lock = neha_sql::advisory_locks::TEST_RUNTIME_ROLE_LOCK;
                    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                        "DO $$ BEGIN PERFORM pg_advisory_xact_lock({runtime_lock}); \
                         IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_runtime') THEN \
                         CREATE ROLE neha_runtime LOGIN PASSWORD 'neha_runtime'; \
                         END IF; \
                         END $$"
                    )))
                    .execute(&mut connection)
                    .await
                    .unwrap();
                }
                connection.close().await.unwrap();
            })
            .await;
    }

    struct TestTarget {
        base: String,
        schema: String,
        owner_url: String,
        runtime_url: String,
        catalog_url: String,
        admin: PgPool,
        runtime: PgPool,
        catalog: PgPool,
    }

    impl TestTarget {
        async fn fresh(url: &str) -> Self {
            Self::create_fresh(url).await
        }

        async fn initialized(url: &str) -> Self {
            Self::create_initialized(url).await
        }

        fn build_urls(url: &str, schema_or_db: &str) -> (String, String, String) {
            let active_schema = neha_sql::postgres::test_schema_name(schema_or_db);
            let mut admin_url = reqwest::Url::parse(url).unwrap();
            if schema_or_db.starts_with(neha_sql::postgres::TEST_TEMPLATE_DB_PREFIX) {
                admin_url.set_path(&format!("/{schema_or_db}"));
            }
            admin_url
                .query_pairs_mut()
                .append_pair("options", &format!("-c search_path={active_schema},public"));
            let owner_url = admin_url.to_string();
            let mut runtime_url = admin_url.clone();
            runtime_url.set_username("neha_runtime").unwrap();
            runtime_url.set_password(Some("neha_runtime")).unwrap();
            let mut catalog_url = admin_url.clone();
            catalog_url.set_username("neha_migrate_reader").unwrap();
            catalog_url.set_password(Some("neha_migrate")).unwrap();
            (owner_url, runtime_url.to_string(), catalog_url.to_string())
        }

        async fn create_fresh(url: &str) -> Self {
            ensure_pg_fixtures(url).await;
            let schema = format!("neha_test_migrate_{}", Uuid::new_v4().simple());
            let mut connection = PgConnection::connect(url).await.unwrap();
            let owner_role: String = sqlx::query_scalar("SELECT current_user")
                .fetch_one(&mut connection)
                .await
                .unwrap();
            let owner = quote_ident(&owner_role);
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "CREATE SCHEMA {schema};\n\
                 GRANT USAGE ON SCHEMA {schema} TO neha_runtime;\n\
                 ALTER DEFAULT PRIVILEGES FOR ROLE {owner} IN SCHEMA {schema} \
                   GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO neha_runtime;\n\
                 ALTER DEFAULT PRIVILEGES FOR ROLE {owner} IN SCHEMA {schema} \
                   GRANT USAGE, SELECT ON SEQUENCES TO neha_runtime;\n\
                 ALTER DEFAULT PRIVILEGES FOR ROLE {owner} IN SCHEMA {schema} \
                   GRANT EXECUTE ON FUNCTIONS TO neha_runtime;\n"
            )))
            .execute(&mut connection)
            .await
            .unwrap();
            connection.close().await.unwrap();
            let (owner_url, runtime_url, catalog_url) = Self::build_urls(url, &schema);
            let admin = crate::postgres::test_admin_pool(url, &schema)
                .await
                .unwrap();
            let runtime = postgres::build_pool(runtime_url.as_str(), None)
                .await
                .unwrap();
            let catalog = postgres::build_pool(catalog_url.as_str(), None)
                .await
                .unwrap();
            Self {
                base: url.to_owned(),
                schema,
                owner_url,
                runtime_url,
                catalog_url,
                admin,
                runtime,
                catalog,
            }
        }

        async fn create_initialized(url: &str) -> Self {
            ensure_pg_fixtures(url).await;
            let (runtime_pool, schema) = crate::postgres::test_pool(url).await.unwrap();
            let (owner_url, runtime_url, catalog_url) = Self::build_urls(url, &schema);
            let admin = crate::postgres::test_admin_pool(url, &schema)
                .await
                .unwrap();
            // If an earlier non-migration test populated the template database
            // before `neha_migrate_reader` existed, install the catalog role's
            // schema/table grants and RLS policies on this clone.
            let reader_ready: bool = sqlx::query_scalar(
                "SELECT pg_catalog.has_schema_privilege('neha_migrate_reader', current_schema(), 'USAGE')",
            )
            .fetch_one(&admin)
            .await
            .unwrap();
            if !reader_ready {
                let mut connection = admin.acquire().await.unwrap();
                neha_record_sql::postgres::schema::ensure_migrate_reader(&mut connection)
                    .await
                    .unwrap();
            }
            let runtime = Arc::try_unwrap(runtime_pool).unwrap_or_else(|arc| (*arc).clone());
            let catalog = postgres::build_pool(catalog_url.as_str(), None)
                .await
                .unwrap();
            Self {
                base: url.to_owned(),
                schema,
                owner_url,
                runtime_url,
                catalog_url,
                admin,
                runtime,
                catalog,
            }
        }

        async fn is_initialized(&self) -> bool {
            sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 \
                 FROM pg_catalog.pg_class c \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = current_schema() \
                   AND c.relname = 'neha_schema' \
                   AND c.relkind IN ('r', 'p', 'v', 'f'))",
            )
            .fetch_one(&self.admin)
            .await
            .unwrap()
        }

        async fn reset(&self) {
            let mut tx = self.admin.begin().await.unwrap();
            // Truncate only tables that allocated storage (or partitioned
            // tables), skipping untouched empty tables while remaining
            // RLS-independent, FK-safe (`CASCADE`), and sequence-safe
            // (`RESTART IDENTITY`).
            sqlx::raw_sql(
                "DO $$ \
                 DECLARE \
                     list TEXT; \
                 BEGIN \
                     SELECT string_agg( \
                         format('%I.%I', current_schema(), c.relname), \
                         ', ' ORDER BY c.relname \
                     ) INTO list \
                     FROM pg_catalog.pg_class c \
                     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname = current_schema() \
                       AND c.relkind IN ('r', 'p') \
                       AND c.relname NOT IN ('neha_schema', 'host_schema') \
                       AND (c.relkind = 'p' OR pg_catalog.pg_relation_size(c.oid) > 0); \
                     IF list IS NOT NULL THEN \
                         EXECUTE 'TRUNCATE TABLE ' || list || ' RESTART IDENTITY CASCADE'; \
                     END IF; \
                 END $$;",
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query("DELETE FROM neha_schema")
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO neha_schema (version, min_reader_version, event_guard_finalized) \
                 VALUES ($1, $1, true)",
            )
            .bind(SCHEMA_VERSION)
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query("DELETE FROM host_schema")
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query("INSERT INTO host_schema (version, min_reader_version) VALUES ($1, $1)")
                .bind(HOST_SCHEMA_VERSION)
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }

        async fn cleanup(self) {
            self.admin.close().await;
            self.runtime.close().await;
            self.catalog.close().await;
            neha_record_sql::postgres::drop_test_schema(&self.base, &self.schema)
                .await
                .unwrap();
        }
    }

    async fn run_migration(
        root: &Path,
        target: &TestTarget,
        dry_run: bool,
        resume: bool,
    ) -> Result<MigrationReport, MigrationError> {
        run_migration_with_keys(root, target, dry_run, resume, None, None).await
    }

    async fn run_migration_with_keys(
        root: &Path,
        target: &TestTarget,
        dry_run: bool,
        resume: bool,
        source_kek_bytes: Option<[u8; 32]>,
        target_kek_bytes: Option<[u8; 32]>,
    ) -> Result<MigrationReport, MigrationError> {
        run_migration_with_options(
            root,
            target,
            dry_run,
            resume,
            source_kek_bytes,
            target_kek_bytes,
            WorkspaceArchivePolicy::default(),
        )
        .await
    }

    async fn run_migration_with_archive_policy(
        root: &Path,
        target: &TestTarget,
        dry_run: bool,
        resume: bool,
        archive_policy: WorkspaceArchivePolicy,
    ) -> Result<MigrationReport, MigrationError> {
        run_migration_with_options(root, target, dry_run, resume, None, None, archive_policy).await
    }

    async fn run_migration_with_options(
        root: &Path,
        target: &TestTarget,
        dry_run: bool,
        resume: bool,
        source_kek_bytes: Option<[u8; 32]>,
        target_kek_bytes: Option<[u8; 32]>,
        archive_policy: WorkspaceArchivePolicy,
    ) -> Result<MigrationReport, MigrationError> {
        let roots = source_roots(root)?;
        let _locks = lock_space_roots(&roots)?;
        let source = SourceLayout::load(root).await?;
        let config = MigrationConfig {
            owner_url: target.owner_url.clone(),
            runtime_url: target.runtime_url.clone(),
            catalog_url: target.catalog_url.clone(),
            runtime_role: "neha_runtime".to_owned(),
            source_kek_bytes,
            target_kek_bytes,
            archive_policy,
        };
        migrate_locked_with_pools(
            &source,
            &config,
            &target.admin,
            &target.runtime,
            &target.catalog,
            dry_run,
            resume,
            Instant::now(),
        )
        .await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn migration_keeps_legacy_markers_retired_on_the_expanded_target() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL marker migration test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        {
            let mut source =
                open_sqlite_rw(&seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE)).await;
            let marker_count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM meta WHERE key IN \
                 ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version')",
            )
            .fetch_one(&mut source)
            .await
            .unwrap();
            assert_eq!(marker_count, 0, "the current source has no legacy markers");
            source.close().await.unwrap();
        }

        let target = TestTarget::initialized(&url).await;
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(SCHEMA_VERSION - 1)
            .execute(&target.admin)
            .await
            .unwrap();
        run_migration(&seed.root, &target, false, false)
            .await
            .unwrap();
        run_migration(&seed.root, &target, true, false)
            .await
            .expect("dry-run verification accepts the marker-free N-1 target");
        let minimum: String = sqlx::query_scalar(
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(*seed.space.as_uuid())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(minimum, (SCHEMA_VERSION - 1).to_string());
        let marker_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM meta WHERE space_id = $1 AND key IN \
             ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version')",
        )
        .bind(*seed.space.as_uuid())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(marker_count, 0, "schema 78 already retired these markers");

        // The expanded target must still hydrate at the exact copied sequence.
        let record = Arc::new(
            Store::open_postgres(target.runtime.clone(), seed.space)
                .await
                .unwrap(),
        );
        let projected = record.open_projected().await.unwrap();
        assert_eq!(projected.seq(), Seq::from_i64(1).unwrap());
        assert_eq!(projected.shared_state().read().unwrap().users.len(), 1);
        drop(projected);
        Arc::try_unwrap(record)
            .ok()
            .expect("the projection released its migrated record")
            .close()
            .await
            .unwrap();
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn invalid_targets_are_refused_before_any_target_write() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL migration refusal test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let target = TestTarget::initialized(&url).await;
        for case in [
            "host9",
            "v37-target",
            "minimum-null",
            "missing-v37",
            "missing-v38",
            "missing-v40",
            "missing-v44",
            "missing-v45",
            "missing-v50",
            "missing-v51",
            "missing-v52",
            "missing-v56",
            "missing-v58",
            "missing-v59",
            "missing-v60",
            "missing-v61",
            "missing-v63",
            "missing-v64",
            "missing-v65",
            "missing-v66",
            "missing-v68",
            "missing-v79",
            "missing-v80",
            "missing-v81",
            "missing-v82",
            "missing-v83",
            "missing-v84",
            "missing-starter-prompts-column",
            "missing-finished-at",
            "token-nonunique",
            "missing-library-pin-column",
            "missing-approval-exception-column",
            "missing-labs-override-column",
            "missing-v15",
            "missing-v16",
            "missing-v17",
            "missing-v18",
            "stale-minimum",
        ] {
            let mut connection = target.admin.acquire().await.unwrap();
            let mut transaction = connection.begin().await.unwrap();
            match case {
                "host9" => {
                    sqlx::query("UPDATE host_schema SET version = 9, min_reader_version = 9")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "v37-target" => {
                    sqlx::query("UPDATE neha_schema SET version = 37, min_reader_version = 37")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "minimum-null" => {
                    sqlx::query("UPDATE neha_schema SET min_reader_version = NULL")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v37" | "missing-v38" | "missing-v40" | "missing-v44" | "missing-v45"
                | "missing-v50" | "missing-v51" | "missing-v52" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    let tables: &[&str] = match case {
                        "missing-v37" => &V37_TABLES,
                        "missing-v38" => &V38_TABLES,
                        "missing-v40" => &V40_TABLES,
                        "missing-v44" => &V44_TABLES,
                        "missing-v45" => &V45_TABLES,
                        "missing-v50" => &neha_record_sql::schema::V50_TABLES,
                        "missing-v51" => &neha_record_sql::schema::V51_TABLES,
                        "missing-v52" => &neha_record_sql::schema::V52_TABLES,
                        _ => unreachable!(),
                    };
                    for table in tables {
                        sqlx::query(sqlx::AssertSqlSafe(format!(
                            "DROP TABLE IF EXISTS {table} CASCADE"
                        )))
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    }
                }
                "missing-v56" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("DROP TABLE IF EXISTS page_public_links CASCADE")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v58" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("DROP TABLE IF EXISTS library_pins CASCADE")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v59" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("DROP TABLE IF EXISTS approval_exceptions CASCADE")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v60" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("DROP TABLE IF EXISTS labs_overrides CASCADE")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v61" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    for table in neha_record_sql::schema::V61_TABLES {
                        sqlx::query(sqlx::AssertSqlSafe(format!(
                            "DROP TABLE IF EXISTS {table} CASCADE"
                        )))
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    }
                }
                "missing-finished-at" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("ALTER TABLE runs DROP COLUMN finished_at")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "token-nonunique" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("DROP INDEX page_public_links_token")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query(
                        "CREATE INDEX page_public_links_token \
                         ON page_public_links(space_id, token_hash)",
                    )
                    .execute(&mut *transaction)
                    .await
                    .unwrap();
                }
                "missing-library-pin-column" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("ALTER TABLE library_pins DROP COLUMN pinned_at")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-approval-exception-column" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("ALTER TABLE approval_exceptions DROP COLUMN effect")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-labs-override-column" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("ALTER TABLE labs_overrides DROP COLUMN updated_seq")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v63" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("DROP TABLE IF EXISTS digest_watermarks CASCADE")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v64" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("DROP TABLE IF EXISTS p2p_peers CASCADE")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v65" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("DROP TABLE IF EXISTS bot_template_links CASCADE")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v66" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    for statement in [
                        "ALTER TABLE space_settings DROP COLUMN web_search_json",
                        "ALTER TABLE user_preferences DROP COLUMN web_search_json",
                        "ALTER TABLE runs DROP COLUMN usage_web_search_requests",
                        "ALTER TABLE usage_records DROP COLUMN web_search_requests",
                    ] {
                        sqlx::query(statement)
                            .execute(&mut *transaction)
                            .await
                            .unwrap();
                    }
                }
                "missing-v68" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("ALTER TABLE computers DROP COLUMN update_policy")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v79" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query(
                        "ALTER TABLE computer_workspace_archives DROP COLUMN multipart_upload_id",
                    )
                    .execute(&mut *transaction)
                    .await
                    .unwrap();
                }
                "missing-v80" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("ALTER TABLE space_settings DROP COLUMN limits_json")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v81" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("ALTER TABLE tasks DROP COLUMN state_reason")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("ALTER TABLE tasks DROP COLUMN state_history_json")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v82" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    for column in ["app_grants_json", "require_foreground_consent"] {
                        sqlx::query(sqlx::AssertSqlSafe(format!(
                            "ALTER TABLE computers DROP COLUMN {column}"
                        )))
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    }
                }
                "missing-v83" => {
                    sqlx::query("DROP TABLE IF EXISTS deferred_wakes")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v84" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    for (table, column) in [
                        ("threads", "archived_at"),
                        ("tasks", "archived_at"),
                        ("tasks", "state_changed_at"),
                    ] {
                        sqlx::query(sqlx::AssertSqlSafe(format!(
                            "ALTER TABLE {table} DROP COLUMN {column}"
                        )))
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    }
                }
                "missing-starter-prompts-column" => {
                    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                        .bind(SCHEMA_VERSION - 1)
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("ALTER TABLE bots DROP COLUMN starter_prompts_json")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v15" => {
                    sqlx::query("ALTER TABLE host_spaces DROP COLUMN compute_pool")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v16" => {
                    sqlx::query("DROP TABLE host_plugin_settings CASCADE")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("DROP TABLE host_mcp_oauth_clients CASCADE")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v17" => {
                    sqlx::query("ALTER TABLE space_invitations DROP COLUMN landing_kind")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                    sqlx::query("ALTER TABLE space_invitations DROP COLUMN landing_id")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                "missing-v18" => {
                    for statement in [
                        "ALTER TABLE host_deployment_config DROP COLUMN web_search_json",
                        "ALTER TABLE host_deployment_config DROP COLUMN sealed_web_search_api_key",
                        "ALTER TABLE host_deployment_usage DROP COLUMN web_search_requests",
                    ] {
                        sqlx::query(statement)
                            .execute(&mut *transaction)
                            .await
                            .unwrap();
                    }
                }
                "stale-minimum" => {
                    sqlx::query("UPDATE neha_schema SET min_reader_version = 39")
                        .execute(&mut *transaction)
                        .await
                        .unwrap();
                }
                other => panic!("unknown target matrix case {other}"),
            }
            let error = verify_target_versions(&mut transaction)
                .await
                .expect_err("an invalid target matrix must be refused");
            let message = error.to_string();
            assert!(
                message.contains("unsupported PostgreSQL target schema"),
                "{case}: {error}"
            );
            let baseline_gap = matches!(
                case,
                "missing-v37"
                    | "missing-v38"
                    | "missing-v40"
                    | "missing-v44"
                    | "missing-v45"
                    | "missing-v50"
                    | "missing-v51"
                    | "missing-v52"
                    | "missing-v56"
                    | "missing-v58"
                    | "missing-v59"
                    | "missing-v60"
                    | "missing-v61"
                    | "missing-finished-at"
                    | "token-nonunique"
                    | "missing-library-pin-column"
                    | "missing-approval-exception-column"
                    | "missing-labs-override-column"
            );
            if baseline_gap {
                assert!(
                    message.contains("missing required Space baseline objects")
                        && !message.contains("--expand"),
                    "{case}: {error}"
                );
            }
            if matches!(
                case,
                "missing-v63"
                    | "missing-v64"
                    | "missing-v65"
                    | "missing-v66"
                    | "missing-v68"
                    | "missing-v79"
                    | "missing-v80"
                    | "missing-v81"
                    | "missing-v82"
                    | "missing-v83"
                    | "missing-v84"
                    | "missing-starter-prompts-column"
            ) {
                assert!(
                    message.contains("migrate-schema --expand")
                        && message.contains(
                            "schema 63/64/65/66/67/68/69/70/71/72/73/74/75/76/77/78/79/80/81/82/83/84 objects"
                        ),
                    "{case}: {error}"
                );
            }
            transaction.rollback().await.unwrap();
        }

        sqlx::query("UPDATE neha_schema SET min_reader_version = 39")
            .execute(&target.admin)
            .await
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        for dry_run in [true, false] {
            let error = run_migration(&seed.root, &target, dry_run, false)
                .await
                .err()
                .unwrap_or_else(|| panic!("stale minimum accepted dry_run={dry_run}"));
            assert!(
                error
                    .to_string()
                    .contains("unsupported PostgreSQL target schema"),
                "dry_run={dry_run}: {error}"
            );
        }
        for table in ["events", "accounts", "host_accounts"] {
            let count: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(&target.admin)
                    .await
                    .unwrap();
            assert_eq!(count, 0, "stale minimum migrated rows into {table}");
        }

        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(SCHEMA_VERSION - 1)
            .execute(&target.admin)
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE sessions \
             (space_id UUID NOT NULL, id TEXT NOT NULL, PRIMARY KEY (space_id, id))",
        )
        .execute(&target.admin)
        .await
        .unwrap();
        sqlx::query("INSERT INTO sessions (space_id, id) VALUES ($1, 'stale')")
            .bind(*seed.space.as_uuid())
            .execute(&target.admin)
            .await
            .unwrap();
        let refused = run_migration(&seed.root, &target, false, false)
            .await
            .err()
            .expect("a retired identity row must refuse a full migration");
        assert!(
            refused.to_string().contains("already contains Neha data"),
            "{refused}"
        );
        let refused_resume = run_migration(&seed.root, &target, false, true)
            .await
            .err()
            .expect("a retired identity row must refuse --resume");
        assert!(
            refused_resume.to_string().contains("sessions is not empty"),
            "{refused_resume}"
        );
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn host_sources_migrate_added_columns_and_compute_pools() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL host migration test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("deployment");
        let seed =
            seed_host_deployment(&root, "previous@example.com", "previous", None, None).await;
        {
            let mut source = open_sqlite_rw(&root.join("host").join(HOST_DATABASE_FILE)).await;
            sqlx::query(
                "INSERT INTO space_invitations \
                 (id, token_hash, space_id, created_by, created_at, expires_at) \
                 VALUES ('previous-invitation', ?, ?, ?, 1, 2)",
            )
            .bind([10_u8; 32].as_slice())
            .bind(seed.space.to_string())
            .bind(seed.owner.to_string())
            .execute(&mut source)
            .await
            .unwrap();
            for statement in [
                "DROP INDEX IF EXISTS space_invitations_recipient",
                "ALTER TABLE space_invitations DROP COLUMN recipient_identifier",
                "ALTER TABLE space_invitations DROP COLUMN declined_at",
                "ALTER TABLE space_invitations DROP COLUMN landing_kind",
                "ALTER TABLE space_invitations DROP COLUMN landing_id",
                "ALTER TABLE host_spaces DROP COLUMN compute_pool",
            ] {
                sqlx::query(statement).execute(&mut source).await.unwrap();
            }
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "PRAGMA user_version = {}",
                HOST_SCHEMA_VERSION - 2
            )))
            .execute(&mut source)
            .await
            .unwrap();
            source.close().await.unwrap();
        }
        let target = TestTarget::fresh(&url).await;
        run_migration(&root, &target, false, false).await.unwrap();
        let host_version: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(host_version, (HOST_SCHEMA_VERSION, HOST_SCHEMA_VERSION));
        let invitation: (Option<String>, Option<i64>, Option<String>, Option<String>) =
            sqlx::query_as(
                "SELECT recipient_identifier, declined_at, landing_kind, landing_id \
                 FROM space_invitations WHERE id = 'previous-invitation'",
            )
            .fetch_one(&target.admin)
            .await
            .unwrap();
        assert_eq!(
            invitation,
            (None, None, None, None),
            "the target supplies the added invitation columns as NULL"
        );
        let compute_pool: String =
            sqlx::query_scalar("SELECT compute_pool FROM host_spaces WHERE id = $1")
                .bind(seed.space.to_string())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(
            compute_pool, "default",
            "the target supplies the added compute pool column as its default"
        );
        target.cleanup().await;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("deployment");
        let seed = seed_host_deployment(
            &root,
            "pool-copy@example.com",
            "pool-copy",
            Some("pool-a"),
            None,
        )
        .await;
        let target = TestTarget::fresh(&url).await;
        run_migration(&root, &target, false, false).await.unwrap();
        let compute_pool: String =
            sqlx::query_scalar("SELECT compute_pool FROM host_spaces WHERE id = $1")
                .bind(seed.space.to_string())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(compute_pool, "pool-a");
        target.cleanup().await;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("deployment");
        seed_host_deployment(&root, "bad-pool@example.com", "bad-pool", None, None).await;
        {
            let mut source = open_sqlite_rw(&root.join("host").join(HOST_DATABASE_FILE)).await;
            sqlx::query("UPDATE host_spaces SET compute_pool = 'Bad Pool'")
                .execute(&mut source)
                .await
                .unwrap();
            source.close().await.unwrap();
        }
        let target = TestTarget::fresh(&url).await;
        for dry_run in [true, false] {
            let refused = run_migration(&root, &target, dry_run, false)
                .await
                .err()
                .unwrap_or_else(|| panic!("invalid compute pool accepted dry_run={dry_run}"));
            assert!(
                refused.to_string().contains("invalid compute pool name"),
                "dry_run={dry_run}: {refused}"
            );
        }
        assert!(
            !target.is_initialized().await,
            "a refused compute pool source initialized the target"
        );
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_host_source_without_the_compute_ledger_migrates_with_billing_defaults() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL host billing test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("deployment");
        let seed = seed_host_deployment(
            &root,
            "pre-compute@example.com",
            "pre-compute",
            None,
            Some(5_000_000),
        )
        .await;
        {
            let mut source = open_sqlite_rw(&root.join("host").join(HOST_DATABASE_FILE)).await;
            sqlx::query("DROP TABLE IF EXISTS host_deployment_compute_usage")
                .execute(&mut source)
                .await
                .unwrap();
            let config_columns: Vec<String> =
                sqlx::query_scalar("SELECT name FROM pragma_table_info('host_deployment_config')")
                    .fetch_all(&mut source)
                    .await
                    .unwrap();
            for column in [
                "hosted_compute_rate_micro_usd_per_hour",
                "hosted_compute_paused",
                "hosted_compute_rate_configured",
                "web_search_json",
                "sealed_web_search_api_key",
                "catalog_credits_per_usd",
            ] {
                if config_columns.iter().any(|present| present == column) {
                    sqlx::query(sqlx::AssertSqlSafe(format!(
                        "ALTER TABLE host_deployment_config DROP COLUMN {column}"
                    )))
                    .execute(&mut source)
                    .await
                    .unwrap();
                }
            }
            sqlx::query("ALTER TABLE host_deployment_usage DROP COLUMN web_search_requests")
                .execute(&mut source)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO host_deployment_usage \
                 (id, idempotency_key, space_id, provider_id, model_name, uncached_input, \
                  cache_read, cache_write, output, reasoning, cost_micro_usd, \
                  cache_savings_micro_usd, created_at, month_key, day_key) \
                 VALUES ('old-usage', 'old-usage-key', 'space-1', 'provider-1', 'model-1', \
                         0, 0, 0, 0, 0, 0, 0, 1, '2026-12', '2026-12-23')",
            )
            .execute(&mut source)
            .await
            .unwrap();
            let credit_columns: Vec<String> =
                sqlx::query_scalar("SELECT name FROM pragma_table_info('host_space_credits')")
                    .fetch_all(&mut source)
                    .await
                    .unwrap();
            if credit_columns
                .iter()
                .any(|present| present == "compute_spent_micro_usd")
            {
                sqlx::query("ALTER TABLE host_space_credits DROP COLUMN compute_spent_micro_usd")
                    .execute(&mut source)
                    .await
                    .unwrap();
            }
            sqlx::query(
                "INSERT OR REPLACE INTO host_deployment_config \
                 (config_key, managed_models_paused, default_initial_credit_micro_usd, \
                  default_model_id, registration_mode, default_space_quota, updated_at) \
                 VALUES ('default', 1, 2000000, NULL, 'invite_only', 2, 1)",
            )
            .execute(&mut source)
            .await
            .unwrap();
            source.close().await.unwrap();
        }

        let target = TestTarget::fresh(&url).await;
        let migrated = run_migration(&root, &target, false, false)
            .await
            .unwrap()
            .to_string();
        assert!(migrated.contains("Host tables:"), "{migrated}");

        let (paused, initial_credit, registration_mode, rate, compute_paused, configured): (
            i64,
            i64,
            Option<String>,
            i64,
            i64,
            i64,
        ) = sqlx::query_as(
            "SELECT managed_models_paused, default_initial_credit_micro_usd, registration_mode, \
                    hosted_compute_rate_micro_usd_per_hour, hosted_compute_paused, \
                    hosted_compute_rate_configured \
             FROM host_deployment_config WHERE config_key = 'default'",
        )
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(paused, 1, "the pre-compute configuration row is copied");
        let (web_search_json, sealed_key): (Option<String>, Option<Vec<u8>>) = sqlx::query_as(
            "SELECT web_search_json, sealed_web_search_api_key \
             FROM host_deployment_config WHERE config_key = 'default'",
        )
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(
            web_search_json, None,
            "an older source starts without web search"
        );
        assert_eq!(
            sealed_key, None,
            "an older source has no sealed web-search key"
        );
        let web_search_requests: i64 = sqlx::query_scalar(
            "SELECT CAST(COALESCE(SUM(web_search_requests), 0) AS BIGINT) \
             FROM host_deployment_usage",
        )
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(
            web_search_requests, 0,
            "an older usage row receives the additive zero default"
        );
        assert_eq!(initial_credit, 2_000_000);
        assert_eq!(registration_mode.as_deref(), Some("invite_only"));
        assert_eq!(rate, 0, "the added rate defaults to Free");
        assert_eq!(compute_paused, 0);
        assert_eq!(configured, 0, "an absent rate is not an explicit choice");

        let (granted, spent, compute_spent): (i64, i64, i64) = sqlx::query_as(
            "SELECT granted_micro_usd, spent_micro_usd, compute_spent_micro_usd \
             FROM host_account_credits WHERE account_id = $1",
        )
        .bind(seed.owner.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!((granted, spent, compute_spent), (5_000_000, 0, 0));

        let compute_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM host_deployment_compute_usage")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(compute_rows, 0, "the target starts an empty compute ledger");
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_host_deployment_with_two_spaces_migrates_authenticators() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL multi-space migration test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("deployment");
        let host = HostStore::open_fast_for_test(&root).await.unwrap();
        let owner = host
            .create_account(
                "owner@example.com",
                "Owner",
                &neha_host::test_support::password_hash(PASSWORD),
                true,
                3,
            )
            .await
            .unwrap();
        let local = host
            .create_local_account(
                "migrated-user",
                "Migrated User",
                &neha_host::test_support::password_hash(PASSWORD),
                false,
                1,
            )
            .await
            .unwrap();
        let first_id = Id::new();
        let second_id = Id::new();
        host.insert_space(first_id, "first", "First", owner.id)
            .await
            .unwrap();
        host.insert_space(second_id, "second", "Second", owner.id)
            .await
            .unwrap();
        host.ensure_space_member(first_id, owner.id, "owner")
            .await
            .unwrap();
        host.ensure_space_member(second_id, owner.id, "owner")
            .await
            .unwrap();
        seed_space(&root.join("spaces").join(first_id.to_string()), first_id).await;
        seed_space(&root.join("spaces").join(second_id.to_string()), second_id).await;
        drop(host);
        let host_key = [0x42_u8; 32];
        let host_key_path = root.join("host").join("host.key");
        fs::write(&host_key_path, host_key).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&host_key_path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let totp_seed = [0x11_u8; 20];
        let sealed_seed =
            crate::runtime::test_support::seal_authenticator_seed(&host_key, owner.id, &totp_seed);
        let last_step =
            neha_host::authenticator::unix_now() / neha_host::authenticator::PERIOD_SECS - 1;
        let now = Timestamp::now().as_microseconds();
        {
            let mut host_db = open_sqlite_rw(&root.join("host").join(HOST_DATABASE_FILE)).await;
            sqlx::query(
                "INSERT INTO host_passkeys \
                 (credential_id, account_id, passkey_json, name, created_at) \
                 VALUES (?, ?, '{}', 'migrated key', ?)",
            )
            .bind([21_u8; 32].as_slice())
            .bind(owner.id.to_string())
            .bind(now)
            .execute(&mut host_db)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO host_authenticators \
                 (account_id, sealed_seed, confirmed, last_step, updated_at) \
                 VALUES (?, ?, 1, ?, ?)",
            )
            .bind(owner.id.to_string())
            .bind(sealed_seed.clone())
            .bind(i64::try_from(last_step).unwrap())
            .bind(now)
            .execute(&mut host_db)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO host_device_logins \
                 (device_id, code_hash, poll_hash, token_hash, client_name, status, account_id, \
                  expires_at, created_at) \
                 VALUES ('migrated-device', ?, ?, ?, 'migrated cli', 'pending', NULL, ?, ?)",
            )
            .bind([22_u8; 32].as_slice())
            .bind([23_u8; 32].as_slice())
            .bind([24_u8; 32].as_slice())
            .bind(now + 15 * 60 * 1_000_000)
            .bind(now)
            .execute(&mut host_db)
            .await
            .unwrap();
            host_db.close().await.unwrap();
        }
        let target = TestTarget::fresh(&url).await;
        let migrated = run_migration(&root, &target, false, false)
            .await
            .unwrap()
            .to_string();
        assert!(
            migrated.contains("Mode: multi-Space deployment"),
            "{migrated}"
        );
        assert!(migrated.contains("Host tables:"), "{migrated}");
        assert!(
            migrated.contains(&format!("Space {first_id}:")),
            "{migrated}"
        );
        assert!(
            migrated.contains(&format!("Space {second_id}:")),
            "{migrated}"
        );
        let host_version: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(host_version, (HOST_SCHEMA_VERSION, HOST_SCHEMA_VERSION));
        let (local_email, local_username): (Option<String>, Option<String>) =
            sqlx::query_as("SELECT email, username FROM host_accounts WHERE id = $1")
                .bind(local.id.to_string())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(local_email, None);
        assert_eq!(local_username.as_deref(), Some("migrated-user"));
        let migrated_seed: Vec<u8> =
            sqlx::query_scalar("SELECT sealed_seed FROM host_authenticators WHERE account_id = $1")
                .bind(owner.id.to_string())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(migrated_seed, sealed_seed);
        let passkeys: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM host_passkeys WHERE account_id = $1")
                .bind(owner.id.to_string())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(passkeys, 1);
        let devices: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM host_device_logins WHERE device_id = 'migrated-device'",
        )
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(devices, 1);
        let verified = run_migration(&root, &target, true, false)
            .await
            .unwrap()
            .to_string();
        assert!(verified.contains("Existing target verified"), "{verified}");

        let unknown = Id::new();
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at, deleted_at) \
             VALUES ($1, 'unknown', 'Unknown', $2, 'active', 1, NULL)",
        )
        .bind(unknown.to_string())
        .bind(owner.id.to_string())
        .execute(&target.admin)
        .await
        .unwrap();
        let refused = run_migration(&root, &target, true, false)
            .await
            .err()
            .expect("an unknown target Space id must refuse a dry run");
        assert!(
            refused
                .to_string()
                .contains("Space ids absent from the source"),
            "{refused}"
        );
        let refused = run_migration(&root, &target, false, true)
            .await
            .err()
            .expect("an unknown target Space id must refuse --resume");
        assert!(
            refused
                .to_string()
                .contains("Space ids absent from the source"),
            "{refused}"
        );
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn expanded_host_targets_keep_baselines() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL expanded target test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };

        let target = TestTarget::initialized(&url).await;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("deployment");
        let seed = seed_host_deployment(&root, "h15@example.com", "h15", None, None).await;
        {
            let mut source = open_sqlite_rw(&root.join("host").join(HOST_DATABASE_FILE)).await;
            for statement in [
                "DROP TABLE host_plugin_settings",
                "DROP TABLE host_mcp_oauth_clients",
            ] {
                sqlx::query(statement).execute(&mut source).await.unwrap();
            }
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "PRAGMA user_version = {}",
                HOST_SCHEMA_VERSION - 1
            )))
            .execute(&mut source)
            .await
            .unwrap();
            source.close().await.unwrap();
        }
        set_source_space_version(&root, seed.space, SCHEMA_VERSION - 1).await;
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
            .bind(HOST_SCHEMA_VERSION - 1)
            .execute(&target.admin)
            .await
            .unwrap();
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(SCHEMA_VERSION - 1)
            .execute(&target.admin)
            .await
            .unwrap();
        run_migration(&root, &target, true, false).await.unwrap();
        run_migration(&root, &target, false, false).await.unwrap();
        let host: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(host, (HOST_SCHEMA_VERSION - 1, HOST_SCHEMA_VERSION - 1));
        let space: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(space, (SCHEMA_VERSION - 1, SCHEMA_VERSION - 1));
        let compute_pool: String =
            sqlx::query_scalar("SELECT compute_pool FROM host_spaces WHERE id = $1")
                .bind(seed.space.to_string())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(compute_pool, "default");
        let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE space_id = $1")
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
        assert!(events > 0, "the expanded target received the Space record");

        target.reset().await;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("deployment");
        let seed = seed_host_deployment(&root, "h14@example.com", "h14", None, None).await;
        {
            let mut source = open_sqlite_rw(&root.join("host").join(HOST_DATABASE_FILE)).await;
            for statement in [
                "DROP INDEX IF EXISTS space_invitations_recipient",
                "ALTER TABLE space_invitations DROP COLUMN recipient_identifier",
                "ALTER TABLE space_invitations DROP COLUMN declined_at",
                "ALTER TABLE host_spaces DROP COLUMN compute_pool",
                "DROP TABLE host_plugin_settings",
                "DROP TABLE host_mcp_oauth_clients",
            ] {
                sqlx::query(statement).execute(&mut source).await.unwrap();
            }
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "PRAGMA user_version = {}",
                HOST_SCHEMA_VERSION - 2
            )))
            .execute(&mut source)
            .await
            .unwrap();
            source.close().await.unwrap();
        }
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
            .bind(HOST_SCHEMA_VERSION - 2)
            .execute(&target.admin)
            .await
            .unwrap();
        run_migration(&root, &target, true, false).await.unwrap();
        run_migration(&root, &target, false, false).await.unwrap();
        let host: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(host, (HOST_SCHEMA_VERSION - 2, HOST_SCHEMA_VERSION - 2));
        let space: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(space, (SCHEMA_VERSION, SCHEMA_VERSION));
        let compute_pool: String =
            sqlx::query_scalar("SELECT compute_pool FROM host_spaces WHERE id = $1")
                .bind(seed.space.to_string())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(compute_pool, "default");
        let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE space_id = $1")
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
        assert!(
            events > 0,
            "the expanded Host target received the Space record"
        );
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn expanded_space_target_and_confirmed_authenticator_gate() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL expanded target test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };

        let target = TestTarget::initialized(&url).await;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("home");
        let seed = seed_space(&root, Id::new()).await;
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(SCHEMA_VERSION - 1)
            .execute(&target.admin)
            .await
            .unwrap();
        run_migration(&seed.root, &target, false, false)
            .await
            .unwrap();
        let host: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(host, (HOST_SCHEMA_VERSION, HOST_SCHEMA_VERSION));
        let space: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(space, (SCHEMA_VERSION - 1, SCHEMA_VERSION - 1));
        let minimum: String = sqlx::query_scalar(
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(*seed.space.as_uuid())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(minimum, (SCHEMA_VERSION - 1).to_string());
        run_migration(&seed.root, &target, true, false)
            .await
            .unwrap();

        target.reset().await;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("deployment");
        let host = HostStore::open_fast_for_test(&root).await.unwrap();
        let account = host
            .create_account("totp@example.com", "TOTP", "hash", false, 1)
            .await
            .unwrap();
        drop(host);
        let host_key = [0x43_u8; 32];
        fs::write(root.join("host").join("host.key"), host_key).unwrap();
        let sealed = crate::runtime::test_support::seal_authenticator_seed(
            &host_key,
            account.id,
            &[0x12_u8; 20],
        );
        let mut source = open_sqlite_rw(&root.join("host").join(HOST_DATABASE_FILE)).await;
        sqlx::query(
            "INSERT INTO host_authenticators \
             (account_id, sealed_seed, confirmed, last_step, updated_at) \
             VALUES (?, ?, 1, 0, 1)",
        )
        .bind(account.id.to_string())
        .bind(sealed)
        .execute(&mut source)
        .await
        .unwrap();
        source.close().await.unwrap();
        for version in [HOST_SCHEMA_VERSION - 1, HOST_SCHEMA_VERSION - 2] {
            sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
                .bind(version)
                .execute(&target.admin)
                .await
                .unwrap();
            for (dry_run, resume) in [(true, false), (false, false), (false, true)] {
                let refused = run_migration(&root, &target, dry_run, resume)
                    .await
                    .err()
                    .unwrap_or_else(|| {
                        panic!("confirmed authenticator accepted dry_run={dry_run} resume={resume}")
                    });
                let expected = format!(
                    "confirmed Host Authenticators require a fresh Host \
                     {HOST_SCHEMA_VERSION}/{HOST_SCHEMA_VERSION} target"
                );
                assert!(refused.to_string().contains(&expected), "{refused}");
                let accounts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM host_accounts")
                    .fetch_one(&target.admin)
                    .await
                    .unwrap();
                assert_eq!(accounts, 0, "the refusal must precede target writes");
            }
        }
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn space_source_versions_copy_v45_v38_data_and_refuse_v37() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL space source test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        let last = append_rich_migration_corpus(&seed).await;
        materialize_sqlite_projections(&seed.root, seed.space).await;
        let run = Id::new();
        let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
        let mut source = open_sqlite_rw(&database).await;
        sqlx::query(
            "INSERT INTO run_reasoning \
             (run, step, text, preview, text_bytes, omitted_bytes, redacted) \
             VALUES (?, 1, 'Consider the evidence.', 'Consider the evidence.', 21, 17, 0)",
        )
        .bind(run.to_string())
        .execute(&mut source)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO run_reasoning \
             (run, step, text, preview, text_bytes, omitted_bytes, redacted) \
             VALUES (?, 2, NULL, 'Hidden', 0, 0, 1)",
        )
        .bind(run.to_string())
        .execute(&mut source)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO run_metadata (run, model_name, thinking_level) VALUES (?, 'model', 'high')",
        )
        .bind(run.to_string())
        .execute(&mut source)
        .await
        .unwrap();
        let prev_version = SCHEMA_VERSION - 1;
        for statement in [
            "CREATE TABLE space_entities (kind TEXT NOT NULL, entity_id TEXT NOT NULL, dto_version INTEGER NOT NULL, data_json TEXT NOT NULL, updated_seq INTEGER NOT NULL, PRIMARY KEY(kind, entity_id))".to_owned(),
            "INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) VALUES ('user', 'legacy-1', 1, '{}', 1)".to_owned(),
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL, passkey_id BLOB)".to_owned(),
            "INSERT INTO sessions (id, token_hash, account_id, kind, name, created_at, last_seen, passkey_id) VALUES ('s-1', x'01', 'acc', 'browser', '', 1, 1, NULL)".to_owned(),
            "CREATE TABLE device_logins (device_id TEXT PRIMARY KEY, code_hash BLOB NOT NULL, poll_hash BLOB NOT NULL, token_hash BLOB NOT NULL, client TEXT NOT NULL, source TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, tries INTEGER NOT NULL, owner TEXT, command TEXT, denied_at INTEGER)".to_owned(),
            "INSERT INTO device_logins (device_id, code_hash, poll_hash, token_hash, client, source, created_at, expires_at, tries) VALUES ('d-1', x'02', x'03', x'04', 'cli', '', 1, 2, 0)".to_owned(),
            "CREATE TABLE invitations (id TEXT PRIMARY KEY, secret_hash BLOB NOT NULL UNIQUE, created_by TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, claimed_by TEXT, label TEXT NOT NULL DEFAULT '')".to_owned(),
            "INSERT INTO invitations (id, secret_hash, created_by, created_at, expires_at) VALUES ('inv-1', x'05', 'acc', 1, 2)".to_owned(),
            "CREATE TABLE invitation_notices (command_id TEXT PRIMARY KEY, event_command TEXT NOT NULL, author TEXT NOT NULL, created_at INTEGER NOT NULL)".to_owned(),
            "INSERT INTO invitation_notices (command_id, event_command, author, created_at) VALUES ('cmd-1', 'evt-1', 'acc', 1)".to_owned(),
            "CREATE TABLE authenticators (account_id TEXT PRIMARY KEY, sealed BLOB NOT NULL, confirmed INTEGER NOT NULL, last_step INTEGER NOT NULL DEFAULT -1, created_at INTEGER NOT NULL)".to_owned(),
            "INSERT INTO authenticators (account_id, sealed, confirmed, last_step, created_at) VALUES ('acc', x'06', 1, 0, 1)".to_owned(),
            "CREATE TABLE passkeys (credential_id BLOB PRIMARY KEY, account_id TEXT NOT NULL, passkey TEXT NOT NULL, created_at INTEGER NOT NULL, name TEXT)".to_owned(),
            "INSERT INTO passkeys (credential_id, account_id, passkey, created_at, name) VALUES (x'07', 'acc', '{}', 1, 'Key')".to_owned(),
            "DROP INDEX IF EXISTS standing_firings_admitted".to_owned(),
            "DROP INDEX IF EXISTS messages_bot_chat".to_owned(),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&mut source)
                .await
                .unwrap();
        }
        rewind_source(&mut source, prev_version).await;
        source.close().await.unwrap();

        let target = TestTarget::fresh(&url).await;
        let dry = run_migration(&seed.root, &target, true, false)
            .await
            .unwrap()
            .to_string();
        for retired in [
            "space_entities",
            "sessions",
            "device_logins",
            "invitations",
            "invitation_notices",
            "authenticators",
            "passkeys",
        ] {
            assert!(
                dry.contains(&format!("{retired}: skipped (1 source rows)")),
                "dry-run missing skipped count for {retired}: {dry}"
            );
        }
        let migrated = run_migration(&seed.root, &target, false, false)
            .await
            .unwrap()
            .to_string();
        assert!(migrated.contains("run_reasoning: 2 -> 2"), "{migrated}");
        assert!(migrated.contains("run_metadata: 1 -> 1"), "{migrated}");
        assert!(
            migrated.contains("compute_usage_records: 0 -> 0"),
            "a migrated source starts the compute ledger empty: {migrated}"
        );
        for retired in [
            "space_entities",
            "sessions",
            "device_logins",
            "invitations",
            "invitation_notices",
            "authenticators",
            "passkeys",
        ] {
            assert!(
                migrated.contains(&format!("{retired}: skipped (1 source rows")),
                "migration report missing skipped {retired}: {migrated}"
            );
        }
        for table in V37_TABLES.iter().copied().chain(V38_PROJECTION_TABLES) {
            let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {table} WHERE space_id = $1"
            )))
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
            assert!(
                count > 0,
                "trusted source copy left projection table {table} empty"
            );
            assert!(
                migrated.contains(&format!("{table}: {count} -> {count}")),
                "a trusted source copies {table} directly to the target: {migrated}"
            );
        }
        for canonical in ["space_users", "space_settings"] {
            let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {canonical} WHERE space_id = $1"
            )))
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
            assert!(
                count > 0,
                "migrated schema 51 source left canonical {canonical} empty"
            );
        }
        let mut tx = target.admin.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(seed.space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        let target_run_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE space_id = $1")
                .bind(*seed.space.as_uuid())
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        let has_actions_json =
            neha_record_sql::postgres::schema::column_exists(&mut tx, "runs", "actions_json")
                .await
                .unwrap();
        tx.rollback().await.unwrap();
        assert!(target_run_count > 0);
        assert!(
            !has_actions_json,
            "schema 54 PostgreSQL runs table must not carry retired actions_json"
        );
        assert!(
            migrated.contains("background_processes: 0 -> 0"),
            "a v45 source has no background process rows yet: {migrated}"
        );
        assert!(
            migrated.contains("computer_workspace_archives: 0 -> 0"),
            "a v45 source has no archive rows yet: {migrated}"
        );
        assert!(
            migrated.matches("checksum:").count()
                >= V37_TABLES.len()
                    + V38_TABLES.len()
                    + V38_PROJECTION_TABLES.len()
                    + V40_TABLES.len()
                    + V44_TABLES.len()
                    + V45_TABLES.len(),
            "{migrated}"
        );
        let compute_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM compute_usage_records WHERE space_id = $1")
                .bind(*seed.space.as_uuid())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(compute_rows, 0);
        for table in RETIRED_V39_TABLES {
            let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(&target.admin)
                .await
                .unwrap();
            assert!(
                !present,
                "a fresh PostgreSQL target must not create retired {table}"
            );
        }
        let last_seq: String =
            sqlx::query_scalar("SELECT value FROM meta WHERE space_id = $1 AND key = 'last_seq'")
                .bind(*seed.space.as_uuid())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(last_seq, last.to_string());

        let stored: (Option<String>, String, i32, i64, i32) = sqlx::query_as(
            "SELECT text, preview, text_bytes, omitted_bytes, redacted FROM run_reasoning \
             WHERE space_id = $1 AND run = $2 AND step = 1",
        )
        .bind(*seed.space.as_uuid())
        .bind(run.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(
            stored,
            (
                Some("Consider the evidence.".to_owned()),
                "Consider the evidence.".to_owned(),
                21,
                17,
                0
            )
        );
        let hidden: (Option<String>, i32) = sqlx::query_as(
            "SELECT text, redacted FROM run_reasoning \
             WHERE space_id = $1 AND run = $2 AND step = 2",
        )
        .bind(*seed.space.as_uuid())
        .bind(run.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(hidden, (None, 1));
        let metadata: (String, String) = sqlx::query_as(
            "SELECT model_name, thinking_level FROM run_metadata WHERE space_id = $1 AND run = $2",
        )
        .bind(*seed.space.as_uuid())
        .bind(run.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(metadata, ("model".to_owned(), "high".to_owned()));
        run_migration(&seed.root, &target, true, false)
            .await
            .unwrap();

        sqlx::query("UPDATE run_reasoning SET text = 'Tampered' WHERE space_id = $1 AND step = 1")
            .bind(*seed.space.as_uuid())
            .execute(&target.admin)
            .await
            .unwrap();
        let refused = run_migration(&seed.root, &target, true, false)
            .await
            .err()
            .expect("tampered reasoning must fail verification");
        assert!(
            refused
                .to_string()
                .contains("run_reasoning checksum differs"),
            "{refused}"
        );
        sqlx::query(
            "UPDATE run_reasoning SET text = 'Consider the evidence.' WHERE space_id = $1 AND step = 1",
        )
        .bind(*seed.space.as_uuid())
        .execute(&target.admin)
        .await
        .unwrap();
        sqlx::query("UPDATE run_metadata SET model_name = 'tampered' WHERE space_id = $1")
            .bind(*seed.space.as_uuid())
            .execute(&target.admin)
            .await
            .unwrap();
        let refused = run_migration(&seed.root, &target, true, false)
            .await
            .err()
            .expect("tampered metadata must fail verification");
        assert!(
            refused
                .to_string()
                .contains("run_metadata checksum differs"),
            "{refused}"
        );
        target.cleanup().await;

        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        let mut source =
            open_sqlite_rw(&seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE)).await;
        sqlx::query("PRAGMA user_version = 37")
            .execute(&mut source)
            .await
            .unwrap();
        sqlx::query("UPDATE meta SET value = '37' WHERE key = 'min_reader_version'")
            .execute(&mut source)
            .await
            .unwrap();
        source.close().await.unwrap();
        let fresh = TestTarget::fresh(&url).await;
        let refused = run_migration(&seed.root, &fresh, false, false)
            .await
            .err()
            .expect("a schema 37 source must be refused");
        assert!(
            refused.to_string().contains(&format!(
                "is not a supported baseline {} through {}",
                SCHEMA_VERSION - 2,
                SCHEMA_VERSION
            )),
            "{refused}"
        );
        assert!(!fresh.is_initialized().await);
        fresh.cleanup().await;
    }

    async fn assert_untrusted_source_refuses(case: &str, marker: Option<&str>) {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL untrusted source test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let target = TestTarget::fresh(&url).await;
        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
        {
            let mut source = open_sqlite_rw(&database).await;
            // Schema 78 retires projection_seq for current readers; keep the
            // rolling schema-77 gate active while tampering with its marker.
            sqlx::query("UPDATE meta SET value = '77' WHERE key = 'min_reader_version'")
                .execute(&mut source)
                .await
                .unwrap();
            restore_sqlite_legacy_markers(&mut source).await;
            if let Some(marker) = marker {
                sqlx::query(
                    "INSERT INTO meta (key, value) VALUES ('projection_seq', ?) \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                )
                .bind(marker)
                .execute(&mut source)
                .await
                .unwrap();
            } else {
                sqlx::query("DELETE FROM meta WHERE key = 'projection_seq'")
                    .execute(&mut source)
                    .await
                    .unwrap();
            }
            source.close().await.unwrap();
        }

        let error = run_migration(&seed.root, &target, false, false)
            .await
            .err()
            .expect("an untrusted source must be refused before copying");
        let message = error.to_string();
        assert!(
            message.contains("not trusted") && message.contains("previous release"),
            "{case}: unexpected refusal: {message}"
        );
        assert!(
            !target.is_initialized().await,
            "{case}: a refused source initialized the target"
        );
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn untrusted_source_with_missing_cursor_is_refused() {
        assert_untrusted_source_refuses("missing", None).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn untrusted_source_with_stale_cursor_is_refused() {
        assert_untrusted_source_refuses("stale", Some("0")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn untrusted_source_with_ahead_cursor_is_refused() {
        assert_untrusted_source_refuses("ahead", Some("99")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_checksum_mismatch_rolls_back_the_space_transaction() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL checksum rollback test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let target = TestTarget::initialized(&url).await;
        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
        let mut source = open_sqlite_rw(&database).await;
        sqlx::query(
            "INSERT INTO run_reasoning \
             (run, step, text, preview, text_bytes, omitted_bytes, redacted) \
             VALUES ('rollback-run', 1, 'reasoning', 'reasoning', 9, 0, 0)",
        )
        .execute(&mut source)
        .await
        .unwrap();
        source.close().await.unwrap();
        sqlx::query(
            "CREATE FUNCTION tamper_reasoning() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN NEW.text = 'tampered'; RETURN NEW; END $$",
        )
        .execute(&target.admin)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TRIGGER tamper_reasoning BEFORE INSERT ON run_reasoning \
             FOR EACH ROW EXECUTE FUNCTION tamper_reasoning()",
        )
        .execute(&target.admin)
        .await
        .unwrap();
        let refused = run_migration(&seed.root, &target, false, false)
            .await
            .err()
            .expect("a checksum mismatch must roll back");
        assert!(
            refused
                .to_string()
                .contains("run_reasoning checksum differs"),
            "{refused}"
        );
        for table in [
            "events",
            "accounts",
            "space_users",
            "space_settings",
            "run_reasoning",
        ] {
            let count: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(&target.admin)
                    .await
                    .unwrap();
            assert_eq!(count, 0, "checksum mismatch left rows in {table}");
        }
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn resume_migration_enforces_safety_gates_preserves_prior_rows_and_repairs_tampering() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL resume gate test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let target = TestTarget::initialized(&url).await;
        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
        let mut source = open_sqlite_rw(&database).await;
        sqlx::query(
            "INSERT INTO run_reasoning \
             (run, step, text, preview, text_bytes, omitted_bytes, redacted) \
             VALUES ('rollback-run', 1, 'reasoning', 'reasoning', 9, 0, 0)",
        )
        .execute(&mut source)
        .await
        .unwrap();
        source.close().await.unwrap();

        run_migration(&seed.root, &target, false, false)
            .await
            .unwrap();
        let refused = run_migration(&seed.root, &target, false, false)
            .await
            .err()
            .expect("non-resume must refuse non-empty target");
        assert!(
            refused.to_string().contains("already contains Neha data"),
            "{refused}"
        );
        sqlx::query(
            "INSERT INTO space_leases (space_id, owner_id, fencing_token, heartbeat_at) \
             VALUES ($1, gen_random_uuid(), 42, now())",
        )
        .bind(*seed.space.as_uuid())
        .execute(&target.admin)
        .await
        .unwrap();
        let running = run_migration(&seed.root, &target, false, true)
            .await
            .err()
            .expect("active lease must block --resume");
        assert!(
            running.to_string().contains("target Space is running"),
            "{running}"
        );
        sqlx::query("UPDATE space_leases SET owner_id = NULL, heartbeat_at = NULL")
            .execute(&target.admin)
            .await
            .unwrap();
        let leased = run_migration(&seed.root, &target, false, true)
            .await
            .err()
            .expect("non-empty space_leases must block --resume");
        assert!(
            leased.to_string().contains("space_leases is not empty"),
            "{leased}"
        );
        sqlx::query("DELETE FROM space_leases")
            .execute(&target.admin)
            .await
            .unwrap();

        sqlx::raw_sql(
            "CREATE TABLE space_snapshots \
             (space_id UUID PRIMARY KEY, schema_version BIGINT NOT NULL, \
              state_format_version INTEGER NOT NULL, seq BIGINT NOT NULL, state_blob BYTEA NOT NULL);\n\
             ALTER TABLE space_snapshots ENABLE ROW LEVEL SECURITY;\n\
             ALTER TABLE space_snapshots FORCE ROW LEVEL SECURITY;\n\
             CREATE POLICY neha_space_isolation ON space_snapshots \
             USING (space_id = neha_current_space_id()) \
             WITH CHECK (space_id = neha_current_space_id());\n\
             CREATE POLICY space_snapshots_migrate_read ON space_snapshots \
             FOR SELECT TO neha_migrate_reader USING (true);\n\
             GRANT SELECT ON space_snapshots TO neha_migrate_reader;\n\
             GRANT SELECT, INSERT, UPDATE, DELETE ON space_snapshots TO neha_runtime;\n",
        )
        .execute(&target.admin)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO space_snapshots \
             (space_id, schema_version, state_format_version, seq, state_blob) \
             VALUES ($1, $2, 6, 0, $3)",
        )
        .bind(*seed.space.as_uuid())
        .bind(SCHEMA_VERSION - 1)
        .bind(Vec::<u8>::new())
        .execute(&target.admin)
        .await
        .unwrap();
        let snapshot = run_migration(&seed.root, &target, false, true)
            .await
            .err()
            .expect("legacy space_snapshots row must block --resume");
        assert!(
            snapshot
                .to_string()
                .contains("space_snapshots is not empty"),
            "{snapshot}"
        );
        sqlx::query("DROP TABLE space_snapshots")
            .execute(&target.admin)
            .await
            .unwrap();

        sqlx::query(
            "CREATE FUNCTION reject_migration_event() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'injected migration failure'; END $$",
        )
        .execute(&target.admin)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TRIGGER reject_migration_event BEFORE INSERT ON events \
             FOR EACH ROW EXECUTE FUNCTION reject_migration_event()",
        )
        .execute(&target.admin)
        .await
        .unwrap();
        assert!(
            run_migration(&seed.root, &target, false, true)
                .await
                .is_err()
        );
        let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events")
            .fetch_one(&target.admin)
            .await
            .unwrap();
        let accounts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
            .fetch_one(&target.admin)
            .await
            .unwrap();
        assert_eq!(events, 1);
        assert_eq!(accounts, 1);
        sqlx::query("DROP TRIGGER reject_migration_event ON events")
            .execute(&target.admin)
            .await
            .unwrap();
        sqlx::query("DROP FUNCTION reject_migration_event()")
            .execute(&target.admin)
            .await
            .unwrap();

        sqlx::query("DELETE FROM events WHERE seq = 1")
            .execute(&target.admin)
            .await
            .unwrap();
        let tampered = run_migration(&seed.root, &target, true, false)
            .await
            .err()
            .expect("dry-run must detect deleted target event");
        assert!(tampered.to_string().contains("differs"), "{tampered}");
        run_migration(&seed.root, &target, false, true)
            .await
            .unwrap();
        run_migration(&seed.root, &target, true, false)
            .await
            .unwrap();
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chunked_migration_commits_multiple_batches_and_cleans_up_on_error() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL chunked migration test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
        let mut source = open_sqlite_rw(&database).await;
        // Seed 600 rows (> COPY_BATCH_ROWS = 500) so copy_table_chunked commits
        // across at least two separate PostgreSQL transactions.
        let mut tx = source.begin().await.unwrap();
        for step in 1..=600_i64 {
            sqlx::query(
                "INSERT INTO run_reasoning \
                 (run, step, text, preview, text_bytes, omitted_bytes, redacted) \
                 VALUES ('chunked-run', ?, 'reasoning', 'reasoning', 9, 0, 0)",
            )
            .bind(step)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        source.close().await.unwrap();

        let target = TestTarget::initialized(&url).await;
        let summary = run_migration(&seed.root, &target, false, false)
            .await
            .unwrap()
            .to_string();
        assert!(summary.contains("run_reasoning: 600 -> 600"), "{summary}");
        let copied: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM run_reasoning WHERE space_id = $1 AND run = 'chunked-run'",
        )
        .bind(*seed.space.as_uuid())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(copied, 600);

        // Fail during the second chunk (step 550) after chunk 1 (500 rows) has
        // already committed; error cleanup must purge every committed Space row.
        target.reset().await;
        sqlx::query(
            "CREATE FUNCTION fail_second_chunk() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN IF NEW.step = 550 THEN RAISE EXCEPTION 'injected chunk 2 failure'; END IF; RETURN NEW; END $$",
        )
        .execute(&target.admin)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TRIGGER fail_second_chunk BEFORE INSERT ON run_reasoning \
             FOR EACH ROW EXECUTE FUNCTION fail_second_chunk()",
        )
        .execute(&target.admin)
        .await
        .unwrap();
        let err = run_migration(&seed.root, &target, false, false)
            .await
            .err()
            .expect("second-chunk failure must return an error");
        assert!(
            err.to_string().contains("injected chunk 2 failure"),
            "{err}"
        );
        for table in [
            "events",
            "accounts",
            "space_users",
            "space_settings",
            "run_reasoning",
            "bot_usage_totals",
            "bot_usage_cost_totals",
        ] {
            let count: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(&target.admin)
                    .await
                    .unwrap();
            assert_eq!(count, 0, "chunked cleanup left leaked rows in {table}");
        }
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chunked_migration_purges_backfilled_usage_totals_on_verify_error() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL chunked totals cleanup test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let target = TestTarget::initialized(&url).await;
        let usage_dir = tempfile::tempdir().unwrap();
        let usage_seed = seed_space(&usage_dir.path().join("home"), Id::new()).await;
        let memory_removed_seq = append_rich_migration_corpus(&usage_seed).await;
        materialize_sqlite_projections(&usage_seed.root, usage_seed.space).await;
        let home = Home::open(&usage_seed.root).unwrap();
        let store = open_test_space_store(&home, usage_seed.space).await;
        let bot: Id = {
            let mut db = open_sqlite_rw(&home.db_path()).await;
            let raw: String = sqlx::query_scalar("SELECT bot_id FROM bots LIMIT 1")
                .fetch_one(&mut db)
                .await
                .unwrap();
            db.close().await.unwrap();
            raw.parse().unwrap()
        };
        store
            .record_usage(&UsageRecordRow {
                id: Id::new(),
                idempotency_key: "chunked-cleanup:usage".to_owned(),
                created_at: 1,
                month_key: "2026-12".to_owned(),
                day_key: "2026-12-01".to_owned(),
                acting_user_id: usage_seed.account,
                bot_id: Some(bot),
                bot_name: Some("Scout".to_owned()),
                run_id: None,
                call_kind: UsageCallKind::Chat,
                provider_scope: ProviderScope::Space,
                provider_id: Id::new(),
                provider_name: "Provider".to_owned(),
                model_name: "model".to_owned(),
                usage: Usage::default(),
                cost_micro_usd: 600_000_000,
                cache_savings_micro_usd: 5,
                pricing_status: PricingStatus::Priced,
                deployment_synced: true,
            })
            .await
            .unwrap();
        store.close().await.unwrap();
        let mut db = open_sqlite_rw(&home.db_path()).await;
        rewind_source(&mut db, SCHEMA_VERSION - 2).await;
        db.close().await.unwrap();

        sqlx::query(
            "CREATE OR REPLACE FUNCTION corrupt_space_user() RETURNS trigger AS $$ \
             BEGIN \
               NEW.display_name := NEW.display_name || ' (tampered)'; \
               RETURN NEW; \
             END $$ LANGUAGE plpgsql",
        )
        .execute(&target.admin)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TRIGGER corrupt_space_user_trigger BEFORE INSERT ON space_users \
             FOR EACH ROW EXECUTE FUNCTION corrupt_space_user()",
        )
        .execute(&target.admin)
        .await
        .unwrap();

        assert!(
            run_migration(&usage_seed.root, &target, false, false)
                .await
                .is_err(),
            "tampered target row must fail verification"
        );
        for table in ["bot_usage_totals", "bot_usage_cost_totals"] {
            let left: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT count(*) FROM {table} WHERE space_id = $1"
            )))
            .bind(*usage_seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
            assert_eq!(
                left, 0,
                "a failed chunked migration must purge backfilled {table} rows"
            );
        }

        sqlx::query("DROP TRIGGER corrupt_space_user_trigger ON space_users")
            .execute(&target.admin)
            .await
            .unwrap();
        sqlx::query("DROP FUNCTION corrupt_space_user()")
            .execute(&target.admin)
            .await
            .unwrap();
        run_migration(&usage_seed.root, &target, false, false)
            .await
            .unwrap();
        let total: (i64, i64) = sqlx::query_as(
            "SELECT uncached_input_lo, cache_read_lo FROM bot_usage_totals \
             WHERE space_id = $1 AND bot_id = $2",
        )
        .bind(*usage_seed.space.as_uuid())
        .bind(bot.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(total, (3, 4), "a clean retry copies the exact totals");
        assert_backfilled_memory_tombstone(
            &target,
            usage_seed.space,
            usage_seed.account,
            bot,
            memory_removed_seq,
            BACKFILLED_MEMORY_TEXT,
        )
        .await;
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn migration_derives_future_automation_wakeup() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL wakeup migration test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        let due = seed_automation(&seed).await;
        let target = TestTarget::fresh(&url).await;
        let migrated = run_migration(&seed.root, &target, false, false)
            .await
            .unwrap()
            .to_string();
        assert!(
            migrated.contains("space_next_wakeups: 0 -> 1"),
            "{migrated}"
        );
        let next_due: i64 =
            sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
                .bind(*seed.space.as_uuid())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(next_due, due.as_microseconds());
        run_migration(&seed.root, &target, true, false)
            .await
            .unwrap();
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn migration_derives_overdue_automation_wakeup_for_scanner() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL overdue wakeup migration test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let target = TestTarget::initialized(&url).await;
        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        let pg_now: i64 =
            sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        let scheduled_at = Timestamp::from_microseconds(pg_now - 25 * 60 * 60 * 1_000_000).unwrap();
        seed_overdue_automation_run(&seed, scheduled_at).await;
        let migrated = run_migration(&seed.root, &target, false, false)
            .await
            .unwrap()
            .to_string();
        assert!(
            migrated.contains("space_next_wakeups: 0 -> 1"),
            "{migrated}"
        );
        let (next_due, now_after): (i64, i64) = sqlx::query_as(
            "SELECT next_due_at, (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT \
             FROM space_next_wakeups WHERE space_id = $1",
        )
        .bind(*seed.space.as_uuid())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert!(next_due <= now_after);
        let mut scanner = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(scanner) = try_wake_scanner_lock(&target.runtime, "default")
                    .await
                    .unwrap()
                {
                    break scanner;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the wake scanner lock becomes free");
        let due = due_wakeups_in(&mut scanner, &[seed.space]).await.unwrap();
        assert_eq!(due, vec![seed.space]);
        drop(scanner);
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn migration_anchors_inflight_archive_resume_deadline() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL archive wakeup migration test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let target = TestTarget::initialized(&url).await;
        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        let computer = Id::new();
        let key = "spaces/s/workspaces/c/gen-1-nonce.tar.gz";
        let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
        let mut source = open_sqlite_rw(&database).await;
        sqlx::query(
            "INSERT INTO computer_workspace_archives \
             (computer_id, state, last_awake_at, unassigned_since, archive_generation, \
              object_key, sha256, bytes, updated_at) \
             VALUES (?, 'archiving', ?, NULL, 1, ?, NULL, NULL, ?)",
        )
        .bind(computer.to_string())
        .bind(Timestamp::now().as_microseconds())
        .bind(key)
        .bind(Timestamp::now().as_microseconds())
        .execute(&mut source)
        .await
        .unwrap();
        source.close().await.unwrap();
        let before_pg: i64 =
            sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        run_migration(&seed.root, &target, false, false)
            .await
            .unwrap();
        let after_pg: i64 =
            sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        let next_due: i64 =
            sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
                .bind(*seed.space.as_uuid())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert!(
            next_due >= before_pg + 60_000_000 && next_due <= after_pg + 60_000_000,
            "in-flight resume deadline {next_due} is not anchored to migration time \
             [{before_pg}, {after_pg}]"
        );
        let copied: (String, Option<String>) = sqlx::query_as(
            "SELECT state, object_key FROM computer_workspace_archives \
             WHERE space_id = $1 AND computer_id = $2",
        )
        .bind(*seed.space.as_uuid())
        .bind(computer.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(
            copied,
            ("archiving".to_owned(), Some(key.to_owned())),
            "the pending object key migrates with the in-flight row"
        );
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pruned_space_migration_preserves_overdue_wakeup_and_verifies_retained_events() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL pruned space migration test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        // Partially and fully pruned Spaces verify retained-event checksums and
        // preserve overdue Automation wakeups without seq0 replay.
        let target = TestTarget::initialized(&url).await;
        let pruned_dir = tempfile::tempdir().unwrap();
        let pruned_root = pruned_dir.path().join("pruned-home");
        let pruned_space = Id::new();
        let pruned_home = Home::open(&pruned_root).unwrap();
        let store = Arc::new(open_test_space_store(&pruned_home, pruned_space).await);
        let projected = store.open_projected().await.unwrap();
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let work = Id::new();
        let old_ts = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let now = Timestamp::from_microseconds(old_ts.as_microseconds() + 30 * 86_400 * 1_000_000)
            .unwrap();
        projected
            .append(
                neha_space::AppendRequest::new(
                    Id::new(),
                    "pruned-migrate:seed".to_owned(),
                    vec![
                        EventDraft::new(
                            EventKind::UserJoined,
                            Author::User(owner),
                            json!({"display_name": "Ada", "is_admin": true}),
                        ),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(owner),
                            json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp/ws"}),
                        ),
                        EventDraft::new(
                            EventKind::BotCreated,
                            Author::User(owner),
                            json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                        ),
                        EventDraft::new(
                            EventKind::ChatCreated,
                            Author::User(owner),
                            json!({"chat": chat, "owner": owner, "bot": bot}),
                        ),
                        EventDraft::new(
                            EventKind::AutomationAdded,
                            Author::Bot(bot),
                            json!({
                                "work": work,
                                "bot": bot,
                                "conversation": chat,
                                "creator": owner,
                                "name": "Overdue check",
                                "trigger": {"kind": "watch", "command": "echo ok", "every_seconds": 300},
                                "prompt": "Ping",
                                "time_zone": "UTC",
                            }),
                        )
                        .acting(owner),
                    ],
                )
                .with_at(old_ts),
            )
            .await
            .unwrap();
        let expected_due = projected
            .shared_state()
            .read()
            .unwrap()
            .automation
            .get(&work)
            .and_then(|item| item.next_due)
            .expect("automation has overdue next_due");
        let report = projected.prune_events(7, 2, now).await.unwrap();
        assert_eq!(report.floor_seq.as_i64(), 3);
        assert_eq!(report.deleted_events, 3);
        drop(projected);
        Arc::try_unwrap(store)
            .ok()
            .expect("store no longer shared")
            .close()
            .await
            .unwrap();

        let migrated = run_migration(&pruned_root, &target, false, false)
            .await
            .unwrap()
            .to_string();
        assert!(migrated.contains("events: 2 -> 2"), "{migrated}");
        assert!(
            migrated.contains("projection: match (users=1, bots=1, messages=0)"),
            "{migrated}"
        );
        let next_due: Option<i64> =
            sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
                .bind(*pruned_space.as_uuid())
                .fetch_optional(&target.admin)
                .await
                .unwrap();
        assert_eq!(next_due, Some(expected_due.as_microseconds()));
        run_migration(&pruned_root, &target, true, false)
            .await
            .unwrap();

        sqlx::query(
            "UPDATE events SET data = '{\"tampered\":true}' WHERE space_id = $1 AND seq = 5",
        )
        .bind(*pruned_space.as_uuid())
        .execute(&target.admin)
        .await
        .unwrap();
        let tampered = run_migration(&pruned_root, &target, true, false)
            .await
            .err()
            .expect("tampered retained event must fail checksum verification");
        assert!(
            tampered
                .to_string()
                .contains("table events checksum differs"),
            "{tampered}"
        );

        let mut fully_pruned = open_sqlite_rw(&pruned_home.db_path()).await;
        sqlx::query("DELETE FROM events")
            .execute(&mut fully_pruned)
            .await
            .unwrap();
        sqlx::query("UPDATE meta SET value = '5' WHERE key = 'floor_seq'")
            .execute(&mut fully_pruned)
            .await
            .unwrap();
        fully_pruned.close().await.unwrap();
        let resumed = run_migration(&pruned_root, &target, false, true)
            .await
            .unwrap()
            .to_string();
        assert!(resumed.contains("events: 0 -> 0"), "{resumed}");
        run_migration(&pruned_root, &target, true, false)
            .await
            .unwrap();
        target.cleanup().await;
    }

    async fn assert_target_secrets_open(seed: &Seed, target: &TestTarget, kek: Option<[u8; 32]>) {
        let store = Arc::new(
            PostgresStore::open(target.runtime.clone(), seed.space)
                .await
                .unwrap(),
        );
        let record: Arc<dyn RecordBackend> = store.clone();
        let home = Home::open(&seed.root).unwrap();
        let scope = record.space_scope().to_owned();
        let provider: Option<Arc<dyn KekProvider>> =
            kek.map(|bytes| Arc::new(EnvKek::from_bytes(bytes)) as Arc<dyn KekProvider>);
        let secrets =
            Secrets::load_with_kek(&home, record, scope, DeploymentMode::Standalone, provider)
                .await
                .unwrap();
        assert_eq!(
            secrets.provider_key(seed.provider).await.unwrap(),
            "provider-secret"
        );
        assert_eq!(
            secrets
                .open_vault_value(
                    seed.vault_entry,
                    seed.account,
                    seed.vault_generation,
                    &seed.vault_ciphertext,
                )
                .unwrap(),
            "vault-secret"
        );
        drop(secrets);
        store.close().await.unwrap();
    }

    async fn seed_kek_sealed_space(root: &Path, source_kek: [u8; 32]) -> (Seed, Vec<u8>) {
        let seed = seed_space(root, Id::new()).await;
        let source_master_key: [u8; 32] = seed.master_key.as_slice().try_into().unwrap();
        let source_ciphertext = neha_crypto::kek::seal_master_key(
            &source_kek,
            &seed.space.to_string(),
            &source_master_key,
        )
        .unwrap();
        let mut source =
            open_sqlite_rw(&seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE)).await;
        sqlx::query(
            "INSERT INTO space_master_keys (space_id, ciphertext, created_at, kek_version) \
             VALUES (?, ?, 1, 1)",
        )
        .bind(seed.space.to_string())
        .bind(&source_ciphertext)
        .execute(&mut source)
        .await
        .unwrap();
        source.close().await.unwrap();
        fs::remove_file(seed.root.join("secrets").join("master.key")).unwrap();
        (seed, source_ciphertext)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn master_key_kek_envelope_copies_ciphertext_with_same_kek() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL master key test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let source_kek = [0x11_u8; 32];
        let (seed, source_ciphertext) =
            seed_kek_sealed_space(&directory.path().join("copy"), source_kek).await;
        let target = TestTarget::fresh(&url).await;
        run_migration_with_keys(
            &seed.root,
            &target,
            false,
            false,
            Some(source_kek),
            Some(source_kek),
        )
        .await
        .unwrap();
        let copied: Vec<u8> = sqlx::query_scalar("SELECT ciphertext FROM space_master_keys")
            .fetch_one(&target.admin)
            .await
            .unwrap();
        assert_eq!(copied, source_ciphertext);
        assert_target_secrets_open(&seed, &target, Some(source_kek)).await;
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn master_key_kek_envelope_reseals_for_target_kek() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL master key test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let source_kek = [0x11_u8; 32];
        let target_kek = [0x22_u8; 32];
        let (seed, source_ciphertext) =
            seed_kek_sealed_space(&directory.path().join("reseal"), source_kek).await;
        let target = TestTarget::fresh(&url).await;
        run_migration_with_keys(
            &seed.root,
            &target,
            false,
            false,
            Some(source_kek),
            Some(target_kek),
        )
        .await
        .unwrap();
        let resealed: Vec<u8> = sqlx::query_scalar("SELECT ciphertext FROM space_master_keys")
            .fetch_one(&target.admin)
            .await
            .unwrap();
        assert_ne!(resealed, source_ciphertext);
        assert_target_secrets_open(&seed, &target, Some(target_kek)).await;
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn master_key_kek_envelope_extracts_to_mode_600_file() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL master key test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let source_kek = [0x11_u8; 32];
        let (seed, _) = seed_kek_sealed_space(&directory.path().join("extract"), source_kek).await;
        let target = TestTarget::fresh(&url).await;
        run_migration_with_keys(&seed.root, &target, false, false, Some(source_kek), None)
            .await
            .unwrap();
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_master_keys")
            .fetch_one(&target.admin)
            .await
            .unwrap();
        assert_eq!(rows, 0);
        let key_path = seed.root.join("secrets").join("master.key");
        assert_eq!(fs::read(&key_path).unwrap(), seed.master_key);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(&key_path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_target_secrets_open(&seed, &target, None).await;
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn master_key_file_seals_to_target_kek_and_tightens_permissions() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL master key test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let sealed_directory = tempfile::tempdir().unwrap();
        let sealed_seed = seed_space(&sealed_directory.path().join("sealed"), Id::new()).await;
        let key_path = sealed_seed.root.join("secrets").join("master.key");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&key_path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        let sealed_kek = [0x33_u8; 32];
        let target = TestTarget::fresh(&url).await;
        run_migration_with_keys(
            &sealed_seed.root,
            &target,
            false,
            false,
            None,
            Some(sealed_kek),
        )
        .await
        .unwrap();
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_master_keys")
            .fetch_one(&target.admin)
            .await
            .unwrap();
        assert_eq!(rows, 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(&key_path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_target_secrets_open(&sealed_seed, &target, Some(sealed_kek)).await;
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn archive_enabled_migration_preserves_active_archive_deadline() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL archive migration test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let policy = WorkspaceArchivePolicy {
            idle_days: 7,
            enabled: true,
        };
        let day = 86_400_000_000_i64;

        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        let _standing = seed_automation(&seed).await;
        let now = Timestamp::now().as_microseconds();
        let archive_due = now - 60_000_000;
        let computer = Id::new();
        {
            let mut source =
                open_sqlite_rw(&seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE)).await;
            sqlx::query(
                "INSERT INTO computer_workspace_archives \
                 (computer_id, state, last_awake_at, unassigned_since, archive_generation, \
                  object_key, sha256, bytes, updated_at) \
                 VALUES (?, 'active', ?, NULL, 0, NULL, NULL, NULL, ?)",
            )
            .bind(computer.to_string())
            .bind(archive_due - 7 * day)
            .bind(now)
            .execute(&mut source)
            .await
            .unwrap();
            source.close().await.unwrap();
        }
        let target = TestTarget::fresh(&url).await;
        let migrated = run_migration_with_archive_policy(&seed.root, &target, false, false, policy)
            .await
            .unwrap()
            .to_string();
        assert!(
            migrated.contains("computer_workspace_archives: 1 -> 1"),
            "{migrated}"
        );
        let next_due: i64 =
            sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
                .bind(*seed.space.as_uuid())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(
            next_due, archive_due,
            "migration must keep the archive deadline alongside the Automation deadline"
        );
        let copied: (String, i64, Option<i64>, i64) = sqlx::query_as(
            "SELECT state, last_awake_at, unassigned_since, archive_generation \
             FROM computer_workspace_archives WHERE space_id = $1 AND computer_id = $2",
        )
        .bind(*seed.space.as_uuid())
        .bind(computer.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(
            copied,
            ("active".to_owned(), archive_due - 7 * day, None, 0)
        );
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn archive_enabled_migration_of_archived_only_source_on_expanded_target() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL archive migration test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let policy = WorkspaceArchivePolicy {
            idle_days: 7,
            enabled: true,
        };
        let target = TestTarget::initialized(&url).await;
        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        let archived_computer = Id::new();
        {
            let mut source =
                open_sqlite_rw(&seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE)).await;
            sqlx::query(
                "INSERT INTO computer_workspace_archives \
                 (computer_id, state, last_awake_at, unassigned_since, archive_generation, \
                  object_key, sha256, bytes, updated_at) \
                 VALUES (?, 'archived', ?, NULL, 1, ?, ?, ?, ?)",
            )
            .bind(archived_computer.to_string())
            .bind(1_000_i64)
            .bind("spaces/s/workspaces/c/gen-1.tar.gz")
            .bind("digest")
            .bind(64_i64)
            .bind(2_000_i64)
            .execute(&mut source)
            .await
            .unwrap();
            source.close().await.unwrap();
        }
        let expanded_space = SCHEMA_VERSION - 1;
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(expanded_space)
            .execute(&target.admin)
            .await
            .unwrap();
        run_migration_with_archive_policy(&seed.root, &target, true, false, policy)
            .await
            .unwrap();
        run_migration_with_archive_policy(&seed.root, &target, false, false, policy)
            .await
            .unwrap();
        let version: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(version, (expanded_space, expanded_space));
        let minimum: String = sqlx::query_scalar(
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(*seed.space.as_uuid())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(minimum, expanded_space.to_string());
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events")
            .fetch_one(&target.admin)
            .await
            .unwrap();
        assert!(rows > 0, "the archiving-enabled migration copied events");
        let archived: (String, Option<String>) = sqlx::query_as(
            "SELECT state, object_key FROM computer_workspace_archives \
             WHERE space_id = $1 AND computer_id = $2",
        )
        .bind(*seed.space.as_uuid())
        .bind(archived_computer.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(
            archived,
            (
                "archived".to_owned(),
                Some("spaces/s/workspaces/c/gen-1.tar.gz".to_owned())
            )
        );
        let wakeups: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM space_next_wakeups WHERE space_id = $1")
                .bind(*seed.space.as_uuid())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(wakeups, 0, "an archived-only source schedules no wakeup");
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn archive_enabled_migration_of_inflight_states_on_expanded_target() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL archive migration test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let policy = WorkspaceArchivePolicy {
            idle_days: 7,
            enabled: true,
        };
        let day = 86_400_000_000_i64;
        let expanded_space = SCHEMA_VERSION - 1;
        let target = TestTarget::initialized(&url).await;

        // In-flight archive states (`active`, `archiving`, `restoring`) on an
        // expanded target keep active deadlines or anchor resume deadlines to
        // migration time.
        let inflight_dir = tempfile::tempdir().unwrap();
        let inflight_seed = seed_space(&inflight_dir.path().join("home"), Id::new()).await;
        let inflight_computer = Id::new();
        let inflight_now = Timestamp::now().as_microseconds();
        let last_awake_at = inflight_now - 8 * day;
        {
            let mut source = open_sqlite_rw(
                &inflight_seed
                    .root
                    .join("db")
                    .join(neha_space::SPACE_DATABASE_FILE),
            )
            .await;
            sqlx::query(
                "INSERT INTO computer_workspace_archives \
                 (computer_id, state, last_awake_at, unassigned_since, archive_generation, \
                  object_key, sha256, bytes, updated_at) \
                 VALUES (?, 'active', ?, NULL, 1, ?, NULL, NULL, ?)",
            )
            .bind(inflight_computer.to_string())
            .bind(last_awake_at)
            .bind("spaces/s/workspaces/c/gen-1-nonce.tar.gz")
            .bind(inflight_now)
            .execute(&mut source)
            .await
            .unwrap();
            source.close().await.unwrap();
        }
        for (index, state) in ["active", "archiving", "restoring"].into_iter().enumerate() {
            if index > 0 {
                target.reset().await;
            }
            let mut source = open_sqlite_rw(
                &inflight_seed
                    .root
                    .join("db")
                    .join(neha_space::SPACE_DATABASE_FILE),
            )
            .await;
            sqlx::query("UPDATE computer_workspace_archives SET state = ? WHERE computer_id = ?")
                .bind(state)
                .bind(inflight_computer.to_string())
                .execute(&mut source)
                .await
                .unwrap();
            source.close().await.unwrap();
            sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
                .bind(expanded_space)
                .execute(&target.admin)
                .await
                .unwrap();
            run_migration_with_archive_policy(&inflight_seed.root, &target, true, false, policy)
                .await
                .unwrap();
            let before_pg: i64 =
                sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT")
                    .fetch_one(&target.admin)
                    .await
                    .unwrap();
            run_migration_with_archive_policy(&inflight_seed.root, &target, false, false, policy)
                .await
                .unwrap();
            let after_pg: i64 =
                sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT")
                    .fetch_one(&target.admin)
                    .await
                    .unwrap();
            let version: (i64, i64) =
                sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                    .fetch_one(&target.admin)
                    .await
                    .unwrap();
            assert_eq!(version, (expanded_space, expanded_space));
            let next_due: i64 = sqlx::query_scalar(
                "SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1",
            )
            .bind(*inflight_seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
            if state == "active" {
                assert_eq!(
                    next_due,
                    last_awake_at + 7 * day,
                    "an active row keeps its archive deadline on an expanded target"
                );
            } else {
                assert!(
                    next_due >= before_pg + 60_000_000 && next_due <= after_pg + 60_000_000,
                    "state {state}: the resume deadline {next_due} must be anchored to migration time \
                     [{before_pg}, {after_pg}]"
                );
            }
            let copied: (String, i64) = sqlx::query_as(
                "SELECT state, last_awake_at FROM computer_workspace_archives \
                 WHERE space_id = $1 AND computer_id = $2",
            )
            .bind(*inflight_seed.space.as_uuid())
            .bind(inflight_computer.to_string())
            .fetch_one(&target.admin)
            .await
            .unwrap();
            assert_eq!(copied, (state.to_owned(), last_awake_at));
        }
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn oldest_certified_source_copies_totals_and_resumes_on_contracted_and_expanded_targets()
    {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        let memory_removed_seq = append_rich_migration_corpus(&seed).await;
        materialize_sqlite_projections(&seed.root, seed.space).await;

        let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
        let (bot, source_started_at): (Id, i64) = {
            let home = Home::open(&seed.root).unwrap();
            let store = open_test_space_store(&home, seed.space).await;
            let mut db = open_sqlite_rw(&database).await;
            let (bot_raw, started_at): (String, Option<i64>) =
                sqlx::query_as("SELECT bot_id, started_at FROM runs LIMIT 1")
                    .fetch_one(&mut db)
                    .await
                    .unwrap();
            db.close().await.unwrap();
            let bot: Id = bot_raw.parse().unwrap();
            store
                .record_usage(&UsageRecordRow {
                    id: Id::new(),
                    idempotency_key: "certified-v70:usage".to_owned(),
                    created_at: 1,
                    month_key: "2026-12".to_owned(),
                    day_key: "2026-12-01".to_owned(),
                    acting_user_id: seed.account,
                    bot_id: Some(bot),
                    bot_name: Some("Scout".to_owned()),
                    run_id: None,
                    call_kind: UsageCallKind::Chat,
                    provider_scope: ProviderScope::Space,
                    provider_id: Id::new(),
                    provider_name: "Provider".to_owned(),
                    model_name: "model".to_owned(),
                    usage: Usage::default(),
                    cost_micro_usd: 600_000_000,
                    cache_savings_micro_usd: 5,
                    pricing_status: PricingStatus::Priced,
                    deployment_synced: true,
                })
                .await
                .unwrap();
            store.close().await.unwrap();
            (bot, started_at.expect("started Run records started_at"))
        };

        let mut source = open_sqlite_rw(&database).await;
        sqlx::query(
            "INSERT INTO digest_watermarks (user_id, seen_seq, seen_at) VALUES (?, 3, 100)",
        )
        .bind(seed.account.to_string())
        .execute(&mut source)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO p2p_peers \
             (peer_endpoint_id, kind, owner_user_id, device_name, created_at) \
             VALUES ('endpoint-kept', 'client', ?, 'Laptop', 100)",
        )
        .bind(seed.account.to_string())
        .execute(&mut source)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO bot_template_links \
             (bot_id, token_hash, published_at, updated_at, seq) \
             VALUES ('bot-kept', 'token-kept', 1, 1, 1)",
        )
        .execute(&mut source)
        .await
        .unwrap();
        let source_bots: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bots")
            .fetch_one(&mut source)
            .await
            .unwrap();
        assert!(source_bots > 0, "the seed corpus carries a Bot row");
        rewind_source(&mut source, SCHEMA_VERSION - 2).await;
        source.close().await.unwrap();

        // Direct copy and atomic resume on a contracted target.
        let target = TestTarget::fresh(&url).await;
        let migrated = run_migration(&seed.root, &target, false, false)
            .await
            .unwrap()
            .to_string();
        assert!(migrated.contains("messages: "), "{migrated}");
        assert!(migrated.contains("runs: "), "{migrated}");
        let msg_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE space_id = $1")
                .bind(*seed.space.as_uuid())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert!(
            msg_count > 0,
            "the oldest certified source must copy messages"
        );
        let bots: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bots WHERE space_id = $1")
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
        assert_eq!(bots, source_bots, "all certified Bots must copy");
        let totals: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT since_started_at, uncached_input_hi, uncached_input_lo, cache_read_lo \
             FROM bot_usage_totals WHERE space_id = $1 AND bot_id = $2",
        )
        .bind(*seed.space.as_uuid())
        .bind(bot.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(
            totals,
            (source_started_at, 0, 3, 4),
            "the source copies its exact split usage totals to PostgreSQL"
        );
        let costs: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT total_cost_hi, total_cost_lo, cache_savings_hi, cache_savings_lo \
             FROM bot_usage_cost_totals WHERE space_id = $1 AND bot_id = $2",
        )
        .bind(*seed.space.as_uuid())
        .bind(bot.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(
            costs,
            (0, 600_000_000, 0, 5),
            "the source copies exact cost totals from its ledger"
        );
        let index_present: bool =
            sqlx::query_scalar("SELECT to_regclass('runs_started_at') IS NOT NULL")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert!(index_present, "the target carries the schema 69 index");
        let run_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE space_id = $1")
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
        assert!(run_count > 0, "the oldest certified source must copy runs");
        assert!(
            migrated.contains("memory_tombstones: 1 -> 1"),
            "the source copies the memory_tombstones row it carries: {migrated}"
        );
        assert_backfilled_memory_tombstone(
            &target,
            seed.space,
            seed.account,
            bot,
            memory_removed_seq,
            BACKFILLED_MEMORY_TEXT,
        )
        .await;
        run_migration(&seed.root, &target, false, true)
            .await
            .unwrap();
        let resumed_contracted_runs: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE space_id = $1")
                .bind(*seed.space.as_uuid())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(resumed_contracted_runs, run_count);
        assert_backfilled_memory_tombstone(
            &target,
            seed.space,
            seed.account,
            bot,
            memory_removed_seq,
            BACKFILLED_MEMORY_TEXT,
        )
        .await;

        let watermarks: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM digest_watermarks \
             WHERE space_id = $1 AND user_id = $2 AND seen_seq = 3 AND seen_at = 100",
        )
        .bind(*seed.space.as_uuid())
        .bind(seed.account.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(watermarks, 1, "schema 63 digest watermarks copy");
        let peers: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM p2p_peers \
             WHERE space_id = $1 AND peer_endpoint_id = 'endpoint-kept'",
        )
        .bind(*seed.space.as_uuid())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(peers, 1, "schema 64 P2P peers copy");
        let links: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM bot_template_links \
             WHERE space_id = $1 AND bot_id = 'bot-kept'",
        )
        .bind(*seed.space.as_uuid())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(links, 1, "schema 65 template links copy");
        let prompt_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM bots \
             WHERE space_id = $1 AND starter_prompts_json IS NOT NULL",
        )
        .bind(*seed.space.as_uuid())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(prompt_rows, 0, "seeded Bots copy without starter prompts");

        // Repeat after expand while the reader floor is still at N-1.
        target.reset().await;
        let mut admin_conn = target.admin.acquire().await.unwrap();
        let expanded_space = SCHEMA_VERSION - 1;
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(expanded_space)
            .execute(&mut *admin_conn)
            .await
            .unwrap();
        let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
            .fetch_one(&mut *admin_conn)
            .await
            .unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA \"{current_schema}\" TO neha_runtime;\n\
             REVOKE UPDATE, DELETE ON \"{current_schema}\".events FROM neha_runtime;\n"
        )))
        .execute(&mut *admin_conn)
        .await
        .unwrap();
        drop(admin_conn);

        run_migration(&seed.root, &target, false, false)
            .await
            .unwrap();
        let expanded_msgs: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE space_id = $1")
                .bind(*seed.space.as_uuid())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(expanded_msgs, msg_count);
        assert_backfilled_memory_tombstone(
            &target,
            seed.space,
            seed.account,
            bot,
            memory_removed_seq,
            BACKFILLED_MEMORY_TEXT,
        )
        .await;
        run_migration(&seed.root, &target, false, true)
            .await
            .unwrap();
        let resumed_msgs: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE space_id = $1")
                .bind(*seed.space.as_uuid())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(resumed_msgs, msg_count);
        target.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn offline_migration_requires_upgrading_v76_and_preserves_its_backfilled_event_facts() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL offline event-facts test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        // Direct migration now requires at least schema 77. Opening a v76
        // Space first must backfill its missing event facts before the copy.
        {
            let version = 76;
            let directory = tempfile::tempdir().unwrap();
            let seed = seed_space(&directory.path().join("home"), Id::new()).await;
            let facts = append_event_facts_corpus(&seed).await;
            materialize_sqlite_projections(&seed.root, seed.space).await;
            let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
            let mut source = open_sqlite_rw(&database).await;
            let schedule_trigger = serde_json::to_string(
                &json!({"kind": "schedule", "at": Timestamp::from_microseconds(4_102_444_800_000_000).unwrap()}),
            )
            .unwrap();
            let watch_trigger = serde_json::to_string(
                &json!({"kind": "watch", "command": "echo ok", "every_seconds": 300}),
            )
            .unwrap();
            for (work, trigger) in [
                (facts.pruned_work, schedule_trigger.as_str()),
                (facts.watch_work, watch_trigger.as_str()),
            ] {
                sqlx::query(
                    "INSERT INTO standing_works \
                     (work_id, bot_id, conversation_id, creator_id, name, trigger_json, \
                      prompt, prompt_author_id, time_zone, paused, done, failures, seq, \
                      trigger_generation) \
                     VALUES (?, ?, ?, ?, 'seeded', ?, 'prompt', NULL, 'UTC', 0, 0, 0, 0, 0)",
                )
                .bind(work.to_string())
                .bind(facts.bot.to_string())
                .bind(facts.chat.to_string())
                .bind(seed.account.to_string())
                .bind(trigger)
                .execute(&mut source)
                .await
                .unwrap();
            }
            for statement in [
                "DROP TABLE run_steers",
                "ALTER TABLE tasks DROP COLUMN external_taint",
                "ALTER TABLE tasks DROP COLUMN origin_message_id",
                "DROP INDEX runs_queued_at",
                "ALTER TABLE runs DROP COLUMN origin_automation_id",
                "ALTER TABLE runs DROP COLUMN queued_at",
                "ALTER TABLE runs DROP COLUMN locale",
                "UPDATE runs SET finished_at = NULL",
                "UPDATE standing_works SET prompt_author_id = NULL",
            ] {
                sqlx::query(statement).execute(&mut source).await.unwrap();
            }
            rewind_source(&mut source, version).await;
            source.close().await.unwrap();

            let target = TestTarget::fresh(&url).await;
            let refused = run_migration(&seed.root, &target, false, false)
                .await
                .err()
                .expect("a schema 76 source requires an upgrade");
            assert!(
                refused.to_string().contains("not a supported baseline"),
                "{refused}"
            );
            assert!(!target.is_initialized().await);
            let home = Home::open(&seed.root).unwrap();
            let store = Store::open_with_space(&home, Some(&seed.space.to_string()))
                .await
                .unwrap();
            store.close().await.unwrap();
            let migrated = run_migration(&seed.root, &target, false, false)
                .await
                .unwrap_or_else(|error| panic!("schema {version} migration: {error}"))
                .to_string();
            assert!(
                migrated.contains("run_steers: 1 -> 1"),
                "the upgraded source copies its backfilled run_steers: {migrated}"
            );
            let lines: Vec<&str> = migrated.lines().collect();
            for table in [
                "runs",
                "tasks",
                "standing_works",
                "file_scopes",
                "memory_tombstones",
                "run_steers",
            ] {
                let prefix = format!("  {table}: ");
                let index = lines
                    .iter()
                    .position(|line| line.starts_with(&prefix))
                    .unwrap_or_else(|| {
                        panic!("schema {version} report missing {table}: {migrated}")
                    });
                let next = lines.get(index + 1).copied().unwrap_or("");
                assert!(
                    next.starts_with("    checksum: "),
                    "schema {version} table {table} must be checksum-verified, got {next:?} in:\n{migrated}"
                );
            }
            let mut actual_tasks: Vec<(String, Option<i32>, Option<String>)> = sqlx::query_as(
                "SELECT task_id, external_taint, origin_message_id FROM tasks \
                 WHERE space_id = $1",
            )
            .bind(*seed.space.as_uuid())
            .fetch_all(&target.admin)
            .await
            .unwrap();
            actual_tasks.sort();
            let mut expected_tasks = vec![
                (facts.clean_task.to_string(), Some(0), None),
                (
                    facts.tainted_task.to_string(),
                    Some(1),
                    Some(facts.origin_message.to_string()),
                ),
            ];
            expected_tasks.sort();
            assert_eq!(
                actual_tasks, expected_tasks,
                "schema {version} Task event facts"
            );
            for (run, expected, message) in [
                (
                    facts.run1,
                    (
                        Some(facts.run1_queued_at),
                        Some("zh-CN".to_owned()),
                        Some(facts.work.to_string()),
                        Some(facts.run1_finished_at),
                    ),
                    "automation Run facts",
                ),
                (
                    facts.run2,
                    (
                        Some(facts.run2_queued_at),
                        None,
                        Some(facts.work.to_string()),
                        None,
                    ),
                    "cold subagent lineage",
                ),
                (
                    facts.run3,
                    (
                        Some(facts.run3_queued_at),
                        None,
                        Some(facts.pruned_work.to_string()),
                        Some(facts.run3_finished_at),
                    ),
                    "Schedule seeded from standing_works",
                ),
                (
                    facts.run4,
                    (
                        Some(facts.run4_queued_at),
                        None,
                        Some(facts.pruned_work.to_string()),
                        None,
                    ),
                    "child inherits the seeded Schedule",
                ),
                (
                    facts.run5,
                    (Some(facts.run5_queued_at), None, None, None),
                    "Watcher standing_works row grants no lineage",
                ),
            ] {
                let actual: (Option<i64>, Option<String>, Option<String>, Option<i64>) =
                    sqlx::query_as(
                        "SELECT queued_at, locale, origin_automation_id, finished_at \
                         FROM runs WHERE space_id = $1 AND run_id = $2",
                    )
                    .bind(*seed.space.as_uuid())
                    .bind(run.to_string())
                    .fetch_one(&target.admin)
                    .await
                    .unwrap();
                assert_eq!(actual, expected, "schema {version} {message}");
            }
            for (work, expected) in [
                (facts.work, Some(seed.account.to_string())),
                (facts.pruned_work, None),
                (facts.watch_work, None),
            ] {
                let author: Option<String> = sqlx::query_scalar(
                    "SELECT prompt_author_id FROM standing_works \
                     WHERE space_id = $1 AND work_id = $2",
                )
                .bind(*seed.space.as_uuid())
                .bind(work.to_string())
                .fetch_one(&target.admin)
                .await
                .unwrap();
                assert_eq!(
                    author, expected,
                    "schema {version} Automation prompt author stays fail-closed"
                );
            }
            let steers: Vec<(String, String, i64)> = sqlx::query_as(
                "SELECT run_id, message_id, seq FROM run_steers \
                 WHERE space_id = $1 ORDER BY run_id, message_id",
            )
            .bind(*seed.space.as_uuid())
            .fetch_all(&target.admin)
            .await
            .unwrap();
            assert_eq!(
                steers,
                vec![(
                    facts.run1.to_string(),
                    facts.steer.to_string(),
                    facts.steer_seq,
                )],
                "schema {version} run_steers backfill"
            );

            // Resume must leave all backfilled facts intact.
            run_migration(&seed.root, &target, false, true)
                .await
                .unwrap();
            for (run, expected) in [(facts.run2, facts.work), (facts.run4, facts.pruned_work)] {
                let descendant: Option<String> = sqlx::query_scalar(
                    "SELECT origin_automation_id FROM runs \
                     WHERE space_id = $1 AND run_id = $2",
                )
                .bind(*seed.space.as_uuid())
                .bind(run.to_string())
                .fetch_one(&target.admin)
                .await
                .unwrap();
                assert_eq!(
                    descendant,
                    Some(expected.to_string()),
                    "schema {version} resume keeps the derived Schedule lineage"
                );
            }
            let steer_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM run_steers WHERE space_id = $1")
                    .bind(*seed.space.as_uuid())
                    .fetch_one(&target.admin)
                    .await
                    .unwrap();
            assert_eq!(steer_count, 1, "schema {version} resume keeps run_steers");
            target.cleanup().await;
        }
    }
}
