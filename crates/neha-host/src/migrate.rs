//! Offline logical migration from a SQLite deployment to PostgreSQL.
//!
//! The Operator stops every source Space first. The command reads SQLite
//! through read-only connections, copies each Space in one PostgreSQL
//! transaction, and compares row counts, the event cursor, and a full replay
//! before it commits. `--resume` replaces a partial migration for the same
//! source Spaces; it is not an online or reverse migration tool.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;

use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
use sha2::{Digest, Sha256};
use sqlx::postgres::{PgArguments, PgConnection, PgPool};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Arguments as _, Connection, Row, SqliteConnection};
use thiserror::Error;
use uuid::Uuid;

use crate::hosting::store::{
    DATABASE_FILE as HOST_DATABASE_FILE, SCHEMA_VERSION as HOST_SCHEMA_VERSION,
};
use neha_space::commit::CommitPlan;
use neha_space::home::{DATABASE_FILE, Home, HomeLock, HomeLockError};
use neha_space::kek::{self, EnvKek, FileKek, KekProvider};
use neha_space::postgres::{self, PostgresError};
use neha_space::projection::ProjectionTrust;
use neha_space::schema::{
    RETIRED_V39_TABLES, SCHEMA_VERSION, V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES,
    V42_TABLES,
};
use neha_space::secrets::{self, SecretsError};
use neha_space::state::{State, WakeupState};
use neha_space::store::{Projection, StoreError, postgres as postgres_store, sqlite};

const SPACE_SOURCE_TABLES: [&str; 13] = [
    "meta",
    "events",
    "commands",
    "accounts",
    "computer_codes",
    "computer_tokens",
    "computer_tickets",
    "run_continuations",
    "vault_values",
    "account_identities",
    "push_subscriptions",
    "space_secrets",
    "space_master_keys",
];

const SPACE_TARGET_ONLY_TABLES: [&str; 2] = ["space_cursors", "space_next_wakeups"];
const SPACE_SKIPPED_TABLES: [&str; 9] = [
    "space_snapshots",
    "space_leases",
    RETIRED_V39_TABLES[0],
    RETIRED_V39_TABLES[1],
    RETIRED_V39_TABLES[2],
    RETIRED_V39_TABLES[3],
    RETIRED_V39_TABLES[4],
    RETIRED_V39_TABLES[5],
    RETIRED_V39_TABLES[6],
];

const HOST_TABLE_MAP: [(&str, &str); 22] = [
    ("accounts", "host_accounts"),
    ("sessions", "host_sessions"),
    ("spaces", "host_spaces"),
    ("sealed_addresses", "sealed_addresses"),
    ("space_sessions", "space_sessions"),
    ("handoffs", "handoffs"),
    ("operator_tokens", "operator_tokens"),
    ("account_invitations", "account_invitations"),
    ("email_codes", "email_codes"),
    ("space_members", "space_members"),
    ("space_invitations", "space_invitations"),
    ("passkeys", "host_passkeys"),
    ("authenticators", "host_authenticators"),
    ("device_logins", "host_device_logins"),
    ("host_deployment_config", "host_deployment_config"),
    ("host_providers", "host_providers"),
    ("host_models", "host_models"),
    ("host_space_credits", "host_space_credits"),
    (
        "host_account_initial_credits",
        "host_account_initial_credits",
    ),
    ("host_space_credit_grants", "host_space_credit_grants"),
    ("host_deployment_usage", "host_deployment_usage"),
    (
        "host_deployment_compute_usage",
        "host_deployment_compute_usage",
    ),
];

/// Host tables a stopped older v12 source may predate.
///
/// The Host schema version stays 12 while its security and billing tables grew
/// idempotently, so a source database written before Hosted Compute exists has
/// no `host_deployment_compute_usage`. The target starts it empty instead of
/// refusing the migration.
const OPTIONAL_HOST_SOURCE_TABLES: [&str; 1] = ["host_deployment_compute_usage"];

const COPY_BATCH_ROWS: usize = 500;
const CHECKSUM_BATCH_ROWS: usize = 1_000;
const MIGRATE_READER_ROLE: &str = "neha_migrate_reader";
const MIGRATE_CATALOG_TABLES: [&str; 4] = [
    "space_cursors",
    "space_leases",
    "space_master_keys",
    "space_next_wakeups",
];

/// An offline migration failed or found inconsistent data.
#[derive(Debug, Error)]
pub enum MigrationError {
    /// The source, target, or command options are invalid.
    #[error("{0}")]
    Invalid(String),
    /// A database operation failed.
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    /// A PostgreSQL pool or schema operation failed.
    #[error("{0}")]
    Postgres(#[from] PostgresError),
    /// A source Home could not be used.
    #[error("{0}")]
    Home(#[from] neha_space::home::HomeError),
    /// A filesystem operation failed.
    #[error("{0}")]
    Io(#[from] io::Error),
    /// A source record could not be replayed.
    #[error("{0}")]
    Store(#[from] StoreError),
    /// A master key could not be read or sealed.
    #[error("{0}")]
    Secrets(#[from] SecretsError),
    /// A PostgreSQL baseline schema is incompatible.
    #[error("{0}")]
    Schema(#[from] neha_space::schema::SchemaError),
    /// A deployment key could not be loaded.
    #[error("{0}")]
    Kek(#[from] kek::KekError),
}

/// The completed migration and verification report.
pub struct MigrationReport {
    text: String,
}

impl std::fmt::Display for MigrationReport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.text)
    }
}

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
    let _locks = lock_roots(&roots)?;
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

fn lock_roots(roots: &[PathBuf]) -> Result<Vec<HomeLock>, MigrationError> {
    let mut locks = Vec::with_capacity(roots.len());
    for root in roots {
        let home = Home::resolve(root)?;
        let lock = HomeLock::acquire(&home).map_err(|error| match error {
            HomeLockError::Busy => invalid(format!(
                "Space {} is running; stop the Space first",
                root.display()
            )),
            other => invalid(format!("cannot lock Space {}: {other}", root.display())),
        })?;
        locks.push(lock);
    }
    Ok(locks)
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
        .map(|space| space.id)
        .collect::<BTreeSet<_>>();
    let mut preflight = owner_connection.begin().await?;
    let target_ids = target_space_ids(&mut preflight, &catalog).await?;
    let scoped_ids = source_ids
        .union(&target_ids)
        .copied()
        .collect::<BTreeSet<_>>();
    ensure_target_not_running(&mut preflight, &scoped_ids).await?;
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
        verify_target_versions(&mut preflight).await?;
        postgres::verify_runtime_role(&runtime).await?;
    }
    preflight.commit().await?;

    let target_versions = if !dry_run {
        // Owner schema setup may create the File-scope table and reset a
        // stale marker, so it runs only after the preflight proved that no
        // target Space is serving. A fresh target is initialized and then put
        // through the same version matrix before any row migration.
        postgres::initialize(&owner).await?;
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

    if dry_run {
        let mut transaction = owner_connection.begin().await?;
        sqlx::query("SET TRANSACTION READ ONLY")
            .execute(&mut *transaction)
            .await?;
        validate_source_keys(&source, &config).await?;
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
                let space_plans = build_space_plans(
                    &mut transaction,
                    space.can_copy_projections(),
                    space.can_copy_v38(),
                    space.can_copy_v40(),
                    space.can_copy_v42(),
                )
                .await?;
                for plan in &space_plans {
                    validate_source_plan(plan, &space.columns)?;
                }
                if has_data {
                    verify_space_read_only(
                        space,
                        &space_plans,
                        &config,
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
            let space_plans = build_space_plans(
                &mut owner_connection,
                space.can_copy_projections(),
                space.can_copy_v38(),
                space.can_copy_v40(),
                space.can_copy_v42(),
            )
            .await?;
            for plan in &space_plans {
                validate_source_plan(plan, &space.columns)?;
            }
            migrate_space(
                space,
                &space_plans,
                &runtime,
                &config,
                target_versions,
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
    Ok(MigrationReport { text: report })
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

async fn validate_source_keys(
    source: &SourceLayout,
    config: &MigrationConfig,
) -> Result<(), MigrationError> {
    for space in &source.spaces {
        let mut connection = open_sqlite(&space.root.join("db").join(DATABASE_FILE)).await?;
        let key_plan = master_key_plan(space, config, &mut connection).await?;
        let home = Home::resolve(&space.root)?;
        if source.host.is_none() {
            prepare_space_id_file(&home, space.id, false)?;
        }
        if let KeyTransfer::File(key) = &key_plan.transfer {
            prepare_key_file(&home, *key, false)?;
        }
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

struct SourceSpace {
    root: PathBuf,
    id: Id,
    schema_version: i64,
    max_seq: Seq,
    counts: BTreeMap<String, i64>,
    columns: BTreeMap<String, BTreeSet<String>>,
    state: State,
    rebuild_projections: bool,
}

impl SourceSpace {
    fn can_copy_projections(&self) -> bool {
        !self.rebuild_projections
    }

    fn can_copy_v38(&self) -> bool {
        self.schema_version >= 38
    }

    fn can_copy_v40(&self) -> bool {
        self.schema_version >= 40
    }

    fn can_copy_v42(&self) -> bool {
        self.schema_version >= 42
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TargetVersions {
    space_version: i64,
    space_min_reader_version: i64,
    host_version: i64,
    host_min_reader_version: i64,
}

struct SpaceMigrationOptions {
    resume: bool,
    persist_space_id: bool,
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
        let database = root.join("db").join(DATABASE_FILE);
        require(regular_file(&database)?, || {
            format!("source Space database is missing: {}", database.display())
        })?;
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
        verify_source_version(&mut connection, HOST_SCHEMA_VERSION, "Host", false).await?;
        let tables = list_tables(&mut connection).await?;
        for (source, _) in HOST_TABLE_MAP {
            if OPTIONAL_HOST_SOURCE_TABLES.contains(&source) && !tables.contains(source) {
                continue;
            }
            require(tables.contains(source), || {
                format!("Host database is missing table {source}")
            })?;
        }
        for table in &tables {
            require(
                HOST_TABLE_MAP.iter().any(|(source, _)| source == table)
                    || table.starts_with("sqlite_"),
                || {
                    format!(
                        "Host database has unknown table {table}; upgrade Neha before migrating"
                    )
                },
            )?;
        }
        let mut columns = BTreeMap::new();
        let mut counts = BTreeMap::new();
        for (source, _) in HOST_TABLE_MAP {
            if !tables.contains(source) {
                continue;
            }
            columns.insert(
                source.to_owned(),
                table_columns(&mut connection, source).await?,
            );
            counts.insert(
                source.to_owned(),
                count_sqlite(&mut connection, source).await?,
            );
        }
        let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM spaces")
            .fetch_all(&mut connection)
            .await?;
        let space_ids = ids
            .into_iter()
            .map(|id| parse_id(&id))
            .collect::<Result<_, _>>()?;
        let has_confirmed_authenticator: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM authenticators WHERE confirmed <> 0)")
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

impl SourceSpace {
    async fn load(root: &Path, expected: Option<Id>) -> Result<Self, MigrationError> {
        let database = root.join("db").join(DATABASE_FILE);
        require(regular_file(&database)?, || {
            format!("source Space database is missing: {}", database.display())
        })?;
        let mut connection = open_sqlite(&database).await?;
        let schema_version =
            verify_source_version(&mut connection, SCHEMA_VERSION, "Space", true).await?;
        let tables = list_tables(&mut connection).await?;
        for table in SPACE_SOURCE_TABLES {
            require(tables.contains(table), || {
                format!("Space database is missing table {table}")
            })?;
        }
        for table in V37_TABLES {
            require(tables.contains(table), || {
                format!("Space database is missing table {table}")
            })?;
        }
        for table in V38_TABLES {
            require(tables.contains(table), || {
                format!("Space database is missing table {table}")
            })?;
        }
        // The File-scope projection is newer than the first schema 38 build.
        // An older source may lack it, or may carry rows from a build the
        // target rebuilds anyway; either way the target rebuilds it from
        // events rather than trusting the copied shadow rows.
        let file_scopes_present = V38_PROJECTION_TABLES
            .iter()
            .all(|table| tables.contains(*table));
        for table in &tables {
            require(
                SPACE_SOURCE_TABLES.contains(&table.as_str())
                    || SPACE_SKIPPED_TABLES.contains(&table.as_str())
                    || V37_TABLES.contains(&table.as_str())
                    || V38_TABLES.contains(&table.as_str())
                    || V38_PROJECTION_TABLES.contains(&table.as_str())
                    || V40_TABLES.contains(&table.as_str())
                    || V42_TABLES.contains(&table.as_str())
                    || table.starts_with("proj_messages_fts")
                    || table.starts_with("sqlite_"),
                || {
                    format!(
                        "Space database has unknown table {table}; upgrade Neha before migrating"
                    )
                },
            )?;
        }
        let mut columns = BTreeMap::new();
        let mut counts = BTreeMap::new();
        for table in SPACE_SOURCE_TABLES {
            columns.insert(
                table.to_owned(),
                table_columns(&mut connection, table).await?,
            );
            counts.insert(
                table.to_owned(),
                count_sqlite(&mut connection, table).await?,
            );
        }
        for table in V37_TABLES {
            columns.insert(
                table.to_owned(),
                table_columns(&mut connection, table).await?,
            );
            counts.insert(
                table.to_owned(),
                count_sqlite(&mut connection, table).await?,
            );
        }
        for table in V38_TABLES {
            if tables.contains(table) {
                columns.insert(
                    table.to_owned(),
                    table_columns(&mut connection, table).await?,
                );
                counts.insert(
                    table.to_owned(),
                    count_sqlite(&mut connection, table).await?,
                );
            }
        }
        for table in V38_PROJECTION_TABLES {
            if tables.contains(table) {
                columns.insert(
                    table.to_owned(),
                    table_columns(&mut connection, table).await?,
                );
                counts.insert(
                    table.to_owned(),
                    count_sqlite(&mut connection, table).await?,
                );
            }
        }
        // Schema 39 sources predate the Hosted Compute ledger; the target
        // treats it as synthetic and starts it empty instead of refusing.
        for table in V40_TABLES {
            if tables.contains(table) {
                columns.insert(
                    table.to_owned(),
                    table_columns(&mut connection, table).await?,
                );
                counts.insert(
                    table.to_owned(),
                    count_sqlite(&mut connection, table).await?,
                );
            }
        }
        // Schema 40 sources predate the external channel tables; the target
        // treats them as synthetic and starts them empty instead of refusing.
        for table in V42_TABLES {
            if tables.contains(table) {
                columns.insert(
                    table.to_owned(),
                    table_columns(&mut connection, table).await?,
                );
                counts.insert(
                    table.to_owned(),
                    count_sqlite(&mut connection, table).await?,
                );
            }
        }
        for table in SPACE_SKIPPED_TABLES {
            if tables.contains(table) {
                counts.insert(
                    table.to_owned(),
                    count_sqlite(&mut connection, table).await?,
                );
            }
        }

        let scope: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'space_scope'")
            .fetch_one(&mut connection)
            .await
            .map_err(|_| invalid("Space meta has no persistent space_scope"))?;
        let id = parse_id(&scope)?;
        if let Some(expected) = expected {
            require(id == expected, || {
                format!("Space directory {expected} does not match meta.space_scope {id}")
            })?;
        }
        let minimum: String =
            sqlx::query_scalar("SELECT value FROM meta WHERE key = 'min_reader_version'")
                .fetch_one(&mut connection)
                .await
                .map_err(|_| {
                    invalid("Space meta has no min_reader_version; open it with this build first")
                })?;
        let minimum = minimum
            .parse::<i64>()
            .map_err(|_| invalid("Space meta has an invalid min_reader_version"))?;
        require(minimum <= SCHEMA_VERSION, || {
            format!("Space min_reader_version {minimum} is newer than this build {SCHEMA_VERSION}")
        })?;
        let maximum: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(seq), 0) FROM events")
            .fetch_one(&mut connection)
            .await?;
        let max_seq = Seq::from_i64(maximum)
            .ok_or_else(|| invalid("Space events has a negative sequence"))?;
        let last_seq: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'last_seq'")
            .fetch_one(&mut connection)
            .await
            .map_err(|_| invalid("Space meta has no last_seq"))?;
        let last_seq = last_seq
            .parse::<i64>()
            .map_err(|_| invalid("Space meta has an invalid last_seq"))?;
        require(last_seq == max_seq.as_i64(), || {
            format!(
                "Space meta.last_seq {last_seq} does not match max(seq) {}",
                max_seq.as_i64()
            )
        })?;
        let stored_master_scope: Option<String> =
            sqlx::query_scalar("SELECT space_id FROM space_master_keys")
                .fetch_optional(&mut connection)
                .await?;
        if let Some(stored) = stored_master_scope {
            require(stored == scope, || {
                "space_master_keys belongs to a different Space identity".to_owned()
            })?;
        }

        let mut state = State::default();
        let replayed = replay_sqlite(&mut connection, &mut state).await?;
        require(replayed == max_seq, || {
            format!(
                "source replay reached {} but max(seq) is {}",
                replayed.as_i64(),
                max_seq.as_i64()
            )
        })?;
        let metadata = sqlite::SqliteStore::read_projection_metadata(&mut connection)
            .await
            .map_err(|error| {
                invalid(format!(
                    "cannot read source projection trust metadata: {error}"
                ))
            })?;
        // Accepted schema 38 and 39 sources share the v38 projection contract.
        // Rebuild only when the source marker is untrusted or when an early
        // schema 38 source predates either additive projection table.
        let rebuild_projections = schema_version < 38
            || matches!(metadata.trust(), ProjectionTrust::Rebuild(_))
            || !file_scopes_present;
        Ok(Self {
            root: root.to_path_buf(),
            id,
            schema_version,
            max_seq,
            counts,
            columns,
            state,
            rebuild_projections,
        })
    }
}

async fn open_sqlite(path: &Path) -> Result<SqliteConnection, MigrationError> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .busy_timeout(Duration::from_secs(5));
    Ok(SqliteConnection::connect_with(&options).await?)
}

async fn verify_source_version(
    connection: &mut SqliteConnection,
    expected: i64,
    kind: &str,
    allow_previous: bool,
) -> Result<i64, MigrationError> {
    let found: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *connection)
        .await?;
    let accepted = found == expected || (allow_previous && found == expected - 1);
    require(accepted, || {
        if allow_previous {
            format!(
                "{kind} schema version {found} is not the supported baseline {} or {expected}; open it with this build before migrating",
                expected - 1
            )
        } else {
            format!(
                "{kind} schema version {found} is not the required baseline {expected}; open it with this build before migrating"
            )
        }
    })?;
    Ok(found)
}

async fn list_tables(
    connection: &mut SqliteConnection,
) -> Result<BTreeSet<String>, MigrationError> {
    let rows = sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .fetch_all(&mut *connection)
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect())
}

async fn table_columns(
    connection: &mut SqliteConnection,
    table: &str,
) -> Result<BTreeSet<String>, MigrationError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "PRAGMA table_info({})",
        quote_ident(table)
    )))
    .fetch_all(&mut *connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect())
}

async fn count_sqlite(
    connection: &mut SqliteConnection,
    table: &str,
) -> Result<i64, MigrationError> {
    Ok(sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*) FROM {}",
        quote_ident(table)
    )))
    .fetch_one(&mut *connection)
    .await?)
}

async fn replay_sqlite(
    connection: &mut SqliteConnection,
    projection: &mut dyn Projection,
) -> Result<Seq, MigrationError> {
    let mut cursor = Seq::ZERO;
    loop {
        let page = sqlite::read_raw_events_from(connection, cursor, 1_024).await?;
        let events = page.clone().into_events(cursor)?;
        for event in &events {
            projection.apply(event).map_err(|reason| {
                invalid(format!(
                    "cannot replay source event {}: {reason}",
                    event.seq.as_i64()
                ))
            })?;
        }
        if page.next == cursor {
            break;
        }
        cursor = page.next;
    }
    Ok(cursor)
}

async fn replay_postgres(
    connection: &mut PgConnection,
    space: Id,
    projection: &mut dyn Projection,
) -> Result<Seq, MigrationError> {
    let mut cursor = Seq::ZERO;
    loop {
        let page = postgres_store::read_raw_events_from(connection, space, cursor, 1_024).await?;
        let events = page.clone().into_events(cursor)?;
        for event in &events {
            projection.apply(event).map_err(|reason| {
                invalid(format!(
                    "cannot replay target event {} for Space {space}: {reason}",
                    event.seq.as_i64()
                ))
            })?;
        }
        if page.next == cursor {
            break;
        }
        cursor = page.next;
    }
    Ok(cursor)
}

#[derive(Clone)]
struct TargetColumn {
    name: String,
    data_type: String,
}

#[derive(Clone)]
struct TablePlan {
    source: String,
    target: String,
    columns: Vec<TargetColumn>,
    space: bool,
    synthetic: bool,
}

struct TableVerification {
    table: String,
    source_count: i64,
    target_count: i64,
    source_checksum: Option<String>,
    target_checksum: Option<String>,
}

/// Replays source events through the normal mutation pipeline into an isolated
/// SQLite read model. Migration verification compares that source-derived
/// oracle with the PostgreSQL target instead of comparing the target to itself.
async fn projection_oracle(
    source: &mut SqliteConnection,
    last: Seq,
) -> Result<SqliteConnection, MigrationError> {
    let mut oracle = SqliteConnection::connect("sqlite::memory:").await?;
    neha_space::schema::migrate(&mut oracle).await?;
    let mut state = State::default();
    let mut wakeup =
        WakeupState::from_state(&state).map_err(|error| StoreError::Corrupt(error.to_string()))?;
    let mut cursor = Seq::ZERO;
    let mut applied_seq = Seq::ZERO;
    while cursor < last {
        let page = sqlite::read_raw_events_from(source, cursor, 256).await?;
        if page.next <= cursor {
            return Err(invalid("source projection replay made no progress"));
        }
        let events = page.clone().into_events_until(cursor, last)?;
        cursor = page.next;
        if events.is_empty() {
            continue;
        }
        let next = events.last().expect("nonempty event page").seq;
        let plan = CommitPlan::build_replay(&state, applied_seq, events, &wakeup, Timestamp::now())
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        let mut transaction = oracle.begin().await?;
        neha_space::entities::write_sqlite_entities(&mut transaction, plan.entity_mutations())
            .await?;
        neha_space::projection::write_sqlite_projections(
            &mut transaction,
            plan.projection_mutations(),
        )
        .await?;
        transaction.commit().await?;
        plan.apply(applied_seq, &mut state, &mut wakeup)
            .map_err(|error| StoreError::FatalProjection(error.to_string()))?;
        applied_seq = next;
    }
    if cursor != last {
        return Err(invalid(format!(
            "source projection replay ended at {cursor:?}, expected last_seq {last:?}"
        )));
    }
    let mut transaction = oracle.begin().await?;
    if last == Seq::ZERO {
        let settings = neha_space::entities::EntityMaterializer::initial_settings(&state)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        neha_space::entities::write_sqlite_entities(&mut transaction, &[settings]).await?;
    }
    neha_space::projection::write_sqlite_marker(&mut transaction, last).await?;
    transaction.commit().await?;
    let messages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proj_messages")
        .fetch_one(&mut oracle)
        .await?;
    let fts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proj_messages_fts")
        .fetch_one(&mut oracle)
        .await?;
    require(messages == fts, || {
        format!("source projection oracle FTS rows {fts} do not match messages {messages}")
    })?;
    Ok(oracle)
}

fn primary_key(table: &str) -> &'static [&'static str] {
    match table {
        "space_entities" => &["kind", "entity_id"],
        "proj_messages" => &["message_id"],
        "proj_threads" => &["thread_id"],
        "proj_files" => &["file_id"],
        "proj_runs" => &["run_id"],
        "proj_run_actions" => &["action_id"],
        "proj_approvals" => &["approval_id"],
        "proj_questions" => &["question_id"],
        "proj_pages" => &["page_id"],
        "proj_page_versions" => &["page_id", "version"],
        "proj_compactions" => &["chat_id", "thread_key", "bot_id"],
        "proj_tasks" => &["task_id"],
        "proj_standing_firings" => &["work_id", "scheduled_at"],
        "proj_group_bot_activity" => &["group_id", "bot_id"],
        "proj_file_scopes" => &["chat_id", "file_id"],
        "proj_message_cursors" => &["chat_id", "message_id", "seq"],
        "run_reasoning" => &["run", "step"],
        "run_metadata" => &["run"],
        "usage_records" => &["id"],
        "compute_usage_records" => &["id"],
        "space_quota_policy" => &["policy_key"],
        "space_member_quotas" => &["user_id"],
        "channel_approval_tags" => &["connection_id", "approval_id"],
        "channel_connections" => &["id"],
        "channel_inbound_messages" => &["connection_id", "message_id"],
        "channel_run_origins" => &["run_id"],
        other => panic!("no primary key for {other}"),
    }
}

fn hash_text(hasher: &mut Sha256, value: Option<String>) {
    match value {
        None => hasher.update([0]),
        Some(value) => {
            hasher.update([1]);
            hasher.update((value.len() as u64).to_le_bytes());
            hasher.update(value.as_bytes());
        }
    }
}

fn hash_i64(hasher: &mut Sha256, value: Option<i64>) {
    match value {
        None => hasher.update([0]),
        Some(value) => {
            hasher.update([1]);
            hasher.update(value.to_le_bytes());
        }
    }
}

fn hash_bytes(hasher: &mut Sha256, value: Option<Vec<u8>>) {
    match value {
        None => hasher.update([0]),
        Some(value) => {
            hasher.update([1]);
            hasher.update((value.len() as u64).to_le_bytes());
            hasher.update(value);
        }
    }
}

fn table_hasher(table: &str, columns: &[TargetColumn]) -> Sha256 {
    let mut hasher = Sha256::new();
    hasher.update(b"neha.migrate.table.v1\0");
    hash_text(&mut hasher, Some(table.to_owned()));
    hasher.update((columns.len() as u64).to_le_bytes());
    for column in columns {
        hash_text(&mut hasher, Some(column.name.clone()));
        hash_text(&mut hasher, Some(column.data_type.clone()));
    }
    hasher
}

fn finish_checksum(mut hasher: Sha256, rows: usize) -> String {
    hasher.update((rows as u64).to_le_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn empty_v37_checksum(plan: &TablePlan) -> String {
    finish_checksum(table_hasher(&plan.target, &plan.columns), 0)
}

fn selected_columns(plan: &TablePlan) -> String {
    plan.columns
        .iter()
        .map(|column| quote_ident(&column.name))
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Clone)]
enum KeyValue {
    Text(String),
    Integer(i64),
}

impl KeyValue {
    fn add_sqlite(
        &self,
        arguments: &mut sqlx::sqlite::SqliteArguments,
    ) -> Result<(), MigrationError> {
        match self {
            Self::Text(value) => arguments
                .add(value.clone())
                .map_err(|error| invalid(format!("cannot encode SQLite checksum key: {error}"))),
            Self::Integer(value) => arguments
                .add(*value)
                .map_err(|error| invalid(format!("cannot encode SQLite checksum key: {error}"))),
        }
    }

    fn add_postgres(&self, arguments: &mut PgArguments) -> Result<(), MigrationError> {
        match self {
            Self::Text(value) => arguments.add(value.clone()).map_err(|error| {
                invalid(format!("cannot encode PostgreSQL checksum key: {error}"))
            }),
            Self::Integer(value) => arguments.add(*value).map_err(|error| {
                invalid(format!("cannot encode PostgreSQL checksum key: {error}"))
            }),
        }
    }
}

fn key_column<'a>(plan: &'a TablePlan, name: &str) -> &'a TargetColumn {
    plan.columns
        .iter()
        .find(|column| column.name == name)
        .unwrap_or_else(|| panic!("missing key column {name} in {}", plan.target))
}

fn key_expression(plan: &TablePlan, name: &str, postgres: bool) -> String {
    let column = key_column(plan, name);
    let quoted = quote_ident(&column.name);
    if column.data_type == "text" {
        if postgres {
            format!("{quoted} COLLATE \"C\"")
        } else {
            format!("{quoted} COLLATE BINARY")
        }
    } else {
        quoted
    }
}

fn key_order(plan: &TablePlan, postgres: bool) -> String {
    primary_key(&plan.target)
        .iter()
        .map(|name| key_expression(plan, name, postgres))
        .collect::<Vec<_>>()
        .join(", ")
}

fn sqlite_row_key(
    row: &sqlx::sqlite::SqliteRow,
    plan: &TablePlan,
) -> Result<Vec<KeyValue>, MigrationError> {
    primary_key(&plan.target)
        .iter()
        .map(|name| {
            let column = key_column(plan, name);
            match column.data_type.as_str() {
                "text" => row
                    .try_get::<String, _>(column.name.as_str())
                    .map_err(MigrationError::from)
                    .map(KeyValue::Text),
                "bigint" | "integer" => row
                    .try_get::<i64, _>(column.name.as_str())
                    .map_err(MigrationError::from)
                    .map(KeyValue::Integer),
                other => Err(invalid(format!(
                    "unsupported SQLite checksum key type {other} for {}",
                    column.name
                ))),
            }
        })
        .collect()
}

fn postgres_row_key(
    row: &sqlx::postgres::PgRow,
    plan: &TablePlan,
) -> Result<Vec<KeyValue>, MigrationError> {
    primary_key(&plan.target)
        .iter()
        .map(|name| {
            let column = key_column(plan, name);
            match column.data_type.as_str() {
                "text" => row
                    .try_get::<String, _>(column.name.as_str())
                    .map_err(MigrationError::from)
                    .map(KeyValue::Text),
                "bigint" => row
                    .try_get::<i64, _>(column.name.as_str())
                    .map_err(MigrationError::from)
                    .map(KeyValue::Integer),
                "integer" => row
                    .try_get::<i32, _>(column.name.as_str())
                    .map_err(MigrationError::from)
                    .map(|value| KeyValue::Integer(i64::from(value))),
                other => Err(invalid(format!(
                    "unsupported PostgreSQL checksum key type {other} for {}",
                    column.name
                ))),
            }
        })
        .collect()
}

fn hash_sqlite_row(
    hasher: &mut Sha256,
    row: &sqlx::sqlite::SqliteRow,
    plan: &TablePlan,
) -> Result<(), MigrationError> {
    for column in &plan.columns {
        match column.data_type.as_str() {
            "text" => hash_text(
                hasher,
                row.try_get::<Option<String>, _>(column.name.as_str())?,
            ),
            "bigint" | "integer" => {
                hash_i64(hasher, row.try_get::<Option<i64>, _>(column.name.as_str())?)
            }
            "bytea" => hash_bytes(
                hasher,
                row.try_get::<Option<Vec<u8>>, _>(column.name.as_str())?,
            ),
            other => {
                return Err(invalid(format!(
                    "unsupported SQLite migration type {other} for column {}",
                    column.name
                )));
            }
        }
    }
    Ok(())
}

fn hash_postgres_row(
    hasher: &mut Sha256,
    row: &sqlx::postgres::PgRow,
    plan: &TablePlan,
) -> Result<(), MigrationError> {
    for column in &plan.columns {
        match column.data_type.as_str() {
            "text" => hash_text(
                hasher,
                row.try_get::<Option<String>, _>(column.name.as_str())?,
            ),
            "bigint" => hash_i64(hasher, row.try_get::<Option<i64>, _>(column.name.as_str())?),
            "integer" => hash_i64(
                hasher,
                row.try_get::<Option<i32>, _>(column.name.as_str())?
                    .map(i64::from),
            ),
            "bytea" => hash_bytes(
                hasher,
                row.try_get::<Option<Vec<u8>>, _>(column.name.as_str())?,
            ),
            other => {
                return Err(invalid(format!(
                    "unsupported PostgreSQL migration type {other} for column {}",
                    column.name
                )));
            }
        }
    }
    Ok(())
}

async fn sqlite_v37_checksum(
    connection: &mut SqliteConnection,
    plan: &TablePlan,
    batch_rows: usize,
) -> Result<String, MigrationError> {
    let selected = selected_columns(plan);
    let order = key_order(plan, false);
    let key_names = primary_key(&plan.target)
        .iter()
        .map(|name| key_expression(plan, name, false))
        .collect::<Vec<_>>()
        .join(", ");
    let mut hasher = table_hasher(&plan.source, &plan.columns);
    let mut last_key = None;
    let mut rows_hashed = 0;
    loop {
        let predicate = last_key.as_ref().map(|_key: &Vec<KeyValue>| {
            let placeholders = vec!["?"; last_key.as_ref().map_or(0, Vec::len)].join(", ");
            format!(" WHERE ({key_names}) > ({placeholders})")
        });
        let mut arguments = sqlx::sqlite::SqliteArguments::default();
        if let Some(key) = &last_key {
            for value in key {
                value.add_sqlite(&mut arguments)?;
            }
        }
        arguments
            .add(batch_rows as i64)
            .map_err(|error| invalid(format!("cannot encode SQLite checksum limit: {error}")))?;
        let sql = format!(
            "SELECT {selected} FROM {}{predicate} ORDER BY {order} LIMIT ?",
            quote_ident(&plan.source),
            predicate = predicate.unwrap_or_default()
        );
        let rows = sqlx::query_with(sqlx::AssertSqlSafe(sql), arguments)
            .fetch_all(&mut *connection)
            .await?;
        if rows.is_empty() {
            break;
        }
        for row in &rows {
            hasher.update([0xff]);
            hash_sqlite_row(&mut hasher, row, plan)?;
        }
        rows_hashed += rows.len();
        last_key = Some(sqlite_row_key(
            rows.last().expect("nonempty checksum batch"),
            plan,
        )?);
        if rows.len() < batch_rows {
            break;
        }
    }
    Ok(finish_checksum(hasher, rows_hashed))
}

async fn postgres_v37_checksum(
    connection: &mut PgConnection,
    plan: &TablePlan,
    space: Id,
    batch_rows: usize,
) -> Result<String, MigrationError> {
    let selected = selected_columns(plan);
    let order = key_order(plan, true);
    let key_names = primary_key(&plan.target)
        .iter()
        .map(|name| key_expression(plan, name, true))
        .collect::<Vec<_>>()
        .join(", ");
    let mut hasher = table_hasher(&plan.target, &plan.columns);
    let mut last_key = None;
    let mut rows_hashed = 0;
    loop {
        let mut next_parameter = 2;
        let predicate = last_key.as_ref().map(|_key: &Vec<KeyValue>| {
            let placeholders = (0..last_key.as_ref().map_or(0, Vec::len))
                .map(|_| {
                    let placeholder = format!("${next_parameter}");
                    next_parameter += 1;
                    placeholder
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!(" AND ({key_names}) > ({placeholders})")
        });
        let limit_parameter = format!("${next_parameter}");
        let mut arguments = PgArguments::default();
        arguments
            .add(*space.as_uuid())
            .map_err(|error| invalid(format!("cannot encode PostgreSQL Space id: {error}")))?;
        if let Some(key) = &last_key {
            for value in key {
                value.add_postgres(&mut arguments)?;
            }
        }
        arguments.add(batch_rows as i64).map_err(|error| {
            invalid(format!("cannot encode PostgreSQL checksum limit: {error}"))
        })?;
        let sql = format!(
            "SELECT {selected} FROM {} WHERE space_id = $1{predicate} ORDER BY {order} LIMIT {limit_parameter}",
            quote_ident(&plan.target),
            predicate = predicate.unwrap_or_default()
        );
        let rows = sqlx::query_with(sqlx::AssertSqlSafe(sql), arguments)
            .fetch_all(&mut *connection)
            .await?;
        if rows.is_empty() {
            break;
        }
        for row in &rows {
            hasher.update([0xff]);
            hash_postgres_row(&mut hasher, row, plan)?;
        }
        rows_hashed += rows.len();
        last_key = Some(postgres_row_key(
            rows.last().expect("nonempty checksum batch"),
            plan,
        )?);
        if rows.len() < batch_rows {
            break;
        }
    }
    Ok(finish_checksum(hasher, rows_hashed))
}

async fn build_space_plans(
    connection: &mut PgConnection,
    include_projections: bool,
    include_v38: bool,
    include_v40: bool,
    include_v42: bool,
) -> Result<Vec<TablePlan>, MigrationError> {
    let mut plans = Vec::new();
    for table in SPACE_SOURCE_TABLES
        .into_iter()
        .chain(SPACE_TARGET_ONLY_TABLES)
        .chain(V37_TABLES)
        .chain(V38_TABLES)
        .chain(V38_PROJECTION_TABLES)
        .chain(V40_TABLES)
        .chain(V42_TABLES)
    {
        let columns = target_columns(connection, table).await?;
        require(
            columns
                .first()
                .is_some_and(|column| column.name == "space_id" && column.data_type == "uuid"),
            || format!("PostgreSQL table {table} does not start with space_id UUID"),
        )?;
        let columns: Vec<TargetColumn> = columns
            .into_iter()
            .filter(|column| column.name != "space_id")
            .collect();
        for column in &columns {
            require(
                matches!(
                    column.data_type.as_str(),
                    "text" | "bigint" | "integer" | "bytea"
                ),
                || {
                    format!(
                        "PostgreSQL table {table} column {} has unsupported migration type {}",
                        column.name, column.data_type
                    )
                },
            )?;
        }
        plans.push(TablePlan {
            source: table.to_owned(),
            target: table.to_owned(),
            columns,
            space: true,
            synthetic: SPACE_TARGET_ONLY_TABLES.contains(&table)
                || (!include_projections && V37_TABLES.contains(&table))
                || (!include_projections && V38_PROJECTION_TABLES.contains(&table))
                || (!include_v38 && V38_TABLES.contains(&table))
                || (!include_v40 && V40_TABLES.contains(&table))
                || (!include_v42 && V42_TABLES.contains(&table)),
        });
    }
    Ok(plans)
}

/// Nullable additive Host v12 columns that an older stopped SQLite source may
/// lack. When absent from the source, PostgreSQL receives `NULL` and backfills
/// lazily on demand; when present, migration copies them faithfully.
/// Host columns a pre-version source may lack without stopping the copy: the
/// PostgreSQL target supplies each one's default.
const OPTIONAL_HOST_SOURCE_COLUMNS: [(&str, &str); 6] = [
    ("spaces", "directory_synced_seq"),
    ("space_members", "subject"),
    (
        "host_deployment_config",
        "hosted_compute_rate_micro_usd_per_hour",
    ),
    ("host_deployment_config", "hosted_compute_paused"),
    ("host_deployment_config", "hosted_compute_rate_configured"),
    ("host_space_credits", "compute_spent_micro_usd"),
];

async fn build_host_plans(
    connection: &mut PgConnection,
    source_columns: &BTreeMap<String, BTreeSet<String>>,
) -> Result<Vec<TablePlan>, MigrationError> {
    let mut plans = Vec::new();
    for (source, target) in HOST_TABLE_MAP {
        let Some(source_table_columns) = source_columns.get(source) else {
            // A stopped older v12 source predates this optional table; the
            // target starts it empty and nothing is copied.
            continue;
        };
        let columns = target_columns(connection, target)
            .await?
            .into_iter()
            .filter(|column| {
                let present = source_table_columns.contains(column.name.as_str());
                present || !OPTIONAL_HOST_SOURCE_COLUMNS.contains(&(source, column.name.as_str()))
            })
            .collect();
        plans.push(TablePlan {
            source: source.to_owned(),
            target: target.to_owned(),
            columns,
            space: false,
            synthetic: false,
        });
    }
    Ok(plans)
}

async fn target_columns(
    connection: &mut PgConnection,
    table: &str,
) -> Result<Vec<TargetColumn>, MigrationError> {
    let rows = sqlx::query(
        "SELECT column_name, data_type FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = $1 \
         ORDER BY ordinal_position",
    )
    .bind(table)
    .fetch_all(&mut *connection)
    .await?;
    require(!rows.is_empty(), || {
        format!("PostgreSQL table {table} is missing")
    })?;
    Ok(rows
        .into_iter()
        .map(|row| TargetColumn {
            name: row.get("column_name"),
            data_type: row.get("data_type"),
        })
        .collect())
}

fn validate_source_plan(
    plan: &TablePlan,
    source_columns: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(), MigrationError> {
    if plan.synthetic {
        return Ok(());
    }
    let source = source_columns
        .get(&plan.source)
        .ok_or_else(|| invalid(format!("source table {} was not inspected", plan.source)))?;
    let source = if plan.space {
        source
            .iter()
            .filter(|column| column.as_str() != "space_id")
            .cloned()
            .collect::<BTreeSet<_>>()
    } else {
        source.clone()
    };
    let target = plan
        .columns
        .iter()
        .map(|column| column.name.clone())
        .collect::<BTreeSet<_>>();
    require(source == target, || {
        format!(
            "table {} columns differ between SQLite and PostgreSQL; upgrade Neha before migrating",
            plan.source
        )
    })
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

async fn read_target_version(
    connection: &mut PgConnection,
    table: &str,
) -> Result<(i64, Option<i64>), MigrationError> {
    let has_minimum: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = $1 \
         AND column_name = 'min_reader_version')",
    )
    .bind(table)
    .fetch_one(&mut *connection)
    .await?;
    if !has_minimum {
        let rows: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT version FROM {}",
            quote_ident(table)
        )))
        .fetch_all(&mut *connection)
        .await?;
        require(rows.len() == 1, || {
            format!(
                "unsupported PostgreSQL target schema: {table} must contain exactly one version row"
            )
        })?;
        return Ok((rows[0], None));
    }
    let rows: Vec<(i64, Option<i64>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT version, min_reader_version FROM {}",
        quote_ident(table)
    )))
    .fetch_all(&mut *connection)
    .await?;
    require(rows.len() == 1, || {
        format!(
            "unsupported PostgreSQL target schema: {table} must contain exactly one version row"
        )
    })?;
    Ok(rows[0])
}

fn version_label(minimum: Option<i64>) -> String {
    minimum.map_or_else(|| "NULL".to_owned(), |minimum| minimum.to_string())
}

async fn verify_target_versions(
    connection: &mut PgConnection,
) -> Result<TargetVersions, MigrationError> {
    let (space_version, space_minimum) = read_target_version(connection, "neha_schema").await?;
    let (host_version, host_minimum) = read_target_version(connection, "host_schema").await?;
    let space_supported = (space_version == SCHEMA_VERSION
        && space_minimum == Some(SCHEMA_VERSION))
        || (space_version == SCHEMA_VERSION - 1 && space_minimum == Some(SCHEMA_VERSION - 1));
    let host_v11_ready = host_version == HOST_SCHEMA_VERSION
        || postgres::host_v11_schema_present(connection).await?;
    let host_schema_ready = host_v11_ready && postgres::host_v12_schema_present(connection).await?;
    let host_supported = host_schema_ready
        && ((host_version == HOST_SCHEMA_VERSION && host_minimum == Some(HOST_SCHEMA_VERSION))
            || (host_version == HOST_SCHEMA_VERSION - 1
                && host_minimum == Some(HOST_SCHEMA_VERSION - 1))
            || (host_version == HOST_SCHEMA_VERSION - 2
                && host_minimum == Some(HOST_SCHEMA_VERSION - 2)));
    require(space_supported && host_supported, || {
        format!(
            "unsupported PostgreSQL target schema versions: Space {}/{}, Host {}/{}; expected Space {}/{} or expanded {}/{} with schema 40 and 41 objects, and Host {}/{} or expanded {}/{} or {}/{} with Host schema 11 and 12 objects; run migrate-schema --expand before migration",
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
    if !postgres::v37_tables_present(connection).await?
        || !postgres::v38_tables_present(connection).await?
        || !postgres::v40_tables_present(connection).await?
        || !postgres::v42_tables_present(connection).await?
    {
        return Err(invalid(format!(
            "unsupported PostgreSQL target schema: Space {}/{} has no schema 37, 38, 40, or 41 objects; run migrate-schema --expand before migration",
            space_version,
            space_minimum.expect("supported Space minimum")
        )));
    }
    Ok(TargetVersions {
        space_version,
        space_min_reader_version: space_minimum.expect("supported Space minimum"),
        host_version,
        host_min_reader_version: host_minimum.expect("supported Host minimum"),
    })
}

async fn verify_runtime_identity(pool: &PgPool, expected_role: &str) -> Result<(), MigrationError> {
    let current: String = sqlx::query_scalar("SELECT current_user")
        .fetch_one(pool)
        .await?;
    require(current == expected_role, || {
        format!(
            "NEHA_PG_RUNTIME_ROLE is {expected_role}, but NEHA_DATABASE_URL connects as {current}"
        )
    })?;
    let (superuser, bypass): (bool, bool) =
        sqlx::query_as("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user")
            .fetch_one(pool)
            .await?;
    require(!superuser && !bypass, || {
        "the PostgreSQL runtime role must not be a superuser or have BYPASSRLS".to_owned()
    })
}

async fn verify_catalog_identity(pool: &PgPool) -> Result<(), MigrationError> {
    let current: String = sqlx::query_scalar("SELECT current_user")
        .fetch_one(pool)
        .await?;
    require(current == MIGRATE_READER_ROLE, || {
        format!("NEHA_PG_CATALOG_DATABASE_URL must connect as {MIGRATE_READER_ROLE}, not {current}")
    })?;
    let role = sqlx::query(
        "SELECT rolcanlogin, rolbypassrls, rolsuper, rolcreatedb, rolcreaterole \
         FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(pool)
    .await?;
    let login: bool = role.try_get("rolcanlogin")?;
    let bypass: bool = role.try_get("rolbypassrls")?;
    let superuser: bool = role.try_get("rolsuper")?;
    let createdb: bool = role.try_get("rolcreatedb")?;
    let createrole: bool = role.try_get("rolcreaterole")?;
    require(
        login && !bypass && !superuser && !createdb && !createrole,
        || {
            format!(
                "{MIGRATE_READER_ROLE} must be LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE (login={login}, bypass={bypass}, superuser={superuser}, createdb={createdb}, createrole={createrole})"
            )
        },
    )?;
    let owned: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pg_tables \
         WHERE schemaname = current_schema() AND tableowner = current_user)",
    )
    .fetch_one(pool)
    .await?;
    require(!owned, || {
        format!("{MIGRATE_READER_ROLE} must not own Neha tables")
    })?;
    Ok(())
}

async fn table_exists(connection: &mut PgConnection, table: &str) -> Result<bool, MigrationError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.tables \
         WHERE table_schema = current_schema() AND table_name = $1)",
    )
    .bind(table)
    .fetch_one(&mut *connection)
    .await?)
}

async fn target_has_data(
    connection: &mut PgConnection,
    space_ids: &BTreeSet<Id>,
) -> Result<bool, MigrationError> {
    for (_, table) in HOST_TABLE_MAP {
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
    for space in space_ids {
        set_space_scope(connection, *space).await?;
        for table in SPACE_SOURCE_TABLES
            .into_iter()
            .chain(SPACE_TARGET_ONLY_TABLES)
            .chain(V37_TABLES)
            .chain(V38_TABLES)
            .chain(V38_PROJECTION_TABLES)
            .chain(V40_TABLES)
            .chain(V42_TABLES)
            .chain(SPACE_SKIPPED_TABLES)
        {
            if table_exists(connection, table).await? {
                let count = count_target_space(connection, table, *space).await?;
                if count > 0 {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

async fn target_host_has_data(connection: &mut PgConnection) -> Result<bool, MigrationError> {
    for (_, table) in HOST_TABLE_MAP {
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

async fn ensure_target_not_running(
    connection: &mut PgConnection,
    space_ids: &BTreeSet<Id>,
) -> Result<(), MigrationError> {
    if table_exists(connection, "space_leases").await? {
        for space in space_ids {
            set_space_scope(connection, *space).await?;
            let owners: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM space_leases \
                 WHERE space_id = $1 AND owner_id IS NOT NULL",
            )
            .bind(*space.as_uuid())
            .fetch_one(&mut *connection)
            .await?;
            require(owners == 0, || {
                "a PostgreSQL target Space is running; stop it before migration".to_owned()
            })?;
        }
    }
    Ok(())
}

async fn validate_resume_target(
    connection: &mut PgConnection,
    source: &SourceLayout,
    runtime: &PgPool,
) -> Result<(), MigrationError> {
    let target_ids = target_space_ids(connection, runtime).await?;
    let source_ids = source
        .spaces
        .iter()
        .map(|space| space.id)
        .collect::<BTreeSet<_>>();
    require(target_ids.is_subset(&source_ids), || {
        "the PostgreSQL target contains Space ids absent from the source".to_owned()
    })?;
    for space in &source_ids {
        set_space_scope(connection, *space).await?;
        for table in SPACE_SKIPPED_TABLES {
            if table_exists(connection, table).await? {
                let count = count_target_space(connection, table, *space).await?;
                require(count == 0, || {
                    format!(
                        "target table {table} is not empty; --resume only repairs a partial migration before the target serves"
                    )
                })?;
            }
        }
    }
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
    if table_exists(connection, "neha_schema").await? {
        let schema: String = sqlx::query_scalar("SELECT current_schema()")
            .fetch_one(&mut *connection)
            .await?;
        let schema = quote_ident(&schema);
        let has_legacy_snapshots = table_exists(connection, "space_snapshots").await?;
        let query = MIGRATE_CATALOG_TABLES
            .into_iter()
            .chain(has_legacy_snapshots.then_some("space_snapshots"))
            .map(|table| format!("SELECT space_id FROM {schema}.{table}"))
            .collect::<Vec<_>>()
            .join(" UNION ");
        let values: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_all(catalog)
            .await?;
        for value in values {
            ids.insert(Id::from_uuid(value).ok_or_else(|| {
                invalid("the migration catalog returned an invalid Space identifier")
            })?);
        }
    }
    Ok(ids)
}

async fn set_space_scope(connection: &mut PgConnection, space: Id) -> Result<(), MigrationError> {
    sqlx::query("SELECT set_config('neha.space_id', $1, true)")
        .bind(space.to_string())
        .execute(&mut *connection)
        .await?;
    Ok(())
}

async fn count_target_space(
    connection: &mut PgConnection,
    table: &str,
    space: Id,
) -> Result<i64, MigrationError> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*) FROM {} WHERE space_id = $1",
        quote_ident(table)
    )))
    .bind(*space.as_uuid())
    .fetch_one(&mut *connection)
    .await?)
}

async fn count_target_host(
    connection: &mut PgConnection,
    table: &str,
) -> Result<i64, MigrationError> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*) FROM {}",
        quote_ident(table)
    )))
    .fetch_one(&mut *connection)
    .await?)
}

async fn copy_table(
    source: &mut SqliteConnection,
    target: &mut PgConnection,
    plan: &TablePlan,
    space: Option<Id>,
) -> Result<i64, MigrationError> {
    if plan.synthetic {
        return Ok(0);
    }
    let selected = plan
        .columns
        .iter()
        .map(|column| quote_ident(&column.name))
        .collect::<Vec<_>>()
        .join(", ");
    let width = plan.columns.len() + usize::from(space.is_some());
    let batch_rows = (65_535 / width.max(1)).clamp(1, COPY_BATCH_ROWS);
    let target_columns = if space.is_some() {
        format!("space_id, {selected}")
    } else {
        selected.clone()
    };
    let prefix = format!(
        "INSERT INTO {} ({target_columns}) VALUES",
        quote_ident(&plan.target)
    );
    let mut copied = 0_i64;
    let mut last_rowid = None;
    loop {
        let rows = match last_rowid {
            Some(rowid) => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "SELECT _rowid_ AS migration_rowid, {selected} FROM {} \
                 WHERE _rowid_ > ? ORDER BY _rowid_ LIMIT ?",
                    quote_ident(&plan.source)
                )))
                .bind(rowid)
                .bind(i64::try_from(batch_rows).unwrap_or(i64::MAX))
                .fetch_all(&mut *source)
                .await?
            }
            None => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "SELECT _rowid_ AS migration_rowid, {selected} FROM {} \
                 ORDER BY _rowid_ LIMIT ?",
                    quote_ident(&plan.source)
                )))
                .bind(i64::try_from(batch_rows).unwrap_or(i64::MAX))
                .fetch_all(&mut *source)
                .await?
            }
        };
        if rows.is_empty() {
            break;
        }
        last_rowid = rows.last().map(|row| row.get::<i64, _>("migration_rowid"));
        copied += i64::try_from(rows.len()).map_err(|_| invalid("too many migrated rows"))?;
        let mut statement = prefix.clone();
        let mut arguments = PgArguments::default();
        let mut parameter = 1;
        for (row_index, row) in rows.iter().enumerate() {
            if row_index > 0 {
                statement.push_str(", ");
            }
            statement.push('(');
            for column_index in 0..width {
                if column_index > 0 {
                    statement.push_str(", ");
                }
                if space.is_some() && column_index == 0 {
                    write!(statement, "${parameter}::uuid").ok();
                } else {
                    write!(statement, "${parameter}").ok();
                }
                parameter += 1;
            }
            statement.push(')');
            if let Some(space) = space {
                arguments
                    .add(*space.as_uuid())
                    .map_err(|error| invalid(format!("cannot encode Space id: {error}")))?;
            }
            for column in &plan.columns {
                add_source_value(&mut arguments, row, column)?;
            }
        }
        sqlx::query_with(sqlx::AssertSqlSafe(statement), arguments)
            .execute(&mut *target)
            .await?;
    }
    Ok(copied)
}

fn add_source_value(
    arguments: &mut PgArguments,
    row: &sqlx::sqlite::SqliteRow,
    column: &TargetColumn,
) -> Result<(), MigrationError> {
    match column.data_type.as_str() {
        "text" => {
            let value = row.try_get::<Option<String>, _>(column.name.as_str())?;
            arguments
                .add(value)
                .map_err(|error| invalid(format!("cannot encode {}: {error}", column.name)))?;
        }
        "bigint" | "integer" => {
            let value = row.try_get::<Option<i64>, _>(column.name.as_str())?;
            arguments
                .add(value)
                .map_err(|error| invalid(format!("cannot encode {}: {error}", column.name)))?;
        }
        "bytea" => {
            let value = row.try_get::<Option<Vec<u8>>, _>(column.name.as_str())?;
            arguments
                .add(value)
                .map_err(|error| invalid(format!("cannot encode {}: {error}", column.name)))?;
        }
        other => {
            return Err(invalid(format!(
                "unsupported PostgreSQL type {other} for column {}",
                column.name
            )));
        }
    }
    Ok(())
}

async fn delete_space_rows(
    target: &mut PgConnection,
    plans: &[TablePlan],
    space: Id,
) -> Result<(), MigrationError> {
    // `events` is append-only for the runtime role. An offline resume clears it
    // through the owner-owned guard, which accepts this explicit transaction
    // scope in place of a draining lease.
    sqlx::query("SELECT set_config('neha.migration_resume', 'events', true)")
        .execute(&mut *target)
        .await?;
    for plan in plans {
        if plan.target == "events" {
            sqlx::query("SELECT neha_purge_space_events($1::uuid)")
                .bind(*space.as_uuid())
                .execute(&mut *target)
                .await?;
        } else {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DELETE FROM {} WHERE space_id = $1::uuid",
                quote_ident(&plan.target)
            )))
            .bind(*space.as_uuid())
            .execute(&mut *target)
            .await?;
        }
    }
    Ok(())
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

async fn migrate_space(
    source: &SourceSpace,
    plans: &[TablePlan],
    runtime: &PgPool,
    config: &MigrationConfig,
    target: TargetVersions,
    options: SpaceMigrationOptions,
    report: &mut String,
) -> Result<(), MigrationError> {
    let mut source_connection = open_sqlite(&source.root.join("db").join(DATABASE_FILE)).await?;
    for plan in plans {
        validate_source_plan(plan, &source.columns)?;
    }
    let key_plan = master_key_plan(source, config, &mut source_connection).await?;
    let home = Home::resolve(&source.root)?;
    secure_existing_master_key(&home, true)?;
    let mut space_id_file = if options.persist_space_id {
        prepare_space_id_file(&home, source.id, true)?
    } else {
        None
    };
    let mut key_file = match &key_plan.transfer {
        KeyTransfer::File(key) => prepare_key_file(&home, *key, true)?,
        _ => None,
    };
    let mut transaction = runtime.begin().await?;
    set_space_scope(&mut transaction, source.id).await?;
    if options.resume {
        delete_space_rows(&mut transaction, plans, source.id).await?;
    }
    for plan in plans {
        if plan.synthetic || plan.target == "space_master_keys" {
            continue;
        }
        copy_table(
            &mut source_connection,
            &mut transaction,
            plan,
            Some(source.id),
        )
        .await?;
    }
    insert_master_key(&mut transaction, source.id, &key_plan).await?;
    sqlx::query(
        "INSERT INTO meta (space_id, key, value) VALUES ($1::uuid, 'min_reader_version', $2) \
         ON CONFLICT (space_id, key) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(*source.id.as_uuid())
    .bind(target.space_min_reader_version.to_string())
    .execute(&mut *transaction)
    .await?;
    sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1::uuid, $2)")
        .bind(*source.id.as_uuid())
        .bind(source.max_seq.as_i64())
        .execute(&mut *transaction)
        .await?;
    if source.rebuild_projections {
        // A v37 source or an untrusted v38 source has no certified cache.
        // Rebuild from copied authority events instead of copying shadow rows.
        postgres_store::rebuild_projections_in_transaction(&mut transaction, source.id).await?;
    }
    let counts =
        verify_space_in_transaction(source, plans, &key_plan, true, &mut transaction).await?;
    transaction.commit().await?;
    if let Some(guard) = &mut key_file {
        guard.keep();
    }
    if let Some(guard) = &mut space_id_file {
        guard.keep();
    }
    render_space(report, source, &counts, &key_plan.description)?;
    Ok(())
}

async fn verify_space_read_only(
    source: &SourceSpace,
    plans: &[TablePlan],
    config: &MigrationConfig,
    persist_space_id: bool,
    connection: &mut PgConnection,
    report: &mut String,
) -> Result<(), MigrationError> {
    for plan in plans {
        validate_source_plan(plan, &source.columns)?;
    }
    let mut source_connection = open_sqlite(&source.root.join("db").join(DATABASE_FILE)).await?;
    let key_plan = master_key_plan(source, config, &mut source_connection).await?;
    let home = Home::resolve(&source.root)?;
    if persist_space_id {
        prepare_space_id_file(&home, source.id, false)?;
    }
    if let KeyTransfer::File(key) = &key_plan.transfer {
        // A dry run may report a planned 0600 write, but it never creates it.
        prepare_key_file(&home, *key, false)?;
    }
    set_space_scope(connection, source.id).await?;
    let counts = verify_space_in_transaction(source, plans, &key_plan, false, connection).await?;
    render_space(report, source, &counts, &key_plan.description)?;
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

async fn verify_space_in_transaction(
    source: &SourceSpace,
    plans: &[TablePlan],
    key_plan: &KeyPlan,
    write_wakeup: bool,
    connection: &mut PgConnection,
) -> Result<Vec<TableVerification>, MigrationError> {
    let maximum: i64 =
        sqlx::query_scalar("SELECT COALESCE(MAX(seq), 0) FROM events WHERE space_id = $1")
            .bind(*source.id.as_uuid())
            .fetch_one(&mut *connection)
            .await?;
    require(maximum == source.max_seq.as_i64(), || {
        format!(
            "Space {} max(seq) differs: source {}, target {maximum}",
            source.id,
            source.max_seq.as_i64()
        )
    })?;
    let mut state = State::default();
    let replayed = replay_postgres(connection, source.id, &mut state).await?;
    require(replayed == source.max_seq, || {
        format!(
            "Space {} target replay reached {}, expected {}",
            source.id,
            replayed.as_i64(),
            source.max_seq.as_i64()
        )
    })?;
    require(state == source.state, || {
        format!("Space {} projection differs after replay", source.id)
    })?;
    if source.rebuild_projections {
        let expected_marker = source.max_seq.as_i64().to_string();
        let marker: Option<String> = sqlx::query_scalar(
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'projection_seq'",
        )
        .bind(*source.id.as_uuid())
        .fetch_optional(&mut *connection)
        .await?;
        require(marker.as_deref() == Some(expected_marker.as_str()), || {
            "the rebuilt target projection_seq does not match max(seq)".to_owned()
        })?;
        let manifest: Option<String> = sqlx::query_scalar(
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
        )
        .bind(*source.id.as_uuid())
        .fetch_optional(&mut *connection)
        .await?;
        require(
            manifest.as_deref() == Some(neha_space::projection::HOT_STATE_MANIFEST_VERSION),
            || "the rebuilt target has no supported hot-state manifest".to_owned(),
        )?;
    }
    let pg_now_micros: i64 =
        sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT")
            .fetch_one(&mut *connection)
            .await?;
    let pg_now = Timestamp::from_microseconds(pg_now_micros)
        .ok_or_else(|| invalid("PostgreSQL now() is outside the Timestamp range"))?;
    let next_wakeup = neha_space::state::schedule::next_wakeup_at_including_overdue(&state, pg_now);
    if write_wakeup {
        if let Some(next) = next_wakeup {
            sqlx::query("INSERT INTO space_next_wakeups (space_id, next_due_at) VALUES ($1, $2)")
                .bind(*source.id.as_uuid())
                .bind(next.as_microseconds())
                .execute(&mut *connection)
                .await?;
        } else {
            sqlx::query("DELETE FROM space_next_wakeups WHERE space_id = $1")
                .bind(*source.id.as_uuid())
                .execute(&mut *connection)
                .await?;
        }
    }
    let mut source_connection = open_sqlite(&source.root.join("db").join(DATABASE_FILE)).await?;
    let mut oracle = if source.rebuild_projections {
        Some(projection_oracle(&mut source_connection, source.max_seq).await?)
    } else {
        None
    };
    let mut counts = Vec::new();
    for plan in plans {
        let source_count = if plan.synthetic {
            if plan.target == "space_cursors" { 1 } else { 0 }
        } else {
            source.counts[&plan.source]
        };
        let target = count_target_space(connection, &plan.target, source.id).await?;
        let is_rebuilt_projection = V37_TABLES.contains(&plan.target.as_str())
            || V38_PROJECTION_TABLES.contains(&plan.target.as_str());
        let rebuilt_projections = source.rebuild_projections && is_rebuilt_projection;
        let expected = if plan.target == "space_master_keys" {
            match &key_plan.transfer {
                KeyTransfer::Copy { .. } => source_count,
                KeyTransfer::Seal { .. } => 1,
                KeyTransfer::File(_) | KeyTransfer::None => 0,
            }
        } else if plan.target == "space_next_wakeups" {
            i64::from(next_wakeup.is_some())
        } else if rebuilt_projections || (source.rebuild_projections && plan.target == "meta") {
            target
        } else {
            source_count
        };
        require(target == expected, || {
            format!(
                "Space {} table {} row count differs: source {source_count}, target {target}, expected {expected}",
                source.id, plan.target
            )
        })?;
        let (source_checksum, target_checksum) = if is_rebuilt_projection
            || V38_TABLES.contains(&plan.target.as_str())
            || V40_TABLES.contains(&plan.target.as_str())
            || V42_TABLES.contains(&plan.target.as_str())
        {
            let (source_checksum, target_checksum) = if rebuilt_projections {
                (
                    sqlite_v37_checksum(
                        oracle.as_mut().expect("rebuilt projection oracle"),
                        plan,
                        CHECKSUM_BATCH_ROWS,
                    )
                    .await?,
                    postgres_v37_checksum(connection, plan, source.id, CHECKSUM_BATCH_ROWS).await?,
                )
            } else if plan.synthetic {
                let empty = empty_v37_checksum(plan);
                (empty.clone(), empty)
            } else {
                (
                    sqlite_v37_checksum(&mut source_connection, plan, CHECKSUM_BATCH_ROWS).await?,
                    postgres_v37_checksum(connection, plan, source.id, CHECKSUM_BATCH_ROWS).await?,
                )
            };
            require(source_checksum == target_checksum, || {
                format!(
                    "Space {} table {} checksum differs: source {source_checksum}, target {target_checksum}",
                    source.id, plan.target
                )
            })?;
            (Some(source_checksum), Some(target_checksum))
        } else {
            (None, None)
        };
        counts.push(TableVerification {
            table: plan.target.clone(),
            source_count,
            target_count: target,
            source_checksum,
            target_checksum,
        });
    }
    Ok(counts)
}

fn render_space(
    report: &mut String,
    source: &SourceSpace,
    counts: &[TableVerification],
    key_description: &str,
) -> Result<(), MigrationError> {
    writeln!(report, "Space {}:", source.id).ok();
    for verification in counts {
        writeln!(
            report,
            "  {}: {} -> {}",
            verification.table, verification.source_count, verification.target_count
        )
        .ok();
        if let (Some(source_checksum), Some(target_checksum)) =
            (&verification.source_checksum, &verification.target_checksum)
        {
            writeln!(
                report,
                "    checksum: {source_checksum} -> {target_checksum}"
            )
            .ok();
        }
    }
    writeln!(
        report,
        "  max(seq): {} -> {}",
        source.max_seq.as_i64(),
        source.max_seq.as_i64()
    )
    .ok();
    writeln!(
        report,
        "  projection: match (users={}, bots={}, messages={})",
        source.state.users.len(),
        source.state.bots.len(),
        source.state.messages.len()
    )
    .ok();
    writeln!(report, "  master key: {key_description}").ok();
    writeln!(report, "  space_next_wakeups: derived from replayed State").ok();
    for table in SPACE_SKIPPED_TABLES {
        let count = source.counts.get(table).copied().unwrap_or(0);
        let reason = if RETIRED_V39_TABLES.contains(&table) {
            "retired Space identity table"
        } else {
            "rebuilt or created at runtime"
        };
        writeln!(report, "  {table}: skipped ({count} source rows; {reason})").ok();
    }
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
        writeln!(report, "Space {}:", space.id).ok();
        for table in SPACE_SOURCE_TABLES {
            writeln!(
                report,
                "  {table}: {} -> -",
                space.counts.get(table).copied().unwrap_or(0)
            )
            .ok();
        }
        for table in V37_TABLES {
            writeln!(
                report,
                "  {table}: {} -> -",
                space.counts.get(table).copied().unwrap_or(0)
            )
            .ok();
        }
        for table in V38_TABLES {
            writeln!(
                report,
                "  {table}: {} -> -",
                space.counts.get(table).copied().unwrap_or(0)
            )
            .ok();
        }
        for table in V38_PROJECTION_TABLES {
            writeln!(
                report,
                "  {table}: {} -> -",
                space.counts.get(table).copied().unwrap_or(0)
            )
            .ok();
        }
        for table in V40_TABLES {
            writeln!(
                report,
                "  {table}: {} -> -",
                space.counts.get(table).copied().unwrap_or(0)
            )
            .ok();
        }
        for table in V42_TABLES {
            writeln!(
                report,
                "  {table}: {} -> -",
                space.counts.get(table).copied().unwrap_or(0)
            )
            .ok();
        }
        writeln!(report, "  space_cursors: 1 -> -").ok();
        writeln!(report, "  space_next_wakeups: derived -> -").ok();
        writeln!(report, "  max(seq): {} -> -", space.max_seq.as_i64()).ok();
        writeln!(
            report,
            "  source projection: valid (users={}, bots={}, messages={})",
            space.state.users.len(),
            space.state.bots.len(),
            space.state.messages.len()
        )
        .ok();
        for table in SPACE_SKIPPED_TABLES {
            writeln!(
                report,
                "  {table}: skipped ({} source rows)",
                space.counts.get(table).copied().unwrap_or(0)
            )
            .ok();
        }
        writeln!(report).ok();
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

enum KeyTransfer {
    Copy {
        ciphertext: Vec<u8>,
        created_at: i64,
        kek_version: i64,
    },
    Seal {
        ciphertext: Vec<u8>,
        created_at: i64,
    },
    File([u8; 32]),
    None,
}

struct KeyPlan {
    transfer: KeyTransfer,
    description: String,
}

async fn master_key_plan(
    source: &SourceSpace,
    config: &MigrationConfig,
    connection: &mut SqliteConnection,
) -> Result<KeyPlan, MigrationError> {
    let home = Home::resolve(&source.root)?;
    let key_path = home.root().join("secrets").join("master.key");
    if path_present(&key_path)? {
        require(fs::symlink_metadata(&key_path)?.is_file(), || {
            "secrets/master.key is not a regular file".to_owned()
        })?;
    }
    let row: Option<(String, Vec<u8>, i64, i64)> = sqlx::query_as(
        "SELECT space_id, ciphertext, created_at, kek_version FROM space_master_keys",
    )
    .fetch_optional(&mut *connection)
    .await?;
    if let Some((stored_scope, ciphertext, created_at, kek_version)) = row {
        require(stored_scope == source.id.to_string(), || {
            "space_master_keys belongs to a different Space identity".to_owned()
        })?;
        require(kek_version == 1, || {
            "unsupported master-key kek_version".to_owned()
        })?;
        let source_kek = config.source_kek_bytes.ok_or_else(|| {
            invalid(format!(
                "Space {} has a KEK-sealed master key; set NEHA_SOURCE_KEK or NEHA_SOURCE_KEK_FILE (or use the same NEHA_KEK as the target)",
                source.id
            ))
        })?;
        let master_key = kek::open_master_key(&source_kek, &source.id.to_string(), &ciphertext)?;
        if let Some(target_kek) = config.target_kek_bytes {
            if source_kek == target_kek {
                return Ok(KeyPlan {
                    transfer: KeyTransfer::Copy {
                        ciphertext,
                        created_at,
                        kek_version,
                    },
                    description: "KEK envelope -> same KEK (ciphertext copied)".to_owned(),
                });
            }
            let sealed = kek::seal_master_key(&target_kek, &source.id.to_string(), &master_key)?;
            return Ok(KeyPlan {
                transfer: KeyTransfer::Seal {
                    ciphertext: sealed,
                    created_at,
                },
                description: "KEK envelope -> target KEK (resealed with the same AAD)".to_owned(),
            });
        }
        return Ok(KeyPlan {
            transfer: KeyTransfer::File(master_key),
            description: "KEK envelope -> 0600 secrets/master.key".to_owned(),
        });
    }

    let existing = secrets::existing_master_key(&home)?;
    if let Some(master_key) = existing {
        if let Some(target_kek) = config.target_kek_bytes {
            let ciphertext =
                kek::seal_master_key(&target_kek, &source.id.to_string(), &master_key)?;
            return Ok(KeyPlan {
                transfer: KeyTransfer::Seal {
                    ciphertext,
                    created_at: Timestamp::now().as_microseconds(),
                },
                description: "file master key -> target KEK (sealed)".to_owned(),
            });
        }
        return Ok(KeyPlan {
            transfer: KeyTransfer::File(master_key),
            description: "file master key -> 0600 secrets/master.key".to_owned(),
        });
    }

    let encrypted: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM vault_values) + (SELECT COUNT(*) FROM space_secrets)",
    )
    .fetch_one(&mut *connection)
    .await?;
    require(encrypted == 0, || {
        format!(
            "Space {} has encrypted rows but no master key; restore the original key before migrating",
            source.id
        )
    })?;
    Ok(KeyPlan {
        transfer: KeyTransfer::None,
        description: "no existing master key; target initializes one on first use".to_owned(),
    })
}

async fn insert_master_key(
    target: &mut PgConnection,
    space: Id,
    plan: &KeyPlan,
) -> Result<(), MigrationError> {
    let (ciphertext, created_at, kek_version) = match &plan.transfer {
        KeyTransfer::Copy {
            ciphertext,
            created_at,
            kek_version,
        } => (ciphertext, *created_at, *kek_version),
        KeyTransfer::Seal {
            ciphertext,
            created_at,
        } => (ciphertext, *created_at, 1),
        KeyTransfer::File(_) | KeyTransfer::None => return Ok(()),
    };
    sqlx::query(
        "INSERT INTO space_master_keys (space_id, ciphertext, created_at, kek_version) \
         VALUES ($1::uuid, $2, $3, $4)",
    )
    .bind(*space.as_uuid())
    .bind(ciphertext.as_slice())
    .bind(created_at)
    .bind(kek_version)
    .execute(&mut *target)
    .await?;
    Ok(())
}

struct KeyFileGuard {
    path: PathBuf,
    keep: bool,
}

struct SpaceIdFileGuard {
    path: PathBuf,
    keep: bool,
}

impl SpaceIdFileGuard {
    fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for SpaceIdFileGuard {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn prepare_space_id_file(
    home: &Home,
    space: Id,
    write: bool,
) -> Result<Option<SpaceIdFileGuard>, MigrationError> {
    let directory = home.root().join("state");
    let path = directory.join("postgres-space-id");
    let expected = format!("{space}\n");
    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            require(
                metadata.is_file() && !metadata.file_type().is_symlink(),
                || "state/postgres-space-id is not a regular file".to_owned(),
            )?;
            let existing = fs::read_to_string(&path)?;
            require(existing.trim() == space.to_string(), || {
                "state/postgres-space-id differs from the source Space identity".to_owned()
            })?;
            return Ok(None);
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    if !write {
        return Ok(None);
    }
    if !path_present(&directory)? {
        fs::create_dir_all(&directory)?;
    }
    require(fs::symlink_metadata(&directory)?.is_dir(), || {
        "state is not a real directory".to_owned()
    })?;
    static NEXT_FILE: AtomicU64 = AtomicU64::new(0);
    let temporary = directory.join(format!(
        ".postgres-space-id.{}.{}",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let result = (|| -> Result<(), MigrationError> {
        let mut file = options.open(&temporary)?;
        file.write_all(expected.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result?;
    Ok(Some(SpaceIdFileGuard { path, keep: false }))
}

impl KeyFileGuard {
    fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for KeyFileGuard {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn prepare_key_file(
    home: &Home,
    key: [u8; 32],
    write: bool,
) -> Result<Option<KeyFileGuard>, MigrationError> {
    let directory = home.root().join("secrets");
    let path = directory.join("master.key");
    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            require(
                metadata.is_file() && !metadata.file_type().is_symlink(),
                || "secrets/master.key is not a regular file".to_owned(),
            )?;
            let existing = fs::read(&path)?;
            require(existing == key, || {
                "secrets/master.key differs from the source master key".to_owned()
            })?;
            #[cfg(unix)]
            if write {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            }
            return Ok(None);
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    if !write {
        return Ok(None);
    }
    if !path_present(&directory)? {
        fs::create_dir_all(&directory)?;
    }
    require(fs::symlink_metadata(&directory)?.is_dir(), || {
        "secrets is not a real directory".to_owned()
    })?;
    static NEXT_FILE: AtomicU64 = AtomicU64::new(0);
    let temporary = directory.join(format!(
        ".master.key.{}.{}",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let result = (|| -> Result<(), MigrationError> {
        let mut file = options.open(&temporary)?;
        file.write_all(&key)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result?;
    Ok(Some(KeyFileGuard { path, keep: false }))
}

fn secure_existing_master_key(home: &Home, write: bool) -> Result<(), MigrationError> {
    let path = home.root().join("secrets").join("master.key");
    if !path_present(&path)? {
        return Ok(());
    }
    require(fs::symlink_metadata(&path)?.is_file(), || {
        "secrets/master.key is not a regular file".to_owned()
    })?;
    #[cfg(unix)]
    if write {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = write;
    Ok(())
}

fn path_present(path: &Path) -> Result<bool, MigrationError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn regular_file(path: &Path) -> Result<bool, MigrationError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.is_file() && !metadata.file_type().is_symlink()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn quote_ident(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

fn parse_id(text: &str) -> Result<Id, MigrationError> {
    text.parse()
        .map_err(|error| invalid(format!("invalid Space identifier {text}: {error}")))
}

fn invalid(message: impl Into<String>) -> MigrationError {
    MigrationError::Invalid(message.into())
}

fn require(condition: bool, message: impl FnOnce() -> String) -> Result<(), MigrationError> {
    if condition {
        Ok(())
    } else {
        Err(invalid(message()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn postgres_v38_initialize_adds_entity_prefix_index_for_migration_targets() {
        let Some(url) = neha_space::postgres::test_database_url() else {
            return;
        };
        let (_pool, schema) = neha_space::postgres::test_pool(&url).await.unwrap();
        let admin = neha_space::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let before: i64 = sqlx::query_scalar("SELECT version FROM neha_schema")
            .fetch_one(&admin)
            .await
            .unwrap();
        sqlx::query("DROP INDEX space_entities_entity_c")
            .execute(&admin)
            .await
            .unwrap();
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT to_regclass('space_entities_entity_c') IS NULL",)
                .fetch_one(&admin)
                .await
                .unwrap()
        );

        neha_space::postgres::initialize(&admin).await.unwrap();
        neha_space::postgres::initialize(&admin).await.unwrap();
        let after: i64 = sqlx::query_scalar("SELECT version FROM neha_schema")
            .fetch_one(&admin)
            .await
            .unwrap();
        assert_eq!(
            after, before,
            "the additive index must not bump the baseline"
        );
        let definition: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'space_entities_entity_c'",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert!(definition.contains("COLLATE \"C\""), "{definition}");

        // An already expanded N-2 Space keeps its tables but may predate
        // the additive index. Startup must repair it on the owner connection
        // without bumping either baseline.
        let baseline = SCHEMA_VERSION - 2;
        sqlx::query("DROP INDEX space_entities_entity_c")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(baseline)
            .execute(&admin)
            .await
            .unwrap();
        neha_space::postgres::initialize(&admin).await.unwrap();
        let expanded_version: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&admin)
                .await
                .unwrap();
        assert_eq!(expanded_version, (baseline, baseline));
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT to_regclass('space_entities_entity_c') IS NOT NULL",
            )
            .fetch_one(&admin)
            .await
            .unwrap()
        );
        admin.close().await;
    }

    #[tokio::test]
    async fn streamed_checksum_matches_one_batch() {
        let mut connection = SqliteConnection::connect(":memory:").await.unwrap();
        sqlx::query(
            "CREATE TABLE space_entities (\
             kind TEXT NOT NULL, entity_id TEXT NOT NULL, dto_version INTEGER NOT NULL, \
             data_json TEXT NOT NULL, updated_seq BIGINT NOT NULL, \
             PRIMARY KEY (kind, entity_id))",
        )
        .execute(&mut connection)
        .await
        .unwrap();
        sqlx::query(
            "WITH RECURSIVE seq(n) AS (\
             VALUES(0) UNION ALL SELECT n + 1 FROM seq WHERE n < 1000) \
             INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
             SELECT 'user', printf('user-%03d', n), 1, '{}', n FROM seq",
        )
        .execute(&mut connection)
        .await
        .unwrap();
        let plan = TablePlan {
            source: "space_entities".to_owned(),
            target: "space_entities".to_owned(),
            columns: vec![
                TargetColumn {
                    name: "kind".to_owned(),
                    data_type: "text".to_owned(),
                },
                TargetColumn {
                    name: "entity_id".to_owned(),
                    data_type: "text".to_owned(),
                },
                TargetColumn {
                    name: "dto_version".to_owned(),
                    data_type: "integer".to_owned(),
                },
                TargetColumn {
                    name: "data_json".to_owned(),
                    data_type: "text".to_owned(),
                },
                TargetColumn {
                    name: "updated_seq".to_owned(),
                    data_type: "bigint".to_owned(),
                },
            ],
            space: true,
            synthetic: false,
        };
        let streamed = sqlite_v37_checksum(&mut connection, &plan, 2)
            .await
            .unwrap();
        let one_batch = sqlite_v37_checksum(&mut connection, &plan, 10_000)
            .await
            .unwrap();
        assert_eq!(streamed, one_batch);
    }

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
