//! One-time reconciliation of retained `RunSteered` events at the schema 77
//! boundary.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use neha::record::{EventData, EventKind};

use super::{ProjectionMutation, RunSteerRow, writer};
use crate::db::{DbExec, batch_chunks};
use crate::store::{SqlError, rows::event_from_row};

/// Seeds `run_steers` rows from the retained `RunSteered` events.
///
/// A pre-77 Space has no `run_steers` table, yet its N-1 writer kept recording
/// `RunSteered` events. This replays those events inside the schema-upgrade
/// transaction and replaces the table with one row per `(run, message)`
/// carrying the steering event's sequence.
///
/// Existing rows are seeded first so a rolling upgrade never loses a fact whose
/// event was already pruned. When the projection is populated, rows whose Run
/// no longer exists in `runs` are left out, matching the live cascade that
/// removes a deleted Bot's or removed User's Run steer facts.
///
/// SQLite calls this inside its schema-77 upgrade transaction; PostgreSQL
/// calls it at contract/offline, after the old writers have drained and while
/// `min_reader_version` is still below schema 77. It is idempotent, so a
/// repeated contract or migration run recomputes the same rows.
pub async fn backfill_run_steers(exec: &mut DbExec<'_>) -> Result<(), SqlError> {
    let mut existing = exec.sql();
    existing
        .push("SELECT run_id, message_id, seq FROM run_steers")
        .where_space_only();
    let mut seeded = Vec::new();
    for row in exec.fetch_all(existing).await? {
        seeded.push(RunSteerRow {
            run_id: row.get_str("run_id")?,
            message_id: row.get_str("message_id")?,
            seq: row.get_i64("seq")?,
        });
    }
    let rows = replay_run_steers(exec, seeded).await?;
    let mut clear = exec.sql();
    clear.push("DELETE FROM run_steers").where_space_only();
    exec.execute(clear).await?;
    let mutations: Vec<_> = rows
        .into_iter()
        .map(|row| ProjectionMutation::RunSteerUpsert(Box::new(row)))
        .collect();
    writer::write_projections(exec, &mutations).await
}

/// Rebuilds the final `run_steers` rows of one event stream, seeded with rows
/// already stored. The offline migrator uses the same projection to checksum
/// a pre-77 source that has no `run_steers` table.
pub async fn replay_run_steers(
    exec: &mut DbExec<'_>,
    seeded: Vec<RunSteerRow>,
) -> Result<Vec<RunSteerRow>, SqlError> {
    let mut rows: BTreeMap<(String, String), i64> = BTreeMap::new();
    for row in seeded {
        rows.insert((row.run_id, row.message_id), row.seq);
    }
    let kinds: Vec<_> = EventKind::RunSteered.wire_names().to_vec();
    let mut cursor = 0_i64;
    loop {
        let mut q = exec.sql();
        q.push(
            "SELECT seq, kind, class, version, at, author, acting, command, data FROM events WHERE ",
        )
        .where_space()
        .push("kind ")
        .in_strings(&kinds)
        .push(" AND seq > ")
        .bind(cursor)
        .push(" ORDER BY seq LIMIT 500");
        let batch = exec.fetch_all(q).await?;
        if batch.is_empty() {
            break;
        }
        for row in batch {
            cursor = row.get_i64("seq")?;
            let Some(event) = event_from_row(&row)? else {
                continue;
            };
            match event.kind.decode(&event.data) {
                Ok(EventData::RunSteered(steered)) => {
                    rows.entry((steered.run.to_string(), steered.message.to_string()))
                        .or_insert(event.seq.as_i64());
                }
                Ok(_) => unreachable!("only RunSteered events are scanned"),
                Err(error) => return Err(SqlError::Corrupt(error.to_string())),
            }
        }
    }

    if projection_marker(exec).await?.is_some() {
        let run_ids: Vec<String> = rows
            .keys()
            .map(|(run_id, _)| run_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let live_runs = live_ids(exec, "runs", "run_id", &run_ids).await?;
        rows.retain(|(run_id, _), _| live_runs.contains(run_id));
    }
    Ok(rows
        .into_iter()
        .map(|((run_id, message_id), seq)| RunSteerRow {
            run_id,
            message_id,
            seq,
        })
        .collect())
}

async fn projection_marker(exec: &mut DbExec<'_>) -> Result<Option<i64>, SqlError> {
    let mut meta_q = exec.sql();
    meta_q
        .push("SELECT value FROM meta WHERE ")
        .where_space()
        .push("key = 'projection_seq'");
    Ok(match exec.fetch_optional(meta_q).await? {
        Some(row) => row.get_str("value")?.parse::<i64>().ok(),
        None => None,
    })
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
