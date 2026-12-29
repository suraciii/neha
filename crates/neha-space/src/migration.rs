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
use neha_record::projection::{MemoryTombstoneBackfill, ProjectionTable, ProjectionTrust};
use neha_record::state::cold_read::{ColdReadBatch, ColdReadRequest};
use neha_record::state::{ReplayState, State, WakeupState};
use neha_record_sql::postgres::schema::{
    BOT_USAGE_COST_TOTALS_BACKFILL_DELETE, BOT_USAGE_COST_TOTALS_BACKFILL_INSERT,
    BOT_USAGE_TOTALS_BACKFILL_DELETE, BOT_USAGE_TOTALS_BACKFILL_INSERT,
};
use neha_record_sql::postgres::schema::{MIGRATE_READER_ROLE, MIGRATE_READER_TABLES};
use neha_record_sql::postgres::{self, PostgresError};
use neha_record_sql::schema::{
    BOT_TEMPLATE_LINKS_SCHEMA_VERSION, BOT_USAGE_TOTALS_SCHEMA_VERSION,
    BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION, COMMAND_ACTOR_SCHEMA_VERSION,
    DIGEST_WATERMARKS_SCHEMA_VERSION, EVENT_FACTS_SCHEMA_VERSION, MEMORY_TOMBSTONES_SCHEMA_VERSION,
    P2P_PEERS_SCHEMA_VERSION, READ_WATERMARKS_SCHEMA_VERSION, RETIRED_V39_TABLES, SCHEMA_VERSION,
    V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES, V42_TABLES, V44_TABLES, V45_TABLES,
    V50_TABLES, V51_TABLES, V52_TABLES, V54_TABLE_RENAMES, V56_TABLES, V58_TABLES, V59_TABLES,
    V60_TABLES, V61_TABLES, V63_TABLES, V64_TABLES, V65_TABLES, V69_TABLES, V70_TABLES, V74_TABLES,
    V76_TABLES, V77_TABLES,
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
        .chain(V64_TABLES)
        .chain(V65_TABLES)
        .chain(V69_TABLES)
        .chain(V70_TABLES)
        .chain(V74_TABLES)
        .chain(V76_TABLES)
        .chain(V77_TABLES)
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

    fn should_rebuild_projections(&self) -> bool {
        self.rebuild_projections
    }

    fn total_source_rows(&self) -> i64 {
        self.counts
            .values()
            .fold(0_i64, |acc, count| acc.saturating_add(*count))
    }

    fn can_copy_projections(&self) -> bool {
        !self.should_rebuild_projections()
    }

    /// A source older than schema 63 has no digest watermark table; the target
    /// starts it empty, exactly as a rebuild would leave a table no event
    /// feeds.
    fn can_copy_v63(&self) -> bool {
        self.schema_version >= DIGEST_WATERMARKS_SCHEMA_VERSION
    }

    /// A source older than schema 64 has no P2P peer table; the target starts
    /// it empty, exactly as a rebuild would leave a table no event feeds.
    fn can_copy_v64(&self) -> bool {
        self.schema_version >= P2P_PEERS_SCHEMA_VERSION
    }

    /// A source older than schema 65 has no Bot template link table; the
    /// target starts it empty, exactly as a rebuild would leave a table no
    /// event feeds.
    fn can_copy_v65(&self) -> bool {
        self.schema_version >= BOT_TEMPLATE_LINKS_SCHEMA_VERSION
    }
    /// A source older than schema 69 has no usage-total tables; the target
    /// starts them empty and the migrate path backfills both from the copied
    /// `runs` and `usage_records` rows.
    fn can_copy_v69(&self) -> bool {
        self.schema_version >= BOT_USAGE_TOTALS_SCHEMA_VERSION
    }
    /// A source older than schema 70 has no Bot folder reservation table; the
    /// target starts it empty and the migrate path backfills it from the
    /// copied `bots`/`computers` rows and legacy `meta.used_bot_workspace_dirs*`
    /// markers.
    fn can_copy_v70(&self) -> bool {
        self.schema_version >= BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION
    }
    /// A source older than schema 74 has no read watermark table; the target
    /// starts it empty, exactly as a rebuild would leave a table no event feeds.
    fn can_copy_v74(&self) -> bool {
        self.schema_version >= READ_WATERMARKS_SCHEMA_VERSION
    }
    /// A source older than schema 76 has no memory tombstone table; the target
    /// starts it empty and the migrate path backfills it from the copied
    /// `events` rows.
    fn can_copy_v76(&self) -> bool {
        self.schema_version >= MEMORY_TOMBSTONES_SCHEMA_VERSION
    }
    /// A source older than schema 77 has no `run_steers` table; the target
    /// starts it empty, exactly as a rebuild would leave an event-fed table.
    fn can_copy_v77(&self) -> bool {
        self.schema_version >= EVENT_FACTS_SCHEMA_VERSION
    }
    /// A source older than schema 78 has no `commands.actor_id` column; the
    /// migrate path backfills each copied receipt's actor from its legacy
    /// `result["user"]` marker.
    fn can_copy_v78(&self) -> bool {
        self.schema_version >= COMMAND_ACTOR_SCHEMA_VERSION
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

        let trust_requires_rebuild = if has_v49_projection_columns
            && has_v50_tables
            && has_v51_tables
            && has_v52_tables
            && has_v52_question_columns
            && has_v56_tables
        {
            let metadata = sqlite::SqliteStore::read_projection_metadata(&mut connection)
                .await
                .map_err(|error| {
                    invalid(format!(
                        "cannot read source projection trust metadata: {error}"
                    ))
                })?;
            // Rebuild when the source marker lags (`CatchUp`) or is untrusted
            // (`Rebuild`), or when the source predates any additive projection
            // table/column. Fail closed on `Corrupt` (including a pruned source
            // whose markers cannot be trusted).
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
    ) -> Result<Vec<TablePlan>, MigrationError> {
        build_space_plans(
            connection,
            &self.columns,
            self.can_copy_projections(),
            self.can_copy_v63(),
            self.can_copy_v64(),
            self.can_copy_v65(),
            self.can_copy_v69() && self.can_copy_projections(),
            self.can_copy_v70() && self.can_copy_projections(),
            self.can_copy_v74(),
            self.can_copy_v76(),
            self.can_copy_v77(),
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
    let minimum = expected - 2;
    let accepted = found == expected || (allow_previous && (minimum..expected).contains(&found));
    require(accepted, || {
        if allow_previous {
            format!(
                "{kind} schema version {found} is not a supported baseline {minimum} through {expected}; open it with this build before migrating"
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
        "read_watermarks" => Ok(&["user_id", "conversation_id", "thread_id"]),
        "p2p_peers" => Ok(&["peer_endpoint_id"]),
        "bot_template_links" => Ok(&["bot_id"]),
        "bot_usage_totals" => Ok(&["bot_id"]),
        "bot_usage_cost_totals" => Ok(&["acting_user_id", "bot_id"]),
        "bot_workspace_dir_reservations" => Ok(&["computer_id", "folder_name"]),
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

fn selected_columns(plan: &TablePlan, overrides: &[(&str, String)]) -> String {
    plan.columns
        .iter()
        .map(|column| {
            match overrides
                .iter()
                .find(|(name, _)| *name == column.name.as_str())
            {
                Some((_, expression)) => {
                    format!("({expression}) AS {}", quote_ident(&column.name))
                }
                None => quote_ident(&column.name),
            }
        })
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
    overrides: &[(&str, String)],
) -> Result<String, MigrationError> {
    let selected = selected_columns(plan, overrides);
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

/// Computes the checksum a schema-76 target must hold for `memory_tombstones`
/// when the source predates the table. The rows come from replaying the
/// source's retained events through the same domain rules as the SQL backfill
/// and are already in primary-key order.
async fn sqlite_memory_tombstones_checksum(
    connection: &mut SqliteConnection,
    plan: &TablePlan,
) -> Result<String, MigrationError> {
    let rows = {
        let mut exec = neha_sql::db::DbExec::Sqlite(connection);
        neha_record_sql::projection::replay_memory_tombstones(
            &mut exec,
            MemoryTombstoneBackfill::default(),
        )
        .await?
    };
    let mut hasher = table_hasher(&plan.target, &plan.columns);
    for row in &rows {
        hasher.update([0xff]);
        for column in &plan.columns {
            match column.name.as_str() {
                "bot_id" => hash_text(&mut hasher, Some(row.bot_id.clone())),
                "scope" => hash_text(&mut hasher, Some(row.scope.clone())),
                "scope_id" => hash_text(&mut hasher, Some(row.scope_id.clone())),
                "acting_user_id" => hash_text(&mut hasher, Some(row.acting_user_id.clone())),
                "match_hash" => hash_text(&mut hasher, Some(row.match_hash.clone())),
                "text" => hash_text(&mut hasher, Some(row.text.clone())),
                "removed_seq" => hash_i64(&mut hasher, Some(row.removed_seq)),
                other => {
                    return Err(invalid(format!(
                        "unexpected memory_tombstones checksum column {other}"
                    )));
                }
            }
        }
    }
    Ok(finish_checksum(hasher, rows.len()))
}

/// Computes the checksum a schema-77 target must hold for `run_steers` when
/// the source predates the table. The rows come from replaying the source's
/// retained events through the same rules as the SQL backfill and are already
/// in primary-key order.
async fn sqlite_run_steers_checksum(
    connection: &mut SqliteConnection,
    plan: &TablePlan,
) -> Result<String, MigrationError> {
    let rows = {
        let mut exec = neha_sql::db::DbExec::Sqlite(connection);
        neha_record_sql::projection::replay_run_steers(&mut exec, Vec::new()).await?
    };
    let mut hasher = table_hasher(&plan.target, &plan.columns);
    for row in &rows {
        hasher.update([0xff]);
        for column in &plan.columns {
            match column.name.as_str() {
                "run_id" => hash_text(&mut hasher, Some(row.run_id.clone())),
                "message_id" => hash_text(&mut hasher, Some(row.message_id.clone())),
                "seq" => hash_i64(&mut hasher, Some(row.seq)),
                other => {
                    return Err(invalid(format!(
                        "unexpected run_steers checksum column {other}"
                    )));
                }
            }
        }
    }
    Ok(finish_checksum(hasher, rows.len()))
}

/// SQLite select expressions that apply the schema 77 event-fact backfill to
/// a pre-77 source's existing `finished_at` and `prompt_author_id` columns.
/// The new schema 77 columns are absent from a pre-77 source plan, so only
/// these two backfilled facts need overlaying for the checksum comparison.
fn event_fact_source_overrides(plan: &TablePlan) -> Vec<(&'static str, String)> {
    match plan.target.as_str() {
        "runs" => vec![(
            "finished_at",
            format!(
                "COALESCE(\"finished_at\", (SELECT events.at FROM events WHERE \
                 events.seq = {source}.\"usage_seq\" AND events.kind = '{kind}' \
                 AND {source}.\"status\" IN ({statuses})))",
                source = quote_ident(&plan.source),
                kind = neha::record::EventKind::RunFinished.as_str(),
                statuses = neha_record_sql::store::read::TERMINAL_RUN_STATUSES,
            ),
        )],
        "standing_works" => {
            let kinds = [
                neha::record::EventKind::AutomationAdded,
                neha::record::EventKind::AutomationUpdated,
            ]
            .into_iter()
            .flat_map(neha::record::EventKind::wire_names)
            .map(|kind| format!("'{kind}'"))
            .collect::<Vec<_>>()
            .join(", ");
            vec![(
                "prompt_author_id",
                format!(
                    "COALESCE(\"prompt_author_id\", (SELECT events.acting FROM events WHERE \
                     events.kind IN ({kinds}) \
                     AND json_extract(events.data, '$.work') = {source}.\"work_id\" \
                     AND json_extract(events.data, '$.prompt') IS NOT NULL \
                     ORDER BY events.seq DESC LIMIT 1))",
                    source = quote_ident(&plan.source),
                ),
            )]
        }
        _ => Vec::new(),
    }
}

async fn postgres_v37_checksum(
    connection: &mut PgConnection,
    plan: &TablePlan,
    space: Id,
    batch_rows: usize,
) -> Result<String, MigrationError> {
    let selected = selected_columns(plan, &[]);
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
const OPTIONAL_SPACE_SOURCE_COLUMNS: [(&str, &str); 23] = [
    ("bots", "starter_prompts_json"),
    ("commands", "actor_id"),
    ("commands", "created_at"),
    ("messages", "files_json"),
    ("messages", "source_channel"),
    ("runs", "finished_at"),
    ("space_settings", "web_search_json"),
    ("user_preferences", "web_search_json"),
    ("runs", "usage_web_search_requests"),
    ("usage_records", "web_search_requests"),
    ("computers", "update_policy"),
    ("background_processes", "origin_run_id"),
    ("background_processes", "externally_tainted"),
    ("background_processes", "agent_tool"),
    ("background_processes", "agent_session_id"),
    ("background_processes", "conversation_snapshot"),
    ("tasks", "title"),
    ("tasks", "external_taint"),
    ("tasks", "origin_message_id"),
    ("runs", "origin_automation_id"),
    ("runs", "queued_at"),
    ("runs", "locale"),
    ("groups", "archived"),
];

#[allow(clippy::too_many_arguments)]
async fn build_space_plans(
    connection: &mut PgConnection,
    source_columns: &BTreeMap<String, BTreeSet<String>>,
    include_projections: bool,
    include_v63: bool,
    include_v64: bool,
    include_v65: bool,
    include_v69: bool,
    include_v70: bool,
    include_v74: bool,
    include_v76: bool,
    include_v77: bool,
) -> Result<Vec<TablePlan>, MigrationError> {
    let mut tables: Vec<&str> = SPACE_SOURCE_TABLES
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
        .chain(V64_TABLES)
        .chain(V65_TABLES)
        .chain(V74_TABLES)
        .chain(V76_TABLES)
        .chain(V77_TABLES)
        .collect();
    if include_v69 {
        tables.extend(V69_TABLES);
    }
    if include_v70 {
        tables.extend(V70_TABLES);
    }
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
                || (!include_v63 && V63_TABLES.contains(&table))
                || (!include_v64 && V64_TABLES.contains(&table))
                || (!include_v65 && V65_TABLES.contains(&table))
                || (!include_v70 && V70_TABLES.contains(&table))
                || (!include_projections && V70_TABLES.contains(&table))
                || (!include_v74 && V74_TABLES.contains(&table))
                || ((!include_v76 || !include_projections) && V76_TABLES.contains(&table))
                || ((!include_v77 || !include_projections) && V77_TABLES.contains(&table)),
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

/// Validates the target Space schema row against the supported rollout window.
pub async fn verify_target_space_version(
    connection: &mut PgConnection,
) -> Result<(i64, Option<i64>, bool), MigrationError> {
    let (space_version, space_minimum) = read_target_version(connection, "neha_schema").await?;
    let space_supported = (space_version == SCHEMA_VERSION
        && space_minimum == Some(SCHEMA_VERSION))
        || (space_version == SCHEMA_VERSION - 1 && space_minimum == Some(SCHEMA_VERSION - 1));
    Ok((space_version, space_minimum, space_supported))
}

/// Validates that the target Space schema has all baseline Space objects,
/// schema 63/64/65/66 objects, schema 67 indexes, schema 68 update policy,
/// schema 69 usage-total objects, schema 70 reservation table, schema 71
/// conversation columns, schema 72/73/74 objects, schema 76 memory
/// tombstones, schema 77 event-fact columns and run-steers table, and the
/// schema 78 command actor column present.
pub async fn verify_target_space_objects(
    connection: &mut PgConnection,
    space_version: i64,
    space_minimum: i64,
) -> Result<(), MigrationError> {
    if !postgres::space_tables_present(connection).await?
        || !postgres::baseline_space_catalog_present(connection).await?
    {
        return Err(invalid(format!(
            "unsupported PostgreSQL target schema: Space {space_version}/{space_minimum} is missing required Space baseline objects (tables, columns, or the page_public_links token index); restore a supported backup or rebuild the Space schema"
        )));
    }
    if !postgres::v63_schema_present(connection).await?
        || !postgres::v64_schema_present(connection).await?
        || !postgres::v65_schema_present(connection).await?
        || !postgres::v66_schema_present(connection).await?
        || !postgres::v67_schema_present(connection).await?
        || !postgres::v68_schema_present(connection).await?
        || !postgres::v69_schema_present(connection).await?
        || !postgres::v70_schema_present(connection).await?
        || !postgres::v71_schema_present(connection).await?
        || !postgres::v72_schema_present(connection).await?
        || !postgres::v73_schema_present(connection).await?
        || !postgres::v74_schema_present(connection).await?
        || !postgres::v75_schema_present(connection).await?
        || !postgres::v76_schema_present(connection).await?
        || !postgres::v77_schema_present(connection).await?
        || !postgres::v78_schema_present(connection).await?
        || !postgres::clean_space_indexes_valid(connection).await?
    {
        return Err(invalid(format!(
            "unsupported PostgreSQL target schema: Space {space_version}/{space_minimum} is missing schema 63/64/65/66/67/68/69/70/71/72/73/74/75/76/77/78 objects (schema 67 indexes, schema 68 update policy, schema 69 usage-total objects, schema 70 reservation table, schema 71 conversation columns, schema 72 message source column, schema 73 task title/group archive columns, schema 74 read watermarks, schema 75 background process origin, schema 76 memory tombstones, schema 77 event facts, schema 78 command actors) or valid clean indexes; run migrate-schema --expand before migration"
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
        .chain(V64_TABLES)
        .chain(V65_TABLES)
        .chain(V69_TABLES)
        .chain(V70_TABLES)
        .chain(V74_TABLES)
        .chain(V76_TABLES)
        .chain(V77_TABLES)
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
    let present = existing_tables(connection, &SPACE_SKIPPED_TABLES).await?;
    let checked: Vec<&str> = SPACE_SKIPPED_TABLES
        .into_iter()
        .filter(|table| present.contains(*table))
        .collect();
    if checked.is_empty() {
        return Ok(());
    }
    for space in source_ids {
        set_space_scope(connection, *space).await?;
        let non_empty = non_empty_space_tables(connection, &checked, *space).await?;
        for table in &checked {
            require(!non_empty.contains(*table), || {
                format!(
                    "target table {table} is not empty; --resume only repairs a partial migration before the target serves"
                )
            })?;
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

/// Rebuilds both schema 69 usage-total tables for one Space from the copied
/// record rows.
///
/// An N-1/N-2 SQLite source predates schema 69 and carries no totals rows, so
/// its copy plan leaves the target tables empty. This backfill applies the same
/// overflow-safe split SUM as the SQLite migration and the PostgreSQL contract
/// backfill: `/ 1000000000` and `% 1000000000` per counter with carry
/// normalization and the `u64::MAX` high-word clamp. It runs inside the
/// caller's Space-scoped transaction after `runs` and `usage_records` landed.
async fn backfill_usage_totals(
    connection: &mut PgConnection,
    space: Id,
) -> Result<(), MigrationError> {
    let uuid = *space.as_uuid();
    sqlx::query(BOT_USAGE_TOTALS_BACKFILL_DELETE)
        .bind(uuid)
        .execute(&mut *connection)
        .await?;
    sqlx::query(BOT_USAGE_TOTALS_BACKFILL_INSERT)
        .bind(uuid)
        .execute(&mut *connection)
        .await?;
    sqlx::query(BOT_USAGE_COST_TOTALS_BACKFILL_DELETE)
        .bind(uuid)
        .execute(&mut *connection)
        .await?;
    sqlx::query(BOT_USAGE_COST_TOTALS_BACKFILL_INSERT)
        .bind(uuid)
        .execute(&mut *connection)
        .await?;
    verify_usage_totals_backfill(connection, space).await
}

/// Asserts the rebuilt totals hold exactly one row per derived group.
async fn verify_usage_totals_backfill(
    connection: &mut PgConnection,
    space: Id,
) -> Result<(), MigrationError> {
    let uuid = *space.as_uuid();
    let totals: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM bot_usage_totals WHERE space_id = $1::uuid")
            .bind(uuid)
            .fetch_one(&mut *connection)
            .await?;
    let expected: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM (SELECT 1 FROM runs \
         WHERE space_id = $1::uuid AND started_at IS NOT NULL GROUP BY bot_id) groups",
    )
    .bind(uuid)
    .fetch_one(&mut *connection)
    .await?;
    require(totals == expected, || {
        format!(
            "Space {space} bot_usage_totals backfill has {totals} rows for {expected} started Bot groups"
        )
    })?;
    let costs: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM bot_usage_cost_totals WHERE space_id = $1::uuid")
            .bind(uuid)
            .fetch_one(&mut *connection)
            .await?;
    let expected: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM (SELECT 1 FROM usage_records \
         WHERE space_id = $1::uuid AND bot_id IS NOT NULL \
         GROUP BY acting_user_id, bot_id) groups",
    )
    .bind(uuid)
    .fetch_one(&mut *connection)
    .await?;
    require(costs == expected, || {
        format!(
            "Space {space} bot_usage_cost_totals backfill has {costs} rows for {expected} ledger groups"
        )
    })?;
    Ok(())
}

/// Finishes the schema 70 `bot_workspace_dir_reservations` state on the
/// PostgreSQL migration target: backfills it from the copied `bots`/`computers`
/// rows and legacy meta markers for an N-1/N-2 source, then aligns
/// `meta.workspace_dir_table_seq` with `meta.projection_seq` and — when the
/// target still serves N-1 readers — rewrites the legacy folder maps from the
/// authoritative table.
async fn finalize_workspace_dir_reservations(
    connection: &mut PgConnection,
    space: Id,
    backfill: bool,
    target_min_reader_version: i64,
) -> Result<(), MigrationError> {
    if target_min_reader_version >= BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION {
        if backfill {
            let mut exec = neha_sql::db::DbExec::Postgres {
                conn: connection,
                space_id: Some(*space.as_uuid()),
            };
            neha_record_sql::schema::backfill_workspace_dir_reservations(&mut exec).await?;
            // A contracted Schema 70 target keeps no legacy bridge metadata
            // and no extra `meta` row beyond the copied source markers.
            let mut delete_q = exec.sql();
            delete_q
                .push("DELETE FROM meta WHERE ")
                .where_space()
                .push("key = 'workspace_dir_table_seq'");
            exec.execute(delete_q)
                .await
                .map_err(neha_record_sql::schema::schema_database)?;
        }
        return Ok(());
    }
    let mut exec = neha_sql::db::DbExec::Postgres {
        conn: connection,
        space_id: Some(*space.as_uuid()),
    };
    if backfill {
        neha_record_sql::schema::backfill_workspace_dir_reservations(&mut exec).await?;
    }
    let seq = neha_record_sql::schema::sync_workspace_dir_table_seq_from_meta(&mut exec).await?;
    if let Some(seq) = seq {
        neha_record_sql::schema::rewrite_legacy_workspace_dir_meta(&mut exec, &seq).await?;
    }
    Ok(())
}

/// Backfills schema 76 `memory_tombstones` on the PostgreSQL target from the
/// copied record when the source predates the table. The caller runs this
/// inside its Space-scoped transaction, after `events` landed.
async fn backfill_memory_tombstones_in_transaction(
    connection: &mut PgConnection,
    space: Id,
) -> Result<(), MigrationError> {
    let mut exec = neha_sql::db::DbExec::Postgres {
        conn: connection,
        space_id: Some(*space.as_uuid()),
    };
    neha_record_sql::projection::backfill_memory_tombstones(&mut exec).await?;
    Ok(())
}

/// Backfills the schema 77 event-fact columns and `run_steers` on the
/// PostgreSQL target from the copied record when the source predates them.
/// The caller runs this inside its Space-scoped transaction, after `events`,
/// `runs`, `tasks`, and `standing_works` landed.
async fn backfill_event_facts_in_transaction(
    connection: &mut PgConnection,
    space: Id,
) -> Result<(), MigrationError> {
    let mut exec = neha_sql::db::DbExec::Postgres {
        conn: connection,
        space_id: Some(*space.as_uuid()),
    };
    neha_record_sql::projection::backfill_event_facts(&mut exec).await?;
    neha_record_sql::projection::backfill_run_steers(&mut exec).await?;
    Ok(())
}

/// Backfills the schema 78 `commands.actor_id` column on the PostgreSQL
/// target from the copied receipts' legacy `result["user"]` markers when the
/// source predates it, and proves the pass left no nameable receipt behind.
///
/// The caller runs this inside its Space-scoped transaction, after `commands`
/// landed.
async fn backfill_command_actors_in_transaction(
    connection: &mut PgConnection,
    space: Id,
) -> Result<(), MigrationError> {
    let mut exec = neha_sql::db::DbExec::Postgres {
        conn: connection,
        space_id: Some(*space.as_uuid()),
    };
    neha_record_sql::store::backfill_command_actor_ids(&mut exec).await?;
    let missed = neha_record_sql::store::backfill_command_actor_ids(&mut exec).await?;
    require(missed == 0, || {
        format!("Space {space} command actor backfill left {missed} receipt(s) unnamed")
    })
}

async fn count_target_spaces(
    connection: &mut PgConnection,
    plans: &[TablePlan],
    space: Id,
) -> Result<BTreeMap<String, i64>, MigrationError> {
    if plans.is_empty() {
        return Ok(BTreeMap::new());
    }
    let query = plans
        .iter()
        .map(|plan| {
            let literal = plan.target.replace('\'', "''");
            format!(
                "SELECT '{literal}'::text AS table_name, COUNT(*)::bigint AS row_count \
                 FROM {} WHERE space_id = $1",
                quote_ident(&plan.target)
            )
        })
        .collect::<Vec<_>>()
        .join(" UNION ALL ");
    let rows: Vec<(String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(*space.as_uuid())
        .fetch_all(&mut *connection)
        .await?;
    Ok(rows.into_iter().collect())
}

async fn non_empty_space_tables(
    connection: &mut PgConnection,
    tables: &[&str],
    space: Id,
) -> Result<BTreeSet<String>, MigrationError> {
    if tables.is_empty() {
        return Ok(BTreeSet::new());
    }
    let query = tables
        .iter()
        .map(|table| {
            let literal = table.replace('\'', "''");
            format!(
                "SELECT '{literal}'::text AS table_name \
                 FROM (SELECT 1 FROM {} WHERE space_id = $1::uuid LIMIT 1) AS _x",
                quote_ident(table)
            )
        })
        .collect::<Vec<_>>()
        .join(" UNION ALL ");
    let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
        .bind(*space.as_uuid())
        .fetch_all(&mut *connection)
        .await?;
    Ok(rows.into_iter().collect())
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

async fn migrated_archive_due(
    connection: &mut PgConnection,
    space: Id,
    now: Timestamp,
    policy: WorkspaceArchivePolicy,
) -> Result<Option<Timestamp>, MigrationError> {
    set_space_scope(connection, space).await?;
    let mut exec = neha_sql::db::DbExec::Postgres {
        conn: connection,
        space_id: Some(*space.as_uuid()),
    };
    Ok(neha_record_sql::store::archive::earliest_archive_due(&mut exec, policy, now).await?)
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
    let mut optional_tables: Vec<&str> = Vec::with_capacity(1 + V54_TABLE_RENAMES.len());
    optional_tables.push("space_worker_cleanups");
    optional_tables.extend(V54_TABLE_RENAMES.into_iter().map(|(legacy, _)| legacy));
    let existing_optional = existing_tables(owner_tx, &optional_tables).await?;

    let mut candidates: Vec<&str> = Vec::with_capacity(plans.len() + existing_optional.len());
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for plan in plans {
        if seen.insert(plan.target.as_str()) {
            candidates.push(plan.target.as_str());
        }
    }
    for table in &optional_tables {
        if existing_optional.contains(*table) && seen.insert(*table) {
            candidates.push(*table);
        }
    }
    let non_empty = non_empty_space_tables(owner_tx, &candidates, space).await?;
    if non_empty.is_empty() {
        return Ok(());
    }

    for plan in plans.iter().rev() {
        if !non_empty.contains(plan.target.as_str()) {
            continue;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {} WHERE space_id = $1::uuid",
            quote_ident(&plan.target)
        )))
        .bind(*space.as_uuid())
        .execute(&mut *owner_tx)
        .await?;
    }
    if non_empty.contains("space_worker_cleanups") {
        sqlx::query("DELETE FROM space_worker_cleanups WHERE space_id = $1::uuid")
            .bind(*space.as_uuid())
            .execute(&mut *owner_tx)
            .await?;
    }
    // On an expanded pre-contract target, reverse DELETE triggers on clean
    // tables already mirror deletes into `proj_*`; also drain any stray legacy
    // rows if a partial prior run left them behind.
    for (legacy, _) in V54_TABLE_RENAMES {
        if !non_empty.contains(legacy) {
            continue;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {} WHERE space_id = $1::uuid",
            quote_ident(legacy)
        )))
        .bind(*space.as_uuid())
        .execute(&mut *owner_tx)
        .await?;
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
    let mut optional_tables: Vec<&str> =
        Vec::with_capacity(1 + V54_TABLE_RENAMES.len() + V69_TABLES.len() + V70_TABLES.len());
    optional_tables.push("space_worker_cleanups");
    optional_tables.extend(V54_TABLE_RENAMES.into_iter().map(|(legacy, _)| legacy));
    optional_tables.extend(V69_TABLES);
    optional_tables.extend(V70_TABLES);

    let non_empty = {
        let mut tx = owner.begin().await?;
        set_space_scope(&mut tx, space).await?;
        let existing_optional = existing_tables(&mut tx, &optional_tables).await?;
        let mut candidates: Vec<&str> = Vec::with_capacity(plans.len() + existing_optional.len());
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for plan in plans {
            if seen.insert(plan.target.as_str()) {
                candidates.push(plan.target.as_str());
            }
        }
        for table in &optional_tables {
            if existing_optional.contains(*table) && seen.insert(*table) {
                candidates.push(*table);
            }
        }
        let non_empty = non_empty_space_tables(&mut tx, &candidates, space).await?;
        tx.rollback().await?;
        non_empty
    };
    if non_empty.is_empty() {
        return Ok(());
    }

    for plan in plans.iter().rev() {
        if !non_empty.contains(plan.target.as_str()) {
            continue;
        }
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
    if non_empty.contains("space_worker_cleanups") {
        let mut tx = owner.begin().await?;
        set_space_scope(&mut tx, space).await?;
        sqlx::query("DELETE FROM space_worker_cleanups WHERE space_id = $1::uuid")
            .bind(*space.as_uuid())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    for (legacy, _) in V54_TABLE_RENAMES {
        if !non_empty.contains(legacy) {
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
    // Schema 69 totals are not in `plans` for an N-1/N-2 source, yet the
    // chunked migration may have backfilled them in their own committed
    // transaction before verify failed. Purge them explicitly so no unverified
    // totals remain and the next fresh migration is not rejected.
    for table in V69_TABLES.into_iter().chain(V70_TABLES) {
        if !non_empty.contains(table) || plans.iter().any(|plan| plan.target == table) {
            continue;
        }
        let quoted = quote_ident(table);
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
    if source.should_rebuild_projections() && source.floor_seq > Seq::ZERO {
        return Err(invalid(format!(
            "Space {} has pruned events (floor_seq = {}) and cannot rebuild projections from seq0",
            source.id,
            source.floor_seq.as_i64(),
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

    // An N-1/N-2 source predates schema 69 and carries no totals rows, and a
    // rebuilt projection chain recreates them from the record. Only a direct
    // copy of a schema 69 source lands exact totals rows on its own.
    let backfill_totals = !source.can_copy_v69() || source.should_rebuild_projections();
    // A schema 70 source carries the reservation table and a direct copy lands
    // it; an older source or a rebuilt projection chain needs the backfill or
    // replay to produce the rows.
    let backfill_workspace_dirs = !source.can_copy_v70() && !source.should_rebuild_projections();
    // A schema 76 source carries its tombstones and a direct copy lands them; an
    // older source is backfilled from the copied record, while a rebuilt
    // projection chain recreates them from the replayed events.
    let backfill_tombstones = !source.can_copy_v76() && !source.should_rebuild_projections();
    // A schema 77 source carries its event-fact columns and run_steers rows;
    // an older source is backfilled from the copied record, while a rebuilt
    // projection chain recreates them from the replayed events.
    let backfill_event_facts = !source.can_copy_v77() && !source.should_rebuild_projections();
    // A schema 78 source carries each receipt's actor and a direct copy lands
    // it; an older source is backfilled from the copied `result["user"]` markers.
    let backfill_command_actors = !source.can_copy_v78();
    let atomic_small_resume =
        options.resume && source.total_source_rows() <= RESUME_ATOMIC_ROW_LIMIT;
    let counts = if atomic_small_resume {
        let mut transaction = owner.begin().await?;
        set_space_scope(&mut transaction, source.id).await?;
        delete_space_rows(&mut transaction, plans, source.id).await?;
        for plan in plans {
            if plan.synthetic
                || plan.target == "space_master_keys"
                || source.counts[&plan.source] == 0
            {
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
        if source.should_rebuild_projections() {
            postgres_store::rebuild_projections_in_transaction(&mut transaction, source.id).await?;
        }
        if backfill_totals {
            backfill_usage_totals(&mut transaction, source.id).await?;
        }
        finalize_workspace_dir_reservations(
            &mut transaction,
            source.id,
            backfill_workspace_dirs,
            space_min_reader_version,
        )
        .await?;
        if backfill_tombstones {
            backfill_memory_tombstones_in_transaction(&mut transaction, source.id).await?;
        }
        if backfill_event_facts {
            backfill_event_facts_in_transaction(&mut transaction, source.id).await?;
        }
        if backfill_command_actors {
            backfill_command_actors_in_transaction(&mut transaction, source.id).await?;
        }
        let counts = verify_space_in_transaction(
            source,
            plans,
            &key_plan,
            true,
            archive_policy,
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
                if plan.synthetic
                    || plan.target == "space_master_keys"
                    || source.counts[&plan.source] == 0
                {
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
            if source.should_rebuild_projections() {
                let mut tx = runtime.begin().await?;
                postgres_store::rebuild_projections_in_transaction(&mut tx, source.id).await?;
                tx.commit().await?;
            }
            if backfill_totals {
                let mut tx = runtime.begin().await?;
                set_space_scope(&mut tx, source.id).await?;
                backfill_usage_totals(&mut tx, source.id).await?;
                tx.commit().await?;
            }
            {
                let mut tx = runtime.begin().await?;
                set_space_scope(&mut tx, source.id).await?;
                finalize_workspace_dir_reservations(
                    &mut tx,
                    source.id,
                    backfill_workspace_dirs,
                    space_min_reader_version,
                )
                .await?;
                if backfill_tombstones {
                    backfill_memory_tombstones_in_transaction(&mut tx, source.id).await?;
                }
                if backfill_event_facts {
                    backfill_event_facts_in_transaction(&mut tx, source.id).await?;
                }
                if backfill_command_actors {
                    backfill_command_actors_in_transaction(&mut tx, source.id).await?;
                }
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
    let counts =
        verify_space_in_transaction(source, plans, &key_plan, false, archive_policy, connection)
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
    let rebuild_projections = source.should_rebuild_projections();
    let backfill_event_facts = !source.can_copy_v77() && !rebuild_projections;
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
        let archive_due =
            migrated_archive_due(connection, source.id, pg_now, archive_policy).await?;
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
    let target_counts = count_target_spaces(connection, plans, source.id).await?;
    let mut counts = Vec::with_capacity(plans.len());
    for plan in plans {
        let source_count = if plan.synthetic {
            if plan.target == "space_cursors" { 1 } else { 0 }
        } else {
            source.counts[&plan.source]
        };
        let target = target_counts
            .get(&plan.target)
            .copied()
            .ok_or_else(|| invalid(format!("missing target row count for {}", plan.target)))?;
        let is_rebuilt_projection = V37_TABLES.contains(&plan.target.as_str())
            || V38_PROJECTION_TABLES.contains(&plan.target.as_str())
            || V50_TABLES.contains(&plan.target.as_str())
            || V51_TABLES.contains(&plan.target.as_str())
            || V52_TABLES.contains(&plan.target.as_str())
            || V56_TABLES.contains(&plan.target.as_str())
            || V59_TABLES.contains(&plan.target.as_str())
            || V60_TABLES.contains(&plan.target.as_str())
            || V76_TABLES.contains(&plan.target.as_str())
            || V77_TABLES.contains(&plan.target.as_str());
        let rebuilt_projections = rebuild_projections && is_rebuilt_projection;
        let backfilled_memory_tombstones = V76_TABLES.contains(&plan.target.as_str())
            && !source.can_copy_v76()
            && !rebuild_projections;
        let backfilled_run_steers = V77_TABLES.contains(&plan.target.as_str())
            && !source.can_copy_v77()
            && !rebuild_projections;
        if plan.target == "meta" && !rebuild_projections {
            let source_keys: BTreeSet<String> =
                sqlx::query_scalar::<_, String>("SELECT key FROM meta")
                    .fetch_all(&mut source_connection)
                    .await?
                    .into_iter()
                    .collect();
            let target_keys: BTreeSet<String> =
                sqlx::query_scalar::<_, String>("SELECT key FROM meta WHERE space_id = $1::uuid")
                    .bind(*source.id.as_uuid())
                    .fetch_all(&mut *connection)
                    .await?
                    .into_iter()
                    .collect();
            for key in &source_keys {
                require(target_keys.contains(key), || {
                    format!("Space {} target meta lost source marker {key}", source.id)
                })?;
            }
            for key in target_keys.difference(&source_keys) {
                require(
                    [
                        "workspace_dir_table_seq",
                        "used_bot_workspace_dirs",
                        "used_bot_workspace_dirs_by_computer",
                        "used_bot_workspace_dir_owners_by_computer",
                        "used_bot_workspace_dirs_complete_seq",
                    ]
                    .contains(&key.as_str()),
                    || {
                        format!(
                            "Space {} target meta gained unexpected marker {key}",
                            source.id
                        )
                    },
                )?;
            }
        }
        let expected = if plan.target == "space_master_keys" {
            match &key_plan.transfer {
                KeyTransfer::Copy { .. } => source_count,
                KeyTransfer::Seal { .. } => 1,
                KeyTransfer::File(_) | KeyTransfer::None => 0,
            }
        } else if plan.target == "space_next_wakeups" {
            i64::from(next_wakeup.is_some())
        } else if (plan.target == "meta" && !rebuild_projections)
            || rebuilt_projections
            || (rebuild_projections && plan.target == "meta")
            || backfilled_memory_tombstones
            || backfilled_run_steers
        {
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
            || V64_TABLES.contains(&plan.target.as_str())
            || V65_TABLES.contains(&plan.target.as_str())
            || V69_TABLES.contains(&plan.target.as_str())
            || V70_TABLES.contains(&plan.target.as_str())
            || V74_TABLES.contains(&plan.target.as_str())
        {
            let (source_checksum, target_checksum) = if rebuilt_projections {
                let target_checksum = if target == 0 {
                    empty_v37_checksum(plan)
                } else {
                    postgres_v37_checksum(connection, plan, source.id, CHECKSUM_BATCH_ROWS).await?
                };
                (
                    sqlite_v37_checksum(
                        oracle.as_mut().expect("rebuilt projection oracle"),
                        &plan.target,
                        plan,
                        CHECKSUM_BATCH_ROWS,
                        &[],
                    )
                    .await?,
                    target_checksum,
                )
            } else if backfilled_memory_tombstones {
                (
                    sqlite_memory_tombstones_checksum(&mut source_connection, plan).await?,
                    postgres_v37_checksum(connection, plan, source.id, CHECKSUM_BATCH_ROWS).await?,
                )
            } else if backfilled_run_steers {
                (
                    sqlite_run_steers_checksum(&mut source_connection, plan).await?,
                    postgres_v37_checksum(connection, plan, source.id, CHECKSUM_BATCH_ROWS).await?,
                )
            } else if plan.synthetic || (source_count == 0 && target == 0) {
                let empty = empty_v37_checksum(plan);
                (empty.clone(), empty)
            } else {
                let overrides = if backfill_event_facts {
                    event_fact_source_overrides(plan)
                } else {
                    Vec::new()
                };
                (
                    sqlite_v37_checksum(
                        &mut source_connection,
                        &plan.source,
                        plan,
                        CHECKSUM_BATCH_ROWS,
                        &overrides,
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
        let streamed = sqlite_v37_checksum(&mut connection, &plan.source, &plan, 2, &[])
            .await
            .unwrap();
        let one_batch = sqlite_v37_checksum(&mut connection, &plan.source, &plan, 10_000, &[])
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
            let refused = match SourceSpace::load(dir.path(), None).await {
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
        conn.close().await.unwrap();

        let source = SourceSpace::load(dir.path(), None)
            .await
            .expect("a certified N-2 schema 76 source loads");
        assert_eq!(source.schema_version, 76);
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
            !source.rebuild_projections,
            "certified N-2 schema 76 source copies directly without rebuild"
        );
        assert!(
            source
                .columns
                .get("background_processes")
                .is_some_and(|cols| cols.contains("origin_run_id")),
            "a schema 76 source carries the background process origin column"
        );
        assert!(
            !source.columns.contains_key("run_steers"),
            "a schema 76 source predates the run_steers table"
        );
        assert!(
            source
                .columns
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
        assert!(source.columns.contains_key("p2p_peers"));
        assert!(source.columns.contains_key("bot_template_links"));
        assert!(
            source
                .columns
                .get("bots")
                .is_some_and(|cols| cols.contains("starter_prompts_json")),
            "a schema 76 source carries bots.starter_prompts_json"
        );
        assert!(
            source
                .columns
                .get("runs")
                .is_some_and(|cols| cols.contains("usage_web_search_requests")),
            "a schema 76 source carries the schema 66 web-search columns"
        );
        assert!(
            source
                .columns
                .get("computers")
                .is_some_and(|cols| cols.contains("update_policy")),
            "a schema 76 source carries the schema 68 update policy"
        );
        assert!(
            source.can_copy_v70(),
            "a schema 76 source carries the schema 70 reservation table"
        );

        // 3. A schema 76 source missing `page_public_links` triggers projection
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
            .expect("a schema 76 source missing page_public_links falls back to rebuild");
        assert!(
            rebuilt.rebuild_projections,
            "missing page_public_links on schema 76 must trigger projection rebuild"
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
        conn.close().await.unwrap();

        let source = SourceSpace::load(dir.path(), None)
            .await
            .expect("a schema 76 source without newer optional objects loads");
        assert_eq!(source.schema_version, 76);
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
            !source.rebuild_projections,
            "the missing newer columns are treated as empty instead of forcing a rebuild"
        );
        assert!(
            source.columns.contains_key("p2p_peers"),
            "schema 76 carries p2p_peers"
        );
        assert!(
            source.columns.contains_key("bot_template_links"),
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
                .columns
                .get("bots")
                .is_some_and(|cols| cols.contains("starter_prompts_json")),
            "a schema 76 source carries starter prompts"
        );
        assert!(
            source
                .columns
                .get("runs")
                .is_some_and(|cols| cols.contains("usage_web_search_requests")),
            "a schema 76 source carries the web-search usage column"
        );
        assert!(
            source
                .columns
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

        // A pruned schema 76 Space still treats the absent schema 76
        // memory_tombstones table, schema 77 event-fact columns, run_steers
        // table, and runs_queued_at index as empty/default: floor_seq > 0
        // forbids a rebuild, so trusted markers carry the direct copy.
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
        conn.close().await.unwrap();

        let source = SourceSpace::load(dir.path(), None)
            .await
            .expect("a pruned schema 76 source without schema 77/78 objects loads");
        assert_eq!(source.schema_version, 76);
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
        assert_eq!(source.floor_seq, Seq::from_i64(1).unwrap());
        assert!(
            !source.rebuild_projections,
            "pruned schema 76 source copies directly without rebuilding"
        );
        assert!(
            source.columns.contains_key("p2p_peers"),
            "schema 76 carries p2p_peers"
        );
        assert!(
            source.columns.contains_key("bot_template_links"),
            "schema 76 carries bot_template_links"
        );
        assert!(
            source
                .columns
                .get("bots")
                .is_some_and(|cols| cols.contains("starter_prompts_json")),
            "schema 76 carries starter prompts"
        );
        assert!(
            source
                .columns
                .get("runs")
                .is_some_and(|cols| cols.contains("usage_web_search_requests")),
            "the schema 66 usage column remains present"
        );
        assert!(
            source
                .columns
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
        conn.close().await.unwrap();

        let source = SourceSpace::load(dir.path(), None)
            .await
            .expect("a schema 76 source without runs_active_bot_chat loads");
        assert_eq!(source.schema_version, 76);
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
            !source.rebuild_projections,
            "the missing schema 62 index does not force a rebuild"
        );
        assert!(source.can_copy_v63());
        assert!(source.can_copy_v64());
        assert!(source.can_copy_v65());
        assert!(source.can_copy_v69());
        assert!(source.can_copy_v70());
    }
}
