//! Offline logical migration of Space SQLite databases into PostgreSQL.
//!
//! This module owns Space-side home locking, master-key planning and sidecar
//! files, and report rendering. The SQLite/PostgreSQL source loading, table
//! plans, copying, checksums, verification, backfills, and cleanup live in
//! `neha_record_sql::migration`; Control Plane Host table migration and
//! multi-Space orchestration live in `neha-deployment`.

use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;

use neha::id::Id;
use neha::time::Timestamp;
use neha_record_sql::db::{PgConnection, PgPool};
use thiserror::Error;

use crate::config::WorkspaceArchivePolicy;
use crate::home::{DATABASE_FILE, Home, HomeLock, HomeLockError};
use crate::secrets::{self, SecretsError};
use neha_crypto::kek;
use neha_record_sql::migration::{
    MasterKeyWrite, MigrationSqlError, SpaceSource, SpaceTarget, TablePlan, TableVerification,
};
use neha_record_sql::postgres::PostgresError;
use neha_record_sql::schema::{RETIRED_V39_TABLES, SchemaError};
use neha_record_sql::store::StoreError;

pub use neha_record_sql::migration::{
    SPACE_SKIPPED_TABLES, SpaceSource as SourceSpace, optional_source_tables,
    required_source_tables,
};
pub use neha_record_sql::migration::{TargetColumn, quote_ident};

/// An offline migration failed or found inconsistent data.
#[derive(Debug, Error)]
pub enum MigrationError {
    /// The source, target, or command options are invalid.
    #[error("{0}")]
    Invalid(String),
    /// A database operation failed.
    #[error("database error: {0}")]
    Database(String),
    /// A PostgreSQL pool or schema operation failed.
    #[error("{0}")]
    Postgres(#[from] PostgresError),
    /// A source Home could not be used.
    #[error("{0}")]
    Home(#[from] crate::home::HomeError),
    /// A filesystem operation failed.
    #[error("{0}")]
    Io(#[from] io::Error),
    /// A source record could not be read.
    #[error("{0}")]
    Store(#[from] StoreError),
    /// A master key could not be read or sealed.
    #[error("{0}")]
    Secrets(#[from] SecretsError),
    /// A PostgreSQL baseline schema is incompatible.
    #[error("{0}")]
    Schema(#[from] SchemaError),
    /// A deployment key could not be loaded.
    #[error("{0}")]
    Kek(#[from] kek::KekError),
}

impl From<MigrationSqlError> for MigrationError {
    fn from(error: MigrationSqlError) -> Self {
        match error {
            MigrationSqlError::Invalid(message) => Self::Invalid(message),
            MigrationSqlError::Database(message) => Self::Database(message),
            MigrationSqlError::Store(error) => Self::Store(error),
            MigrationSqlError::Postgres(error) => Self::Postgres(error),
            MigrationSqlError::Schema(error) => Self::Schema(error),
        }
    }
}

/// The completed migration and verification report.
pub struct MigrationReport {
    text: String,
}

impl MigrationReport {
    /// Wraps a rendered migration report.
    pub fn new(text: String) -> Self {
        Self { text }
    }
}

impl std::fmt::Display for MigrationReport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.text)
    }
}

/// RAII guard holding every source Space's `HomeLock` during migration.
pub struct SpaceLocks {
    _locks: Vec<HomeLock>,
}

/// Acquires `HomeLock` on every source Space root before any SQLite connection opens.
pub fn lock_space_roots(roots: &[PathBuf]) -> Result<SpaceLocks, MigrationError> {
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
    Ok(SpaceLocks { _locks: locks })
}

/// Source and target KEK bytes for master-key migration.
pub struct SpaceKeyConfig {
    pub source_kek_bytes: Option<[u8; 32]>,
    pub target_kek_bytes: Option<[u8; 32]>,
}

/// Per-Space migration options.
pub struct SpaceMigrationOptions {
    pub resume: bool,
    pub persist_space_id: bool,
    pub archive_policy: WorkspaceArchivePolicy,
}

/// Validates that the source Space's database file exists at `root/db/space.db`.
pub fn require_source_database_present(root: &Path) -> Result<(), MigrationError> {
    let database = root.join("db").join(DATABASE_FILE);
    require(regular_file(&database)?, || {
        format!("source Space database is missing: {}", database.display())
    })
}

/// Loads one stopped source Space from its home root.
pub async fn load_space_source(
    root: &Path,
    expected: Option<Id>,
) -> Result<SpaceSource, MigrationError> {
    require_source_database_present(root)?;
    let database = root.join("db").join(DATABASE_FILE);
    Ok(SpaceSource::load(&database, expected).await?)
}

/// Validates master-key availability and sidecar paths without writing files.
pub async fn validate_space_keys(
    source: &SpaceSource,
    keys: &SpaceKeyConfig,
    persist_space_id: bool,
) -> Result<(), MigrationError> {
    let key_plan = master_key_plan(source, keys).await?;
    let home = Home::resolve(source.root())?;
    if persist_space_id {
        prepare_space_id_file(&home, source.id(), false)?;
    }
    if let KeyTransfer::File(key) = &key_plan.transfer {
        prepare_key_file(&home, *key, false)?;
    }
    Ok(())
}

/// Renders source counts for dry-run reporting.
pub fn render_space_source_only(source: &SpaceSource, report: &mut String) {
    writeln!(report, "Space {}:", source.id()).ok();
    for table in required_source_tables() {
        writeln!(
            report,
            "  {table}: {} -> -",
            source.counts().get(table).copied().unwrap_or(0)
        )
        .ok();
    }
    for table in optional_source_tables() {
        writeln!(
            report,
            "  {table}: {} -> -",
            source.counts().get(table).copied().unwrap_or(0)
        )
        .ok();
    }
    writeln!(report, "  space_cursors: 1 -> -").ok();
    writeln!(report, "  space_next_wakeups: derived -> -").ok();
    writeln!(report, "  max(seq): {} -> -", source.max_seq().as_i64()).ok();
    let (users, bots, messages) = source.summary_counts();
    writeln!(
        report,
        "  source projection: valid (users={users}, bots={bots}, messages={messages})",
    )
    .ok();
    for table in SPACE_SKIPPED_TABLES {
        writeln!(
            report,
            "  {table}: skipped ({} source rows)",
            source.counts().get(table).copied().unwrap_or(0)
        )
        .ok();
    }
    writeln!(report).ok();
}

/// Migrates one stopped Space into PostgreSQL and verifies it.
#[allow(clippy::too_many_arguments)]
pub async fn migrate_space(
    source: &SpaceSource,
    plans: &[TablePlan],
    owner: &PgPool,
    runtime: &PgPool,
    keys: &SpaceKeyConfig,
    space_min_reader_version: i64,
    options: SpaceMigrationOptions,
    report: &mut String,
) -> Result<(), MigrationError> {
    let archive_policy = options.archive_policy;
    source.validate_plans(plans)?;
    let key_plan = master_key_plan(source, keys).await?;
    let home = Home::resolve(source.root())?;
    secure_existing_master_key(&home, true)?;
    let mut space_id_file = if options.persist_space_id {
        prepare_space_id_file(&home, source.id(), true)?
    } else {
        None
    };
    let mut key_file = match &key_plan.transfer {
        KeyTransfer::File(key) => prepare_key_file(&home, *key, true)?,
        _ => None,
    };
    let counts = neha_record_sql::migration::migrate_space_tables(
        source,
        plans,
        SpaceTarget {
            owner,
            runtime,
            master_key: key_plan.write(),
            space_min_reader_version,
            resume: options.resume,
            archive_policy,
        },
    )
    .await?;
    if let Some(guard) = &mut key_file {
        guard.keep();
    }
    if let Some(guard) = &mut space_id_file {
        guard.keep();
    }
    render_space(report, source, &counts, &key_plan.description)?;
    Ok(())
}

/// Verifies one Space read-only during `--dry-run`.
pub async fn verify_space_read_only(
    source: &SpaceSource,
    plans: &[TablePlan],
    keys: &SpaceKeyConfig,
    persist_space_id: bool,
    archive_policy: WorkspaceArchivePolicy,
    connection: &mut PgConnection,
    report: &mut String,
) -> Result<(), MigrationError> {
    source.validate_plans(plans)?;
    let key_plan = master_key_plan(source, keys).await?;
    let home = Home::resolve(source.root())?;
    if persist_space_id {
        prepare_space_id_file(&home, source.id(), false)?;
    }
    if let KeyTransfer::File(key) = &key_plan.transfer {
        // A dry run may report a planned 0600 write, but it never creates it.
        prepare_key_file(&home, *key, false)?;
    }
    let counts = neha_record_sql::migration::verify_space_target(
        source,
        plans,
        key_plan.expected_master_key_rows(),
        archive_policy,
        connection,
    )
    .await?;
    render_space(report, source, &counts, &key_plan.description)?;
    Ok(())
}

fn render_space(
    report: &mut String,
    source: &SpaceSource,
    counts: &[TableVerification],
    key_description: &str,
) -> Result<(), MigrationError> {
    writeln!(report, "Space {}:", source.id()).ok();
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
        source.max_seq().as_i64(),
        source.max_seq().as_i64()
    )
    .ok();
    let (users, bots, messages) = source.summary_counts();
    writeln!(
        report,
        "  projection: match (users={users}, bots={bots}, messages={messages})",
    )
    .ok();
    writeln!(report, "  master key: {key_description}").ok();
    writeln!(
        report,
        "  space_next_wakeups: derived from replayed State and archive ledger"
    )
    .ok();
    for table in SPACE_SKIPPED_TABLES {
        let count = source.counts().get(table).copied().unwrap_or(0);
        let reason = if RETIRED_V39_TABLES.contains(&table) {
            "retired Space identity table"
        } else if matches!(table, "proj_message_cursors" | "space_entities") {
            "retired legacy Space table"
        } else {
            "rebuilt or created at runtime"
        };
        writeln!(report, "  {table}: skipped ({count} source rows; {reason})").ok();
    }
    writeln!(report).ok();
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

impl KeyPlan {
    fn write(&self) -> Option<MasterKeyWrite> {
        match &self.transfer {
            KeyTransfer::Copy {
                ciphertext,
                created_at,
                kek_version,
            } => Some(MasterKeyWrite {
                ciphertext: ciphertext.clone(),
                created_at: *created_at,
                kek_version: *kek_version,
            }),
            KeyTransfer::Seal {
                ciphertext,
                created_at,
            } => Some(MasterKeyWrite {
                ciphertext: ciphertext.clone(),
                created_at: *created_at,
                kek_version: 1,
            }),
            KeyTransfer::File(_) | KeyTransfer::None => None,
        }
    }

    fn expected_master_key_rows(&self) -> i64 {
        match self.transfer {
            KeyTransfer::Copy { .. } | KeyTransfer::Seal { .. } => 1,
            KeyTransfer::File(_) | KeyTransfer::None => 0,
        }
    }
}

async fn master_key_plan(
    source: &SpaceSource,
    config: &SpaceKeyConfig,
) -> Result<KeyPlan, MigrationError> {
    let home = Home::resolve(source.root())?;
    let key_path = home.root().join("secrets").join("master.key");
    if path_present(&key_path)? {
        require(fs::symlink_metadata(&key_path)?.is_file(), || {
            "secrets/master.key is not a regular file".to_owned()
        })?;
    }
    if let Some(row) = source.read_master_key_row().await? {
        require(row.space_id == source.id().to_string(), || {
            "space_master_keys belongs to a different Space identity".to_owned()
        })?;
        require(row.kek_version == 1, || {
            "unsupported master-key kek_version".to_owned()
        })?;
        let source_kek = config.source_kek_bytes.ok_or_else(|| {
            invalid(format!(
                "Space {} has a KEK-sealed master key; set NEHA_SOURCE_KEK or NEHA_SOURCE_KEK_FILE (or use the same NEHA_KEK as the target)",
                source.id()
            ))
        })?;
        let master_key =
            kek::open_master_key(&source_kek, &source.id().to_string(), &row.ciphertext)?;
        if let Some(target_kek) = config.target_kek_bytes {
            if source_kek == target_kek {
                return Ok(KeyPlan {
                    transfer: KeyTransfer::Copy {
                        ciphertext: row.ciphertext,
                        created_at: row.created_at,
                        kek_version: row.kek_version,
                    },
                    description: "KEK envelope -> same KEK (ciphertext copied)".to_owned(),
                });
            }
            let sealed = kek::seal_master_key(&target_kek, &source.id().to_string(), &master_key)?;
            return Ok(KeyPlan {
                transfer: KeyTransfer::Seal {
                    ciphertext: sealed,
                    created_at: row.created_at,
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
                kek::seal_master_key(&target_kek, &source.id().to_string(), &master_key)?;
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

    let encrypted = source.count_encrypted_rows().await?;
    require(encrypted == 0, || {
        format!(
            "Space {} has encrypted rows but no master key; restore the original key before migrating",
            source.id()
        )
    })?;
    Ok(KeyPlan {
        transfer: KeyTransfer::None,
        description: "no existing master key; target initializes one on first use".to_owned(),
    })
}

/// Removes a freshly written sidecar file unless the migration commits.
struct RollbackFileGuard {
    path: PathBuf,
    keep: bool,
}

impl RollbackFileGuard {
    fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for RollbackFileGuard {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Atomically writes one 0600 sidecar file and guards it for rollback.
fn write_private_file(
    directory: &Path,
    file_name: &str,
    contents: &[u8],
    label: &str,
) -> Result<RollbackFileGuard, MigrationError> {
    if !path_present(directory)? {
        fs::create_dir_all(directory)?;
    }
    require(fs::symlink_metadata(directory)?.is_dir(), || {
        format!("{label} is not a real directory")
    })?;
    static NEXT_FILE: AtomicU64 = AtomicU64::new(0);
    let temporary = directory.join(format!(
        ".{file_name}.{}.{}",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let result = (|| -> Result<(), MigrationError> {
        let mut file = options.open(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, directory.join(file_name))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result?;
    Ok(RollbackFileGuard {
        path: directory.join(file_name),
        keep: false,
    })
}

fn prepare_space_id_file(
    home: &Home,
    space: Id,
    write: bool,
) -> Result<Option<RollbackFileGuard>, MigrationError> {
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
    Ok(Some(write_private_file(
        &directory,
        "postgres-space-id",
        expected.as_bytes(),
        "state",
    )?))
}

fn prepare_key_file(
    home: &Home,
    key: [u8; 32],
    write: bool,
) -> Result<Option<RollbackFileGuard>, MigrationError> {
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
    Ok(Some(write_private_file(
        &directory,
        "master.key",
        &key,
        "secrets",
    )?))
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

pub fn path_present(path: &Path) -> Result<bool, MigrationError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub fn regular_file(path: &Path) -> Result<bool, MigrationError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.is_file() && !metadata.file_type().is_symlink()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub fn parse_id(text: &str) -> Result<Id, MigrationError> {
    text.parse()
        .map_err(|error| invalid(format!("invalid Space identifier {text}: {error}")))
}

pub fn invalid(message: impl Into<String>) -> MigrationError {
    MigrationError::Invalid(message.into())
}

pub fn require(condition: bool, message: impl FnOnce() -> String) -> Result<(), MigrationError> {
    if condition {
        Ok(())
    } else {
        Err(invalid(message()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha_record_sql::schema::{SCHEMA_VERSION, V52_TABLES};
    use sqlx::{Connection as _, SqliteConnection};

    /// Rewinds a fresh current SQLite database to an authentic schema 85
    /// source by removing the additive schema 86 MCP OAuth client column and
    /// schema 87 work progress columns (the supported source floor is the
    /// previous-but-one schema; older ones are refused).
    const REWIND_TO_SCHEMA_85: [&str; 8] = [
        "ALTER TABLE mcps DROP COLUMN user_oauth_clients_json",
        "ALTER TABLE threads DROP COLUMN plan_json",
        "ALTER TABLE threads DROP COLUMN plan_updated_at",
        "ALTER TABLE threads DROP COLUMN plan_updated_by",
        "ALTER TABLE chats DROP COLUMN work_plan_json",
        "ALTER TABLE chats DROP COLUMN work_plan_updated_at",
        "PRAGMA user_version = 85",
        "UPDATE meta SET value = '85' WHERE key = 'min_reader_version'",
    ];

    fn assert_v85_source(source: &SpaceSource) {
        assert_eq!(source.schema_version(), 85);
        assert!(source.can_copy_v63());
        assert!(source.can_copy_v64());
        assert!(source.can_copy_v65());
        assert!(source.can_copy_v69());
        assert!(source.can_copy_v70());
        assert!(source.can_copy_v74());
        assert!(source.can_copy_v76());
        assert!(source.can_copy_v77());
        assert!(source.can_copy_v78());
        assert!(source.can_copy_v83());
        let columns = source.columns();
        for table in ["p2p_peers", "bot_template_links", "run_steers"] {
            assert!(columns.contains_key(table), "missing {table}");
        }
        assert!(
            columns.contains_key("deferred_wakes"),
            "schema 85 carries deferred_wakes"
        );
        for (table, column) in [
            ("runs", "finished_at"),
            ("runs", "usage_web_search_requests"),
            ("bots", "starter_prompts_json"),
            ("computers", "update_policy"),
            ("background_processes", "origin_run_id"),
            ("tasks", "state_reason"),
            ("tasks", "state_history_json"),
        ] {
            assert!(columns[table].contains(column), "missing {table}.{column}");
        }
        assert!(columns["commands"].contains("actor_id"));
        assert!(columns["computer_workspace_archives"].contains("multipart_upload_id"));
        assert!(
            columns
                .get("space_settings")
                .is_some_and(|cols| cols.contains("limits_json")),
            "schema 85 space_settings carries the limits_json column"
        );
        assert!(
            columns
                .get("tasks")
                .is_some_and(|cols| cols.contains("state_reason")
                    && cols.contains("state_history_json")
                    && cols.contains("archived_at")
                    && cols.contains("state_changed_at")),
            "schema 85 tasks carry the state and archive columns"
        );
        assert!(
            columns
                .get("computers")
                .is_some_and(|cols| cols.contains("app_grants_json")
                    && cols.contains("require_foreground_consent")),
            "schema 85 computers carry the application policy columns"
        );
        assert!(
            columns
                .get("threads")
                .is_some_and(|cols| cols.contains("archived_at")
                    && !cols.contains("plan_json")
                    && !cols.contains("plan_updated_at")
                    && !cols.contains("plan_updated_by")),
            "schema 85 threads carry the archive column but predate the schema 87 work progress columns"
        );
        assert!(
            columns
                .get("chats")
                .is_some_and(|cols| !cols.contains("work_plan_json")
                    && !cols.contains("work_plan_updated_at")),
            "schema 85 chats predate the schema 87 work progress columns"
        );
        assert!(
            columns
                .get("mcps")
                .is_some_and(|cols| !cols.contains("user_oauth_clients_json")),
            "schema 85 mcps predate the schema 86 personal OAuth client column"
        );
    }

    #[tokio::test]
    async fn pruned_source_lacking_projection_tables_is_refused_with_upgrade_message() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = neha_record_sql::store::Store::open(&home).await.unwrap();
        let owner = Id::new();
        let second = Id::new();
        for (i, user) in [(1, owner), (2, second)] {
            store
                .append(neha_record_sql::store::AppendRequest::new(
                    Id::new(),
                    format!("pruned-v52:{i}"),
                    vec![neha::record::EventDraft::new(
                        neha::record::EventKind::UserJoined,
                        neha::record::Author::User(user),
                        serde_json::json!({"display_name": format!("User {i}"), "is_admin": i == 1}),
                    )],
                ))
                .await
                .unwrap();
        }
        store.close().await.unwrap();

        let db_path = dir.path().join("db").join(DATABASE_FILE);
        let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        sqlx::query("ALTER TABLE space_settings DROP COLUMN limits_json")
            .execute(&mut conn)
            .await
            .unwrap();
        for table in V52_TABLES.iter().rev() {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
                .execute(&mut conn)
                .await
                .unwrap();
        }
        let prev_version = SCHEMA_VERSION - 1;
        for sql in [
            "DELETE FROM events WHERE seq <= 1".to_owned(),
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('floor_seq', '1')".to_owned(),
            "ALTER TABLE computer_workspace_archives DROP COLUMN multipart_upload_id".to_owned(),
            format!("PRAGMA user_version = {prev_version}"),
            format!("UPDATE meta SET value = '{prev_version}' WHERE key = 'min_reader_version'"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&mut conn)
                .await
                .unwrap();
        }
        conn.close().await.unwrap();

        let error = load_space_source(dir.path(), None)
            .await
            .err()
            .expect("pruned source lacking canonical tables must be refused");
        let message = error.to_string();
        assert!(
            message.contains("restore the Space from a backup")
                && message.contains("previous release"),
            "pruned source must fail with an actionable recovery message: {message}"
        );
    }

    #[tokio::test]
    async fn offline_source_floor_accepts_certified_data_but_refuses_missing_public_links() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = neha_record_sql::store::Store::open(&home).await.unwrap();
        let projected = neha_record_sql::store::ProjectedStore::open_with_clock(
            store.backend(),
            std::sync::Arc::new(neha_record_sql::store::SystemClock),
        )
        .await
        .unwrap();
        let owner = Id::new();
        projected
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "v65-source-boundary".to_owned(),
                vec![neha::record::EventDraft::new(
                    neha::record::EventKind::UserJoined,
                    neha::record::Author::User(owner),
                    serde_json::json!({"display_name": "Owner", "is_admin": true}),
                )],
            ))
            .await
            .unwrap();
        drop(projected);
        store.close().await.unwrap();

        let db_path = dir.path().join("db").join(DATABASE_FILE);
        for version in 68..SCHEMA_VERSION - 2 {
            let expected = format!("schema version {version}");
            let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
                .await
                .unwrap();
            for sql in [
                format!("PRAGMA user_version = {version}"),
                format!("UPDATE meta SET value = '{version}' WHERE key = 'min_reader_version'"),
            ] {
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .execute(&mut conn)
                    .await
                    .unwrap();
            }
            conn.close().await.unwrap();
            let refused = match load_space_source(dir.path(), None).await {
                Ok(_) => panic!("a schema {version} source must be refused"),
                Err(error) => error.to_string(),
            };
            assert!(refused.contains(&expected), "unexpected refusal: {refused}");
        }

        // A certified N-2 schema 85 source still loads without rebuilding.
        let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        for sql in REWIND_TO_SCHEMA_85 {
            sqlx::query(sql).execute(&mut conn).await.unwrap();
        }
        conn.close().await.unwrap();

        let source = load_space_source(dir.path(), None)
            .await
            .expect("a certified N-2 schema 85 source loads");
        assert_v85_source(&source);

        // Removing a required projection must still fail closed.
        let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        sqlx::query("DROP TABLE page_public_links")
            .execute(&mut conn)
            .await
            .unwrap();
        conn.close().await.unwrap();

        let error = load_space_source(dir.path(), None)
            .await
            .err()
            .expect("a schema 85 source missing page_public_links must be refused");
        let message = error.to_string();
        assert!(
            message.contains("page_public_links") && message.contains("previous release"),
            "unexpected refusal: {message}"
        );
    }

    #[tokio::test]
    async fn previous_source_carries_older_columns_without_personal_oauth_clients_or_work_progress()
    {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = neha_record_sql::store::Store::open(&home).await.unwrap();
        let projected = neha_record_sql::store::ProjectedStore::open_with_clock(
            store.backend(),
            std::sync::Arc::new(neha_record_sql::store::SystemClock),
        )
        .await
        .unwrap();
        let owner = Id::new();
        projected
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "v65-optional-columns".to_owned(),
                vec![neha::record::EventDraft::new(
                    neha::record::EventKind::UserJoined,
                    neha::record::Author::User(owner),
                    serde_json::json!({"display_name": "Owner", "is_admin": true}),
                )],
            ))
            .await
            .unwrap();
        drop(projected);
        store.close().await.unwrap();

        let db_path = dir.path().join("db").join(DATABASE_FILE);
        let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        for sql in REWIND_TO_SCHEMA_85 {
            sqlx::query(sql).execute(&mut conn).await.unwrap();
        }
        conn.close().await.unwrap();
        let source = load_space_source(dir.path(), None).await.unwrap();
        assert_eq!(source.schema_version(), 85);
        assert!(source.can_copy_v78());
        assert!(source.can_copy_v83());
        assert!(source.columns()["commands"].contains("actor_id"));
        assert!(
            source.columns()["computer_workspace_archives"].contains("multipart_upload_id"),
            "a schema 85 source carries the Workspace archive multipart upload column"
        );
        assert!(
            source.columns()["space_settings"].contains("limits_json"),
            "a schema 85 source carries the Space limits column"
        );
        assert!(
            source.columns()["computers"].contains("app_grants_json")
                && source.columns()["computers"].contains("require_foreground_consent"),
            "a schema 85 source carries the application policy columns"
        );
        assert!(
            source.columns().contains_key("deferred_wakes"),
            "a schema 85 source carries deferred_wakes"
        );
        assert!(
            source.columns()["tasks"].contains("state_reason")
                && source.columns()["tasks"].contains("state_history_json")
                && source.columns()["tasks"].contains("archived_at")
                && source.columns()["threads"].contains("archived_at"),
            "a schema 85 source carries the Task state and archive columns"
        );
        assert!(
            !source.columns()["threads"].contains("plan_json")
                && !source.columns()["threads"].contains("plan_updated_at")
                && !source.columns()["threads"].contains("plan_updated_by")
                && !source.columns()["chats"].contains("work_plan_json")
                && !source.columns()["chats"].contains("work_plan_updated_at"),
            "a schema 85 source predates the schema 87 work progress columns"
        );
        assert!(
            !source.columns()["mcps"].contains("user_oauth_clients_json"),
            "a schema 85 source predates the schema 86 personal OAuth client column"
        );
    }

    #[tokio::test]
    async fn pruned_v85_source_copies_without_rebuilding() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = neha_record_sql::store::Store::open(&home).await.unwrap();
        let projected = neha_record_sql::store::ProjectedStore::open_with_clock(
            store.backend(),
            std::sync::Arc::new(neha_record_sql::store::SystemClock),
        )
        .await
        .unwrap();
        let first = Id::new();
        let second = Id::new();
        for (index, (user, is_admin)) in [(1, (first, true)), (2, (second, false))] {
            projected
                .append(neha_record_sql::store::AppendRequest::new(
                    Id::new(),
                    format!("pruned-digest-watermarks-optional:{index}"),
                    vec![neha::record::EventDraft::new(
                        neha::record::EventKind::UserJoined,
                        neha::record::Author::User(user),
                        serde_json::json!({
                            "display_name": format!("User {index}"),
                            "is_admin": is_admin,
                        }),
                    )],
                ))
                .await
                .unwrap();
        }
        drop(projected);
        store.close().await.unwrap();

        // A positive floor forbids rebuilding, so trust the certified markers.
        let db_path = dir.path().join("db").join(DATABASE_FILE);
        let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        for sql in REWIND_TO_SCHEMA_85.into_iter().chain([
            "DELETE FROM events WHERE seq <= 1",
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('floor_seq', '1')",
        ]) {
            sqlx::query(sql).execute(&mut conn).await.unwrap();
        }
        conn.close().await.unwrap();

        let source = load_space_source(dir.path(), None)
            .await
            .expect("the pruned source must load without rebuilding");
        assert_v85_source(&source);
    }

    #[tokio::test]
    async fn v85_source_without_additive_indexes_copies_directly() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = neha_record_sql::store::Store::open(&home).await.unwrap();
        let projected = neha_record_sql::store::ProjectedStore::open_with_clock(
            store.backend(),
            std::sync::Arc::new(neha_record_sql::store::SystemClock),
        )
        .await
        .unwrap();
        let owner = Id::new();
        projected
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "v65-index-additive".to_owned(),
                vec![neha::record::EventDraft::new(
                    neha::record::EventKind::UserJoined,
                    neha::record::Author::User(owner),
                    serde_json::json!({"display_name": "Owner", "is_admin": true}),
                )],
            ))
            .await
            .unwrap();
        drop(projected);
        store.close().await.unwrap();

        // The target recreates both indexes; neither is a source trust marker.
        let db_path = dir.path().join("db").join(DATABASE_FILE);
        let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        for sql in REWIND_TO_SCHEMA_85.into_iter().chain([
            "DROP INDEX IF EXISTS runs_active_bot_chat",
            "DROP INDEX runs_queued_at",
        ]) {
            sqlx::query(sql).execute(&mut conn).await.unwrap();
        }
        conn.close().await.unwrap();

        let source = load_space_source(dir.path(), None)
            .await
            .expect("missing indexes do not require a rebuild");
        assert_v85_source(&source);
    }
}
