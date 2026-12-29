//! SQLite and PostgreSQL read-only export snapshots.
//!
//! A snapshot opens one consistent read view, introspects the canonical source
//! schema, reads the record/source metadata markers, and streams each export
//! table row by row into a caller-supplied sink. The caller (`neha-space`)
//! applies redaction, row normalization, blob/Plugin collection, JSONL
//! spooling, and archive construction; this module never touches blobs or
//! archive files.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

#[cfg(feature = "postgres")]
use std::collections::HashMap;

use futures_util::TryStreamExt as _;
#[cfg(feature = "postgres")]
use neha::id::Id;
#[cfg(feature = "postgres")]
use neha_sql::db::PgPool;
use neha_sql::db::{SqlConnection as _, SqliteConnection};
use serde_json::{Map, Value};
use sqlx::Row as _;

use super::{
    ColumnKind, ColumnSpec, EXPORT_TABLES, SnapshotTablePlan, TransferSqlError, quote_ident,
};
use crate::schema::SCHEMA_VERSION;
use crate::store::SqlError;
use crate::store::projection_metadata::read_projection_metadata;
use neha_record::projection::ProjectionTrust;

/// The raw source markers and rows read by one snapshot.
#[derive(Clone, Debug)]
pub struct SnapshotSourceMeta {
    /// The source database's schema version.
    pub schema_version: i64,
    /// `meta.space_scope`, when present.
    pub space_scope: Option<String>,
    /// `meta.last_seq` (SQLite) or `space_cursors.last_seq` (PostgreSQL).
    pub last_seq: Option<String>,
    /// `meta.floor_seq`, when present.
    pub floor_seq: Option<String>,
    /// `meta.min_reader_version`, when present.
    pub min_reader_version: Option<String>,
    /// The source Owner `space_users.user_id` rows.
    pub owner_user_ids: Vec<String>,
    /// Every reserved Bot workspace folder name.
    pub used_bot_workspace_dirs: Vec<String>,
    /// Non-terminal `runs.run_id` rows found in the snapshot.
    pub active_run_ids: Vec<String>,
}

/// A row sink fed by `SqliteSnapshot::write_table` and
/// `PostgresSnapshot::write_table`.
///
/// The callback keeps the single ordered `SELECT` and streaming semantics:
/// implementations filter, redact, or spool each row before the next one is
/// read.
pub trait SnapshotSink {
    /// Sink failure type.
    type Error;

    /// Receives one decoded row for `table`.
    fn write_row<'a>(
        &'a mut self,
        table: &'a str,
        row: Map<String, Value>,
    ) -> futures_util::future::BoxFuture<'a, Result<(), Self::Error>>;
}

/// SQL or sink failure while streaming one snapshot table.
pub enum SnapshotError<E> {
    /// The SQL layer failed.
    Sql(TransferSqlError),
    /// The caller's sink failed.
    Sink(E),
}

impl<E> From<TransferSqlError> for SnapshotError<E> {
    fn from(error: TransferSqlError) -> Self {
        Self::Sql(error)
    }
}

fn validate_sensitive_columns(
    columns: &BTreeMap<String, Vec<ColumnSpec>>,
) -> Result<(), TransferSqlError> {
    const REQUIRED: &[(&str, &str)] = &[
        ("accounts", "password_hash"),
        ("vault_entries", "sealed_id"),
        ("space_users", "authenticator"),
        ("space_users", "role"),
        ("space_users", "user_id"),
        ("account_identities", "account_id"),
        ("files", "sha256"),
        ("files", "size"),
        ("file_scopes", "sha256"),
        ("file_scopes", "size"),
        ("pages", "sha256"),
        ("pages", "size"),
        ("page_versions", "sha256"),
        ("page_versions", "size"),
        ("run_actions", "image_sha256"),
        ("run_actions", "script_sha256"),
        ("skills", "scripts_json"),
        ("skills", "references_json"),
        ("skills", "assets_json"),
        ("approvals", "card_json"),
        ("plugins", "digest"),
    ];
    for (table, column) in REQUIRED {
        let present = columns
            .get(*table)
            .is_some_and(|specs| specs.iter().any(|spec| spec.name == *column));
        if !present {
            return Err(TransferSqlError::source(format!(
                "source table {table} is missing required column {column}"
            )));
        }
    }
    Ok(())
}

/// Refuses a source whose canonical projection state is not trusted at
/// `last_seq` (unfinished offline rebuild, pruned history shape, a fresh Space
/// with saved rows, or a stale compatibility marker). The check runs on the
/// same snapshot connection the export reads from.
async fn validate_source_projection_trust(
    exec: &mut crate::db::DbExec<'_>,
) -> Result<(), TransferSqlError> {
    let metadata = read_projection_metadata(exec).await.map_err(|error| match error {
        SqlError::Database(_) => TransferSqlError::database(error),
        other => TransferSqlError::source(format!(
            "cannot verify source Space projection state ({other}); restore the Space from a backup or open it with the previous release before exporting"
        )),
    })?;
    match metadata.trust_without_hydration() {
        ProjectionTrust::Fresh | ProjectionTrust::Trusted => Ok(()),
        ProjectionTrust::Refuse(reason) => Err(TransferSqlError::source(format!(
            "source Space projection state at last_seq={} is not trusted ({reason}); restore the Space from a backup or open it with the previous release before exporting",
            metadata.last_seq.as_i64()
        ))),
    }
}

fn sqlite_row_to_map(
    table: &str,
    row: &sqlx::sqlite::SqliteRow,
    specs: &[ColumnSpec],
) -> Result<Map<String, Value>, TransferSqlError> {
    let mut map = Map::new();
    for (index, spec) in specs.iter().enumerate() {
        let value = match spec.kind {
            ColumnKind::Text => row
                .try_get::<Option<String>, _>(index)
                .map_err(|error| {
                    TransferSqlError::database(format!(
                        "cannot decode {table}.{} in SQLite: {error}",
                        spec.name
                    ))
                })?
                .map_or(Value::Null, Value::String),
            ColumnKind::BigInt | ColumnKind::Integer => row
                .try_get::<Option<i64>, _>(index)
                .map_err(|error| {
                    TransferSqlError::database(format!(
                        "cannot decode {table}.{} in SQLite: {error}",
                        spec.name
                    ))
                })?
                .map_or(Value::Null, |value| Value::Number(value.into())),
        };
        map.insert(spec.name.clone(), value);
    }
    Ok(map)
}

/// An open read-only SQLite snapshot of one Space database.
pub struct SqliteSnapshot {
    connection: SqliteConnection,
    meta: SnapshotSourceMeta,
    tables: Vec<SnapshotTablePlan>,
}

impl SqliteSnapshot {
    /// Opens a read-only SQLite connection, pins a read transaction, and reads
    /// the source schema, markers, Owner, reserved folders, and active runs.
    pub async fn open(db_path: &Path) -> Result<Self, TransferSqlError> {
        let options = neha_sql::db::SqliteConnectOptions::new()
            .filename(db_path)
            .read_only(true)
            .busy_timeout(Duration::from_secs(5));
        let mut connection = SqliteConnection::connect_with(&options)
            .await
            .map_err(|error| {
                TransferSqlError::source(format!(
                    "cannot open source Space database {}: {error}",
                    db_path.display()
                ))
            })?;
        sqlx::query("BEGIN")
            .execute(&mut connection)
            .await
            .map_err(TransferSqlError::database)?;
        match Self::read_metadata(&mut connection).await {
            Ok((meta, tables)) => Ok(Self {
                connection,
                meta,
                tables,
            }),
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut connection).await;
                let _ = SqliteConnection::close(connection).await;
                Err(error)
            }
        }
    }

    async fn read_metadata(
        connection: &mut SqliteConnection,
    ) -> Result<(SnapshotSourceMeta, Vec<SnapshotTablePlan>), TransferSqlError> {
        let schema_version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut *connection)
            .await
            .map_err(TransferSqlError::database)?;
        if schema_version != SCHEMA_VERSION {
            return Err(TransferSqlError::source(format!(
                "source Space schema version {schema_version} is not this build's {SCHEMA_VERSION}"
            )));
        }
        {
            let mut exec = crate::db::DbExec::Sqlite(&mut *connection);
            validate_source_projection_trust(&mut exec).await?;
        }
        let table_rows = sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table'")
            .fetch_all(&mut *connection)
            .await
            .map_err(TransferSqlError::database)?;
        let existing: BTreeSet<String> = table_rows
            .into_iter()
            .map(|row| row.get::<String, _>("name"))
            .collect();
        for table in EXPORT_TABLES {
            if !existing.contains(*table) {
                return Err(TransferSqlError::source(format!(
                    "source Space database is missing table {table}"
                )));
            }
        }
        let mut columns: BTreeMap<String, Vec<ColumnSpec>> = BTreeMap::new();
        let mut plans = Vec::with_capacity(EXPORT_TABLES.len());
        for table in EXPORT_TABLES {
            let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                "PRAGMA table_info({})",
                quote_ident(table)
            )))
            .fetch_all(&mut *connection)
            .await
            .map_err(TransferSqlError::database)?;
            let mut specs = Vec::new();
            let mut primary: Vec<(i64, String)> = Vec::new();
            for row in rows {
                let name: String = row.try_get("name").map_err(TransferSqlError::database)?;
                let declared: String = row.try_get("type").map_err(TransferSqlError::database)?;
                let pk_position: i64 = row.try_get("pk").map_err(TransferSqlError::database)?;
                if name == "space_id" {
                    continue;
                }
                let kind = match declared.to_ascii_uppercase().as_str() {
                    "TEXT" => ColumnKind::Text,
                    "INTEGER" | "BIGINT" => ColumnKind::BigInt,
                    other => {
                        return Err(TransferSqlError::source(format!(
                            "source table {table} column {name} has unsupported SQLite type {other:?}; BLOB columns cannot be exported"
                        )));
                    }
                };
                specs.push(ColumnSpec {
                    name: name.clone(),
                    kind,
                });
                if pk_position > 0 {
                    primary.push((pk_position, name));
                }
            }
            if specs.is_empty() {
                return Err(TransferSqlError::source(format!(
                    "source table {table} has no exportable columns"
                )));
            }
            primary.sort_by_key(|(position, _)| *position);
            let order = if primary.is_empty() {
                specs.iter().map(|spec| spec.name.clone()).collect()
            } else {
                primary.into_iter().map(|(_, name)| name).collect()
            };
            columns.insert((*table).to_owned(), specs.clone());
            plans.push(SnapshotTablePlan {
                table,
                columns: specs,
                order,
            });
        }
        validate_sensitive_columns(&columns)?;

        let owner_rows = sqlx::query("SELECT user_id FROM space_users WHERE role = 'owner'")
            .fetch_all(&mut *connection)
            .await
            .map_err(TransferSqlError::database)?;
        if owner_rows.len() != 1 {
            return Err(TransferSqlError::source(format!(
                "source Space has {} space_users owner rows; exactly one is required",
                owner_rows.len()
            )));
        }
        let owner_id: String = owner_rows[0]
            .try_get("user_id")
            .map_err(TransferSqlError::database)?;
        if owner_id.is_empty() {
            return Err(TransferSqlError::source(
                "source Space owner row has an empty user_id",
            ));
        }

        let marker_rows = sqlx::query(
            "SELECT key, value FROM meta WHERE key IN (\
             'space_scope', 'last_seq', 'floor_seq', \
             'min_reader_version')",
        )
        .fetch_all(&mut *connection)
        .await
        .map_err(TransferSqlError::database)?;
        let mut markers: BTreeMap<String, String> = BTreeMap::new();
        for row in marker_rows {
            markers.insert(
                row.try_get("key").map_err(TransferSqlError::database)?,
                row.try_get("value").map_err(TransferSqlError::database)?,
            );
        }
        let used_bot_workspace_dirs: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT folder_name FROM bot_workspace_dir_reservations \
             ORDER BY folder_name",
        )
        .fetch_all(&mut *connection)
        .await
        .map_err(TransferSqlError::database)?;
        let active_run_rows =
            sqlx::query("SELECT run_id FROM runs WHERE status IN ('queued', 'running', 'waiting')")
                .fetch_all(&mut *connection)
                .await
                .map_err(TransferSqlError::database)?;
        let mut active_run_ids = Vec::with_capacity(active_run_rows.len());
        for row in active_run_rows {
            active_run_ids.push(row.try_get("run_id").map_err(TransferSqlError::database)?);
        }
        let meta = SnapshotSourceMeta {
            schema_version,
            space_scope: markers.get("space_scope").cloned(),
            last_seq: markers.get("last_seq").cloned(),
            floor_seq: markers.get("floor_seq").cloned(),
            min_reader_version: markers.get("min_reader_version").cloned(),
            owner_user_ids: vec![owner_id],
            used_bot_workspace_dirs,
            active_run_ids,
        };
        Ok((meta, plans))
    }

    /// The source markers and rows read from the snapshot.
    pub fn meta(&self) -> &SnapshotSourceMeta {
        &self.meta
    }

    /// The canonical source table plans in export order.
    pub fn tables(&self) -> &[SnapshotTablePlan] {
        &self.tables
    }

    /// Streams every row of `table` in its canonical order into `sink`.
    pub async fn write_table<S: SnapshotSink>(
        &mut self,
        table: &str,
        sink: &mut S,
    ) -> Result<(), SnapshotError<S::Error>> {
        let plan = self
            .tables
            .iter()
            .find(|plan| plan.table == table)
            .ok_or_else(|| {
                SnapshotError::Sql(TransferSqlError::database(format!(
                    "unknown export table {table}"
                )))
            })?;
        let select = plan
            .columns
            .iter()
            .map(|spec| quote_ident(&spec.name))
            .collect::<Vec<_>>()
            .join(", ");
        let order = plan
            .order
            .iter()
            .map(|name| quote_ident(name))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {select} FROM {} ORDER BY {order}",
            quote_ident(table)
        );
        let mut rows = sqlx::query(sqlx::AssertSqlSafe(sql)).fetch(&mut self.connection);
        while let Some(row) = rows
            .try_next()
            .await
            .map_err(|error| SnapshotError::Sql(TransferSqlError::database(error)))?
        {
            let map = sqlite_row_to_map(table, &row, &plan.columns).map_err(SnapshotError::Sql)?;
            sink.write_row(table, map)
                .await
                .map_err(SnapshotError::Sink)?;
        }
        Ok(())
    }

    /// Releases the read snapshot and closes the connection.
    pub async fn finish(mut self) -> Result<(), TransferSqlError> {
        let _ = sqlx::query("ROLLBACK").execute(&mut self.connection).await;
        let _ = SqliteConnection::close(self.connection).await;
        Ok(())
    }
}

#[cfg(feature = "postgres")]
fn postgres_row_to_map(
    table: &str,
    row: &sqlx::postgres::PgRow,
    specs: &[ColumnSpec],
) -> Result<Map<String, Value>, TransferSqlError> {
    let mut map = Map::new();
    for (index, spec) in specs.iter().enumerate() {
        let value = match spec.kind {
            ColumnKind::Text => row
                .try_get::<Option<String>, _>(index)
                .map_err(|error| {
                    TransferSqlError::database(format!(
                        "cannot decode {table}.{} in PostgreSQL: {error}",
                        spec.name
                    ))
                })?
                .map_or(Value::Null, Value::String),
            ColumnKind::BigInt => row
                .try_get::<Option<i64>, _>(index)
                .map_err(|error| {
                    TransferSqlError::database(format!(
                        "cannot decode {table}.{} in PostgreSQL: {error}",
                        spec.name
                    ))
                })?
                .map_or(Value::Null, |value| Value::Number(value.into())),
            ColumnKind::Integer => row
                .try_get::<Option<i32>, _>(index)
                .map_err(|error| {
                    TransferSqlError::database(format!(
                        "cannot decode {table}.{} in PostgreSQL: {error}",
                        spec.name
                    ))
                })?
                .map_or(Value::Null, |value| Value::Number(i64::from(value).into())),
        };
        map.insert(spec.name.clone(), value);
    }
    Ok(map)
}

/// An open repeatable-read, read-only PostgreSQL snapshot of one Space.
#[cfg(feature = "postgres")]
pub struct PostgresSnapshot {
    transaction: sqlx::Transaction<'static, sqlx::Postgres>,
    space_id: Id,
    meta: SnapshotSourceMeta,
    tables: Vec<SnapshotTablePlan>,
}

#[cfg(feature = "postgres")]
impl PostgresSnapshot {
    /// Opens one repeatable-read read-only transaction with the Space-scoped
    /// `neha.space_id` GUC set before any query.
    pub async fn open(pool: &PgPool, space_id: Id) -> Result<Self, TransferSqlError> {
        let mut transaction = pool.begin().await.map_err(TransferSqlError::database)?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *transaction)
            .await
            .map_err(TransferSqlError::database)?;
        let _: String = sqlx::query_scalar("SELECT set_config('neha.space_id', $1, true)")
            .bind(space_id.to_string())
            .fetch_one(&mut *transaction)
            .await
            .map_err(TransferSqlError::database)?;
        let (meta, tables) = Self::read_metadata(&mut transaction, space_id).await?;
        Ok(Self {
            transaction,
            space_id,
            meta,
            tables,
        })
    }

    async fn read_metadata(
        connection: &mut sqlx::PgConnection,
        space_id: Id,
    ) -> Result<(SnapshotSourceMeta, Vec<SnapshotTablePlan>), TransferSqlError> {
        let versions = sqlx::query("SELECT version, min_reader_version FROM neha_schema")
            .fetch_all(&mut *connection)
            .await
            .map_err(TransferSqlError::database)?;
        if versions.len() != 1 {
            return Err(TransferSqlError::source(
                "PostgreSQL source has no single neha_schema version row",
            ));
        }
        let schema_version: i64 = versions[0]
            .try_get("version")
            .map_err(TransferSqlError::database)?;
        if schema_version != SCHEMA_VERSION {
            return Err(TransferSqlError::source(format!(
                "source Space schema version {schema_version} is not this build's {SCHEMA_VERSION}"
            )));
        }
        {
            let mut exec = crate::db::DbExec::Postgres {
                conn: &mut *connection,
                space_id: Some(*space_id.as_uuid()),
            };
            validate_source_projection_trust(&mut exec).await?;
        }

        let column_rows = sqlx::query(
            "SELECT c.relname::text AS table_name, \
                    a.attname::text AS column_name, \
                    pg_catalog.format_type(a.atttypid, a.atttypmod) AS data_type \
             FROM pg_catalog.pg_attribute a \
             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
               AND c.relname = ANY($1) \
               AND c.relkind IN ('r', 'p') \
               AND a.attnum > 0 \
               AND NOT a.attisdropped \
               AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                    OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT')) \
             ORDER BY c.relname, a.attnum",
        )
        .bind(EXPORT_TABLES)
        .fetch_all(&mut *connection)
        .await
        .map_err(TransferSqlError::database)?;
        let mut columns: BTreeMap<String, Vec<ColumnSpec>> = BTreeMap::new();
        for row in column_rows {
            let table: String = row
                .try_get("table_name")
                .map_err(TransferSqlError::database)?;
            let name: String = row
                .try_get("column_name")
                .map_err(TransferSqlError::database)?;
            let data_type: String = row
                .try_get("data_type")
                .map_err(TransferSqlError::database)?;
            if name == "space_id" {
                continue;
            }
            let kind = match data_type.as_str() {
                "text" => ColumnKind::Text,
                "bigint" => ColumnKind::BigInt,
                "integer" => ColumnKind::Integer,
                other => {
                    return Err(TransferSqlError::source(format!(
                        "source table {table} column {name} has unsupported PostgreSQL type {other:?}; BLOB columns cannot be exported"
                    )));
                }
            };
            columns
                .entry(table)
                .or_default()
                .push(ColumnSpec { name, kind });
        }
        for table in EXPORT_TABLES {
            match columns.get(*table) {
                None => {
                    return Err(TransferSqlError::source(format!(
                        "source Space database is missing table {table}"
                    )));
                }
                Some(specs) if specs.is_empty() => {
                    return Err(TransferSqlError::source(format!(
                        "source table {table} has no exportable columns"
                    )));
                }
                Some(_) => {}
            }
        }
        validate_sensitive_columns(&columns)?;

        let pk_rows = sqlx::query(
            "SELECT c.relname::text AS table_name, \
                    a.attname::text AS column_name, \
                    k.ord AS ordinal \
             FROM pg_catalog.pg_constraint con \
             JOIN pg_catalog.pg_class c ON c.oid = con.conrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             JOIN LATERAL unnest(con.conkey) WITH ORDINALITY AS k(attnum, ord) ON true \
             JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum = k.attnum \
             WHERE n.nspname = current_schema() \
               AND c.relname = ANY($1) \
               AND con.contype = 'p' \
               AND a.attnum > 0 \
               AND NOT a.attisdropped \
             ORDER BY c.relname, k.ord",
        )
        .bind(EXPORT_TABLES)
        .fetch_all(&mut *connection)
        .await
        .map_err(TransferSqlError::database)?;
        let mut order_columns: HashMap<String, Vec<String>> = HashMap::new();
        for row in pk_rows {
            let table: String = row
                .try_get("table_name")
                .map_err(TransferSqlError::database)?;
            let name: String = row
                .try_get("column_name")
                .map_err(TransferSqlError::database)?;
            if name == "space_id" {
                continue;
            }
            order_columns.entry(table).or_default().push(name);
        }
        let mut plans = Vec::with_capacity(EXPORT_TABLES.len());
        for table in EXPORT_TABLES {
            let specs = &columns[*table];
            let order = order_columns
                .entry((*table).to_owned())
                .or_insert_with(|| specs.iter().map(|spec| spec.name.clone()).collect());
            if order.is_empty() {
                order.extend(specs.iter().map(|spec| spec.name.clone()));
            }
            plans.push(SnapshotTablePlan {
                table,
                columns: specs.clone(),
                order: order.clone(),
            });
        }

        let owner_rows = sqlx::query(
            "SELECT user_id FROM space_users WHERE space_id = $1::uuid AND role = 'owner'",
        )
        .bind(*space_id.as_uuid())
        .fetch_all(&mut *connection)
        .await
        .map_err(TransferSqlError::database)?;
        if owner_rows.len() != 1 {
            return Err(TransferSqlError::source(format!(
                "source Space has {} space_users owner rows; exactly one is required",
                owner_rows.len()
            )));
        }
        let owner_id: String = owner_rows[0]
            .try_get("user_id")
            .map_err(TransferSqlError::database)?;
        if owner_id.is_empty() {
            return Err(TransferSqlError::source(
                "source Space owner row has an empty user_id",
            ));
        }

        let marker_rows = sqlx::query(
            "SELECT key, value FROM meta WHERE space_id = $1::uuid AND key IN (\
             'space_scope', 'floor_seq', \
             'min_reader_version')",
        )
        .bind(*space_id.as_uuid())
        .fetch_all(&mut *connection)
        .await
        .map_err(TransferSqlError::database)?;
        let mut markers: BTreeMap<String, String> = BTreeMap::new();
        for row in marker_rows {
            markers.insert(
                row.try_get("key").map_err(TransferSqlError::database)?,
                row.try_get("value").map_err(TransferSqlError::database)?,
            );
        }
        let used_bot_workspace_dirs: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT folder_name FROM bot_workspace_dir_reservations \
             WHERE space_id = $1::uuid ORDER BY folder_name",
        )
        .bind(*space_id.as_uuid())
        .fetch_all(&mut *connection)
        .await
        .map_err(TransferSqlError::database)?;
        let cursor: Option<i64> =
            sqlx::query_scalar("SELECT last_seq FROM space_cursors WHERE space_id = $1::uuid")
                .bind(*space_id.as_uuid())
                .fetch_optional(&mut *connection)
                .await
                .map_err(TransferSqlError::database)?;
        let cursor = cursor
            .ok_or_else(|| TransferSqlError::source("source Space has no space_cursors row"))?;
        if cursor < 0 {
            return Err(TransferSqlError::source(format!(
                "source Space cursor last_seq is negative: {cursor}"
            )));
        }
        let active_run_rows = sqlx::query(
            "SELECT run_id FROM runs WHERE space_id = $1::uuid \
             AND status IN ('queued', 'running', 'waiting')",
        )
        .bind(*space_id.as_uuid())
        .fetch_all(&mut *connection)
        .await
        .map_err(TransferSqlError::database)?;
        let mut active_run_ids = Vec::with_capacity(active_run_rows.len());
        for row in active_run_rows {
            active_run_ids.push(row.try_get("run_id").map_err(TransferSqlError::database)?);
        }
        let meta = SnapshotSourceMeta {
            schema_version,
            space_scope: markers.get("space_scope").cloned(),
            last_seq: Some(cursor.to_string()),
            floor_seq: markers.get("floor_seq").cloned(),
            min_reader_version: markers.get("min_reader_version").cloned(),
            owner_user_ids: vec![owner_id],
            used_bot_workspace_dirs,
            active_run_ids,
        };
        Ok((meta, plans))
    }

    /// The source markers and rows read from the snapshot.
    pub fn meta(&self) -> &SnapshotSourceMeta {
        &self.meta
    }

    /// The canonical source table plans in export order.
    pub fn tables(&self) -> &[SnapshotTablePlan] {
        &self.tables
    }

    /// Streams every row of `table` in its canonical order into `sink`.
    pub async fn write_table<S: SnapshotSink>(
        &mut self,
        table: &str,
        sink: &mut S,
    ) -> Result<(), SnapshotError<S::Error>> {
        let plan = self
            .tables
            .iter()
            .find(|plan| plan.table == table)
            .ok_or_else(|| {
                SnapshotError::Sql(TransferSqlError::database(format!(
                    "unknown export table {table}"
                )))
            })?;
        let select = plan
            .columns
            .iter()
            .map(|spec| quote_ident(&spec.name))
            .collect::<Vec<_>>()
            .join(", ");
        let order = plan
            .order
            .iter()
            .map(|name| quote_ident(name))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {select} FROM {} WHERE \"space_id\" = $1::uuid ORDER BY {order}",
            quote_ident(table)
        );
        let space_uuid = *self.space_id.as_uuid();
        let mut rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(space_uuid)
            .fetch(&mut *self.transaction);
        while let Some(row) = rows
            .try_next()
            .await
            .map_err(|error| SnapshotError::Sql(TransferSqlError::database(error)))?
        {
            let map =
                postgres_row_to_map(table, &row, &plan.columns).map_err(SnapshotError::Sql)?;
            sink.write_row(table, map)
                .await
                .map_err(SnapshotError::Sink)?;
        }
        Ok(())
    }

    /// Commits the read-only snapshot transaction.
    pub async fn finish(self) -> Result<(), TransferSqlError> {
        self.transaction
            .commit()
            .await
            .map_err(TransferSqlError::database)
    }
}
