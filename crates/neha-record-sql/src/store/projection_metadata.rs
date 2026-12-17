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
use crate::entities::{EntityMaterializer, write_entities};
use crate::projection::{
    HotProjectionRows, HydratedProjectionTrust, ProjectionMetadata, ProjectionTable,
    StoredActiveRunChildrenRow, StoredApprovalRow, StoredEntityRow, StoredPageAclRow,
    StoredTaskRow, writer,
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

/// Loads all `space_entities` rows inside the caller's read snapshot.
pub async fn load_stored_entities(
    exec: &mut DbExec<'_>,
) -> Result<Vec<StoredEntityRow>, StoreError> {
    let mut entity_q = exec.sql();
    entity_q
        .push(
            "SELECT kind, entity_id, dto_version, data_json, updated_seq \
             FROM space_entities",
        )
        .where_space_only()
        .push(" ORDER BY kind, entity_id");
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

/// Loads the four Hot projection collections (`proj_tasks`, `proj_pages`,
/// retained `proj_approvals`, active `proj_runs`) inside the caller's read
/// snapshot.
pub async fn load_hot_projection_rows(
    exec: &mut DbExec<'_>,
) -> Result<HotProjectionRows, StoreError> {
    let mut task_q = exec.sql();
    task_q
        .push(
            "SELECT task_id, group_id, root_message_id, thread_id, owner_id, assignee_id, \
                    state, active_run_id, claimed_by_id, created, changed_seq, tags_json, needs_json \
             FROM proj_tasks",
        )
        .where_space_only()
        .push(" ORDER BY task_id");
    let tasks = exec
        .fetch_all(task_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(StoredTaskRow {
                task_id: row.get_str("task_id")?,
                group_id: row.get_str("group_id")?,
                root_message_id: row.get_str("root_message_id")?,
                thread_id: row.get_str("thread_id")?,
                owner_id: row.get_str("owner_id")?,
                assignee_id: row.get_opt_str("assignee_id")?,
                state: row.get_str("state")?,
                active_run_id: row.get_opt_str("active_run_id")?,
                claimed_by_id: row.get_opt_str("claimed_by_id")?,
                created: row.get_i64("created")?,
                changed_seq: row.get_i64("changed_seq")?,
                tags_json: row.get_str("tags_json")?,
                needs_json: row.get_str("needs_json")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut page_q = exec.sql();
    page_q
        .push(
            "SELECT page_id, owner_id, access, chat_id, bot_id, read_only, seq \
             FROM proj_pages",
        )
        .where_space_only()
        .push(" ORDER BY page_id");
    let pages = exec
        .fetch_all(page_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(StoredPageAclRow {
                page_id: row.get_str("page_id")?,
                owner_id: row.get_str("owner_id")?,
                access: row.get_str("access")?,
                chat_id: row.get_str("chat_id")?,
                bot_id: row.get_str("bot_id")?,
                read_only: row.get_int("read_only")?,
                seq: row.get_i64("seq")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut approval_q = exec.sql();
    approval_q
        .push(
            "SELECT approval_id, run_id, decided, expired, seq, card_json \
             FROM proj_approvals WHERE ",
        )
        .where_space()
        .push(
            "((decided IS NULL AND expired = 0) \
              OR run_id IN (SELECT run_id FROM proj_runs WHERE ",
        )
        .where_space()
        .push("status IN ('queued', 'running', 'waiting'))) ORDER BY seq ASC, approval_id ASC");
    let approvals = exec
        .fetch_all(approval_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(StoredApprovalRow {
                approval_id: row.get_str("approval_id")?,
                run_id: row.get_str("run_id")?,
                decided: row.get_opt_int("decided")?,
                expired: row.get_int("expired")?,
                seq: row.get_i64("seq")?,
                card_json: row.get_str("card_json")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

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

    Ok(HotProjectionRows {
        tasks,
        pages,
        approvals,
        active_runs,
        active_run_actions,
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
    let additive_projections_present =
        tables.contains("proj_file_scopes") && tables.contains("proj_message_cursors");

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
/// four Hot projection tables at `expected_seq` inside the caller's read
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
    Ok((state, last))
}
