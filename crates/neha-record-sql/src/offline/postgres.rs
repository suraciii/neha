//! PostgreSQL offline Space SQL for the hosting layer.
//!
//! One cold Space's roster, departure rows, restore preparation, and channel
//! state live in the shared PostgreSQL schema; these reads and writes are
//! compiled only with the `postgres` feature.

use std::collections::{HashMap, HashSet};

use neha::id::Id;
use neha::record::{BotAccess, GroupMemberRef, GroupRole, PageAccess, TaskState};
use neha::seq::Seq;
use neha::space_backend::OfflineDirectory;
use neha::time::Timestamp;
use neha_record::projection::ProjectionMetadata;
use neha_record::state::GroupMemberView;
use serde_json::Value;
use sqlx::Row as _;

use crate::store::StoreError;
use crate::store::{InboundClaim, StoredChannelConnection};
use neha_sql::db::{PgConnection, PgPool, ScopedPgTx, set_space_config};
use neha_sql::postgres::existing_tables;

use super::{
    OfflineRoster, corrupt, database, offline_metadata_trusted, parse_optional_min_reader_version,
};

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

/// The raw rows one departing Member's offline departure impact is computed
/// from; the hosting layer applies the departure policy to these rows.
#[derive(Clone, Debug, Default)]
pub struct OfflineDepartureRows {
    pub bots: Vec<(Id, Id, BotAccess)>,
    pub automations: Vec<(Id, Id)>,
    pub groups: Vec<OfflineGroupRow>,
    pub boards: Vec<OfflineBoardRow>,
    pub tasks: Vec<OfflineTaskRow>,
}

#[derive(Clone, Debug)]
pub struct OfflineGroupRow {
    pub group: Id,
    pub owner: Id,
    pub everyone: Option<GroupRole>,
    pub members: Vec<GroupMemberView>,
}

#[derive(Clone, Debug)]
pub struct OfflineBoardRow {
    pub board: Id,
    pub owner: Id,
    pub standalone: bool,
    pub members: Vec<GroupMemberView>,
    pub everyone: Option<GroupRole>,
}

#[derive(Clone, Debug)]
pub struct OfflineTaskRow {
    pub group: Id,
    pub owner: Id,
    pub state: TaskState,
}

#[derive(Clone, Debug)]
pub struct OfflinePageRow {
    pub owner: Id,
    pub access: PageAccess,
    pub source_chat: Id,
    pub read_only: bool,
}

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
pub struct PostgresDepartureReader {
    transaction: Option<ScopedPgTx>,
    space_id: Id,
    account: Id,
    rows: OfflineDepartureRows,
}

fn invalid_departure() -> StoreError {
    corrupt("the Space's saved rows are not valid for departure")
}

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
               AND state IN ('draft', 'waiting', 'ready', 'claimed', 'in_progress', 'blocked', 'paused')",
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
                "in_progress" => TaskState::InProgress,
                "blocked" => TaskState::Blocked,
                "paused" => TaskState::Paused,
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

/// A cold PostgreSQL Space's channel state, read and written without a Space
/// runtime or writer lease.
///
/// The channel manager reconciles Spaces this process may never open, so these
/// methods use unfenced Space-scoped transactions instead of claiming the
/// Record lease. Each call owns and commits its own transaction.
pub struct PostgresOfflineChannel {
    pool: PgPool,
    space: Id,
}

/// The sealed master key and named secret rows read for one offline channel.
#[derive(Clone, Debug)]
pub struct SealedChannelSecrets {
    /// The Space's sealed master key, when one is stored.
    pub master_key: Option<Vec<u8>>,
    /// The named sealed secret, when it exists.
    pub secret: Option<Vec<u8>>,
}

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

    /// Writes or clears `last_error` for an active connection of `generation`
    /// while `pod_id` still owns its poller lease, without altering its status
    /// or poller lease.
    pub async fn set_last_error(
        &self,
        id: Id,
        generation: i64,
        pod_id: &str,
        last_error: Option<&str>,
    ) -> Result<bool, StoreError> {
        offline_channel_tx(&self.pool, self.space, async |tx| {
            crate::store::channel::update_channel_last_error(
                &mut tx.exec(),
                id,
                generation,
                pod_id,
                last_error,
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

#[cfg(test)]
mod tests {
    use super::*;
    use neha_sql::db::ScopedPgTx;

    #[tokio::test]
    async fn departure_rows_include_paused_tasks_and_skip_settled_tasks() {
        let Some(url) = crate::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let space_id = Id::new();
        let owner = Id::new();
        let group = Id::new();
        let last_seq = Seq::from_i64(1).unwrap();
        let paused = Id::new();
        let completed = Id::new();

        let mut tx = ScopedPgTx::begin_space_tx(&pool, space_id).await.unwrap();
        sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, $2)")
            .bind(*space_id.as_uuid())
            .bind(last_seq.as_i64())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, 'min_reader_version', $2)",
        )
        .bind(*space_id.as_uuid())
        .bind(crate::schema::SCHEMA_VERSION.to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        for (task, state) in [(paused, "paused"), (completed, "completed")] {
            sqlx::query(
                "INSERT INTO tasks (\
                     space_id, task_id, group_id, root_message_id, thread_id, owner_id, state,\
                     created, changed_seq, tags_json, needs_json\
                 ) VALUES ($1, $2, $3, $4, $4, $5, $6, 0, 1, '[]', '[]')",
            )
            .bind(*space_id.as_uuid())
            .bind(task.to_string())
            .bind(group.to_string())
            .bind(Id::new().to_string())
            .bind(owner.to_string())
            .bind(state)
            .execute(tx.conn_mut())
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();

        let reader = PostgresDepartureReader::open(&pool, space_id, owner)
            .await
            .unwrap();
        let rows = reader.rows();
        assert_eq!(
            rows.tasks.len(),
            1,
            "only open Tasks are departure rows: {:?}",
            rows.tasks
        );
        assert_eq!(rows.tasks[0].group, group);
        assert_eq!(rows.tasks[0].owner, owner);
        assert_eq!(rows.tasks[0].state, TaskState::Paused);
        reader.finish().await.unwrap();
    }
}
