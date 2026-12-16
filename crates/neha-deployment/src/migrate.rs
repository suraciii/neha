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

use neha_host::store::schema::HOST_SHARED_TABLES;
use neha_host::store::{
    DATABASE_FILE as HOST_DATABASE_FILE, SCHEMA_VERSION as HOST_SCHEMA_VERSION, valid_compute_pool,
};
use neha_space::kek::{EnvKek, FileKek, KekProvider};
pub use neha_space::migration::{MigrationError, MigrationReport};
use neha_space::migration::{
    SourceSpace, SpaceKeyConfig, SpaceMigrationOptions, TablePlan, copy_table, count_sqlite,
    count_target_host, ensure_target_spaces_not_running, invalid, list_tables, lock_space_roots,
    migrate_space, open_sqlite, parse_id, path_present, quote_ident, read_target_version,
    regular_file, require, table_columns, table_exists, target_columns, target_space_catalog_ids,
    target_spaces_have_data, validate_source_plan, validate_spaces_resume,
    verify_archive_source_target_gate, verify_catalog_identity, verify_runtime_identity,
    verify_space_read_only, verify_target_space_objects, verify_target_space_version,
    version_label,
};
use neha_space::postgres;
use neha_space::schema::SCHEMA_VERSION;

/// Host tables a stopped older source may predate.
///
/// A source database written before Hosted Compute exists has no
/// `host_deployment_compute_usage`, and one written before external sign-in
/// exists has no `host_account_identities`. One written before the Deployment
/// plugin directory exists has neither `host_plugin_settings` nor
/// `host_mcp_oauth_clients`. The target starts each empty instead of refusing
/// the migration.
const OPTIONAL_HOST_SOURCE_TABLES: [&str; 4] = [
    "host_deployment_compute_usage",
    "host_account_identities",
    "host_plugin_settings",
    "host_mcp_oauth_clients",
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
    let runtime = postgres::build_pool(&config.runtime_url, None).await?;
    let catalog = postgres::build_pool(&config.catalog_url, None).await?;
    verify_runtime_identity(&runtime, &config.runtime_role).await?;
    verify_catalog_identity(&catalog).await?;
    let mut owner_connection = owner.acquire().await?;
    let owner_role: String = sqlx::query_scalar("SELECT current_user")
        .fetch_one(&mut *owner_connection)
        .await?;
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
    require_authenticator_target(&source, existing_target)?;
    let source_ids = source
        .spaces
        .iter()
        .map(SourceSpace::id)
        .collect::<BTreeSet<_>>();
    let mut preflight = owner_connection.begin().await?;
    let target_ids = target_space_ids(&mut preflight, &catalog).await?;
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
            validate_resume_target(&mut preflight, &source, &catalog).await?;
        }
    } else if initialized {
        let versions = verify_target_versions(&mut preflight).await?;
        postgres::verify_runtime_role(&runtime).await?;
        for space in &source.spaces {
            verify_archive_source_target_gate(space, versions.space_min_reader_version).await?;
        }
    }
    preflight.commit().await?;

    let target_versions = if !dry_run {
        crate::postgres::initialize(&owner).await?;
        postgres::verify_runtime_role(&runtime).await?;
        let versions = verify_target_versions(&mut owner_connection).await?;
        require_authenticator_target(&source, Some(versions))?;
        if existing_target.is_some_and(|existing| existing != versions) {
            return Err(invalid(
                "unsupported PostgreSQL target schema: initialize changed the target version matrix"
                    .to_owned(),
            ));
        }
        Some(versions)
    } else {
        None
    };
    if let Some(versions) = &target_versions {
        for space in &source.spaces {
            verify_archive_source_target_gate(space, versions.space_min_reader_version).await?;
        }
    }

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
        let mut transaction = owner_connection.begin().await?;
        sqlx::query("SET TRANSACTION READ ONLY")
            .execute(&mut *transaction)
            .await?;
        for space in &source.spaces {
            space
                .validate_keys(&space_keys, source.host.is_none())
                .await?;
        }
        let initialized = target_initialized(&mut transaction).await?;
        let target_ids = target_space_ids(&mut transaction, &catalog).await?;
        require(target_ids.is_subset(&source_ids), || {
            "the PostgreSQL target contains Space ids absent from the source".to_owned()
        })?;
        let scoped_ids = source_ids
            .union(&target_ids)
            .copied()
            .collect::<BTreeSet<_>>();
        let has_data = target_has_data(&mut transaction, &scoped_ids).await?;
        if !initialized {
            render_source_only(&mut report, &source)?;
            writeln!(
                report,
                "Target schema is not initialized; dry run wrote nothing."
            )
            .ok();
        } else {
            verify_target_versions(&mut transaction).await?;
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
                render_planned(&mut report, &source)?;
                writeln!(report, "Target is empty; dry run wrote nothing.").ok();
            }
        }
        transaction.rollback().await?;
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
                &runtime,
                target_versions,
                resume,
                &mut report,
            )
            .await?;
        }
        for space in &source.spaces {
            let space_plans = space.build_plans(&mut owner_connection).await?;
            space.validate_plans(&space_plans)?;
            migrate_space(
                space,
                &space_plans,
                &runtime,
                &space_keys,
                target_versions.space_min_reader_version,
                SpaceMigrationOptions {
                    resume,
                    persist_space_id: source.host.is_none(),
                },
                &mut report,
            )
            .await?;
        }
        writeln!(report, "Migration and verification completed.").ok();
    }

    writeln!(report, "Elapsed: {} ms", started.elapsed().as_millis()).ok();
    drop(owner_connection);
    runtime.close().await;
    catalog.close().await;
    owner.close().await;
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
        Ok(Self {
            owner_url,
            runtime_url,
            catalog_url,
            runtime_role,
            source_kek_bytes,
            target_kek_bytes,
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
    spaces: Vec<SourceSpace>,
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
                spaces.push(SourceSpace::load(&directory, Some(id)).await?);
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
        SourceSpace::require_database_present(&root)?;
        let space = SourceSpace::load(&root, None).await?;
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
            .await?;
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
            .await?;
        if columns
            .get("host_spaces")
            .is_some_and(|present| present.contains("compute_pool"))
        {
            let pools: Vec<Option<String>> =
                sqlx::query_scalar("SELECT DISTINCT compute_pool FROM host_spaces")
                    .fetch_all(&mut connection)
                    .await?;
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
        .await?;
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
const OPTIONAL_HOST_SOURCE_COLUMNS: [(&str, &str); 9] = [
    ("host_spaces", "directory_synced_seq"),
    ("host_spaces", "compute_pool"),
    ("space_members", "subject"),
    (
        "host_deployment_config",
        "hosted_compute_rate_micro_usd_per_hour",
    ),
    ("host_deployment_config", "hosted_compute_paused"),
    ("host_deployment_config", "hosted_compute_rate_configured"),
    ("host_space_credits", "compute_spent_micro_usd"),
    ("space_invitations", "recipient_identifier"),
    ("space_invitations", "declined_at"),
];

async fn build_host_plans(
    connection: &mut PgConnection,
    source_columns: &BTreeMap<String, BTreeSet<String>>,
) -> Result<Vec<TablePlan>, MigrationError> {
    let mut plans = Vec::new();
    for table in HOST_SHARED_TABLES {
        let Some(source_table_columns) = source_columns.get(table) else {
            // A stopped older source predates this optional table; the
            // target starts it empty and nothing is copied.
            continue;
        };
        let columns = target_columns(connection, table)
            .await?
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
    let host_previous_ready = host_version == HOST_SCHEMA_VERSION
        || crate::postgres::host_v12_schema_present(connection).await?;
    let host_schema_ready = host_previous_ready
        && crate::postgres::host_v13_schema_present(connection).await?
        && crate::postgres::host_v14_schema_present(connection).await?
        && crate::postgres::host_v15_schema_present(connection).await?
        && crate::postgres::host_v16_schema_present(connection).await?;
    let host_supported = host_schema_ready
        && ((host_version == HOST_SCHEMA_VERSION && host_minimum == Some(HOST_SCHEMA_VERSION))
            || (host_version == HOST_SCHEMA_VERSION - 1
                && host_minimum == Some(HOST_SCHEMA_VERSION - 1))
            || (host_version == HOST_SCHEMA_VERSION - 2
                && host_minimum == Some(HOST_SCHEMA_VERSION - 2)));
    require(space_supported && host_supported, || {
        format!(
            "unsupported PostgreSQL target schema versions: Space {}/{}, Host {}/{}; expected Space {}/{} or expanded {}/{} with schema 45 and 46 objects, and Host {}/{} or expanded {}/{} or {}/{} with Host schema 12, 13, 14, 15, and 16 objects; run migrate-schema --expand before migration",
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
    target_spaces_have_data(connection, space_ids).await
}

async fn target_host_has_data(connection: &mut PgConnection) -> Result<bool, MigrationError> {
    for table in HOST_SHARED_TABLES {
        if table_exists(connection, table).await? {
            let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {}",
                quote_ident(table)
            )))
            .fetch_one(&mut *connection)
            .await?;
            if count > 0 {
                return Ok(true);
            }
        }
    }
    Ok(false)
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
        .map(SourceSpace::id)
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
            .await?;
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
        .await?;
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
    target: TargetVersions,
    resume: bool,
    report: &mut String,
) -> Result<(), MigrationError> {
    let mut source_connection = open_sqlite(&source.path).await?;
    for plan in plans {
        validate_source_plan(plan, &source.columns)?;
    }
    let mut transaction = runtime.begin().await?;
    if resume {
        delete_host_rows(&mut transaction, plans).await?;
    }
    for plan in plans {
        copy_table(&mut source_connection, &mut transaction, plan, None).await?;
    }
    // A #731-era source has the rate column but not the configured marker.
    // Every stored rate there is an Operator choice, including `$0`, so keep
    // it authoritative instead of letting the current environment default
    // turn an upgraded Free Deployment into a paid one.
    if source_rate_is_authoritative(source.columns.get("host_deployment_config")) {
        sqlx::query("UPDATE host_deployment_config SET hosted_compute_rate_configured = 1")
            .execute(&mut *transaction)
            .await?;
    }
    sqlx::query(
        "INSERT INTO host_schema (version, min_reader_version) VALUES ($1, $2) \
         ON CONFLICT (version) DO UPDATE SET min_reader_version = EXCLUDED.min_reader_version",
    )
    .bind(target.host_version)
    .bind(target.host_min_reader_version)
    .execute(&mut *transaction)
    .await?;
    sqlx::query("DELETE FROM host_schema WHERE version <> $1")
        .bind(target.host_version)
        .execute(&mut *transaction)
        .await?;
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
    transaction.commit().await?;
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
        space.render_source_only(report);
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

    #[test]
    fn a_source_with_a_rate_but_no_marker_keeps_its_rate_authoritative() {
        let mut columns = std::collections::BTreeSet::new();
        columns.insert("hosted_compute_rate_micro_usd_per_hour".to_owned());
        assert!(source_rate_is_authoritative(Some(&columns)));
        columns.insert("hosted_compute_rate_configured".to_owned());
        assert!(!source_rate_is_authoritative(Some(&columns)));
        assert!(!source_rate_is_authoritative(None));
    }
}
