//! One-time reconciliation of retained Memory events at the schema 76 boundary.

use std::collections::{BTreeSet, HashSet};

use neha::record::EventKind;

use super::{MemoryTombstoneBackfill, MemoryTombstoneRow, ProjectionMutation, writer};
use crate::db::{DbExec, batch_chunks};
use crate::store::{SqlError, rows::event_from_row};

/// Seed a pre-76 Space inside its upgrade transaction. PostgreSQL calls this
/// at contract, after the old writers have drained, never on a warm open.
pub async fn backfill_memory_tombstones(exec: &mut DbExec<'_>) -> Result<(), SqlError> {
    let mut replay = MemoryTombstoneBackfill::default();
    // A new writer on an expanded database may already have observed a
    // deletion whose addition is no longer in the retained event stream.
    let mut existing = exec.sql();
    existing
        .push(
            "SELECT bot_id, scope, scope_id, acting_user_id, match_hash, text, removed_seq \
                   FROM memory_tombstones",
        )
        .where_space_only();
    for row in exec.fetch_all(existing).await? {
        replay.seed(MemoryTombstoneRow {
            bot_id: row.get_str("bot_id")?,
            scope: row.get_str("scope")?,
            scope_id: row.get_str("scope_id")?,
            acting_user_id: row.get_str("acting_user_id")?,
            match_hash: row.get_str("match_hash")?,
            text: row.get_str("text")?,
            removed_seq: row.get_i64("removed_seq")?,
        });
    }
    let rows = replay_memory_tombstones(exec, replay).await?;
    let mut clear = exec.sql();
    clear
        .push("DELETE FROM memory_tombstones")
        .where_space_only();
    exec.execute(clear).await?;
    let mutations: Vec<_> = rows
        .into_iter()
        .map(|row| ProjectionMutation::MemoryTombstoneUpsert(Box::new(row)))
        .collect();
    writer::write_projections(exec, &mutations).await
}

/// Resolve deletion intent from retained events, in primary-key order. The
/// offline migrator uses the same projection to checksum a pre-76 source.
pub async fn replay_memory_tombstones(
    exec: &mut DbExec<'_>,
    mut replay: MemoryTombstoneBackfill,
) -> Result<Vec<MemoryTombstoneRow>, SqlError> {
    let kinds: Vec<_> = [
        EventKind::MemoryAdded,
        EventKind::MemoryRemoved,
        EventKind::BotDeleted,
        EventKind::UserRemoved,
        EventKind::GroupDeleted,
        EventKind::BoardDeleted,
    ]
    .into_iter()
    .flat_map(EventKind::wire_names)
    .copied()
    .collect();
    let mut cursor = 0_i64;
    loop {
        let mut q = exec.sql();
        q.push("SELECT seq, kind, class, version, at, author, acting, command, data FROM events WHERE ")
            .where_space().push("kind ").in_strings(&kinds)
            .push(" AND seq > ").bind(cursor).push(" ORDER BY seq LIMIT 500");
        let batch = exec.fetch_all(q).await?;
        if batch.is_empty() {
            break;
        }
        for row in batch {
            cursor = row.get_i64("seq")?;
            if let Some(event) = event_from_row(&row)? {
                replay
                    .apply(&event)
                    .map_err(|err| SqlError::Corrupt(err.to_string()))?;
            }
        }
    }
    let mut rows = replay.into_rows();
    if rows.is_empty() {
        return Ok(rows);
    }

    // When projections are populated, drop tombstones whose Bot, acting User,
    // or scope Conversation was cascade-deleted (for example, a solo Group or
    // Board retired by `UserRemoved`, which emits no standalone `GroupDeleted`
    // or `BoardDeleted` event). Unprojected raw-event fixtures have no
    // `meta.projection_seq` and keep their replayed rows untouched.
    let mut meta_q = exec.sql();
    meta_q
        .push("SELECT value FROM meta WHERE ")
        .where_space()
        .push("key = 'projection_seq'");
    let projection_seq = match exec.fetch_optional(meta_q).await? {
        Some(row) => row.get_str("value")?.parse::<i64>().ok(),
        None => None,
    };
    if let Some(projection_seq) = projection_seq {
        let mut bot_ids = BTreeSet::new();
        let mut user_ids = BTreeSet::new();
        let mut chat_ids = BTreeSet::new();
        let mut group_ids = BTreeSet::new();
        let mut board_ids = BTreeSet::new();
        for row in &rows {
            if row.removed_seq > projection_seq {
                continue;
            }
            bot_ids.insert(row.bot_id.clone());
            if !row.acting_user_id.is_empty() {
                user_ids.insert(row.acting_user_id.clone());
            }
            match row.scope.as_str() {
                "user" => {
                    chat_ids.insert(row.scope_id.clone());
                }
                "group" => {
                    group_ids.insert(row.scope_id.clone());
                }
                "board" => {
                    board_ids.insert(row.scope_id.clone());
                }
                _ => {}
            }
        }
        let bot_ids: Vec<String> = bot_ids.into_iter().collect();
        let user_ids: Vec<String> = user_ids.into_iter().collect();
        let chat_ids: Vec<String> = chat_ids.into_iter().collect();
        let group_ids: Vec<String> = group_ids.into_iter().collect();
        let board_ids: Vec<String> = board_ids.into_iter().collect();

        let live_bots = live_ids(exec, "bots", "bot_id", &bot_ids).await?;
        let live_users = live_ids(exec, "space_users", "user_id", &user_ids).await?;
        let live_chats = live_ids(exec, "chats", "chat_id", &chat_ids).await?;
        let live_groups = live_ids(exec, "groups", "group_id", &group_ids).await?;
        let live_boards = live_ids(exec, "boards", "board_id", &board_ids).await?;

        rows.retain(|row| {
            if row.removed_seq > projection_seq {
                return true;
            }
            if !live_bots.contains(&row.bot_id) {
                return false;
            }
            if !row.acting_user_id.is_empty() && !live_users.contains(&row.acting_user_id) {
                return false;
            }
            match row.scope.as_str() {
                "owner" => true,
                "user" => live_chats.contains(&row.scope_id),
                "group" => live_groups.contains(&row.scope_id),
                "board" => live_boards.contains(&row.scope_id),
                _ => false,
            }
        });
    }
    Ok(rows)
}

async fn live_ids(
    exec: &mut DbExec<'_>,
    table: &'static str,
    column: &'static str,
    ids: &[String],
) -> Result<HashSet<String>, SqlError> {
    let mut found = HashSet::new();
    if ids.is_empty() {
        return Ok(found);
    }
    for chunk in batch_chunks(exec.dialect(), ids) {
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(column)
            .push(" FROM ")
            .push(table)
            .push(" WHERE ")
            .where_space()
            .push(column)
            .push(" ")
            .in_strings(chunk);
        for row in exec.fetch_all(q).await? {
            found.insert(row.get_str(column)?);
        }
    }
    Ok(found)
}
