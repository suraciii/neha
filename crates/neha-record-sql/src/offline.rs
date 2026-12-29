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
use neha::role::Role;
use neha::seq::Seq;
use neha::space_backend::OfflineDirectory;
use neha_record::projection::ProjectionMetadata;
use serde_json::Value;
use sqlx::Row as _;

use crate::store::StoreError;
use sqlx::Connection as _;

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

#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "postgres")]
pub use postgres::{
    OfflineBoardRow, OfflineDepartureRows, OfflineGroupRow, OfflinePageRow, OfflineTaskRow,
    PostgresDepartureReader, PostgresOfflineChannel, SealedChannelSecrets,
    postgres_directory_available, postgres_prepare_restore, read_postgres_directory,
    read_postgres_landing_title, read_postgres_roster_watermark, read_postgres_roster_watermarks,
};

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
        let mut raw = <sqlx::SqliteConnection as sqlx::Connection>::connect_with(
            &sqlx::sqlite::SqliteConnectOptions::new().filename(&db_path),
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
        use neha_sql::db::ScopedPgTx;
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
