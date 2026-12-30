//! PostgreSQL read-only export snapshots.

use std::collections::{BTreeMap, HashMap};

use futures_util::TryStreamExt as _;
use neha::id::Id;
use neha_sql::db::PgPool;
use serde_json::{Map, Value};
use sqlx::Row as _;

use super::{SnapshotError, SnapshotSink, SnapshotSourceMeta};
use super::{
    validate_sensitive_columns, validate_source_projection_trust, validate_source_reader_floor,
};
use crate::schema::SCHEMA_VERSION;
use crate::transfer::{
    ColumnKind, ColumnSpec, EXPORT_TABLES, SnapshotTablePlan, TransferSqlError, quote_ident,
};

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
pub struct PostgresSnapshot {
    transaction: sqlx::Transaction<'static, sqlx::Postgres>,
    space_id: Id,
    meta: SnapshotSourceMeta,
    tables: Vec<SnapshotTablePlan>,
}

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
        let reader_raw: Option<String> = sqlx::query_scalar(
            "SELECT value FROM meta WHERE space_id = $1::uuid AND key = 'min_reader_version'",
        )
        .bind(*space_id.as_uuid())
        .fetch_optional(&mut *connection)
        .await
        .map_err(TransferSqlError::database)?;
        validate_source_reader_floor(reader_raw.as_deref())?;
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
