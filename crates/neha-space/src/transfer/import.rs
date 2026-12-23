//! Importing one `neha-space-export/1` archive into a fresh Space.
//!
//! The destination always receives a brand-new `space_id`; no archive is ever
//! merged into an existing Space. Secrets, Vault ciphertext, master keys,
//! events, commands, Host tables, and runtime state are never imported: only
//! the 43 whitelisted business tables, referenced content/Plugin blobs, and
//! the non-secret record markers travel through this module.
//!
//! The archive is consumed with the strict streaming reader in
//! [`super::format`] before the destination becomes visible:
//!
//! * SQLite builds a complete new home in a sibling temporary directory and
//!   renames it to `space_home_dir` only after verification succeeds; any
//!   failure removes the temporary directory.
//! * PostgreSQL writes business table rows in short batched Space-scoped
//!   transactions with Row Level Security (`neha.space_id`) while holding a
//!   temporary `space_leases` sentinel row, holds no database connection during
//!   blob uploads, and commits the finalized identity/record markers in one
//!   short final transaction. Any failure aborts the sentinel heartbeat and
//!   calls `cleanup_postgres_space_rows` before returning the error. Blob
//!   objects already uploaded to the supplied [`Blobs`](neha_blob::blobs::Blobs)
//!   store are left for the deployment to purge from the new Space's blob
//!   prefix.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use neha::id::Id;
use neha::role::Role;
use neha::seq::Seq;
#[cfg(feature = "postgres")]
use neha::time::Timestamp;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection as _, Row as _, SqliteConnection};
use tokio::io::AsyncRead;

use super::format::{
    ArchiveEntryKind, ArchiveReader, BlobKind, EXPORT_TABLES, ExportManifest, MAX_IMPORT_ACCOUNTS,
    MAX_IMPORT_ACTIVE_RUNS, MAX_IMPORT_BOTS, MAX_IMPORT_ROWS, MAX_IMPORT_SPACE_USERS,
    MAX_JSONL_LINE_BYTES, PASSWORD_HASH_PLACEHOLDER, TransferError, content_blob_path, hex_lower,
    is_sha256_hex, plugin_blob_path, validate_manifest,
};

/// The manifest marker this build writes for an imported Space.
const HOT_STATE_MANIFEST_VERSION: &str = neha_record::projection::HOT_STATE_MANIFEST_VERSION;

/// Maximum rows flushed in one PostgreSQL import batch transaction.
#[cfg(feature = "postgres")]
const POSTGRES_IMPORT_MAX_BATCH_ROWS: usize = 500;

/// PostgreSQL wire-protocol bind parameter ceiling (`u16::MAX`).
#[cfg(feature = "postgres")]
const POSTGRES_MAX_BIND_PARAMS: usize = 65_535;

/// Refresh cadence for the temporary `space_leases` sentinel row held during a
/// PostgreSQL import (well inside `CLUSTER_LEASE_TTL_SECS = 15s`).
#[cfg(feature = "postgres")]
const IMPORT_LEASE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

/// The RFC/non-secret fields of one imported table entry.
#[derive(Clone, Debug)]
struct TableStats {
    rows: u64,
    bytes: u64,
    sha256: String,
}

/// The verified digest and length of one imported blob.
#[derive(Clone, Debug)]
struct BlobStats {
    sha256: String,
    size: u64,
}

/// What one successful import created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportSummary {
    /// Number of whitelisted business tables imported (always 42).
    pub tables: usize,
    /// Total number of rows across those tables.
    pub rows: u64,
    /// Number of content and Plugin blobs imported.
    pub blobs: usize,
    /// The imported Space's local Owner account identifier.
    pub owner_account_id: Id,
    /// The source Space identifier recorded in the manifest.
    pub source_space_id: Id,
}

/// The expected JSON scalar kind of one canonical table column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColumnKind {
    Text,
    Integer,
}

/// One canonical non-`space_id` table column in the destination schema.
#[derive(Clone, Debug)]
struct ColumnDef {
    name: String,
    kind: ColumnKind,
}

/// The destination schema of one whitelisted business table.
#[derive(Clone, Debug)]
struct TableSchema {
    table: &'static str,
    columns: Vec<ColumnDef>,
}

impl TableSchema {
    fn column_index(&self, name: &str) -> Result<usize, TransferError> {
        self.columns
            .iter()
            .position(|column| column.name == name)
            .ok_or_else(|| {
                TransferError::database(format!(
                    "target table {} has no canonical column {name}",
                    self.table
                ))
            })
    }
}

/// One scalar cell of a validated table row.
#[derive(Clone, Debug)]
enum Cell {
    Null,
    Text(String),
    Int(i64),
}

/// One validated table row aligned with its [`TableSchema`] columns.
#[derive(Clone, Debug)]
struct Row {
    cells: Vec<Cell>,
}

fn required_text<'a>(
    row: &'a Row,
    schema: &TableSchema,
    name: &str,
) -> Result<&'a str, TransferError> {
    let index = schema.column_index(name)?;
    match row.cells.get(index) {
        Some(Cell::Text(text)) => Ok(text.as_str()),
        _ => Err(TransferError::archive(format!(
            "table {} row has no text value for {name}",
            schema.table
        ))),
    }
}

fn required_int(row: &Row, schema: &TableSchema, name: &str) -> Result<i64, TransferError> {
    let index = schema.column_index(name)?;
    match row.cells.get(index) {
        Some(Cell::Int(value)) => Ok(*value),
        _ => Err(TransferError::archive(format!(
            "table {} row has no integer value for {name}",
            schema.table
        ))),
    }
}

fn optional_text<'a>(
    row: &'a Row,
    schema: &TableSchema,
    name: &str,
) -> Result<Option<&'a str>, TransferError> {
    let index = schema.column_index(name)?;
    match row.cells.get(index) {
        Some(Cell::Null) => Ok(None),
        Some(Cell::Text(text)) => Ok(Some(text.as_str())),
        _ => Err(archive_error(format!(
            "table {} row has no text or null value for {name}",
            schema.table
        ))),
    }
}

fn set_cell(
    row: &mut Row,
    schema: &TableSchema,
    name: &str,
    cell: Cell,
) -> Result<(), TransferError> {
    let index = schema.column_index(name)?;
    let slot = row.cells.get_mut(index).ok_or_else(|| {
        TransferError::database(format!(
            "target table {} row is narrower than its schema",
            schema.table
        ))
    })?;
    *slot = cell;
    Ok(())
}

fn set_text(
    row: &mut Row,
    schema: &TableSchema,
    name: &str,
    value: String,
) -> Result<(), TransferError> {
    set_cell(row, schema, name, Cell::Text(value))
}

fn set_int(
    row: &mut Row,
    schema: &TableSchema,
    name: &str,
    value: i64,
) -> Result<(), TransferError> {
    set_cell(row, schema, name, Cell::Int(value))
}

fn set_null(row: &mut Row, schema: &TableSchema, name: &str) -> Result<(), TransferError> {
    set_cell(row, schema, name, Cell::Null)
}

fn cell_is_null(row: &Row, schema: &TableSchema, name: &str) -> Result<bool, TransferError> {
    let index = schema.column_index(name)?;
    Ok(matches!(row.cells.get(index), Some(Cell::Null)))
}

/// Validates an imported scope's web search configuration.
///
/// The configuration carries no secret: the strict struct refuses any unknown
/// field such as a stray `api_key` or a persisted `has_api_key`, and the
/// ordinary validation keeps a Space or User configuration free of the
/// Deployment-only price and of a malformed SearXNG address.
fn validate_imported_web_search(
    row: &Row,
    schema: &TableSchema,
    table: &str,
) -> Result<(), TransferError> {
    let Some(text) = optional_text(row, schema, "web_search_json")? else {
        return Ok(());
    };
    let config: neha::surface::StoredWebSearchConfig = serde_json::from_str(text)
        .map_err(|error| archive_error(format!("{table}.web_search_json is invalid: {error}")))?;
    config
        .validate(false)
        .map_err(|reason| archive_error(format!("{table}.web_search_json is invalid: {reason}")))?;
    Ok(())
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn archive_error(message: impl Into<String>) -> TransferError {
    TransferError::archive(message.into())
}

fn database_error(error: impl std::fmt::Display) -> TransferError {
    TransferError::database(error)
}

fn schema_for<'a>(
    schemas: &'a [TableSchema],
    table: &str,
) -> Result<&'a TableSchema, TransferError> {
    schemas
        .iter()
        .find(|schema| schema.table == table)
        .ok_or_else(|| TransferError::database(format!("target schema is missing table {table}")))
}

fn table_index(table: &str) -> Result<usize, TransferError> {
    EXPORT_TABLES
        .iter()
        .position(|name| *name == table)
        .ok_or_else(|| TransferError::archive(format!("table {table} is not whitelisted")))
}

fn validate_owner_inputs(
    owner_subject: &str,
    owner_display_name: &str,
) -> Result<(), TransferError> {
    if owner_subject.is_empty() || owner_subject.contains('\0') {
        return Err(TransferError::InvalidDestination(
            "the owner subject is empty or invalid".to_owned(),
        ));
    }
    let trimmed = owner_display_name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > crate::identity::MAX_DISPLAY_NAME_CHARS {
        return Err(TransferError::InvalidDestination(format!(
            "the owner display name must be 1..={} characters",
            crate::identity::MAX_DISPLAY_NAME_CHARS
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Target schema introspection
// ---------------------------------------------------------------------------

fn sqlite_column_kind(declared: &str) -> Option<ColumnKind> {
    let upper = declared.to_ascii_uppercase();
    if upper.contains("INT") {
        Some(ColumnKind::Integer)
    } else if upper.contains("TEXT") || upper.contains("CHAR") || upper.contains("CLOB") {
        Some(ColumnKind::Text)
    } else {
        None
    }
}

async fn sqlite_schemas(conn: &mut SqliteConnection) -> Result<Vec<TableSchema>, TransferError> {
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *conn)
        .await?;
    if version != neha_record_sql::schema::SCHEMA_VERSION {
        return Err(database_error(format!(
            "target SQLite schema version {version} is not this build's {}",
            neha_record_sql::schema::SCHEMA_VERSION
        )));
    }
    let mut schemas = Vec::with_capacity(EXPORT_TABLES.len());
    for table in EXPORT_TABLES {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA table_info({})",
            quote_ident(table)
        )))
        .fetch_all(&mut *conn)
        .await?;
        if rows.is_empty() {
            return Err(database_error(format!(
                "target SQLite schema is missing table {table}"
            )));
        }
        let mut columns = Vec::with_capacity(rows.len());
        for row in rows {
            let name: String = row.try_get("name")?;
            let declared: String = row.try_get("type")?;
            let kind = sqlite_column_kind(&declared).ok_or_else(|| {
                database_error(format!(
                    "target table {table} column {name} has unsupported type {declared}"
                ))
            })?;
            if name == "space_id" {
                return Err(database_error(format!(
                    "target SQLite table {table} unexpectedly carries space_id"
                )));
            }
            columns.push(ColumnDef { name, kind });
        }
        schemas.push(TableSchema { table, columns });
    }
    Ok(schemas)
}

#[cfg(feature = "postgres")]
async fn postgres_schemas(
    conn: &mut sqlx::postgres::PgConnection,
) -> Result<Vec<TableSchema>, TransferError> {
    let tables_present: bool = sqlx::query_scalar(
        "SELECT EXISTS( \
             SELECT 1 \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
               AND c.relname = 'neha_schema' \
               AND c.relkind IN ('r', 'p', 'v', 'f'))",
    )
    .fetch_one(&mut *conn)
    .await?;
    if !tables_present {
        return Err(database_error(
            "target PostgreSQL schema is not initialized",
        ));
    }
    let versions: Vec<(i64, Option<i64>)> =
        sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
            .fetch_all(&mut *conn)
            .await?;
    if versions.len() != 1 || versions[0].0 != neha_record_sql::schema::SCHEMA_VERSION {
        return Err(database_error(format!(
            "target PostgreSQL schema version is not this build's {}",
            neha_record_sql::schema::SCHEMA_VERSION
        )));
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
    .bind(EXPORT_TABLES)
    .fetch_all(&mut *conn)
    .await?;
    let mut by_table: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for row in rows {
        let table: String = row.try_get("table_name")?;
        let column: String = row.try_get("column_name")?;
        let data_type: String = row.try_get("data_type")?;
        by_table.entry(table).or_default().push((column, data_type));
    }
    let mut schemas = Vec::with_capacity(EXPORT_TABLES.len());
    for table in EXPORT_TABLES {
        let columns = by_table.get(*table).ok_or_else(|| {
            database_error(format!("target PostgreSQL schema is missing table {table}"))
        })?;
        if columns
            .first()
            .map(|(name, data_type)| (name.as_str(), data_type.as_str()))
            != Some(("space_id", "uuid"))
        {
            return Err(database_error(format!(
                "target PostgreSQL table {table} does not start with space_id uuid"
            )));
        }
        let mut canonical = Vec::with_capacity(columns.len().saturating_sub(1));
        for (name, data_type) in columns.iter().skip(1) {
            let kind = match data_type.as_str() {
                "text" => ColumnKind::Text,
                "bigint" | "integer" => ColumnKind::Integer,
                other => {
                    return Err(database_error(format!(
                        "target PostgreSQL table {table} column {name} has unsupported type {other}"
                    )));
                }
            };
            canonical.push(ColumnDef {
                name: name.clone(),
                kind,
            });
        }
        schemas.push(TableSchema {
            table,
            columns: canonical,
        });
    }
    Ok(schemas)
}

// ---------------------------------------------------------------------------
// Row validation and JSONL streaming
// ---------------------------------------------------------------------------

fn parse_row(schema: &TableSchema, line: &[u8], row_number: u64) -> Result<Row, TransferError> {
    let value: Value = serde_json::from_slice(line).map_err(|error| {
        archive_error(format!(
            "table {} row {row_number} is not valid JSON: {error}",
            schema.table
        ))
    })?;
    let mut object = match value {
        Value::Object(object) => object,
        _ => {
            return Err(archive_error(format!(
                "table {} row {row_number} is not a JSON object",
                schema.table
            )));
        }
    };
    if object.len() != schema.columns.len() {
        return Err(archive_error(format!(
            "table {} row {row_number} does not have the canonical column set",
            schema.table
        )));
    }
    let mut cells = Vec::with_capacity(schema.columns.len());
    for column in &schema.columns {
        let Some(value) = object.remove(&column.name) else {
            return Err(archive_error(format!(
                "table {} row {row_number} is missing column {}",
                schema.table, column.name
            )));
        };
        let cell = match (value, column.kind) {
            (Value::Null, _) => Cell::Null,
            (Value::String(text), ColumnKind::Text) => Cell::Text(text),
            (Value::Number(number), ColumnKind::Integer) => {
                let parsed = number
                    .as_i64()
                    .or_else(|| number.as_u64().and_then(|value| i64::try_from(value).ok()));
                let Some(integer) = parsed else {
                    return Err(archive_error(format!(
                        "table {} row {row_number} column {} is not a 64-bit integer",
                        schema.table, column.name
                    )));
                };
                Cell::Int(integer)
            }
            _ => {
                return Err(archive_error(format!(
                    "table {} row {row_number} column {} has the wrong JSON scalar type",
                    schema.table, column.name
                )));
            }
        };
        cells.push(cell);
    }
    Ok(Row { cells })
}

/// Streams one JSONL table entry line by line while hashing every raw byte.
struct TableEntryReader<'a, R> {
    reader: &'a mut ArchiveReader<R>,
    pending: Vec<u8>,
    pending_pos: usize,
    eof: bool,
    hasher: Sha256,
    bytes: u64,
}

impl<'a, R: AsyncRead + Unpin> TableEntryReader<'a, R> {
    fn new(reader: &'a mut ArchiveReader<R>) -> Self {
        Self {
            reader,
            pending: Vec::new(),
            pending_pos: 0,
            eof: false,
            hasher: Sha256::new(),
            bytes: 0,
        }
    }

    async fn next_line(&mut self) -> Result<Option<Vec<u8>>, TransferError> {
        let mut line = Vec::new();
        loop {
            if self.pending_pos < self.pending.len() {
                let rest = &self.pending[self.pending_pos..];
                if let Some(index) = rest.iter().position(|byte| *byte == b'\n') {
                    line.extend_from_slice(&rest[..index]);
                    if line.len() > MAX_JSONL_LINE_BYTES {
                        return Err(archive_error(format!(
                            "a JSONL row exceeds {MAX_JSONL_LINE_BYTES} bytes"
                        )));
                    }
                    self.pending_pos += index + 1;
                    return Ok(Some(line));
                }
                line.extend_from_slice(rest);
                if line.len() > MAX_JSONL_LINE_BYTES {
                    return Err(archive_error(format!(
                        "a JSONL row exceeds {MAX_JSONL_LINE_BYTES} bytes"
                    )));
                }
                self.pending_pos = self.pending.len();
            }
            if self.eof {
                if line.is_empty() {
                    return Ok(None);
                }
                return Ok(Some(line));
            }
            let mut chunk = [0_u8; 8192];
            let read = self.reader.read_chunk(&mut chunk).await?;
            if read == 0 {
                self.eof = true;
                if line.is_empty() {
                    return Ok(None);
                }
                return Ok(Some(line));
            }
            self.hasher.update(&chunk[..read]);
            self.bytes = self
                .bytes
                .checked_add(read as u64)
                .ok_or_else(|| archive_error("table entry size overflow"))?;
            self.pending.clear();
            self.pending.extend_from_slice(&chunk[..read]);
            self.pending_pos = 0;
        }
    }

    fn finish(self) -> (u64, String) {
        let digest = self.hasher.finalize();
        (self.bytes, hex_lower(digest.as_slice()))
    }
}

async fn read_entry_all<R: AsyncRead + Unpin>(
    reader: &mut ArchiveReader<R>,
    size: u64,
) -> Result<Vec<u8>, TransferError> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 16 * 1024];
    loop {
        let read = reader.read_chunk(&mut chunk).await?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    if bytes.len() as u64 != size {
        return Err(archive_error(
            "archive entry byte length differs from its header",
        ));
    }
    Ok(bytes)
}

// ---------------------------------------------------------------------------
// Blob destinations
// ---------------------------------------------------------------------------

enum BlobWriter<'a> {
    Sqlite {
        blobs_dir: &'a Path,
    },
    #[cfg(feature = "postgres")]
    Postgres {
        blobs: &'a neha_blob::blobs::Blobs,
    },
}

fn blob_path(blobs_dir: &Path, relative: &str) -> PathBuf {
    let mut path = blobs_dir.to_path_buf();
    for component in relative.split('/') {
        path.push(component);
    }
    path
}

impl BlobWriter<'_> {
    async fn write_content<R: AsyncRead + Unpin>(
        &self,
        reader: &mut ArchiveReader<R>,
        relative: &str,
    ) -> Result<BlobStats, TransferError> {
        match self {
            Self::Sqlite { blobs_dir } => {
                let path = blob_path(blobs_dir, relative);
                if let Some(parent) = path.parent() {
                    tokio::fs::create_dir_all(parent).await?;
                }
                let mut file = tokio::fs::File::create(&path).await?;
                let mut hasher = Sha256::new();
                let mut size = 0_u64;
                let mut chunk = [0_u8; 64 * 1024];
                loop {
                    let read = reader.read_chunk(&mut chunk).await?;
                    if read == 0 {
                        break;
                    }
                    hasher.update(&chunk[..read]);
                    size = size
                        .checked_add(read as u64)
                        .ok_or_else(|| archive_error("blob size overflow"))?;
                    tokio::io::AsyncWriteExt::write_all(&mut file, &chunk[..read]).await?;
                }
                tokio::io::AsyncWriteExt::flush(&mut file).await?;
                drop(file);
                let digest = hasher.finalize();
                Ok(BlobStats {
                    sha256: hex_lower(digest.as_slice()),
                    size,
                })
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { blobs } => {
                let (sha256, size) = postgres_put_content_blob(
                    blobs,
                    reader,
                    relative,
                    super::format::MAX_BLOB_BYTES,
                )
                .await?;
                Ok(BlobStats { sha256, size })
            }
        }
    }

    async fn write_plugin(
        &self,
        relative: &str,
        digest: &str,
        bytes: &[u8],
    ) -> Result<(), TransferError> {
        match self {
            Self::Sqlite { blobs_dir } => {
                let _ = digest;
                let path = blob_path(blobs_dir, relative);
                if let Some(parent) = path.parent() {
                    tokio::fs::create_dir_all(parent).await?;
                }
                tokio::fs::write(&path, bytes).await?;
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { blobs } => {
                blobs
                    .put_plugin_archive(digest, bytes)
                    .await
                    .map_err(|error| {
                        database_error(format!("blob store failed for {relative}: {error}"))
                    })
            }
        }
    }
}

#[cfg(feature = "postgres")]
async fn postgres_put_content_blob<R: AsyncRead + Unpin>(
    blobs: &neha_blob::blobs::Blobs,
    reader: &mut ArchiveReader<R>,
    relative: &str,
    max_bytes: u64,
) -> Result<(String, u64), TransferError> {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(4);
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let pump = async move {
        let mut chunk = [0_u8; 64 * 1024];
        let outcome = loop {
            match reader.read_chunk(&mut chunk).await {
                Ok(0) => break Ok(()),
                Ok(read) => {
                    let piece = bytes::Bytes::copy_from_slice(&chunk[..read]);
                    if tx.send(Ok(piece)).await.is_err() {
                        break Ok(());
                    }
                }
                Err(error) => {
                    let _ = tx
                        .send(Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "archive entry read failed",
                        )))
                        .await;
                    break Err(error);
                }
            }
        };
        // The content stream ends when the sender closes, not when the pump
        // future is dropped by `join!`: close it explicitly so `put_stream`
        // can finish while this task still polls the join.
        drop(tx);
        outcome
    };
    let put = blobs.put_stream(stream, max_bytes);
    let (pumped, stored) = tokio::join!(pump, put);
    match (pumped, stored) {
        (Err(error), _) => Err(error),
        (Ok(()), Ok(stored)) => Ok((stored.sha256, stored.size)),
        (Ok(()), Err(error)) => Err(database_error(format!(
            "blob store failed for {relative}: {error}"
        ))),
    }
}

// ---------------------------------------------------------------------------
// Database insertion and record markers
// ---------------------------------------------------------------------------

#[cfg(feature = "postgres")]
fn postgres_batch_limit(schema: &TableSchema) -> usize {
    let params_per_row = schema.columns.len().saturating_add(1).max(1);
    POSTGRES_IMPORT_MAX_BATCH_ROWS
        .min(POSTGRES_MAX_BIND_PARAMS / params_per_row)
        .max(1)
}

#[cfg(feature = "postgres")]
struct PostgresBatchInserter<'a> {
    pool: &'a sqlx::PgPool,
    space_id: Id,
    current_schema: Option<TableSchema>,
    buffer: Vec<Row>,
}

#[cfg(feature = "postgres")]
impl<'a> PostgresBatchInserter<'a> {
    fn new(pool: &'a sqlx::PgPool, space_id: Id) -> Self {
        Self {
            pool,
            space_id,
            current_schema: None,
            buffer: Vec::new(),
        }
    }

    async fn push(&mut self, schema: &TableSchema, row: Row) -> Result<(), TransferError> {
        if row.cells.len() != schema.columns.len() {
            return Err(database_error(format!(
                "target table {} row is narrower than its schema",
                schema.table
            )));
        }
        if self
            .current_schema
            .as_ref()
            .is_some_and(|current| current.table != schema.table)
        {
            self.flush().await?;
        }
        if self.current_schema.is_none() {
            self.current_schema = Some(schema.clone());
        }
        let limit = postgres_batch_limit(schema);
        self.buffer.push(row);
        if self.buffer.len() >= limit {
            self.flush().await?;
        }
        Ok(())
    }

    async fn flush(&mut self) -> Result<(), TransferError> {
        let Some(schema) = self.current_schema.as_ref() else {
            return Ok(());
        };
        if self.buffer.is_empty() {
            self.current_schema = None;
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(self.space_id.to_string())
            .execute(&mut *tx)
            .await?;
        postgres_insert_batch(&mut tx, schema, &self.buffer, self.space_id).await?;
        tx.commit().await?;
        self.buffer.clear();
        self.current_schema = None;
        Ok(())
    }
}

enum Backend<'a> {
    Sqlite(&'a mut SqliteConnection),
    #[cfg(feature = "postgres")]
    PostgresBatched(PostgresBatchInserter<'a>),
    #[cfg(feature = "postgres")]
    PostgresTx(&'a mut sqlx::postgres::PgConnection),
}

fn map_insert_error(schema: &TableSchema, error: sqlx::Error) -> TransferError {
    if let Some(database) = error.as_database_error()
        && matches!(
            database.kind(),
            sqlx::error::ErrorKind::UniqueViolation
                | sqlx::error::ErrorKind::ForeignKeyViolation
                | sqlx::error::ErrorKind::NotNullViolation
                | sqlx::error::ErrorKind::CheckViolation
        )
    {
        return TransferError::archive(format!(
            "table {} contains a row that violates a table constraint",
            schema.table
        ));
    }
    TransferError::from(error)
}

async fn sqlite_insert_row(
    conn: &mut SqliteConnection,
    schema: &TableSchema,
    row: &Row,
) -> Result<(), TransferError> {
    if row.cells.len() != schema.columns.len() {
        return Err(database_error(format!(
            "target table {} row is narrower than its schema",
            schema.table
        )));
    }
    let mut query = sqlx::QueryBuilder::<sqlx::Sqlite>::new("INSERT INTO ");
    query.push(quote_ident(schema.table));
    query.push(" (");
    {
        let mut columns = query.separated(", ");
        for column in &schema.columns {
            columns.push(quote_ident(&column.name));
        }
    }
    query.push(") VALUES (");
    {
        let mut values = query.separated(", ");
        for (cell, column) in row.cells.iter().zip(schema.columns.iter()) {
            match cell {
                Cell::Null => match column.kind {
                    ColumnKind::Text => {
                        values.push_bind(None::<String>);
                    }
                    ColumnKind::Integer => {
                        values.push_bind(None::<i64>);
                    }
                },
                Cell::Text(text) => {
                    values.push_bind(text.clone());
                }
                Cell::Int(value) => {
                    values.push_bind(*value);
                }
            }
        }
    }
    query.push(")");
    query
        .build()
        .execute(&mut *conn)
        .await
        .map_err(|error| map_insert_error(schema, error))?;
    Ok(())
}

#[cfg(feature = "postgres")]
async fn postgres_insert_batch(
    conn: &mut sqlx::postgres::PgConnection,
    schema: &TableSchema,
    rows: &[Row],
    space_id: Id,
) -> Result<(), TransferError> {
    if rows.is_empty() {
        return Ok(());
    }
    for row in rows {
        if row.cells.len() != schema.columns.len() {
            return Err(database_error(format!(
                "target table {} row is narrower than its schema",
                schema.table
            )));
        }
    }
    let space_uuid = *space_id.as_uuid();
    let mut query = sqlx::QueryBuilder::<sqlx::Postgres>::new("INSERT INTO ");
    query.push(quote_ident(schema.table));
    query.push(" (space_id");
    for column in &schema.columns {
        query.push(", ");
        query.push(quote_ident(&column.name));
    }
    query.push(") ");
    query.push_values(rows, |mut values, row| {
        values.push_bind(space_uuid);
        for (cell, column) in row.cells.iter().zip(schema.columns.iter()) {
            match cell {
                Cell::Null => match column.kind {
                    ColumnKind::Text => {
                        values.push_bind(None::<String>);
                    }
                    ColumnKind::Integer => {
                        values.push_bind(None::<i64>);
                    }
                },
                Cell::Text(text) => {
                    values.push_bind(text.clone());
                }
                Cell::Int(value) => {
                    values.push_bind(*value);
                }
            }
        }
    });
    query
        .build()
        .persistent(false)
        .execute(&mut *conn)
        .await
        .map_err(|error| map_insert_error(schema, error))?;
    Ok(())
}

fn manifest_markers(
    new_space_id: Id,
    manifest: &ExportManifest,
) -> Result<Vec<(&'static str, String)>, TransferError> {
    let authority = manifest
        .meta
        .max_authority_kind_version
        .parse::<i64>()
        .map_err(|_| archive_error("manifest max_authority_kind_version is not a number"))?;
    if !(0..=neha_record_sql::schema::SCHEMA_VERSION).contains(&authority) {
        return Err(archive_error(format!(
            "manifest max_authority_kind_version {authority} is outside 0..={}",
            neha_record_sql::schema::SCHEMA_VERSION
        )));
    }
    if !neha_record::projection::manifest_version_compatible(Some(
        manifest.meta.hot_state_manifest_version.as_str(),
    )) {
        return Err(archive_error(
            "manifest hot_state_manifest_version is not supported by this build",
        ));
    }
    let last = manifest.meta.last_seq;
    Ok(vec![
        ("space_scope", new_space_id.to_string()),
        (
            "min_reader_version",
            manifest.meta.min_reader_version.to_string(),
        ),
        ("floor_seq", last.to_string()),
        ("projection_seq", last.to_string()),
        (
            "hot_state_manifest_version",
            HOT_STATE_MANIFEST_VERSION.to_owned(),
        ),
        ("max_authority_kind_version", authority.to_string()),
    ])
}

impl Backend<'_> {
    fn is_postgres(&self) -> bool {
        match self {
            Self::Sqlite(_) => false,
            #[cfg(feature = "postgres")]
            Self::PostgresBatched(_) | Self::PostgresTx(_) => true,
        }
    }

    async fn insert_row(
        &mut self,
        schema: &TableSchema,
        row: Row,
        new_space_id: Id,
    ) -> Result<(), TransferError> {
        let _ = new_space_id;
        match self {
            Self::Sqlite(conn) => {
                let conn: &mut SqliteConnection = conn;
                sqlite_insert_row(conn, schema, &row).await
            }
            #[cfg(feature = "postgres")]
            Self::PostgresBatched(batcher) => batcher.push(schema, row).await,
            #[cfg(feature = "postgres")]
            Self::PostgresTx(conn) => {
                let conn: &mut sqlx::postgres::PgConnection = conn;
                postgres_insert_batch(conn, schema, std::slice::from_ref(&row), new_space_id).await
            }
        }
    }

    async fn insert_rows(
        &mut self,
        schema: &TableSchema,
        rows: &[Row],
        new_space_id: Id,
    ) -> Result<(), TransferError> {
        let _ = new_space_id;
        match self {
            Self::Sqlite(conn) => {
                let conn: &mut SqliteConnection = conn;
                for row in rows {
                    sqlite_insert_row(conn, schema, row).await?;
                }
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::PostgresBatched(batcher) => {
                for row in rows {
                    batcher.push(schema, row.clone()).await?;
                }
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::PostgresTx(conn) => {
                let conn: &mut sqlx::postgres::PgConnection = conn;
                let limit = postgres_batch_limit(schema);
                for chunk in rows.chunks(limit) {
                    postgres_insert_batch(conn, schema, chunk, new_space_id).await?;
                }
                Ok(())
            }
        }
    }

    async fn flush_table(&mut self) -> Result<(), TransferError> {
        match self {
            Self::Sqlite(_) => Ok(()),
            #[cfg(feature = "postgres")]
            Self::PostgresBatched(batcher) => batcher.flush().await,
            #[cfg(feature = "postgres")]
            Self::PostgresTx(_) => Ok(()),
        }
    }

    async fn write_markers(
        &mut self,
        new_space_id: Id,
        manifest: &ExportManifest,
    ) -> Result<(), TransferError> {
        let markers = manifest_markers(new_space_id, manifest)?;
        let last = manifest.meta.last_seq;
        match self {
            Self::Sqlite(conn) => {
                let conn: &mut SqliteConnection = conn;
                for (key, value) in markers {
                    sqlx::query(
                        "INSERT INTO meta (key, value) VALUES (?, ?) \
                         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    )
                    .bind(key)
                    .bind(value)
                    .execute(&mut *conn)
                    .await?;
                }
                sqlx::query(
                    "INSERT INTO meta (key, value) VALUES ('last_seq', ?) \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                )
                .bind(last.to_string())
                .execute(&mut *conn)
                .await?;
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::PostgresTx(conn) => {
                let conn: &mut sqlx::postgres::PgConnection = conn;
                let space_uuid = *new_space_id.as_uuid();
                for (key, value) in markers {
                    sqlx::query(
                        "INSERT INTO meta (space_id, key, value) VALUES ($1, $2, $3) \
                         ON CONFLICT(space_id, key) DO UPDATE SET value = excluded.value",
                    )
                    .bind(space_uuid)
                    .bind(key)
                    .bind(value)
                    .execute(&mut *conn)
                    .await?;
                }
                sqlx::query(
                    "INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, $2) \
                     ON CONFLICT(space_id) DO UPDATE SET last_seq = excluded.last_seq",
                )
                .bind(space_uuid)
                .bind(last)
                .execute(&mut *conn)
                .await?;
                // An expanded schema 70 target (physical schema 70 while the
                // global minimum reader is still N-1) is still read by schema
                // 69 Pods and would be reconciled on first schema 70 open or
                // --contract from bots plus legacy meta. Publish the imported
                // live owners and tombstones through the N-1 bridge markers so
                // that reconciliation does not discard the tombstones.
                let global_minimum: i64 =
                    sqlx::query_scalar("SELECT min_reader_version FROM neha_schema")
                        .fetch_one(&mut *conn)
                        .await?;
                if global_minimum < neha::schema::BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION {
                    let seq = last.to_string();
                    let mut exec = neha_sql::db::DbExec::Postgres {
                        conn,
                        space_id: Some(space_uuid),
                    };
                    neha_record_sql::schema::rewrite_legacy_workspace_dir_meta(&mut exec, &seq)
                        .await
                        .map_err(|error| database_error(error.to_string()))?;
                    neha_record_sql::schema::set_workspace_dir_table_seq(
                        &mut exec,
                        Some(seq.as_str()),
                    )
                    .await
                    .map_err(|error| database_error(error.to_string()))?;
                }
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::PostgresBatched(_) => Err(database_error(
                "write_markers must run inside the final PostgreSQL transaction",
            )),
        }
    }

    async fn rebuild_fts(&mut self) -> Result<(), TransferError> {
        match self {
            Self::Sqlite(conn) => {
                let conn: &mut SqliteConnection = conn;
                sqlx::query("DELETE FROM messages_fts")
                    .execute(&mut *conn)
                    .await?;
                sqlx::query(
                    "INSERT INTO messages_fts(rowid, message_id, chat_id, text_folded) \
                     SELECT rowid, message_id, chat_id, text_folded FROM messages",
                )
                .execute(&mut *conn)
                .await?;
                let messages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages")
                    .fetch_one(&mut *conn)
                    .await?;
                let indexed: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages_fts")
                    .fetch_one(&mut *conn)
                    .await?;
                if messages != indexed {
                    return Err(database_error(format!(
                        "rebuilt messages_fts has {indexed} rows for {messages} messages"
                    )));
                }
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::PostgresBatched(_) | Self::PostgresTx(_) => Ok(()),
        }
    }

    /// Rebuilds the schema 69 exact usage totals from the imported `runs`
    /// rows and leaves the (stripped) cost ledger empty.
    ///
    /// The archive never carries `events` or `usage_records`, so the only
    /// authoritative source is the copied `runs` table; the projection
    /// helper's `DELETE` first makes a repeated import of the same Space
    /// idempotent.
    async fn rebuild_usage_totals(&mut self, _new_space_id: Id) -> Result<(), TransferError> {
        match self {
            Self::Sqlite(conn) => {
                let mut exec = neha_record_sql::db::DbExec::Sqlite(conn);
                neha_record_sql::store::projection_metadata::rebuild_usage_totals_in_tx(&mut exec)
                    .await
                    .map_err(|error| database_error(error.to_string()))
            }
            #[cfg(feature = "postgres")]
            Self::PostgresTx(conn) => {
                neha_record_sql::store::postgres::rebuild_usage_totals_in_transaction(
                    conn,
                    _new_space_id,
                )
                .await
                .map_err(|error| database_error(error.to_string()))
            }
            #[cfg(feature = "postgres")]
            Self::PostgresBatched(_) => Err(database_error(
                "rebuild_usage_totals must run inside the final PostgreSQL transaction",
            )),
        }
    }

    /// Rewrites the imported Space's schema 70 folder reservations from the
    /// copied live Bots and the manifest's historical flat folder names (the
    /// remaining entries are tombstones with no recorded owner).
    async fn write_workspace_dir_reservations(
        &mut self,
        _new_space_id: Id,
        new_computer_id: Id,
        reservations: &BTreeMap<String, Option<Id>>,
    ) -> Result<(), TransferError> {
        match self {
            Self::Sqlite(conn) => {
                let conn: &mut SqliteConnection = conn;
                sqlx::query("DELETE FROM bot_workspace_dir_reservations")
                    .execute(&mut *conn)
                    .await?;
                for (folder, owner) in reservations {
                    sqlx::query(
                        "INSERT INTO bot_workspace_dir_reservations \
                         (computer_id, folder_name, owner_bot_id) VALUES (?, ?, ?)",
                    )
                    .bind(new_computer_id.to_string())
                    .bind(folder)
                    .bind(owner.map(|owner| owner.to_string()))
                    .execute(&mut *conn)
                    .await?;
                }
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::PostgresTx(conn) => {
                let conn: &mut sqlx::postgres::PgConnection = conn;
                let space_uuid = *_new_space_id.as_uuid();
                sqlx::query("DELETE FROM bot_workspace_dir_reservations WHERE space_id = $1::uuid")
                    .bind(space_uuid)
                    .execute(&mut *conn)
                    .await?;
                let computer_id = new_computer_id.to_string();
                for (folder, owner) in reservations {
                    sqlx::query(
                        "INSERT INTO bot_workspace_dir_reservations \
                         (space_id, computer_id, folder_name, owner_bot_id) \
                         VALUES ($1::uuid, $2, $3, $4)",
                    )
                    .bind(space_uuid)
                    .bind(&computer_id)
                    .bind(folder)
                    .bind(owner.map(|owner| owner.to_string()))
                    .execute(&mut *conn)
                    .await?;
                }
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::PostgresBatched(_) => Err(database_error(
                "write_workspace_dir_reservations must run inside the final PostgreSQL transaction",
            )),
        }
    }
}

// ---------------------------------------------------------------------------
// Archive ingestion
// ---------------------------------------------------------------------------

struct ParsedArchive {
    manifest: ExportManifest,
    accounts: Vec<Row>,
    space_users: Vec<Row>,
    bots: Vec<Row>,
    rows: u64,
    blobs: usize,
}

struct FinalizedImport {
    owner_account_id: Id,
    source_space_id: Id,
    tables: usize,
    rows: u64,
    blobs: usize,
    last_seq: i64,
}

/// Removes source-Computer bindings and source-machine paths from one
/// Approval card JSON while keeping the card's other fields.
///
/// Historical cards can be opaque or malformed; only a JSON object is
/// rewritten, so an opaque card is preserved verbatim.
fn sanitize_approval_card(text: &str, new_computer_id: Id) -> String {
    let Ok(Value::Object(mut card)) = serde_json::from_str::<Value>(text) else {
        return text.to_owned();
    };
    if card.contains_key("computer") {
        card.insert(
            "computer".to_owned(),
            Value::String(new_computer_id.to_string()),
        );
    }
    for key in [
        "transfer_from",
        "cwd",
        "grant_folder",
        "read_grant_folder",
        "ssh_settings",
        "transfer_from_settings",
        "lasting_scope",
        "lasting_scope_display",
    ] {
        if card.contains_key(key) {
            card.insert(key.to_owned(), Value::Null);
        }
    }
    // A synthetic Computer MCP server identifier is derived from the source
    // Computer; drop it so the historical card cannot resolve to that machine.
    if let Some(Value::String(server)) = card.get("server").cloned()
        && let Ok(id) = server.parse::<Id>()
        && neha::computer::is_computer_mcp_server(id)
    {
        card.insert("server".to_owned(), Value::Null);
    }
    serde_json::to_string(&Value::Object(card)).unwrap_or_else(|_| text.to_owned())
}

fn insert_content_blob_ref(
    table: &str,
    column: &str,
    digest: &str,
    content_blobs: &mut BTreeSet<String>,
) -> Result<(), TransferError> {
    if !is_sha256_hex(digest) {
        return Err(archive_error(format!(
            "table {table} column {column} is not a lowercase SHA-256"
        )));
    }
    content_blobs.insert(digest.to_owned());
    Ok(())
}

/// Collects the content-addressed digest references stored inside one Skill
/// JSON column, using the same legacy-array and modern-object shapes the
/// export format carries.
fn collect_skill_json_refs(
    table: &str,
    column: &str,
    text: &str,
    content_blobs: &mut BTreeSet<String>,
) -> Result<(), TransferError> {
    let parsed: Value = serde_json::from_str(text).map_err(|error| {
        archive_error(format!(
            "table {table} column {column} is not valid JSON: {error}"
        ))
    })?;
    let entries = if column == "scripts_json" {
        match parsed {
            Value::Array(entries) => entries,
            Value::Object(mut object) => {
                if let Some(history) = object.remove("script_safety_history") {
                    let history = history.as_object().ok_or_else(|| {
                        archive_error(format!(
                            "table {table} column {column} script_safety_history is not an object"
                        ))
                    })?;
                    for key in history.keys() {
                        if let Some((_, digest)) = key.rsplit_once('\0')
                            && is_sha256_hex(digest)
                        {
                            content_blobs.insert(digest.to_owned());
                        }
                    }
                }
                match object.remove("scripts") {
                    Some(Value::Array(entries)) => entries,
                    _ => {
                        return Err(archive_error(format!(
                            "table {table} column {column} object has no scripts array"
                        )));
                    }
                }
            }
            _ => {
                return Err(archive_error(format!(
                    "table {table} column {column} is neither a scripts array nor a scripts object"
                )));
            }
        }
    } else {
        match parsed {
            Value::Array(entries) => entries,
            _ => {
                return Err(archive_error(format!(
                    "table {table} column {column} is not a JSON array"
                )));
            }
        }
    };
    for entry in entries {
        let object = entry.as_object().ok_or_else(|| {
            archive_error(format!(
                "table {table} column {column} contains a non-object entry"
            ))
        })?;
        let digest = object.get("sha256").ok_or_else(|| {
            archive_error(format!("table {table} column {column} entry has no sha256"))
        })?;
        let digest = digest.as_str().ok_or_else(|| {
            archive_error(format!(
                "table {table} column {column} sha256 is not a string"
            ))
        })?;
        insert_content_blob_ref(table, column, digest, content_blobs)?;
    }
    Ok(())
}

/// Collects every content blob digest and Plugin package digest that the final
/// imported rows reference, after safety normalization (so cleared in-flight
/// references are not required).
fn collect_row_blob_refs(
    schema: &TableSchema,
    table: &str,
    row: &Row,
    content_blobs: &mut BTreeSet<String>,
    content_sizes: &mut HashMap<String, BTreeSet<u64>>,
    plugin_digests: &mut BTreeSet<String>,
) -> Result<(), TransferError> {
    match table {
        "files" | "file_scopes" | "pages" | "page_versions" => {
            let digest = required_text(row, schema, "sha256")?;
            insert_content_blob_ref(table, "sha256", digest, content_blobs)?;
            let size = required_int(row, schema, "size")?;
            if size < 0 {
                return Err(archive_error(format!(
                    "table {table} column size is negative"
                )));
            }
            content_sizes
                .entry(digest.to_owned())
                .or_default()
                .insert(size as u64);
        }
        "run_actions" => {
            for column in ["image_sha256", "script_sha256"] {
                if let Some(digest) = optional_text(row, schema, column)? {
                    insert_content_blob_ref(table, column, digest, content_blobs)?;
                }
            }
        }
        "skills" => {
            for column in ["scripts_json", "references_json", "assets_json"] {
                let text = required_text(row, schema, column)?;
                collect_skill_json_refs(table, column, text, content_blobs)?;
            }
        }
        "approvals" => {
            let text = required_text(row, schema, "card_json")?;
            // Historical cards may be opaque text; only a valid JSON object's
            // script_sha256 contributes a blob reference.
            if let Ok(parsed) = serde_json::from_str::<Value>(text)
                && let Some(digest) = parsed.get("script_sha256")
            {
                match digest {
                    Value::Null => {}
                    Value::String(digest) => {
                        insert_content_blob_ref(
                            "approvals",
                            "card_json.script_sha256",
                            digest,
                            content_blobs,
                        )?;
                    }
                    _ => {
                        return Err(archive_error(
                            "approvals.card_json script_sha256 is not a string",
                        ));
                    }
                }
            }
        }
        "plugins" => {
            let digest = required_text(row, schema, "digest")?;
            if !is_sha256_hex(digest) {
                return Err(archive_error("plugins.digest is not a lowercase SHA-256"));
            }
            plugin_digests.insert(digest.to_owned());
        }
        _ => {}
    }
    Ok(())
}

struct TransformState {
    new_computer_id: Id,
    cancelled_runs: HashSet<String>,
}

/// Applies the import-side safety normalization for one row.
///
/// Returns whether the row should be inserted; ephemeral Vault entries of a
/// cancelled Run are dropped like a normal RunFinished removes them.
fn apply_inline_transform(
    schema: &TableSchema,
    table: &str,
    row: &mut Row,
    state: &mut TransformState,
) -> Result<bool, TransferError> {
    match table {
        "vault_entries" => {
            if !cell_is_null(row, schema, "ephemeral_run_id")? {
                let run_id = required_text(row, schema, "ephemeral_run_id")?.to_owned();
                if state.cancelled_runs.contains(&run_id) {
                    return Ok(false);
                }
            }
            set_null(row, schema, "sealed_id")?;
        }
        "standing_works" => set_int(row, schema, "paused", 1)?,
        "runs" => {
            let status = required_text(row, schema, "status")?.to_owned();
            if matches!(status.as_str(), "queued" | "running" | "waiting") {
                let run_id = required_text(row, schema, "run_id")?.to_owned();
                if !state.cancelled_runs.contains(&run_id)
                    && state.cancelled_runs.len() >= MAX_IMPORT_ACTIVE_RUNS
                {
                    return Err(archive_error(format!(
                        "archive carries more than {MAX_IMPORT_ACTIVE_RUNS} non-terminal runs"
                    )));
                }
                state.cancelled_runs.insert(run_id);
                set_text(row, schema, "status", "cancelled".to_owned())?;
                for field in [
                    "approval_id",
                    "question_id",
                    "vault_request_id",
                    "waiting_json",
                    "reply_id",
                    "error",
                ] {
                    set_null(row, schema, field)?;
                }
            }
            if !cell_is_null(row, schema, "computer_id")? {
                set_text(
                    row,
                    schema,
                    "computer_id",
                    state.new_computer_id.to_string(),
                )?;
            }
            // Old machine bindings and named directories/grant scopes must not
            // survive into the imported Space.
            set_null(row, schema, "cwd")?;
            set_int(row, schema, "cwd_writable", 0)?;
            set_null(row, schema, "access_json")?;
        }
        "run_actions" => {
            let run_id = required_text(row, schema, "run_id")?.to_owned();
            if state.cancelled_runs.contains(&run_id) {
                set_null(row, schema, "screenshot_generation")?;
                if required_int(row, schema, "finished")? == 0 {
                    set_int(row, schema, "finished", 1)?;
                    set_text(row, schema, "status", "unknown".to_owned())?;
                    set_text(row, schema, "output", String::new())?;
                    set_int(row, schema, "truncated", 0)?;
                    set_int(row, schema, "omitted_bytes", 0)?;
                    set_null(row, schema, "error")?;
                    set_null(row, schema, "shell_json")?;
                    set_null(row, schema, "image_sha256")?;
                }
            }
            if !cell_is_null(row, schema, "computer_id")? {
                set_text(
                    row,
                    schema,
                    "computer_id",
                    state.new_computer_id.to_string(),
                )?;
            }
        }
        "approvals" => {
            if cell_is_null(row, schema, "decided")? && required_int(row, schema, "expired")? == 0 {
                set_int(row, schema, "expired", 1)?;
            }
            let card = required_text(row, schema, "card_json")?.to_owned();
            let sanitized = sanitize_approval_card(&card, state.new_computer_id);
            if sanitized != card {
                set_text(row, schema, "card_json", sanitized)?;
            }
        }
        "approval_rules" => {
            // A computer-scoped rule cannot be pointed at the new Computer
            // (that would broaden its authority) and nulling its Computer
            // would widen it to the Home Computer. A path-scoped rule embeds
            // source-machine paths. Drop both so the User is asked again.
            let scoped = !cell_is_null(row, schema, "computer_id")?
                || !cell_is_null(row, schema, "app_computer_id")?
                || !cell_is_null(row, schema, "path_prefix")?;
            if scoped {
                return Ok(false);
            }
        }
        "questions" => {
            if cell_is_null(row, schema, "decision_json")?
                && required_int(row, schema, "expired")? == 0
                && required_int(row, schema, "closed")? == 0
            {
                set_int(row, schema, "closed", 1)?;
            }
        }
        "tasks" => {
            if !cell_is_null(row, schema, "active_run_id")? {
                set_text(row, schema, "state", "ready".to_owned())?;
                set_null(row, schema, "active_run_id")?;
                set_null(row, schema, "claimed_by_id")?;
            }
        }
        "threads" => {
            let status = required_text(row, schema, "last_run_status")?.to_owned();
            if matches!(status.as_str(), "working" | "waiting") {
                set_text(row, schema, "last_run_status", "idle".to_owned())?;
            }
        }
        "standing_firings" => {
            if !cell_is_null(row, schema, "run_status")? {
                let status = required_text(row, schema, "run_status")?.to_owned();
                if matches!(status.as_str(), "queued" | "running" | "waiting") {
                    set_text(row, schema, "run_status", "cancelled".to_owned())?;
                    set_null(row, schema, "run_error")?;
                }
            }
        }
        "chats" => {
            let status = required_text(row, schema, "status")?.to_owned();
            let active_run = !cell_is_null(row, schema, "active_run_id")?;
            if active_run || matches!(status.as_str(), "working" | "waiting") {
                let failed = required_int(row, schema, "failed")? != 0;
                set_null(row, schema, "active_run_id")?;
                set_null(row, schema, "plan_json")?;
                set_null(row, schema, "waiting_json")?;
                if matches!(status.as_str(), "working" | "waiting") {
                    let next = if failed { "failed" } else { "idle" };
                    set_text(row, schema, "status", next.to_owned())?;
                }
            }
        }
        "groups" => {
            set_text(row, schema, "active_runs_json", "[]".to_owned())?;
            let status = required_text(row, schema, "status")?.to_owned();
            if matches!(status.as_str(), "working" | "waiting") {
                set_text(row, schema, "status", "idle".to_owned())?;
            }
        }
        "bots" => {
            if !cell_is_null(row, schema, "workspace_dir")? {
                let directory = required_text(row, schema, "workspace_dir")?;
                if !neha::folder::is_safe_bot_folder_name(directory) {
                    return Err(archive_error(
                        "bots.workspace_dir is not a safe single folder name",
                    ));
                }
            }
            set_text(
                row,
                schema,
                "computer_id",
                state.new_computer_id.to_string(),
            )?;
            set_int(row, schema, "full_access", 0)?;
            set_text(row, schema, "grants_json", "[]".to_owned())?;
            set_text(row, schema, "read_grants_json", "[]".to_owned())?;
            set_text(row, schema, "computer_access_json", "{}".to_owned())?;
        }
        "space_settings" => {
            let order = serde_json::to_string(&[state.new_computer_id.to_string()])
                .map_err(|error| archive_error(format!("cannot encode computer order: {error}")))?;
            set_text(row, schema, "computer_order_json", order)?;
            validate_imported_web_search(row, schema, "space_settings")?;
        }
        "user_preferences" => {
            validate_imported_web_search(row, schema, "user_preferences")?;
        }
        _ => {}
    }
    Ok(true)
}

async fn consume_archive<R: AsyncRead + Unpin>(
    backend: &mut Backend<'_>,
    blob_writer: &BlobWriter<'_>,
    schemas: &[TableSchema],
    archive: R,
    new_space_id: Id,
    new_computer_id: Id,
) -> Result<ParsedArchive, TransferError> {
    let mut reader = ArchiveReader::open(archive).await?;
    let mut seen_tables: Vec<Option<TableStats>> = (0..EXPORT_TABLES.len()).map(|_| None).collect();
    let mut seen_blobs: HashMap<String, BlobStats> = HashMap::new();
    let mut accounts: Vec<Row> = Vec::new();
    let mut space_users: Vec<Row> = Vec::new();
    let mut bots: Vec<Row> = Vec::new();
    let mut manifest: Option<ExportManifest> = None;
    let mut total_rows = 0_u64;
    let mut next_table = 0_usize;
    let mut saw_blob = false;
    let mut content_blobs: BTreeSet<String> = BTreeSet::new();
    let mut content_sizes: HashMap<String, BTreeSet<u64>> = HashMap::new();
    let mut plugin_digests: BTreeSet<String> = BTreeSet::new();
    let mut transform = TransformState {
        new_computer_id,
        cancelled_runs: HashSet::new(),
    };

    while let Some(header) = reader.next_entry().await? {
        match header.kind {
            ArchiveEntryKind::Table(table) => {
                if saw_blob || manifest.is_some() {
                    return Err(archive_error(
                        "table entries must precede every blob and manifest.json",
                    ));
                }
                let index = table_index(&table)?;
                if index != next_table {
                    return Err(archive_error(
                        "table entries are not in the canonical export order",
                    ));
                }
                next_table = next_table
                    .checked_add(1)
                    .ok_or_else(|| archive_error("table entry count overflow"))?;
                let schema = schemas.get(index).ok_or_else(|| {
                    database_error(format!("target schema has no entry for table {table}"))
                })?;
                let mut lines = TableEntryReader::new(&mut reader);
                let mut rows = 0_u64;
                while let Some(line) = lines.next_line().await? {
                    let next_rows = rows
                        .checked_add(1)
                        .ok_or_else(|| archive_error("table row count overflow"))?;
                    let next_total = total_rows
                        .checked_add(1)
                        .ok_or_else(|| archive_error("table row total overflow"))?;
                    if next_total > MAX_IMPORT_ROWS {
                        return Err(archive_error(format!(
                            "archive carries more than {MAX_IMPORT_ROWS} table rows"
                        )));
                    }
                    match table.as_str() {
                        "accounts" if accounts.len() >= MAX_IMPORT_ACCOUNTS => {
                            return Err(archive_error(format!(
                                "archive carries more than {MAX_IMPORT_ACCOUNTS} accounts rows"
                            )));
                        }
                        "space_users" if space_users.len() >= MAX_IMPORT_SPACE_USERS => {
                            return Err(archive_error(format!(
                                "archive carries more than {MAX_IMPORT_SPACE_USERS} space_users rows"
                            )));
                        }
                        "bots" if bots.len() >= MAX_IMPORT_BOTS => {
                            return Err(archive_error(format!(
                                "archive carries more than {MAX_IMPORT_BOTS} bots rows"
                            )));
                        }
                        _ => {}
                    }
                    rows = next_rows;
                    total_rows = next_total;
                    let mut row = parse_row(schema, &line, rows)?;
                    if !apply_inline_transform(schema, &table, &mut row, &mut transform)? {
                        continue;
                    }
                    collect_row_blob_refs(
                        schema,
                        &table,
                        &row,
                        &mut content_blobs,
                        &mut content_sizes,
                        &mut plugin_digests,
                    )?;
                    match table.as_str() {
                        "accounts" => accounts.push(row),
                        "space_users" => space_users.push(row),
                        // The manifest carries the historical flat folder
                        // reservations and is parsed after the tables. Defer
                        // bots so collision resolution can avoid those
                        // tombstones as well as the live folders.
                        "bots" => bots.push(row),
                        "computers" | "computer_grants" | "account_identities" => {}
                        _ => backend.insert_row(schema, row, new_space_id).await?,
                    }
                }
                backend.flush_table().await?;
                let (bytes, sha256) = lines.finish();
                if bytes != header.size {
                    return Err(archive_error(format!(
                        "table {table} entry byte length differs from its header"
                    )));
                }
                if seen_tables[index]
                    .replace(TableStats {
                        rows,
                        bytes,
                        sha256,
                    })
                    .is_some()
                {
                    return Err(archive_error(format!(
                        "archive repeats table entry {table}"
                    )));
                }
            }
            ArchiveEntryKind::Blob(relative) => {
                if next_table != EXPORT_TABLES.len() || manifest.is_some() {
                    return Err(archive_error(format!(
                        "blob entries must follow all {} table entries",
                        EXPORT_TABLES.len()
                    )));
                }
                saw_blob = true;
                if relative.starts_with("plugins/") {
                    let digest = relative
                        .strip_prefix("plugins/")
                        .and_then(|rest| rest.strip_suffix(".tar.gz"))
                        .ok_or_else(|| {
                            archive_error(format!("invalid plugin blob path {relative}"))
                        })?;
                    let bytes = read_entry_all(&mut reader, header.size).await?;
                    let sha256 = super::format::sha256_hex(&bytes);
                    let files = crate::plugins::decode_stored_archive(&bytes).map_err(|_| {
                        archive_error(format!(
                            "plugin blob {relative} is not a decodable package archive"
                        ))
                    })?;
                    if crate::plugins::digest(&files) != digest {
                        return Err(archive_error(format!(
                            "plugin blob {relative} does not match its package digest"
                        )));
                    }
                    blob_writer.write_plugin(&relative, digest, &bytes).await?;
                    let size = bytes.len() as u64;
                    if seen_blobs
                        .insert(relative.clone(), BlobStats { sha256, size })
                        .is_some()
                    {
                        return Err(archive_error(format!(
                            "archive repeats blob entry {relative}"
                        )));
                    }
                } else {
                    let stats = blob_writer.write_content(&mut reader, &relative).await?;
                    let expected = relative.rsplit('/').next().unwrap_or_default();
                    if stats.sha256 != expected {
                        return Err(archive_error(format!(
                            "blob {relative} bytes do not match its content address"
                        )));
                    }
                    if seen_blobs.insert(relative.clone(), stats).is_some() {
                        return Err(archive_error(format!(
                            "archive repeats blob entry {relative}"
                        )));
                    }
                }
            }
            ArchiveEntryKind::Manifest => {
                if next_table != EXPORT_TABLES.len() {
                    return Err(archive_error(format!(
                        "manifest.json must follow all {} table entries",
                        EXPORT_TABLES.len()
                    )));
                }
                let bytes = read_entry_all(&mut reader, header.size).await?;
                let parsed: ExportManifest = serde_json::from_slice(&bytes).map_err(|error| {
                    archive_error(format!("manifest.json is not valid JSON: {error}"))
                })?;
                validate_manifest(&parsed)?;
                if Seq::from_i64(parsed.meta.last_seq).is_none() {
                    return Err(archive_error("manifest last_seq is not a valid cursor"));
                }
                // Validate the marker strings before consuming further rows.
                let _ = manifest_markers(new_space_id, &parsed)?;
                if manifest.replace(parsed).is_some() {
                    return Err(archive_error("archive repeats manifest.json"));
                }
            }
        }
    }
    reader.finish().await?;
    let manifest = manifest.ok_or_else(|| archive_error("archive has no manifest.json"))?;

    for (index, entry) in manifest.tables.iter().enumerate() {
        let stats = seen_tables
            .get(index)
            .and_then(Option::as_ref)
            .ok_or_else(|| {
                archive_error(format!(
                    "archive is missing the table entry for {}",
                    entry.name
                ))
            })?;
        if stats.rows != entry.rows || stats.bytes != entry.bytes || stats.sha256 != entry.sha256 {
            return Err(archive_error(format!(
                "table {} entry does not match its manifest checksum and size",
                entry.name
            )));
        }
    }
    if seen_tables.iter().any(Option::is_none) {
        return Err(archive_error(format!(
            "archive does not contain all {} whitelisted table entries",
            EXPORT_TABLES.len()
        )));
    }
    if seen_blobs.len() != manifest.blobs.len() {
        return Err(archive_error(
            "archive blob entries do not match the manifest blob list",
        ));
    }
    for blob in &manifest.blobs {
        let stats = seen_blobs.get(&blob.path).ok_or_else(|| {
            archive_error(format!(
                "manifest blob {} is missing from the archive",
                blob.path
            ))
        })?;
        if stats.sha256 != blob.sha256 || stats.size != blob.size {
            return Err(archive_error(format!(
                "blob {} does not match its manifest checksum and size",
                blob.path
            )));
        }
    }
    // Every blob digest referenced by the final rows must travel in both the
    // manifest and the archive. This closes omission of a reference together
    // with its manifest descriptor.
    for digest in &content_blobs {
        let path = content_blob_path(digest)
            .ok_or_else(|| archive_error("an imported row references an invalid content digest"))?;
        let listed = manifest.blobs.iter().any(|blob| {
            blob.kind == BlobKind::Content && blob.path == path && blob.sha256 == *digest
        });
        if !listed || !seen_blobs.contains_key(&path) {
            return Err(archive_error(
                "archive is missing a content blob referenced by its rows",
            ));
        }
    }
    for digest in &plugin_digests {
        let path = plugin_blob_path(digest)
            .ok_or_else(|| archive_error("an imported row references an invalid Plugin digest"))?;
        let listed = manifest.blobs.iter().any(|blob| {
            blob.kind == BlobKind::Plugin
                && blob.path == path
                && blob.digest.as_deref() == Some(digest.as_str())
        });
        if !listed || !seen_blobs.contains_key(&path) {
            return Err(archive_error(
                "archive is missing a Plugin blob referenced by its rows",
            ));
        }
    }
    // A recorded row size must agree with the bytes actually imported.
    for (digest, expected_sizes) in &content_sizes {
        let path = content_blob_path(digest)
            .ok_or_else(|| archive_error("an imported row references an invalid content digest"))?;
        let actual = seen_blobs
            .get(&path)
            .ok_or_else(|| archive_error("a sized content blob is missing from the archive"))?
            .size;
        if expected_sizes.iter().any(|expected| *expected != actual) {
            return Err(archive_error(
                "a row's recorded blob size does not match the imported blob bytes",
            ));
        }
    }
    // The manifest blob list must be exactly the set the final rows reference,
    // so an unreferenced blob cannot ride along in a crafted archive.
    for blob in &manifest.blobs {
        match blob.kind {
            BlobKind::Content => {
                if !content_blobs.contains(&blob.sha256) {
                    return Err(archive_error(
                        "archive carries a content blob not referenced by its rows",
                    ));
                }
            }
            BlobKind::Plugin => {
                let digest = blob.digest.as_deref().ok_or_else(|| {
                    archive_error("archive Plugin blob carries no package digest")
                })?;
                if !plugin_digests.contains(digest) {
                    return Err(archive_error(
                        "archive carries a Plugin blob not referenced by its rows",
                    ));
                }
            }
        }
    }
    let rows = manifest
        .tables
        .iter()
        .try_fold(0_u64, |total, table| total.checked_add(table.rows))
        .ok_or_else(|| archive_error("manifest row count overflow"))?;
    if rows != total_rows {
        return Err(archive_error(
            "manifest table row counts do not match the archive entries",
        ));
    }
    let blobs = manifest.blobs.len();
    Ok(ParsedArchive {
        manifest,
        accounts,
        space_users,
        bots,
        rows,
        blobs,
    })
}

// ---------------------------------------------------------------------------
// Owner, member, computer, and identity normalization
// ---------------------------------------------------------------------------

fn resolve_owner_and_members(
    schema_accounts: &TableSchema,
    schema_users: &TableSchema,
    accounts: &mut [Row],
    space_users: &mut [Row],
    owner_display_name: &str,
) -> Result<(Id, i64), TransferError> {
    let owner_name = owner_display_name.trim().to_owned();
    let mut owner_index: Option<usize> = None;
    for (index, row) in space_users.iter().enumerate() {
        let role_text = required_text(row, schema_users, "role")?;
        let role: Role = role_text.parse().map_err(|_| {
            archive_error(format!("space_users row {} has an unknown role", index + 1))
        })?;
        let user_text = required_text(row, schema_users, "user_id")?;
        user_text.parse::<Id>().map_err(|_| {
            archive_error(format!(
                "space_users row {} has an invalid user identifier",
                index + 1
            ))
        })?;
        if role == Role::Owner && owner_index.replace(index).is_some() {
            return Err(archive_error("archive has more than one Space Owner"));
        }
    }
    let owner_index = owner_index.ok_or_else(|| archive_error("archive has no Space Owner"))?;
    let owner_id_text =
        required_text(&space_users[owner_index], schema_users, "user_id")?.to_owned();
    let owner_account_id: Id = owner_id_text
        .parse()
        .map_err(|_| archive_error("archive Space Owner identifier is invalid"))?;

    let mut owner_account_index: Option<usize> = None;
    let mut account_ids: Vec<(String, usize)> = Vec::with_capacity(accounts.len());
    for (index, row) in accounts.iter().enumerate() {
        let id_text = required_text(row, schema_accounts, "id")?;
        let id: Id = id_text.parse().map_err(|_| {
            archive_error(format!(
                "accounts row {} has an invalid account identifier",
                index + 1
            ))
        })?;
        required_text(row, schema_accounts, "role")?
            .parse::<Role>()
            .map_err(|_| {
                archive_error(format!("accounts row {} has an unknown role", index + 1))
            })?;
        let _ = required_text(row, schema_accounts, "display_name")?;
        let _ = required_text(row, schema_accounts, "password_hash")?;
        let _ = required_int(row, schema_accounts, "is_admin")?;
        let _ = required_int(row, schema_accounts, "created_at")?;
        if id == owner_account_id && owner_account_index.replace(index).is_some() {
            return Err(archive_error(
                "archive has more than one accounts row for the Space Owner",
            ));
        }
        account_ids.push((id_text.to_owned(), index));
    }
    let owner_account_index = owner_account_index
        .ok_or_else(|| archive_error("the Space Owner has no accounts row in the archive"))?;
    let owner_created_at = required_int(
        &accounts[owner_account_index],
        schema_accounts,
        "created_at",
    )?;

    let mut used: HashSet<String> = HashSet::new();
    used.insert(owner_name.to_lowercase());
    let mut resolved: HashMap<String, String> = HashMap::new();
    resolved.insert(owner_id_text, owner_name.clone());
    let mut others: Vec<(String, usize)> = account_ids
        .into_iter()
        .filter(|(_, index)| *index != owner_account_index)
        .collect();
    others.sort_by(|left, right| left.0.cmp(&right.0));
    for (id_text, index) in others {
        let original = required_text(&accounts[index], schema_accounts, "display_name")?.to_owned();
        let mut candidate = original.trim().to_owned();
        if candidate.is_empty() {
            candidate = format!("Member {}", &id_text[..id_text.len().min(8)]);
        }
        if candidate.chars().count() > crate::identity::MAX_DISPLAY_NAME_CHARS {
            candidate = candidate
                .chars()
                .take(crate::identity::MAX_DISPLAY_NAME_CHARS)
                .collect();
        }
        if used.contains(&candidate.to_lowercase()) {
            let base = if original.trim().is_empty() {
                "Member"
            } else {
                original.trim()
            };
            let mut suffix_index: u32 = 1;
            loop {
                let suffix = if suffix_index == 1 {
                    " (archived)".to_owned()
                } else {
                    format!(" (archived {suffix_index})")
                };
                let max_base =
                    crate::identity::MAX_DISPLAY_NAME_CHARS.saturating_sub(suffix.chars().count());
                let trimmed: String = base.chars().take(max_base).collect();
                candidate = format!("{trimmed}{suffix}");
                if !used.contains(&candidate.to_lowercase()) {
                    break;
                }
                suffix_index = suffix_index.checked_add(1).ok_or_else(|| {
                    archive_error("cannot resolve a historical member display name collision")
                })?;
                if suffix_index > 1_000_000 {
                    return Err(archive_error(
                        "cannot resolve a historical member display name collision",
                    ));
                }
            }
        }
        used.insert(candidate.to_lowercase());
        resolved.insert(id_text, candidate);
    }

    for (index, row) in accounts.iter_mut().enumerate() {
        let id_text = required_text(row, schema_accounts, "id")?.to_owned();
        let is_owner = index == owner_account_index;
        let display_name = if is_owner {
            owner_name.clone()
        } else {
            resolved
                .get(&id_text)
                .cloned()
                .ok_or_else(|| archive_error("an accounts row lost its display name resolution"))?
        };
        set_text(row, schema_accounts, "display_name", display_name)?;
        set_text(
            row,
            schema_accounts,
            "password_hash",
            PASSWORD_HASH_PLACEHOLDER.to_owned(),
        )?;
        set_int(row, schema_accounts, "is_admin", i64::from(is_owner))?;
        set_text(
            row,
            schema_accounts,
            "role",
            if is_owner { "owner" } else { "member" }.to_owned(),
        )?;
    }
    for (index, row) in space_users.iter_mut().enumerate() {
        let id_text = required_text(row, schema_users, "user_id")?.to_owned();
        let current_display = required_text(row, schema_users, "display_name")?.to_owned();
        let is_owner = index == owner_index;
        let display_name = if is_owner {
            owner_name.clone()
        } else {
            resolved.get(&id_text).cloned().unwrap_or(current_display)
        };
        set_text(row, schema_users, "display_name", display_name)?;
        set_text(
            row,
            schema_users,
            "role",
            if is_owner { "owner" } else { "member" }.to_owned(),
        )?;
        set_int(row, schema_users, "authenticator", 0)?;
    }
    Ok((owner_account_id, owner_created_at))
}

fn build_computer_row(
    schema: &TableSchema,
    hosted: bool,
    new_computer_id: Id,
    owner_account_id: Id,
) -> Result<Row, TransferError> {
    let mut cells = Vec::with_capacity(schema.columns.len());
    for column in &schema.columns {
        let cell = match column.name.as_str() {
            "computer_id" => Cell::Text(new_computer_id.to_string()),
            "owner_id" => Cell::Text(owner_account_id.to_string()),
            "kind" => Cell::Text(if hosted { "hosted" } else { "local" }.to_owned()),
            "workspace" => {
                if hosted {
                    Cell::Null
                } else {
                    Cell::Text(String::new())
                }
            }
            "name" => Cell::Text(
                if hosted {
                    "Space Computer"
                } else {
                    "This computer"
                }
                .to_owned(),
            ),
            "sharing" => Cell::Text("shared".to_owned()),
            "is_space" => Cell::Int(1),
            "ssh_json" | "execution_policy" | "screen_geometry" | "update_policy" => Cell::Null,
            other => {
                return Err(database_error(format!(
                    "target table computers column {other} has no import value"
                )));
            }
        };
        cells.push(cell);
    }
    Ok(Row { cells })
}

fn build_identity_row(
    schema: &TableSchema,
    owner_account_id: Id,
    owner_subject: &str,
    created_at: i64,
) -> Result<Row, TransferError> {
    let mut cells = Vec::with_capacity(schema.columns.len());
    for column in &schema.columns {
        let cell = match column.name.as_str() {
            "account_id" => Cell::Text(owner_account_id.to_string()),
            "issuer" => Cell::Text(crate::seam::DELEGATED_ISSUER.to_owned()),
            "subject" => Cell::Text(owner_subject.to_owned()),
            "created_at" => Cell::Int(created_at),
            other => {
                return Err(database_error(format!(
                    "target table account_identities column {other} has no import value"
                )));
            }
        };
        cells.push(cell);
    }
    Ok(Row { cells })
}

/// Resolves the imported Bots' folder names after the manifest supplied the
/// archive's historical flat reservations.
///
/// Every source Computer collapses onto one replacement Computer. The first
/// live Bot keeps its recorded folder, but a later live Bot with the same
/// name gets a deterministic unique folder. A renamed folder must avoid both
/// existing live folders and every historical flat name, so it cannot be
/// mistaken for a deleted Bot's tombstone on hydration.
fn resolve_imported_bot_folders(
    schema: &TableSchema,
    bots: &mut [Row],
    used_dirs: &mut Vec<String>,
) -> Result<(), TransferError> {
    let mut reserved: HashSet<String> = used_dirs
        .iter()
        .map(|directory| directory.to_lowercase())
        .collect();
    let mut live_dirs: HashSet<String> = HashSet::new();
    let mut renamed: Vec<String> = Vec::new();
    for row in bots {
        let bot_id_text = required_text(row, schema, "bot_id")?.to_owned();
        let bot_id: Id = bot_id_text
            .parse()
            .map_err(|_| archive_error("bots.bot_id is not an Id"))?;
        let original = if cell_is_null(row, schema, "workspace_dir")? {
            None
        } else {
            let directory = required_text(row, schema, "workspace_dir")?.to_owned();
            if !neha::folder::is_safe_bot_folder_name(&directory) {
                return Err(archive_error(
                    "bots.workspace_dir is not a safe single folder name",
                ));
            }
            Some(directory)
        };
        let effective = original.clone().unwrap_or_else(|| bot_id_text.clone());
        let mut resolved = original;
        if !live_dirs.insert(effective.to_lowercase()) {
            let mut existing: Vec<String> = live_dirs.iter().cloned().collect();
            existing.extend(reserved.iter().cloned());
            let directory = neha::folder::derive_bot_workspace_dir(&effective, bot_id, existing);
            let canonical = directory.to_lowercase();
            if !live_dirs.insert(canonical.clone()) || reserved.contains(&canonical) {
                return Err(archive_error(
                    "could not resolve a colliding imported Bot folder",
                ));
            }
            reserved.insert(canonical);
            renamed.push(directory.clone());
            resolved = Some(directory);
        }
        if let Some(directory) = resolved {
            set_text(row, schema, "workspace_dir", directory)?;
        }
    }
    for directory in renamed {
        if !used_dirs
            .iter()
            .any(|existing| existing.to_lowercase() == directory.to_lowercase())
        {
            used_dirs.push(directory);
        }
    }
    Ok(())
}

/// Builds the normalized schema 70 reservation rows for a freshly imported
/// Space: every live Bot owns its effective folder on the replacement
/// Computer, and every historical folder name left in the manifest that no
/// live Bot claims becomes a tombstone (`owner = None`).
fn imported_workspace_dir_reservations(
    schema: &TableSchema,
    bots: &[Row],
    used_dirs: &[String],
) -> Result<BTreeMap<String, Option<Id>>, TransferError> {
    let mut reservations: BTreeMap<String, Option<Id>> = BTreeMap::new();
    for row in bots {
        let bot_id_text = required_text(row, schema, "bot_id")?.to_owned();
        let bot_id: Id = bot_id_text
            .parse()
            .map_err(|_| archive_error("bots.bot_id is not an Id"))?;
        let folder = if cell_is_null(row, schema, "workspace_dir")? {
            bot_id_text
        } else {
            required_text(row, schema, "workspace_dir")?.to_owned()
        };
        reservations.insert(folder.to_lowercase(), Some(bot_id));
    }
    for directory in used_dirs {
        reservations.entry(directory.to_lowercase()).or_insert(None);
    }
    Ok(reservations)
}

async fn finalize_parsed(
    backend: &mut Backend<'_>,
    schemas: &[TableSchema],
    parsed: ParsedArchive,
    new_space_id: Id,
    new_computer_id: Id,
    owner_subject: &str,
    owner_display_name: &str,
) -> Result<FinalizedImport, TransferError> {
    let ParsedArchive {
        mut manifest,
        mut accounts,
        mut space_users,
        mut bots,
        rows,
        blobs,
    } = parsed;
    let schema_accounts = schema_for(schemas, "accounts")?;
    let schema_users = schema_for(schemas, "space_users")?;
    let schema_bots = schema_for(schemas, "bots")?;
    let schema_computers = schema_for(schemas, "computers")?;
    let schema_identities = schema_for(schemas, "account_identities")?;
    resolve_imported_bot_folders(
        schema_bots,
        &mut bots,
        &mut manifest.meta.used_bot_workspace_dirs,
    )?;
    let reservations = imported_workspace_dir_reservations(
        schema_bots,
        &bots,
        &manifest.meta.used_bot_workspace_dirs,
    )?;
    let (owner_account_id, owner_created_at) = resolve_owner_and_members(
        schema_accounts,
        schema_users,
        &mut accounts,
        &mut space_users,
        owner_display_name,
    )?;
    backend
        .insert_rows(schema_accounts, &accounts, new_space_id)
        .await?;
    backend
        .insert_rows(schema_users, &space_users, new_space_id)
        .await?;
    let computer = build_computer_row(
        schema_computers,
        backend.is_postgres(),
        new_computer_id,
        owner_account_id,
    )?;
    backend
        .insert_row(schema_computers, computer, new_space_id)
        .await?;
    backend
        .insert_rows(schema_bots, &bots, new_space_id)
        .await?;
    let identity = build_identity_row(
        schema_identities,
        owner_account_id,
        owner_subject,
        owner_created_at,
    )?;
    backend
        .insert_row(schema_identities, identity, new_space_id)
        .await?;
    backend.flush_table().await?;
    backend.rebuild_usage_totals(new_space_id).await?;
    backend
        .write_workspace_dir_reservations(new_space_id, new_computer_id, &reservations)
        .await?;
    backend.write_markers(new_space_id, &manifest).await?;
    backend.rebuild_fts().await?;
    Ok(FinalizedImport {
        owner_account_id,
        source_space_id: manifest.source.space_id,
        tables: EXPORT_TABLES.len(),
        rows,
        blobs,
        last_seq: manifest.meta.last_seq,
    })
}

// ---------------------------------------------------------------------------
// Record verification
// ---------------------------------------------------------------------------

fn check_verify_report(
    report: &neha_record_sql::store::projection_metadata::SpaceVerifyReport,
    last_seq: i64,
) -> Result<(), TransferError> {
    if report.last_seq != last_seq
        || report.floor_seq != last_seq
        || report.projection_seq != Some(last_seq)
        || !neha_record::projection::manifest_version_compatible(report.manifest_version.as_deref())
        || report.status != "ok"
    {
        return Err(database_error(format!(
            "imported Space record failed verification (status {})",
            report.status
        )));
    }
    Ok(())
}

async fn verify_sqlite_record(
    conn: &mut SqliteConnection,
    last_seq: i64,
) -> Result<(), TransferError> {
    let report = {
        let mut exec = neha_sql::db::DbExec::Sqlite(conn);
        neha_record_sql::store::projection_metadata::verify_space_record(&mut exec)
            .await
            .map_err(|error| database_error(error.to_string()))?
    };
    check_verify_report(&report, last_seq)
}

#[cfg(feature = "postgres")]
async fn verify_postgres_record(
    conn: &mut sqlx::postgres::PgConnection,
    space_id: Id,
    last_seq: i64,
) -> Result<(), TransferError> {
    let report = {
        let mut exec = neha_sql::db::DbExec::Postgres {
            conn,
            space_id: Some(*space_id.as_uuid()),
        };
        neha_record_sql::store::projection_metadata::verify_space_record(&mut exec)
            .await
            .map_err(|error| database_error(error.to_string()))?
    };
    check_verify_report(&report, last_seq)
}

#[cfg(feature = "postgres")]
async fn write_postgres_next_wakeup(
    conn: &mut sqlx::postgres::PgConnection,
    space_id: Id,
    last_seq: i64,
) -> Result<(), TransferError> {
    let seq = Seq::from_i64(last_seq)
        .ok_or_else(|| archive_error("manifest last_seq is not a valid cursor"))?;
    let next = {
        let mut exec = neha_sql::db::DbExec::Postgres {
            conn,
            space_id: Some(*space_id.as_uuid()),
        };
        let (state, wakeup) =
            neha_record_sql::store::projection_metadata::hydrate_resume_state(&mut exec, seq)
                .await
                .map_err(|error| database_error(error.to_string()))?
                .ok_or_else(|| {
                    archive_error("imported Space state could not be hydrated for wakeup")
                })?;
        wakeup.next_wakeup_at_including_overdue(&state, Timestamp::now())
    };
    let space_uuid = *space_id.as_uuid();
    match next {
        Some(at) => {
            sqlx::query(
                "INSERT INTO space_next_wakeups (space_id, next_due_at) VALUES ($1, $2) \
                 ON CONFLICT(space_id) DO UPDATE SET next_due_at = excluded.next_due_at",
            )
            .bind(space_uuid)
            .bind(at.as_microseconds())
            .execute(&mut *conn)
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM space_next_wakeups WHERE space_id = $1")
                .bind(space_uuid)
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// Imports one archive into a new SQLite Space home.
///
/// The new Space is built in a sibling temporary directory and renamed to
/// `space_home_dir` only after the complete archive, manifest, and imported
/// record verify. The destination must not exist; on any error the temporary
/// directory is removed and `space_home_dir` is left absent. The imported
/// Space has no master key or Postgres identity file: the deployment's normal
/// first open creates them.
pub async fn import_sqlite_archive(
    space_home_dir: &Path,
    archive: impl AsyncRead + Unpin,
    new_space_id: Id,
    owner_subject: &str,
    owner_display_name: &str,
) -> Result<ImportSummary, TransferError> {
    validate_owner_inputs(owner_subject, owner_display_name)?;
    match std::fs::symlink_metadata(space_home_dir) {
        Ok(_) => {
            return Err(TransferError::InvalidDestination(
                "the target Space home already exists".to_owned(),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(TransferError::Io(error)),
    }
    let target = space_home_dir.to_path_buf();
    let file_name = target
        .file_name()
        .ok_or_else(|| {
            TransferError::InvalidDestination("the target Space home needs a name".to_owned())
        })?
        .to_os_string();
    let parent = match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    tokio::fs::create_dir_all(&parent).await?;
    let mut temp_name = file_name;
    temp_name.push(format!(".import-{}", Id::new()));
    let temp = parent.join(temp_name);
    if std::fs::symlink_metadata(&temp).is_ok() {
        return Err(TransferError::InvalidDestination(
            "the temporary import directory already exists".to_owned(),
        ));
    }
    let new_computer_id = Id::new();
    let built = async {
        let home = crate::home::Home::open(&temp).map_err(|error| {
            TransferError::Io(std::io::Error::other(format!(
                "cannot prepare the Space home: {error}"
            )))
        })?;
        let options = SqliteConnectOptions::new()
            .filename(home.db_path())
            .create_if_missing(true)
            .busy_timeout(Duration::from_secs(5));
        let mut conn = SqliteConnection::connect_with(&options).await?;
        neha_record_sql::schema::migrate(&mut conn)
            .await
            .map_err(|error| database_error(error.to_string()))?;
        let blobs_dir = home.blobs_dir();
        let finalized = async {
            let mut tx = conn.begin().await?;
            let schemas = sqlite_schemas(&mut tx).await?;
            let finalized = {
                let mut backend = Backend::Sqlite(&mut tx);
                let blob_writer = BlobWriter::Sqlite {
                    blobs_dir: &blobs_dir,
                };
                let parsed = consume_archive(
                    &mut backend,
                    &blob_writer,
                    &schemas,
                    archive,
                    new_space_id,
                    new_computer_id,
                )
                .await?;
                finalize_parsed(
                    &mut backend,
                    &schemas,
                    parsed,
                    new_space_id,
                    new_computer_id,
                    owner_subject,
                    owner_display_name,
                )
                .await?
            };
            verify_sqlite_record(&mut tx, finalized.last_seq).await?;
            tx.commit().await?;
            Ok::<FinalizedImport, TransferError>(finalized)
        }
        .await?;
        conn.close().await?;
        Ok::<FinalizedImport, TransferError>(finalized)
    }
    .await;
    let temp_for_cleanup = temp.clone();
    let finalized = match built {
        Ok(finalized) => finalized,
        Err(error) => {
            let _ = tokio::fs::remove_dir_all(&temp_for_cleanup).await;
            return Err(error);
        }
    };
    if std::fs::symlink_metadata(&target).is_ok() {
        let _ = tokio::fs::remove_dir_all(&temp_for_cleanup).await;
        return Err(TransferError::InvalidDestination(
            "the target Space home appeared during import".to_owned(),
        ));
    }
    if let Err(error) = tokio::fs::rename(&temp_for_cleanup, &target).await {
        let _ = tokio::fs::remove_dir_all(&temp_for_cleanup).await;
        return Err(TransferError::Io(error));
    }
    Ok(ImportSummary {
        tables: finalized.tables,
        rows: finalized.rows,
        blobs: finalized.blobs,
        owner_account_id: finalized.owner_account_id,
        source_space_id: finalized.source_space_id,
    })
}

/// Returns whether any persisted row already exists for `space_id`.
///
/// Every table carrying a `space_id` column in the active schema is checked
/// under RLS for the requested scope, so a direct helper caller cannot
/// overwrite or later clean up rows that predate the import.
#[cfg(feature = "postgres")]
async fn postgres_space_has_rows(pool: &sqlx::PgPool, space_id: Id) -> Result<bool, TransferError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('neha.space_id', $1, true)")
        .bind(space_id.to_string())
        .execute(&mut *tx)
        .await?;
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid \
         WHERE n.nspname = current_schema() \
           AND c.relkind IN ('r', 'p') \
           AND a.attname = 'space_id' \
           AND a.atttypid = 'uuid'::regtype \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
         ORDER BY c.relname",
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut found = false;
    for table in tables {
        let query = format!(
            "SELECT EXISTS(SELECT 1 FROM {} WHERE space_id = $1)",
            quote_ident(&table)
        );
        let exists: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .bind(*space_id.as_uuid())
            .fetch_one(&mut *tx)
            .await?;
        if exists {
            found = true;
            break;
        }
    }
    tx.rollback().await?;
    Ok(found)
}

/// Holds a temporary `space_leases` sentinel row (`owner_pod_id IS NULL`)
/// while a PostgreSQL import streams table batches and S3 blobs, preventing a
/// restarting Space Pod's `reconcile_spaces()` from opening the Space mid-import.
#[cfg(feature = "postgres")]
struct ImportLeaseHeartbeat {
    handle: Option<tokio::task::JoinHandle<()>>,
}

#[cfg(feature = "postgres")]
impl ImportLeaseHeartbeat {
    async fn acquire(
        pool: &sqlx::PgPool,
        space_id: Id,
    ) -> Result<(Self, uuid::Uuid), TransferError> {
        let import_uuid = uuid::Uuid::new_v4();
        let mut tx = pool.begin().await?;
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space_id.to_string())
            .execute(&mut *tx)
            .await?;
        let inserted: Option<uuid::Uuid> = sqlx::query_scalar(
            "INSERT INTO space_leases \
             (space_id, owner_id, owner_pod_id, fencing_token, heartbeat_at, draining) \
             VALUES ($1, $2, NULL, 1, now(), false) \
             ON CONFLICT (space_id) DO NOTHING \
             RETURNING space_id",
        )
        .bind(*space_id.as_uuid())
        .bind(import_uuid)
        .fetch_optional(&mut *tx)
        .await?;
        if inserted.is_none() {
            let _ = tx.rollback().await;
            return Err(TransferError::InvalidDestination(
                "the target Space identifier already has persisted rows".to_owned(),
            ));
        }
        tx.commit().await?;
        let pool = pool.clone();
        let handle = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(IMPORT_LEASE_HEARTBEAT_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let Ok(mut tx) = pool.begin().await else {
                    continue;
                };
                if sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                    .bind(space_id.to_string())
                    .execute(&mut *tx)
                    .await
                    .is_err()
                {
                    let _ = tx.rollback().await;
                    continue;
                }
                let updated = sqlx::query(
                    "UPDATE space_leases SET heartbeat_at = now() \
                     WHERE space_id = $1 AND owner_id = $2 AND owner_pod_id IS NULL",
                )
                .bind(*space_id.as_uuid())
                .bind(import_uuid)
                .execute(&mut *tx)
                .await;
                match updated {
                    Ok(done) if done.rows_affected() > 0 => {
                        let _ = tx.commit().await;
                    }
                    Ok(_) => {
                        let _ = tx.rollback().await;
                        break;
                    }
                    Err(_) => {
                        let _ = tx.rollback().await;
                        continue;
                    }
                }
            }
        });
        Ok((
            Self {
                handle: Some(handle),
            },
            import_uuid,
        ))
    }

    async fn stop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
            let _ = handle.await;
        }
    }
}

#[cfg(feature = "postgres")]
impl Drop for ImportLeaseHeartbeat {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

#[cfg(feature = "postgres")]
async fn release_import_lease(
    pool: &sqlx::PgPool,
    space_id: Id,
    import_uuid: uuid::Uuid,
) -> Result<(), TransferError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('neha.space_id', $1, true)")
        .bind(space_id.to_string())
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "DELETE FROM space_leases \
         WHERE space_id = $1 AND owner_id = $2 AND owner_pod_id IS NULL",
    )
    .bind(*space_id.as_uuid())
    .bind(import_uuid)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Imports one archive into a new PostgreSQL Space.
///
/// Refuses a `new_space_id` that already has any persisted row before writing
/// or cleaning up anything. Business rows are written in short batched
/// Space-scoped transactions with `set_config('neha.space_id', new_space_id,
/// true)` (Row Level Security enforced) while a temporary `space_leases`
/// sentinel prevents concurrent Space open; zero database connection is held
/// while uploading blobs, and finalized identity/record markers commit in one
/// short final transaction before the sentinel row is removed. On any failure
/// the sentinel heartbeat is stopped and [`cleanup_postgres_space_rows`]
/// removes all committed rows before returning the error. Blobs already
/// uploaded to `blobs` are left for the deployment to purge from the new
/// Space's blob prefix.
#[cfg(feature = "postgres")]
pub async fn import_postgres_archive(
    pool: &sqlx::PgPool,
    blobs: &neha_blob::blobs::Blobs,
    archive: impl AsyncRead + Unpin,
    new_space_id: Id,
    owner_subject: &str,
    owner_display_name: &str,
) -> Result<ImportSummary, TransferError> {
    validate_owner_inputs(owner_subject, owner_display_name)?;
    if postgres_space_has_rows(pool, new_space_id).await? {
        return Err(TransferError::InvalidDestination(
            "the target Space identifier already has persisted rows".to_owned(),
        ));
    }
    let schemas = {
        let mut conn = pool.acquire().await?;
        postgres_schemas(&mut conn).await?
    };
    let (mut lease_heartbeat, import_uuid) =
        ImportLeaseHeartbeat::acquire(pool, new_space_id).await?;
    let new_computer_id = Id::new();
    let outcome = async {
        let parsed = {
            let mut backend =
                Backend::PostgresBatched(PostgresBatchInserter::new(pool, new_space_id));
            let blob_writer = BlobWriter::Postgres { blobs };
            consume_archive(
                &mut backend,
                &blob_writer,
                &schemas,
                archive,
                new_space_id,
                new_computer_id,
            )
            .await?
        };
        let mut tx = pool.begin().await?;
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(new_space_id.to_string())
            .execute(&mut *tx)
            .await?;
        let finalized = {
            let mut backend = Backend::PostgresTx(&mut tx);
            finalize_parsed(
                &mut backend,
                &schemas,
                parsed,
                new_space_id,
                new_computer_id,
                owner_subject,
                owner_display_name,
            )
            .await?
        };
        write_postgres_next_wakeup(&mut tx, new_space_id, finalized.last_seq).await?;
        verify_postgres_record(&mut tx, new_space_id, finalized.last_seq).await?;
        tx.commit().await?;
        lease_heartbeat.stop().await;
        release_import_lease(pool, new_space_id, import_uuid).await?;
        Ok::<FinalizedImport, TransferError>(finalized)
    }
    .await;
    let finalized = match outcome {
        Ok(finalized) => finalized,
        Err(error) => {
            lease_heartbeat.stop().await;
            let _ = cleanup_postgres_space_rows(pool, new_space_id).await;
            return Err(error);
        }
    };
    Ok(ImportSummary {
        tables: finalized.tables,
        rows: finalized.rows,
        blobs: finalized.blobs,
        owner_account_id: finalized.owner_account_id,
        source_space_id: finalized.source_space_id,
    })
}

/// Removes every Space-scoped row for one PostgreSQL Space across all
/// [`neha_record_sql::postgres::SPACE_TABLES`].
///
/// Idempotent: deleting an absent Space removes nothing and succeeds. When
/// `events` holds rows for `space_id`, marks `space_leases.draining = true`
/// and invokes `neha_purge_space_events($1::uuid)` so cleanup succeeds under
/// the least-privilege `neha_runtime` role before removing every remaining
/// Space table and finally `space_leases`. Tables without a `space_id` column
/// (the shared schema catalog) are never touched.
#[cfg(feature = "postgres")]
pub async fn cleanup_postgres_space_rows(
    pool: &sqlx::PgPool,
    space_id: Id,
) -> Result<(), TransferError> {
    let space_tables = neha_record_sql::postgres::SPACE_TABLES;
    let space_uuid = *space_id.as_uuid();
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('neha.space_id', $1, true)")
        .bind(space_id.to_string())
        .execute(&mut *tx)
        .await?;
    let existing: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid \
         WHERE n.nspname = current_schema() \
           AND c.relkind IN ('r', 'p') \
           AND c.relname = ANY($1) \
           AND a.attname = 'space_id' \
           AND a.attnum > 0 \
           AND NOT a.attisdropped",
    )
    .bind(space_tables)
    .fetch_all(&mut *tx)
    .await?;
    let existing: HashSet<&str> = existing.iter().map(String::as_str).collect();
    if existing.contains("events") {
        let has_events: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM \"events\" WHERE space_id = $1::uuid)")
                .bind(space_uuid)
                .fetch_one(&mut *tx)
                .await?;
        if has_events {
            if existing.contains("space_leases") {
                sqlx::query(
                    "INSERT INTO space_leases (space_id, fencing_token, draining) \
                     VALUES ($1::uuid, 1, true) \
                     ON CONFLICT (space_id) DO UPDATE SET draining = true",
                )
                .bind(space_uuid)
                .execute(&mut *tx)
                .await?;
            }
            sqlx::query_scalar::<_, i64>("SELECT neha_purge_space_events($1::uuid)")
                .bind(space_uuid)
                .fetch_one(&mut *tx)
                .await?;
        }
    }
    for &table in space_tables {
        if table == "events" || table == "space_leases" || !existing.contains(table) {
            continue;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {} WHERE space_id = $1::uuid",
            quote_ident(table)
        )))
        .bind(space_uuid)
        .execute(&mut *tx)
        .await?;
    }
    if existing.contains("space_leases") {
        sqlx::query("DELETE FROM \"space_leases\" WHERE space_id = $1::uuid")
            .bind(space_uuid)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Removes one SQLite Space home directory when it exists.
///
/// Idempotent: an absent path is already clean. A symlink is removed itself
/// rather than followed, and a non-directory entry is removed as a file.
pub fn cleanup_sqlite_space_dir(space_home_dir: &Path) {
    match std::fs::symlink_metadata(space_home_dir) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            let _ = std::fs::remove_dir_all(space_home_dir);
        }
        Ok(_) => {
            let _ = std::fs::remove_file(space_home_dir);
        }
        Err(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_versions_match_the_export_contract() {
        assert_eq!(neha_record::projection::HOT_STATE_MANIFEST_VERSION, "32");
        assert_eq!(neha_record_sql::schema::SCHEMA_VERSION, 70);
    }

    #[test]
    fn importing_same_named_bots_avoids_live_folders_and_historical_tombstones() {
        let schema = TableSchema {
            table: "bots",
            columns: vec![
                ColumnDef {
                    name: "bot_id".to_owned(),
                    kind: ColumnKind::Text,
                },
                ColumnDef {
                    name: "workspace_dir".to_owned(),
                    kind: ColumnKind::Text,
                },
            ],
        };
        let row = |bot: Id, workspace_dir: Option<&str>| Row {
            cells: vec![
                Cell::Text(bot.to_string()),
                workspace_dir.map_or(Cell::Null, |dir| Cell::Text(dir.to_owned())),
            ],
        };
        let (first, second, third, null_bot) = (Id::new(), Id::new(), Id::new(), Id::new());
        let second_text = second.to_string();
        let tombstone = format!("scout-{}", &second_text[second_text.len() - 4..]);
        let mut used_dirs = vec!["Scout".to_owned(), tombstone.clone()];
        let mut bots = vec![
            row(first, Some("Scout")),
            row(second, Some("scout")),
            row(third, Some("SCOUT")),
            row(null_bot, None),
        ];
        resolve_imported_bot_folders(&schema, &mut bots, &mut used_dirs).unwrap();
        assert_eq!(
            required_text(&bots[0], &schema, "workspace_dir").unwrap(),
            "Scout"
        );
        let renamed = required_text(&bots[1], &schema, "workspace_dir")
            .unwrap()
            .to_owned();
        assert!(
            renamed.to_ascii_lowercase().starts_with("scout-"),
            "{renamed}"
        );
        assert_ne!(
            renamed.to_ascii_lowercase(),
            tombstone.to_ascii_lowercase(),
            "a derived rename must not take a deleted Bot's tombstone"
        );
        let third_dir = required_text(&bots[2], &schema, "workspace_dir")
            .unwrap()
            .to_owned();
        assert!(
            third_dir.to_ascii_lowercase().starts_with("scout-"),
            "{third_dir}"
        );
        assert!(!third_dir.eq_ignore_ascii_case(&renamed));
        assert!(!third_dir.eq_ignore_ascii_case(&tombstone));
        assert!(
            cell_is_null(&bots[3], &schema, "workspace_dir").unwrap(),
            "a null workspace_dir stays null when its Bot id folder is free"
        );
        assert!(used_dirs.iter().any(|dir| dir == &renamed));
        assert!(used_dirs.iter().any(|dir| dir == &third_dir));
    }
}
