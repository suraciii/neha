//! Unified SQLite + PostgreSQL storage for Hosted Computer Workspace
//! archives.

use neha::id::Id;
use neha::time::Timestamp;

use crate::db::{DbExec, DbRow};
use neha_record::config::WorkspaceArchivePolicy;

use super::sql_error::SqlError as StoreError;
pub use neha_record::store::archive::*;

/// The portable column list of `computer_workspace_archives`.
const COLUMNS: &str = "computer_id, state, last_awake_at, unassigned_since, \
    archive_generation, object_key, sha256, bytes, multipart_upload_id, updated_at";

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

fn required_id(text: String) -> Result<Id, StoreError> {
    text.parse().map_err(|_| corrupt("id is not a UUID"))
}

fn workspace_archive_from_row(row: &DbRow) -> Result<WorkspaceArchiveRow, StoreError> {
    Ok(WorkspaceArchiveRow {
        computer_id: required_id(row.get_str("computer_id")?)?,
        state: row.get_str("state")?.parse()?,
        last_awake_at: row.get_i64("last_awake_at")?,
        unassigned_since: row.get_opt_i64("unassigned_since")?,
        archive_generation: row.get_i64("archive_generation")?,
        object_key: row.get_opt_str("object_key")?,
        sha256: row.get_opt_str("sha256")?,
        bytes: row.get_opt_i64("bytes")?,
        multipart_upload_id: row.get_opt_str("multipart_upload_id")?,
        updated_at: row.get_i64("updated_at")?,
    })
}

/// Returns whether `policy` enables new Workspace archive tracking writes.
///
/// Both SQL backends call this before touching their database, so a
/// deployment with archiving disabled (`idle_days == 0` or always-on) runs no
/// archive tracking I/O at all.
pub(super) fn tracking_active(policy: WorkspaceArchivePolicy) -> bool {
    policy.is_active()
}

/// Validates a pending Workspace archive object key before a backend writes.
///
/// Both SQL backends call this before opening a transaction, so an empty key
/// never touches an archive row.
pub(super) fn validate_object_key(object_key: &str) -> Result<(), StoreError> {
    if object_key.is_empty() {
        return Err(corrupt("a Workspace archive object key must not be empty"));
    }
    Ok(())
}

/// Validates a pending multipart upload id before a backend writes it.
pub(super) fn validate_upload_id(upload_id: &str) -> Result<(), StoreError> {
    if upload_id.is_empty() {
        return Err(corrupt(
            "a Workspace archive multipart upload id must not be empty",
        ));
    }
    Ok(())
}

/// Inserts or replaces one Workspace archive row.
///
/// The pair `(space_id, computer_id)` is the key in PostgreSQL and
/// `computer_id` alone is the key on SQLite. The caller owns the archive
/// invariants; the conditional state transitions below are the preferred path
/// for the archive and restore state machines.
pub async fn upsert_workspace_archive(
    exec: &mut DbExec<'_>,
    row: &WorkspaceArchiveRow,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("computer_workspace_archives")
        .col("computer_id", row.computer_id)
        .col("state", row.state.as_str())
        .col("last_awake_at", row.last_awake_at)
        .col("unassigned_since", row.unassigned_since)
        .col("archive_generation", row.archive_generation)
        .col("object_key", row.object_key.as_deref())
        .col("sha256", row.sha256.as_deref())
        .col("bytes", row.bytes)
        .col("multipart_upload_id", row.multipart_upload_id.as_deref())
        .col("updated_at", row.updated_at)
        .finish()
        .on_conflict(&["computer_id"])
        .push(
            " DO UPDATE SET \
             state = EXCLUDED.state, \
             last_awake_at = EXCLUDED.last_awake_at, \
             unassigned_since = EXCLUDED.unassigned_since, \
             archive_generation = EXCLUDED.archive_generation, \
             object_key = EXCLUDED.object_key, \
             sha256 = EXCLUDED.sha256, \
             bytes = EXCLUDED.bytes, \
             multipart_upload_id = EXCLUDED.multipart_upload_id, \
             updated_at = EXCLUDED.updated_at",
        );
    exec.execute(q).await?;
    Ok(())
}

/// Returns one Hosted Computer's archive row, when this Space records one.
pub async fn computer_workspace_archive(
    exec: &mut DbExec<'_>,
    computer: Id,
) -> Result<Option<WorkspaceArchiveRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS)
        .push(" FROM computer_workspace_archives WHERE ")
        .where_space()
        .push("computer_id = ")
        .bind(computer);
    let row = exec.fetch_optional(q).await?;
    row.as_ref().map(workspace_archive_from_row).transpose()
}

/// Returns every Workspace archive row this Space records.
pub async fn computer_workspace_archives(
    exec: &mut DbExec<'_>,
) -> Result<Vec<WorkspaceArchiveRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS)
        .push(" FROM computer_workspace_archives")
        .where_space_only()
        .push(" ORDER BY computer_id");
    let rows = exec.fetch_all(q).await?;
    rows.iter().map(workspace_archive_from_row).collect()
}

/// Records a wake or activity of one Hosted Computer.
///
/// Creates an `active` row when the Computer has none and otherwise refreshes
/// `last_awake_at`, clears `unassigned_since`, and advances `updated_at`
/// without changing the archive state or the archived object metadata. A
/// caller that wakes an `archived` Computer must transition that row through
/// the restore methods as well.
pub async fn record_workspace_awake(
    exec: &mut DbExec<'_>,
    computer: Id,
    now: i64,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("computer_workspace_archives")
        .col("computer_id", computer)
        .col("state", "active")
        .col("last_awake_at", now)
        .col("unassigned_since", None::<i64>)
        .col("updated_at", now)
        .finish()
        .on_conflict(&["computer_id"])
        .push(
            " DO UPDATE SET \
             last_awake_at = EXCLUDED.last_awake_at, \
             unassigned_since = NULL, \
             updated_at = EXCLUDED.updated_at",
        );
    exec.execute(q).await?;
    Ok(())
}

/// Records that the last Bot was removed from one Hosted Computer.
///
/// The first removal sets `unassigned_since`; a repeated removal keeps the
/// earliest instant. The insert path covers a Computer that never woke, whose
/// idle deadline then starts at the removal instant. The caller applies this
/// only to non-default Hosted Computers.
pub async fn record_computer_unassigned(
    exec: &mut DbExec<'_>,
    computer: Id,
    now: i64,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("computer_workspace_archives")
        .col("computer_id", computer)
        .col("state", "active")
        .col("last_awake_at", now)
        .col("unassigned_since", Some(now))
        .col("updated_at", now)
        .finish()
        .on_conflict(&["computer_id"])
        .push(
            " DO UPDATE SET \
             unassigned_since = COALESCE(computer_workspace_archives.unassigned_since, EXCLUDED.unassigned_since), \
             updated_at = EXCLUDED.updated_at",
        );
    exec.execute(q).await?;
    Ok(())
}

/// Clears `unassigned_since` when a Bot is assigned to one Hosted Computer.
pub async fn clear_computer_unassigned(
    exec: &mut DbExec<'_>,
    computer: Id,
    now: i64,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE computer_workspace_archives SET unassigned_since = NULL, updated_at = ")
        .bind(now)
        .push(" WHERE ")
        .where_space()
        .push("computer_id = ")
        .bind(computer);
    exec.execute(q).await?;
    Ok(())
}

/// Refreshes one existing row's activity time without touching anything else.
///
/// Atomically updates only `last_awake_at` and `updated_at`; `state`,
/// `archive_generation`, `object_key`/`sha256`/`bytes`, and `unassigned_since`
/// all stay as they are. That makes this safe to call concurrently with Bot
/// removal (`record_computer_unassigned`): a stop can never overwrite a newer
/// `unassigned_since` with a stale full-row snapshot. Returns `false` when the
/// Computer has no row; unlike the tracking writers this never creates one.
pub async fn record_workspace_activity(
    exec: &mut DbExec<'_>,
    computer: Id,
    now: i64,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push(
        "UPDATE computer_workspace_archives \
         SET last_awake_at = ",
    )
    .bind(now)
    .push(", updated_at = ")
    .bind(now)
    .push(" WHERE ")
    .where_space()
    .push("computer_id = ")
    .bind(computer);
    Ok(exec.execute(q).await? == 1)
}

/// Starts archiving one active Workspace.
///
/// Atomically moves `active -> archiving`, increments `archive_generation`,
/// persists the new generation's pending `object_key` (the caller's nonce
/// key), clears the previous generation's `sha256`/`bytes`, and returns the
/// new generation. The pending key is durable before any Job is created, so a
/// crash leaves the exact key the transfer was writing to and the sweep can
/// treat it as referenced. Returns `None` when the Computer has no active
/// row, so two archive attempts can never share a generation or an object key.
pub async fn begin_workspace_archive(
    exec: &mut DbExec<'_>,
    computer: Id,
    now: i64,
    object_key: &str,
) -> Result<Option<i64>, StoreError> {
    let mut q = exec.sql();
    q.push(
        "UPDATE computer_workspace_archives \
         SET state = 'archiving', archive_generation = archive_generation + 1, \
             object_key = ",
    )
    .bind(object_key)
    .push(", sha256 = NULL, bytes = NULL, multipart_upload_id = NULL, updated_at = ")
    .bind(now)
    .push(" WHERE ")
    .where_space()
    .push("computer_id = ")
    .bind(computer)
    .push(" AND state = 'active' RETURNING archive_generation");
    let row = exec.fetch_optional(q).await?;
    let generation = row
        .map(|row| row.get_i64("archive_generation"))
        .transpose()?;
    Ok(generation)
}

/// Persists the in-flight multipart upload id for one pending archive attempt.
///
/// The state, generation, and pending object-key guards make this one
/// compare-and-set against a later attempt, and `multipart_upload_id IS NULL`
/// installs it only once: a second writer can never replace the upload id the
/// first one recorded. `false` reports that the row no longer matches. The row
/// stays `archiving`, so the archive wakeup deadline is unchanged.
pub async fn set_workspace_archive_upload(
    exec: &mut DbExec<'_>,
    computer: Id,
    generation: i64,
    object_key: &str,
    upload_id: &str,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE computer_workspace_archives SET multipart_upload_id = ")
        .bind(upload_id)
        .push(" WHERE ")
        .where_space()
        .push("computer_id = ")
        .bind(computer)
        .push(" AND state = 'archiving' AND archive_generation = ")
        .bind(generation)
        .push(" AND object_key = ")
        .bind(object_key)
        .push(" AND multipart_upload_id IS NULL");
    Ok(exec.execute(q).await? == 1)
}

/// Records a verified archive object and moves `archiving -> archived`.
///
/// The generation **and pending object-key** guards make a late completion
/// for an older attempt or a different key a no-op; `false` means the row was
/// not in `archiving` at that generation with the same pending key. Callers
/// must pass the key persisted by [`begin_workspace_archive`]; the verified
/// `sha256` and `bytes` are recorded only for that exact object.
pub async fn complete_workspace_archive(
    exec: &mut DbExec<'_>,
    computer: Id,
    generation: i64,
    object_key: &str,
    sha256: &str,
    bytes: i64,
    now: i64,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push(
        "UPDATE computer_workspace_archives \
         SET state = 'archived', object_key = ",
    )
    .bind(object_key)
    .push(", sha256 = ")
    .bind(sha256)
    .push(", bytes = ")
    .bind(bytes)
    .push(", multipart_upload_id = NULL")
    .push(", updated_at = ")
    .bind(now)
    .push(" WHERE ")
    .where_space()
    .push("computer_id = ")
    .bind(computer)
    .push(" AND state = 'archiving' AND archive_generation = ")
    .bind(generation)
    .push(" AND object_key = ")
    .bind(object_key);
    Ok(exec.execute(q).await? == 1)
}

/// Defers one active Workspace's archive deadline to the next idle window.
///
/// Moves only the active row's clock: `last_awake_at = now`,
/// `unassigned_since = NULL`, `updated_at = now`. State, generation, and
/// object metadata stay untouched; a Computer without an active row is a
/// no-op (`false`). This is the durable backoff for an archive failure that
/// returns the row to `active`: the next attempt is due at `now + idle_days`
/// even after the Space passivates or restarts.
pub async fn defer_workspace_archive(
    exec: &mut DbExec<'_>,
    computer: Id,
    now: i64,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE computer_workspace_archives SET last_awake_at = ")
        .bind(now)
        .push(", unassigned_since = NULL, updated_at = ")
        .bind(now)
        .push(" WHERE ")
        .where_space()
        .push("computer_id = ")
        .bind(computer)
        .push(" AND state = 'active'");
    Ok(exec.execute(q).await? == 1)
}

/// Rolls a failed archive attempt back from `archiving -> active`.
///
/// The generation must still match, so a stale failure cannot undo a newer
/// attempt. The object metadata is cleared, and the failure also resets the
/// Computer's archive clock: `last_awake_at = now` and `unassigned_since =
/// NULL`. A failure therefore becomes due again only after `idle_days` from
/// this attempt (or after the next wake/unassignment), so a cold Space never
/// wakes straight into the same failing archive Job again. The Worker
/// manager's in-memory backoff still governs fast retries while the Space is
/// awake; the durable clock is the floor once the Space passivates or
/// restarts. Returns `false` when the row was not in `archiving` at that
/// generation.
pub async fn fail_workspace_archive(
    exec: &mut DbExec<'_>,
    computer: Id,
    generation: i64,
    now: i64,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push(
        "UPDATE computer_workspace_archives \
         SET state = 'active', last_awake_at = ",
    )
    .bind(now)
    .push(
        ", unassigned_since = NULL, object_key = NULL, sha256 = NULL, \
            bytes = NULL, multipart_upload_id = NULL, updated_at = ",
    )
    .bind(now)
    .push(" WHERE ")
    .where_space()
    .push("computer_id = ")
    .bind(computer)
    .push(" AND state = 'archiving' AND archive_generation = ")
    .bind(generation);
    Ok(exec.execute(q).await? == 1)
}

/// Moves one verified `archived` Workspace into `restoring`.
///
/// Returns `false` when the row is not `archived`, so two restore attempts
/// cannot race. The archived object metadata stays as the restore source.
pub async fn begin_workspace_restore(
    exec: &mut DbExec<'_>,
    computer: Id,
    now: i64,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push(
        "UPDATE computer_workspace_archives \
         SET state = 'restoring', updated_at = ",
    )
    .bind(now)
    .push(" WHERE ")
    .where_space()
    .push("computer_id = ")
    .bind(computer)
    .push(" AND state = 'archived'");
    Ok(exec.execute(q).await? == 1)
}

/// Completes a restore: `restoring -> active`, awake now, with no archive
/// object metadata left for the previous generation.
pub async fn complete_workspace_restore(
    exec: &mut DbExec<'_>,
    computer: Id,
    now: i64,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push(
        "UPDATE computer_workspace_archives \
         SET state = 'active', last_awake_at = ",
    )
    .bind(now)
    .push(
        ", unassigned_since = NULL, object_key = NULL, sha256 = NULL, \
            bytes = NULL, multipart_upload_id = NULL, updated_at = ",
    )
    .bind(now)
    .push(" WHERE ")
    .where_space()
    .push("computer_id = ")
    .bind(computer)
    .push(" AND state = 'restoring'");
    Ok(exec.execute(q).await? == 1)
}

/// Rolls a failed restore back to `archived` so the caller can start the next
/// restore generation from the authoritative archive object.
///
/// The `restoring` guard makes this one compare-and-set: a row that was
/// deleted or moved to another state concurrently is never resurrected or
/// overwritten, and `None` reports that the transition missed. `bump_generation`
/// advances `archive_generation` in the same statement, so a rollback that
/// retires a failed generation persists the rollback and the next generation
/// together instead of racing a second write. The archive object metadata is
/// left intact as the next restore source.
pub async fn fail_workspace_restore(
    exec: &mut DbExec<'_>,
    computer: Id,
    bump_generation: bool,
    now: i64,
) -> Result<Option<WorkspaceArchiveRow>, StoreError> {
    let mut q = exec.sql();
    q.push(
        "UPDATE computer_workspace_archives \
         SET state = 'archived', archive_generation = archive_generation + CASE WHEN ",
    )
    .bind(bump_generation)
    .push(" THEN 1 ELSE 0 END, updated_at = ")
    .bind(now)
    .push(" WHERE ")
    .where_space()
    .push("computer_id = ")
    .bind(computer)
    .push(" AND state = 'restoring' RETURNING ")
    .push(COLUMNS);
    let row = exec.fetch_optional(q).await?;
    row.as_ref().map(workspace_archive_from_row).transpose()
}

/// Removes one Computer's archive row after its archive object was deleted or
/// its Workspace was reset into a fresh volume.
pub async fn delete_computer_workspace_archive(
    exec: &mut DbExec<'_>,
    computer: Id,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM computer_workspace_archives WHERE ")
        .where_space()
        .push("computer_id = ")
        .bind(computer);
    Ok(exec.execute(q).await? == 1)
}

/// One archive ledger row that can contribute a wakeup deadline.
///
/// Only `active`, `archiving`, and `restoring` rows participate; `archived`
/// rows wait for a user action or wake and are deliberately excluded so the
/// wake scanner never loops on them.
#[derive(Clone, Debug)]
pub(super) struct ArchiveWakeupRow {
    state: WorkspaceArchiveState,
    last_awake_at: i64,
    unassigned_since: Option<i64>,
}

/// Reads the archive ledger rows that can contribute a wakeup deadline.
pub(super) async fn archive_wakeup_rows(
    exec: &mut DbExec<'_>,
) -> Result<Vec<ArchiveWakeupRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT state, last_awake_at, unassigned_since FROM computer_workspace_archives WHERE ")
        .where_space()
        .push("state IN ('active', 'archiving', 'restoring')");
    let rows = exec.fetch_all(q).await?;
    let mut wakeup_rows = Vec::with_capacity(rows.len());
    for row in rows {
        wakeup_rows.push(ArchiveWakeupRow {
            state: row.get_str("state")?.parse()?,
            last_awake_at: row.get_i64("last_awake_at")?,
            unassigned_since: row.get_opt_i64("unassigned_since")?,
        });
    }
    Ok(wakeup_rows)
}

/// Returns the earliest archive deadline across already-loaded ledger rows.
///
/// An `active` row contributes `min(last_awake_at + idle_days,
/// unassigned_since)` only while the policy is active; an `archiving` or
/// `restoring` row **always** contributes a short resume deadline at
/// `now + ARCHIVE_RESUME_SECONDS` so a Space that passivated or crashed
/// mid-transfer is woken again to observe the Job's terminal state instead of
/// stalling. That resume deadline is independent of the policy switch: turning
/// archiving off (`idle_days == 0` or `NEHA_WORKER_ALWAYS_ON=1`) stops new
/// active candidates but must not abandon a transfer already in flight. An
/// `archived` row contributes nothing: it waits for a user action or wake, and
/// scheduling it would create a needless scan loop.
pub(super) fn earliest_archive_due_from_rows(
    rows: &[ArchiveWakeupRow],
    policy: WorkspaceArchivePolicy,
    now: Timestamp,
) -> Option<Timestamp> {
    let resume_due = archive_resume_deadline(now).as_microseconds();
    let mut earliest: Option<i64> = None;
    for row in rows {
        let due = match row.state {
            WorkspaceArchiveState::Active if policy.is_active() => {
                archive_due_micros(row.last_awake_at, row.unassigned_since, policy.idle_days)
            }
            WorkspaceArchiveState::Active => None,
            WorkspaceArchiveState::Archiving | WorkspaceArchiveState::Restoring => Some(resume_due),
            WorkspaceArchiveState::Archived => None,
        };
        if let Some(due) = due {
            earliest = Some(earliest.map_or(due, |current| current.min(due)));
        }
    }
    earliest.and_then(Timestamp::from_microseconds)
}

/// Returns the earliest archive deadline across this Space's archive ledger.
///
/// See `earliest_archive_due_from_rows` for the deadline rules.
pub async fn earliest_archive_due(
    exec: &mut DbExec<'_>,
    policy: WorkspaceArchivePolicy,
    now: Timestamp,
) -> Result<Option<Timestamp>, StoreError> {
    let rows = archive_wakeup_rows(exec).await?;
    Ok(earliest_archive_due_from_rows(&rows, policy, now))
}
