//! Offline logical migration of Space SQLite databases into PostgreSQL.
//!
//! This module owns Space-side home locking, SQLite/PostgreSQL table copying,
//! record replay, projection oracle verification, streaming checksums, and
//! master-key / sidecar-file transfer. Control Plane Host table migration and
//! multi-Space orchestration live in `neha-host`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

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

use crate::commit::CommitPlan;
use crate::config::WorkspaceArchivePolicy;
use crate::home::{DATABASE_FILE, Home, HomeLock, HomeLockError};
use crate::secrets::{self, SecretsError};
use neha_crypto::kek;
use neha_record::projection::{ProjectionTable, ProjectionTrust};
use neha_record::state::cold_read::{ColdReadBatch, ColdReadRequest};
use neha_record::state::{ReplayState, State, WakeupState};
use neha_record_sql::postgres::schema::{MIGRATE_READER_ROLE, MIGRATE_READER_TABLES};
use neha_record_sql::postgres::{self, PostgresError};
use neha_record_sql::schema::{
    APPROVAL_EXCEPTIONS_SCHEMA_VERSION, CHANNEL_AUX_AND_LOCALE_SCHEMA_VERSION,
    CONFIG_ENTITIES_SOT_SCHEMA_VERSION, DIGEST_WATERMARKS_SCHEMA_VERSION,
    LABS_OVERRIDES_SCHEMA_VERSION, LIBRARY_PINS_SCHEMA_VERSION, RETIRED_V39_TABLES, SCHEMA_VERSION,
    V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES, V42_TABLES, V44_TABLES, V45_TABLES,
    V50_TABLES, V51_TABLES, V52_TABLES, V54_TABLE_RENAMES, V56_TABLES, V58_TABLES, V59_TABLES,
    V60_TABLES, V61_TABLES, V63_TABLES, WORKSPACE_ARCHIVES_SCHEMA_VERSION,
};
use neha_record_sql::store::{Projection, StoreError, postgres as postgres_store, sqlite};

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
const SPACE_SKIPPED_TABLES: [&str; 12] = [
    "space_snapshots",
    "space_leases",
    "space_worker_cleanups",
    RETIRED_V39_TABLES[0],
    RETIRED_V39_TABLES[1],
    RETIRED_V39_TABLES[2],
    RETIRED_V39_TABLES[3],
    RETIRED_V39_TABLES[4],
    RETIRED_V39_TABLES[5],
    RETIRED_V39_TABLES[6],
    "proj_message_cursors",
    "space_entities",
];

/// Tables every supported source Space carries, in copy and report order.
fn required_source_tables() -> impl Iterator<Item = &'static str> {
    SPACE_SOURCE_TABLES.into_iter().chain(V37_TABLES)
}

/// Tables from additive schema expansions; an older source may lack them.
fn optional_source_tables() -> impl Iterator<Item = &'static str> {
    V38_TABLES
        .into_iter()
        .chain(V38_PROJECTION_TABLES)
        .chain(V40_TABLES)
        .chain(V42_TABLES)
        .chain(V44_TABLES)
        .chain(V45_TABLES)
        .chain(V50_TABLES)
        .chain(V51_TABLES)
        .chain(V52_TABLES)
        .chain(V56_TABLES)
        .chain(V58_TABLES)
        .chain(V59_TABLES)
        .chain(V60_TABLES)
        .chain(V61_TABLES)
        .chain(V63_TABLES)
}

const COPY_BATCH_ROWS: usize = 500;
const DELETE_BATCH_ROWS: i32 = 5_000;
const CHECKSUM_BATCH_ROWS: usize = 1_000;
/// `--resume` over Spaces at or below this total row count runs in a single
/// atomic PostgreSQL transaction so a failed resume rolls back and preserves
/// prior target rows. Larger Spaces use bounded chunked transactions to avoid
/// WAL bloat and `statement_timeout`.
const RESUME_ATOMIC_ROW_LIMIT: i64 = 25_000;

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
    Home(#[from] crate::home::HomeError),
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
    Schema(#[from] neha_record_sql::schema::SchemaError),
    /// A deployment key could not be loaded.
    #[error("{0}")]
    Kek(#[from] kek::KekError),
}
impl From<neha_record_sql::store::sql_error::SqlError> for MigrationError {
    fn from(error: neha_record_sql::store::sql_error::SqlError) -> Self {
        Self::Store(error.into())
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

/// A validated source Space snapshot ready for dry-run verification or migration.
pub struct SourceSpace {
    root: PathBuf,
    id: Id,
    schema_version: i64,
    max_seq: Seq,
    floor_seq: Seq,
    counts: BTreeMap<String, i64>,
    columns: BTreeMap<String, BTreeSet<String>>,
    state: Option<ReplayState>,
    rebuild_projections: bool,
}

impl SourceSpace {
    /// Returns the persistent Space identifier.
    pub fn id(&self) -> Id {
        self.id
    }

    fn summary_counts(&self) -> (usize, usize, usize) {
        if let Some(state) = &self.state {
            (
                state.users.len(),
                state.bots.len(),
                state.cold_snapshot().messages.len(),
            )
        } else {
            let table_count = |clean: &'static str| {
                usize::try_from(self.counts.get(clean).copied().unwrap_or(0)).unwrap_or(0)
            };
            (
                table_count("space_users"),
                table_count("bots"),
                table_count("messages"),
            )
        }
    }

    fn should_rebuild_projections(&self, target_minimum: i64) -> bool {
        self.rebuild_projections || target_minimum < CONFIG_ENTITIES_SOT_SCHEMA_VERSION
    }

    fn total_source_rows(&self) -> i64 {
        self.counts
            .values()
            .fold(0_i64, |acc, count| acc.saturating_add(*count))
    }

    fn can_copy_projections(&self, target_minimum: i64) -> bool {
        !self.should_rebuild_projections(target_minimum)
    }

    /// A source older than schema 58 has no pin table; the target starts it
    /// empty, exactly as a rebuild would leave a table no event feeds.
    fn can_copy_v58(&self) -> bool {
        self.schema_version >= LIBRARY_PINS_SCHEMA_VERSION
    }

    /// A source older than schema 59 predates the `approval_exceptions`
    /// projection table; the target starts it empty, exactly as a rebuild would
    /// leave a table no schema 59 event feeds.
    fn can_copy_v59(&self) -> bool {
        self.schema_version >= APPROVAL_EXCEPTIONS_SCHEMA_VERSION
    }

    /// A source older than schema 60 predates the `labs_overrides` projection
    /// table; the target starts it empty, exactly as a rebuild would leave a
    /// table no schema 60 event feeds.
    fn can_copy_v60(&self) -> bool {
        self.schema_version >= LABS_OVERRIDES_SCHEMA_VERSION
    }

    /// A source older than schema 61 predates the channel auxiliary and
    /// user-locale tables; the target starts them empty.
    fn can_copy_v61(&self) -> bool {
        self.schema_version >= CHANNEL_AUX_AND_LOCALE_SCHEMA_VERSION
    }

    /// A source older than schema 63 has no digest watermark table; the target
    /// starts it empty, exactly as a rebuild would leave a table no event
    /// feeds.
    fn can_copy_v63(&self) -> bool {
        self.schema_version >= DIGEST_WATERMARKS_SCHEMA_VERSION
    }
    /// Validates that the source Space's database file exists at `root/db/space.db`.
    pub fn require_database_present(root: &Path) -> Result<(), MigrationError> {
        let database = root.join("db").join(DATABASE_FILE);
        require(regular_file(&database)?, || {
            format!("source Space database is missing: {}", database.display())
        })
    }

    /// Loads, validates, and replays one stopped source Space from SQLite.
    pub async fn load(root: &Path, expected: Option<Id>) -> Result<Self, MigrationError> {
        let database = root.join("db").join(DATABASE_FILE);
        require(regular_file(&database)?, || {
            format!("source Space database is missing: {}", database.display())
        })?;
        let mut connection = open_sqlite(&database).await?;
        let schema_version =
            verify_source_version(&mut connection, SCHEMA_VERSION, "Space", true).await?;
        let tables = list_tables(&mut connection).await?;
        for table in required_source_tables() {
            require(tables.contains(table), || {
                format!("Space database is missing table {table}")
            })?;
        }
        for table in V38_TABLES {
            require(tables.contains(table), || {
                format!("Space database is missing table {table}")
            })?;
        }
        let file_scopes_present = V38_PROJECTION_TABLES
            .iter()
            .all(|table| tables.contains(*table));
        let has_v50_tables = V50_TABLES.iter().all(|table| tables.contains(*table));
        let has_v51_tables = V51_TABLES.iter().all(|table| tables.contains(*table));
        let has_v52_tables = V52_TABLES.iter().all(|table| tables.contains(*table));
        let has_v56_tables = V56_TABLES.iter().all(|table| tables.contains(*table));
        let has_v59_tables = V59_TABLES.iter().all(|table| tables.contains(*table));
        let v59_tables_missing = !has_v59_tables;
        if v59_tables_missing && schema_version >= APPROVAL_EXCEPTIONS_SCHEMA_VERSION {
            return Err(invalid(format!(
                "Space database is missing table {}",
                V59_TABLES[0]
            )));
        }
        let has_v60_tables = V60_TABLES.iter().all(|table| tables.contains(*table));
        let v60_tables_missing = !has_v60_tables;
        if v60_tables_missing && schema_version >= LABS_OVERRIDES_SCHEMA_VERSION {
            return Err(invalid(format!(
                "Space database is missing table {}",
                V60_TABLES[0]
            )));
        }
        for table in &tables {
            require(
                required_source_tables().any(|known| known == table.as_str())
                    || optional_source_tables().any(|known| known == table.as_str())
                    || SPACE_SKIPPED_TABLES.contains(&table.as_str())
                    || table.starts_with("messages_fts")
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
        for table in required_source_tables() {
            columns.insert(
                table.to_owned(),
                table_columns(&mut connection, table).await?,
            );
            counts.insert(
                table.to_owned(),
                count_sqlite(&mut connection, table).await?,
            );
        }
        // Additive expansions may be absent from older sources. The target
        // treats absent optional tables as synthetic and starts them empty
        // instead of refusing.
        for table in optional_source_tables() {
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
        let max_events_seq = Seq::from_i64(maximum)
            .ok_or_else(|| invalid("Space events has a negative sequence"))?;
        let last_seq_raw: String =
            sqlx::query_scalar("SELECT value FROM meta WHERE key = 'last_seq'")
                .fetch_one(&mut connection)
                .await
                .map_err(|_| invalid("Space meta has no last_seq"))?;
        let last_seq = last_seq_raw
            .parse::<i64>()
            .ok()
            .and_then(Seq::from_i64)
            .ok_or_else(|| invalid("Space meta has an invalid last_seq"))?;
        let floor_seq_raw: Option<String> =
            sqlx::query_scalar("SELECT value FROM meta WHERE key = 'floor_seq'")
                .fetch_optional(&mut connection)
                .await?;
        let floor_seq = match floor_seq_raw {
            None => Seq::ZERO,
            Some(raw) => raw
                .parse::<i64>()
                .ok()
                .and_then(Seq::from_i64)
                .ok_or_else(|| invalid("Space meta has an invalid floor_seq"))?,
        };
        require(floor_seq <= last_seq, || {
            format!(
                "Space meta.floor_seq {} exceeds meta.last_seq {}",
                floor_seq.as_i64(),
                last_seq.as_i64()
            )
        })?;
        let fully_pruned = max_events_seq == Seq::ZERO
            && floor_seq == last_seq
            && counts.get("events").copied().unwrap_or(0) == 0;
        require(last_seq == max_events_seq || fully_pruned, || {
            format!(
                "Space meta.last_seq {} does not match max(seq) {}",
                last_seq.as_i64(),
                max_events_seq.as_i64()
            )
        })?;
        let max_seq = last_seq;
        let stored_master_scope: Option<String> =
            sqlx::query_scalar("SELECT space_id FROM space_master_keys")
                .fetch_optional(&mut connection)
                .await?;
        if let Some(stored) = stored_master_scope {
            require(stored == scope, || {
                "space_master_keys belongs to a different Space identity".to_owned()
            })?;
        }

        let has_v49_projection_columns = columns
            .get("run_actions")
            .is_some_and(|cols| cols.contains("screenshot_generation"))
            && columns
                .get("messages")
                .is_some_and(|cols| cols.contains("bot_id"));
        let has_v52_question_columns = columns.get("questions").is_some_and(|cols| {
            cols.contains("call_index")
                && cols.contains("answer_app_context_seq")
                && cols.contains("answer_app_context_json")
        });
        if (!has_v49_projection_columns
            || !has_v50_tables
            || !has_v51_tables
            || !has_v52_tables
            || !has_v52_question_columns
            || !has_v56_tables)
            && floor_seq > Seq::ZERO
        {
            return Err(invalid(format!(
                "source has pruned events (floor_seq = {}) and lacks schema 49/50/51/52/56 projection tables; open with this build first",
                floor_seq.as_i64()
            )));
        }

        let allow_missing_v59 =
            v59_tables_missing && schema_version < APPROVAL_EXCEPTIONS_SCHEMA_VERSION;
        let allow_missing_v60 =
            v60_tables_missing && schema_version < LABS_OVERRIDES_SCHEMA_VERSION;
        let trust_requires_rebuild = if has_v49_projection_columns
            && has_v50_tables
            && has_v51_tables
            && has_v52_tables
            && has_v52_question_columns
            && has_v56_tables
        {
            // A stopped schema 58/59 source predates `approval_exceptions` /
            // `labs_overrides`; read its trust markers treating those tables as
            // empty projections.
            let metadata = if allow_missing_v59 {
                sqlite::SqliteStore::read_projection_metadata_allowing_missing_v59(&mut connection)
                    .await
            } else if allow_missing_v60 {
                sqlite::SqliteStore::read_projection_metadata_allowing_missing_v60(&mut connection)
                    .await
            } else {
                sqlite::SqliteStore::read_projection_metadata(&mut connection).await
            }
            .map_err(|error| {
                invalid(format!(
                    "cannot read source projection trust metadata: {error}"
                ))
            })?;
            // Accepted schema 58 and 59 sources: rebuild when the source
            // marker lags (`CatchUp`) or is untrusted (`Rebuild`), or when an
            // older source predates any additive projection table/column. Fail
            // closed on `Corrupt` (including a pruned source whose markers
            // cannot be trusted).
            match metadata.trust(neha_record_sql::schema::build_schema_version()) {
                ProjectionTrust::Fresh | ProjectionTrust::Trusted => false,
                ProjectionTrust::CatchUp(_) | ProjectionTrust::Rebuild(_) => true,
                ProjectionTrust::Corrupt(reason) => {
                    return Err(invalid(format!(
                        "source projection metadata is corrupt: {reason}"
                    )));
                }
            }
        } else {
            true
        };
        let rebuild_projections = trust_requires_rebuild
            || !file_scopes_present
            || !has_v49_projection_columns
            || !has_v50_tables
            || !has_v51_tables
            || !has_v52_tables
            || !has_v52_question_columns
            || !has_v56_tables;
        let state = if rebuild_projections {
            if floor_seq > Seq::ZERO {
                return Err(invalid(format!(
                    "source has pruned events (floor_seq = {}) and requires projection rebuild; open with this build first",
                    floor_seq.as_i64()
                )));
            }
            let mut state = ReplayState::default();
            let replayed = replay_sqlite(&mut connection, &mut state).await?;
            require(replayed == max_seq, || {
                format!(
                    "source replay reached {} but max(seq) is {}",
                    replayed.as_i64(),
                    max_seq.as_i64()
                )
            })?;
            Some(state)
        } else {
            None
        };
        Ok(Self {
            root: root.to_path_buf(),
            id,
            schema_version,
            max_seq,
            floor_seq,
            counts,
            columns,
            state,
            rebuild_projections,
        })
    }

    /// Validates master-key availability and sidecar paths without writing files.
    pub async fn validate_keys(
        &self,
        keys: &SpaceKeyConfig,
        persist_space_id: bool,
    ) -> Result<(), MigrationError> {
        let mut connection = open_sqlite(&self.root.join("db").join(DATABASE_FILE)).await?;
        let key_plan = master_key_plan(self, keys, &mut connection).await?;
        let home = Home::resolve(&self.root)?;
        if persist_space_id {
            prepare_space_id_file(&home, self.id, false)?;
        }
        if let KeyTransfer::File(key) = &key_plan.transfer {
            prepare_key_file(&home, *key, false)?;
        }
        Ok(())
    }

    /// Validates every planned Space table against the loaded SQLite columns.
    pub fn validate_plans(&self, plans: &[TablePlan]) -> Result<(), MigrationError> {
        for plan in plans {
            validate_source_plan(plan, &self.columns)?;
        }
        Ok(())
    }

    /// Builds PostgreSQL table-copy plans for this Space.
    pub async fn build_plans(
        &self,
        connection: &mut PgConnection,
        target_minimum: i64,
    ) -> Result<Vec<TablePlan>, MigrationError> {
        build_space_plans(
            connection,
            &self.columns,
            self.can_copy_projections(target_minimum),
            self.can_copy_v58(),
            self.can_copy_v59(),
            self.can_copy_v60(),
            self.can_copy_v61(),
            self.can_copy_v63(),
        )
        .await
    }

    /// Renders source counts for dry-run reporting.
    pub fn render_source_only(&self, report: &mut String) {
        let space = self;
        writeln!(report, "Space {}:", space.id).ok();
        for table in required_source_tables() {
            writeln!(
                report,
                "  {table}: {} -> -",
                space.counts.get(table).copied().unwrap_or(0)
            )
            .ok();
        }
        for table in optional_source_tables() {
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
        let (users, bots, messages) = space.summary_counts();
        writeln!(
            report,
            "  source projection: valid (users={users}, bots={bots}, messages={messages})",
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
}

pub async fn open_sqlite(path: &Path) -> Result<SqliteConnection, MigrationError> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .busy_timeout(Duration::from_secs(5));
    Ok(SqliteConnection::connect_with(&options).await?)
}

pub async fn verify_source_version(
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

pub async fn list_tables(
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

pub async fn table_columns(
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

pub async fn count_sqlite(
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

pub struct TargetColumn {
    pub name: String,
    pub data_type: String,
}

pub struct TablePlan {
    pub source: String,
    pub target: String,
    pub columns: Vec<TargetColumn>,
    pub space: bool,
    pub synthetic: bool,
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
    neha_record_sql::schema::migrate(&mut oracle).await?;
    let mut state = State::default();
    let mut wakeup = WakeupState::from_state(&state, &neha_record::state::ColdStore::complete())
        .map_err(|error| StoreError::Corrupt(error.to_string()))?;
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
        // Read only this batch's cold rows from the oracle written by earlier
        // batches; the snapshot is released as soon as the plan is built.
        let cold_req = ColdReadRequest::for_events(&state, applied_seq, &events);
        let cold = if cold_req.needs_cold_read() {
            let mut exec = neha_sql::db::DbExec::Sqlite(&mut oracle);
            neha_record_sql::store::reads::read_cold_unchecked(&mut exec, cold_req).await?
        } else {
            ColdReadBatch::empty_for_request(applied_seq, cold_req)
        };
        let plan = CommitPlan::build_replay_with_cold_read(
            &state,
            applied_seq,
            events,
            &wakeup,
            Timestamp::now(),
            Some(cold),
        )
        .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        let mut transaction = oracle.begin().await?;
        let mut exec = neha_sql::db::DbExec::Sqlite(&mut transaction);
        neha_record_sql::projection::writer::write_projections(
            &mut exec,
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
    let mut exec = neha_sql::db::DbExec::Sqlite(&mut transaction);
    if last == Seq::ZERO {
        let settings_row = neha_record::projection::SpaceSettingsRow::from_state(&state, Seq::ZERO)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        neha_record_sql::projection::writer::write_projections(
            &mut exec,
            &[
                neha_record::projection::ProjectionMutation::SpaceSettingsUpsert(Box::new(
                    settings_row,
                )),
            ],
        )
        .await?;
    }
    neha_record_sql::projection::writer::write_marker(&mut exec, last).await?;
    transaction.commit().await?;
    let messages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages")
        .fetch_one(&mut oracle)
        .await?;
    let fts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages_fts")
        .fetch_one(&mut oracle)
        .await?;
    require(messages == fts, || {
        format!("source projection oracle FTS rows {fts} do not match messages {messages}")
    })?;
    Ok(oracle)
}

fn primary_key(table: &str) -> Result<&'static [&'static str], MigrationError> {
    if let Some(projection) = ProjectionTable::from_name(table) {
        return Ok(projection.primary_key());
    }
    match table {
        "events" => Ok(&["seq"]),
        "run_reasoning" => Ok(&["run", "step"]),
        "run_metadata" => Ok(&["run"]),
        "usage_records" => Ok(&["id"]),
        "compute_usage_records" => Ok(&["id"]),
        "space_quota_policy" => Ok(&["policy_key"]),
        "space_member_quotas" => Ok(&["user_id"]),
        "channel_approval_tags" => Ok(&["connection_id", "approval_id"]),
        "channel_connections" => Ok(&["id"]),
        "channel_delivered_cards" => Ok(&["connection_id", "card_kind", "card_id"]),
        "channel_inbound_messages" => Ok(&["connection_id", "message_id"]),
        "channel_missed_notices" => Ok(&["connection_id", "id"]),
        "channel_run_origins" => Ok(&["run_id"]),
        "background_processes" => Ok(&["computer_id", "session_id"]),
        "computer_workspace_archives" => Ok(&["computer_id"]),
        "library_pins" => Ok(&["user_id", "scope_id", "item_kind", "item_id"]),
        "user_locales" => Ok(&["user_id"]),
        "digest_watermarks" => Ok(&["user_id"]),
        other => Err(invalid(format!("no primary key for {other}"))),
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

fn key_column<'a>(plan: &'a TablePlan, name: &str) -> Result<&'a TargetColumn, MigrationError> {
    plan.columns
        .iter()
        .find(|column| column.name == name)
        .ok_or_else(|| invalid(format!("missing key column {name} in {}", plan.target)))
}

fn key_expression(plan: &TablePlan, name: &str, postgres: bool) -> Result<String, MigrationError> {
    let column = key_column(plan, name)?;
    let quoted = quote_ident(&column.name);
    Ok(if column.data_type == "text" {
        if postgres {
            format!("{quoted} COLLATE \"C\"")
        } else {
            format!("{quoted} COLLATE BINARY")
        }
    } else {
        quoted
    })
}

fn key_order(plan: &TablePlan, postgres: bool) -> Result<String, MigrationError> {
    let mut parts = Vec::new();
    for name in primary_key(&plan.target)? {
        parts.push(key_expression(plan, name, postgres)?);
    }
    Ok(parts.join(", "))
}

fn sqlite_row_key(
    row: &sqlx::sqlite::SqliteRow,
    plan: &TablePlan,
) -> Result<Vec<KeyValue>, MigrationError> {
    let key_names = primary_key(&plan.target)?;
    let mut key = Vec::with_capacity(key_names.len());
    for name in key_names {
        let column = key_column(plan, name)?;
        let value = match column.data_type.as_str() {
            "text" => KeyValue::Text(
                row.try_get::<String, _>(column.name.as_str())
                    .map_err(MigrationError::from)?,
            ),
            "bigint" | "integer" => KeyValue::Integer(
                row.try_get::<i64, _>(column.name.as_str())
                    .map_err(MigrationError::from)?,
            ),
            other => {
                return Err(invalid(format!(
                    "unsupported SQLite checksum key type {other} for {}",
                    column.name
                )));
            }
        };
        key.push(value);
    }
    Ok(key)
}

fn postgres_row_key(
    row: &sqlx::postgres::PgRow,
    plan: &TablePlan,
) -> Result<Vec<KeyValue>, MigrationError> {
    let key_names = primary_key(&plan.target)?;
    let mut key = Vec::with_capacity(key_names.len());
    for name in key_names {
        let column = key_column(plan, name)?;
        let value = match column.data_type.as_str() {
            "text" => KeyValue::Text(
                row.try_get::<String, _>(column.name.as_str())
                    .map_err(MigrationError::from)?,
            ),
            "bigint" => KeyValue::Integer(
                row.try_get::<i64, _>(column.name.as_str())
                    .map_err(MigrationError::from)?,
            ),
            "integer" => KeyValue::Integer(i64::from(
                row.try_get::<i32, _>(column.name.as_str())
                    .map_err(MigrationError::from)?,
            )),
            other => {
                return Err(invalid(format!(
                    "unsupported PostgreSQL checksum key type {other} for {}",
                    column.name
                )));
            }
        };
        key.push(value);
    }
    Ok(key)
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
    table_name: &str,
    plan: &TablePlan,
    batch_rows: usize,
) -> Result<String, MigrationError> {
    let selected = selected_columns(plan);
    let order = key_order(plan, false)?;
    let key_names = primary_key(&plan.target)?
        .iter()
        .map(|name| key_expression(plan, name, false))
        .collect::<Result<Vec<_>, _>>()?
        .join(", ");
    // Hash under the canonical target table name so a schema 53 source table
    // (`proj_*`) produces the exact same SHA-256 digest as the schema 54
    // PostgreSQL target table (and as a rebuilt schema 54 SQLite oracle).
    let mut hasher = table_hasher(&plan.target, &plan.columns);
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
            quote_ident(table_name),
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
    let order = key_order(plan, true)?;
    let key_names = primary_key(&plan.target)?
        .iter()
        .map(|name| key_expression(plan, name, true))
        .collect::<Result<Vec<_>, _>>()?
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

/// Additive Space columns that an N-1 stopped SQLite source may lack. When
/// absent from the source, PostgreSQL supplies the column's `DEFAULT`; when
/// present, migration copies them faithfully.
const OPTIONAL_SPACE_SOURCE_COLUMNS: [(&str, &str); 3] = [
    ("commands", "created_at"),
    ("messages", "files_json"),
    ("runs", "finished_at"),
];

#[allow(clippy::too_many_arguments)]
async fn build_space_plans(
    connection: &mut PgConnection,
    source_columns: &BTreeMap<String, BTreeSet<String>>,
    include_projections: bool,
    include_v58: bool,
    include_v59: bool,
    include_v60: bool,
    include_v61: bool,
    include_v63: bool,
) -> Result<Vec<TablePlan>, MigrationError> {
    let tables: Vec<&str> = SPACE_SOURCE_TABLES
        .into_iter()
        .chain(SPACE_TARGET_ONLY_TABLES)
        .chain(V37_TABLES)
        .chain(V38_TABLES)
        .chain(V38_PROJECTION_TABLES)
        .chain(V40_TABLES)
        .chain(V42_TABLES)
        .chain(V44_TABLES)
        .chain(V45_TABLES)
        .chain(V50_TABLES)
        .chain(V51_TABLES)
        .chain(V52_TABLES)
        .chain(V56_TABLES)
        .chain(V58_TABLES)
        .chain(V59_TABLES)
        .chain(V60_TABLES)
        .chain(V61_TABLES)
        .chain(V63_TABLES)
        .collect();
    let mut columns_by_table = target_columns_map(connection, &tables).await?;
    let mut plans = Vec::with_capacity(tables.len());
    for table in tables {
        let columns = columns_by_table.remove(table).ok_or_else(|| {
            MigrationError::Invalid(format!("PostgreSQL table {table} is missing"))
        })?;
        require(
            columns
                .first()
                .is_some_and(|column| column.name == "space_id" && column.data_type == "uuid"),
            || format!("PostgreSQL table {table} does not start with space_id UUID"),
        )?;
        let source_table_columns = source_columns.get(table);
        let columns: Vec<TargetColumn> = columns
            .into_iter()
            .filter(|column| {
                if column.name == "space_id" {
                    return false;
                }
                let present =
                    source_table_columns.is_some_and(|cols| cols.contains(column.name.as_str()));
                present || !OPTIONAL_SPACE_SOURCE_COLUMNS.contains(&(table, column.name.as_str()))
            })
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
                || (!include_projections && V50_TABLES.contains(&table))
                || (!include_projections && V51_TABLES.contains(&table))
                || (!include_projections && V52_TABLES.contains(&table))
                || (!include_projections && V56_TABLES.contains(&table))
                || (!include_v58 && V58_TABLES.contains(&table))
                || (!include_v59 && V59_TABLES.contains(&table))
                || (!include_v60 && V60_TABLES.contains(&table))
                || (!include_v61 && V61_TABLES.contains(&table))
                || (!include_v63 && V63_TABLES.contains(&table)),
        });
    }
    Ok(plans)
}

pub async fn target_columns_map(
    connection: &mut PgConnection,
    tables: &[&str],
) -> Result<BTreeMap<String, Vec<TargetColumn>>, MigrationError> {
    if tables.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = sqlx::query(
        "SELECT c.relname::text AS table_name, \
                a.attname::text AS column_name, \
                pg_catalog.format_type(a.atttypid, a.atttypmod) AS data_type \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES')) \
         ORDER BY c.relname, a.attnum",
    )
    .bind(tables)
    .fetch_all(&mut *connection)
    .await?;
    let mut map: BTreeMap<String, Vec<TargetColumn>> = BTreeMap::new();
    for row in rows {
        let table_name: String = row.get("table_name");
        map.entry(table_name).or_default().push(TargetColumn {
            name: row.get("column_name"),
            data_type: row.get("data_type"),
        });
    }
    Ok(map)
}

pub async fn target_columns(
    connection: &mut PgConnection,
    table: &str,
) -> Result<Vec<TargetColumn>, MigrationError> {
    target_columns_map(connection, &[table])
        .await?
        .remove(table)
        .ok_or_else(|| MigrationError::Invalid(format!("PostgreSQL table {table} is missing")))
}

pub fn validate_source_plan(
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

pub async fn read_target_version(
    connection: &mut PgConnection,
    table: &str,
) -> Result<(i64, Option<i64>), MigrationError> {
    let has_minimum: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = $1 \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND a.attname = 'min_reader_version' \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES')))",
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

pub fn version_label(minimum: Option<i64>) -> String {
    minimum.map_or_else(|| "NULL".to_owned(), |minimum| minimum.to_string())
}

/// Validates the target Space schema row and additive v37/v38/v40/v42/v44/v45
/// tables and v46 Cluster placement column.
pub async fn verify_target_space_version(
    connection: &mut PgConnection,
    archive_policy: WorkspaceArchivePolicy,
) -> Result<(i64, Option<i64>, bool), MigrationError> {
    let (space_version, space_minimum) = read_target_version(connection, "neha_schema").await?;
    // Archive wakeups are gated on the fixed schema 45 baseline: an expanded
    // 45/45 target already preserves them, and only a target below schema 45 is
    // refused in every migration path (dry-run, preflight, and the real copy)
    // when archiving is enabled.
    if let Some(minimum) = space_minimum {
        verify_archive_target_gate(archive_policy, minimum)?;
    }
    let space_supported = (space_version == SCHEMA_VERSION
        && space_minimum == Some(SCHEMA_VERSION))
        || (space_version == SCHEMA_VERSION - 1 && space_minimum == Some(SCHEMA_VERSION - 1));
    Ok((space_version, space_minimum, space_supported))
}

/// Validates that target Space schema has all canonical Space tables, schema
/// 56 through 61 and 63 objects, and valid clean indexes present.
pub async fn verify_target_space_objects(
    connection: &mut PgConnection,
    space_version: i64,
    space_minimum: i64,
) -> Result<(), MigrationError> {
    if !postgres::space_tables_present(connection).await?
        || !postgres::v56_schema_present(connection).await?
        || !postgres::v57_schema_present(connection).await?
        || !postgres::v58_schema_present(connection).await?
        || !postgres::v59_schema_present(connection).await?
        || !postgres::v60_schema_present(connection).await?
        || !postgres::v61_schema_present(connection).await?
        || !postgres::v63_schema_present(connection).await?
        || !postgres::clean_space_indexes_valid(connection).await?
    {
        return Err(invalid(format!(
            "unsupported PostgreSQL target schema: Space {space_version}/{space_minimum} is missing required Space tables, schema 56/57/58/59/60/61/63 objects, or valid clean indexes; run migrate-schema --expand before migration"
        )));
    }
    Ok(())
}

pub async fn verify_runtime_identity(
    pool: &PgPool,
    expected_role: &str,
) -> Result<(), MigrationError> {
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

pub async fn verify_catalog_identity(pool: &PgPool) -> Result<(), MigrationError> {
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

pub async fn table_exists(
    connection: &mut PgConnection,
    table: &str,
) -> Result<bool, MigrationError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = $1 \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') \
                OR pg_catalog.has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE, REFERENCES')))",
    )
    .bind(table)
    .fetch_one(&mut *connection)
    .await?)
}

/// Returns the subset of `tables` that exist in `current_schema()` and are
/// visible to `current_user` under the same privilege filter as [`table_exists`].
pub async fn existing_tables(
    connection: &mut PgConnection,
    tables: &[&str],
) -> Result<BTreeSet<String>, MigrationError> {
    if tables.is_empty() {
        return Ok(BTreeSet::new());
    }
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') \
                OR pg_catalog.has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE, REFERENCES'))",
    )
    .bind(tables)
    .fetch_all(&mut *connection)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Returns whether any Space table in PostgreSQL already has rows for any of `space_ids`.
pub async fn target_spaces_have_data(
    connection: &mut PgConnection,
    space_ids: &BTreeSet<Id>,
) -> Result<bool, MigrationError> {
    if space_ids.is_empty() {
        return Ok(false);
    }
    let all_tables: Vec<&str> = SPACE_SOURCE_TABLES
        .into_iter()
        .chain(SPACE_TARGET_ONLY_TABLES)
        .chain(V37_TABLES)
        .chain(V38_TABLES)
        .chain(V38_PROJECTION_TABLES)
        .chain(V40_TABLES)
        .chain(V42_TABLES)
        .chain(V44_TABLES)
        .chain(V45_TABLES)
        .chain(V50_TABLES)
        .chain(V51_TABLES)
        .chain(V52_TABLES)
        .chain(V56_TABLES)
        .chain(V58_TABLES)
        .chain(V59_TABLES)
        .chain(V60_TABLES)
        .chain(V61_TABLES)
        .chain(V63_TABLES)
        .chain(SPACE_SKIPPED_TABLES)
        .chain(V54_TABLE_RENAMES.into_iter().map(|(legacy, _)| legacy))
        .collect();
    let present = existing_tables(connection, &all_tables).await?;
    let checks: Vec<String> = all_tables
        .into_iter()
        .filter(|table| present.contains(*table))
        .map(|table| {
            format!(
                "EXISTS(SELECT 1 FROM {} WHERE space_id = $1)",
                quote_ident(table)
            )
        })
        .collect();
    if checks.is_empty() {
        return Ok(false);
    }
    let sql = format!("SELECT {}", checks.join(" OR "));
    for space in space_ids {
        set_space_scope(connection, *space).await?;
        let has_data: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone()))
            .bind(*space.as_uuid())
            .fetch_one(&mut *connection)
            .await?;
        if has_data {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Refuses migration if any Space in `space_ids` holds an active PostgreSQL lease.
pub async fn ensure_target_spaces_not_running(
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

/// Refuses `--resume` when any skipped runtime Space table already contains rows.
pub async fn validate_spaces_resume(
    connection: &mut PgConnection,
    source_ids: &BTreeSet<Id>,
) -> Result<(), MigrationError> {
    for space in source_ids {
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
    Ok(())
}

/// Lists every Space id visible in the PostgreSQL Space catalog tables.
pub async fn target_space_catalog_ids(
    connection: &mut PgConnection,
    catalog: &PgPool,
) -> Result<BTreeSet<Id>, MigrationError> {
    let mut ids = BTreeSet::new();
    if table_exists(connection, "neha_schema").await? {
        let schema: String = sqlx::query_scalar("SELECT current_schema()")
            .fetch_one(&mut *connection)
            .await?;
        let schema = quote_ident(&schema);
        let has_legacy_snapshots = table_exists(connection, "space_snapshots").await?;
        let query = MIGRATE_READER_TABLES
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

pub async fn count_target_host(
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

/// Returns the archive deadline the migrated target's ledger implies.
///
/// The migration process reads the same `NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS` and
/// `NEHA_WORKER_ALWAYS_ON` policy as a running Space; a deployment that
/// disabled archiving gets no archive deadline, exactly like the online
/// writers. A target older than schema 45 never receives an archive deadline:
/// an older writer would overwrite it, and the online fixed-baseline gate
/// makes the first Space open refresh the ledger (`ProjectedStore::open`).
async fn migrated_archive_due(
    connection: &mut PgConnection,
    space: Id,
    now: Timestamp,
    policy: WorkspaceArchivePolicy,
    target_minimum: i64,
) -> Result<Option<Timestamp>, MigrationError> {
    if target_minimum < WORKSPACE_ARCHIVES_SCHEMA_VERSION {
        return Ok(None);
    }
    set_space_scope(connection, space).await?;
    let mut exec = neha_sql::db::DbExec::Postgres {
        conn: connection,
        space_id: Some(*space.as_uuid()),
    };
    Ok(neha_record_sql::store::archive::earliest_archive_due(&mut exec, policy, now).await?)
}

async fn source_archive_wakeup_states(source: &SourceSpace) -> Result<Vec<String>, MigrationError> {
    if !source.columns.contains_key("computer_workspace_archives") {
        return Ok(Vec::new());
    }
    let mut connection = open_sqlite(&source.root.join("db").join(DATABASE_FILE)).await?;
    let states: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT state FROM computer_workspace_archives \
         WHERE state IN ('active', 'archiving', 'restoring') ORDER BY state",
    )
    .fetch_all(&mut connection)
    .await?;
    connection.close().await?;
    Ok(states)
}

/// Refuses a target older than schema 45 when the source ledger has rows that
/// need a wakeup.
///
/// `active`, `archiving`, and `restoring` rows all produce an archive
/// deadline (or an in-flight resume deadline); a writer older than schema 45
/// would overwrite that wakeup and a cold Space would fail to start or finish
/// its transfer. Only an empty ledger—or one containing just `archived` rows,
/// which schedule nothing and wait for demand—can migrate into a target older
/// than schema 45 with archiving disabled. A schema 45 or newer target
/// preserves archive wakeups, so it accepts every ledger row. Archiving
/// enabled is already refused by `verify_archive_target_gate` regardless of the
/// rows.
pub async fn verify_archive_source_target_gate(
    source: &SourceSpace,
    target_minimum: i64,
    archive_policy: WorkspaceArchivePolicy,
) -> Result<(), MigrationError> {
    if target_minimum >= WORKSPACE_ARCHIVES_SCHEMA_VERSION {
        return Ok(());
    }
    let states = source_archive_wakeup_states(source).await?;
    if archive_policy.is_active() || !states.is_empty() {
        let reason = if archive_policy.is_active() {
            "Workspace archiving is enabled".to_owned()
        } else {
            format!(
                "the source has Workspace archive rows that need a wakeup ({})",
                states.join(", ")
            )
        };
        return Err(invalid(format!(
            "the PostgreSQL target is an expanded Space {target_minimum}/{target_minimum} baseline older than schema {WORKSPACE_ARCHIVES_SCHEMA_VERSION} and cannot preserve archive wakeups; {reason}; run migrate-schema --contract before migrating"
        )));
    }
    Ok(())
}

/// Refuses a PostgreSQL target older than schema 45 while Workspace archiving
/// is enabled.
///
/// A reader older than schema 45 can still serve the target after `--expand`,
/// and it owns only the projection + archive-free wakeup calculation: it would
/// overwrite the migrated archive deadline with a projection-only value. The
/// online gate (`workspace_archives_ready`) keeps those readers from writing
/// archive rows, but it cannot protect a wakeup written by offline migration,
/// so such a target still requires `--contract` first. A schema 45 reader
/// already preserves archive wakeups, so an expanded 45/45 target is accepted.
/// With archiving disabled there is no archive deadline to protect and a
/// target older than schema 45 remains valid for an empty or archived-only
/// ledger.
fn verify_archive_target_gate(
    policy: WorkspaceArchivePolicy,
    space_minimum: i64,
) -> Result<(), MigrationError> {
    if policy.is_active() && space_minimum < WORKSPACE_ARCHIVES_SCHEMA_VERSION {
        return Err(invalid(format!(
            "the PostgreSQL target is an expanded Space {space_minimum}/{space_minimum} baseline older than schema {WORKSPACE_ARCHIVES_SCHEMA_VERSION}; run migrate-schema --contract before migrating while Workspace archiving is enabled, because a reader older than schema {WORKSPACE_ARCHIVES_SCHEMA_VERSION} would overwrite the archive wakeup"
        )));
    }
    Ok(())
}

fn build_copy_batch_query(
    rows: &[sqlx::sqlite::SqliteRow],
    prefix: &str,
    plan: &TablePlan,
    space: Option<Id>,
) -> Result<(String, PgArguments), MigrationError> {
    let width = plan.columns.len() + usize::from(space.is_some());
    let mut statement = prefix.to_owned();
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
    Ok((statement, arguments))
}

async fn fetch_sqlite_copy_batch(
    source: &mut SqliteConnection,
    plan: &TablePlan,
    selected: &str,
    last_rowid: Option<i64>,
    batch_rows: usize,
) -> Result<Vec<sqlx::sqlite::SqliteRow>, MigrationError> {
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
    Ok(rows)
}

pub async fn copy_table(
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
        let rows = fetch_sqlite_copy_batch(source, plan, &selected, last_rowid, batch_rows).await?;
        if rows.is_empty() {
            break;
        }
        last_rowid = rows.last().map(|row| row.get::<i64, _>("migration_rowid"));
        copied += i64::try_from(rows.len()).map_err(|_| invalid("too many migrated rows"))?;
        let (statement, arguments) = build_copy_batch_query(&rows, &prefix, plan, space)?;
        sqlx::query_with(sqlx::AssertSqlSafe(statement), arguments)
            .execute(&mut *target)
            .await?;
    }
    Ok(copied)
}

/// Copies one Space table from SQLite to PostgreSQL in bounded per-batch
/// transactions (`<= COPY_BATCH_ROWS` rows per transaction) so large Spaces do
/// not bloat WAL or hit `statement_timeout`.
async fn copy_table_chunked(
    source: &mut SqliteConnection,
    runtime: &PgPool,
    plan: &TablePlan,
    space: Id,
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
    let width = plan.columns.len() + 1;
    let batch_rows = (65_535 / width.max(1)).clamp(1, COPY_BATCH_ROWS);
    let target_columns = format!("space_id, {selected}");
    let prefix = format!(
        "INSERT INTO {} ({target_columns}) VALUES",
        quote_ident(&plan.target)
    );
    let mut copied = 0_i64;
    let mut last_rowid = None;
    loop {
        let rows = fetch_sqlite_copy_batch(source, plan, &selected, last_rowid, batch_rows).await?;
        if rows.is_empty() {
            break;
        }
        last_rowid = rows.last().map(|row| row.get::<i64, _>("migration_rowid"));
        copied += i64::try_from(rows.len()).map_err(|_| invalid("too many migrated rows"))?;
        let (statement, arguments) = build_copy_batch_query(&rows, &prefix, plan, Some(space))?;
        let mut tx = runtime.begin().await?;
        set_space_scope(&mut tx, space).await?;
        sqlx::query_with(sqlx::AssertSqlSafe(statement), arguments)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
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

/// Removes one Space's target rows inside an owner-role transaction (used by
/// atomic small `--resume`). Because the caller connects as the schema owner,
/// `events` is cleared directly without any runtime-role GUC bypass; the
/// caller must already have called [`set_space_scope`] so `NOSUPERUSER
/// NOBYPASSRLS` owners satisfy `FORCE ROW LEVEL SECURITY`.
async fn delete_space_rows(
    owner_tx: &mut PgConnection,
    plans: &[TablePlan],
    space: Id,
) -> Result<(), MigrationError> {
    for plan in plans.iter().rev() {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {} WHERE space_id = $1::uuid",
            quote_ident(&plan.target)
        )))
        .bind(*space.as_uuid())
        .execute(&mut *owner_tx)
        .await?;
    }
    if table_exists(owner_tx, "space_worker_cleanups").await? {
        sqlx::query("DELETE FROM space_worker_cleanups WHERE space_id = $1::uuid")
            .bind(*space.as_uuid())
            .execute(&mut *owner_tx)
            .await?;
    }
    // On an expanded pre-contract target, reverse DELETE triggers on clean
    // tables already mirror deletes into `proj_*`; also drain any stray legacy
    // rows if a partial prior run left them behind.
    for (legacy, _) in V54_TABLE_RENAMES {
        if table_exists(owner_tx, legacy).await? {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DELETE FROM {} WHERE space_id = $1::uuid",
                quote_ident(legacy)
            )))
            .bind(*space.as_uuid())
            .execute(&mut *owner_tx)
            .await?;
        }
    }
    Ok(())
}

/// Removes one Space's target rows in bounded `DELETE_BATCH_ROWS` transactions
/// through the schema owner pool so cleanup or large `--resume` deletes
/// `events` directly without any runtime-role GUC bypass and without
/// single-transaction WAL bloat.
async fn delete_space_rows_chunked(
    owner: &PgPool,
    plans: &[TablePlan],
    space: Id,
) -> Result<(), MigrationError> {
    for plan in plans.iter().rev() {
        if plan.target == "events" {
            loop {
                let mut tx = owner.begin().await?;
                set_space_scope(&mut tx, space).await?;
                let result = sqlx::query(
                    "WITH doomed AS ( \
                         SELECT seq FROM events \
                         WHERE space_id = $1::uuid \
                         ORDER BY seq ASC \
                         LIMIT $2 \
                     ) \
                     DELETE FROM events \
                     WHERE space_id = $1::uuid AND seq IN (SELECT seq FROM doomed)",
                )
                .bind(*space.as_uuid())
                .bind(i64::from(DELETE_BATCH_ROWS))
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
                if result.rows_affected() < u64::try_from(DELETE_BATCH_ROWS).unwrap_or(u64::MAX) {
                    break;
                }
            }
        } else {
            let quoted = quote_ident(&plan.target);
            let sql = format!(
                "DELETE FROM {quoted} WHERE space_id = $1::uuid AND ctid IN \
                 (SELECT ctid FROM {quoted} WHERE space_id = $1::uuid LIMIT $2)"
            );
            loop {
                let mut tx = owner.begin().await?;
                set_space_scope(&mut tx, space).await?;
                let result = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(*space.as_uuid())
                    .bind(i64::from(DELETE_BATCH_ROWS))
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                if result.rows_affected() < u64::try_from(DELETE_BATCH_ROWS).unwrap_or(u64::MAX) {
                    break;
                }
            }
        }
    }
    {
        let mut check = owner.acquire().await?;
        let exists = table_exists(&mut check, "space_worker_cleanups").await?;
        drop(check);
        if exists {
            let mut tx = owner.begin().await?;
            set_space_scope(&mut tx, space).await?;
            sqlx::query("DELETE FROM space_worker_cleanups WHERE space_id = $1::uuid")
                .bind(*space.as_uuid())
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
        }
    }
    for (legacy, _) in V54_TABLE_RENAMES {
        let mut check = owner.acquire().await?;
        let exists = table_exists(&mut check, legacy).await?;
        drop(check);
        if !exists {
            continue;
        }
        let quoted = quote_ident(legacy);
        let sql = format!(
            "DELETE FROM {quoted} WHERE space_id = $1::uuid AND ctid IN \
             (SELECT ctid FROM {quoted} WHERE space_id = $1::uuid LIMIT $2)"
        );
        loop {
            let mut tx = owner.begin().await?;
            set_space_scope(&mut tx, space).await?;
            let result = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(*space.as_uuid())
                .bind(i64::from(DELETE_BATCH_ROWS))
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            if result.rows_affected() < u64::try_from(DELETE_BATCH_ROWS).unwrap_or(u64::MAX) {
                break;
            }
        }
    }
    Ok(())
}

/// Migrates one stopped Space into PostgreSQL and verifies it.
///
/// Fresh migrations (`!options.resume`) and large `--resume` runs
/// (`> RESUME_ATOMIC_ROW_LIMIT` source rows) copy in bounded per-batch
/// transactions (`<= COPY_BATCH_ROWS` rows/tx) through `runtime` to avoid
/// single-transaction WAL bloat and `statement_timeout`. Any failure in the
/// chunked path (fresh or large `--resume`) cleans up every partially committed
/// chunk through `owner` via [`delete_space_rows_chunked`] so no unverified
/// rows remain. Small `--resume` runs execute in a single atomic transaction on
/// `owner` (scoped by [`set_space_scope`] under `FORCE RLS`) so a failed resume
/// preserves prior target rows without needing any runtime-role event-delete
/// bypass.
#[allow(clippy::too_many_arguments)]
pub async fn migrate_space(
    source: &SourceSpace,
    plans: &[TablePlan],
    owner: &PgPool,
    runtime: &PgPool,
    keys: &SpaceKeyConfig,
    space_min_reader_version: i64,
    options: SpaceMigrationOptions,
    report: &mut String,
) -> Result<(), MigrationError> {
    let archive_policy = options.archive_policy;
    verify_archive_target_gate(archive_policy, space_min_reader_version)?;
    verify_archive_source_target_gate(source, space_min_reader_version, archive_policy).await?;
    if source.should_rebuild_projections(space_min_reader_version) && source.floor_seq > Seq::ZERO {
        return Err(invalid(format!(
            "Space {} has pruned events (floor_seq = {}) and cannot rebuild projections from seq0 on a target below schema {}",
            source.id,
            source.floor_seq.as_i64(),
            CONFIG_ENTITIES_SOT_SCHEMA_VERSION,
        )));
    }
    let mut source_connection = open_sqlite(&source.root.join("db").join(DATABASE_FILE)).await?;
    for plan in plans {
        validate_source_plan(plan, &source.columns)?;
    }
    let key_plan = master_key_plan(source, keys, &mut source_connection).await?;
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

    let atomic_small_resume =
        options.resume && source.total_source_rows() <= RESUME_ATOMIC_ROW_LIMIT;
    let counts = if atomic_small_resume {
        let mut transaction = owner.begin().await?;
        set_space_scope(&mut transaction, source.id).await?;
        delete_space_rows(&mut transaction, plans, source.id).await?;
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
        .bind(space_min_reader_version.to_string())
        .execute(&mut *transaction)
        .await?;
        sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1::uuid, $2)")
            .bind(*source.id.as_uuid())
            .bind(source.max_seq.as_i64())
            .execute(&mut *transaction)
            .await?;
        if source.should_rebuild_projections(space_min_reader_version) {
            postgres_store::rebuild_projections_in_transaction(&mut transaction, source.id).await?;
        }
        let counts = verify_space_in_transaction(
            source,
            plans,
            &key_plan,
            true,
            archive_policy,
            space_min_reader_version,
            &mut transaction,
        )
        .await?;
        transaction.commit().await?;
        counts
    } else {
        if options.resume {
            delete_space_rows_chunked(owner, plans, source.id).await?;
        }
        let chunked_outcome: Result<Vec<TableVerification>, MigrationError> = async {
            for plan in plans {
                if plan.synthetic || plan.target == "space_master_keys" {
                    continue;
                }
                copy_table_chunked(&mut source_connection, runtime, plan, source.id).await?;
            }
            {
                let mut tx = runtime.begin().await?;
                set_space_scope(&mut tx, source.id).await?;
                insert_master_key(&mut tx, source.id, &key_plan).await?;
                sqlx::query(
                    "INSERT INTO meta (space_id, key, value) VALUES ($1::uuid, 'min_reader_version', $2) \
                     ON CONFLICT (space_id, key) DO UPDATE SET value = EXCLUDED.value",
                )
                .bind(*source.id.as_uuid())
                .bind(space_min_reader_version.to_string())
                .execute(&mut *tx)
                .await?;
                sqlx::query(
                    "INSERT INTO space_cursors (space_id, last_seq) VALUES ($1::uuid, $2)",
                )
                .bind(*source.id.as_uuid())
                .bind(source.max_seq.as_i64())
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
            }
            if source.should_rebuild_projections(space_min_reader_version) {
                let mut tx = runtime.begin().await?;
                postgres_store::rebuild_projections_in_transaction(&mut tx, source.id).await?;
                tx.commit().await?;
            }
            let mut verify_tx = runtime.begin().await?;
            set_space_scope(&mut verify_tx, source.id).await?;
            let counts = verify_space_in_transaction(
                source,
                plans,
                &key_plan,
                true,
                archive_policy,
                space_min_reader_version,
                &mut verify_tx,
            )
            .await?;
            verify_tx.commit().await?;
            Ok(counts)
        }
        .await;
        match chunked_outcome {
            Ok(counts) => counts,
            Err(error) => {
                // Prior target rows for a large `--resume` were already cleared
                // above; always purge any partially committed chunks so no
                // unverified rows remain in PostgreSQL.
                let _ = delete_space_rows_chunked(owner, plans, source.id).await;
                return Err(error);
            }
        }
    };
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
    source: &SourceSpace,
    plans: &[TablePlan],
    keys: &SpaceKeyConfig,
    persist_space_id: bool,
    archive_policy: WorkspaceArchivePolicy,
    connection: &mut PgConnection,
    report: &mut String,
) -> Result<(), MigrationError> {
    let (space_version, space_minimum) = read_target_version(connection, "neha_schema").await?;
    let target_minimum = space_minimum.unwrap_or(space_version);
    verify_archive_target_gate(archive_policy, target_minimum)?;
    verify_archive_source_target_gate(source, target_minimum, archive_policy).await?;
    for plan in plans {
        validate_source_plan(plan, &source.columns)?;
    }
    let mut source_connection = open_sqlite(&source.root.join("db").join(DATABASE_FILE)).await?;
    let key_plan = master_key_plan(source, keys, &mut source_connection).await?;
    let home = Home::resolve(&source.root)?;
    if persist_space_id {
        prepare_space_id_file(&home, source.id, false)?;
    }
    if let KeyTransfer::File(key) = &key_plan.transfer {
        // A dry run may report a planned 0600 write, but it never creates it.
        prepare_key_file(&home, *key, false)?;
    }
    set_space_scope(connection, source.id).await?;
    let counts = verify_space_in_transaction(
        source,
        plans,
        &key_plan,
        false,
        archive_policy,
        target_minimum,
        connection,
    )
    .await?;
    render_space(report, source, &counts, &key_plan.description)?;
    Ok(())
}

async fn verify_space_in_transaction(
    source: &SourceSpace,
    plans: &[TablePlan],
    key_plan: &KeyPlan,
    write_wakeup: bool,
    archive_policy: WorkspaceArchivePolicy,
    target_minimum: i64,
    connection: &mut PgConnection,
) -> Result<Vec<TableVerification>, MigrationError> {
    let maximum: i64 =
        sqlx::query_scalar("SELECT COALESCE(MAX(seq), 0) FROM events WHERE space_id = $1")
            .bind(*source.id.as_uuid())
            .fetch_one(&mut *connection)
            .await?;
    let expected_events_max = if source.counts.get("events").copied().unwrap_or(0) == 0 {
        0
    } else {
        source.max_seq.as_i64()
    };
    require(maximum == expected_events_max, || {
        format!(
            "Space {} max(seq) differs: source {expected_events_max}, target {maximum}",
            source.id,
        )
    })?;
    let pg_now_micros: i64 =
        sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT")
            .fetch_one(&mut *connection)
            .await?;
    let pg_now = Timestamp::from_microseconds(pg_now_micros)
        .ok_or_else(|| invalid("PostgreSQL now() is outside the Timestamp range"))?;
    let rebuild_projections = source.should_rebuild_projections(target_minimum);
    let base_wakeup = if rebuild_projections {
        if source.floor_seq > Seq::ZERO {
            return Err(invalid(format!(
                "Space {} has pruned events (floor_seq = {}) and cannot rebuild projections from seq0",
                source.id,
                source.floor_seq.as_i64()
            )));
        }
        let mut state = ReplayState::default();
        let replayed = replay_postgres(connection, source.id, &mut state).await?;
        require(replayed == source.max_seq, || {
            format!(
                "Space {} target replay reached {}, expected {}",
                source.id,
                replayed.as_i64(),
                source.max_seq.as_i64()
            )
        })?;
        let expected_state = match &source.state {
            Some(state) => std::borrow::Cow::Borrowed(state),
            None => {
                let mut source_conn =
                    open_sqlite(&source.root.join("db").join(DATABASE_FILE)).await?;
                let mut replayed_source = ReplayState::default();
                let source_seq = replay_sqlite(&mut source_conn, &mut replayed_source).await?;
                require(source_seq == source.max_seq, || {
                    format!(
                        "source replay reached {} but max(seq) is {}",
                        source_seq.as_i64(),
                        source.max_seq.as_i64()
                    )
                })?;
                std::borrow::Cow::Owned(replayed_source)
            }
        };
        require(state == *expected_state, || {
            format!("Space {} projection differs after replay", source.id)
        })?;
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
            manifest.as_deref() == Some(neha_record::projection::HOT_STATE_MANIFEST_VERSION),
            || "the rebuilt target has no supported hot-state manifest".to_owned(),
        )?;
        neha_record::state::schedule::next_wakeup_at_including_overdue_with_cold(
            state.hot(),
            state.cold(),
            pg_now,
        )
    } else if source.max_seq == Seq::ZERO {
        None
    } else {
        let mut exec = neha_sql::db::DbExec::Postgres {
            conn: connection,
            space_id: Some(*source.id.as_uuid()),
        };
        let (hot, wakeup) = neha_record_sql::store::projection_metadata::hydrate_resume_state(
            &mut exec,
            source.max_seq,
        )
        .await?
        .ok_or_else(|| {
            invalid(format!(
                "Space {} target canonical Hot tables failed hydration at seq {}",
                source.id,
                source.max_seq.as_i64()
            ))
        })?;
        wakeup.next_wakeup_at_including_overdue(&hot, pg_now)
    };
    let next_wakeup = if write_wakeup {
        // The offline migration is one of the authoritative wakeup writers: a
        // migrated Space whose Hosted Computers carry archive rows must keep
        // the archive deadline alongside the replayed Standing/expiry one.
        let archive_due = migrated_archive_due(
            connection,
            source.id,
            pg_now,
            archive_policy,
            target_minimum,
        )
        .await?;
        match (base_wakeup, archive_due) {
            (Some(base), Some(archive)) => Some(base.min(archive)),
            (Some(base), None) => Some(base),
            (None, Some(archive)) => Some(archive),
            (None, None) => None,
        }
    } else {
        base_wakeup
    };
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
    let mut oracle = if rebuild_projections {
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
            || V38_PROJECTION_TABLES.contains(&plan.target.as_str())
            || V50_TABLES.contains(&plan.target.as_str())
            || V51_TABLES.contains(&plan.target.as_str())
            || V52_TABLES.contains(&plan.target.as_str())
            || V56_TABLES.contains(&plan.target.as_str())
            || V59_TABLES.contains(&plan.target.as_str())
            || V60_TABLES.contains(&plan.target.as_str());
        let rebuilt_projections = rebuild_projections && is_rebuilt_projection;
        let expected = if plan.target == "space_master_keys" {
            match &key_plan.transfer {
                KeyTransfer::Copy { .. } => source_count,
                KeyTransfer::Seal { .. } => 1,
                KeyTransfer::File(_) | KeyTransfer::None => 0,
            }
        } else if plan.target == "space_next_wakeups" {
            i64::from(next_wakeup.is_some())
        } else if rebuilt_projections || (rebuild_projections && plan.target == "meta") {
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
        let (source_checksum, target_checksum) = if plan.target == "events"
            || is_rebuilt_projection
            || V38_TABLES.contains(&plan.target.as_str())
            || V40_TABLES.contains(&plan.target.as_str())
            || V42_TABLES.contains(&plan.target.as_str())
            || V44_TABLES.contains(&plan.target.as_str())
            || V45_TABLES.contains(&plan.target.as_str())
            || V50_TABLES.contains(&plan.target.as_str())
            || V51_TABLES.contains(&plan.target.as_str())
            || V52_TABLES.contains(&plan.target.as_str())
            || V56_TABLES.contains(&plan.target.as_str())
            || V58_TABLES.contains(&plan.target.as_str())
            || V59_TABLES.contains(&plan.target.as_str())
            || V60_TABLES.contains(&plan.target.as_str())
            || V61_TABLES.contains(&plan.target.as_str())
            || V63_TABLES.contains(&plan.target.as_str())
        {
            let (source_checksum, target_checksum) = if rebuilt_projections {
                (
                    sqlite_v37_checksum(
                        oracle.as_mut().expect("rebuilt projection oracle"),
                        &plan.target,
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
                    sqlite_v37_checksum(
                        &mut source_connection,
                        &plan.source,
                        plan,
                        CHECKSUM_BATCH_ROWS,
                    )
                    .await?,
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
        let count = source.counts.get(table).copied().unwrap_or(0);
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

async fn master_key_plan(
    source: &SourceSpace,
    config: &SpaceKeyConfig,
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

pub fn quote_ident(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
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

    async fn archive_source(root: &Path, ledger_state: &str) -> SourceSpace {
        let db = root.join("db");
        fs::create_dir_all(&db).unwrap();
        let options = SqliteConnectOptions::new()
            .filename(db.join(DATABASE_FILE))
            .create_if_missing(true);
        let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
        sqlx::query("CREATE TABLE computer_workspace_archives (state TEXT NOT NULL)")
            .execute(&mut connection)
            .await
            .unwrap();
        sqlx::query("INSERT INTO computer_workspace_archives (state) VALUES (?)")
            .bind(ledger_state)
            .execute(&mut connection)
            .await
            .unwrap();
        connection.close().await.unwrap();
        let mut columns = BTreeMap::new();
        columns.insert(
            "computer_workspace_archives".to_owned(),
            BTreeSet::from(["state".to_owned()]),
        );
        SourceSpace {
            root: root.to_path_buf(),
            id: Id::new(),
            schema_version: WORKSPACE_ARCHIVES_SCHEMA_VERSION,
            max_seq: Seq::ZERO,
            floor_seq: Seq::ZERO,
            counts: BTreeMap::new(),
            columns,
            state: Some(ReplayState::default()),
            rebuild_projections: false,
        }
    }

    #[tokio::test]
    async fn archive_gates_require_the_fixed_schema_45_baseline() {
        let policy = WorkspaceArchivePolicy {
            idle_days: 7,
            enabled: true,
        };
        let refused = verify_archive_target_gate(policy, WORKSPACE_ARCHIVES_SCHEMA_VERSION - 1)
            .expect_err("a target older than schema 45 cannot preserve archive wakeups");
        let message = refused.to_string();
        assert!(message.contains("migrate-schema --contract"), "{message}");
        assert!(message.contains("schema 45"), "{message}");
        assert!(
            verify_archive_target_gate(policy, WORKSPACE_ARCHIVES_SCHEMA_VERSION).is_ok(),
            "a schema 45 target preserves archive wakeups"
        );
        let disabled = WorkspaceArchivePolicy {
            idle_days: 0,
            enabled: false,
        };
        assert!(
            verify_archive_target_gate(disabled, WORKSPACE_ARCHIVES_SCHEMA_VERSION - 1).is_ok()
        );

        let directory = tempfile::tempdir().unwrap();
        let source = archive_source(directory.path(), "active").await;
        let refused = verify_archive_source_target_gate(
            &source,
            WORKSPACE_ARCHIVES_SCHEMA_VERSION - 1,
            disabled,
        )
        .await
        .expect_err("a target older than schema 45 cannot keep the source wakeup");
        let message = refused.to_string();
        assert!(message.contains("migrate-schema --contract"), "{message}");
        assert!(
            message.contains("cannot preserve archive wakeups"),
            "{message}"
        );
        assert!(
            verify_archive_source_target_gate(
                &source,
                WORKSPACE_ARCHIVES_SCHEMA_VERSION,
                disabled,
            )
            .await
            .is_ok(),
            "a schema 45 target carries the source archive wakeup"
        );
    }

    #[tokio::test]
    async fn migrated_archive_due_gates_on_the_fixed_schema_45_baseline() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!("skipping migrated archive deadline test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, schema) = neha_record_sql::postgres::test_pool(&url).await.unwrap();
        let space = Id::new();
        let now = Timestamp::now();
        let last_awake_at = 1_000_000_000_000_i64;
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&pool, space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO computer_workspace_archives \
                 (space_id, computer_id, state, last_awake_at, unassigned_since, \
                  archive_generation, object_key, sha256, bytes, updated_at) \
                 VALUES ($1, $2, 'active', $3, NULL, 0, NULL, NULL, NULL, $3)",
            )
            .bind(*space.as_uuid())
            .bind(Id::new().to_string())
            .bind(last_awake_at)
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        let policy = WorkspaceArchivePolicy {
            idle_days: 7,
            enabled: true,
        };
        let mut connection = pool.acquire().await.unwrap();
        // `migrated_archive_due` sets the Space scope transaction-locally, so
        // it must run inside a transaction exactly like the migration does.
        let mut tx = connection.begin().await.unwrap();
        assert_eq!(
            migrated_archive_due(
                &mut tx,
                space,
                now,
                policy,
                WORKSPACE_ARCHIVES_SCHEMA_VERSION - 1,
            )
            .await
            .unwrap(),
            None,
            "a target older than schema 45 ignores the archive ledger"
        );
        let expected = Timestamp::from_microseconds(last_awake_at + 7 * 86_400_000_000).unwrap();
        assert_eq!(
            migrated_archive_due(
                &mut tx,
                space,
                now,
                policy,
                WORKSPACE_ARCHIVES_SCHEMA_VERSION,
            )
            .await
            .unwrap(),
            Some(expected),
            "a schema 45 target keeps the archive deadline"
        );
        tx.rollback().await.unwrap();
        connection.close().await.unwrap();
        pool.close().await;
        neha_record_sql::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn streamed_checksum_matches_one_batch() {
        let mut connection = SqliteConnection::connect(":memory:").await.unwrap();
        sqlx::query(
            "CREATE TABLE space_users (\
             user_id TEXT NOT NULL, display_name TEXT NOT NULL, role TEXT NOT NULL, \
             authenticator INTEGER NOT NULL, updated_seq BIGINT NOT NULL, \
             PRIMARY KEY (user_id))",
        )
        .execute(&mut connection)
        .await
        .unwrap();
        sqlx::query(
            "WITH RECURSIVE seq(n) AS (\
             VALUES(0) UNION ALL SELECT n + 1 FROM seq WHERE n < 1000) \
             INSERT INTO space_users (user_id, display_name, role, authenticator, updated_seq) \
             SELECT printf('user-%03d', n), printf('User %03d', n), 'member', 0, n FROM seq",
        )
        .execute(&mut connection)
        .await
        .unwrap();
        let plan = TablePlan {
            source: "space_users".to_owned(),
            target: "space_users".to_owned(),
            columns: vec![
                TargetColumn {
                    name: "user_id".to_owned(),
                    data_type: "text".to_owned(),
                },
                TargetColumn {
                    name: "display_name".to_owned(),
                    data_type: "text".to_owned(),
                },
                TargetColumn {
                    name: "role".to_owned(),
                    data_type: "text".to_owned(),
                },
                TargetColumn {
                    name: "authenticator".to_owned(),
                    data_type: "integer".to_owned(),
                },
                TargetColumn {
                    name: "updated_seq".to_owned(),
                    data_type: "bigint".to_owned(),
                },
            ],
            space: true,
            synthetic: false,
        };
        let streamed = sqlite_v37_checksum(&mut connection, &plan.source, &plan, 2)
            .await
            .unwrap();
        let one_batch = sqlite_v37_checksum(&mut connection, &plan.source, &plan, 10_000)
            .await
            .unwrap();
        assert_eq!(streamed, one_batch);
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
            format!("PRAGMA user_version = {prev_version}"),
            format!("UPDATE meta SET value = '{prev_version}' WHERE key = 'min_reader_version'"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&mut conn)
                .await
                .unwrap();
        }
        conn.close().await.unwrap();

        let error = SourceSpace::load(dir.path(), None)
            .await
            .err()
            .expect("pruned source lacking canonical tables must be refused");
        let message = error.to_string();
        assert!(
            message.contains("pruned events (floor_seq = 1)")
                && message.contains("open with this build first"),
            "pruned source must fail with actionable upgrade message before replay: {message}"
        );
    }

    #[tokio::test]
    async fn schema_sixty_one_source_is_refused_and_schema_sixty_two_rebuilds_when_public_links_missing()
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
                "v62-source-boundary".to_owned(),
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

        // 1. A schema 61 source is now older than N-1 (62) and must be refused.
        for sql in [
            "PRAGMA user_version = 61",
            "UPDATE meta SET value = '61' WHERE key = 'min_reader_version'",
        ] {
            sqlx::query(sql).execute(&mut conn).await.unwrap();
        }
        conn.close().await.unwrap();
        let refused = match SourceSpace::load(dir.path(), None).await {
            Ok(_) => panic!("a schema 61 source must be refused once N-1 is 62"),
            Err(error) => error.to_string(),
        };
        assert!(
            refused.contains("schema version 61"),
            "unexpected schema 61 refusal: {refused}"
        );

        // 2. An authentic N-1 schema 62 source (keeping `runs.finished_at`,
        //    the v57 indexes, `page_public_links`, `library_pins`,
        //    `approval_exceptions`, `labs_overrides`, the v61 channel/locale
        //    auxiliary tables, and the v62 `runs_active_bot_chat` index, but
        //    without the v63 `digest_watermarks` table) loads cleanly without
        //    rebuilding projections.
        let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        for sql in [
            "DROP TABLE IF EXISTS digest_watermarks",
            "PRAGMA user_version = 62",
            "UPDATE meta SET value = '62' WHERE key = 'min_reader_version'",
        ] {
            sqlx::query(sql).execute(&mut conn).await.unwrap();
        }
        conn.close().await.unwrap();

        let source = SourceSpace::load(dir.path(), None)
            .await
            .expect("a certified N-1 schema 62 source loads");
        assert_eq!(source.schema_version, 62);
        assert!(
            !source.rebuild_projections,
            "certified N-1 schema 62 source copies directly without rebuild"
        );
        assert!(
            source
                .columns
                .get("runs")
                .is_some_and(|cols| cols.contains("finished_at")),
            "v62 source keeps runs.finished_at"
        );

        // 3. A schema 62 source missing `page_public_links` triggers projection
        //    rebuild cleanly instead of failing plan validation.
        let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        sqlx::query("DROP TABLE page_public_links")
            .execute(&mut conn)
            .await
            .unwrap();
        conn.close().await.unwrap();

        let rebuilt = SourceSpace::load(dir.path(), None)
            .await
            .expect("a schema 62 source missing page_public_links falls back to rebuild");
        assert!(
            rebuilt.rebuild_projections,
            "missing page_public_links on schema 62 must trigger projection rebuild"
        );
        assert!(
            !rebuilt.columns.contains_key("page_public_links"),
            "the absent table is not inspected"
        );
        let mut report = String::new();
        rebuilt.render_source_only(&mut report);
        assert!(
            report.contains("page_public_links: 0 -> -"),
            "the dry run lists the missing table: {report}"
        );
    }

    #[tokio::test]
    async fn a_schema_sixty_two_source_without_digest_watermarks_copies_directly() {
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
                "v62-digest-optional".to_owned(),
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

        // A stopped N-1 schema 62 Space predates the schema 63
        // `digest_watermarks` auxiliary table: the target starts it empty, so
        // the missing table is not damage and the certified markers still copy
        // directly.
        let db_path = dir.path().join("db").join(DATABASE_FILE);
        let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        for sql in [
            "DROP TABLE digest_watermarks",
            "PRAGMA user_version = 62",
            "UPDATE meta SET value = '62' WHERE key = 'min_reader_version'",
        ] {
            sqlx::query(sql).execute(&mut conn).await.unwrap();
        }
        conn.close().await.unwrap();

        let source = SourceSpace::load(dir.path(), None)
            .await
            .expect("a schema 62 source without digest_watermarks loads");
        assert_eq!(source.schema_version, 62);
        assert!(
            !source.rebuild_projections,
            "the missing schema 63 table is treated as empty instead of forcing a rebuild"
        );
        assert!(
            !source.columns.contains_key("digest_watermarks"),
            "the absent table is not inspected"
        );
        assert!(
            !source.can_copy_v63(),
            "a source that predates schema 63 has no digest watermarks to copy"
        );
        assert!(
            source.can_copy_v61(),
            "a schema 62 source keeps and copies the v61 auxiliary tables"
        );
        let mut report = String::new();
        source.render_source_only(&mut report);
        assert!(
            report.contains("digest_watermarks: 0 -> -"),
            "the dry run lists the optional table: {report}"
        );
    }

    #[tokio::test]
    async fn a_pruned_schema_sixty_two_source_without_digest_watermarks_still_copies_directly() {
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

        // A stopped schema 62 Space whose events were already pruned still
        // treats the absent schema 63 table as empty: floor_seq > 0 forbids a
        // rebuild, so the trusted markers must carry the direct copy.
        let db_path = dir.path().join("db").join(DATABASE_FILE);
        let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        for sql in [
            "DROP TABLE digest_watermarks",
            "DELETE FROM events WHERE seq <= 1",
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('floor_seq', '1')",
            "PRAGMA user_version = 62",
            "UPDATE meta SET value = '62' WHERE key = 'min_reader_version'",
        ] {
            sqlx::query(sql).execute(&mut conn).await.unwrap();
        }
        conn.close().await.unwrap();

        let source = SourceSpace::load(dir.path(), None)
            .await
            .expect("a pruned schema 62 source without digest_watermarks loads");
        assert_eq!(source.schema_version, 62);
        assert_eq!(source.floor_seq, Seq::from_i64(1).unwrap());
        assert!(
            !source.rebuild_projections,
            "pruned schema 62 source copies directly without rebuilding"
        );
        assert!(
            !source.columns.contains_key("digest_watermarks"),
            "the absent table is not inspected"
        );
        assert!(
            !source.can_copy_v63(),
            "a source that predates schema 63 has no digest watermarks to copy"
        );
        let mut report = String::new();
        source.render_source_only(&mut report);
        assert!(
            report.contains("digest_watermarks: 0 -> -"),
            "the dry run lists the optional table: {report}"
        );
    }

    #[tokio::test]
    async fn a_schema_sixty_two_source_without_runs_active_bot_chat_index_copies_directly() {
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
                "v62-index-additive".to_owned(),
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

        // A stopped schema 62 Space missing the additive schema 62 index still
        // copies directly: the target recreates the index, so its absence never
        // forces a projection rebuild.
        let db_path = dir.path().join("db").join(DATABASE_FILE);
        let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
        for sql in [
            "DROP INDEX IF EXISTS runs_active_bot_chat",
            "PRAGMA user_version = 62",
            "UPDATE meta SET value = '62' WHERE key = 'min_reader_version'",
        ] {
            sqlx::query(sql).execute(&mut conn).await.unwrap();
        }
        conn.close().await.unwrap();

        let source = SourceSpace::load(dir.path(), None)
            .await
            .expect("a schema 62 source without runs_active_bot_chat loads");
        assert_eq!(source.schema_version, 62);
        assert!(
            !source.rebuild_projections,
            "the missing schema 62 index does not force a rebuild"
        );
        assert!(
            source.can_copy_v61(),
            "a schema 62 source keeps and copies the v61 auxiliary tables"
        );
    }
}
