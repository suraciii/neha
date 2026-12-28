//! One-time reconciliation of retained Memory events at the schema 76 boundary.

use neha::record::EventKind;

use super::{MemoryTombstoneBackfill, MemoryTombstoneRow, ProjectionMutation, writer};
use crate::db::DbExec;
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
    Ok(replay.into_rows())
}
