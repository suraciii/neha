//! Destination schema validation, batched insertion, record markers, import
//! lease, and cleanup SQL for `neha-space-export/1`.
//!
//! `neha-space` owns archive streaming and validation, row parsing, identity
//! row construction, blob uploading, and finalization policy. This module owns
//! the destination database: opening/migrating a fresh SQLite home, checking
//! the canonical PostgreSQL target schema, inserting rows, writing markers and
//! workspace reservations, rebuilding FTS/usage totals, verifying the record,
//! and the PostgreSQL import lease/cleanup lifecycle.

use std::collections::BTreeMap;
#[cfg(feature = "postgres")]
use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use neha::id::Id;
#[cfg(feature = "postgres")]
use neha::seq::Seq;
#[cfg(feature = "postgres")]
use neha::time::Timestamp;
#[cfg(feature = "postgres")]
use neha_sql::db::PgPool;
use neha_sql::db::SqlConnection as _;
use neha_sql::db::SqliteConnection;
use sqlx::Row as _;

use super::{
    Cell, ColumnDef, ColumnKind, EXPORT_TABLES, Row, TableSchema, TransferSqlError, quote_ident,
};
use crate::schema::SCHEMA_VERSION;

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

fn database_error(error: impl std::fmt::Display) -> TransferSqlError {
    TransferSqlError::database(error)
}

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

async fn sqlite_schemas(conn: &mut SqliteConnection) -> Result<Vec<TableSchema>, TransferSqlError> {
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *conn)
        .await
        .map_err(database_error)?;
    if version != SCHEMA_VERSION {
        return Err(TransferSqlError::target(format!(
            "target SQLite schema version {version} is not this build's {SCHEMA_VERSION}"
        )));
    }
    let mut schemas = Vec::with_capacity(EXPORT_TABLES.len());
    for table in EXPORT_TABLES {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA table_info({})",
            quote_ident(table)
        )))
        .fetch_all(&mut *conn)
        .await
        .map_err(database_error)?;
        if rows.is_empty() {
            return Err(TransferSqlError::target(format!(
                "target SQLite schema is missing table {table}"
            )));
        }
        let mut columns = Vec::with_capacity(rows.len());
        for row in rows {
            let name: String = row.try_get("name").map_err(database_error)?;
            let declared: String = row.try_get("type").map_err(database_error)?;
            let kind = sqlite_column_kind(&declared).ok_or_else(|| {
                TransferSqlError::target(format!(
                    "target table {table} column {name} has unsupported type {declared}"
                ))
            })?;
            if name == "space_id" {
                return Err(TransferSqlError::target(format!(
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
) -> Result<Vec<TableSchema>, TransferSqlError> {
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
    .await
    .map_err(database_error)?;
    if !tables_present {
        return Err(TransferSqlError::target(
            "target PostgreSQL schema is not initialized",
        ));
    }
    let versions: Vec<(i64, Option<i64>)> =
        sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
            .fetch_all(&mut *conn)
            .await
            .map_err(database_error)?;
    if versions.len() != 1 || versions[0].0 != SCHEMA_VERSION {
        return Err(TransferSqlError::target(format!(
            "target PostgreSQL schema version is not this build's {SCHEMA_VERSION}"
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
    .await
    .map_err(database_error)?;
    let mut by_table: std::collections::HashMap<String, Vec<(String, String)>> =
        std::collections::HashMap::new();
    for row in rows {
        let table: String = row.try_get("table_name").map_err(database_error)?;
        let column: String = row.try_get("column_name").map_err(database_error)?;
        let data_type: String = row.try_get("data_type").map_err(database_error)?;
        by_table.entry(table).or_default().push((column, data_type));
    }
    let mut schemas = Vec::with_capacity(EXPORT_TABLES.len());
    for table in EXPORT_TABLES {
        let columns = by_table.get(*table).ok_or_else(|| {
            TransferSqlError::target(format!("target PostgreSQL schema is missing table {table}"))
        })?;
        if columns
            .first()
            .map(|(name, data_type)| (name.as_str(), data_type.as_str()))
            != Some(("space_id", "uuid"))
        {
            return Err(TransferSqlError::target(format!(
                "target PostgreSQL table {table} does not start with space_id uuid"
            )));
        }
        let mut canonical = Vec::with_capacity(columns.len().saturating_sub(1));
        for (name, data_type) in columns.iter().skip(1) {
            let kind = match data_type.as_str() {
                "text" => ColumnKind::Text,
                "bigint" | "integer" => ColumnKind::Integer,
                other => {
                    return Err(TransferSqlError::target(format!(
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

#[cfg(feature = "postgres")]
fn postgres_batch_limit(schema: &TableSchema) -> usize {
    let params_per_row = schema.columns.len().saturating_add(1).max(1);
    POSTGRES_IMPORT_MAX_BATCH_ROWS
        .min(POSTGRES_MAX_BIND_PARAMS / params_per_row)
        .max(1)
}

#[cfg(feature = "postgres")]
struct PostgresBatchInserter {
    pool: PgPool,
    space_id: Id,
    current_schema: Option<TableSchema>,
    buffer: Vec<Row>,
}

#[cfg(feature = "postgres")]
impl PostgresBatchInserter {
    fn new(pool: &PgPool, space_id: Id) -> Self {
        Self {
            pool: pool.clone(),
            space_id,
            current_schema: None,
            buffer: Vec::new(),
        }
    }

    async fn push(&mut self, schema: &TableSchema, row: Row) -> Result<(), TransferSqlError> {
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

    async fn flush(&mut self) -> Result<(), TransferSqlError> {
        let Some(schema) = self.current_schema.as_ref() else {
            return Ok(());
        };
        if self.buffer.is_empty() {
            self.current_schema = None;
            return Ok(());
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(self.space_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        postgres_insert_batch(&mut tx, schema, &self.buffer, self.space_id).await?;
        tx.commit().await.map_err(database_error)?;
        self.buffer.clear();
        self.current_schema = None;
        Ok(())
    }
}

enum BackendKind {
    Sqlite {
        connection: SqliteConnection,
    },
    #[cfg(feature = "postgres")]
    PostgresBatched(PostgresBatchInserter),
    #[cfg(feature = "postgres")]
    PostgresTx(sqlx::Transaction<'static, sqlx::Postgres>),
}

/// The destination backend for one import.
pub struct ImportBackend {
    #[cfg_attr(not(feature = "postgres"), allow(dead_code))]
    space_id: Id,
    schemas: Vec<TableSchema>,
    inner: BackendKind,
}

impl ImportBackend {
    /// Opens/creates the SQLite target, runs the canonical schema migration,
    /// begins the target transaction, and introspects the canonical target
    /// schema.
    pub async fn sqlite(db_path: &Path, space_id: Id) -> Result<Self, TransferSqlError> {
        let options = neha_sql::db::SqliteConnectOptions::new()
            .filename(db_path)
            .create_if_missing(true)
            .busy_timeout(Duration::from_secs(5));
        let mut connection = SqliteConnection::connect_with(&options)
            .await
            .map_err(database_error)?;
        crate::schema::migrate(&mut connection)
            .await
            .map_err(database_error)?;
        sqlx::query("BEGIN")
            .execute(&mut connection)
            .await
            .map_err(database_error)?;
        let schemas = sqlite_schemas(&mut connection).await?;
        Ok(Self {
            space_id,
            schemas,
            inner: BackendKind::Sqlite { connection },
        })
    }

    /// The canonical destination schemas (SQLite; PostgreSQL callers use
    /// `postgres_target_schemas`).
    pub fn schemas(&self) -> &[TableSchema] {
        &self.schemas
    }

    /// Creates a batched PostgreSQL backend that commits each table's rows in
    /// short Space-scoped transactions.
    #[cfg(feature = "postgres")]
    pub fn postgres_batched(pool: &PgPool, space_id: Id) -> Self {
        Self {
            space_id,
            schemas: Vec::new(),
            inner: BackendKind::PostgresBatched(PostgresBatchInserter::new(pool, space_id)),
        }
    }

    /// Introspects the canonical PostgreSQL destination schema.
    #[cfg(feature = "postgres")]
    pub async fn postgres_target_schemas(
        pool: &PgPool,
    ) -> Result<Vec<TableSchema>, TransferSqlError> {
        let mut conn = pool.acquire().await.map_err(database_error)?;
        postgres_schemas(&mut conn).await
    }

    /// Opens the final single PostgreSQL transaction used for markers and
    /// record verification.
    #[cfg(feature = "postgres")]
    pub async fn postgres_finalize(pool: &PgPool, space_id: Id) -> Result<Self, TransferSqlError> {
        let mut transaction = pool.begin().await.map_err(database_error)?;
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space_id.to_string())
            .execute(&mut *transaction)
            .await
            .map_err(database_error)?;
        Ok(Self {
            space_id,
            schemas: Vec::new(),
            inner: BackendKind::PostgresTx(transaction),
        })
    }

    /// Whether this backend writes PostgreSQL.
    pub fn is_postgres(&self) -> bool {
        match &self.inner {
            BackendKind::Sqlite { .. } => false,
            #[cfg(feature = "postgres")]
            BackendKind::PostgresBatched(_) | BackendKind::PostgresTx(_) => true,
        }
    }

    /// Inserts one validated row.
    pub async fn insert_row(
        &mut self,
        schema: &TableSchema,
        row: Row,
    ) -> Result<(), TransferSqlError> {
        match &mut self.inner {
            BackendKind::Sqlite { connection } => sqlite_insert_row(connection, schema, &row).await,
            #[cfg(feature = "postgres")]
            BackendKind::PostgresBatched(batcher) => batcher.push(schema, row).await,
            #[cfg(feature = "postgres")]
            BackendKind::PostgresTx(transaction) => {
                postgres_insert_batch(
                    transaction,
                    schema,
                    std::slice::from_ref(&row),
                    self.space_id,
                )
                .await
            }
        }
    }

    /// Inserts a batch of validated rows.
    pub async fn insert_rows(
        &mut self,
        schema: &TableSchema,
        rows: &[Row],
    ) -> Result<(), TransferSqlError> {
        match &mut self.inner {
            BackendKind::Sqlite { connection } => {
                for row in rows {
                    sqlite_insert_row(connection, schema, row).await?;
                }
                Ok(())
            }
            #[cfg(feature = "postgres")]
            BackendKind::PostgresBatched(batcher) => {
                for row in rows {
                    batcher.push(schema, row.clone()).await?;
                }
                Ok(())
            }
            #[cfg(feature = "postgres")]
            BackendKind::PostgresTx(transaction) => {
                let limit = postgres_batch_limit(schema);
                for chunk in rows.chunks(limit) {
                    postgres_insert_batch(transaction, schema, chunk, self.space_id).await?;
                }
                Ok(())
            }
        }
    }

    /// Flushes any buffered rows for the current table.
    pub async fn flush_table(&mut self) -> Result<(), TransferSqlError> {
        match &mut self.inner {
            BackendKind::Sqlite { .. } => Ok(()),
            #[cfg(feature = "postgres")]
            BackendKind::PostgresBatched(batcher) => batcher.flush().await,
            #[cfg(feature = "postgres")]
            BackendKind::PostgresTx(_) => Ok(()),
        }
    }

    /// Writes the import record markers and cursor (`last_seq`).
    pub async fn write_markers(
        &mut self,
        markers: &[(String, String)],
        last_seq: i64,
    ) -> Result<(), TransferSqlError> {
        match &mut self.inner {
            BackendKind::Sqlite { connection } => {
                for (key, value) in markers {
                    sqlx::query(
                        "INSERT INTO meta (key, value) VALUES (?, ?) \
                         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    )
                    .bind(key)
                    .bind(value)
                    .execute(&mut *connection)
                    .await
                    .map_err(database_error)?;
                }
                sqlx::query(
                    "INSERT INTO meta (key, value) VALUES ('last_seq', ?) \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                )
                .bind(last_seq.to_string())
                .execute(&mut *connection)
                .await
                .map_err(database_error)?;
                Ok(())
            }
            #[cfg(feature = "postgres")]
            BackendKind::PostgresTx(transaction) => {
                let space_uuid = *self.space_id.as_uuid();
                for (key, value) in markers {
                    sqlx::query(
                        "INSERT INTO meta (space_id, key, value) VALUES ($1, $2, $3) \
                         ON CONFLICT(space_id, key) DO UPDATE SET value = excluded.value",
                    )
                    .bind(space_uuid)
                    .bind(key)
                    .bind(value)
                    .execute(&mut **transaction)
                    .await
                    .map_err(database_error)?;
                }
                sqlx::query(
                    "INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, $2) \
                     ON CONFLICT(space_id) DO UPDATE SET last_seq = excluded.last_seq",
                )
                .bind(space_uuid)
                .bind(last_seq)
                .execute(&mut **transaction)
                .await
                .map_err(database_error)?;
                // An expanded schema 70 target (physical schema 70 while the
                // global minimum reader is still N-1) is still read by schema
                // 69 Pods and would be reconciled on first schema 70 open or
                // --contract from bots plus legacy meta. Publish the imported
                // live owners and tombstones through the N-1 bridge markers so
                // that reconciliation does not discard the tombstones.
                let global_minimum: i64 =
                    sqlx::query_scalar("SELECT min_reader_version FROM neha_schema")
                        .fetch_one(&mut **transaction)
                        .await
                        .map_err(database_error)?;
                if global_minimum < neha::schema::BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION {
                    let seq = last_seq.to_string();
                    let mut exec = neha_sql::db::DbExec::Postgres {
                        conn: transaction,
                        space_id: Some(space_uuid),
                    };
                    crate::schema::rewrite_legacy_workspace_dir_meta(&mut exec, &seq)
                        .await
                        .map_err(|error| database_error(error.to_string()))?;
                    crate::schema::set_workspace_dir_table_seq(&mut exec, Some(seq.as_str()))
                        .await
                        .map_err(|error| database_error(error.to_string()))?;
                }
                Ok(())
            }
            #[cfg(feature = "postgres")]
            BackendKind::PostgresBatched(_) => Err(database_error(
                "write_markers must run inside the final PostgreSQL transaction",
            )),
        }
    }

    /// Rebuilds the schema 69 exact usage totals from the imported `runs`
    /// rows and leaves the (stripped) cost ledger empty.
    pub async fn rebuild_usage_totals(&mut self) -> Result<(), TransferSqlError> {
        match &mut self.inner {
            BackendKind::Sqlite { connection } => {
                let mut exec = crate::db::DbExec::Sqlite(connection);
                crate::store::projection_metadata::rebuild_usage_totals_in_tx(&mut exec)
                    .await
                    .map_err(|error| database_error(error.to_string()))
            }
            #[cfg(feature = "postgres")]
            BackendKind::PostgresTx(transaction) => {
                crate::store::postgres::rebuild_usage_totals_in_transaction(
                    transaction,
                    self.space_id,
                )
                .await
                .map_err(|error| database_error(error.to_string()))
            }
            #[cfg(feature = "postgres")]
            BackendKind::PostgresBatched(_) => Err(database_error(
                "rebuild_usage_totals must run inside the final PostgreSQL transaction",
            )),
        }
    }

    /// Rewrites the imported Space's schema 70 folder reservations from the
    /// copied live Bots and the manifest's historical flat folder names (the
    /// remaining entries are tombstones with no recorded owner).
    pub async fn write_workspace_dir_reservations(
        &mut self,
        new_computer_id: Id,
        reservations: &BTreeMap<String, Option<Id>>,
    ) -> Result<(), TransferSqlError> {
        match &mut self.inner {
            BackendKind::Sqlite { connection } => {
                sqlx::query("DELETE FROM bot_workspace_dir_reservations")
                    .execute(&mut *connection)
                    .await
                    .map_err(database_error)?;
                for (folder, owner) in reservations {
                    sqlx::query(
                        "INSERT INTO bot_workspace_dir_reservations \
                         (computer_id, folder_name, owner_bot_id) VALUES (?, ?, ?)",
                    )
                    .bind(new_computer_id.to_string())
                    .bind(folder)
                    .bind(owner.map(|owner| owner.to_string()))
                    .execute(&mut *connection)
                    .await
                    .map_err(database_error)?;
                }
                Ok(())
            }
            #[cfg(feature = "postgres")]
            BackendKind::PostgresTx(transaction) => {
                let space_uuid = *self.space_id.as_uuid();
                sqlx::query("DELETE FROM bot_workspace_dir_reservations WHERE space_id = $1::uuid")
                    .bind(space_uuid)
                    .execute(&mut **transaction)
                    .await
                    .map_err(database_error)?;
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
                    .execute(&mut **transaction)
                    .await
                    .map_err(database_error)?;
                }
                Ok(())
            }
            #[cfg(feature = "postgres")]
            BackendKind::PostgresBatched(_) => Err(database_error(
                "write_workspace_dir_reservations must run inside the final PostgreSQL transaction",
            )),
        }
    }

    /// Rebuilds the SQLite full-text index from imported Messages.
    pub async fn rebuild_fts(&mut self) -> Result<(), TransferSqlError> {
        match &mut self.inner {
            BackendKind::Sqlite { connection } => {
                sqlx::query("DELETE FROM messages_fts")
                    .execute(&mut *connection)
                    .await
                    .map_err(database_error)?;
                sqlx::query(
                    "INSERT INTO messages_fts(rowid, message_id, chat_id, text_folded) \
                     SELECT rowid, message_id, chat_id, text_folded FROM messages",
                )
                .execute(&mut *connection)
                .await
                .map_err(database_error)?;
                let messages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages")
                    .fetch_one(&mut *connection)
                    .await
                    .map_err(database_error)?;
                let indexed: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages_fts")
                    .fetch_one(&mut *connection)
                    .await
                    .map_err(database_error)?;
                if messages != indexed {
                    return Err(database_error(format!(
                        "rebuilt messages_fts has {indexed} rows for {messages} messages"
                    )));
                }
                Ok(())
            }
            #[cfg(feature = "postgres")]
            BackendKind::PostgresBatched(_) | BackendKind::PostgresTx(_) => Ok(()),
        }
    }

    /// Verifies the imported record at `last_seq`.
    pub async fn verify_record(&mut self, last_seq: i64) -> Result<(), TransferSqlError> {
        let report = match &mut self.inner {
            BackendKind::Sqlite { connection } => {
                let mut exec = crate::db::DbExec::Sqlite(connection);
                crate::store::projection_metadata::verify_space_record(&mut exec)
                    .await
                    .map_err(|error| database_error(error.to_string()))?
            }
            #[cfg(feature = "postgres")]
            BackendKind::PostgresTx(transaction) => {
                let mut exec = crate::db::DbExec::Postgres {
                    conn: transaction,
                    space_id: Some(*self.space_id.as_uuid()),
                };
                crate::store::projection_metadata::verify_space_record(&mut exec)
                    .await
                    .map_err(|error| database_error(error.to_string()))?
            }
            #[cfg(feature = "postgres")]
            BackendKind::PostgresBatched(_) => {
                return Err(database_error(
                    "verify_record must run inside the final PostgreSQL transaction",
                ));
            }
        };
        if report.last_seq != last_seq || report.floor_seq != last_seq || report.status != "ok" {
            return Err(TransferSqlError::Verification(format!(
                "imported Space record failed verification (status {})",
                report.status
            )));
        }
        Ok(())
    }

    /// Writes the derived next-wakeup row for a finalized PostgreSQL Space.
    #[cfg(feature = "postgres")]
    pub async fn write_next_wakeup(&mut self, last_seq: i64) -> Result<(), TransferSqlError> {
        let BackendKind::PostgresTx(transaction) = &mut self.inner else {
            return Err(database_error(
                "write_next_wakeup must run inside the final PostgreSQL transaction",
            ));
        };
        let seq = Seq::from_i64(last_seq)
            .ok_or_else(|| TransferSqlError::archive("manifest last_seq is not a valid cursor"))?;
        let space_id = self.space_id;
        let next = {
            let mut exec = neha_sql::db::DbExec::Postgres {
                conn: transaction,
                space_id: Some(*space_id.as_uuid()),
            };
            let (state, wakeup) =
                crate::store::projection_metadata::hydrate_resume_state(&mut exec, seq)
                    .await
                    .map_err(|error| database_error(error.to_string()))?
                    .ok_or_else(|| {
                        TransferSqlError::archive(
                            "imported Space state could not be hydrated for wakeup",
                        )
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
                .execute(&mut **transaction)
                .await
                .map_err(database_error)?;
            }
            None => {
                sqlx::query("DELETE FROM space_next_wakeups WHERE space_id = $1")
                    .bind(space_uuid)
                    .execute(&mut **transaction)
                    .await
                    .map_err(database_error)?;
            }
        }
        Ok(())
    }

    /// Commits the destination import transaction and closes its connection.
    pub async fn commit(self) -> Result<(), TransferSqlError> {
        let Self { inner, .. } = self;
        match inner {
            BackendKind::Sqlite { mut connection } => {
                sqlx::query("COMMIT")
                    .execute(&mut connection)
                    .await
                    .map_err(database_error)?;
                SqliteConnection::close(connection)
                    .await
                    .map_err(database_error)?;
                Ok(())
            }
            #[cfg(feature = "postgres")]
            BackendKind::PostgresBatched(mut batcher) => {
                batcher.flush().await?;
                Ok(())
            }
            #[cfg(feature = "postgres")]
            BackendKind::PostgresTx(transaction) => {
                transaction.commit().await.map_err(database_error)
            }
        }
    }
}

fn map_insert_error(schema: &TableSchema, error: sqlx::Error) -> TransferSqlError {
    if let Some(database) = error.as_database_error()
        && matches!(
            database.kind(),
            sqlx::error::ErrorKind::UniqueViolation
                | sqlx::error::ErrorKind::ForeignKeyViolation
                | sqlx::error::ErrorKind::NotNullViolation
                | sqlx::error::ErrorKind::CheckViolation
        )
    {
        return TransferSqlError::ConstraintViolation {
            table: schema.table.to_owned(),
        };
    }
    database_error(error)
}

async fn sqlite_insert_row(
    conn: &mut SqliteConnection,
    schema: &TableSchema,
    row: &Row,
) -> Result<(), TransferSqlError> {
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
                    ColumnKind::BigInt | ColumnKind::Integer => {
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
) -> Result<(), TransferSqlError> {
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
                    ColumnKind::BigInt | ColumnKind::Integer => {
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

/// Returns whether any persisted row already exists for `space_id`.
#[cfg(feature = "postgres")]
pub async fn postgres_space_has_rows(
    pool: &PgPool,
    space_id: Id,
) -> Result<bool, TransferSqlError> {
    let mut tx = pool.begin().await.map_err(database_error)?;
    sqlx::query("SELECT set_config('neha.space_id', $1, true)")
        .bind(space_id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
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
    .await
    .map_err(database_error)?;
    let mut found = false;
    for table in tables {
        let query = format!(
            "SELECT EXISTS(SELECT 1 FROM {} WHERE space_id = $1)",
            quote_ident(&table)
        );
        let exists: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .bind(*space_id.as_uuid())
            .fetch_one(&mut *tx)
            .await
            .map_err(database_error)?;
        if exists {
            found = true;
            break;
        }
    }
    tx.rollback().await.map_err(database_error)?;
    Ok(found)
}

/// Holds a temporary `space_leases` sentinel row (`owner_pod_id IS NULL`)
/// while a PostgreSQL import streams table batches and S3 blobs, preventing a
/// restarting Space Pod's `reconcile_spaces()` from opening the Space mid-import.
#[cfg(feature = "postgres")]
pub struct PostgresImportLease {
    handle: Option<tokio::task::JoinHandle<()>>,
    pool: PgPool,
    space_id: Id,
    import_uuid: uuid::Uuid,
}

#[cfg(feature = "postgres")]
impl PostgresImportLease {
    /// Inserts the sentinel lease row and starts its heartbeat task.
    pub async fn acquire(pool: &PgPool, space_id: Id) -> Result<Self, TransferSqlError> {
        let import_uuid = uuid::Uuid::new_v4();
        let mut tx = pool.begin().await.map_err(database_error)?;
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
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
        .await
        .map_err(database_error)?;
        if inserted.is_none() {
            let _ = tx.rollback().await;
            return Err(TransferSqlError::InvalidDestination(
                "the target Space identifier already has persisted rows".to_owned(),
            ));
        }
        tx.commit().await.map_err(database_error)?;
        let heartbeat_pool = pool.clone();
        let handle = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(IMPORT_LEASE_HEARTBEAT_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let Ok(mut tx) = heartbeat_pool.begin().await else {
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
        Ok(Self {
            handle: Some(handle),
            pool: pool.clone(),
            space_id,
            import_uuid,
        })
    }

    /// Stops the heartbeat without releasing the sentinel row.
    pub async fn stop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
            let _ = handle.await;
        }
    }

    /// Stops the heartbeat and deletes the sentinel lease row.
    pub async fn release(mut self) -> Result<(), TransferSqlError> {
        self.stop().await;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(self.space_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        sqlx::query(
            "DELETE FROM space_leases \
             WHERE space_id = $1 AND owner_id = $2 AND owner_pod_id IS NULL",
        )
        .bind(*self.space_id.as_uuid())
        .bind(self.import_uuid)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(())
    }
}

#[cfg(feature = "postgres")]
impl Drop for PostgresImportLease {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

/// Removes every Space-scoped row for one PostgreSQL Space across all
/// [`crate::postgres::SPACE_TABLES`].
#[cfg(feature = "postgres")]
pub async fn cleanup_postgres_space_rows(
    pool: &PgPool,
    space_id: Id,
) -> Result<(), TransferSqlError> {
    let space_tables = crate::postgres::SPACE_TABLES;
    let space_uuid = *space_id.as_uuid();
    let mut tx = pool.begin().await.map_err(database_error)?;
    sqlx::query("SELECT set_config('neha.space_id', $1, true)")
        .bind(space_id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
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
    .await
    .map_err(database_error)?;
    let existing: HashSet<&str> = existing.iter().map(String::as_str).collect();
    if existing.contains("events") {
        let has_events: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM \"events\" WHERE space_id = $1::uuid)")
                .bind(space_uuid)
                .fetch_one(&mut *tx)
                .await
                .map_err(database_error)?;
        if has_events {
            if existing.contains("space_leases") {
                sqlx::query(
                    "INSERT INTO space_leases (space_id, fencing_token, draining) \
                     VALUES ($1::uuid, 1, true) \
                     ON CONFLICT (space_id) DO UPDATE SET draining = true",
                )
                .bind(space_uuid)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
            }
            sqlx::query_scalar::<_, i64>("SELECT neha_purge_space_events($1::uuid)")
                .bind(space_uuid)
                .fetch_one(&mut *tx)
                .await
                .map_err(database_error)?;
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
        .await
        .map_err(database_error)?;
    }
    if existing.contains("space_leases") {
        sqlx::query("DELETE FROM \"space_leases\" WHERE space_id = $1::uuid")
            .bind(space_uuid)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
    }
    tx.commit().await.map_err(database_error)?;
    Ok(())
}
