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
use std::path::Path;
use std::time::Duration;

use neha::id::Id;
use sqlx::Row as _;
use sqlx::{Connection as _, SqliteConnection};

use super::{
    Cell, ColumnDef, ColumnKind, EXPORT_TABLES, Row, TableSchema, TransferSqlError, quote_ident,
};
use crate::schema::SCHEMA_VERSION;
use crate::store::projection_metadata::SpaceVerifyReport;

#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "postgres")]
pub use postgres::{PostgresImportLease, cleanup_postgres_space_rows, postgres_space_has_rows};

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

/// Verifies an imported record report at the manifest's `last_seq`.
fn verify_report(report: SpaceVerifyReport, last_seq: i64) -> Result<(), TransferSqlError> {
    if report.last_seq != last_seq || report.floor_seq != last_seq || report.status != "ok" {
        return Err(TransferSqlError::Verification(format!(
            "imported Space record failed verification (status {})",
            report.status
        )));
    }
    Ok(())
}

/// One destination backend's import state.
enum BackendKind {
    Sqlite {
        connection: SqliteConnection,
    },
    #[cfg(feature = "postgres")]
    Postgres(postgres::PostgresImport),
}

/// The destination backend for one import.
pub struct ImportBackend {
    schemas: Vec<TableSchema>,
    inner: BackendKind,
}

impl ImportBackend {
    /// Opens/creates the SQLite target, runs the canonical schema migration,
    /// begins the target transaction, and introspects the canonical target
    /// schema.
    ///
    /// SQLite keeps one Space per database file, so `_space_id` is carried only
    /// by PostgreSQL targets.
    pub async fn sqlite(db_path: &Path, _space_id: Id) -> Result<Self, TransferSqlError> {
        let options = sqlx::sqlite::SqliteConnectOptions::new()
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
            schemas,
            inner: BackendKind::Sqlite { connection },
        })
    }

    /// The canonical destination schemas (SQLite; PostgreSQL callers use
    /// `postgres_target_schemas`).
    pub fn schemas(&self) -> &[TableSchema] {
        &self.schemas
    }

    /// Whether this backend writes PostgreSQL.
    pub fn is_postgres(&self) -> bool {
        match &self.inner {
            BackendKind::Sqlite { .. } => false,
            #[cfg(feature = "postgres")]
            BackendKind::Postgres(_) => true,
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
            BackendKind::Postgres(import) => import.insert_row(schema, row).await,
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
            BackendKind::Postgres(import) => import.insert_rows(schema, rows).await,
        }
    }

    /// Flushes any buffered rows for the current table.
    pub async fn flush_table(&mut self) -> Result<(), TransferSqlError> {
        match &mut self.inner {
            BackendKind::Sqlite { .. } => Ok(()),
            #[cfg(feature = "postgres")]
            BackendKind::Postgres(import) => import.flush_table().await,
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
            BackendKind::Postgres(import) => import.write_markers(markers, last_seq).await,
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
            BackendKind::Postgres(import) => import.rebuild_usage_totals().await,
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
            BackendKind::Postgres(import) => {
                import
                    .write_workspace_dir_reservations(new_computer_id, reservations)
                    .await
            }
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
            BackendKind::Postgres(_) => Ok(()),
        }
    }

    /// Verifies the imported record at `last_seq`.
    pub async fn verify_record(&mut self, last_seq: i64) -> Result<(), TransferSqlError> {
        match &mut self.inner {
            BackendKind::Sqlite { connection } => {
                let mut exec = crate::db::DbExec::Sqlite(connection);
                let report = crate::store::projection_metadata::verify_space_record(&mut exec)
                    .await
                    .map_err(|error| database_error(error.to_string()))?;
                verify_report(report, last_seq)
            }
            #[cfg(feature = "postgres")]
            BackendKind::Postgres(import) => import.verify_record(last_seq).await,
        }
    }

    /// Commits the destination import transaction and closes its connection.
    pub async fn commit(self) -> Result<(), TransferSqlError> {
        match self.inner {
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
            BackendKind::Postgres(import) => import.commit().await,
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
