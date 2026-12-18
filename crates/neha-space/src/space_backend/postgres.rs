//! PostgreSQL offline Space access for Hosting.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::future::BoxFuture;
use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha::id::Id;
use neha::record::{Author, BotAccess, GroupMemberRef, GroupRole, PageAccess};
use neha::role::Role;
use neha::seq::Seq;
use sqlx::PgPool;
use sqlx::Row;
use sqlx::postgres::{PgConnection, PgRow};

use super::{
    DepartureBoardRow, DepartureBotRow, DepartureGroupRow, DepartureImpact, DeparturePageRow,
    DepartureStandingWorkRow,
};
use crate::db::{ScopedPgTx, set_space_config};
use crate::entities::{EntityKindName, EntityPayload};
use crate::identity::Identity;
use crate::postgres::cluster::ClusterNode;
use crate::postgres::existing_tables;
use crate::projection::{ProjectionMetadata, StoredEntityRow};
use crate::store::postgres::{purge, read_projection, read_raw_events_from};
use crate::store::{ProjectedStore, ProjectedStorePostgresExt as _, Store};
use neha::record::{EventDraft, EventKind};

use super::{OfflineDirectory, OfflineRoster, SpaceBackend, SpaceBackendError, offline_marker_seq};

/// Reads and maintains cold Spaces in the shared PostgreSQL database.
#[derive(Clone)]
#[doc(hidden)]
pub struct PgSpaceBackend {
    pool: PgPool,
    control_pool: PgPool,
    /// Cached once the schema 38 additive projection tables are observed,
    /// avoiding repeated catalog queries on every offline read.
    additive_projections_present: Arc<AtomicBool>,
}

fn decode_entity(row: &PgRow, projection_seq: Seq) -> Option<EntityPayload> {
    let kind = EntityKindName::parse(&row.try_get::<String, _>("kind").ok()?)?;
    let entity_id: String = row.try_get("entity_id").ok()?;
    let dto_version = u16::try_from(row.try_get::<i32, _>("dto_version").ok()?).ok()?;
    let data_json: String = row.try_get("data_json").ok()?;
    let updated_seq = Seq::from_i64(row.try_get("updated_seq").ok()?)?;
    if updated_seq > projection_seq {
        return None;
    }
    EntityPayload::decode(kind, &entity_id, dto_version, &data_json).ok()
}

fn pg_row_to_stored_entity(row: &PgRow) -> Option<StoredEntityRow> {
    Some(StoredEntityRow {
        kind: row.try_get("kind").ok()?,
        entity_id: row.try_get("entity_id").ok()?,
        dto_version: i64::from(row.try_get::<i32, _>("dto_version").ok()?),
        data_json: row.try_get("data_json").ok()?,
        updated_seq: row.try_get("updated_seq").ok()?,
    })
}

async fn check_additive_projections_present(
    cached: &AtomicBool,
    connection: &mut PgConnection,
) -> Result<bool, sqlx::Error> {
    if cached.load(Ordering::Relaxed) {
        return Ok(true);
    }
    let tables = existing_tables(connection, &["proj_file_scopes"])
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    let present = tables.len() == 1;
    if present {
        cached.store(true, Ordering::Relaxed);
    }
    Ok(present)
}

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

async fn read_marker(
    transaction: &mut PgConnection,
    space_id: Id,
    additive_cached: &AtomicBool,
) -> Result<Option<ProjectionMetadata>, sqlx::Error> {
    let row = sqlx::query(
        "WITH marker AS ( \
           SELECT c.last_seq, \
             (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'floor_seq') AS floor_seq, \
             (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'rebuild_cursor') AS rebuild_cursor, \
             (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'projection_seq') AS projection_seq, \
             (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'hot_state_manifest_version') AS manifest_version, \
             (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'max_authority_kind_version') AS max_authority_kind_version, \
             (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'used_bot_workspace_dirs') AS used_bot_workspace_dirs \
           FROM space_cursors c WHERE c.space_id = $1 \
         ) \
         SELECT last_seq, floor_seq, rebuild_cursor, projection_seq, manifest_version, max_authority_kind_version, used_bot_workspace_dirs FROM marker",
    )
    .bind(*space_id.as_uuid())
    .fetch_optional(&mut *transaction)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let Some(last_seq) = Seq::from_i64(row.try_get("last_seq")?) else {
        return Ok(None);
    };
    let Some(floor_seq) = parse_optional_meta_seq(row.try_get("floor_seq")?) else {
        return Ok(None);
    };
    let Some(rebuild_cursor) = parse_optional_meta_seq(row.try_get("rebuild_cursor")?) else {
        return Ok(None);
    };
    let additive_projections_present =
        check_additive_projections_present(additive_cached, &mut *transaction).await?;
    let used_bot_workspace_dirs: Option<String> = row.try_get("used_bot_workspace_dirs")?;
    let used_bot_workspace_dirs = used_bot_workspace_dirs
        .and_then(|value| serde_json::from_str(&value).ok())
        .unwrap_or_default();
    Ok(Some(ProjectionMetadata {
        last_seq,
        floor_seq: floor_seq.unwrap_or(Seq::ZERO),
        rebuild_cursor,
        projection_seq: row.try_get("projection_seq")?,
        manifest_version: row.try_get("manifest_version")?,
        max_authority_kind_version: row.try_get("max_authority_kind_version")?,
        additive_projections_present,
        entities: None,
        hot_projections: None,
        has_projection_rows: None,
        used_bot_workspace_dirs,
    }))
}

struct DirectDirectory {
    roles: Vec<(Id, Role)>,
    roster_seq: Option<Seq>,
}

const ROSTER_WATERMARK_SQL: &str = "SELECT \
       c.last_seq, \
       (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'floor_seq') AS floor_seq, \
       (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'rebuild_cursor') AS rebuild_cursor, \
       (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'projection_seq') AS projection_seq, \
       (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'hot_state_manifest_version') AS manifest_version, \
       (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'max_authority_kind_version') AS max_authority_kind_version, \
       CASE \
         WHEN COALESCE((SELECT COALESCE(min_reader_version, version) FROM neha_schema LIMIT 1), 0) >= 52 \
           OR (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'v52_tables_seq') \
              = (SELECT value FROM meta WHERE space_id = c.space_id AND key = 'projection_seq') \
         THEN GREATEST( \
           COALESCE((SELECT MAX(updated_seq) FROM space_users WHERE space_id = c.space_id), 0), \
           COALESCE((SELECT MAX(updated_seq) FROM space_settings WHERE space_id = c.space_id AND singleton = 'singleton'), 0) \
         ) \
         ELSE GREATEST( \
           COALESCE((SELECT MAX(updated_seq) FROM space_entities WHERE space_id = c.space_id AND kind = 'user'), 0), \
           COALESCE((SELECT MAX(updated_seq) FROM space_entities WHERE space_id = c.space_id AND kind = 'space_settings'), 0) \
         ) \
       END AS roster_seq \
     FROM space_cursors c \
     WHERE c.space_id = $1";

fn parse_roster_watermark_row(row: &PgRow) -> Result<Option<Seq>, sqlx::Error> {
    let Some(last_seq) = Seq::from_i64(row.try_get("last_seq")?) else {
        return Ok(None);
    };
    let Some(floor_seq) = parse_optional_meta_seq(row.try_get("floor_seq")?) else {
        return Ok(None);
    };
    let Some(rebuild_cursor) = parse_optional_meta_seq(row.try_get("rebuild_cursor")?) else {
        return Ok(None);
    };
    let metadata = ProjectionMetadata {
        last_seq,
        floor_seq: floor_seq.unwrap_or(Seq::ZERO),
        rebuild_cursor,
        projection_seq: row.try_get("projection_seq")?,
        manifest_version: row.try_get("manifest_version")?,
        max_authority_kind_version: row.try_get("max_authority_kind_version")?,
        additive_projections_present: true,
        entities: None,
        hot_projections: None,
        has_projection_rows: None,
        used_bot_workspace_dirs: Vec::new(),
    };
    if offline_marker_seq(&metadata) != Some(last_seq) {
        return Ok(None);
    }
    let Some(roster_seq) = Seq::from_i64(row.try_get("roster_seq")?) else {
        return Ok(None);
    };
    Ok((roster_seq > Seq::ZERO && roster_seq <= last_seq).then_some(roster_seq))
}

impl PgSpaceBackend {
    #[doc(hidden)]
    pub fn new(pool: PgPool, control_pool: PgPool) -> Self {
        Self {
            pool,
            control_pool,
            additive_projections_present: Arc::new(AtomicBool::new(false)),
        }
    }

    async fn ensure_additive_projections_present(&self) -> Result<bool, SpaceBackendError> {
        if self.additive_projections_present.load(Ordering::Relaxed) {
            return Ok(true);
        }
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(crate::space_backend::database)?;
        let present =
            check_additive_projections_present(&self.additive_projections_present, &mut conn)
                .await
                .map_err(crate::space_backend::database)?;
        Ok(present)
    }

    async fn read_roster_watermark(&self, space_id: Id) -> Result<Option<Seq>, SpaceBackendError> {
        if !self.ensure_additive_projections_present().await? {
            return Ok(None);
        }
        let mut tx = ScopedPgTx::begin_read(&self.pool, space_id)
            .await
            .map_err(crate::space_backend::database)?;
        let row = sqlx::query(ROSTER_WATERMARK_SQL)
            .bind(*space_id.as_uuid())
            .fetch_optional(tx.conn_mut())
            .await
            .map_err(crate::space_backend::database)?;
        tx.commit().await.map_err(crate::space_backend::database)?;
        let Some(row) = row else {
            return Ok(None);
        };
        parse_roster_watermark_row(&row).map_err(crate::space_backend::database)
    }

    /// Reads certified roster watermarks for a batch of Spaces inside one
    /// read-only transaction while enforcing forced per-Space RLS on every row.
    async fn read_roster_watermarks(
        &self,
        spaces: Vec<Id>,
    ) -> Result<HashMap<Id, Seq>, SpaceBackendError> {
        if spaces.is_empty() || !self.ensure_additive_projections_present().await? {
            return Ok(HashMap::new());
        }
        let mut unique = Vec::with_capacity(spaces.len());
        let mut seen = HashSet::with_capacity(spaces.len());
        for space_id in spaces {
            if seen.insert(space_id) {
                unique.push(space_id);
            }
        }
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(crate::space_backend::database)?;
        sqlx::query("SET TRANSACTION READ ONLY")
            .execute(&mut *transaction)
            .await
            .map_err(crate::space_backend::database)?;
        let mut watermarks = HashMap::with_capacity(unique.len());
        for space_id in unique {
            let space_uuid = *space_id.as_uuid();
            set_space_config(&mut transaction, space_uuid)
                .await
                .map_err(crate::space_backend::database)?;
            let row = sqlx::query(ROSTER_WATERMARK_SQL)
                .bind(space_uuid)
                .fetch_optional(&mut *transaction)
                .await
                .map_err(crate::space_backend::database)?;
            if let Some(row) = row
                && let Some(seq) =
                    parse_roster_watermark_row(&row).map_err(crate::space_backend::database)?
            {
                watermarks.insert(space_id, seq);
            }
        }
        transaction
            .commit()
            .await
            .map_err(crate::space_backend::database)?;
        Ok(watermarks)
    }

    async fn read_directory_direct(
        &self,
        space_id: Id,
    ) -> Result<Option<DirectDirectory>, SpaceBackendError> {
        let mut tx = ScopedPgTx::begin_repeatable_read(&self.pool, space_id)
            .await
            .map_err(crate::space_backend::database)?;
        let result: Result<Option<DirectDirectory>, SpaceBackendError> = async {
            let Some(metadata) =
                read_marker(tx.conn_mut(), space_id, &self.additive_projections_present).await.map_err(crate::space_backend::database)?
            else {
                return Ok(None);
            };
            let Some(projection_seq) = offline_marker_seq(&metadata) else {
                return Ok(None);
            };
            let min_reader: Option<i64> = sqlx::query_scalar(
                "SELECT COALESCE(min_reader_version, version) FROM neha_schema LIMIT 1",
            )
            .fetch_optional(tx.conn_mut())
            .await
            .map_err(crate::space_backend::database)?;
            let v52_authoritative = if min_reader
                .is_some_and(|min| min >= crate::schema::CONFIG_ENTITIES_SOT_SCHEMA_VERSION)
            {
                true
            } else {
                let v52_seq: Option<String> = sqlx::query_scalar(
                    "SELECT value FROM meta WHERE space_id = $1 AND key = 'v52_tables_seq'",
                )
                .bind(*space_id.as_uuid())
                .fetch_optional(tx.conn_mut())
                .await
                .map_err(crate::space_backend::database)?;
                v52_seq.as_deref() == metadata.projection_seq.as_deref()
            };
            let Some((mut roster, roster_seq)) = (if v52_authoritative {
                let users: Vec<(String, String, i64)> = sqlx::query_as(
                    "SELECT user_id, role, updated_seq FROM space_users \
                     WHERE space_id = $1 ORDER BY user_id",
                )
                .bind(*space_id.as_uuid())
                .fetch_all(tx.conn_mut())
                .await
                .map_err(crate::space_backend::database)?;
                let settings: Vec<(String, i64)> = sqlx::query_as(
                    "SELECT user_order_json, updated_seq FROM space_settings \
                     WHERE space_id = $1 AND singleton = 'singleton'",
                )
                .bind(*space_id.as_uuid())
                .fetch_all(tx.conn_mut())
                .await
                .map_err(crate::space_backend::database)?;
                OfflineRoster::from_canonical_rows(&users, &settings, projection_seq)
            } else {
                let rows = sqlx::query(
                    "SELECT kind, entity_id, dto_version, data_json, updated_seq \
                     FROM space_entities WHERE space_id = $1 AND kind = ANY($2) ORDER BY kind, entity_id",
                )
                .bind(*space_id.as_uuid())
                .bind(["user", "space_settings"])
                .fetch_all(tx.conn_mut())
                .await
                .map_err(crate::space_backend::database)?;
                let Some(entity_rows) = rows
                    .iter()
                    .map(pg_row_to_stored_entity)
                    .collect::<Option<Vec<_>>>()
                else {
                    return Ok(None);
                };
                OfflineRoster::from_entity_rows(&entity_rows, projection_seq)
            }) else {
                return Ok(None);
            };
            let mut cursor = projection_seq;
            while cursor < metadata.last_seq {
                let page = match read_raw_events_from(tx.conn_mut(), space_id, cursor, 256).await {
                    Ok(page) => page,
                    Err(_) => return Ok(None),
                };
                let events = match page.clone().into_events_until(cursor, metadata.last_seq) {
                    Ok(events) => events,
                    Err(_) => return Ok(None),
                };
                for event in &events {
                    if roster.apply(event).is_none() {
                        return Ok(None);
                    }
                }
                if page.next <= cursor {
                    return Ok(None);
                }
                cursor = page.next;
            }
            let certified_seq = (projection_seq == metadata.last_seq)
                .then_some(roster_seq)
                .flatten();
            Ok(Some(DirectDirectory {
                roles: roster.into_roles(),
                roster_seq: certified_seq,
            }))
        }
        .await;
        tx.commit().await.map_err(crate::space_backend::database)?;
        result
    }

    async fn departure_impact_direct(
        &self,
        space_id: Id,
        account: Id,
    ) -> Result<Option<DepartureImpact>, SpaceBackendError> {
        let mut tx = ScopedPgTx::begin_repeatable_read(&self.pool, space_id)
            .await
            .map_err(crate::space_backend::database)?;
        let result: Result<Option<DepartureImpact>, SpaceBackendError> = async {
            let Some(metadata) =
                read_marker(tx.conn_mut(), space_id, &self.additive_projections_present)
                    .await
                    .map_err(crate::space_backend::database)?
            else {
                return Ok(None);
            };
            let Some(projection_seq) = offline_marker_seq(&metadata) else {
                return Ok(None);
            };
            if projection_seq != metadata.last_seq {
                return Ok(None);
            }
            let min_reader: Option<i64> = sqlx::query_scalar(
                "SELECT COALESCE(min_reader_version, version) FROM neha_schema LIMIT 1",
            )
            .fetch_optional(tx.conn_mut())
            .await
            .map_err(crate::space_backend::database)?;
            let v51_authoritative = if min_reader
                .is_some_and(|min| min >= crate::schema::CORE_ENTITIES_SOT_SCHEMA_VERSION)
            {
                true
            } else {
                let v51_seq: Option<String> = sqlx::query_scalar(
                    "SELECT value FROM meta WHERE space_id = $1 AND key = 'v51_tables_seq'",
                )
                .bind(*space_id.as_uuid())
                .fetch_optional(tx.conn_mut())
                .await
                .map_err(crate::space_backend::database)?;
                v51_seq.as_deref() == metadata.projection_seq.as_deref()
            };

            struct OwnedBoardRow {
                board: Id,
                owner: Id,
                standalone: bool,
                members: Vec<crate::state::GroupMemberView>,
                everyone: Option<GroupRole>,
            }
            let mut bots: Vec<(Id, Id, BotAccess)> = Vec::new();
            let mut standing_works: Vec<(Id, Id)> = Vec::new();
            let mut groups: Vec<(Id, Vec<crate::state::GroupMemberView>)> = Vec::new();
            let mut boards: Vec<OwnedBoardRow> = Vec::new();

            if v51_authoritative {
                let bot_rows = sqlx::query(
                    "SELECT bot_id, owner_id, access_json FROM bots WHERE space_id = $1",
                )
                .bind(*space_id.as_uuid())
                .fetch_all(tx.conn_mut())
                .await
                .map_err(crate::space_backend::database)?;
                bots.reserve(bot_rows.len());
                for row in bot_rows {
                    let Ok(id) = row
                        .try_get::<String, _>("bot_id")
                        .map_err(crate::space_backend::database)?
                        .parse::<Id>()
                    else {
                        return Ok(None);
                    };
                    let Ok(owner) = row
                        .try_get::<String, _>("owner_id")
                        .map_err(crate::space_backend::database)?
                        .parse::<Id>()
                    else {
                        return Ok(None);
                    };
                    let access_json: String = row
                        .try_get("access_json")
                        .map_err(crate::space_backend::database)?;
                    let Ok(access) = serde_json::from_str::<BotAccess>(&access_json) else {
                        return Ok(None);
                    };
                    bots.push((id, owner, access));
                }

                let work_rows = sqlx::query(
                    "SELECT bot_id, creator_id FROM standing_works WHERE space_id = $1",
                )
                .bind(*space_id.as_uuid())
                .fetch_all(tx.conn_mut())
                .await
                .map_err(crate::space_backend::database)?;
                standing_works.reserve(work_rows.len());
                for row in work_rows {
                    let Ok(bot) = row
                        .try_get::<String, _>("bot_id")
                        .map_err(crate::space_backend::database)?
                        .parse::<Id>()
                    else {
                        return Ok(None);
                    };
                    let Ok(creator) = row
                        .try_get::<String, _>("creator_id")
                        .map_err(crate::space_backend::database)?
                        .parse::<Id>()
                    else {
                        return Ok(None);
                    };
                    standing_works.push((bot, creator));
                }

                let group_rows =
                    sqlx::query("SELECT group_id, owner_id FROM groups WHERE space_id = $1")
                        .bind(*space_id.as_uuid())
                        .fetch_all(tx.conn_mut())
                        .await
                        .map_err(crate::space_backend::database)?;
                let mut group_owners: HashMap<Id, Id> = HashMap::with_capacity(group_rows.len());
                let mut group_members: HashMap<Id, Vec<crate::state::GroupMemberView>> =
                    HashMap::with_capacity(group_rows.len());
                for row in group_rows {
                    let Ok(group_id) = row
                        .try_get::<String, _>("group_id")
                        .map_err(crate::space_backend::database)?
                        .parse::<Id>()
                    else {
                        return Ok(None);
                    };
                    let Ok(owner) = row
                        .try_get::<String, _>("owner_id")
                        .map_err(crate::space_backend::database)?
                        .parse::<Id>()
                    else {
                        return Ok(None);
                    };
                    group_owners.insert(group_id, owner);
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
                .map_err(crate::space_backend::database)?;
                for row in member_rows {
                    let Ok(group_id) = row
                        .try_get::<String, _>("group_id")
                        .map_err(crate::space_backend::database)?
                        .parse::<Id>()
                    else {
                        return Ok(None);
                    };
                    let Some(members) = group_members.get_mut(&group_id) else {
                        return Ok(None);
                    };
                    let kind: String = row
                        .try_get("member_kind")
                        .map_err(crate::space_backend::database)?;
                    let Ok(member_id) = row
                        .try_get::<String, _>("member_id")
                        .map_err(crate::space_backend::database)?
                        .parse::<Id>()
                    else {
                        return Ok(None);
                    };
                    let member = match kind.as_str() {
                        "user" => GroupMemberRef::User { id: member_id },
                        "bot" => GroupMemberRef::Bot { id: member_id },
                        _ => return Ok(None),
                    };
                    let role_str: String = row
                        .try_get("role")
                        .map_err(crate::space_backend::database)?;
                    let Ok(role) =
                        serde_json::from_value::<GroupRole>(serde_json::Value::String(role_str))
                    else {
                        return Ok(None);
                    };
                    let added_by = match row
                        .try_get::<Option<String>, _>("added_by")
                        .map_err(crate::space_backend::database)?
                    {
                        Some(raw) => match raw.parse::<Id>() {
                            Ok(id) => Some(id),
                            Err(_) => return Ok(None),
                        },
                        None => None,
                    };
                    let subscription = match row
                        .try_get::<Option<String>, _>("subscription")
                        .map_err(crate::space_backend::database)?
                    {
                        Some(raw) => match serde_json::from_value(serde_json::Value::String(raw)) {
                            Ok(sub) => Some(sub),
                            Err(_) => return Ok(None),
                        },
                        None => None,
                    };
                    members.push(crate::state::GroupMemberView {
                        member,
                        role,
                        added_by,
                        subscription,
                    });
                }
                for (group_id, owner) in group_owners {
                    let members = group_members.remove(&group_id).unwrap_or_default();
                    groups.push((owner, members));
                }

                let board_rows = sqlx::query(
                    "SELECT board_id, owner_id, standalone, everyone_role \
                     FROM boards WHERE space_id = $1",
                )
                .bind(*space_id.as_uuid())
                .fetch_all(tx.conn_mut())
                .await
                .map_err(crate::space_backend::database)?;
                let mut board_meta: HashMap<Id, (Id, bool, Option<GroupRole>)> =
                    HashMap::with_capacity(board_rows.len());
                let mut board_grants: HashMap<Id, Vec<crate::state::GroupMemberView>> =
                    HashMap::with_capacity(board_rows.len());
                for row in board_rows {
                    let Ok(board_id) = row
                        .try_get::<String, _>("board_id")
                        .map_err(crate::space_backend::database)?
                        .parse::<Id>()
                    else {
                        return Ok(None);
                    };
                    let Ok(owner) = row
                        .try_get::<String, _>("owner_id")
                        .map_err(crate::space_backend::database)?
                        .parse::<Id>()
                    else {
                        return Ok(None);
                    };
                    let standalone = match row
                        .try_get::<i32, _>("standalone")
                        .map_err(crate::space_backend::database)?
                    {
                        0 => false,
                        1 => true,
                        _ => return Ok(None),
                    };
                    let everyone = match row
                        .try_get::<Option<String>, _>("everyone_role")
                        .map_err(crate::space_backend::database)?
                    {
                        Some(raw) => match serde_json::from_value::<GroupRole>(
                            serde_json::Value::String(raw),
                        ) {
                            Ok(role) => Some(role),
                            Err(_) => return Ok(None),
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
                .map_err(crate::space_backend::database)?;
                for row in grant_rows {
                    let Ok(board_id) = row
                        .try_get::<String, _>("board_id")
                        .map_err(crate::space_backend::database)?
                        .parse::<Id>()
                    else {
                        return Ok(None);
                    };
                    let Some(members) = board_grants.get_mut(&board_id) else {
                        return Ok(None);
                    };
                    let kind: String = row
                        .try_get("principal_kind")
                        .map_err(crate::space_backend::database)?;
                    let Ok(principal_id) = row
                        .try_get::<String, _>("principal_id")
                        .map_err(crate::space_backend::database)?
                        .parse::<Id>()
                    else {
                        return Ok(None);
                    };
                    let member = match kind.as_str() {
                        "user" => GroupMemberRef::User { id: principal_id },
                        "bot" => GroupMemberRef::Bot { id: principal_id },
                        _ => return Ok(None),
                    };
                    let role_str: String = row
                        .try_get("role")
                        .map_err(crate::space_backend::database)?;
                    let Ok(role) =
                        serde_json::from_value::<GroupRole>(serde_json::Value::String(role_str))
                    else {
                        return Ok(None);
                    };
                    let added_by = match row
                        .try_get::<Option<String>, _>("added_by")
                        .map_err(crate::space_backend::database)?
                    {
                        Some(raw) => match raw.parse::<Id>() {
                            Ok(id) => Some(id),
                            Err(_) => return Ok(None),
                        },
                        None => None,
                    };
                    let subscription = match row
                        .try_get::<Option<String>, _>("subscription")
                        .map_err(crate::space_backend::database)?
                    {
                        Some(raw) => match serde_json::from_value(serde_json::Value::String(raw)) {
                            Ok(sub) => Some(sub),
                            Err(_) => return Ok(None),
                        },
                        None => None,
                    };
                    members.push(crate::state::GroupMemberView {
                        member,
                        role,
                        added_by,
                        subscription,
                    });
                }
                for (board_id, (owner, standalone, everyone)) in board_meta {
                    let members = board_grants.remove(&board_id).unwrap_or_default();
                    boards.push(OwnedBoardRow {
                        board: board_id,
                        owner,
                        standalone,
                        members,
                        everyone,
                    });
                }
            } else {
                // Pre-contract rolling-upgrade fallback: an N-1/N-2 Pod wrote
                // only `space_entities` after backfill and no schema-51 Pod has
                // reconciled this Space yet.
                let rows = sqlx::query(
                    "SELECT kind, entity_id, dto_version, data_json, updated_seq \
                     FROM space_entities WHERE space_id = $1 AND kind = ANY($2)",
                )
                .bind(*space_id.as_uuid())
                .bind(["bot", "standing_work", "group", "board"])
                .fetch_all(tx.conn_mut())
                .await
                .map_err(crate::space_backend::database)?;
                for row in &rows {
                    let Some(payload) = decode_entity(row, projection_seq) else {
                        return Ok(None);
                    };
                    match payload {
                        EntityPayload::Bot(bot) => bots.push((bot.id, bot.owner, bot.access)),
                        EntityPayload::StandingWork(work) => {
                            standing_works.push((work.bot, work.creator));
                        }
                        EntityPayload::Group(group) => groups.push((group.owner, group.members)),
                        EntityPayload::Board(board) => boards.push(OwnedBoardRow {
                            board: board.board,
                            owner: board.owner,
                            standalone: board.standalone,
                            members: board.members,
                            everyone: board.everyone,
                        }),
                        _ => return Ok(None),
                    }
                }
            }
            let pages = sqlx::query(
                "SELECT owner_id, chat_id, access, read_only FROM proj_pages \
                 WHERE space_id = $1 AND owner_id = $2",
            )
            .bind(*space_id.as_uuid())
            .bind(account.to_string())
            .fetch_all(tx.conn_mut())
            .await
            .map_err(crate::space_backend::database)?;
            let mut page_rows = Vec::with_capacity(pages.len());
            for page in pages {
                let owner: String = page
                    .try_get("owner_id")
                    .map_err(crate::space_backend::database)?;
                if owner.parse::<Id>().ok() != Some(account) {
                    return Ok(None);
                }
                let source_chat: Id = match page
                    .try_get::<String, _>("chat_id")
                    .map_err(crate::space_backend::database)?
                    .parse()
                {
                    Ok(chat) => chat,
                    Err(_) => return Ok(None),
                };
                let access: PageAccess = match page.try_get::<String, _>("access") {
                    Ok(text) => match serde_json::from_str(&text) {
                        Ok(access) => access,
                        Err(_) => return Ok(None),
                    },
                    Err(_) => return Ok(None),
                };
                let read_only = match page
                    .try_get::<i32, _>("read_only")
                    .map_err(crate::space_backend::database)?
                {
                    0 => false,
                    1 => true,
                    _ => return Ok(None),
                };
                page_rows.push((source_chat, access, read_only));
            }
            Ok(Some(super::departure_impact_for_rows(
                bots.iter().map(|(id, owner, access)| DepartureBotRow {
                    id: *id,
                    owner: *owner,
                    access,
                }),
                standing_works
                    .iter()
                    .map(|(bot, creator)| DepartureStandingWorkRow {
                        bot: *bot,
                        creator: *creator,
                    }),
                groups.iter().map(|(owner, members)| DepartureGroupRow {
                    owner: *owner,
                    members,
                }),
                boards.iter().map(|row| DepartureBoardRow {
                    board: row.board,
                    owner: row.owner,
                    standalone: row.standalone,
                    members: &row.members,
                    everyone: row.everyone,
                }),
                page_rows
                    .iter()
                    .map(|(source_chat, access, read_only)| DeparturePageRow {
                        owner: account,
                        access,
                        source_chat: *source_chat,
                        read_only: *read_only,
                    }),
                account,
            )))
        }
        .await;
        tx.commit().await.map_err(crate::space_backend::database)?;
        result
    }
}

impl PgSpaceBackend {
    /// Provisions the cold Record through a temporary, non-routable membership.
    async fn provision_cold_inner(
        &self,
        space_id: Id,
        subject: &str,
        display_name: &str,
        compute_pool: &str,
    ) -> Result<(), SpaceBackendError> {
        if !crate::config::valid_compute_pool(compute_pool) {
            return Err(SpaceBackendError::Store(
                crate::store::StoreError::Corrupt(format!(
                    "invalid compute pool name {compute_pool:?}"
                ))
                .to_string(),
            ));
        }
        let node = ClusterNode::start_without_override(
            self.control_pool.clone(),
            String::new(),
            compute_pool,
        )
        .await
        .map_err(crate::space_backend::sql)?;
        let mut store: Option<Arc<ProjectedStore>> = None;
        let result = async {
            let opened = Store::open_postgres_with_node(
                self.pool.clone(),
                self.control_pool.clone(),
                space_id,
                Some(node.clone()),
            )
            .await
            .map_err(crate::space_backend::store)?;
            #[cfg(any(test, feature = "test-support"))]
            cold_provision_pause::pause(space_id).await;
            let opened = ProjectedStore::open(Arc::new(opened))
                .await
                .map_err(crate::space_backend::store)?;
            store = Some(Arc::clone(&opened));
            let lease = opened
                .space_lease()
                .expect("a PostgreSQL Store holds a lease");
            let identity =
                Identity::open_postgres_fenced(self.pool.clone(), space_id, lease).await?;
            let directory = self.clone().read_directory(space_id).await?;
            let owner_id = directory.accounts.get(subject).copied();
            let owner_ready = owner_id.is_some_and(|owner| {
                directory
                    .roles
                    .iter()
                    .any(|(user, role)| *user == owner && role.owns())
            });
            if owner_ready {
                return Ok(());
            }
            if directory.roles.iter().any(|(_, role)| role.owns()) {
                return Err(crate::space_backend::store(
                    crate::store::StoreError::Corrupt(
                        "the cold Space already has a different Owner".to_owned(),
                    ),
                ));
            }
            let account = match identity
                .delegated_account(crate::seam::DELEGATED_ISSUER, subject)
                .await?
            {
                Some(account) => account,
                None => {
                    identity
                        .create_delegated_account(
                            crate::seam::DELEGATED_ISSUER,
                            subject,
                            display_name,
                            Role::Owner,
                        )
                        .await?
                }
            };
            identity.set_role(account.id, Role::Owner).await?;
            let joined = EventDraft::new(
                EventKind::UserJoined,
                Author::User(account.id),
                serde_json::json!({
                    "display_name": account.display_name,
                    "is_admin": account.is_admin,
                }),
            );
            opened
                .append(crate::store::AppendRequest::new(
                    Id::new(),
                    format!("join:{}", account.id),
                    vec![joined],
                ))
                .await
                .map_err(crate::space_backend::store)?;
            Ok::<(), SpaceBackendError>(())
        }
        .await;
        if let Some(opened) = store {
            let _ = opened.checkpoint().await;
        }
        let _ = node.drain().await;
        let _ = sqlx::query("DELETE FROM cluster_nodes WHERE pod_id=$1")
            .bind(node.pod_id())
            .execute(&self.pool)
            .await
            .map_err(|error| crate::store::StoreError::Database(error.to_string()));
        result
    }
}

impl SpaceBackend for PgSpaceBackend {
    fn directory_available(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<bool, SpaceBackendError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            let mut tx = ScopedPgTx::begin_read(&pool, space_id)
                .await
                .map_err(|error| crate::store::StoreError::Database(error.to_string()))
                .map_err(crate::space_backend::store)?;
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM space_cursors WHERE space_id = $1)",
            )
            .bind(*space_id.as_uuid())
            .fetch_one(tx.conn_mut())
            .await
            .map_err(|error| crate::store::StoreError::Database(error.to_string()))
            .map_err(crate::space_backend::store)?;
            tx.commit()
                .await
                .map_err(|error| crate::store::StoreError::Database(error.to_string()))
                .map_err(crate::space_backend::store)?;
            Ok(exists)
        })
    }

    fn read_directory(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<OfflineDirectory, SpaceBackendError>> {
        let pool = self.pool.clone();
        let this = self.clone();
        Box::pin(async move {
            let (roles, roster_seq) = match this.read_directory_direct(space_id).await? {
                Some(direct) => (direct.roles, direct.roster_seq),
                None => {
                    let state = read_projection(&pool, space_id)
                        .await
                        .map_err(crate::space_backend::sql)?;
                    let roles = state
                        .users
                        .values()
                        .map(|user| (user.id, user.role))
                        .collect();
                    (roles, None)
                }
            };
            let identity = Identity::open_postgres_read_only(pool, space_id);
            let accounts: HashMap<String, Id> = identity
                .delegated_accounts(crate::seam::DELEGATED_ISSUER)
                .await?;
            Ok(OfflineDirectory {
                roles,
                accounts,
                roster_seq,
            })
        })
    }

    fn roster_watermark(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<Option<Seq>, SpaceBackendError>> {
        let this = self.clone();
        Box::pin(async move { this.read_roster_watermark(space_id).await })
    }

    fn roster_watermarks(
        &self,
        spaces: &[Id],
    ) -> BoxFuture<'static, Result<HashMap<Id, Seq>, SpaceBackendError>> {
        let this = self.clone();
        let spaces = spaces.to_vec();
        Box::pin(async move { this.read_roster_watermarks(spaces).await })
    }

    fn departure_impact(
        &self,
        space_id: Id,
        subject: &str,
    ) -> BoxFuture<'static, Result<DepartureImpact, SpaceBackendError>> {
        let pool = self.pool.clone();
        let subject = subject.to_owned();
        let this = self.clone();
        Box::pin(async move {
            let identity = Identity::open_postgres_read_only(pool.clone(), space_id);
            let Some(account) = identity
                .delegated_account(crate::seam::DELEGATED_ISSUER, &subject)
                .await?
            else {
                return Ok(DepartureImpact::default());
            };
            if let Some(impact) = this.departure_impact_direct(space_id, account.id).await? {
                return Ok(impact);
            }
            let state = read_projection(&pool, space_id)
                .await
                .map_err(crate::space_backend::sql)?;
            Ok(super::departure_impact_for_state(&state, account.id))
        })
    }

    fn prepare_restore(&self, space_id: Id) -> BoxFuture<'static, Result<u64, SpaceBackendError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            let mut tx = ScopedPgTx::begin_space_tx(&pool, space_id)
                .await
                .map_err(crate::space_backend::database)?;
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
                .map_err(crate::space_backend::database)?;
            let epoch: i64 = if let Some(lease) = lease {
                let live: bool = lease
                    .try_get("live")
                    .map_err(crate::space_backend::database)?;
                if live {
                    return Err(crate::space_backend::store(
                        crate::store::StoreError::AlreadyOwned,
                    ));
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
                .map_err(crate::space_backend::database)?
            } else {
                sqlx::query_scalar(
                    "INSERT INTO space_leases (space_id, fencing_token, draining) \
                     VALUES ($1, 1, true) RETURNING fencing_token",
                )
                .bind(space_uuid)
                .fetch_one(tx.conn_mut())
                .await
                .map_err(crate::space_backend::database)?
            };
            crate::postgres::cluster::record_worker_cleanup_in(
                tx.conn_mut(),
                space_id,
                u64::try_from(epoch).unwrap_or(0),
                true,
            )
            .await
            .map_err(crate::space_backend::sql)?;
            crate::store::auxiliary::invalidate_restored_credentials_in(&mut tx.exec())
                .await
                .map_err(crate::space_backend::sql)?;
            tx.commit().await.map_err(crate::space_backend::database)?;
            Ok(u64::try_from(epoch).unwrap_or(0))
        })
    }

    fn purge(&self, space_id: Id) -> BoxFuture<'static, Result<(), SpaceBackendError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            purge(&pool, space_id)
                .await
                .map_err(crate::space_backend::sql)?;
            Ok(())
        })
    }

    fn provision_cold(
        &self,
        space_id: Id,
        subject: &str,
        display_name: &str,
        compute_pool: &str,
    ) -> BoxFuture<'static, Result<(), SpaceBackendError>> {
        let subject = subject.to_owned();
        let display_name = display_name.to_owned();
        let compute_pool = compute_pool.to_owned();
        let this = self.clone();
        Box::pin(async move {
            this.provision_cold_inner(space_id, &subject, &display_name, &compute_pool)
                .await
        })
    }
}

/// A deterministic pause between a cold provision's temporary Cluster node and
/// its Record work, so a test can observe the node and lease while they exist.
#[cfg(any(test, feature = "test-support"))]
mod cold_provision_pause {
    use std::collections::HashMap;
    use std::sync::{Arc, LazyLock, Mutex};

    use neha::id::Id;
    use tokio::sync::Notify;

    type Pause = (Arc<Notify>, Arc<Notify>);

    static PAUSES: LazyLock<Mutex<HashMap<Id, Pause>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    /// Installs one pause and returns `(reached, resume)`.
    #[cfg(test)]
    pub(super) fn install(space_id: Id) -> (Arc<Notify>, Arc<Notify>) {
        let reached = Arc::new(Notify::new());
        let resume = Arc::new(Notify::new());
        PAUSES
            .lock()
            .expect("cold provision pauses")
            .insert(space_id, (Arc::clone(&reached), Arc::clone(&resume)));
        (reached, resume)
    }

    /// Waits for the installed pause, if any.
    pub(super) async fn pause(space_id: Id) {
        let pause = PAUSES
            .lock()
            .expect("cold provision pauses")
            .remove(&space_id);
        let Some((reached, resume)) = pause else {
            return;
        };
        reached.notify_one();
        resume.notified().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projection::{HOT_STATE_MANIFEST_VERSION, MAX_AUTHORITY_KIND_VERSION};
    use crate::store::AppendRequest;
    use serde_json::json;

    struct ScopedTestQuery {
        space: Id,
        sql: &'static str,
        args: sqlx::postgres::PgArguments,
    }

    fn scoped_query(space: Id, sql: &'static str) -> ScopedTestQuery {
        ScopedTestQuery {
            space,
            sql,
            args: sqlx::postgres::PgArguments::default(),
        }
    }

    impl ScopedTestQuery {
        fn bind<'q, T>(mut self, value: T) -> Self
        where
            T: sqlx::Encode<'q, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
        {
            use sqlx::Arguments as _;
            self.args.add(value).expect("PostgreSQL argument encoding");
            self
        }

        async fn execute(
            self,
            pool: &PgPool,
        ) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
            let mut tx = ScopedPgTx::begin_space_tx(pool, self.space).await?;
            let result = sqlx::query_with(self.sql, self.args)
                .execute(tx.conn_mut())
                .await?;
            tx.commit().await?;
            Ok(result)
        }

        async fn fetch_one(self, pool: &PgPool) -> Result<PgRow, sqlx::Error> {
            let mut tx = ScopedPgTx::begin_space_tx(pool, self.space).await?;
            let row = sqlx::query_with(self.sql, self.args)
                .fetch_one(tx.conn_mut())
                .await?;
            tx.commit().await?;
            Ok(row)
        }

        async fn fetch_all(self, pool: &PgPool) -> Result<Vec<PgRow>, sqlx::Error> {
            let mut tx = ScopedPgTx::begin_space_tx(pool, self.space).await?;
            let rows = sqlx::query_with(self.sql, self.args)
                .fetch_all(tx.conn_mut())
                .await?;
            tx.commit().await?;
            Ok(rows)
        }

        async fn fetch_scalar_one<O>(self, pool: &PgPool) -> Result<O, sqlx::Error>
        where
            O: Send + Unpin + for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
        {
            let mut tx = ScopedPgTx::begin_space_tx(pool, self.space).await?;
            let value = sqlx::query_scalar_with::<_, O, _>(self.sql, self.args)
                .fetch_one(tx.conn_mut())
                .await?;
            tx.commit().await?;
            Ok(value)
        }
    }

    struct Fixture {
        pool: Arc<PgPool>,
        /// The owner pool used to inject physical history corruption: the
        /// runtime role may append events but never rewrite them.
        admin: PgPool,
        backend: PgSpaceBackend,
        space: Id,
        record: Arc<Store>,
        projected: Arc<ProjectedStore>,
        owner: Id,
        member: Id,
        isolated_schema: Option<(String, String)>,
    }

    impl Fixture {
        async fn close(self) {
            drop(self.backend);
            drop(self.projected);
            Arc::try_unwrap(self.record)
                .ok()
                .expect("the record is no longer shared")
                .close()
                .await
                .unwrap();
            self.admin.close().await;
            self.pool.close().await;
            if let Some((url, schema)) = self.isolated_schema {
                crate::postgres::drop_test_schema(&url, &schema)
                    .await
                    .unwrap();
            }
        }
    }

    async fn fixture() -> Option<Fixture> {
        fixture_with_isolation(false).await
    }

    async fn isolated_fixture() -> Option<Fixture> {
        fixture_with_isolation(true).await
    }

    async fn fixture_with_isolation(isolated: bool) -> Option<Fixture> {
        let url = crate::postgres::test_database_url()?;
        let (pool, schema) = if isolated {
            crate::postgres::test_pool(&url).await.unwrap()
        } else {
            crate::postgres::test_pool_shared_space(&url).await.unwrap()
        };
        let isolated_schema = isolated.then(|| (url.clone(), schema.clone()));
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let control_pool = crate::postgres::control_pool_from(&pool).await.unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = ProjectedStore::open(record.clone()).await.unwrap();
        let identity = Identity::open_postgres_fenced(
            (*pool).clone(),
            space,
            projected
                .space_lease()
                .expect("a PostgreSQL Store holds a lease"),
        )
        .await
        .unwrap();
        let owner = identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "owner-subject",
                "Owner",
                Role::Owner,
            )
            .await
            .unwrap();
        let member = identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "member-subject",
                "Member",
                Role::Member,
            )
            .await
            .unwrap();
        drop(identity);
        projected
            .append(AppendRequest::new(
                Id::new(),
                "offline:members".to_owned(),
                vec![
                    joined(owner.id, "Owner", true),
                    joined(member.id, "Member", false),
                ],
            ))
            .await
            .unwrap();
        let role: String = sqlx::query_scalar("SELECT current_user")
            .fetch_one(&*pool)
            .await
            .unwrap();
        assert_eq!(role, "neha_runtime");
        let (superuser, bypass_rls): (bool, bool) = sqlx::query_as(
            "SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user",
        )
        .fetch_one(&*pool)
        .await
        .unwrap();
        assert!(!superuser, "the test runtime role must not be a superuser");
        assert!(!bypass_rls, "the test runtime role must not bypass RLS");
        Some(Fixture {
            pool: pool.clone(),
            admin,
            backend: PgSpaceBackend::new((*pool).clone(), control_pool),
            space,
            record,
            projected,
            owner: owner.id,
            member: member.id,
            isolated_schema,
        })
    }

    fn joined(user: Id, display_name: &str, is_admin: bool) -> EventDraft {
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(user),
            json!({"display_name":display_name,"is_admin":is_admin}),
        )
    }

    fn departure_corpus(owner: Id, member: Id) -> Vec<EventDraft> {
        let owner_computer = Id::new();
        let shared_computer = Id::new();
        let private_computer = Id::new();
        let owner_bot = Id::new();
        let shared_bot = Id::new();
        let private_bot = Id::new();
        let owner_chat = Id::new();
        let shared_chat = Id::new();
        let private_chat = Id::new();
        let member_on_owner_chat = Id::new();
        let group = Id::new();
        let solo_group = Id::new();
        let private_page = Id::new();
        let space_page = Id::new();
        let people_page = Id::new();
        let group_page = Id::new();
        let read_only_page = Id::new();
        let mut drafts = vec![
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({"computer":owner_computer,"owner":owner,"kind":"hosted","workspace":"/tmp/owner"}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(member),
                json!({"computer":shared_computer,"owner":member,"kind":"hosted","workspace":"/tmp/shared"}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(member),
                json!({"computer":private_computer,"owner":member,"kind":"hosted","workspace":"/tmp/private"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot":owner_bot,"owner":owner,"name":"Owner Bot","computer":owner_computer,"chat":owner_chat}),
            ),
            EventDraft::new(
                EventKind::BotAccessChanged,
                Author::User(owner),
                json!({"bot":owner_bot,"access":{"kind":"everyone"}}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat":owner_chat,"owner":owner,"bot":owner_bot}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(member),
                json!({"bot":shared_bot,"owner":member,"name":"Shared Bot","computer":shared_computer,"chat":shared_chat}),
            ),
            EventDraft::new(
                EventKind::BotAccessChanged,
                Author::User(member),
                json!({"bot":shared_bot,"access":{"kind":"everyone"}}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(member),
                json!({"chat":shared_chat,"owner":member,"bot":shared_bot}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(member),
                json!({"bot":private_bot,"owner":member,"name":"Private Bot","computer":private_computer,"chat":private_chat}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(member),
                json!({"chat":private_chat,"owner":member,"bot":private_bot}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(member),
                json!({"chat":member_on_owner_chat,"owner":member,"bot":owner_bot}),
            ),
            EventDraft::new(
                EventKind::GroupCreated,
                Author::User(member),
                json!({"group":group,"owner":member,"name":"Shared Group"}),
            ),
            EventDraft::new(
                EventKind::GroupMemberAdded,
                Author::User(member),
                json!({"group":group,"member":{"kind":"user","id":owner},"added_by":member}),
            ),
            EventDraft::new(
                EventKind::GroupMemberAdded,
                Author::User(member),
                json!({"group":group,"member":{"kind":"bot","id":shared_bot},"added_by":member}),
            ),
            EventDraft::new(
                EventKind::GroupCreated,
                Author::User(member),
                json!({"group":solo_group,"owner":member,"name":"Solo Group"}),
            ),
            EventDraft::new(
                EventKind::StandingWorkAdded,
                Author::Bot(shared_bot),
                json!({
                    "work":Id::new(),"bot":shared_bot,"creator":owner,"conversation":group,
                    "name":"Other Work","trigger":{"kind":"schedule","every_seconds":900},
                    "prompt":"Check","time_zone":"UTC",
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::StandingWorkAdded,
                Author::Bot(shared_bot),
                json!({
                    "work":Id::new(),"bot":shared_bot,"creator":member,"conversation":group,
                    "name":"Own Work","trigger":{"kind":"schedule","every_seconds":900},
                    "prompt":"Check","time_zone":"UTC",
                }),
            )
            .acting(member),
            EventDraft::new(
                EventKind::StandingWorkAdded,
                Author::Bot(owner_bot),
                json!({
                    "work":Id::new(),"bot":owner_bot,"creator":owner,"conversation":owner_chat,
                    "name":"Unrelated Work","trigger":{"kind":"schedule","every_seconds":900},
                    "prompt":"Check","time_zone":"UTC",
                }),
            )
            .acting(owner),
        ];
        for (page, source_chat, bot) in [
            (private_page, shared_chat, shared_bot),
            (space_page, shared_chat, shared_bot),
            (people_page, shared_chat, shared_bot),
            (group_page, group, shared_bot),
            (read_only_page, member_on_owner_chat, owner_bot),
        ] {
            drafts.push(
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page":page,"owner":member,"bot":bot,
                        "source_chat":source_chat,"title":"Page",
                    }),
                )
                .acting(member),
            );
        }
        drafts.extend([
            EventDraft::new(
                EventKind::PageAccessChanged,
                Author::User(member),
                json!({
                    "page":space_page,"previous":{"kind":"owner_only"},
                    "access":{"kind":"space"},
                }),
            ),
            EventDraft::new(
                EventKind::PageAccessChanged,
                Author::User(member),
                json!({
                    "page":people_page,"previous":{"kind":"owner_only"},
                    "access":{"kind":"people","users":[owner]},
                }),
            ),
            EventDraft::new(
                EventKind::PageAccessChanged,
                Author::User(member),
                json!({
                    "page":read_only_page,"previous":{"kind":"owner_only"},
                    "access":{"kind":"space"},
                }),
            ),
            EventDraft::new(
                EventKind::PageArchived,
                Author::User(owner),
                json!({"page":read_only_page,"bot":owner_bot,"archived_by":owner}),
            ),
        ]);
        drafts
    }

    async fn append_departure_corpus(fixture: &Fixture) {
        fixture
            .projected
            .append(AppendRequest::new(
                Id::new(),
                "offline:departure".to_owned(),
                departure_corpus(fixture.owner, fixture.member),
            ))
            .await
            .unwrap();
    }

    async fn database_snapshot(pool: &PgPool, space: Id) -> String {
        scoped_query(
            space,
            "SELECT jsonb_build_object( \
               'cursor', (SELECT to_jsonb(c) FROM space_cursors c WHERE c.space_id = $1), \
               'markers', (SELECT jsonb_object_agg(key, value) FROM meta WHERE space_id = $1), \
               'lease', (SELECT to_jsonb(l) FROM space_leases l WHERE l.space_id = $1), \
               'event_count', (SELECT count(*) FROM events WHERE space_id = $1), \
               'entities', (SELECT jsonb_agg(to_jsonb(e) ORDER BY e.kind, e.entity_id) FROM space_entities e WHERE e.space_id = $1), \
               'space_users', (SELECT jsonb_agg(to_jsonb(u) ORDER BY u.user_id) FROM space_users u WHERE u.space_id = $1), \
               'space_settings', (SELECT to_jsonb(s) FROM space_settings s WHERE s.space_id = $1), \
               'pages', (SELECT jsonb_agg(to_jsonb(p) ORDER BY p.page_id) FROM proj_pages p WHERE p.space_id = $1) \
             )::text",
        )
        .bind(*space.as_uuid())
        .fetch_scalar_one::<String>(pool)
        .await
        .unwrap()
    }

    async fn break_history_before_marker(pool: &PgPool, space: Id) -> String {
        let original: String = scoped_query(
            space,
            "SELECT data FROM events WHERE space_id = $1 AND seq = 1",
        )
        .bind(*space.as_uuid())
        .fetch_scalar_one(pool)
        .await
        .unwrap();
        scoped_query(
            space,
            "UPDATE events SET data = '{' WHERE space_id = $1 AND seq = 1",
        )
        .bind(*space.as_uuid())
        .execute(pool)
        .await
        .unwrap();
        original
    }

    async fn restore_history_event(pool: &PgPool, space: Id, data: String) {
        scoped_query(
            space,
            "UPDATE events SET data = $2 WHERE space_id = $1 AND seq = 1",
        )
        .bind(*space.as_uuid())
        .bind(data)
        .execute(pool)
        .await
        .unwrap();
    }

    type SpaceSettingsSnapshotRow = (
        String,
        Option<String>,
        Option<String>,
        Option<i32>,
        i32,
        Option<i32>,
        Option<String>,
        String,
        String,
        String,
        i64,
    );

    struct RosterSnapshot {
        users: Vec<(String, String, String, i32, i64)>,
        settings: Vec<SpaceSettingsSnapshotRow>,
    }

    async fn roster_rows(pool: &PgPool, space: Id) -> RosterSnapshot {
        let users = scoped_query(
            space,
            "SELECT user_id, display_name, role, authenticator, updated_seq \
             FROM space_users WHERE space_id = $1 ORDER BY user_id",
        )
        .bind(*space.as_uuid())
        .fetch_all(pool)
        .await
        .unwrap()
        .iter()
        .map(|row| {
            (
                row.try_get("user_id").unwrap(),
                row.try_get("display_name").unwrap(),
                row.try_get("role").unwrap(),
                row.try_get("authenticator").unwrap(),
                row.try_get("updated_seq").unwrap(),
            )
        })
        .collect();
        let settings = scoped_query(
            space,
            "SELECT singleton, default_thinking, review_model_id, welcome_bot_setting, \
                    standing_work_paused, allow_personal_providers_setting, desktop_quotas_json, \
                    user_order_json, computer_order_json, group_order_json, updated_seq \
             FROM space_settings WHERE space_id = $1 ORDER BY singleton",
        )
        .bind(*space.as_uuid())
        .fetch_all(pool)
        .await
        .unwrap()
        .iter()
        .map(|row| {
            (
                row.try_get("singleton").unwrap(),
                row.try_get("default_thinking").unwrap(),
                row.try_get("review_model_id").unwrap(),
                row.try_get("welcome_bot_setting").unwrap(),
                row.try_get("standing_work_paused").unwrap(),
                row.try_get("allow_personal_providers_setting").unwrap(),
                row.try_get("desktop_quotas_json").unwrap(),
                row.try_get("user_order_json").unwrap(),
                row.try_get("computer_order_json").unwrap(),
                row.try_get("group_order_json").unwrap(),
                row.try_get("updated_seq").unwrap(),
            )
        })
        .collect();
        RosterSnapshot { users, settings }
    }

    async fn restore_roster_rows(pool: &PgPool, space: Id, snapshot: &RosterSnapshot) {
        scoped_query(space, "DELETE FROM space_users WHERE space_id = $1")
            .bind(*space.as_uuid())
            .execute(pool)
            .await
            .unwrap();
        scoped_query(space, "DELETE FROM space_settings WHERE space_id = $1")
            .bind(*space.as_uuid())
            .execute(pool)
            .await
            .unwrap();
        for (user_id, display_name, role, authenticator, updated_seq) in &snapshot.users {
            scoped_query(
                space,
                "INSERT INTO space_users \
                 (space_id, user_id, display_name, role, authenticator, updated_seq) \
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(*space.as_uuid())
            .bind(user_id.clone())
            .bind(display_name.clone())
            .bind(role.clone())
            .bind(*authenticator)
            .bind(*updated_seq)
            .execute(pool)
            .await
            .unwrap();
        }
        for (
            singleton,
            default_thinking,
            review_model_id,
            welcome_bot_setting,
            standing_work_paused,
            allow_personal_providers_setting,
            desktop_quotas_json,
            user_order_json,
            computer_order_json,
            group_order_json,
            updated_seq,
        ) in &snapshot.settings
        {
            scoped_query(
                space,
                "INSERT INTO space_settings \
                 (space_id, singleton, default_thinking, review_model_id, welcome_bot_setting, \
                  standing_work_paused, allow_personal_providers_setting, desktop_quotas_json, \
                  user_order_json, computer_order_json, group_order_json, updated_seq) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            )
            .bind(*space.as_uuid())
            .bind(singleton.clone())
            .bind(default_thinking.clone())
            .bind(review_model_id.clone())
            .bind(*welcome_bot_setting)
            .bind(*standing_work_paused)
            .bind(*allow_personal_providers_setting)
            .bind(desktop_quotas_json.clone())
            .bind(user_order_json.clone())
            .bind(computer_order_json.clone())
            .bind(group_order_json.clone())
            .bind(*updated_seq)
            .execute(pool)
            .await
            .unwrap();
        }
    }

    async fn set_marker(pool: &PgPool, space: Id, key: &str, value: Option<&str>) {
        let _ = match value {
            Some(value) => scoped_query(
                space,
                "INSERT INTO meta (space_id, key, value) VALUES ($1, $2, $3) \
                 ON CONFLICT (space_id, key) DO UPDATE SET value = excluded.value",
            )
            .bind(*space.as_uuid())
            .bind(key)
            .bind(value)
            .execute(pool)
            .await
            .unwrap(),
            None => scoped_query(space, "DELETE FROM meta WHERE space_id = $1 AND key = $2")
                .bind(*space.as_uuid())
                .bind(key)
                .execute(pool)
                .await
                .unwrap(),
        };
    }

    async fn restore_markers(pool: &PgPool, space: Id, last_seq: i64) {
        scoped_query(
            space,
            "INSERT INTO meta (space_id, key, value) VALUES \
               ($1, 'projection_seq', $2), \
               ($1, 'hot_state_manifest_version', $3), \
               ($1, 'max_authority_kind_version', $4) \
             ON CONFLICT (space_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(*space.as_uuid())
        .bind(last_seq.to_string())
        .bind(HOT_STATE_MANIFEST_VERSION)
        .bind(MAX_AUTHORITY_KIND_VERSION.to_string())
        .execute(pool)
        .await
        .unwrap();
    }

    fn sorted_roles(mut roles: Vec<(Id, Role)>) -> Vec<(Id, Role)> {
        roles.sort_by_key(|(id, _)| *id);
        roles
    }

    #[tokio::test]
    async fn postgres_offline_current_reads_are_consistent_read_only_and_rls_scoped() {
        let Some(fixture) = fixture().await else {
            return;
        };
        append_departure_corpus(&fixture).await;
        let expected = DepartureImpact {
            owned_bots: 2,
            shared_bots: 1,
            affected_other_standing_work: 1,
            shared_pages_to_archive: 3,
            private_pages_deleted: 1,
            groups_needing_successor: 1,
        };
        let owned_pages = fixture
            .projected
            .reader()
            .pages_by_owner(fixture.member)
            .await
            .unwrap();
        assert_eq!(
            crate::space_backend::departure_impact_for_state_and_pages(
                &fixture.projected.shared_state().read().unwrap(),
                &owned_pages,
                fixture.member,
            ),
            expected
        );
        break_history_before_marker(&fixture.admin, fixture.space).await;
        assert!(
            read_projection(&fixture.pool, fixture.space).await.is_err(),
            "the fallback sentinel must reject the broken pre-marker history"
        );
        let before = database_snapshot(&fixture.pool, fixture.space).await;
        let directory = fixture.backend.read_directory(fixture.space).await.unwrap();
        assert_eq!(
            sorted_roles(directory.roles),
            sorted_roles(vec![
                (fixture.owner, Role::Owner),
                (fixture.member, Role::Member),
            ])
        );
        assert_eq!(
            directory.accounts.get("owner-subject"),
            Some(&fixture.owner)
        );
        assert_eq!(
            directory.accounts.get("member-subject"),
            Some(&fixture.member)
        );
        assert_eq!(
            fixture
                .backend
                .departure_impact(fixture.space, "member-subject")
                .await
                .unwrap(),
            expected
        );
        assert_eq!(
            fixture
                .backend
                .departure_impact(fixture.space, "missing-subject")
                .await
                .unwrap(),
            DepartureImpact::default()
        );
        assert_eq!(
            database_snapshot(&fixture.pool, fixture.space).await,
            before
        );

        let wrong_space = Id::new();
        let wrong = fixture.backend.read_directory(wrong_space).await.unwrap();
        assert!(wrong.roles.is_empty());
        assert!(wrong.accounts.is_empty());
        assert_eq!(
            fixture
                .backend
                .departure_impact(wrong_space, "member-subject")
                .await
                .unwrap(),
            DepartureImpact::default()
        );
        let wrong_account = Identity::open_postgres_read_only((*fixture.pool).clone(), wrong_space)
            .delegated_account(crate::seam::DELEGATED_ISSUER, "member-subject")
            .await
            .unwrap();
        assert!(
            wrong_account.is_none(),
            "a real Subject in another Space must not leak through Identity RLS"
        );
        let leaked_accounts: i64 = scoped_query(
            wrong_space,
            "SELECT count(*) FROM account_identities i \
             JOIN accounts a ON a.space_id = i.space_id AND a.id = i.account_id \
             WHERE i.space_id = $1 AND i.issuer = $2 AND i.subject = $3",
        )
        .bind(*fixture.space.as_uuid())
        .bind(crate::seam::DELEGATED_ISSUER)
        .bind("member-subject")
        .fetch_scalar_one(&fixture.pool)
        .await
        .unwrap();
        assert_eq!(leaked_accounts, 0, "RLS must hide another Space's Subject");
        let leaked: i64 = scoped_query(
            wrong_space,
            "SELECT count(*) FROM space_users WHERE space_id = $1",
        )
        .bind(*fixture.space.as_uuid())
        .fetch_scalar_one(&fixture.pool)
        .await
        .unwrap();
        assert_eq!(leaked, 0, "RLS must hide another Space's user rows");
        let leaked_pages: i64 = scoped_query(
            wrong_space,
            "SELECT count(*) FROM proj_pages WHERE space_id = $1",
        )
        .bind(*fixture.space.as_uuid())
        .fetch_scalar_one(&fixture.pool)
        .await
        .unwrap();
        assert_eq!(leaked_pages, 0, "RLS must hide another Space's Pages");

        fixture.close().await;
    }

    #[tokio::test]
    async fn postgres_offline_directory_marker_failures_fall_back_without_writes() {
        let Some(fixture) = fixture().await else {
            return;
        };
        let original_roster = roster_rows(&fixture.pool, fixture.space).await;
        let last_seq = fixture.projected.seq().as_i64();
        let expected = sorted_roles(vec![
            (fixture.owner, Role::Owner),
            (fixture.member, Role::Member),
        ]);
        for case in [
            "missing",
            "stale",
            "ahead",
            "corrupt",
            "negative_cursor",
            "overflow_cursor",
            "manifest",
            "missing_manifest",
            "authority",
            "missing_authority",
            "malformed_authority",
            "negative_authority",
            "bad_role",
            "bad_user_id",
            "updated_seq_ahead",
            "missing_user",
            "missing_settings",
            "bad_user_order",
            "extra_user_order",
            "duplicate_user_order",
        ] {
            match case {
                "missing" => {
                    set_marker(&fixture.pool, fixture.space, "projection_seq", None).await;
                }
                "stale" | "ahead" | "corrupt" | "negative_cursor" | "overflow_cursor" => {
                    let value = match case {
                        "stale" => "0",
                        "ahead" => "999",
                        "negative_cursor" => "-1",
                        "overflow_cursor" => "9223372036854775808",
                        _ => "broken",
                    };
                    set_marker(&fixture.pool, fixture.space, "projection_seq", Some(value)).await;
                }
                "manifest" => {
                    set_marker(
                        &fixture.pool,
                        fixture.space,
                        "hot_state_manifest_version",
                        Some("31"),
                    )
                    .await;
                }
                "missing_manifest" => {
                    set_marker(
                        &fixture.pool,
                        fixture.space,
                        "hot_state_manifest_version",
                        None,
                    )
                    .await;
                }
                "authority" => {
                    set_marker(
                        &fixture.pool,
                        fixture.space,
                        "max_authority_kind_version",
                        Some("999"),
                    )
                    .await;
                }
                "missing_authority" => {
                    set_marker(
                        &fixture.pool,
                        fixture.space,
                        "max_authority_kind_version",
                        None,
                    )
                    .await;
                }
                "malformed_authority" => {
                    set_marker(
                        &fixture.pool,
                        fixture.space,
                        "max_authority_kind_version",
                        Some("broken"),
                    )
                    .await;
                }
                "negative_authority" => {
                    set_marker(
                        &fixture.pool,
                        fixture.space,
                        "max_authority_kind_version",
                        Some("-1"),
                    )
                    .await;
                }
                "bad_role" => {
                    scoped_query(
                        fixture.space,
                        "UPDATE space_users SET role = 'not-a-role' WHERE space_id = $1",
                    )
                    .bind(*fixture.space.as_uuid())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                "bad_user_id" => {
                    scoped_query(
                        fixture.space,
                        "UPDATE space_users SET user_id = 'not-a-uuid' \
                         WHERE space_id = $1 AND user_id = $2",
                    )
                    .bind(*fixture.space.as_uuid())
                    .bind(fixture.member.to_string())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                "updated_seq_ahead" => {
                    scoped_query(
                        fixture.space,
                        "UPDATE space_users SET updated_seq = $2 \
                         WHERE space_id = $1 AND user_id = $3",
                    )
                    .bind(*fixture.space.as_uuid())
                    .bind(last_seq + 1)
                    .bind(fixture.member.to_string())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                "missing_user" => {
                    scoped_query(
                        fixture.space,
                        "DELETE FROM space_users WHERE space_id = $1 AND user_id = $2",
                    )
                    .bind(*fixture.space.as_uuid())
                    .bind(fixture.member.to_string())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                "missing_settings" => {
                    scoped_query(
                        fixture.space,
                        "DELETE FROM space_settings WHERE space_id = $1",
                    )
                    .bind(*fixture.space.as_uuid())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                "bad_user_order" => {
                    scoped_query(
                        fixture.space,
                        "UPDATE space_settings SET user_order_json = '{' WHERE space_id = $1",
                    )
                    .bind(*fixture.space.as_uuid())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                "extra_user_order" => {
                    scoped_query(
                        fixture.space,
                        "UPDATE space_settings \
                         SET user_order_json = ((user_order_json::jsonb) || to_jsonb($2::text))::text \
                         WHERE space_id = $1",
                    )
                    .bind(*fixture.space.as_uuid())
                    .bind(Id::new().to_string())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                "duplicate_user_order" => {
                    scoped_query(
                        fixture.space,
                        "UPDATE space_settings \
                         SET user_order_json = ((user_order_json::jsonb) || \
                           jsonb_build_array((user_order_json::jsonb)->0))::text \
                         WHERE space_id = $1",
                    )
                    .bind(*fixture.space.as_uuid())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                _ => unreachable!(),
            }
            let before = database_snapshot(&fixture.pool, fixture.space).await;
            let directory = fixture.backend.read_directory(fixture.space).await.unwrap();
            assert_eq!(sorted_roles(directory.roles), expected, "{case}");
            assert_eq!(
                database_snapshot(&fixture.pool, fixture.space).await,
                before,
                "{case}"
            );
            restore_roster_rows(&fixture.pool, fixture.space, &original_roster).await;
            restore_markers(&fixture.pool, fixture.space, last_seq).await;
        }
        fixture.close().await;
    }

    #[tokio::test]
    async fn postgres_offline_directory_replays_only_the_roster_tail() {
        let Some(fixture) = fixture().await else {
            return;
        };
        let initial_roster = roster_rows(&fixture.pool, fixture.space).await;
        let initial_seq = fixture.projected.seq();
        let transient = Id::new();
        fixture
            .projected
            .append(AppendRequest::new(
                Id::new(),
                "offline:roster-tail".to_owned(),
                vec![
                    joined(transient, "Transient", false),
                    EventDraft::new(
                        EventKind::UserUpdated,
                        Author::User(fixture.owner),
                        json!({"user":transient,"role":"admin"}),
                    ),
                    EventDraft::new(
                        EventKind::UserRemoved,
                        Author::User(transient),
                        json!({"user":transient,"owner":fixture.owner}),
                    ),
                    EventDraft::new(
                        EventKind::UserTransferred,
                        Author::User(fixture.owner),
                        json!({"to":fixture.member}),
                    ),
                    EventDraft::new(
                        EventKind::UserTransferred,
                        Author::User(fixture.member),
                        json!({"to":fixture.owner}),
                    ),
                    EventDraft::new(
                        EventKind::InvitationChanged,
                        Author::User(fixture.owner),
                        json!({}),
                    ),
                ],
            ))
            .await
            .unwrap();
        restore_roster_rows(&fixture.pool, fixture.space, &initial_roster).await;
        set_marker(
            &fixture.pool,
            fixture.space,
            "projection_seq",
            Some(&initial_seq.as_i64().to_string()),
        )
        .await;
        let original_history = break_history_before_marker(&fixture.admin, fixture.space).await;
        assert!(
            read_projection(&fixture.pool, fixture.space).await.is_err(),
            "the stale fallback sentinel must reject the broken pre-marker history"
        );
        let before = database_snapshot(&fixture.pool, fixture.space).await;
        let directory = fixture.backend.read_directory(fixture.space).await.unwrap();
        assert_eq!(
            sorted_roles(directory.roles),
            sorted_roles(vec![
                (fixture.owner, Role::Owner),
                (fixture.member, Role::Admin),
            ])
        );
        assert_eq!(
            database_snapshot(&fixture.pool, fixture.space).await,
            before
        );
        restore_history_event(&fixture.admin, fixture.space, original_history).await;

        let unknown_seq = fixture.projected.seq().as_i64() + 1;
        scoped_query(
            fixture.space,
            "INSERT INTO events \
             (space_id, seq, kind, class, version, at, author, acting, command, data) \
             VALUES ($1, $2, 'neha.future.authority', 'authority', 1, 0, '{}', NULL, NULL, '{}')",
        )
        .bind(*fixture.space.as_uuid())
        .bind(unknown_seq)
        .execute(&fixture.pool)
        .await
        .unwrap();
        scoped_query(
            fixture.space,
            "UPDATE space_cursors SET last_seq = $2 WHERE space_id = $1",
        )
        .bind(*fixture.space.as_uuid())
        .bind(unknown_seq)
        .execute(&fixture.pool)
        .await
        .unwrap();
        let before = database_snapshot(&fixture.pool, fixture.space).await;
        let error = fixture
            .backend
            .read_directory(fixture.space)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            SpaceBackendError::Store(message)
                if message.starts_with("this version must understand the recorded event kind")
        ));
        assert_eq!(
            database_snapshot(&fixture.pool, fixture.space).await,
            before
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn postgres_offline_departure_untrusted_cache_falls_back_to_full_projection() {
        let Some(fixture) = fixture().await else {
            return;
        };
        append_departure_corpus(&fixture).await;
        let expected = DepartureImpact {
            owned_bots: 2,
            shared_bots: 1,
            affected_other_standing_work: 1,
            shared_pages_to_archive: 3,
            private_pages_deleted: 1,
            groups_needing_successor: 1,
        };
        let last_seq = fixture.projected.seq().as_i64();
        set_marker(&fixture.pool, fixture.space, "projection_seq", None).await;
        let before = database_snapshot(&fixture.pool, fixture.space).await;
        assert_eq!(
            fixture
                .backend
                .departure_impact(fixture.space, "member-subject")
                .await
                .unwrap(),
            expected
        );
        assert_eq!(
            database_snapshot(&fixture.pool, fixture.space).await,
            before
        );
        restore_markers(&fixture.pool, fixture.space, last_seq).await;

        let bot = scoped_query(
            fixture.space,
            "SELECT bot_id, access_json FROM bots WHERE space_id = $1 ORDER BY bot_id LIMIT 1",
        )
        .bind(*fixture.space.as_uuid())
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
        let bot_id: String = bot.try_get("bot_id").unwrap();
        let bot_access_json: String = bot.try_get("access_json").unwrap();
        scoped_query(
            fixture.space,
            "UPDATE bots SET access_json = '{' WHERE space_id = $1 AND bot_id = $2",
        )
        .bind(*fixture.space.as_uuid())
        .bind(&bot_id)
        .execute(&fixture.pool)
        .await
        .unwrap();
        let before = database_snapshot(&fixture.pool, fixture.space).await;
        assert_eq!(
            fixture
                .backend
                .departure_impact(fixture.space, "member-subject")
                .await
                .unwrap(),
            expected
        );
        assert_eq!(
            database_snapshot(&fixture.pool, fixture.space).await,
            before
        );
        scoped_query(
            fixture.space,
            "UPDATE bots SET access_json = $2 WHERE space_id = $1 AND bot_id = $3",
        )
        .bind(*fixture.space.as_uuid())
        .bind(bot_access_json)
        .bind(bot_id)
        .execute(&fixture.pool)
        .await
        .unwrap();

        set_marker(&fixture.pool, fixture.space, "projection_seq", Some("0")).await;
        scoped_query(
            fixture.space,
            "UPDATE bots SET access_json = '{\"kind\":\"owner_only\"}' WHERE space_id = $1",
        )
        .bind(*fixture.space.as_uuid())
        .execute(&fixture.pool)
        .await
        .unwrap();
        scoped_query(
            fixture.space,
            "DELETE FROM standing_works WHERE space_id = $1",
        )
        .bind(*fixture.space.as_uuid())
        .execute(&fixture.pool)
        .await
        .unwrap();
        scoped_query(
            fixture.space,
            "DELETE FROM group_members WHERE space_id = $1",
        )
        .bind(*fixture.space.as_uuid())
        .execute(&fixture.pool)
        .await
        .unwrap();
        scoped_query(fixture.space, "DELETE FROM groups WHERE space_id = $1")
            .bind(*fixture.space.as_uuid())
            .execute(&fixture.pool)
            .await
            .unwrap();
        scoped_query(
            fixture.space,
            "UPDATE proj_pages SET access = '{\"kind\":\"owner_only\"}', read_only = 0 \
             WHERE space_id = $1 AND owner_id = $2",
        )
        .bind(*fixture.space.as_uuid())
        .bind(fixture.member.to_string())
        .execute(&fixture.pool)
        .await
        .unwrap();
        let before = database_snapshot(&fixture.pool, fixture.space).await;
        assert_eq!(
            fixture
                .backend
                .departure_impact(fixture.space, "member-subject")
                .await
                .unwrap(),
            expected
        );
        assert_eq!(
            database_snapshot(&fixture.pool, fixture.space).await,
            before
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn postgres_offline_departure_reads_v51_tables_and_falls_back_when_pre_contract_lagging()
    {
        let Some(fixture) = isolated_fixture().await else {
            return;
        };
        append_departure_corpus(&fixture).await;
        let expected = DepartureImpact {
            owned_bots: 2,
            shared_bots: 1,
            affected_other_standing_work: 1,
            shared_pages_to_archive: 3,
            private_pages_deleted: 1,
            groups_needing_successor: 1,
        };
        // Break pre-marker history so any accidental fallback to full event
        // replay fails loudly instead of masking a direct-read regression.
        break_history_before_marker(&fixture.admin, fixture.space).await;

        let retired_count: i64 = scoped_query(
            fixture.space,
            "SELECT COUNT(*) FROM space_entities \
             WHERE space_id = $1 AND kind IN ('bot', 'standing_work', 'group', 'board')",
        )
        .bind(*fixture.space.as_uuid())
        .fetch_scalar_one(&fixture.pool)
        .await
        .unwrap();
        assert_eq!(
            retired_count, 0,
            "contracted 51/51 must not retain Batch 1 departure entities in space_entities"
        );
        assert_eq!(
            fixture
                .backend
                .departure_impact(fixture.space, "member-subject")
                .await
                .unwrap(),
            expected,
            "contracted 51/51 departure impact must read directly from canonical v51 tables"
        );

        // Simulate a pre-contract 50/50 cluster whose `v51_tables_seq` lags
        // `projection_seq`: clear the canonical v51 tables and plant an N-1
        // owned Bot in `space_entities` — direct departure impact must read
        // from `space_entities` instead of the lagging v51 tables.
        sqlx::query("UPDATE neha_schema SET min_reader_version = 50")
            .execute(&fixture.admin)
            .await
            .unwrap();
        set_marker(&fixture.pool, fixture.space, "v51_tables_seq", None).await;
        for sql in [
            "DELETE FROM board_grants WHERE space_id = $1",
            "DELETE FROM boards WHERE space_id = $1",
            "DELETE FROM group_members WHERE space_id = $1",
            "DELETE FROM groups WHERE space_id = $1",
            "DELETE FROM standing_works WHERE space_id = $1",
            "DELETE FROM bots WHERE space_id = $1",
        ] {
            scoped_query(fixture.space, sql)
                .bind(*fixture.space.as_uuid())
                .execute(&fixture.pool)
                .await
                .unwrap();
        }
        let n1_bot = Id::new();
        let n1_bot_json = json!({
            "entity": "bot",
            "id": n1_bot,
            "owner": fixture.member,
            "access": {"kind": "owner_only"},
            "manage_bots": false,
            "name": "N-1 Bot",
            "computer": Id::new(),
            "chat": Id::new(),
            "created": neha::time::Timestamp::from_microseconds(1_000_000).unwrap(),
            "full_access": false,
            "grants": [],
            "read_grants": [],
            "computer_access": {},
            "skills": [],
            "mcps": [],
            "response_mode": "mentions",
        })
        .to_string();
        scoped_query(
            fixture.space,
            "INSERT INTO space_entities (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
             VALUES ($1, 'bot', $2, 1, $3, 1)",
        )
        .bind(*fixture.space.as_uuid())
        .bind(n1_bot.to_string())
        .bind(n1_bot_json)
        .execute(&fixture.pool)
        .await
        .unwrap();

        assert_eq!(
            fixture
                .backend
                .departure_impact(fixture.space, "member-subject")
                .await
                .unwrap(),
            DepartureImpact {
                owned_bots: 1,
                shared_bots: 0,
                affected_other_standing_work: 0,
                shared_pages_to_archive: 3,
                private_pages_deleted: 1,
                groups_needing_successor: 0,
            },
            "pre-contract lagging v51_tables_seq must fall back to space_entities"
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn postgres_offline_directory_reads_v52_tables_and_falls_back_when_pre_contract_lagging()
    {
        let Some(fixture) = isolated_fixture().await else {
            return;
        };
        let last_seq = fixture.projected.seq();

        // 1. At contracted 52/52, `space_entities` has 0 user/settings rows and
        //    both `read_directory` and `roster_watermark` read canonical
        //    `space_users` + `space_settings` directly without replaying events.
        let legacy_count: i64 = scoped_query(
            fixture.space,
            "SELECT COUNT(*) FROM space_entities \
             WHERE space_id = $1 AND kind IN ('user', 'space_settings')",
        )
        .bind(*fixture.space.as_uuid())
        .fetch_scalar_one(&fixture.pool)
        .await
        .unwrap();
        assert_eq!(
            legacy_count, 0,
            "contracted 52/52 must not retain user/space_settings in space_entities"
        );
        break_history_before_marker(&fixture.admin, fixture.space).await;
        let directory = fixture.backend.read_directory(fixture.space).await.unwrap();
        assert_eq!(
            sorted_roles(directory.roles),
            sorted_roles(vec![
                (fixture.owner, Role::Owner),
                (fixture.member, Role::Member),
            ])
        );
        assert_eq!(directory.roster_seq, Some(last_seq));
        assert_eq!(
            fixture
                .backend
                .roster_watermark(fixture.space)
                .await
                .unwrap(),
            Some(last_seq)
        );

        // 2. Simulate pre-contract rolling upgrade (`neha_schema = 51/51`) where
        //    an N-1 pod updated the roster in `space_entities` without updating
        //    `space_users`/`space_settings` or `v52_tables_seq`.
        sqlx::query("UPDATE neha_schema SET version = 51, min_reader_version = 51")
            .execute(&fixture.admin)
            .await
            .unwrap();
        scoped_query(fixture.space, "DELETE FROM space_users WHERE space_id = $1")
            .bind(*fixture.space.as_uuid())
            .execute(&fixture.pool)
            .await
            .unwrap();
        scoped_query(
            fixture.space,
            "DELETE FROM space_settings WHERE space_id = $1",
        )
        .bind(*fixture.space.as_uuid())
        .execute(&fixture.pool)
        .await
        .unwrap();
        let promoted_seq = last_seq.as_i64();
        let owner_json = json!({
            "entity": "user",
            "id": fixture.owner,
            "display_name": "Ada",
            "role": "owner",
            "authenticator": false,
        })
        .to_string();
        let member_json = json!({
            "entity": "user",
            "id": fixture.member,
            "display_name": "Grace",
            "role": "admin",
            "authenticator": false,
        })
        .to_string();
        let settings_json = json!({
            "entity": "space_settings",
            "standing_work_paused": false,
            "user_order": [fixture.owner, fixture.member],
            "computer_order": [],
            "group_order": [],
        })
        .to_string();
        for (kind, entity_id, data) in [
            ("user", fixture.owner.to_string(), owner_json),
            ("user", fixture.member.to_string(), member_json),
            ("space_settings", "singleton".to_owned(), settings_json),
        ] {
            scoped_query(
                fixture.space,
                "INSERT INTO space_entities \
                 (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
                 VALUES ($1, $2, $3, 1, $4, $5)",
            )
            .bind(*fixture.space.as_uuid())
            .bind(kind)
            .bind(entity_id)
            .bind(data)
            .bind(promoted_seq)
            .execute(&fixture.pool)
            .await
            .unwrap();
        }
        let fallback_dir = fixture.backend.read_directory(fixture.space).await.unwrap();
        assert_eq!(
            sorted_roles(fallback_dir.roles),
            sorted_roles(vec![
                (fixture.owner, Role::Owner),
                (fixture.member, Role::Admin),
            ]),
            "pre-contract lagging v52_tables_seq must fall back to space_entities"
        );
        assert_eq!(
            fixture
                .backend
                .roster_watermark(fixture.space)
                .await
                .unwrap(),
            Some(last_seq)
        );
        fixture.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn postgres_cold_reads_tolerate_concurrent_appends() {
        let Some(fixture) = fixture().await else {
            return;
        };
        append_departure_corpus(&fixture).await;
        let expected = DepartureImpact {
            owned_bots: 2,
            shared_bots: 1,
            affected_other_standing_work: 1,
            shared_pages_to_archive: 3,
            private_pages_deleted: 1,
            groups_needing_successor: 1,
        };
        break_history_before_marker(&fixture.admin, fixture.space).await;
        let writer = {
            let projected = fixture.projected.clone();
            tokio::spawn(async move {
                for batch in 0..20 {
                    let drafts = (0..25)
                        .map(|index| {
                            let user = Id::new();
                            EventDraft::new(
                                EventKind::UserJoined,
                                Author::User(user),
                                serde_json::json!({
                                    "display_name":format!("Cold {batch}-{index}"),
                                    "is_admin":false,
                                }),
                            )
                        })
                        .collect();
                    projected
                        .append(AppendRequest::new(
                            Id::new(),
                            format!("cold-read:batch:{batch}"),
                            drafts,
                        ))
                        .await
                        .unwrap();
                }
            })
        };
        for _ in 0..100 {
            let directory = fixture.backend.read_directory(fixture.space).await.unwrap();
            assert!(
                directory
                    .roles
                    .iter()
                    .any(|(id, role)| *id == fixture.owner && *role == Role::Owner),
                "every concurrent directory must include the Owner"
            );
            let count = directory.roles.len();
            assert!(
                (2..=502).contains(&count) && (count - 2) % 25 == 0,
                "directory size {count} is not a committed batch boundary"
            );
            assert_eq!(
                directory.accounts.get("member-subject"),
                Some(&fixture.member)
            );
            assert_eq!(
                fixture
                    .backend
                    .departure_impact(fixture.space, "member-subject")
                    .await
                    .unwrap(),
                expected
            );
        }
        writer.await.unwrap();
        let directory = fixture.backend.read_directory(fixture.space).await.unwrap();
        assert_eq!(directory.roles.len(), 502);
        fixture.close().await;
    }

    #[tokio::test]
    async fn postgres_roster_watermark_tracks_certified_roster_changes_and_rejects_untrusted_markers()
     {
        let Some(fixture) = fixture().await else {
            return;
        };
        let initial_seq = fixture.projected.seq();
        assert_eq!(
            fixture
                .backend
                .roster_watermark(fixture.space)
                .await
                .unwrap(),
            Some(initial_seq)
        );
        // Roster role update advances watermark to the role event's seq.
        fixture
            .projected
            .append(AppendRequest::new(
                Id::new(),
                "watermark:role-update".to_owned(),
                vec![EventDraft::new(
                    EventKind::UserUpdated,
                    Author::User(fixture.owner),
                    json!({"user": fixture.member, "role": "admin"}),
                )],
            ))
            .await
            .unwrap();
        let updated_seq = fixture.projected.seq();
        assert!(updated_seq > initial_seq);
        assert_eq!(
            fixture
                .backend
                .roster_watermark(fixture.space)
                .await
                .unwrap(),
            Some(updated_seq)
        );
        let dir = fixture.backend.read_directory(fixture.space).await.unwrap();
        assert_eq!(dir.roster_seq, Some(updated_seq));

        // Stale or missing marker returns None so callers fall back to full read.
        set_marker(&fixture.pool, fixture.space, "projection_seq", None).await;
        assert_eq!(
            fixture
                .backend
                .roster_watermark(fixture.space)
                .await
                .unwrap(),
            None
        );
        restore_markers(&fixture.pool, fixture.space, updated_seq.as_i64()).await;
        assert_eq!(
            fixture
                .backend
                .roster_watermark(fixture.space)
                .await
                .unwrap(),
            Some(updated_seq)
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn postgres_roster_watermarks_batches_multiple_spaces_under_forced_rls() {
        let Some(fixture) = fixture().await else {
            return;
        };
        let space_a = fixture.space;
        let seq_a = fixture.projected.seq();

        // Create a second Space in the same schema with a higher roster sequence.
        let space_b = Id::new();
        let record_b = Arc::new(
            Store::open_postgres((*fixture.pool).clone(), space_b)
                .await
                .unwrap(),
        );
        let projected_b = ProjectedStore::open(record_b.clone()).await.unwrap();
        let owner_b = Id::new();
        let member_b = Id::new();
        projected_b
            .append(AppendRequest::new(
                Id::new(),
                "batch:b:join".to_owned(),
                vec![
                    joined(owner_b, "Owner B", true),
                    joined(member_b, "Member B", false),
                ],
            ))
            .await
            .unwrap();
        projected_b
            .append(AppendRequest::new(
                Id::new(),
                "batch:b:promote".to_owned(),
                vec![EventDraft::new(
                    EventKind::UserUpdated,
                    Author::User(owner_b),
                    json!({"user": member_b, "role": "admin"}),
                )],
            ))
            .await
            .unwrap();
        let seq_b = projected_b.seq();
        assert!(seq_b > seq_a);

        let missing_space = Id::new();
        assert!(
            fixture
                .backend
                .roster_watermarks(&[])
                .await
                .unwrap()
                .is_empty()
        );
        let batch = fixture
            .backend
            .roster_watermarks(&[space_a, space_b, missing_space, space_a])
            .await
            .unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch.get(&space_a), Some(&seq_a));
        assert_eq!(batch.get(&space_b), Some(&seq_b));
        assert!(!batch.contains_key(&missing_space));

        // Untrusted projection marker on space_a omits only space_a under RLS isolation.
        set_marker(&fixture.pool, space_a, "projection_seq", None).await;
        let partial = fixture
            .backend
            .roster_watermarks(&[space_a, space_b])
            .await
            .unwrap();
        assert_eq!(partial.len(), 1);
        assert_eq!(partial.get(&space_b), Some(&seq_b));

        drop(projected_b);
        Arc::try_unwrap(record_b)
            .ok()
            .expect("second record unshared")
            .close()
            .await
            .unwrap();
        fixture.close().await;
    }

    #[tokio::test]
    async fn postgres_cold_provision_uses_the_space_compute_pool() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL cold provision test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, schema) = crate::postgres::test_pool_shared_space(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let control_pool = crate::postgres::control_pool_from(&pool).await.unwrap();
        let backend = PgSpaceBackend::new((*pool).clone(), control_pool);
        let space = Id::new();
        let compute_pool = format!("pool-{}", &space.to_string()[..8]);
        // The Host process's own `NEHA_COMPUTE_POOL` is not installed here; the
        // explicit Space pool is the only source the temporary node may use.
        let (reached, resume) = super::cold_provision_pause::install(space);
        let task = tokio::spawn({
            let backend = backend.clone();
            let compute_pool = compute_pool.clone();
            async move {
                backend
                    .provision_cold(space, "owner-subject", "Owner", &compute_pool)
                    .await
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), reached.notified())
            .await
            .expect("cold provision reaches the pause before failing");
        let temporary: (String, Option<String>) = sqlx::query_as(
            "SELECT n.compute_pool, l.owner_pod_id::text FROM cluster_nodes n \
             JOIN space_leases l ON l.owner_pod_id = n.pod_id \
             WHERE l.space_id = $1",
        )
        .bind(*space.as_uuid())
        .fetch_one(&admin)
        .await
        .unwrap();
        assert_eq!(
            temporary.0, compute_pool,
            "the temporary cold-start node must belong to the Space's pool"
        );
        assert!(
            temporary.1.is_some(),
            "the temporary cold-start node owns the Space lease"
        );

        resume.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("cold provision finishes after resume")
            .expect("cold provision task")
            .expect("cold provision result");
        let remaining: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM cluster_nodes WHERE compute_pool = $1")
                .bind(&compute_pool)
                .fetch_one(&admin)
                .await
                .unwrap();
        assert_eq!(
            remaining, 0,
            "the temporary node must not outlive cold provisioning"
        );
        admin.close().await;
    }

    #[tokio::test]
    async fn postgres_cold_provision_refuses_an_invalid_compute_pool() {
        let Some(url) = crate::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL invalid cold pool test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let control_pool = crate::postgres::control_pool_from(&pool).await.unwrap();
        let backend = PgSpaceBackend::new((*pool).clone(), control_pool);
        for invalid in ["", "Pool_B", "-a", "a_b", &"a".repeat(33)] {
            let error = backend
                .provision_cold(Id::new(), "owner-subject", "Owner", invalid)
                .await
                .unwrap_err();
            assert!(
                matches!(&error, SpaceBackendError::Store(message) if message.starts_with("record is corrupt:")),
                "{invalid:?}: {error}"
            );
        }
        let nodes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cluster_nodes")
            .fetch_one(&*pool)
            .await
            .unwrap();
        assert_eq!(
            nodes, 0,
            "an invalid compute pool is refused before any node is registered"
        );
        pool.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }
}
