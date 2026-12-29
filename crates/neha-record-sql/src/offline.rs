//! Offline Space SQL reads for the hosting layer.
//!
//! SQLite keeps one database inside a Space home; PostgreSQL keeps every cold
//! Space in the shared schema. Both backends answer the same offline questions
//! (canonical roster directory, roster watermark, departure rows, landing
//! title, restore lease) from canonical tables and the record markers.
//!
//! The hosting layer keeps the filesystem/layout checks, Identity reads, and
//! departure policy; this module owns the SQL and row decoding. An untrusted
//! saved projection state (a rebuild cursor or `floor_seq > last_seq`) is
//! refused here exactly as the Record refuses it.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use neha::id::Id;
#[cfg(feature = "postgres")]
use neha::record::{BotAccess, GroupMemberRef, GroupRole, PageAccess, TaskState};
use neha::role::Role;
use neha::seq::Seq;
use neha::space_backend::OfflineDirectory;
#[cfg(feature = "postgres")]
use neha::time::Timestamp;
use neha_record::projection::ProjectionMetadata;
#[cfg(feature = "postgres")]
use neha_record::state::GroupMemberView;
use serde_json::Value;
use sqlx::Row as _;

use crate::store::StoreError;
#[cfg(feature = "postgres")]
use crate::store::{InboundClaim, StoredChannelConnection};
use sqlx::Connection as _;

#[cfg(feature = "postgres")]
use neha_sql::db::{PgConnection, PgPool, ScopedPgTx, set_space_config};
#[cfg(feature = "postgres")]
use neha_sql::postgres::existing_tables;

/// Decoded offline roster built from canonical `space_users` + `space_settings`.
#[derive(Default)]
pub(crate) struct OfflineRoster {
    roles: HashMap<Id, Role>,
}

impl OfflineRoster {
    pub(crate) fn from_canonical_rows(
        users: &[(String, String, i64)],
        settings: &[(String, i64)],
        last_seq: Seq,
    ) -> Option<(Self, Option<Seq>)> {
        if users.is_empty() && settings.is_empty() && last_seq == Seq::ZERO {
            return Some((Self::default(), None));
        }
        if settings.len() != 1 {
            return None;
        }
        let settings_seq = Seq::from_i64(settings[0].1)?;
        if settings_seq > last_seq {
            return None;
        }
        let user_order: Vec<Id> = serde_json::from_str(&settings[0].0).ok()?;
        let mut roster = Self::default();
        let mut roster_seq: Option<Seq> = (settings_seq > Seq::ZERO).then_some(settings_seq);
        for (user_id, role_str, updated_seq) in users {
            let id: Id = user_id.parse().ok()?;
            let role: Role = serde_json::from_value(Value::String(role_str.clone())).ok()?;
            let updated_seq = Seq::from_i64(*updated_seq)?;
            if updated_seq > last_seq {
                return None;
            }
            if updated_seq > Seq::ZERO {
                roster_seq = Some(roster_seq.map_or(updated_seq, |cur| cur.max(updated_seq)));
            }
            if roster.roles.insert(id, role).is_some() {
                return None;
            }
        }
        let ordered: HashSet<Id> = user_order.iter().copied().collect();
        let current: HashSet<Id> = roster.roles.keys().copied().collect();
        if ordered.len() != user_order.len() || ordered != current {
            return None;
        }
        if roster.roles.values().filter(|role| role.owns()).count() > 1 {
            return None;
        }
        Some((roster, roster_seq))
    }

    pub(crate) fn into_roles(mut self) -> Vec<(Id, Role)> {
        let mut roles: Vec<_> = self.roles.drain().collect();
        roles.sort_by_key(|(id, _)| *id);
        roles
    }
}

/// Whether an offline roster reader may trust the metadata cursors it read.
/// A finished Space has no rebuild cursor, `floor_seq <= last_seq`, and (for
/// pre-78 Spaces) a matching `projection_seq`.
pub fn offline_metadata_trusted(metadata: &ProjectionMetadata) -> bool {
    metadata.rebuild_cursor.is_none()
        && metadata.floor_seq <= metadata.last_seq
        && metadata.compatibility_gate().is_ok()
}

fn corrupt(message: impl Into<String>) -> StoreError {
    StoreError::Corrupt(message.into())
}

fn database<E: std::fmt::Display>(error: E) -> StoreError {
    StoreError::Database(error.to_string())
}

/// Parses a canonical non-negative ASCII-digit sequence cursor from `meta`.
fn parse_ascii_seq(value: &str) -> Option<Seq> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<i64>().ok().and_then(Seq::from_i64)
}

/// Parses an optional `meta.min_reader_version` value and refuses versions
/// newer than this build's `SCHEMA_VERSION`.
fn parse_optional_min_reader_version(raw: Option<String>) -> Option<Option<i64>> {
    match raw {
        None => Some(None),
        Some(text) => {
            let version = text.parse::<i64>().ok()?;
            if version > crate::schema::SCHEMA_VERSION {
                return None;
            }
            Some(Some(version))
        }
    }
}

#[cfg(feature = "postgres")]
fn parse_optional_meta_seq(raw: Option<String>) -> Option<Option<Seq>> {
    match raw {
        None => Some(None),
        Some(text) => {
            if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            text.parse::<i64>().ok().and_then(Seq::from_i64).map(Some)
        }
    }
}

/// The single read-only SQLite handle used by offline hosting reads.
pub struct OfflineSqlite {
    connection: sqlx::SqliteConnection,
}

impl OfflineSqlite {
    /// Opens one read-only SQLite connection. An unreadable database returns
    /// `Ok(None)` just as the hosting layer's missing-database path does.
    pub async fn open_read_only(db_path: &Path) -> Result<Option<Self>, StoreError> {
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(db_path)
            .read_only(true)
            .busy_timeout(std::time::Duration::from_secs(5));
        match <sqlx::SqliteConnection as sqlx::Connection>::connect_with(&options).await {
            Ok(connection) => Ok(Some(Self { connection })),
            Err(_) => Ok(None),
        }
    }

    async fn read_sqlite_marker(
        connection: &mut sqlx::SqliteConnection,
        space_id: Id,
    ) -> Result<Option<ProjectionMetadata>, sqlx::Error> {
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut *connection)
            .await?;
        if version <= 0 || version > crate::schema::SCHEMA_VERSION {
            return Ok(None);
        }
        let rows = sqlx::query(
            "SELECT key, value FROM meta WHERE key IN \
             ('last_seq', 'floor_seq', 'projection_seq', 'rebuild_cursor', \
              'space_scope', 'min_reader_version')",
        )
        .fetch_all(&mut *connection)
        .await?;
        let mut last_seq = None;
        let mut floor_seq = Seq::ZERO;
        let mut projection_seq = None;
        let mut rebuild_cursor = None;
        let mut space_scope = None;
        let mut min_reader_version = None;
        for row in rows {
            let key: String = row.try_get("key")?;
            let value: String = row.try_get("value")?;
            match key.as_str() {
                "last_seq" => last_seq = parse_ascii_seq(&value),
                "floor_seq" => {
                    let Some(parsed) = parse_ascii_seq(&value) else {
                        return Ok(None);
                    };
                    floor_seq = parsed;
                }
                "projection_seq" => projection_seq = Some(value),
                "rebuild_cursor" => {
                    let Some(parsed) = parse_ascii_seq(&value) else {
                        return Ok(None);
                    };
                    rebuild_cursor = Some(parsed);
                }
                "space_scope" => space_scope = Some(value),
                "min_reader_version" => min_reader_version = Some(value),
                _ => {}
            }
        }
        let Some(parsed_min_reader_version) = parse_optional_min_reader_version(min_reader_version)
        else {
            return Ok(None);
        };
        if space_scope.as_deref() != Some(space_id.to_string().as_str()) {
            return Ok(None);
        }
        let Some(last_seq) = last_seq else {
            return Ok(None);
        };
        Ok(Some(ProjectionMetadata {
            last_seq,
            floor_seq,
            rebuild_cursor,
            projection_seq,
            min_reader_version: parsed_min_reader_version,
            hot_projections: None,
            has_projection_rows: None,
        }))
    }

    /// Reads the persisted record marker for `space_id`.
    pub async fn read_marker(
        &mut self,
        space_id: Id,
    ) -> Result<Option<ProjectionMetadata>, StoreError> {
        Self::read_sqlite_marker(&mut self.connection, space_id)
            .await
            .map_err(database)
    }

    /// Reads the canonical roster directory and delegated Account ids.
    pub async fn read_directory(
        &mut self,
        space_id: Id,
        delegated_issuer: &str,
    ) -> Result<Option<OfflineDirectory>, StoreError> {
        let mut transaction = self.connection.begin().await.map_err(database)?;
        let direct: Result<OfflineDirectory, StoreError> = async {
            let metadata = Self::read_sqlite_marker(&mut transaction, space_id)
                .await
                .map_err(database)?
                .ok_or_else(|| corrupt("the Space database has no readable cursor"))?;
            if !offline_metadata_trusted(&metadata) {
                return Err(corrupt(
                    "the Space's saved projection state is not trusted; restore it from a backup or open it with the previous release",
                ));
            }
            let v52_tables: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_master \
                 WHERE type = 'table' AND name IN ('space_users', 'space_settings')",
            )
            .fetch_one(&mut *transaction)
            .await
            .map_err(database)?;
            if v52_tables != 2 {
                return Err(corrupt("the Space database is missing its roster tables"));
            }
            let users: Vec<(String, String, i64)> = sqlx::query_as(
                "SELECT user_id, role, updated_seq FROM space_users ORDER BY user_id",
            )
            .fetch_all(&mut *transaction)
            .await
            .map_err(database)?;
            let settings: Vec<(String, i64)> = sqlx::query_as(
                "SELECT user_order_json, updated_seq FROM space_settings \
                 WHERE singleton = 'singleton'",
            )
            .fetch_all(&mut *transaction)
            .await
            .map_err(database)?;
            let (roster, roster_seq) =
                OfflineRoster::from_canonical_rows(&users, &settings, metadata.last_seq)
                    .ok_or_else(|| corrupt("the Space's roster rows are not valid at its cursor"))?;
            let identity_rows =
                sqlx::query("SELECT subject, account_id FROM account_identities WHERE issuer = ?")
                    .bind(delegated_issuer)
                    .fetch_all(&mut *transaction)
                    .await
                    .map_err(database)?;
            let mut accounts = HashMap::with_capacity(identity_rows.len());
            for row in identity_rows {
                let subject: String = row.try_get("subject").map_err(database)?;
                let account_id: String = row.try_get("account_id").map_err(database)?;
                let account_id: Id = account_id
                    .parse()
                    .map_err(|_| corrupt("a delegated Account id is not a valid id"))?;
                accounts.insert(subject, account_id);
            }
            Ok(OfflineDirectory {
                roles: roster.into_roles(),
                accounts,
                roster_seq,
            })
        }
        .await;
        let _ = transaction.commit().await;
        direct.map(Some)
    }

    /// Reads the latest roster watermark when the canonical roster is current
    /// and trusted at the record cursor.
    pub async fn read_roster_watermark(&mut self, space_id: Id) -> Result<Option<Seq>, StoreError> {
        let mut transaction = self.connection.begin().await.map_err(database)?;
        let watermark = async {
            let Ok(Some(metadata)) = Self::read_sqlite_marker(&mut transaction, space_id).await
            else {
                return None;
            };
            if !offline_metadata_trusted(&metadata) {
                return None;
            }
            let v52_tables: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_master \
                 WHERE type = 'table' AND name IN ('space_users', 'space_settings')",
            )
            .fetch_one(&mut *transaction)
            .await
            .ok()?;
            if v52_tables != 2 {
                return None;
            }
            let raw_seq: i64 = sqlx::query_scalar(
                "SELECT MAX( \
                   COALESCE((SELECT MAX(updated_seq) FROM space_users), 0), \
                   COALESCE((SELECT MAX(updated_seq) FROM space_settings WHERE singleton = 'singleton'), 0) \
                 )",
            )
            .fetch_one(&mut *transaction)
            .await
            .ok()?;
            let seq = Seq::from_i64(raw_seq)?;
            (seq > Seq::ZERO && seq <= metadata.last_seq).then_some(seq)
        }
        .await;
        let _ = transaction.commit().await;
        Ok(watermark)
    }

    /// Reads the readable title of one Board, Group, or Bot landing target.
    pub async fn landing_title(
        &mut self,
        kind: &str,
        landing_id: Id,
    ) -> Result<Option<String>, StoreError> {
        let sql = match kind {
            "board" => "SELECT name FROM boards WHERE board_id = ? AND archived = 0",
            "group" => "SELECT name FROM groups WHERE group_id = ? AND archived = 0",
            "bot" => "SELECT name FROM bots WHERE bot_id = ?",
            _ => return Ok(None),
        };
        let name: Option<String> = sqlx::query_scalar(sql)
            .bind(landing_id.to_string())
            .fetch_optional(&mut self.connection)
            .await
            .ok()
            .flatten();
        Ok(name)
    }
}

/// The error classifications a cold Space login read can report.
#[derive(Debug, thiserror::Error)]
pub enum SpaceScopeError {
    /// The database could not be opened.
    #[error("{0}")]
    Open(String),
    /// The Space identity marker query failed.
    #[error("{0}")]
    Query(String),
}

/// Reads the persistent `space_scope` marker from one SQLite Space database.
pub async fn read_sqlite_space_scope(db_path: &Path) -> Result<Option<String>, SpaceScopeError> {
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(db_path)
        .read_only(true)
        .create_if_missing(false);
    let mut connection = <sqlx::SqliteConnection as sqlx::Connection>::connect_with(&options)
        .await
        .map_err(|error| SpaceScopeError::Open(error.to_string()))?;
    let scope: Option<String> =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'space_scope'")
            .fetch_optional(&mut connection)
            .await
            .map_err(|error| SpaceScopeError::Query(error.to_string()))?;
    let _ = sqlx::Connection::close(connection).await;
    Ok(scope)
}

/// The raw rows one departing Member's offline departure impact is computed
/// from; the hosting layer applies the departure policy to these rows.
#[cfg(feature = "postgres")]
#[derive(Clone, Debug, Default)]
pub struct OfflineDepartureRows {
    pub bots: Vec<(Id, Id, BotAccess)>,
    pub automations: Vec<(Id, Id)>,
    pub groups: Vec<OfflineGroupRow>,
    pub boards: Vec<OfflineBoardRow>,
    pub tasks: Vec<OfflineTaskRow>,
}

#[cfg(feature = "postgres")]
#[derive(Clone, Debug)]
pub struct OfflineGroupRow {
    pub group: Id,
    pub owner: Id,
    pub everyone: Option<GroupRole>,
    pub members: Vec<GroupMemberView>,
}

#[cfg(feature = "postgres")]
#[derive(Clone, Debug)]
pub struct OfflineBoardRow {
    pub board: Id,
    pub owner: Id,
    pub standalone: bool,
    pub members: Vec<GroupMemberView>,
    pub everyone: Option<GroupRole>,
}

#[cfg(feature = "postgres")]
#[derive(Clone, Debug)]
pub struct OfflineTaskRow {
    pub group: Id,
    pub owner: Id,
    pub state: TaskState,
}

#[cfg(feature = "postgres")]
#[derive(Clone, Debug)]
pub struct OfflinePageRow {
    pub owner: Id,
    pub access: PageAccess,
    pub source_chat: Id,
    pub read_only: bool,
}

#[cfg(feature = "postgres")]
async fn read_marker(
    transaction: &mut PgConnection,
    space_id: Id,
) -> Result<Option<ProjectionMetadata>, StoreError> {
    let row = sqlx::query(
        "WITH marker AS ( \
           SELECT c.last_seq, \
             (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'floor_seq') AS floor_seq, \
             (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'projection_seq') AS projection_seq, \
             (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'rebuild_cursor') AS rebuild_cursor, \
             (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'min_reader_version') AS min_reader_version \
           FROM space_cursors c WHERE c.space_id = $1 \
         ) \
         SELECT last_seq, floor_seq, projection_seq, rebuild_cursor, min_reader_version FROM marker",
    )
    .bind(*space_id.as_uuid())
    .fetch_optional(&mut *transaction)
    .await
    .map_err(database)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let Some(last_seq) = Seq::from_i64(row.try_get("last_seq").map_err(database)?) else {
        return Err(corrupt("the Space database has an unreadable cursor"));
    };
    let Some(floor_seq) = parse_optional_meta_seq(row.try_get("floor_seq").map_err(database)?)
    else {
        return Err(corrupt("the Space database has an unreadable floor_seq"));
    };
    let projection_seq: Option<String> = row.try_get("projection_seq").map_err(database)?;
    let Some(rebuild_cursor) =
        parse_optional_meta_seq(row.try_get("rebuild_cursor").map_err(database)?)
    else {
        return Err(corrupt(
            "the Space database has an unreadable rebuild_cursor",
        ));
    };
    let Some(min_reader_version) =
        parse_optional_min_reader_version(row.try_get("min_reader_version").map_err(database)?)
    else {
        return Err(corrupt(
            "the Space database requires a newer release or has an unreadable min_reader_version",
        ));
    };
    Ok(Some(ProjectionMetadata {
        last_seq,
        floor_seq: floor_seq.unwrap_or(Seq::ZERO),
        rebuild_cursor,
        projection_seq,
        min_reader_version,
        hot_projections: None,
        has_projection_rows: None,
    }))
}

#[cfg(feature = "postgres")]
const ROSTER_WATERMARK_SQL: &str = "SELECT \
       c.last_seq, \
       (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'floor_seq') AS floor_seq, \
       (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'projection_seq') AS projection_seq, \
       (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'rebuild_cursor') AS rebuild_cursor, \
       (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'min_reader_version') AS min_reader_version, \
       GREATEST( \
         COALESCE((SELECT MAX(updated_seq) FROM space_users WHERE space_id = c.space_id), 0), \
         COALESCE((SELECT MAX(updated_seq) FROM space_settings WHERE space_id = c.space_id AND singleton = 'singleton'), 0) \
       ) AS roster_seq \
     FROM space_cursors c \
     WHERE c.space_id = $1";

#[cfg(feature = "postgres")]
fn parse_roster_watermark_row(row: &sqlx::postgres::PgRow) -> Result<Option<Seq>, sqlx::Error> {
    let Some(last_seq) = Seq::from_i64(row.try_get("last_seq")?) else {
        return Ok(None);
    };
    let floor_seq: Option<String> = row.try_get("floor_seq")?;
    let projection_seq: Option<String> = row.try_get("projection_seq")?;
    let rebuild_cursor: Option<String> = row.try_get("rebuild_cursor")?;
    let min_reader_version: Option<String> = row.try_get("min_reader_version")?;
    let Some(floor_seq) = parse_optional_meta_seq(floor_seq) else {
        return Ok(None);
    };
    let Some(rebuild_cursor) = parse_optional_meta_seq(rebuild_cursor) else {
        return Ok(None);
    };
    let Some(min_reader_version) = parse_optional_min_reader_version(min_reader_version) else {
        return Ok(None);
    };
    let metadata = ProjectionMetadata {
        last_seq,
        floor_seq: floor_seq.unwrap_or(Seq::ZERO),
        rebuild_cursor,
        projection_seq,
        min_reader_version,
        hot_projections: None,
        has_projection_rows: None,
    };
    if !offline_metadata_trusted(&metadata) {
        return Ok(None);
    }
    let Some(roster_seq) = Seq::from_i64(row.try_get("roster_seq")?) else {
        return Ok(None);
    };
    Ok((roster_seq > Seq::ZERO && roster_seq <= last_seq).then_some(roster_seq))
}

/// Reads a cold PostgreSQL Space's roles and roster watermark.
///
/// Returns `None` when the Space has no readable record cursor; an untrusted
/// saved projection state is refused.
#[cfg(feature = "postgres")]
pub async fn read_postgres_directory(
    pool: &PgPool,
    space_id: Id,
) -> Result<Option<OfflineDirectory>, StoreError> {
    let mut tx = ScopedPgTx::begin_repeatable_read(pool, space_id)
        .await
        .map_err(database)?;
    let result: Result<Option<OfflineDirectory>, StoreError> = async {
        let Some(metadata) = read_marker(tx.conn_mut(), space_id).await? else {
            return Ok(None);
        };
        if !offline_metadata_trusted(&metadata) {
            return Err(corrupt(
                "the Space's saved projection state is not trusted; restore it from a backup or open it with the previous release",
            ));
        }
        if metadata.last_seq == Seq::ZERO {
            return Ok(Some(OfflineDirectory {
                roles: Vec::new(),
                accounts: HashMap::new(),
                roster_seq: None,
            }));
        }
        let users: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT user_id, role, updated_seq FROM space_users \
             WHERE space_id = $1 ORDER BY user_id",
        )
        .bind(*space_id.as_uuid())
        .fetch_all(tx.conn_mut())
        .await
        .map_err(database)?;
        let settings: Vec<(String, i64)> = sqlx::query_as(
            "SELECT user_order_json, updated_seq FROM space_settings \
             WHERE space_id = $1 AND singleton = 'singleton'",
        )
        .bind(*space_id.as_uuid())
        .fetch_all(tx.conn_mut())
        .await
        .map_err(database)?;
        let Some((roster, roster_seq)) =
            OfflineRoster::from_canonical_rows(&users, &settings, metadata.last_seq)
        else {
            return Err(corrupt(
                "the Space's roster rows are not valid at its cursor",
            ));
        };
        Ok(Some(OfflineDirectory {
            roles: roster.into_roles(),
            accounts: HashMap::new(),
            roster_seq,
        }))
    }
    .await;
    tx.commit().await.map_err(database)?;
    result
}

/// Reads one cold PostgreSQL Space's certified roster watermark.
#[cfg(feature = "postgres")]
pub async fn read_postgres_roster_watermark(
    pool: &PgPool,
    space_id: Id,
) -> Result<Option<Seq>, StoreError> {
    let mut tx = ScopedPgTx::begin_read(pool, space_id)
        .await
        .map_err(database)?;
    let row = sqlx::query(ROSTER_WATERMARK_SQL)
        .bind(*space_id.as_uuid())
        .fetch_optional(tx.conn_mut())
        .await
        .map_err(database)?;
    tx.commit().await.map_err(database)?;
    let Some(row) = row else {
        return Ok(None);
    };
    parse_roster_watermark_row(&row).map_err(database)
}

/// Reads certified roster watermarks for a batch of Spaces inside one
/// read-only transaction while enforcing forced per-Space RLS on every row.
#[cfg(feature = "postgres")]
pub async fn read_postgres_roster_watermarks(
    pool: &PgPool,
    spaces: &[Id],
) -> Result<HashMap<Id, Seq>, StoreError> {
    if spaces.is_empty() {
        return Ok(HashMap::new());
    }
    let mut unique = Vec::with_capacity(spaces.len());
    let mut seen = HashSet::with_capacity(spaces.len());
    for &space_id in spaces {
        if seen.insert(space_id) {
            unique.push(space_id);
        }
    }
    let mut transaction = pool.begin().await.map_err(database)?;
    sqlx::query("SET TRANSACTION READ ONLY")
        .execute(&mut *transaction)
        .await
        .map_err(database)?;
    let mut watermarks = HashMap::with_capacity(unique.len());
    for space_id in unique {
        let space_uuid = *space_id.as_uuid();
        set_space_config(&mut transaction, space_uuid)
            .await
            .map_err(database)?;
        let row = sqlx::query(ROSTER_WATERMARK_SQL)
            .bind(space_uuid)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(database)?;
        if let Some(row) = row
            && let Some(seq) = parse_roster_watermark_row(&row).map_err(database)?
        {
            watermarks.insert(space_id, seq);
        }
    }
    transaction.commit().await.map_err(database)?;
    Ok(watermarks)
}

/// Reads the readable title of one PostgreSQL landing target.
#[cfg(feature = "postgres")]
pub async fn read_postgres_landing_title(
    pool: &PgPool,
    space_id: Id,
    kind: &str,
    landing_id: Id,
) -> Result<Option<String>, StoreError> {
    let (table, id_column, archived_filter) = match kind {
        "board" => ("boards", "board_id", " AND archived = 0"),
        "group" => ("groups", "group_id", " AND archived = 0"),
        "bot" => ("bots", "bot_id", ""),
        _ => return Ok(None),
    };
    let mut tx = ScopedPgTx::begin_read(pool, space_id)
        .await
        .map_err(database)?;
    let present = existing_tables(tx.conn_mut(), &[table])
        .await
        .map_err(database)?;
    if !present.iter().any(|name| name == table) {
        let _ = tx.rollback().await;
        return Ok(None);
    }
    let sql = format!(
        "SELECT name FROM {table} WHERE space_id = $1 AND {id_column} = $2{archived_filter}"
    );
    let name: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(*space_id.as_uuid())
        .bind(landing_id.to_string())
        .fetch_optional(tx.conn_mut())
        .await
        .map_err(database)?;
    tx.commit().await.map_err(database)?;
    Ok(name)
}

/// A bounded-memory reader for one departing Member's PostgreSQL departure rows.
///
/// The non-Page rows are read once inside a repeatable-read read-only
/// transaction; owner Pages are streamed in `READ_BATCH_ROWS` keyset windows
/// through [`Self::read_pages`] so the caller applies the departure policy per
/// batch without retaining every Page row.
#[cfg(feature = "postgres")]
pub struct PostgresDepartureReader {
    transaction: Option<ScopedPgTx>,
    space_id: Id,
    account: Id,
    rows: OfflineDepartureRows,
}

#[cfg(feature = "postgres")]
fn invalid_departure() -> StoreError {
    corrupt("the Space's saved rows are not valid for departure")
}

#[cfg(feature = "postgres")]
impl PostgresDepartureReader {
    /// Opens the snapshot and reads the non-Page departure rows.
    ///
    /// An absent/empty Space returns empty rows. An untrusted saved projection
    /// state or an undecodable row is refused.
    pub async fn open(pool: &PgPool, space_id: Id, account: Id) -> Result<Self, StoreError> {
        let mut tx = ScopedPgTx::begin_repeatable_read(pool, space_id)
            .await
            .map_err(database)?;
        let Some(metadata) = read_marker(tx.conn_mut(), space_id).await? else {
            tx.commit().await.map_err(database)?;
            return Ok(Self {
                transaction: None,
                space_id,
                account,
                rows: OfflineDepartureRows::default(),
            });
        };
        if !offline_metadata_trusted(&metadata) {
            return Err(corrupt(
                "the Space's saved projection state is not trusted; restore it from a backup or open it with the previous release",
            ));
        }
        if metadata.last_seq == Seq::ZERO {
            tx.commit().await.map_err(database)?;
            return Ok(Self {
                transaction: None,
                space_id,
                account,
                rows: OfflineDepartureRows::default(),
            });
        }
        let mut rows = OfflineDepartureRows::default();

        let bot_rows =
            sqlx::query("SELECT bot_id, owner_id, access_json FROM bots WHERE space_id = $1")
                .bind(*space_id.as_uuid())
                .fetch_all(tx.conn_mut())
                .await
                .map_err(database)?;
        rows.bots.reserve(bot_rows.len());
        for row in bot_rows {
            let Ok(id) = row
                .try_get::<String, _>("bot_id")
                .map_err(database)?
                .parse::<Id>()
            else {
                return Err(invalid_departure());
            };
            let Ok(owner) = row
                .try_get::<String, _>("owner_id")
                .map_err(database)?
                .parse::<Id>()
            else {
                return Err(invalid_departure());
            };
            let access_json: String = row.try_get("access_json").map_err(database)?;
            let Ok(access) = serde_json::from_str::<BotAccess>(&access_json) else {
                return Err(invalid_departure());
            };
            rows.bots.push((id, owner, access));
        }

        let work_rows =
            sqlx::query("SELECT bot_id, creator_id FROM standing_works WHERE space_id = $1")
                .bind(*space_id.as_uuid())
                .fetch_all(tx.conn_mut())
                .await
                .map_err(database)?;
        rows.automations.reserve(work_rows.len());
        for row in work_rows {
            let Ok(bot) = row
                .try_get::<String, _>("bot_id")
                .map_err(database)?
                .parse::<Id>()
            else {
                return Err(invalid_departure());
            };
            let Ok(creator) = row
                .try_get::<String, _>("creator_id")
                .map_err(database)?
                .parse::<Id>()
            else {
                return Err(invalid_departure());
            };
            rows.automations.push((bot, creator));
        }

        let group_rows =
            sqlx::query("SELECT group_id, owner_id, everyone_role FROM groups WHERE space_id = $1")
                .bind(*space_id.as_uuid())
                .fetch_all(tx.conn_mut())
                .await
                .map_err(database)?;
        let mut group_owners: HashMap<Id, Id> = HashMap::with_capacity(group_rows.len());
        let mut group_everyone: HashMap<Id, Option<GroupRole>> =
            HashMap::with_capacity(group_rows.len());
        let mut group_members: HashMap<Id, Vec<GroupMemberView>> =
            HashMap::with_capacity(group_rows.len());
        for row in group_rows {
            let Ok(group_id) = row
                .try_get::<String, _>("group_id")
                .map_err(database)?
                .parse::<Id>()
            else {
                return Err(invalid_departure());
            };
            let Ok(owner) = row
                .try_get::<String, _>("owner_id")
                .map_err(database)?
                .parse::<Id>()
            else {
                return Err(invalid_departure());
            };
            let everyone = match row
                .try_get::<Option<String>, _>("everyone_role")
                .map_err(database)?
            {
                Some(raw) => match serde_json::from_value::<GroupRole>(Value::String(raw)) {
                    Ok(role) => Some(role),
                    Err(_) => return Err(invalid_departure()),
                },
                None => None,
            };
            group_owners.insert(group_id, owner);
            group_everyone.insert(group_id, everyone);
            group_members.insert(group_id, Vec::new());
        }
        let member_rows = sqlx::query(
            "SELECT group_id, member_kind, member_id, role, added_by, subscription \
             FROM group_members WHERE space_id = $1 \
             ORDER BY group_id ASC, ordinal ASC",
        )
        .bind(*space_id.as_uuid())
        .fetch_all(tx.conn_mut())
        .await
        .map_err(database)?;
        for row in member_rows {
            let Ok(group_id) = row
                .try_get::<String, _>("group_id")
                .map_err(database)?
                .parse::<Id>()
            else {
                return Err(invalid_departure());
            };
            let Some(members) = group_members.get_mut(&group_id) else {
                return Err(invalid_departure());
            };
            let Some(member) = decode_member_view(&row)? else {
                return Err(invalid_departure());
            };
            members.push(member);
        }
        for (group_id, owner) in group_owners {
            let members = group_members.remove(&group_id).unwrap_or_default();
            let everyone = group_everyone.remove(&group_id).flatten();
            rows.groups.push(OfflineGroupRow {
                group: group_id,
                owner,
                everyone,
                members,
            });
        }

        let board_rows = sqlx::query(
            "SELECT board_id, owner_id, standalone, everyone_role \
             FROM boards WHERE space_id = $1",
        )
        .bind(*space_id.as_uuid())
        .fetch_all(tx.conn_mut())
        .await
        .map_err(database)?;
        let mut board_meta: HashMap<Id, (Id, bool, Option<GroupRole>)> =
            HashMap::with_capacity(board_rows.len());
        let mut board_grants: HashMap<Id, Vec<GroupMemberView>> =
            HashMap::with_capacity(board_rows.len());
        for row in board_rows {
            let Ok(board_id) = row
                .try_get::<String, _>("board_id")
                .map_err(database)?
                .parse::<Id>()
            else {
                return Err(invalid_departure());
            };
            let Ok(owner) = row
                .try_get::<String, _>("owner_id")
                .map_err(database)?
                .parse::<Id>()
            else {
                return Err(invalid_departure());
            };
            let standalone = match row.try_get::<i32, _>("standalone").map_err(database)? {
                0 => false,
                1 => true,
                _ => return Err(invalid_departure()),
            };
            let everyone = match row
                .try_get::<Option<String>, _>("everyone_role")
                .map_err(database)?
            {
                Some(raw) => match serde_json::from_value::<GroupRole>(Value::String(raw)) {
                    Ok(role) => Some(role),
                    Err(_) => return Err(invalid_departure()),
                },
                None => None,
            };
            board_meta.insert(board_id, (owner, standalone, everyone));
            board_grants.insert(board_id, Vec::new());
        }
        let grant_rows = sqlx::query(
            "SELECT board_id, principal_kind, principal_id, role, added_by, subscription \
             FROM board_grants WHERE space_id = $1 \
             ORDER BY board_id ASC, ordinal ASC",
        )
        .bind(*space_id.as_uuid())
        .fetch_all(tx.conn_mut())
        .await
        .map_err(database)?;
        for row in grant_rows {
            let Ok(board_id) = row
                .try_get::<String, _>("board_id")
                .map_err(database)?
                .parse::<Id>()
            else {
                return Err(invalid_departure());
            };
            let Some(members) = board_grants.get_mut(&board_id) else {
                return Err(invalid_departure());
            };
            let Some(member) = decode_principal_view(&row)? else {
                return Err(invalid_departure());
            };
            members.push(member);
        }
        for (board_id, (owner, standalone, everyone)) in board_meta {
            let members = board_grants.remove(&board_id).unwrap_or_default();
            rows.boards.push(OfflineBoardRow {
                board: board_id,
                owner,
                standalone,
                members,
                everyone,
            });
        }

        let task_rows = sqlx::query(
            "SELECT task_id, group_id, owner_id, state FROM tasks \
             WHERE space_id = $1 AND owner_id = $2 \
               AND state IN ('draft', 'waiting', 'ready', 'claimed', 'blocked')",
        )
        .bind(*space_id.as_uuid())
        .bind(account.to_string())
        .fetch_all(tx.conn_mut())
        .await
        .map_err(database)?;
        rows.tasks.reserve(task_rows.len());
        for row in task_rows {
            let Ok(group) = row
                .try_get::<String, _>("group_id")
                .map_err(database)?
                .parse::<Id>()
            else {
                return Err(invalid_departure());
            };
            let Ok(owner) = row
                .try_get::<String, _>("owner_id")
                .map_err(database)?
                .parse::<Id>()
            else {
                return Err(invalid_departure());
            };
            let state: String = row.try_get("state").map_err(database)?;
            let state = match state.as_str() {
                "draft" => TaskState::Draft,
                "waiting" => TaskState::Waiting,
                "ready" => TaskState::Ready,
                "claimed" => TaskState::Claimed,
                "blocked" => TaskState::Blocked,
                _ => continue,
            };
            rows.tasks.push(OfflineTaskRow {
                group,
                owner,
                state,
            });
        }

        Ok(Self {
            transaction: Some(tx),
            space_id,
            account,
            rows,
        })
    }

    /// The non-Page departure rows read by [`Self::open`].
    pub fn rows(&self) -> &OfflineDepartureRows {
        &self.rows
    }

    /// Streams the departing Member's owner Pages in bounded keyset windows.
    ///
    /// Each callback receives at most `READ_BATCH_ROWS` rows, and the rows are
    /// discarded immediately after the callback returns so a large Page set
    /// stays O(batch) in memory while the same snapshot transaction remains
    /// open.
    pub async fn read_pages<F>(&mut self, mut on_batch: F) -> Result<(), StoreError>
    where
        F: FnMut(&[OfflinePageRow]),
    {
        let Some(tx) = self.transaction.as_mut() else {
            return Ok(());
        };
        let space_id = self.space_id;
        let account = self.account;
        let page_batch =
            i64::try_from(neha_record::store::read::READ_BATCH_ROWS).unwrap_or(i64::MAX);
        let mut after: Option<(i64, String)> = None;
        loop {
            let sql = if after.is_some() {
                "SELECT owner_id, chat_id, access, read_only, updated, page_id FROM pages \
                 WHERE space_id = $1 AND owner_id = $2 \
                   AND (updated < $3 OR (updated = $3 AND page_id < $4)) \
                 ORDER BY updated DESC, page_id DESC LIMIT $5"
            } else {
                "SELECT owner_id, chat_id, access, read_only, updated, page_id FROM pages \
                 WHERE space_id = $1 AND owner_id = $2 \
                 ORDER BY updated DESC, page_id DESC LIMIT $3"
            };
            let mut query = sqlx::query(sql)
                .bind(*space_id.as_uuid())
                .bind(account.to_string());
            query = match &after {
                Some((updated, page_id)) => {
                    query.bind(*updated).bind(page_id.clone()).bind(page_batch)
                }
                None => query.bind(page_batch),
            };
            let page_rows = query.fetch_all(tx.conn_mut()).await.map_err(database)?;
            let count = page_rows.len();
            let mut pages = Vec::with_capacity(page_rows.len());
            for page in &page_rows {
                let owner: String = page.try_get("owner_id").map_err(database)?;
                if owner.parse::<Id>().ok() != Some(account) {
                    return Err(invalid_departure());
                }
                let source_chat: Id = match page
                    .try_get::<String, _>("chat_id")
                    .map_err(database)?
                    .parse()
                {
                    Ok(chat) => chat,
                    Err(_) => return Err(invalid_departure()),
                };
                let access: PageAccess = match page.try_get::<String, _>("access") {
                    Ok(text) => match serde_json::from_str(&text) {
                        Ok(access) => access,
                        Err(_) => return Err(invalid_departure()),
                    },
                    Err(_) => return Err(invalid_departure()),
                };
                let read_only = match page.try_get::<i32, _>("read_only").map_err(database)? {
                    0 => false,
                    1 => true,
                    _ => return Err(invalid_departure()),
                };
                pages.push(OfflinePageRow {
                    owner: account,
                    access,
                    source_chat,
                    read_only,
                });
            }
            if !pages.is_empty() {
                on_batch(&pages);
            }
            if let Some(last) = page_rows.last() {
                after = Some((
                    last.try_get::<i64, _>("updated").map_err(database)?,
                    last.try_get::<String, _>("page_id").map_err(database)?,
                ));
            }
            if count < neha_record::store::read::READ_BATCH_ROWS {
                break;
            }
        }
        Ok(())
    }

    /// Commits the read-only snapshot transaction.
    pub async fn finish(mut self) -> Result<(), StoreError> {
        if let Some(tx) = self.transaction.take() {
            tx.commit().await.map_err(database)?;
        }
        Ok(())
    }
}

#[cfg(feature = "postgres")]
fn decode_member_view(row: &sqlx::postgres::PgRow) -> Result<Option<GroupMemberView>, StoreError> {
    let kind: String = row.try_get("member_kind").map_err(database)?;
    let Ok(member_id) = row
        .try_get::<String, _>("member_id")
        .map_err(database)?
        .parse::<Id>()
    else {
        return Ok(None);
    };
    let member = match kind.as_str() {
        "user" => GroupMemberRef::User { id: member_id },
        "bot" => GroupMemberRef::Bot { id: member_id },
        _ => return Ok(None),
    };
    let role_str: String = row.try_get("role").map_err(database)?;
    let Ok(role) = serde_json::from_value::<GroupRole>(Value::String(role_str)) else {
        return Ok(None);
    };
    let added_by = match row
        .try_get::<Option<String>, _>("added_by")
        .map_err(database)?
    {
        Some(raw) => match raw.parse::<Id>() {
            Ok(id) => Some(id),
            Err(_) => return Ok(None),
        },
        None => None,
    };
    let subscription = match row
        .try_get::<Option<String>, _>("subscription")
        .map_err(database)?
    {
        Some(raw) => match serde_json::from_value(Value::String(raw)) {
            Ok(sub) => Some(sub),
            Err(_) => return Ok(None),
        },
        None => None,
    };
    Ok(Some(GroupMemberView {
        member,
        role,
        added_by,
        subscription,
    }))
}

#[cfg(feature = "postgres")]
fn decode_principal_view(
    row: &sqlx::postgres::PgRow,
) -> Result<Option<GroupMemberView>, StoreError> {
    let kind: String = row.try_get("principal_kind").map_err(database)?;
    let Ok(principal_id) = row
        .try_get::<String, _>("principal_id")
        .map_err(database)?
        .parse::<Id>()
    else {
        return Ok(None);
    };
    let member = match kind.as_str() {
        "user" => GroupMemberRef::User { id: principal_id },
        "bot" => GroupMemberRef::Bot { id: principal_id },
        _ => return Ok(None),
    };
    let role_str: String = row.try_get("role").map_err(database)?;
    let Ok(role) = serde_json::from_value::<GroupRole>(Value::String(role_str)) else {
        return Ok(None);
    };
    let added_by = match row
        .try_get::<Option<String>, _>("added_by")
        .map_err(database)?
    {
        Some(raw) => match raw.parse::<Id>() {
            Ok(id) => Some(id),
            Err(_) => return Ok(None),
        },
        None => None,
    };
    let subscription = match row
        .try_get::<Option<String>, _>("subscription")
        .map_err(database)?
    {
        Some(raw) => match serde_json::from_value(Value::String(raw)) {
            Ok(sub) => Some(sub),
            Err(_) => return Ok(None),
        },
        None => None,
    };
    Ok(Some(GroupMemberView {
        member,
        role,
        added_by,
        subscription,
    }))
}

/// Returns whether one PostgreSQL Space has a readable record cursor.
#[cfg(feature = "postgres")]
pub async fn postgres_directory_available(pool: &PgPool, space_id: Id) -> Result<bool, StoreError> {
    let mut tx = ScopedPgTx::begin_read(pool, space_id)
        .await
        .map_err(database)?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM space_cursors WHERE space_id = $1)")
            .bind(*space_id.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .map_err(database)?;
    tx.commit().await.map_err(database)?;
    Ok(exists)
}

/// Prepares one PostgreSQL Space for restore and returns its new fencing epoch.
///
/// Marks the lease draining, clears its owner, bumps the fencing token, records
/// Worker cleanup, and invalidates restored credentials in one transaction.
#[cfg(feature = "postgres")]
pub async fn postgres_prepare_restore(pool: &PgPool, space_id: Id) -> Result<u64, StoreError> {
    use neha::cluster::CLUSTER_LEASE_TTL_SECS;

    let mut tx = ScopedPgTx::begin_space_tx(pool, space_id)
        .await
        .map_err(database)?;
    let space_uuid = *space_id.as_uuid();
    let lease_sql = format!(
        "SELECT fencing_token, owner_pod_id, \
         EXISTS(SELECT 1 FROM cluster_nodes owner \
               WHERE owner.pod_id = space_leases.owner_pod_id \
                 AND owner.last_heartbeat >= now() - interval '{CLUSTER_LEASE_TTL_SECS} seconds') AS live \
         FROM space_leases WHERE space_id = $1 FOR UPDATE OF space_leases",
    );
    let lease = sqlx::query(sqlx::AssertSqlSafe(lease_sql.as_str()))
        .bind(space_uuid)
        .fetch_optional(tx.conn_mut())
        .await
        .map_err(database)?;
    let epoch: i64 = if let Some(lease) = lease {
        let live: bool = lease.try_get("live").map_err(database)?;
        if live {
            return Err(StoreError::AlreadyOwned);
        }
        sqlx::query_scalar(
            "UPDATE space_leases SET owner_id = NULL, owner_pod_id = NULL, \
             heartbeat_at = NULL, draining = true, \
             fencing_token = fencing_token + 1 \
             WHERE space_id = $1 \
             RETURNING fencing_token",
        )
        .bind(space_uuid)
        .fetch_one(tx.conn_mut())
        .await
        .map_err(database)?
    } else {
        sqlx::query_scalar(
            "INSERT INTO space_leases (space_id, fencing_token, draining) \
             VALUES ($1, 1, true) RETURNING fencing_token",
        )
        .bind(space_uuid)
        .fetch_one(tx.conn_mut())
        .await
        .map_err(database)?
    };
    crate::postgres::cluster::record_worker_cleanup_in(
        tx.conn_mut(),
        space_id,
        u64::try_from(epoch).unwrap_or(0),
        true,
    )
    .await?;
    crate::store::auxiliary::invalidate_restored_credentials_in(&mut tx.exec()).await?;
    tx.commit().await.map_err(database)?;
    Ok(u64::try_from(epoch).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use neha::record::{Author, EventDraft, EventKind};
    use neha_record::store::AppendRequest;
    use serde_json::json;

    #[tokio::test]
    async fn sqlite_offline_reads_enforce_pre_78_projection_seq_trust_gate() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("record.db");
        let space_id = Id::new();
        let owner = Id::new();
        let space_str = space_id.to_string();
        let store = Store::open_with_space(&db_path, Some(&space_str))
            .await
            .unwrap();
        let appended = store
            .append(AppendRequest::new(
                Id::new(),
                "offline:init".to_owned(),
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Owner", "is_admin": true}),
                )],
            ))
            .await
            .unwrap();
        let last_seq = appended.last_seq;
        store.close().await.unwrap();

        // Populate canonical roster rows so offline reads have a valid roster,
        // then simulate a pre-78 Space (`min_reader_version = 77`).
        let mut raw =
            <neha_sql::db::SqliteConnection as neha_sql::db::SqlConnection>::connect_with(
                &neha_sql::db::SqliteConnectOptions::new().filename(&db_path),
            )
            .await
            .unwrap();
        sqlx::query(
            "INSERT OR REPLACE INTO space_users \
             (user_id, display_name, role, authenticator, updated_seq) \
             VALUES (?, 'Owner', 'owner', 0, ?)",
        )
        .bind(owner.to_string())
        .bind(last_seq.as_i64())
        .execute(&mut raw)
        .await
        .unwrap();
        sqlx::query(
            "INSERT OR REPLACE INTO space_settings \
             (singleton, standing_work_paused, user_order_json, computer_order_json, \
              group_order_json, updated_seq) \
             VALUES ('singleton', 0, ?, '[]', '[]', ?)",
        )
        .bind(serde_json::to_string(&vec![owner]).unwrap())
        .bind(last_seq.as_i64())
        .execute(&mut raw)
        .await
        .unwrap();
        sqlx::query("INSERT OR REPLACE INTO meta (key, value) VALUES ('min_reader_version', '77')")
            .execute(&mut raw)
            .await
            .unwrap();
        sqlx::query("DELETE FROM meta WHERE key = 'projection_seq'")
            .execute(&mut raw)
            .await
            .unwrap();

        // Missing projection_seq on a pre-78 Space is untrusted.
        let mut reader = OfflineSqlite::open_read_only(&db_path)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            reader.read_directory(space_id, "issuer").await,
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(reader.read_roster_watermark(space_id).await.unwrap(), None);

        // Lagging projection_seq on a pre-78 Space is untrusted.
        sqlx::query("INSERT OR REPLACE INTO meta (key, value) VALUES ('projection_seq', '0')")
            .execute(&mut raw)
            .await
            .unwrap();
        assert!(matches!(
            reader.read_directory(space_id, "issuer").await,
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(reader.read_roster_watermark(space_id).await.unwrap(), None);

        // Matching projection_seq certifies the pre-78 Space.
        sqlx::query("INSERT OR REPLACE INTO meta (key, value) VALUES ('projection_seq', ?)")
            .bind(last_seq.as_i64().to_string())
            .execute(&mut raw)
            .await
            .unwrap();
        let dir = reader
            .read_directory(space_id, "issuer")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(dir.roles, vec![(owner, Role::Owner)]);
        assert_eq!(
            reader.read_roster_watermark(space_id).await.unwrap(),
            Some(last_seq)
        );
        raw.close().await.unwrap();
    }

    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn postgres_offline_reads_enforce_pre_78_projection_seq_and_min_reader_version() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let space_id = Id::new();
        let owner = Id::new();
        let last_seq = Seq::from_i64(3).unwrap();

        let mut tx = ScopedPgTx::begin_space_tx(&pool, space_id).await.unwrap();
        sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, $2)")
            .bind(*space_id.as_uuid())
            .bind(last_seq.as_i64())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO space_users \
             (space_id, user_id, display_name, role, authenticator, updated_seq) \
             VALUES ($1, $2, 'Owner', 'owner', 0, $3)",
        )
        .bind(*space_id.as_uuid())
        .bind(owner.to_string())
        .bind(last_seq.as_i64())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO space_settings \
             (space_id, singleton, standing_work_paused, user_order_json, \
              computer_order_json, group_order_json, updated_seq) \
             VALUES ($1, 'singleton', 0, $2, '[]', '[]', $3)",
        )
        .bind(*space_id.as_uuid())
        .bind(serde_json::to_string(&vec![owner]).unwrap())
        .bind(last_seq.as_i64())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, 'min_reader_version', '77')",
        )
        .bind(*space_id.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();

        // Missing projection_seq on a pre-78 PG Space is refused.
        assert!(matches!(
            read_postgres_directory(&pool, space_id).await,
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(
            read_postgres_roster_watermark(&pool, space_id)
                .await
                .unwrap(),
            None
        );

        // Lagging projection_seq is also refused.
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space_id).await.unwrap();
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, 'projection_seq', '2') \
             ON CONFLICT (space_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(*space_id.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert!(matches!(
            read_postgres_directory(&pool, space_id).await,
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(
            read_postgres_roster_watermark(&pool, space_id)
                .await
                .unwrap(),
            None
        );

        // Matching projection_seq certifies the pre-78 PG Space.
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space_id).await.unwrap();
        sqlx::query("UPDATE meta SET value = '3' WHERE space_id = $1 AND key = 'projection_seq'")
            .bind(*space_id.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let directory = read_postgres_directory(&pool, space_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(directory.roles, vec![(owner, Role::Owner)]);
        assert_eq!(
            read_postgres_roster_watermark(&pool, space_id)
                .await
                .unwrap(),
            Some(last_seq)
        );

        // An already-78 PG Space without `projection_seq` stays trusted.
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space_id).await.unwrap();
        sqlx::query(
            "UPDATE meta SET value = $2 WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(*space_id.as_uuid())
        .bind(crate::schema::SCHEMA_VERSION.to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        sqlx::query("DELETE FROM meta WHERE space_id = $1 AND key = 'projection_seq'")
            .bind(*space_id.as_uuid())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let directory = read_postgres_directory(&pool, space_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(directory.roles, vec![(owner, Role::Owner)]);
        assert_eq!(
            read_postgres_roster_watermark(&pool, space_id)
                .await
                .unwrap(),
            Some(last_seq)
        );
        PostgresDepartureReader::open(&pool, space_id, owner)
            .await
            .unwrap()
            .finish()
            .await
            .unwrap();

        // min_reader_version > SCHEMA_VERSION fails closed for directory and
        // departure reads and disables the watermark fast path.
        let mut tx = ScopedPgTx::begin_space_tx(&pool, space_id).await.unwrap();
        sqlx::query(
            "UPDATE meta SET value = $2 WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(*space_id.as_uuid())
        .bind((crate::schema::SCHEMA_VERSION + 1).to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert!(matches!(
            read_postgres_directory(&pool, space_id).await,
            Err(StoreError::Corrupt(_))
        ));
        assert!(matches!(
            PostgresDepartureReader::open(&pool, space_id, owner).await,
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(
            read_postgres_roster_watermark(&pool, space_id)
                .await
                .unwrap(),
            None
        );
    }
}

/// A cold PostgreSQL Space's channel state, read and written without a Space
/// runtime or writer lease.
///
/// The channel manager reconciles Spaces this process may never open, so these
/// methods use unfenced Space-scoped transactions instead of claiming the
/// Record lease. Each call owns and commits its own transaction.
#[cfg(feature = "postgres")]
pub struct PostgresOfflineChannel {
    pool: PgPool,
    space: Id,
}

/// The sealed master key and named secret rows read for one offline channel.
#[cfg(feature = "postgres")]
#[derive(Clone, Debug)]
pub struct SealedChannelSecrets {
    /// The Space's sealed master key, when one is stored.
    pub master_key: Option<Vec<u8>>,
    /// The named sealed secret, when it exists.
    pub secret: Option<Vec<u8>>,
}

#[cfg(feature = "postgres")]
async fn offline_channel_tx<T>(
    pool: &PgPool,
    space: Id,
    work: impl AsyncFnOnce(&mut ScopedPgTx) -> Result<T, crate::store::SqlError>,
) -> Result<T, StoreError> {
    let mut tx = ScopedPgTx::begin_space_tx(pool, space)
        .await
        .map_err(database)?;
    let value = work(&mut tx).await.map_err(StoreError::from)?;
    tx.commit().await.map_err(database)?;
    Ok(value)
}

#[cfg(feature = "postgres")]
async fn offline_channel_read<T>(
    pool: &PgPool,
    space: Id,
    work: impl AsyncFnOnce(&mut ScopedPgTx) -> Result<T, crate::store::SqlError>,
) -> Result<T, StoreError> {
    let mut tx = ScopedPgTx::begin_read(pool, space)
        .await
        .map_err(database)?;
    let value = work(&mut tx).await.map_err(StoreError::from)?;
    tx.commit().await.map_err(database)?;
    Ok(value)
}

#[cfg(feature = "postgres")]
impl PostgresOfflineChannel {
    /// Opens the offline channel SQL handle for one Space.
    pub fn new(pool: PgPool, space: Id) -> Self {
        Self { pool, space }
    }

    /// Returns the Space this handle is scoped to.
    pub fn space_id(&self) -> Id {
        self.space
    }

    /// Returns every connection row of this Space.
    pub async fn connections(&self) -> Result<Vec<StoredChannelConnection>, StoreError> {
        offline_channel_read(&self.pool, self.space, async |tx| {
            crate::store::channel::channel_connections(&mut tx.exec()).await
        })
        .await
    }

    /// Returns one connection row of this Space.
    pub async fn connection(&self, id: Id) -> Result<Option<StoredChannelConnection>, StoreError> {
        offline_channel_read(&self.pool, self.space, async |tx| {
            crate::store::channel::channel_connection(&mut tx.exec(), id).await
        })
        .await
    }

    /// Claims the poller lease for one connection while it holds `generation`.
    pub async fn claim_generation(
        &self,
        id: Id,
        generation: i64,
        pod_id: &str,
        lease_us: i64,
    ) -> Result<bool, StoreError> {
        offline_channel_tx(&self.pool, self.space, async |tx| {
            crate::store::channel::claim_channel_connection(
                &mut tx.exec(),
                id,
                generation,
                pod_id,
                lease_us,
            )
            .await
        })
        .await
    }

    /// Releases one connection's poller lease while this Pod and generation own it.
    pub async fn release_poll(
        &self,
        id: Id,
        pod_id: &str,
        generation: i64,
    ) -> Result<bool, StoreError> {
        offline_channel_tx(&self.pool, self.space, async |tx| {
            crate::store::channel::release_channel_poll(&mut tx.exec(), id, pod_id, generation)
                .await
        })
        .await
    }

    /// Writes one connection's cursor only while its token generation is current.
    pub async fn set_cursor(
        &self,
        id: Id,
        generation: i64,
        pod_id: &str,
        cursor: &str,
    ) -> Result<bool, StoreError> {
        offline_channel_tx(&self.pool, self.space, async |tx| {
            crate::store::channel::update_channel_cursor(
                &mut tx.exec(),
                id,
                generation,
                pod_id,
                cursor,
            )
            .await
        })
        .await
    }

    /// Resumes one connection only when its pause has expired.
    pub async fn resume_inbound(
        &self,
        id: Id,
        generation: i64,
        now: i64,
    ) -> Result<bool, StoreError> {
        offline_channel_tx(&self.pool, self.space, async |tx| {
            crate::store::channel::resume_channel_inbound(&mut tx.exec(), id, generation, now).await
        })
        .await
    }

    /// Writes one connection's status only while its token generation is current.
    pub async fn set_status(
        &self,
        id: Id,
        generation: i64,
        status: &str,
        last_error: Option<&str>,
        paused_until: Option<i64>,
    ) -> Result<bool, StoreError> {
        offline_channel_tx(&self.pool, self.space, async |tx| {
            crate::store::channel::update_channel_status(
                &mut tx.exec(),
                id,
                generation,
                status,
                last_error,
                paused_until,
            )
            .await
        })
        .await
    }

    /// Removes every connection of one Space-local User with its auxiliary rows.
    pub async fn disable_user(&self, user: Id) -> Result<Vec<Id>, StoreError> {
        offline_channel_tx(&self.pool, self.space, async |tx| {
            crate::store::channel::delete_channel_connections_for_user(&mut tx.exec(), user).await
        })
        .await
    }

    /// Reports whether one external message was already routed.
    pub async fn inbound_seen(&self, connection: Id, message_id: &str) -> Result<bool, StoreError> {
        offline_channel_read(&self.pool, self.space, async |tx| {
            crate::store::channel::channel_inbound_seen(&mut tx.exec(), connection, message_id)
                .await
        })
        .await
    }

    /// Claims one external message for delivery.
    pub async fn begin_inbound(
        &self,
        connection: Id,
        message_id: &str,
    ) -> Result<InboundClaim, StoreError> {
        offline_channel_tx(&self.pool, self.space, async |tx| {
            crate::store::channel::begin_channel_inbound(
                &mut tx.exec(),
                connection,
                message_id,
                Timestamp::now().as_microseconds(),
            )
            .await
        })
        .await
    }

    /// Marks one claimed external message as delivered.
    pub async fn mark_inbound(
        &self,
        connection: Id,
        message_id: &str,
        action: &str,
    ) -> Result<(), StoreError> {
        offline_channel_tx(&self.pool, self.space, async |tx| {
            crate::store::channel::mark_channel_inbound(
                &mut tx.exec(),
                connection,
                message_id,
                action,
                Timestamp::now().as_microseconds(),
            )
            .await
        })
        .await
    }

    /// Forgets one routed-message receipt so a failed delivery retries.
    pub async fn unmark_inbound(&self, connection: Id, message_id: &str) -> Result<(), StoreError> {
        offline_channel_tx(&self.pool, self.space, async |tx| {
            crate::store::channel::unmark_channel_inbound(&mut tx.exec(), connection, message_id)
                .await
        })
        .await
    }

    /// Removes the routed-message records of one connection.
    pub async fn delete_inbound(&self, connection: Id) -> Result<(), StoreError> {
        offline_channel_tx(&self.pool, self.space, async |tx| {
            crate::store::channel::delete_channel_inbound(&mut tx.exec(), connection).await
        })
        .await
    }

    /// Removes every Run origin of one connection.
    pub async fn delete_origins(&self, connection: Id) -> Result<u64, StoreError> {
        offline_channel_tx(&self.pool, self.space, async |tx| {
            crate::store::channel::delete_channel_run_origins(&mut tx.exec(), connection).await
        })
        .await
    }

    /// Removes one connection, its origins, markers, and sealed token together.
    pub async fn delete_connection_with_secret(&self, id: Id) -> Result<(), StoreError> {
        offline_channel_tx(&self.pool, self.space, async |tx| {
            let name = match crate::store::channel::channel_connection(&mut tx.exec(), id).await {
                Ok(Some(row)) => neha_record::channel::secret_name_for(&row.channel_kind, id),
                _ => neha_record::channel::secret_name(id),
            };
            crate::store::channel::delete_channel_connection_with_secret(&mut tx.exec(), id, &name)
                .await
        })
        .await
    }

    /// Reads the Space's sealed master key and one named sealed secret together.
    pub async fn sealed_secrets(&self, name: &str) -> Result<SealedChannelSecrets, StoreError> {
        let scope = self.space.to_string();
        offline_channel_read(&self.pool, self.space, async |tx| {
            let master_key = crate::store::auxiliary::master_key(&mut tx.exec(), &scope).await?;
            let secret = crate::store::auxiliary::secret(&mut tx.exec(), name).await?;
            Ok(SealedChannelSecrets { master_key, secret })
        })
        .await
    }

    /// Removes one sealed channel token.
    pub async fn delete_secret(&self, name: &str) -> Result<(), StoreError> {
        offline_channel_tx(&self.pool, self.space, async |tx| {
            crate::store::auxiliary::delete_secret(&mut tx.exec(), name).await
        })
        .await
    }
}
