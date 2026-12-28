//! Privilege-aware `pg_catalog` probes, schema locks, and version checks.

use sqlx::PgConnection;

use crate::schema::{
    SchemaError, V56_TABLES, V58_TABLES, V59_TABLES, V60_TABLES, V61_TABLES, V63_TABLES,
    V64_TABLES, V65_TABLES, V69_TABLES, V70_TABLES, V74_TABLES, V76_TABLES, V77_TABLES,
};

use super::ddl::SPACE_TABLES;

/// Checks whether a table or view visible to `current_user` exists in
/// `current_schema()`, matching `information_schema.tables` privilege rules.
pub async fn table_exists(connection: &mut PgConnection, table: &str) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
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
    .await.map_err(crate::schema::schema_database)
}

/// Returns which tables in `tables` exist and are visible to `current_user` in
/// `current_schema()`, matching `information_schema.tables` privilege rules.
pub async fn existing_tables(
    connection: &mut PgConnection,
    tables: &[&str],
) -> Result<Vec<String>, SchemaError> {
    sqlx::query_scalar(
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
    .await.map_err(crate::schema::schema_database)
}

pub(crate) async fn existing_table_count(
    connection: &mut PgConnection,
    tables: &[&str],
) -> Result<usize, SchemaError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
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
    .fetch_one(&mut *connection)
    .await.map_err(crate::schema::schema_database)?;
    Ok(count.max(0) as usize)
}

/// Checks whether a live column visible to `current_user` exists on a table or
/// view in `current_schema()`, matching `information_schema.columns` rules.
pub async fn column_exists(
    connection: &mut PgConnection,
    table: &str,
    column: &str,
) -> Result<bool, SchemaError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = $1 \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND a.attname = $2 \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES')))",
    )
    .bind(table)
    .bind(column)
    .fetch_one(&mut *connection)
    .await.map_err(crate::schema::schema_database)
}

pub(crate) async fn existing_column_count(
    connection: &mut PgConnection,
    table: &str,
    columns: &[&str],
) -> Result<usize, SchemaError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = $1 \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND a.attname = ANY($2) \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES'))",
    )
    .bind(table)
    .bind(columns)
    .fetch_one(&mut *connection)
    .await.map_err(crate::schema::schema_database)?;
    Ok(count.max(0) as usize)
}

/// Acquires the schema-initialization advisory lock for the active transaction.
pub async fn acquire_init_lock(connection: &mut PgConnection) -> Result<(), SchemaError> {
    // Keep the legacy 1-arg advisory lock on `public` so mixed N/N-1 processes
    // remain mutually exclusive; scope non-public schemas by name so isolated
    // test schemas initialize concurrently.
    sqlx::query(
        "DO $$ BEGIN \
           IF current_schema() = 'public' THEN \
             PERFORM pg_advisory_xact_lock(734_220_001); \
           ELSE \
             PERFORM pg_advisory_xact_lock(734_220_001, hashtext(COALESCE(current_schema(), ''))); \
           END IF; \
         END $$",
    )
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Session-level advisory lock key serializing `migrate-schema` and all
/// post-commit `CREATE/DROP INDEX CONCURRENTLY` work on one schema.
pub const CONCURRENT_INDEX_SESSION_LOCK_KEY: i64 = 734_220_002;

/// Handle for a held session-level PostgreSQL advisory lock.
#[derive(Debug, Clone)]
pub struct SchemaSessionLock {
    key: i64,
    schema: String,
}

pub(crate) async fn current_schema_name(
    connection: &mut PgConnection,
) -> Result<String, SchemaError> {
    let schema: Option<String> = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    schema
        .filter(|name| !name.is_empty())
        .ok_or_else(|| SchemaError::Database("PostgreSQL current_schema() is empty".to_owned()))
}

/// Acquires a session-level PostgreSQL advisory lock sharing the exact same
/// 1-arg (`public`) / 2-arg (non-`public`) keyspace as the corresponding
/// transaction-scoped lock so autocommit `CREATE/DROP INDEX CONCURRENTLY`
/// phases remain mutually exclusive with both N and N-1 binaries.
pub async fn acquire_schema_session_lock(
    connection: &mut PgConnection,
    key: i64,
) -> Result<SchemaSessionLock, SchemaError> {
    let schema = current_schema_name(connection).await?;
    if schema == "public" {
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(key)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    } else {
        let key_i32 = i32::try_from(key).map_err(|_| {
            SchemaError::Database(format!("advisory lock key {key} exceeds integer range"))
        })?;
        sqlx::query("SELECT pg_advisory_lock($1, hashtext($2))")
            .bind(key_i32)
            .bind(&schema)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(SchemaSessionLock { key, schema })
}

/// Releases a session-level PostgreSQL advisory lock acquired by
/// [`acquire_schema_session_lock`].
pub async fn release_schema_session_lock(
    connection: &mut PgConnection,
    lock: SchemaSessionLock,
) -> Result<(), SchemaError> {
    let unlocked: bool = if lock.schema == "public" {
        sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
            .bind(lock.key)
            .fetch_one(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?
    } else {
        let key_i32 = i32::try_from(lock.key).map_err(|_| {
            SchemaError::Database(format!(
                "advisory lock key {} exceeds integer range",
                lock.key
            ))
        })?;
        sqlx::query_scalar("SELECT pg_advisory_unlock($1, hashtext($2))")
            .bind(key_i32)
            .bind(&lock.schema)
            .fetch_one(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?
    };
    if !unlocked {
        return Err(SchemaError::Database(format!(
            "PostgreSQL advisory lock {} for schema {} was not held on unlock",
            lock.key, lock.schema
        )));
    }
    Ok(())
}

/// Reads the version from a schema version table when it exists in `current_schema()`.
pub async fn table_version(
    connection: &mut PgConnection,
    table: &str,
) -> Result<Option<i64>, SchemaError> {
    let present: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = $1 \
           AND c.relkind IN ('r', 'p', 'v', 'f'))",
    )
    .bind(table)
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if !present {
        return Ok(None);
    }
    let version: i64 =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT version FROM {table}")))
            .fetch_one(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    Ok(Some(version))
}

/// Checks that every baseline Space table (plus `cluster_nodes`) exists and is
/// visible to `current_user` in `current_schema()`.
///
/// The additive schema 63 `digest_watermarks`, schema 64 `p2p_peers`, schema
/// 65 `bot_template_links`, schema 69 usage-total tables, schema 70
/// reservation table, schema 74 read-watermark table, schema 76
/// memory-tombstone table, and schema 77 run-steers table, plus the schema 71
/// coding-conversation columns, are
/// gated separately by [`v63_schema_present`], [`v64_schema_present`],
/// [`v65_schema_present`], [`v69_schema_present`], [`v70_schema_present`],
/// [`v74_schema_present`], [`v76_schema_present`], and
/// [`v77_schema_present`]; schema 66 columns are gated by
/// [`v66_schema_present`] so unexpanded N-1/N-2 databases report the exact
/// rollout requirement; schema 67 lookup indexes are enforced by
/// [`clean_space_indexes_valid`].
pub async fn space_tables_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    let mut required: Vec<&str> = SPACE_TABLES
        .iter()
        .copied()
        .filter(|table| {
            !V63_TABLES.contains(table)
                && !V64_TABLES.contains(table)
                && !V65_TABLES.contains(table)
                && !V69_TABLES.contains(table)
                && !V70_TABLES.contains(table)
                && !V74_TABLES.contains(table)
                && !V76_TABLES.contains(table)
                && !V77_TABLES.contains(table)
        })
        .collect();
    required.push("cluster_nodes");
    Ok(existing_table_count(connection, &required).await? == required.len())
}

/// Checks whether a named unique index exists on a table in the active
/// schema and is valid.
pub(crate) async fn unique_index_valid(
    connection: &mut PgConnection,
    table: &str,
    index: &str,
) -> Result<bool, SchemaError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_class t ON t.oid = i.indrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace \
         WHERE n.nspname = current_schema() \
           AND t.relname = $1 \
           AND c.relname = $2 \
           AND i.indisvalid \
           AND i.indisunique",
    )
    .bind(table)
    .bind(index)
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(count == 1)
}

/// Checks the schema 62 baseline catalog additions folded with the schema 61
/// layout that are not covered by
/// table presence alone: the channel/locale auxiliary tables and their columns,
/// `runs.finished_at`, the `page_public_links` token index, and the columns of
/// `library_pins`, `approval_exceptions`, and `labs_overrides`.
pub async fn baseline_space_catalog_present(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    let mut tables: Vec<&str> = Vec::new();
    tables.extend(V56_TABLES);
    tables.extend(V58_TABLES);
    tables.extend(V59_TABLES);
    tables.extend(V60_TABLES);
    tables.extend(V61_TABLES);
    if existing_table_count(connection, &tables).await? != tables.len() {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "channel_delivered_cards",
        &[
            "space_id",
            "connection_id",
            "card_kind",
            "card_id",
            "chat_id",
            "external_message_id",
            "created_at",
        ],
    )
    .await?
        != 7
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "channel_missed_notices",
        &[
            "space_id",
            "id",
            "connection_id",
            "kind",
            "summary",
            "created_at",
        ],
    )
    .await?
        != 6
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "user_locales",
        &["space_id", "user_id", "locale", "updated_at"],
    )
    .await?
        != 4
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "page_public_links",
        &["space_id", "page_id", "token_hash", "enabled_at", "seq"],
    )
    .await?
        != 5
    {
        return Ok(false);
    }
    if !unique_index_valid(connection, "page_public_links", "page_public_links_token").await? {
        return Ok(false);
    }
    let finished_at: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = 'runs' \
           AND c.relkind IN ('r', 'p', 'v', 'f') \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
           AND a.attname = 'finished_at' \
           AND pg_catalog.format_type(a.atttypid, a.atttypmod) = 'bigint' \
           AND NOT a.attnotnull \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT, INSERT, UPDATE, REFERENCES'))",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if finished_at != 1 {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "library_pins",
        &[
            "space_id",
            "user_id",
            "scope_id",
            "item_kind",
            "item_id",
            "pinned_at",
        ],
    )
    .await?
        != 6
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "approval_exceptions",
        &[
            "space_id",
            "user_id",
            "id",
            "effect",
            "text",
            "enabled",
            "created_at",
        ],
    )
    .await?
        != 7
    {
        return Ok(false);
    }
    if existing_column_count(
        connection,
        "labs_overrides",
        &[
            "space_id",
            "scope",
            "user_id",
            "flag_key",
            "enabled",
            "updated_seq",
        ],
    )
    .await?
        != 6
    {
        return Ok(false);
    }
    Ok(true)
}

pub async fn check_version(
    connection: &mut PgConnection,
    table: &str,
    supported: i64,
) -> Result<(), SchemaError> {
    let stored: Option<i64> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT version FROM {table}")))
            .fetch_optional(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    if let Some(found) = stored {
        if found > supported {
            return Err(SchemaError::TooNew { found, supported });
        }
        if found < supported {
            return Err(SchemaError::InvalidMinReaderVersion);
        }
    } else {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {table} (version, min_reader_version) VALUES ($1, $2)"
        )))
        .bind(supported)
        .bind(supported)
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}
