//! Offline logical migration of Space SQLite databases into PostgreSQL.
//!
//! This module owns the source Space loading and trust verification, table-copy
//! plans, streaming checksums, target schema/catalog admission, row copying,
//! backfills, verification, and cleanup SQL. `neha-space` keeps the Home lock,
//! Secrets/key plan, sidecar files, and report; `neha-deployment` keeps Host
//! migration and cross-plane orchestration.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
use sha2::{Digest, Sha256};
use sqlx::postgres::{PgArguments, PgConnection, PgPool};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Arguments as _, Connection, Row, SqliteConnection};
use thiserror::Error;
use uuid::Uuid;

use crate::postgres::schema::{
    BOT_USAGE_COST_TOTALS_BACKFILL_DELETE, BOT_USAGE_COST_TOTALS_BACKFILL_INSERT,
    BOT_USAGE_TOTALS_BACKFILL_DELETE, BOT_USAGE_TOTALS_BACKFILL_INSERT, MIGRATE_READER_ROLE,
    MIGRATE_READER_TABLES,
};
use crate::postgres::{self, PostgresError};
use crate::schema::{
    BOT_TEMPLATE_LINKS_SCHEMA_VERSION, BOT_USAGE_TOTALS_SCHEMA_VERSION,
    BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION, COMMAND_ACTOR_SCHEMA_VERSION,
    DEFERRED_WAKES_SCHEMA_VERSION, DIGEST_WATERMARKS_SCHEMA_VERSION, EVENT_FACTS_SCHEMA_VERSION,
    MEMORY_TOMBSTONES_SCHEMA_VERSION, P2P_PEERS_SCHEMA_VERSION, READ_WATERMARKS_SCHEMA_VERSION,
    RETIRED_V39_TABLES, SCHEMA_VERSION, V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES,
    V42_TABLES, V44_TABLES, V45_TABLES, V50_TABLES, V51_TABLES, V52_TABLES, V54_TABLE_RENAMES,
    V56_TABLES, V58_TABLES, V59_TABLES, V60_TABLES, V61_TABLES, V63_TABLES, V64_TABLES, V65_TABLES,
    V69_TABLES, V70_TABLES, V74_TABLES, V76_TABLES, V77_TABLES, V83_TABLES,
};
use crate::store::{StoreError, sqlite};
use neha_record::config::WorkspaceArchivePolicy;
use neha_record::projection::{
    MARKER_RETIREMENT_SCHEMA_VERSION, MemoryTombstoneBackfill, ProjectionTable, ProjectionTrust,
};

pub const SPACE_SOURCE_TABLES: [&str; 13] = [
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

pub const SPACE_TARGET_ONLY_TABLES: [&str; 2] = ["space_cursors", "space_next_wakeups"];
pub const SPACE_SKIPPED_TABLES: [&str; 12] = [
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
pub fn required_source_tables() -> impl Iterator<Item = &'static str> {
    SPACE_SOURCE_TABLES.into_iter().chain(V37_TABLES)
}

/// Tables from additive schema expansions; an older source may lack them.
pub fn optional_source_tables() -> impl Iterator<Item = &'static str> {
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
        .chain(V83_TABLES)
}

const COPY_BATCH_ROWS: usize = 500;
const DELETE_BATCH_ROWS: i32 = 5_000;
const CHECKSUM_BATCH_ROWS: usize = 1_000;
/// `--resume` over Spaces at or below this total row count runs in a single
/// atomic PostgreSQL transaction so a failed resume rolls back and preserves
/// prior target rows. Larger Spaces use bounded chunked transactions to avoid
/// WAL bloat and `statement_timeout`.
const RESUME_ATOMIC_ROW_LIMIT: i64 = 25_000;

/// An offline Space migration SQL operation failed or found inconsistent data.
#[derive(Debug, Error)]
pub enum MigrationSqlError {
    /// The source, target, or command options are invalid.
    #[error("{0}")]
    Invalid(String),
    /// A database operation failed.
    #[error("database error: {0}")]
    Database(String),
    /// A PostgreSQL pool or schema operation failed.
    #[error("{0}")]
    Postgres(#[from] PostgresError),
    /// A source record could not be replayed.
    #[error("{0}")]
    Store(#[from] StoreError),
    /// A PostgreSQL baseline schema is incompatible.
    #[error("{0}")]
    Schema(#[from] crate::schema::SchemaError),
}

impl From<sqlx::Error> for MigrationSqlError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error.to_string())
    }
}

impl From<crate::store::sql_error::SqlError> for MigrationSqlError {
    fn from(error: crate::store::sql_error::SqlError) -> Self {
        Self::Store(error.into())
    }
}

/// A validated source Space snapshot ready for dry-run verification or migration.
pub struct SpaceSource {
    root: PathBuf,
    database: PathBuf,
    id: Id,
    schema_version: i64,
    max_seq: Seq,
    counts: BTreeMap<String, i64>,
    columns: BTreeMap<String, BTreeSet<String>>,
}

impl SpaceSource {
    /// Returns the persistent Space identifier.
    pub fn id(&self) -> Id {
        self.id
    }

    /// Returns the Space home root that contains this source database.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the source SQLite database path.
    pub fn database(&self) -> &Path {
        &self.database
    }

    /// Returns the source database's schema version.
    pub fn schema_version(&self) -> i64 {
        self.schema_version
    }

    /// Returns the source record's maximum sequence.
    pub fn max_seq(&self) -> Seq {
        self.max_seq
    }

    /// Returns the per-table source row counts.
    pub fn counts(&self) -> &BTreeMap<String, i64> {
        &self.counts
    }

    /// Returns the per-table source column sets.
    pub fn columns(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.columns
    }

    /// Returns `(users, bots, messages)` source counts for reports.
    pub fn summary_counts(&self) -> (usize, usize, usize) {
        let table_count = |clean: &'static str| {
            usize::try_from(self.counts.get(clean).copied().unwrap_or(0)).unwrap_or(0)
        };
        (
            table_count("space_users"),
            table_count("bots"),
            table_count("messages"),
        )
    }

    pub fn total_source_rows(&self) -> i64 {
        self.counts
            .values()
            .fold(0_i64, |acc, count| acc.saturating_add(*count))
    }

    /// A source older than schema 63 has no digest watermark table; the target
    /// starts it empty, exactly as a rebuild would leave a table no event
    /// feeds.
    pub fn can_copy_v63(&self) -> bool {
        self.schema_version >= DIGEST_WATERMARKS_SCHEMA_VERSION
    }

    /// A source older than schema 64 has no P2P peer table; the target starts
    /// it empty, exactly as a rebuild would leave a table no event feeds.
    pub fn can_copy_v64(&self) -> bool {
        self.schema_version >= P2P_PEERS_SCHEMA_VERSION
    }

    /// A source older than schema 65 has no Bot template link table; the
    /// target starts it empty, exactly as a rebuild would leave a table no
    /// event feeds.
    pub fn can_copy_v65(&self) -> bool {
        self.schema_version >= BOT_TEMPLATE_LINKS_SCHEMA_VERSION
    }
    /// A source older than schema 69 has no usage-total tables; the target
    /// starts them empty and the migrate path backfills both from the copied
    /// `runs` and `usage_records` rows.
    pub fn can_copy_v69(&self) -> bool {
        self.schema_version >= BOT_USAGE_TOTALS_SCHEMA_VERSION
    }
    /// A source older than schema 70 has no Bot folder reservation table; the
    /// target starts it empty and the migrate path backfills it from the
    /// copied `bots`/`computers` rows and legacy `meta.used_bot_workspace_dirs*`
    /// markers.
    pub fn can_copy_v70(&self) -> bool {
        self.schema_version >= BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION
    }
    /// A source older than schema 74 has no read watermark table; the target
    /// starts it empty, exactly as a rebuild would leave a table no event feeds.
    pub fn can_copy_v74(&self) -> bool {
        self.schema_version >= READ_WATERMARKS_SCHEMA_VERSION
    }
    /// A source older than schema 76 has no memory tombstone table; the target
    /// starts it empty and the migrate path backfills it from the copied
    /// `events` rows.
    pub fn can_copy_v76(&self) -> bool {
        self.schema_version >= MEMORY_TOMBSTONES_SCHEMA_VERSION
    }
    /// A source older than schema 77 has no `run_steers` table; the target
    /// starts it empty, exactly as a rebuild would leave an event-fed table.
    pub fn can_copy_v77(&self) -> bool {
        self.schema_version >= EVENT_FACTS_SCHEMA_VERSION
    }
    /// A source older than schema 78 has no `commands.actor_id` column; the
    /// migrate path backfills each copied receipt's actor from its legacy
    /// `result["user"]` marker.
    pub fn can_copy_v78(&self) -> bool {
        self.schema_version >= COMMAND_ACTOR_SCHEMA_VERSION
    }
    /// A source older than schema 83 has no deferred wakes table; the target
    /// starts it empty, exactly as a rebuild would leave a table no event
    /// feeds.
    pub fn can_copy_v83(&self) -> bool {
        self.schema_version >= DEFERRED_WAKES_SCHEMA_VERSION
    }
    /// Loads and validates one stopped source Space from SQLite.
    pub async fn load(database: &Path, expected: Option<Id>) -> Result<Self, MigrationSqlError> {
        let root = database
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_default();
        if !database.is_file() {
            return Err(invalid(format!(
                "source Space database is missing: {}",
                database.display()
            )));
        }
        let mut connection = open_sqlite(database).await?;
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

        // Canonical tables are the truth: a source must already be hydrated
        // and trusted at `last_seq` by this build before an offline migration
        // can copy it directly.
        let metadata = sqlite::SqliteStore::read_projection_metadata(&mut connection)
            .await
            .map_err(|error| {
                invalid(format!(
                    "cannot read source projection trust metadata ({error}); restore the Space from a backup or open it with the previous release before migrating"
                ))
            })?;
        match metadata.trust() {
            ProjectionTrust::Fresh | ProjectionTrust::Trusted => {}
            ProjectionTrust::Refuse(reason) => {
                return Err(invalid(format!(
                    "source Space projection state at last_seq={} is not trusted ({reason}); restore the Space from a backup or open it with the previous release before migrating",
                    metadata.last_seq.as_i64()
                )));
            }
        }
        Ok(Self {
            root,
            database: database.to_path_buf(),
            id,
            schema_version,
            max_seq,
            counts,
            columns,
        })
    }

    /// Reads the persisted master-key row, when present.
    pub async fn read_master_key_row(&self) -> Result<Option<MasterKeyRow>, MigrationSqlError> {
        let mut connection = open_sqlite(&self.database).await?;
        let row: Option<(String, Vec<u8>, i64, i64)> = sqlx::query_as(
            "SELECT space_id, ciphertext, created_at, kek_version FROM space_master_keys",
        )
        .fetch_optional(&mut connection)
        .await?;
        Ok(row.map(
            |(space_id, ciphertext, created_at, kek_version)| MasterKeyRow {
                space_id,
                ciphertext,
                created_at,
                kek_version,
            },
        ))
    }

    /// Counts encrypted rows in the source Space's Vault and secrets tables.
    pub async fn count_encrypted_rows(&self) -> Result<i64, MigrationSqlError> {
        let mut connection = open_sqlite(&self.database).await?;
        Ok(sqlx::query_scalar(
            "SELECT (SELECT COUNT(*) FROM vault_values) + (SELECT COUNT(*) FROM space_secrets)",
        )
        .fetch_one(&mut connection)
        .await?)
    }

    /// Validates every planned Space table against the loaded SQLite columns.
    pub fn validate_plans(&self, plans: &[TablePlan]) -> Result<(), MigrationSqlError> {
        for plan in plans {
            validate_source_plan(plan, &self.columns)?;
        }
        Ok(())
    }

    /// Builds PostgreSQL table-copy plans for this Space.
    pub async fn build_plans(
        &self,
        connection: &mut PgConnection,
    ) -> Result<Vec<TablePlan>, MigrationSqlError> {
        build_space_plans(
            connection,
            &self.columns,
            true,
            self.can_copy_v63(),
            self.can_copy_v64(),
            self.can_copy_v65(),
            self.can_copy_v69(),
            self.can_copy_v70(),
            self.can_copy_v74(),
            self.can_copy_v76(),
            self.can_copy_v77(),
            self.can_copy_v83(),
        )
        .await
    }
}

pub async fn open_sqlite(path: &Path) -> Result<SqliteConnection, MigrationSqlError> {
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
) -> Result<i64, MigrationSqlError> {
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
) -> Result<BTreeSet<String>, MigrationSqlError> {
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
) -> Result<BTreeSet<String>, MigrationSqlError> {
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
) -> Result<i64, MigrationSqlError> {
    Ok(sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*) FROM {}",
        quote_ident(table)
    )))
    .fetch_one(&mut *connection)
    .await?)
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

pub struct TableVerification {
    pub table: String,
    pub source_count: i64,
    pub target_count: i64,
    pub source_checksum: Option<String>,
    pub target_checksum: Option<String>,
}

fn primary_key(table: &str) -> Result<&'static [&'static str], MigrationSqlError> {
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
        "deferred_wakes" => Ok(&["bot_id", "chat_id", "thread_key"]),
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
    ) -> Result<(), MigrationSqlError> {
        match self {
            Self::Text(value) => arguments
                .add(value.clone())
                .map_err(|error| invalid(format!("cannot encode SQLite checksum key: {error}"))),
            Self::Integer(value) => arguments
                .add(*value)
                .map_err(|error| invalid(format!("cannot encode SQLite checksum key: {error}"))),
        }
    }

    fn add_postgres(&self, arguments: &mut PgArguments) -> Result<(), MigrationSqlError> {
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

fn key_column<'a>(plan: &'a TablePlan, name: &str) -> Result<&'a TargetColumn, MigrationSqlError> {
    plan.columns
        .iter()
        .find(|column| column.name == name)
        .ok_or_else(|| invalid(format!("missing key column {name} in {}", plan.target)))
}

fn key_expression(
    plan: &TablePlan,
    name: &str,
    postgres: bool,
) -> Result<String, MigrationSqlError> {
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

fn key_order(plan: &TablePlan, postgres: bool) -> Result<String, MigrationSqlError> {
    let mut parts = Vec::new();
    for name in primary_key(&plan.target)? {
        parts.push(key_expression(plan, name, postgres)?);
    }
    Ok(parts.join(", "))
}

fn sqlite_row_key(
    row: &sqlx::sqlite::SqliteRow,
    plan: &TablePlan,
) -> Result<Vec<KeyValue>, MigrationSqlError> {
    let key_names = primary_key(&plan.target)?;
    let mut key = Vec::with_capacity(key_names.len());
    for name in key_names {
        let column = key_column(plan, name)?;
        let value = match column.data_type.as_str() {
            "text" => KeyValue::Text(
                row.try_get::<String, _>(column.name.as_str())
                    .map_err(MigrationSqlError::from)?,
            ),
            "bigint" | "integer" => KeyValue::Integer(
                row.try_get::<i64, _>(column.name.as_str())
                    .map_err(MigrationSqlError::from)?,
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
) -> Result<Vec<KeyValue>, MigrationSqlError> {
    let key_names = primary_key(&plan.target)?;
    let mut key = Vec::with_capacity(key_names.len());
    for name in key_names {
        let column = key_column(plan, name)?;
        let value = match column.data_type.as_str() {
            "text" => KeyValue::Text(
                row.try_get::<String, _>(column.name.as_str())
                    .map_err(MigrationSqlError::from)?,
            ),
            "bigint" => KeyValue::Integer(
                row.try_get::<i64, _>(column.name.as_str())
                    .map_err(MigrationSqlError::from)?,
            ),
            "integer" => KeyValue::Integer(i64::from(
                row.try_get::<i32, _>(column.name.as_str())
                    .map_err(MigrationSqlError::from)?,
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
) -> Result<(), MigrationSqlError> {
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
) -> Result<(), MigrationSqlError> {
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
) -> Result<String, MigrationSqlError> {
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
) -> Result<String, MigrationSqlError> {
    let rows = {
        let mut exec = neha_sql::db::DbExec::Sqlite(connection);
        crate::projection::replay_memory_tombstones(&mut exec, MemoryTombstoneBackfill::default())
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
) -> Result<String, MigrationSqlError> {
    let rows = {
        let mut exec = neha_sql::db::DbExec::Sqlite(connection);
        crate::projection::replay_run_steers(&mut exec, Vec::new()).await?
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
                statuses = crate::store::read::TERMINAL_RUN_STATUSES,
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
) -> Result<String, MigrationSqlError> {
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
const OPTIONAL_SPACE_SOURCE_COLUMNS: [(&str, &str); 38] = [
    ("bots", "starter_prompts_json"),
    ("commands", "actor_id"),
    ("commands", "created_at"),
    ("messages", "files_json"),
    ("messages", "source_channel"),
    ("runs", "finished_at"),
    ("space_settings", "web_search_json"),
    ("space_settings", "limits_json"),
    ("user_preferences", "web_search_json"),
    ("runs", "usage_web_search_requests"),
    ("usage_records", "web_search_requests"),
    ("computers", "update_policy"),
    ("computers", "app_grants_json"),
    ("computers", "require_foreground_consent"),
    ("background_processes", "origin_run_id"),
    ("background_processes", "externally_tainted"),
    ("background_processes", "agent_tool"),
    ("background_processes", "agent_session_id"),
    ("background_processes", "conversation_snapshot"),
    ("tasks", "title"),
    ("tasks", "external_taint"),
    ("tasks", "origin_message_id"),
    ("tasks", "state_reason"),
    ("tasks", "state_history_json"),
    ("runs", "origin_automation_id"),
    ("runs", "queued_at"),
    ("runs", "locale"),
    ("groups", "archived"),
    ("computer_workspace_archives", "multipart_upload_id"),
    ("threads", "archived_at"),
    ("tasks", "archived_at"),
    ("tasks", "state_changed_at"),
    ("threads", "plan_json"),
    ("threads", "plan_updated_at"),
    ("threads", "plan_updated_by"),
    ("chats", "work_plan_json"),
    ("chats", "work_plan_updated_at"),
    ("mcps", "user_oauth_clients_json"),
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
    include_v83: bool,
) -> Result<Vec<TablePlan>, MigrationSqlError> {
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
        .chain(V83_TABLES)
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
            MigrationSqlError::Invalid(format!("PostgreSQL table {table} is missing"))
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
                || ((!include_v77 || !include_projections) && V77_TABLES.contains(&table))
                || (!include_v83 && V83_TABLES.contains(&table)),
        });
    }
    Ok(plans)
}

pub async fn target_columns_map(
    connection: &mut PgConnection,
    tables: &[&str],
) -> Result<BTreeMap<String, Vec<TargetColumn>>, MigrationSqlError> {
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
) -> Result<Vec<TargetColumn>, MigrationSqlError> {
    target_columns_map(connection, &[table])
        .await?
        .remove(table)
        .ok_or_else(|| MigrationSqlError::Invalid(format!("PostgreSQL table {table} is missing")))
}

pub fn validate_source_plan(
    plan: &TablePlan,
    source_columns: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(), MigrationSqlError> {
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
) -> Result<(i64, Option<i64>), MigrationSqlError> {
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
) -> Result<(i64, Option<i64>, bool), MigrationSqlError> {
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
/// schema 78 command actor column, the schema 79 Workspace archive multipart
/// upload column, the schema 80 space limits column, the schema 81 task
/// state columns, the schema 82 application policy columns, the schema 83
/// deferred wakes table, the schema 84 thread/task archive columns, and the
/// schema 86 per-member MCP OAuth client column present.
pub async fn verify_target_space_objects(
    connection: &mut PgConnection,
    space_version: i64,
    space_minimum: i64,
) -> Result<(), MigrationSqlError> {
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
        || !postgres::v79_schema_present(connection).await?
        || !postgres::v80_schema_present(connection).await?
        || !postgres::v81_schema_present(connection).await?
        || !postgres::v82_schema_present(connection).await?
        || !postgres::v83_schema_present(connection).await?
        || !postgres::v84_schema_present(connection).await?
        || !postgres::v86_schema_present(connection).await?
        || !postgres::v87_schema_present(connection).await?
        || !postgres::clean_space_indexes_valid(connection).await?
    {
        return Err(invalid(format!(
            "unsupported PostgreSQL target schema: Space {space_version}/{space_minimum} is missing schema 63/64/65/66/67/68/69/70/71/72/73/74/75/76/77/78/79/80/81/82/83/84/86/87 objects (schema 67 indexes, schema 68 update policy, schema 69 usage-total objects, schema 70 reservation table, schema 71 conversation columns, schema 72 message source column, schema 73 task title/group archive columns, schema 74 read watermarks, schema 75 background process origin, schema 76 memory tombstones, schema 77 event facts, schema 78 command actors, schema 79 Workspace archive multipart uploads, schema 80 space limits, schema 81 task state columns, schema 82 application policy columns, schema 83 deferred wakes, schema 84 thread/task archive columns, schema 86 per-member MCP OAuth client overrides, schema 87 work progress columns) or valid clean indexes; run migrate-schema --expand before migration"
        )));
    }
    Ok(())
}

pub async fn verify_runtime_identity(
    pool: &PgPool,
    expected_role: &str,
) -> Result<(), MigrationSqlError> {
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

pub async fn verify_catalog_identity(pool: &PgPool) -> Result<(), MigrationSqlError> {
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
) -> Result<bool, MigrationSqlError> {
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
) -> Result<BTreeSet<String>, MigrationSqlError> {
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
) -> Result<bool, MigrationSqlError> {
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
        .chain(V83_TABLES)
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
) -> Result<(), MigrationSqlError> {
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
) -> Result<(), MigrationSqlError> {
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
) -> Result<BTreeSet<Id>, MigrationSqlError> {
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

async fn set_space_scope(
    connection: &mut PgConnection,
    space: Id,
) -> Result<(), MigrationSqlError> {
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
) -> Result<(), MigrationSqlError> {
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
) -> Result<(), MigrationSqlError> {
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
/// `meta.workspace_dir_table_seq` with `last_seq` and — when the
/// target still serves N-1 readers — rewrites the legacy folder maps from the
/// authoritative table.
async fn finalize_workspace_dir_reservations(
    connection: &mut PgConnection,
    space: Id,
    backfill: bool,
    target_min_reader_version: i64,
) -> Result<(), MigrationSqlError> {
    if target_min_reader_version >= BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION {
        if backfill {
            let mut exec = neha_sql::db::DbExec::Postgres {
                conn: connection,
                space_id: Some(*space.as_uuid()),
            };
            crate::schema::backfill_workspace_dir_reservations(&mut exec).await?;
            // A contracted Schema 70 target keeps no legacy bridge metadata
            // and no extra `meta` row beyond the copied source markers.
            let mut delete_q = exec.sql();
            delete_q
                .push("DELETE FROM meta WHERE ")
                .where_space()
                .push("key = 'workspace_dir_table_seq'");
            exec.execute(delete_q)
                .await
                .map_err(crate::schema::schema_database)?;
        }
        return Ok(());
    }
    let mut exec = neha_sql::db::DbExec::Postgres {
        conn: connection,
        space_id: Some(*space.as_uuid()),
    };
    if backfill {
        crate::schema::backfill_workspace_dir_reservations(&mut exec).await?;
    }
    let seq = crate::schema::sync_workspace_dir_table_seq_from_meta(&mut exec).await?;
    if let Some(seq) = seq {
        crate::schema::rewrite_legacy_workspace_dir_meta(&mut exec, &seq).await?;
    }
    Ok(())
}

/// Backfills schema 76 `memory_tombstones` on the PostgreSQL target from the
/// copied record when the source predates the table. The caller runs this
/// inside its Space-scoped transaction, after `events` landed.
async fn backfill_memory_tombstones_in_transaction(
    connection: &mut PgConnection,
    space: Id,
) -> Result<(), MigrationSqlError> {
    let mut exec = neha_sql::db::DbExec::Postgres {
        conn: connection,
        space_id: Some(*space.as_uuid()),
    };
    crate::projection::backfill_memory_tombstones(&mut exec).await?;
    Ok(())
}

/// Backfills the schema 77 event-fact columns and `run_steers` on the
/// PostgreSQL target from the copied record when the source predates them.
/// The caller runs this inside its Space-scoped transaction, after `events`,
/// `runs`, `tasks`, and `standing_works` landed.
async fn backfill_event_facts_in_transaction(
    connection: &mut PgConnection,
    space: Id,
) -> Result<(), MigrationSqlError> {
    let mut exec = neha_sql::db::DbExec::Postgres {
        conn: connection,
        space_id: Some(*space.as_uuid()),
    };
    crate::projection::backfill_event_facts(&mut exec).await?;
    crate::projection::backfill_run_steers(&mut exec).await?;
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
) -> Result<(), MigrationSqlError> {
    let mut exec = neha_sql::db::DbExec::Postgres {
        conn: connection,
        space_id: Some(*space.as_uuid()),
    };
    crate::store::backfill_command_actor_ids(&mut exec).await?;
    let missed = crate::store::backfill_command_actor_ids(&mut exec).await?;
    require(missed == 0, || {
        format!("Space {space} command actor backfill left {missed} receipt(s) unnamed")
    })
}

async fn count_target_spaces(
    connection: &mut PgConnection,
    plans: &[TablePlan],
    space: Id,
) -> Result<BTreeMap<String, i64>, MigrationSqlError> {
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
) -> Result<BTreeSet<String>, MigrationSqlError> {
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
) -> Result<i64, MigrationSqlError> {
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
) -> Result<Option<Timestamp>, MigrationSqlError> {
    set_space_scope(connection, space).await?;
    let mut exec = neha_sql::db::DbExec::Postgres {
        conn: connection,
        space_id: Some(*space.as_uuid()),
    };
    Ok(crate::store::archive::earliest_archive_due(&mut exec, policy, now).await?)
}

fn build_copy_batch_query(
    rows: &[sqlx::sqlite::SqliteRow],
    prefix: &str,
    plan: &TablePlan,
    space: Option<Id>,
) -> Result<(String, PgArguments), MigrationSqlError> {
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
) -> Result<Vec<sqlx::sqlite::SqliteRow>, MigrationSqlError> {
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
) -> Result<i64, MigrationSqlError> {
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
) -> Result<i64, MigrationSqlError> {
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
) -> Result<(), MigrationSqlError> {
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
) -> Result<(), MigrationSqlError> {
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
) -> Result<(), MigrationSqlError> {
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

/// The master-key row read from a source Space database.
#[derive(Clone, Debug)]
pub struct MasterKeyRow {
    pub space_id: String,
    pub ciphertext: Vec<u8>,
    pub created_at: i64,
    pub kek_version: i64,
}

/// The master key the migration writes into the target Space.
#[derive(Clone, Debug)]
pub struct MasterKeyWrite {
    pub ciphertext: Vec<u8>,
    pub created_at: i64,
    pub kek_version: i64,
}

/// Target pools and per-Space migration options for [`migrate_space_tables`].
pub struct SpaceTarget<'a> {
    pub owner: &'a PgPool,
    pub runtime: &'a PgPool,
    pub master_key: Option<MasterKeyWrite>,
    pub space_min_reader_version: i64,
    pub resume: bool,
    pub archive_policy: WorkspaceArchivePolicy,
}

async fn write_master_key(
    target: &mut PgConnection,
    space: Id,
    key: &Option<MasterKeyWrite>,
) -> Result<(), MigrationSqlError> {
    let Some(key) = key else {
        return Ok(());
    };
    sqlx::query(
        "INSERT INTO space_master_keys (space_id, ciphertext, created_at, kek_version) \
         VALUES ($1::uuid, $2, $3, $4)",
    )
    .bind(*space.as_uuid())
    .bind(key.ciphertext.as_slice())
    .bind(key.created_at)
    .bind(key.kek_version)
    .execute(&mut *target)
    .await?;
    Ok(())
}

/// Restores the legacy projection markers when an offline migration targets a
/// database that still admits pre-78 readers. The shared writer owns the gate,
/// so a schema-78 source without markers can still migrate into an N-1-compatible
/// PostgreSQL target without leaving that target unable to open.
async fn write_projection_marker(
    target: &mut PgConnection,
    space: Id,
    last_seq: Seq,
) -> Result<(), MigrationSqlError> {
    let mut exec = neha_sql::db::DbExec::Postgres {
        conn: target,
        space_id: Some(*space.as_uuid()),
    };
    crate::projection::writer::write_marker(&mut exec, last_seq).await?;
    Ok(())
}

/// Migrates one stopped Space into PostgreSQL and verifies it.
///
/// Fresh migrations (`!resume`) and large `--resume` runs
/// (`> RESUME_ATOMIC_ROW_LIMIT` source rows) copy in bounded per-batch
/// transactions (`<= COPY_BATCH_ROWS` rows/tx) through `runtime` to avoid
/// single-transaction WAL bloat and `statement_timeout`. Any failure in the
/// chunked path (fresh or large `--resume`) cleans up every partially committed
/// chunk through `owner` via [`delete_space_rows_chunked`] so no unverified
/// rows remain. Small `--resume` runs execute in a single atomic transaction on
/// `owner` (scoped by [`set_space_scope`] under `FORCE RLS`) so a failed resume
/// preserves prior target rows without needing any runtime-role event-delete
/// bypass.
pub async fn migrate_space_tables(
    source: &SpaceSource,
    plans: &[TablePlan],
    target: SpaceTarget<'_>,
) -> Result<Vec<TableVerification>, MigrationSqlError> {
    let SpaceTarget {
        owner,
        runtime,
        master_key,
        space_min_reader_version,
        resume,
        archive_policy,
    } = target;
    let mut source_connection = open_sqlite(&source.database).await?;
    for plan in plans {
        validate_source_plan(plan, &source.columns)?;
    }
    let expected_master_key_rows = i64::from(master_key.is_some());

    // An N-1/N-2 source predates schema 69 and carries no totals rows. Only a
    // direct copy of a schema 69 source lands exact totals rows on its own.
    let backfill_totals = !source.can_copy_v69();
    // A schema 70 source carries the reservation table and a direct copy lands
    // it; an older source needs the backfill to produce the rows.
    let backfill_workspace_dirs = !source.can_copy_v70();
    // A schema 76 source carries its tombstones and a direct copy lands them; an
    // older source is backfilled from the copied record.
    let backfill_tombstones = !source.can_copy_v76();
    // A schema 77 source carries its event-fact columns and run_steers rows;
    // an older source is backfilled from the copied record.
    let backfill_event_facts = !source.can_copy_v77();
    // A schema 78 source carries each receipt's actor and a direct copy lands
    // it; an older source is backfilled from the copied `result["user"]` markers.
    let backfill_command_actors = !source.can_copy_v78();
    let atomic_small_resume = resume && source.total_source_rows() <= RESUME_ATOMIC_ROW_LIMIT;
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
        write_master_key(&mut transaction, source.id, &master_key).await?;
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
        write_projection_marker(&mut transaction, source.id, source.max_seq).await?;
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
            expected_master_key_rows,
            true,
            archive_policy,
            space_min_reader_version < MARKER_RETIREMENT_SCHEMA_VERSION,
            &mut transaction,
        )
        .await?;
        transaction.commit().await?;
        counts
    } else {
        if resume {
            delete_space_rows_chunked(owner, plans, source.id).await?;
        }
        let chunked_outcome: Result<Vec<TableVerification>, MigrationSqlError> = async {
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
                write_master_key(&mut tx, source.id, &master_key).await?;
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
                write_projection_marker(&mut tx, source.id, source.max_seq).await?;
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
                expected_master_key_rows,
                true,
                archive_policy,
                space_min_reader_version < MARKER_RETIREMENT_SCHEMA_VERSION,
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
    Ok(counts)
}

/// Verifies one Space read-only during `--dry-run`.
pub async fn verify_space_target(
    source: &SpaceSource,
    plans: &[TablePlan],
    expected_master_key_rows: i64,
    archive_policy: WorkspaceArchivePolicy,
    target: &mut PgConnection,
) -> Result<Vec<TableVerification>, MigrationSqlError> {
    for plan in plans {
        validate_source_plan(plan, &source.columns)?;
    }
    set_space_scope(target, source.id).await?;
    let target_min_reader: Option<String> = sqlx::query_scalar(
        "SELECT value FROM meta WHERE space_id = $1::uuid AND key = 'min_reader_version'",
    )
    .bind(*source.id.as_uuid())
    .fetch_optional(&mut *target)
    .await?;
    let derive_legacy_projection_markers = target_min_reader
        .as_deref()
        .and_then(|value| value.parse::<i64>().ok())
        .is_some_and(|version| version < MARKER_RETIREMENT_SCHEMA_VERSION);
    verify_space_in_transaction(
        source,
        plans,
        expected_master_key_rows,
        false,
        archive_policy,
        derive_legacy_projection_markers,
        target,
    )
    .await
}

async fn verify_space_in_transaction(
    source: &SpaceSource,
    plans: &[TablePlan],
    expected_master_key_rows: i64,
    write_wakeup: bool,
    archive_policy: WorkspaceArchivePolicy,
    derive_legacy_projection_markers: bool,
    connection: &mut PgConnection,
) -> Result<Vec<TableVerification>, MigrationSqlError> {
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
    let backfill_event_facts = !source.can_copy_v77();
    let base_wakeup = if source.max_seq == Seq::ZERO {
        None
    } else {
        let mut exec = neha_sql::db::DbExec::Postgres {
            conn: connection,
            space_id: Some(*source.id.as_uuid()),
        };
        let (hot, wakeup) =
            crate::store::projection_metadata::hydrate_resume_state(&mut exec, source.max_seq)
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
        // migrated Space whose Hosted Computers carry archive rows or pending
        // deferred wakes must keep those deadlines alongside the replayed
        // Standing/expiry one.
        let archive_due =
            migrated_archive_due(connection, source.id, pg_now, archive_policy).await?;
        let deferred_wake_due = {
            let mut exec = neha_sql::db::DbExec::Postgres {
                conn: connection,
                space_id: Some(*source.id.as_uuid()),
            };
            crate::store::deferred_wake::earliest_deferred_wake_due_at(&mut exec)
                .await
                .map_err(|error| invalid(format!("deferred wakes wakeup lookup failed: {error}")))?
        };
        [base_wakeup, archive_due, deferred_wake_due]
            .into_iter()
            .flatten()
            .min()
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
    let mut source_connection = open_sqlite(&source.database).await?;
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
        let backfilled_memory_tombstones =
            V76_TABLES.contains(&plan.target.as_str()) && !source.can_copy_v76();
        let backfilled_run_steers =
            V77_TABLES.contains(&plan.target.as_str()) && !source.can_copy_v77();
        if plan.target == "meta" {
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
                    (derive_legacy_projection_markers
                        && [
                            "projection_seq",
                            "hot_state_manifest_version",
                            "max_authority_kind_version",
                        ]
                        .contains(&key.as_str()))
                        || [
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
            expected_master_key_rows
        } else if plan.target == "space_next_wakeups" {
            i64::from(next_wakeup.is_some())
        } else if plan.target == "meta" || backfilled_memory_tombstones || backfilled_run_steers {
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
            || V37_TABLES.contains(&plan.target.as_str())
            || V38_TABLES.contains(&plan.target.as_str())
            || V38_PROJECTION_TABLES.contains(&plan.target.as_str())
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
            || V76_TABLES.contains(&plan.target.as_str())
            || V77_TABLES.contains(&plan.target.as_str())
            || V83_TABLES.contains(&plan.target.as_str())
        {
            let (source_checksum, target_checksum) = if backfilled_memory_tombstones {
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

pub fn quote_ident(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

/// Parses a persistent Space identifier.
pub fn parse_id(text: &str) -> Result<Id, MigrationSqlError> {
    text.parse::<Id>()
        .map_err(|_| invalid(format!("{text:?} is not a valid Space id")))
}

/// Builds an invalid-migration error.
pub fn invalid(message: impl Into<String>) -> MigrationSqlError {
    MigrationSqlError::Invalid(message.into())
}

/// Returns `Ok(())` when `condition` holds, otherwise an invalid-migration error.
pub fn require(condition: bool, message: impl FnOnce() -> String) -> Result<(), MigrationSqlError> {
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
}
