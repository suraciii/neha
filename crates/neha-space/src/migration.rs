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
use neha_sql::db::{PgConnection, PgPool};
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
    use neha_sql::db::{SqlConnection as _, SqliteConnection};

    /// Rewinds a fresh current SQLite database to an authentic schema 76
    /// source by removing the additive schema 77 and 78 objects (the supported
    /// source floor is the previous-but-one schema; older ones are refused).
    const REWIND_TO_SCHEMA_76: [&str; 8] = [
        "ALTER TABLE commands DROP COLUMN actor_id",
        "DROP TABLE run_steers",
        "ALTER TABLE tasks DROP COLUMN external_taint",
        "ALTER TABLE tasks DROP COLUMN origin_message_id",
        "DROP INDEX runs_queued_at",
        "ALTER TABLE runs DROP COLUMN origin_automation_id",
        "ALTER TABLE runs DROP COLUMN queued_at",
        "ALTER TABLE runs DROP COLUMN locale",
    ];

    /// Restores the markers the previous release's writer would have persisted
    /// before a fixture rewinds its reader gate below schema 78.
    async fn restore_legacy_markers(conn: &mut SqliteConnection) {
        let last_seq: String = sqlx::query_scalar("SELECT value FROM meta WHERE key = 'last_seq'")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO meta (key, value) VALUES \
             ('projection_seq', ?1), \
             ('hot_state_manifest_version', ?2), \
             ('max_authority_kind_version', ?3) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(last_seq)
        .bind(neha_record::projection::HOT_STATE_MANIFEST_VERSION)
        .bind(neha_record::projection::MAX_AUTHORITY_KIND_VERSION.to_string())
        .execute(&mut *conn)
        .await
        .unwrap();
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
            // A schema 77 writer never named a receipt's actor.
            "ALTER TABLE commands DROP COLUMN actor_id".to_owned(),
            format!("PRAGMA user_version = {prev_version}"),
            format!("UPDATE meta SET value = '{prev_version}' WHERE key = 'min_reader_version'"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&mut conn)
                .await
                .unwrap();
        }
        restore_legacy_markers(&mut conn).await;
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
    async fn schema_sixty_eight_and_sixty_nine_sources_are_refused_and_schema_seventy_rebuilds_when_public_links_missing()
     {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = neha_record_sql::store::Store::open(&home).await.unwrap();
        let projected = neha_record_sql::store::ProjectedStore::open(store.backend())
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
        // 1. Schema 68 through 75 sources are older than the supported source
        //    floor (schema 76) and must be refused.
        for (version, expected) in [
            (68_i64, "schema version 68"),
            (69_i64, "schema version 69"),
            (70_i64, "schema version 70"),
            (71_i64, "schema version 71"),
            (72_i64, "schema version 72"),
            (73_i64, "schema version 73"),
            (74_i64, "schema version 74"),
            (75_i64, "schema version 75"),
        ] {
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
            assert!(refused.contains(expected), "unexpected refusal: {refused}");
        }

        // 2. An authentic N-2 schema 76 source (without the schema 77
        //    event-fact columns, run_steers, runs_queued_at, or the schema 78
        //    command actor column) loads cleanly without rebuilding.
        let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        for sql in REWIND_TO_SCHEMA_76.into_iter().chain([
            "PRAGMA user_version = 76",
            "UPDATE meta SET value = '76' WHERE key = 'min_reader_version'",
        ]) {
            sqlx::query(sql).execute(&mut conn).await.unwrap();
        }
        restore_legacy_markers(&mut conn).await;
        conn.close().await.unwrap();

        let source = load_space_source(dir.path(), None)
            .await
            .expect("a certified N-2 schema 76 source loads");
        assert_eq!(source.schema_version(), 76);
        assert!(
            source.can_copy_v74(),
            "a schema 76 source carries read_watermarks"
        );
        assert!(
            source.can_copy_v76(),
            "a schema 76 source carries memory_tombstones"
        );
        assert!(
            !source.can_copy_v77(),
            "a schema 76 source predates run_steers"
        );
        assert!(
            !source.can_copy_v78(),
            "a schema 76 source predates the command actor column"
        );
        assert!(
            source
                .columns()
                .get("background_processes")
                .is_some_and(|cols| cols.contains("origin_run_id")),
            "a schema 76 source carries the background process origin column"
        );
        assert!(
            !source.columns().contains_key("run_steers"),
            "a schema 76 source predates the run_steers table"
        );
        assert!(
            source
                .columns()
                .get("runs")
                .is_some_and(|cols| cols.contains("finished_at")),
            "an older source keeps runs.finished_at"
        );
        assert!(
            source.can_copy_v63(),
            "a schema 76 source carries digest_watermarks"
        );
        assert!(
            source.can_copy_v64(),
            "a schema 76 source carries p2p_peers"
        );
        assert!(
            source.can_copy_v65(),
            "a schema 76 source carries bot_template_links"
        );
        assert!(
            source.can_copy_v69(),
            "a schema 76 source carries the schema 69 usage totals"
        );
        assert!(source.columns().contains_key("p2p_peers"));
        assert!(source.columns().contains_key("bot_template_links"));
        assert!(
            source
                .columns()
                .get("bots")
                .is_some_and(|cols| cols.contains("starter_prompts_json")),
            "a schema 76 source carries bots.starter_prompts_json"
        );
        assert!(
            source
                .columns()
                .get("runs")
                .is_some_and(|cols| cols.contains("usage_web_search_requests")),
            "a schema 76 source carries the schema 66 web-search columns"
        );
        assert!(
            source
                .columns()
                .get("computers")
                .is_some_and(|cols| cols.contains("update_policy")),
            "a schema 76 source carries the schema 68 update policy"
        );
        assert!(
            source.can_copy_v70(),
            "a schema 76 source carries the schema 70 reservation table"
        );

        // 3. A schema 76 source missing `page_public_links` is not trusted and
        //    must be opened and repaired with this build before migrating.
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
            .expect("a schema 76 source missing page_public_links must be refused");
        let message = error.to_string();
        assert!(
            message.contains("page_public_links") && message.contains("previous release"),
            "unexpected refusal: {message}"
        );
    }

    #[tokio::test]
    async fn a_schema_seventy_source_without_newer_optional_columns_copies_directly() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = neha_record_sql::store::Store::open(&home).await.unwrap();
        let projected = neha_record_sql::store::ProjectedStore::open(store.backend())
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

        // A stopped schema 76 Space carries memory_tombstones and predates the
        // schema 77 event-fact columns and run_steers table, and the
        // runs_queued_at index: the target starts them empty/default and the
        // certified markers still copy directly.
        let db_path = dir.path().join("db").join(DATABASE_FILE);
        let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        for sql in REWIND_TO_SCHEMA_76.into_iter().chain([
            "PRAGMA user_version = 76",
            "UPDATE meta SET value = '76' WHERE key = 'min_reader_version'",
        ]) {
            sqlx::query(sql).execute(&mut conn).await.unwrap();
        }
        restore_legacy_markers(&mut conn).await;
        conn.close().await.unwrap();

        let source = load_space_source(dir.path(), None)
            .await
            .expect("a schema 76 source without newer optional objects loads");
        assert_eq!(source.schema_version(), 76);
        assert!(
            source.can_copy_v74(),
            "a schema 76 source carries read_watermarks"
        );
        assert!(
            source.can_copy_v76(),
            "a schema 76 source carries memory_tombstones"
        );
        assert!(
            !source.can_copy_v77(),
            "a schema 76 source predates run_steers"
        );
        assert!(
            !source.can_copy_v78(),
            "a schema 76 source predates the command actor column"
        );
        assert!(
            source.columns().contains_key("p2p_peers"),
            "schema 76 carries p2p_peers"
        );
        assert!(
            source.columns().contains_key("bot_template_links"),
            "schema 76 carries bot_template_links"
        );
        assert!(
            source.can_copy_v63(),
            "a schema 76 source still carries digest_watermarks"
        );
        assert!(
            source.can_copy_v64(),
            "a schema 76 source carries p2p_peers"
        );
        assert!(
            source.can_copy_v65(),
            "a schema 76 source carries template links"
        );
        assert!(
            source.can_copy_v69(),
            "a schema 76 source carries the schema 69 usage totals"
        );
        assert!(
            source
                .columns()
                .get("bots")
                .is_some_and(|cols| cols.contains("starter_prompts_json")),
            "a schema 76 source carries starter prompts"
        );
        assert!(
            source
                .columns()
                .get("runs")
                .is_some_and(|cols| cols.contains("usage_web_search_requests")),
            "a schema 76 source carries the web-search usage column"
        );
        assert!(
            source
                .columns()
                .get("computers")
                .is_some_and(|cols| cols.contains("update_policy")),
            "a schema 76 source carries the update policy column"
        );
        assert!(source.can_copy_v70());
    }

    #[tokio::test]
    async fn a_pruned_schema_seventy_source_without_newer_optional_columns_still_copies_directly() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = neha_record_sql::store::Store::open(&home).await.unwrap();
        let projected = neha_record_sql::store::ProjectedStore::open(store.backend())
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

        // A pruned schema 76 Space carries memory_tombstones and still treats
        // the absent schema 77 event-fact columns, run_steers table, and
        // runs_queued_at index as empty/default: floor_seq > 0 forbids a
        // rebuild, so trusted markers carry the direct copy.
        let db_path = dir.path().join("db").join(DATABASE_FILE);
        let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        for sql in REWIND_TO_SCHEMA_76.into_iter().chain([
            "DELETE FROM events WHERE seq <= 1",
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('floor_seq', '1')",
            "PRAGMA user_version = 76",
            "UPDATE meta SET value = '76' WHERE key = 'min_reader_version'",
        ]) {
            sqlx::query(sql).execute(&mut conn).await.unwrap();
        }
        restore_legacy_markers(&mut conn).await;
        conn.close().await.unwrap();

        let source = load_space_source(dir.path(), None)
            .await
            .expect("a pruned schema 76 source without schema 76/77 objects loads");
        assert_eq!(source.schema_version(), 76);
        assert!(
            source.can_copy_v74(),
            "a schema 76 source carries read_watermarks"
        );
        assert!(
            source.can_copy_v76(),
            "a schema 76 source carries memory_tombstones"
        );
        assert!(
            !source.can_copy_v77(),
            "a schema 76 source predates run_steers"
        );
        assert!(
            !source.can_copy_v78(),
            "a schema 76 source predates the command actor column"
        );
        assert!(
            source.columns().contains_key("p2p_peers"),
            "schema 76 carries p2p_peers"
        );
        assert!(
            source.columns().contains_key("bot_template_links"),
            "schema 76 carries bot_template_links"
        );
        assert!(
            source
                .columns()
                .get("bots")
                .is_some_and(|cols| cols.contains("starter_prompts_json")),
            "schema 76 carries starter prompts"
        );
        assert!(
            source
                .columns()
                .get("runs")
                .is_some_and(|cols| cols.contains("usage_web_search_requests")),
            "the schema 66 usage column remains present"
        );
        assert!(
            source
                .columns()
                .get("computers")
                .is_some_and(|cols| cols.contains("update_policy")),
            "the schema 68 update policy remains present"
        );
        assert!(source.can_copy_v63());
        assert!(source.can_copy_v64());
        assert!(source.can_copy_v65());
        assert!(source.can_copy_v69());
        assert!(source.can_copy_v70());
    }

    #[tokio::test]
    async fn a_schema_seventy_source_without_runs_active_bot_chat_index_copies_directly() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = neha_record_sql::store::Store::open(&home).await.unwrap();
        let projected = neha_record_sql::store::ProjectedStore::open(store.backend())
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

        // A stopped schema 76 Space missing the additive schema 62 index and
        // the schema 77 runs_queued_at index still copies directly: the target
        // recreates both indexes, so their absence never forces a projection
        // rebuild.
        let db_path = dir.path().join("db").join(DATABASE_FILE);
        let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        for sql in REWIND_TO_SCHEMA_76.into_iter().chain([
            "DROP INDEX IF EXISTS runs_active_bot_chat",
            "PRAGMA user_version = 76",
            "UPDATE meta SET value = '76' WHERE key = 'min_reader_version'",
        ]) {
            sqlx::query(sql).execute(&mut conn).await.unwrap();
        }
        restore_legacy_markers(&mut conn).await;
        conn.close().await.unwrap();

        let source = load_space_source(dir.path(), None)
            .await
            .expect("a schema 76 source without runs_active_bot_chat loads");
        assert_eq!(source.schema_version(), 76);
        assert!(
            source.can_copy_v74(),
            "a schema 76 source carries read_watermarks"
        );
        assert!(
            source.can_copy_v76(),
            "a schema 76 source carries memory_tombstones"
        );
        assert!(
            !source.can_copy_v77(),
            "a schema 76 source predates run_steers"
        );
        assert!(
            !source.can_copy_v78(),
            "a schema 76 source predates the command actor column"
        );
        assert!(source.can_copy_v63());
        assert!(source.can_copy_v64());
        assert!(source.can_copy_v65());
        assert!(source.can_copy_v69());
        assert!(source.can_copy_v70());
    }
}
