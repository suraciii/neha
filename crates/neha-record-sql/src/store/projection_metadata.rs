//! Unified SQLite + PostgreSQL projection metadata reads, offline record
//! verification, and resumable batched rebuild helpers.
//!
//! Keeps hot-start O(1) event-bound probes, full offline continuity checks,
//! cold-open projection metadata loading, and projection rebuild primitives in
//! one authoritative backend-neutral module.

use std::collections::HashSet;

use neha::seq::Seq;
#[cfg(feature = "postgres")]
use neha::time::Timestamp;
use serde::Serialize;

use crate::db::DbExec;
#[cfg(feature = "postgres")]
use crate::entities::DualWriteOptions;
use crate::entities::{EntityMaterializer, write_entities};
use crate::projection::{
    BoardGrantRow, BoardRow, BotRow, ChatRow, ComputerGrantRow, ComputerRow, GroupMemberRow,
    GroupRow, HotProjectionRows, HydratedProjectionTrust, ProjectionMetadata, ProjectionTable,
    StandingWorkRow, StoredActiveRunChildrenRow, StoredEntityRow, StoredVaultRunGrantRow, writer,
};
use neha_record::commit::CommitPlan;
use neha_record::state::{State, WakeupState};

use super::sql_error::SqlError as StoreError;
use super::{auxiliary, reads};

/// Number of raw record events replayed per projection rebuild or catch-up batch.
pub const REBUILD_PAGE_SIZE: usize = 256;

/// Maximum projection or entity rows deleted per transaction during a batched
/// rebuild reset, keeping WAL pressure and lock hold times bounded.
pub const REBUILD_DELETE_BATCH_SIZE: i64 = 5_000;

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

fn parse_meta_seq(text: &str, key: &str) -> Result<Seq, StoreError> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(corrupt(format!("{key} is not a valid cursor")));
    }
    text.parse::<i64>()
        .ok()
        .and_then(Seq::from_i64)
        .ok_or_else(|| corrupt(format!("{key} is not a valid cursor")))
}

/// Verifies that the unpruned physical `events` window forms a contiguous
/// `(floor_seq + 1)..=last_seq` sequence (or is empty when `floor_seq == last_seq`).
pub fn verify_event_continuity(
    last_seq: Seq,
    floor_seq: Seq,
    count: i64,
    min_seq: Option<i64>,
    max_seq: Option<i64>,
) -> Result<(), StoreError> {
    let last = last_seq.as_i64();
    let floor = floor_seq.as_i64();
    if floor > last {
        return Err(corrupt(format!(
            "events shape: floor_seq {floor} exceeds last_seq {last}"
        )));
    }
    let expected_count = last - floor;
    let min_val = min_seq.unwrap_or(0);
    let max_val = max_seq.unwrap_or(0);
    let valid = if expected_count == 0 {
        count == 0 && min_seq.is_none() && max_seq.is_none()
    } else {
        count == expected_count && min_seq == Some(floor.saturating_add(1)) && max_seq == Some(last)
    };
    if !valid {
        return Err(corrupt(format!(
            "events shape (count {count}, min {min_val}, max {max_val}) \
             does not match window {}..={last} (floor_seq {floor})",
            floor.saturating_add(1)
        )));
    }
    Ok(())
}

/// O(1) hot-start boundary check against the `events` primary key index.
///
/// Proves that no event exists past `last_seq`, an empty `last_seq == 0` Space
/// holds no stray rows, and when `floor_seq < last_seq` the tail event
/// `seq = last_seq` is present — without scanning the `events` table. Full
/// interior continuity scanning (`COUNT(*)/MIN/MAX`) lives in
/// [`verify_space_record`] (`neha db verify`).
pub async fn verify_event_bounds_fast(
    exec: &mut DbExec<'_>,
    last_seq: Seq,
    floor_seq: Seq,
) -> Result<(), StoreError> {
    if floor_seq > last_seq {
        return Err(corrupt(format!(
            "events shape: floor_seq {} exceeds last_seq {}",
            floor_seq.as_i64(),
            last_seq.as_i64()
        )));
    }
    if last_seq == Seq::ZERO {
        let mut any_q = exec.sql();
        any_q
            .push("SELECT EXISTS(SELECT 1 FROM events")
            .where_space_only()
            .push(")");
        if exec.fetch_bool(any_q).await? {
            return Err(corrupt(
                "events shape: last_seq is 0 but events table is not empty",
            ));
        }
        return Ok(());
    }
    let mut ahead_q = exec.sql();
    ahead_q
        .push("SELECT EXISTS(SELECT 1 FROM events WHERE ")
        .where_space()
        .push("seq > ")
        .bind(last_seq.as_i64())
        .push(")");
    if exec.fetch_bool(ahead_q).await? {
        return Err(corrupt(format!(
            "events shape: events exist beyond last_seq {}",
            last_seq.as_i64()
        )));
    }
    if floor_seq < last_seq {
        let mut tail_q = exec.sql();
        tail_q
            .push("SELECT EXISTS(SELECT 1 FROM events WHERE ")
            .where_space()
            .push("seq = ")
            .bind(last_seq.as_i64())
            .push(")");
        if !exec.fetch_bool(tail_q).await? {
            return Err(corrupt(format!(
                "events shape: missing tail event at last_seq {}",
                last_seq.as_i64()
            )));
        }
    }
    Ok(())
}

/// Offline integrity report produced by [`verify_space_record`] (`neha db verify`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SpaceVerifyReport {
    pub last_seq: i64,
    pub floor_seq: i64,
    pub event_count: i64,
    pub min_seq: Option<i64>,
    pub max_seq: Option<i64>,
    pub pruned_residue_count: i64,
    pub projection_seq: Option<i64>,
    pub manifest_version: Option<String>,
    pub status: String,
}

/// Runs full offline verification of one Space record: full `events` window
/// continuity (`COUNT(*)/MIN/MAX` over `seq > floor_seq`), absence of out-of-range
/// rows, and projection/entity trust hydration.
pub async fn verify_space_record(exec: &mut DbExec<'_>) -> Result<SpaceVerifyReport, StoreError> {
    let metadata = read_projection_metadata(exec).await?;
    let last_seq = metadata.last_seq;
    let floor_seq = metadata.floor_seq;

    let mut shape_q = exec.sql();
    shape_q
        .push(
            "SELECT COUNT(*) AS event_count, MIN(seq) AS min_seq, MAX(seq) AS max_seq \
             FROM events WHERE ",
        )
        .where_space()
        .push("seq > ")
        .bind(floor_seq.as_i64());
    let shape = exec.fetch_one(shape_q).await?;
    let event_count = shape.get_i64("event_count")?;
    let min_seq = shape.get_opt_i64("min_seq")?;
    let max_seq = shape.get_opt_i64("max_seq")?;
    verify_event_continuity(last_seq, floor_seq, event_count, min_seq, max_seq)?;

    let mut non_positive_q = exec.sql();
    non_positive_q
        .push("SELECT EXISTS(SELECT 1 FROM events WHERE ")
        .where_space()
        .push("seq <= 0)");
    if exec.fetch_bool(non_positive_q).await? {
        return Err(corrupt("events shape: non-positive seq row exists"));
    }

    let pruned_residue_count = if floor_seq > Seq::ZERO {
        let mut residue_q = exec.sql();
        residue_q
            .push("SELECT COUNT(*) FROM events WHERE ")
            .where_space()
            .push("seq <= ")
            .bind(floor_seq.as_i64());
        exec.fetch_i64(residue_q).await?
    } else {
        0
    };

    let projection_seq = metadata
        .projection_seq
        .as_deref()
        .and_then(|s| s.parse::<i64>().ok());
    let status = match metadata.trust_and_hydrate(crate::schema::build_schema_version()) {
        HydratedProjectionTrust::Fresh => "fresh".to_owned(),
        HydratedProjectionTrust::Trusted(_) => "ok".to_owned(),
        HydratedProjectionTrust::CatchUp { from_seq, .. } => {
            format!("catch_up_needed(from_seq={})", from_seq.as_i64())
        }
        HydratedProjectionTrust::Rebuild(reason) => format!("rebuild_needed({reason})"),
        HydratedProjectionTrust::Corrupt(reason) => return Err(corrupt(reason)),
    };

    Ok(SpaceVerifyReport {
        last_seq: last_seq.as_i64(),
        floor_seq: floor_seq.as_i64(),
        event_count,
        min_seq,
        max_seq,
        pruned_residue_count,
        projection_seq,
        manifest_version: metadata.manifest_version,
        status,
    })
}

/// Loads all retained `space_entities` rows inside the caller's read snapshot,
/// skipping retired large-collection kinds (`memory`, `vault_request`, `vault_use`)
/// promoted in schema 50 and Batch 1 core runtime entity kinds (`bot`, `computer`,
/// `computer_grant`, `chat`, `group`, `board`, `standing_work`) promoted in schema 51.
pub async fn load_stored_entities(
    exec: &mut DbExec<'_>,
) -> Result<Vec<StoredEntityRow>, StoreError> {
    let mut entity_q = exec.sql();
    entity_q
        .push(
            "SELECT kind, entity_id, dto_version, data_json, updated_seq \
             FROM space_entities WHERE ",
        )
        .where_space()
        .push(
            "kind NOT IN ('memory', 'vault_request', 'vault_use', \
             'bot', 'computer', 'computer_grant', 'chat', 'group', 'board', 'standing_work') \
             ORDER BY kind, entity_id",
        );
    let entity_rows = exec.fetch_all(entity_q).await?;
    entity_rows
        .into_iter()
        .map(|row| {
            Ok(StoredEntityRow {
                kind: row.get_str("kind")?,
                entity_id: row.get_str("entity_id")?,
                dto_version: row.get_int("dto_version")?,
                data_json: row.get_str("data_json")?,
                updated_seq: row.get_i64("updated_seq")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(StoreError::from)
}

/// Loads active-run children (`proj_runs`, `proj_run_actions`) and active
/// non-persistent `vault_run_grants` inside the caller's read snapshot.
pub async fn load_hot_projection_rows(
    exec: &mut DbExec<'_>,
) -> Result<HotProjectionRows, StoreError> {
    let mut active_run_q = exec.sql();
    active_run_q
        .push("SELECT run_id, status, seq, steps_json, actions_json FROM proj_runs WHERE ")
        .where_space()
        .push("status IN ('queued', 'running', 'waiting') ORDER BY run_id");
    let active_runs = exec
        .fetch_all(active_run_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(StoredActiveRunChildrenRow {
                run_id: row.get_str("run_id")?,
                status: row.get_str("status")?,
                seq: row.get_i64("seq")?,
                steps_json: row.get_str("steps_json")?,
                actions_json: row.get_str("actions_json")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut active_run_actions_q = exec.sql();
    active_run_actions_q
        .push("SELECT ")
        .push(crate::store::read::ACTION_COLUMNS)
        .push(" FROM proj_run_actions WHERE ")
        .where_space()
        .push("run_id IN (SELECT run_id FROM proj_runs WHERE ")
        .where_space()
        .push(
            "status IN ('queued', 'running', 'waiting')) \
             ORDER BY run_id ASC, step ASC, seq ASC, action_id ASC",
        );
    let active_run_actions = exec
        .fetch_all(active_run_actions_q)
        .await?
        .iter()
        .map(<crate::projection::ActionRow as crate::store::read::FromDbRow>::from_db_row)
        .collect::<Result<Vec<_>, _>>()?;

    let mut grants_q = exec.sql();
    grants_q
        .push("SELECT run_id, granted_entry_id FROM vault_requests WHERE ")
        .where_space()
        .push(
            "granted_persistent = 0 AND granted_entry_id IS NOT NULL \
             AND run_id IN (SELECT run_id FROM proj_runs WHERE ",
        )
        .where_space()
        .push(
            "status IN ('queued', 'running', 'waiting')) \
             ORDER BY run_id ASC, granted_entry_id ASC",
        );
    let vault_run_grants = exec
        .fetch_all(grants_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(StoredVaultRunGrantRow {
                run_id: row.get_str("run_id")?,
                entry_id: row.get_str("granted_entry_id")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut bots_q = exec.sql();
    bots_q
        .push(
            "SELECT bot_id, owner_id, access_json, manage_bots, name, description, \
             instructions, workspace_dir, computer_id, chat_id, created, full_access, \
             grants_json, read_grants_json, computer_access_json, thinking, model_id, \
             model_name, skills_json, mcps_json, picture_json, response_mode FROM bots",
        )
        .where_space_only()
        .push(" ORDER BY bot_id ASC");
    let bots = exec
        .fetch_all(bots_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(BotRow {
                bot_id: row.get_str("bot_id")?,
                owner_id: row.get_str("owner_id")?,
                access_json: row.get_str("access_json")?,
                manage_bots: row.get_int("manage_bots")?,
                name: row.get_str("name")?,
                description: row.get_opt_str("description")?,
                instructions: row.get_opt_str("instructions")?,
                workspace_dir: row.get_opt_str("workspace_dir")?,
                computer_id: row.get_str("computer_id")?,
                chat_id: row.get_str("chat_id")?,
                created: row.get_i64("created")?,
                full_access: row.get_int("full_access")?,
                grants_json: row.get_str("grants_json")?,
                read_grants_json: row.get_str("read_grants_json")?,
                computer_access_json: row.get_str("computer_access_json")?,
                thinking: row.get_opt_str("thinking")?,
                model_id: row.get_opt_str("model_id")?,
                model_name: row.get_opt_str("model_name")?,
                skills_json: row.get_str("skills_json")?,
                mcps_json: row.get_str("mcps_json")?,
                picture_json: row.get_opt_str("picture_json")?,
                response_mode: row.get_str("response_mode")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut computers_q = exec.sql();
    computers_q
        .push(
            "SELECT computer_id, owner_id, kind, workspace, name, sharing, is_space, \
             ssh_json, execution_policy, screen_geometry FROM computers",
        )
        .where_space_only()
        .push(" ORDER BY computer_id ASC");
    let computers = exec
        .fetch_all(computers_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ComputerRow {
                computer_id: row.get_str("computer_id")?,
                owner_id: row.get_str("owner_id")?,
                kind: row.get_str("kind")?,
                workspace: row.get_opt_str("workspace")?,
                name: row.get_str("name")?,
                sharing: row.get_str("sharing")?,
                is_space: row.get_int("is_space")?,
                ssh_json: row.get_opt_str("ssh_json")?,
                execution_policy: row.get_opt_str("execution_policy")?,
                screen_geometry: row.get_opt_str("screen_geometry")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut computer_grants_q = exec.sql();
    computer_grants_q
        .push("SELECT computer_id, bot_id FROM computer_grants")
        .where_space_only()
        .push(" ORDER BY computer_id ASC, bot_id ASC");
    let computer_grants = exec
        .fetch_all(computer_grants_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ComputerGrantRow {
                computer_id: row.get_str("computer_id")?,
                bot_id: row.get_str("bot_id")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut chats_q = exec.sql();
    chats_q
        .push(
            "SELECT chat_id, owner_id, bot_id, status, active_run_id, plan_json, \
             waiting_json, failed FROM chats",
        )
        .where_space_only()
        .push(" ORDER BY chat_id ASC");
    let chats = exec
        .fetch_all(chats_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ChatRow {
                chat_id: row.get_str("chat_id")?,
                owner_id: row.get_str("owner_id")?,
                bot_id: row.get_str("bot_id")?,
                status: row.get_str("status")?,
                active_run_id: row.get_opt_str("active_run_id")?,
                plan_json: row.get_opt_str("plan_json")?,
                waiting_json: row.get_opt_str("waiting_json")?,
                failed: row.get_int("failed")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut groups_q = exec.sql();
    groups_q
        .push(
            "SELECT group_id, owner_id, name, description, created, everyone_role, status, \
             active_runs_json, deleted_bots_json, board_id, canvas_json, failed FROM groups",
        )
        .where_space_only()
        .push(" ORDER BY group_id ASC");
    let groups = exec
        .fetch_all(groups_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(GroupRow {
                group_id: row.get_str("group_id")?,
                owner_id: row.get_str("owner_id")?,
                name: row.get_str("name")?,
                description: row.get_opt_str("description")?,
                created: row.get_i64("created")?,
                everyone_role: row.get_opt_str("everyone_role")?,
                status: row.get_str("status")?,
                active_runs_json: row.get_str("active_runs_json")?,
                deleted_bots_json: row.get_str("deleted_bots_json")?,
                board_id: row.get_opt_str("board_id")?,
                canvas_json: row.get_opt_str("canvas_json")?,
                failed: row.get_int("failed")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut group_members_q = exec.sql();
    group_members_q
        .push(
            "SELECT group_id, member_kind, member_id, role, added_by, subscription, ordinal \
             FROM group_members",
        )
        .where_space_only()
        .push(" ORDER BY group_id ASC, ordinal ASC, member_kind ASC, member_id ASC");
    let group_members = exec
        .fetch_all(group_members_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(GroupMemberRow {
                group_id: row.get_str("group_id")?,
                member_kind: row.get_str("member_kind")?,
                member_id: row.get_str("member_id")?,
                role: row.get_str("role")?,
                added_by: row.get_opt_str("added_by")?,
                subscription: row.get_opt_str("subscription")?,
                ordinal: row.get_int("ordinal")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut boards_q = exec.sql();
    boards_q
        .push(
            "SELECT board_id, owner_id, name, description, claimants_json, tags_json, created, \
             standalone, everyone_role, archived, canvas_json, deleted_bots_json, failed \
             FROM boards",
        )
        .where_space_only()
        .push(" ORDER BY board_id ASC");
    let boards = exec
        .fetch_all(boards_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(BoardRow {
                board_id: row.get_str("board_id")?,
                owner_id: row.get_str("owner_id")?,
                name: row.get_str("name")?,
                description: row.get_opt_str("description")?,
                claimants_json: row.get_str("claimants_json")?,
                tags_json: row.get_str("tags_json")?,
                created: row.get_i64("created")?,
                standalone: row.get_int("standalone")?,
                everyone_role: row.get_opt_str("everyone_role")?,
                archived: row.get_int("archived")?,
                canvas_json: row.get_opt_str("canvas_json")?,
                deleted_bots_json: row.get_str("deleted_bots_json")?,
                failed: row.get_int("failed")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut board_grants_q = exec.sql();
    board_grants_q
        .push(
            "SELECT board_id, principal_kind, principal_id, role, added_by, subscription, ordinal \
             FROM board_grants",
        )
        .where_space_only()
        .push(" ORDER BY board_id ASC, ordinal ASC, principal_kind ASC, principal_id ASC");
    let board_grants = exec
        .fetch_all(board_grants_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(BoardGrantRow {
                board_id: row.get_str("board_id")?,
                principal_kind: row.get_str("principal_kind")?,
                principal_id: row.get_str("principal_id")?,
                role: row.get_str("role")?,
                added_by: row.get_opt_str("added_by")?,
                subscription: row.get_opt_str("subscription")?,
                ordinal: row.get_int("ordinal")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut standing_works_q = exec.sql();
    standing_works_q
        .push(
            "SELECT work_id, bot_id, conversation_id, creator_id, name, trigger_json, prompt, \
             prompt_author_id, time_zone, paused, done, next_due, failures, seq, \
             trigger_generation, last_failed_run_id, fingerprint FROM standing_works",
        )
        .where_space_only()
        .push(" ORDER BY work_id ASC");
    let standing_works = exec
        .fetch_all(standing_works_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(StandingWorkRow {
                work_id: row.get_str("work_id")?,
                bot_id: row.get_str("bot_id")?,
                conversation_id: row.get_str("conversation_id")?,
                creator_id: row.get_str("creator_id")?,
                name: row.get_str("name")?,
                trigger_json: row.get_str("trigger_json")?,
                prompt: row.get_str("prompt")?,
                prompt_author_id: row.get_opt_str("prompt_author_id")?,
                time_zone: row.get_str("time_zone")?,
                paused: row.get_int("paused")?,
                done: row.get_int("done")?,
                next_due: row.get_opt_i64("next_due")?,
                failures: row.get_int("failures")?,
                seq: row.get_i64("seq")?,
                trigger_generation: row.get_i64("trigger_generation")?,
                last_failed_run_id: row.get_opt_str("last_failed_run_id")?,
                fingerprint: row.get_opt_str("fingerprint")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    Ok(HotProjectionRows {
        active_runs,
        active_run_actions,
        vault_run_grants,
        bots,
        computers,
        computer_grants,
        chats,
        groups,
        group_members,
        boards,
        board_grants,
        standing_works,
    })
}

/// Reads the cursor, O(1) event-bound checks, trust markers, and required Hot
/// DTO rows inside the caller's consistent read snapshot.
///
/// Bad markers take the cheap rebuild (or fail-closed pruned) path without
/// loading entity or Hot projection tables.
pub async fn read_projection_metadata(
    exec: &mut DbExec<'_>,
) -> Result<ProjectionMetadata, StoreError> {
    let last_seq = auxiliary::read_last_seq(exec).await?;

    let mut marker_q = exec.sql();
    marker_q
        .push("SELECT key, value FROM meta WHERE ")
        .where_space()
        .push(
            "key IN ('projection_seq', 'hot_state_manifest_version', \
             'max_authority_kind_version', 'floor_seq', 'rebuild_cursor')",
        );
    let mut projection_seq = None;
    let mut manifest_version = None;
    let mut max_authority_kind_version = None;
    let mut floor_seq = Seq::ZERO;
    let mut rebuild_cursor = None;
    for row in exec.fetch_all(marker_q).await? {
        let key = row.get_str("key")?;
        let value = row.get_str("value")?;
        match key.as_str() {
            "projection_seq" => projection_seq = Some(value),
            "hot_state_manifest_version" => manifest_version = Some(value),
            "max_authority_kind_version" => max_authority_kind_version = Some(value),
            "floor_seq" => floor_seq = parse_meta_seq(&value, "floor_seq")?,
            "rebuild_cursor" => rebuild_cursor = Some(parse_meta_seq(&value, "rebuild_cursor")?),
            _ => unreachable!("marker query returned an unknown key"),
        }
    }

    verify_event_bounds_fast(exec, last_seq, floor_seq).await?;

    // Probe the catalog before reading projection tables so a legacy database
    // predating the schema 38 additive tables reports untrusted metadata rather
    // than a SQL error; the cursor and event-bound checks above stay authoritative.
    let mut tables_q = exec.sql();
    if exec.dialect().is_postgres() {
        tables_q.push(
            "SELECT c.relname::text \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
               AND c.relkind IN ('r', 'p', 'v', 'f') \
               AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                    OR pg_catalog.has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') \
                    OR pg_catalog.has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE, REFERENCES'))",
        );
    } else {
        tables_q.push("SELECT name FROM sqlite_master WHERE type = 'table'");
    }
    let tables: HashSet<String> = exec
        .fetch_all(tables_q)
        .await?
        .into_iter()
        .map(|row| row.col_str(0))
        .collect::<Result<HashSet<String>, sqlx::Error>>()?;
    if let Some(missing) = ProjectionTable::missing_core(|name| tables.contains(name)) {
        return Err(corrupt(format!(
            "the projection table {missing} is missing; this Space must be restored or rebuilt"
        )));
    }
    let additive_projections_present = tables.contains("proj_file_scopes");

    let mut metadata = ProjectionMetadata {
        last_seq,
        floor_seq,
        rebuild_cursor,
        projection_seq,
        manifest_version,
        max_authority_kind_version,
        additive_projections_present,
        entities: None,
        hot_projections: None,
        has_projection_rows: None,
    };

    if metadata.needs_cache_validation(crate::schema::build_schema_version()) {
        metadata.entities = Some(load_stored_entities(exec).await?);
    }

    if metadata.needs_hot_projections(crate::schema::build_schema_version()) {
        metadata.hot_projections = Some(load_hot_projection_rows(exec).await?);
    }

    if metadata.needs_projection_presence() {
        let mut has_projection_rows = false;
        for table in ProjectionTable::ALL {
            if !tables.contains(table.name()) {
                continue;
            }
            let mut q = exec.sql();
            q.push("SELECT EXISTS(SELECT 1 FROM ")
                .push(table.name())
                .where_space_only()
                .push(")");
            has_projection_rows |= exec.fetch_bool(q).await?;
        }
        if !exec.dialect().is_postgres() {
            let mut fts_q = exec.sql();
            fts_q.push("SELECT EXISTS(SELECT 1 FROM proj_messages_fts)");
            has_projection_rows |= exec.fetch_bool(fts_q).await?;
        }
        metadata.has_projection_rows = Some(has_projection_rows);
    }

    Ok(metadata)
}

/// Deletes at most `limit` rows from one projection or entity table for the
/// current Space inside an active write transaction.
pub async fn delete_projection_table_batch(
    exec: &mut DbExec<'_>,
    table: &'static str,
    limit: i64,
) -> Result<u64, StoreError> {
    let mut q = exec.sql();
    if exec.dialect().is_postgres() {
        q.push("DELETE FROM ")
            .push(table)
            .push(" WHERE ")
            .where_space()
            .push("ctid IN (SELECT ctid FROM ")
            .push(table)
            .where_space_only()
            .push(" LIMIT ")
            .bind(limit)
            .push(")");
    } else {
        q.push("DELETE FROM ")
            .push(table)
            .push(" WHERE rowid IN (SELECT rowid FROM ")
            .push(table)
            .push(" LIMIT ")
            .bind(limit)
            .push(")");
    }
    exec.execute(q).await.map_err(StoreError::from)
}

/// Hydrates Hot [`State`] and [`WakeupState`] from `space_entities` and the
/// canonical Hot projection tables at `expected_seq` inside the caller's read
/// snapshot. Returns `Ok(None)` when the persisted checkpoint cannot be
/// validated cleanly so an unpruned rebuild can fall back to seq0.
pub async fn hydrate_resume_state(
    exec: &mut DbExec<'_>,
    expected_seq: Seq,
) -> Result<Option<(State, WakeupState)>, StoreError> {
    let entities = load_stored_entities(exec).await?;
    let hot = load_hot_projection_rows(exec).await?;
    let Ok(state) =
        neha_record::entities::hydrate_hot_state_checked(&entities, &hot, Some(expected_seq))
    else {
        return Ok(None);
    };
    let wakeup_request = neha_record::store::read::WakeupHydrationRequest::from_hot_state(&state);
    let wakeup_data = reads::read_wakeup_hydration(exec, wakeup_request).await?;
    let Ok(wakeup) = WakeupState::from_hot_and_projections(&state, &wakeup_data) else {
        return Ok(None);
    };
    Ok(Some((state, wakeup)))
}

/// Deletes at most `limit` rows from SQLite's `proj_messages_fts` virtual table
/// inside an active write transaction.
pub async fn delete_sqlite_fts_batch(exec: &mut DbExec<'_>, limit: i64) -> Result<u64, StoreError> {
    let Some(conn) = exec.sqlite_conn_mut() else {
        return Ok(0);
    };
    let result = sqlx::query(
        "DELETE FROM proj_messages_fts WHERE rowid IN (SELECT rowid FROM proj_messages_fts LIMIT ?)",
    )
    .bind(limit)
    .execute(conn)
    .await?;
    Ok(result.rows_affected())
}

/// Writes one replayed rebuild batch's entity and projection mutations inside
/// the active write transaction.
pub async fn write_rebuild_batch(
    exec: &mut DbExec<'_>,
    plan: &CommitPlan,
) -> Result<(), StoreError> {
    write_entities(exec, plan.entity_mutations()).await?;
    writer::write_projections(exec, plan.projection_mutations()).await?;
    Ok(())
}

/// Writes the initial `space_settings` entity when no events were applied,
/// stamps the projection trust marker at `last_seq`, and clears any resumable
/// `rebuild_cursor`.
pub async fn finalize_rebuild_in_tx(
    exec: &mut DbExec<'_>,
    state: &State,
    applied_seq: Seq,
    last_seq: Seq,
) -> Result<(), StoreError> {
    if applied_seq == Seq::ZERO {
        let settings = EntityMaterializer::initial_settings(state)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        write_entities(exec, &[settings]).await?;
    }
    writer::write_marker(exec, last_seq).await?;
    auxiliary::clear_rebuild_cursor(exec).await?;
    Ok(())
}

/// Rebuilds every entity and projection table from seq0 inside the caller's
/// single active write transaction (used by offline migration and single-tx
/// rebuild paths). Refuses when `meta.floor_seq > 0`.
#[cfg(feature = "postgres")]
pub async fn rebuild_projections_in_tx(
    exec: &mut DbExec<'_>,
    omit_run_actions_json: bool,
    dual_write: DualWriteOptions,
) -> Result<(State, Seq), StoreError> {
    let floor_seq = auxiliary::read_floor_seq(exec).await?;
    if floor_seq > Seq::ZERO {
        return Err(corrupt(format!(
            "cannot rebuild projections from seq0 after event pruning (floor_seq={})",
            floor_seq.as_i64()
        )));
    }
    writer::reset_projections(exec).await?;
    let last = auxiliary::read_last_seq_for_update(exec).await?;
    let mut state = State::default();
    let mut wakeup = WakeupState::from_state(&state).map_err(StoreError::Corrupt)?;
    let mut cursor = Seq::ZERO;
    let mut applied_seq = Seq::ZERO;
    while cursor < last {
        let page = reads::read_raw_events_from(exec, cursor, REBUILD_PAGE_SIZE).await?;
        if page.next <= cursor {
            return Err(corrupt("projection replay made no progress"));
        }
        let next_cursor = page.next;
        let events = page.into_events_until(cursor, last)?;
        cursor = next_cursor;
        if events.is_empty() {
            continue;
        }
        let next_applied = events.last().expect("nonempty event page").seq;
        let preload_req =
            neha_record::store::preload::PreloadRequest::for_events(&state, applied_seq, &events);
        let preload = reads::read_preload_unchecked(exec, preload_req).await?;
        let plan = CommitPlan::build_replay_with_options(
            &state,
            applied_seq,
            events,
            &wakeup,
            Timestamp::now(),
            Some(preload),
            omit_run_actions_json,
            dual_write,
        )
        .map_err(|error| StoreError::Corrupt(format!("projection replay failed: {error}")))?;
        write_rebuild_batch(exec, &plan).await?;
        plan.apply(applied_seq, &mut state, &mut wakeup)
            .map_err(|error| StoreError::FatalProjection(error.to_string()))?;
        state.evict_cold_history();
        applied_seq = next_applied;
    }
    if cursor != last {
        return Err(corrupt(format!(
            "projection replay ended at {cursor:?}, expected last_seq {last:?}"
        )));
    }
    finalize_rebuild_in_tx(exec, &state, applied_seq, last).await?;
    if dual_write.large_collections {
        write_v50_tables_seq(exec, last).await?;
    }
    if dual_write.core_entities {
        write_v51_tables_seq(exec, last).await?;
    }
    Ok((state, last))
}

/// Stamps `meta('v50_tables_seq') = seq` inside the caller's write transaction
/// during a PostgreSQL schema 49 -> 50/51 rolling upgrade so open-time failover
/// reconciliation detects any writes made by a schema 49 Pod.
#[cfg(feature = "postgres")]
pub async fn write_v50_tables_seq(exec: &mut DbExec<'_>, seq: Seq) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("meta")
        .col("key", "v50_tables_seq")
        .col("value", seq.as_i64().to_string())
        .finish()
        .on_conflict(&["key"])
        .push(" DO UPDATE SET value = excluded.value");
    exec.execute(q).await?;
    Ok(())
}

/// Stamps `meta('v51_tables_seq') = seq` inside the caller's write transaction
/// during a PostgreSQL schema 49/50 -> 51 rolling upgrade so open-time failover
/// reconciliation detects any writes made by an N-1 (schema 50) or N-2 (schema 49) Pod.
#[cfg(feature = "postgres")]
pub async fn write_v51_tables_seq(exec: &mut DbExec<'_>, seq: Seq) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("meta")
        .col("key", "v51_tables_seq")
        .col("value", seq.as_i64().to_string())
        .finish()
        .on_conflict(&["key"])
        .push(" DO UPDATE SET value = excluded.value");
    exec.execute(q).await?;
    Ok(())
}
