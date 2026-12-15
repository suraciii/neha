//! Unified SQLite + PostgreSQL storage for Hosted Computer Workspace
//! archives.
//!
//! `computer_workspace_archives` is the durable archive ledger of one Hosted
//! Computer's Workspace. It lives outside the Event Record: replay never
//! rebuilds it, and its rows are not events. The table stores only archive
//! metadata: the archive state, when the Computer was last awake, when its
//! last Bot was removed, the archive generation, and the verified object
//! metadata. The archive bytes live in the deployment's File store.
//!
//! Every timestamp is Unix microseconds, matching `space_next_wakeups`, so an
//! archive deadline compares directly with the persistent wakeup index. Every
//! statement is scoped by the active Space on PostgreSQL and by the single
//! Space database on SQLite.

use std::str::FromStr;

use neha::id::Id;
use neha::time::Timestamp;

use crate::config::WorkspaceArchivePolicy;
use crate::db::{DbExec, DbRow};

use super::StoreError;

/// The portable column list of `computer_workspace_archives`.
const COLUMNS: &str = "computer_id, state, last_awake_at, unassigned_since, \
    archive_generation, object_key, sha256, bytes, updated_at";

/// Microseconds in one day, the unit of the idle-days setting.
const MICROS_PER_DAY: i64 = 86_400_000_000;

/// Seconds between a wake-scanner wake and the next look at an in-flight
/// Workspace archive or restore.
///
/// An `archiving` or `restoring` row is not a normal archive candidate, but it
/// must never leave a cold Space invisible to the wake scanner: if the Space
/// passivates or crashes while a transfer Job is still running, the scanner
/// wakes it again after this interval so the state machine can observe the
/// Job's terminal state and converge. The delay is long enough that repeated
/// wakes cannot form a hot scan loop: the next deadline is always computed
/// from the wake moment, not from the previous deadline.
pub(crate) const ARCHIVE_RESUME_SECONDS: i64 = 60;

/// [`ARCHIVE_RESUME_SECONDS`] in Unix microseconds.
pub(crate) const ARCHIVE_RESUME_MICROS: i64 = ARCHIVE_RESUME_SECONDS * 1_000_000;

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

fn required_id(text: String) -> Result<Id, StoreError> {
    text.parse().map_err(|_| corrupt("id is not a UUID"))
}

/// The durable archive state of one Hosted Computer's Workspace.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WorkspaceArchiveState {
    /// The Workspace lives on its own volume and is a normal archive candidate.
    Active,
    /// An archive upload is in flight; the volume is still authoritative.
    Archiving,
    /// The verified archive object is authoritative and the volume is released.
    Archived,
    /// A restore is in flight from the verified archive object.
    Restoring,
}

impl WorkspaceArchiveState {
    /// Stable lowercase database name.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Archiving => "archiving",
            Self::Archived => "archived",
            Self::Restoring => "restoring",
        }
    }
}

impl FromStr for WorkspaceArchiveState {
    type Err = StoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "active" => Ok(Self::Active),
            "archiving" => Ok(Self::Archiving),
            "archived" => Ok(Self::Archived),
            "restoring" => Ok(Self::Restoring),
            other => Err(corrupt(format!(
                "workspace archive state {other} is not active, archiving, archived, or restoring"
            ))),
        }
    }
}

/// One Hosted Computer's durable Workspace archive row.
///
/// The fields mirror the columns one-to-one. `last_awake_at`,
/// `unassigned_since`, and `updated_at` are Unix microseconds; `bytes` is the
/// verified archive object length. `object_key`, `sha256`, and `bytes` stay
/// empty until an archive succeeds and are cleared when an archive fails, a
/// restore completes, or a new archive generation begins.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WorkspaceArchiveRow {
    /// The Hosted Computer whose Workspace this row describes.
    pub computer_id: Id,
    /// Where the Workspace is in its archive lifecycle.
    pub state: WorkspaceArchiveState,
    /// When the Computer was last awake or woken, in Unix microseconds.
    pub last_awake_at: i64,
    /// When the last Bot was removed from this Computer, when no Bot is
    /// assigned; `None` while a Bot is assigned or after any wake.
    pub unassigned_since: Option<i64>,
    /// The archive generation; incremented when an archive begins.
    pub archive_generation: i64,
    /// The verified archive object key, once archived.
    pub object_key: Option<String>,
    /// The verified archive object SHA-256, once archived.
    pub sha256: Option<String>,
    /// The verified archive object length in bytes, once archived.
    pub bytes: Option<i64>,
    /// When this row last changed, in Unix microseconds.
    pub updated_at: i64,
}

impl WorkspaceArchiveRow {
    /// Returns when this row becomes due for archiving, or `None` when it is
    /// not an active candidate or archiving is disabled.
    ///
    /// The deadline is `last_awake_at + idle_days`, accelerated to
    /// `unassigned_since` when the last Bot was removed: a Computer that no
    /// Bot owns is eligible immediately (`min`), while an assigned Computer
    /// waits for the full idle window. A wake or a new Bot clears
    /// `unassigned_since`, so the ordinary idle deadline applies again.
    #[allow(dead_code)]
    pub(crate) fn archive_due_at(&self, idle_days: u32) -> Option<Timestamp> {
        if self.state != WorkspaceArchiveState::Active {
            return None;
        }
        let due = archive_due_micros(self.last_awake_at, self.unassigned_since, idle_days)?;
        Timestamp::from_microseconds(due)
    }
}

/// Computes one row's archive deadline in Unix microseconds.
///
/// Returns `None` when archiving is disabled (`idle_days == 0`). Otherwise
/// the deadline is `last_awake_at + idle_days`, shortened to
/// `unassigned_since` when the Computer has no Bot assigned, so removing the
/// last Bot makes an unassigned Computer eligible on the next scan.
pub(crate) fn archive_due_micros(
    last_awake_at: i64,
    unassigned_since: Option<i64>,
    idle_days: u32,
) -> Option<i64> {
    if idle_days == 0 {
        return None;
    }
    let idle = i64::from(idle_days).saturating_mul(MICROS_PER_DAY);
    let idle_due = last_awake_at.saturating_add(idle);
    Some(match unassigned_since {
        Some(unassigned) => idle_due.min(unassigned),
        None => idle_due,
    })
}

/// Returns the in-flight archive/restore resume deadline for one wake.
pub(crate) fn archive_resume_deadline(now: Timestamp) -> Timestamp {
    Timestamp::from_microseconds(now.as_microseconds().saturating_add(ARCHIVE_RESUME_MICROS))
        .unwrap_or(Timestamp::UNIX_EPOCH)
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
        updated_at: row.get_i64("updated_at")?,
    })
}

/// Inserts or replaces one Workspace archive row.
///
/// The pair `(space_id, computer_id)` is the key in PostgreSQL and
/// `computer_id` alone is the key on SQLite. The caller owns the archive
/// invariants; the conditional state transitions below are the preferred path
/// for the archive and restore state machines.
pub(crate) async fn upsert_workspace_archive(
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
             updated_at = EXCLUDED.updated_at",
        );
    exec.execute(q).await?;
    Ok(())
}

/// Returns one Hosted Computer's archive row, when this Space records one.
pub(crate) async fn computer_workspace_archive(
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
pub(crate) async fn computer_workspace_archives(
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
pub(crate) async fn record_workspace_awake(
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
pub(crate) async fn record_computer_unassigned(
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
pub(crate) async fn clear_computer_unassigned(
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
pub(crate) async fn record_workspace_activity(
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
pub(crate) async fn begin_workspace_archive(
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
    .push(", sha256 = NULL, bytes = NULL, updated_at = ")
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

/// Records a verified archive object and moves `archiving -> archived`.
///
/// The generation **and pending object-key** guards make a late completion
/// for an older attempt or a different key a no-op; `false` means the row was
/// not in `archiving` at that generation with the same pending key. Callers
/// must pass the key persisted by [`begin_workspace_archive`]; the verified
/// `sha256` and `bytes` are recorded only for that exact object.
pub(crate) async fn complete_workspace_archive(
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
pub(crate) async fn defer_workspace_archive(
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
pub(crate) async fn fail_workspace_archive(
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
            bytes = NULL, updated_at = ",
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
pub(crate) async fn begin_workspace_restore(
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
pub(crate) async fn complete_workspace_restore(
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
            bytes = NULL, updated_at = ",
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
pub(crate) async fn fail_workspace_restore(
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
pub(crate) async fn delete_computer_workspace_archive(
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

/// Returns the earliest archive deadline across this Space's archive ledger.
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
pub(crate) async fn earliest_archive_due(
    exec: &mut DbExec<'_>,
    policy: WorkspaceArchivePolicy,
    now: Timestamp,
) -> Result<Option<Timestamp>, StoreError> {
    let resume_due = archive_resume_deadline(now).as_microseconds();
    let mut q = exec.sql();
    q.push("SELECT state, last_awake_at, unassigned_since FROM computer_workspace_archives WHERE ")
        .where_space()
        .push("state IN ('active', 'archiving', 'restoring')");
    let rows = exec.fetch_all(q).await?;
    let mut earliest: Option<i64> = None;
    for row in rows {
        let state: WorkspaceArchiveState = row.get_str("state")?.parse()?;
        let due = match state {
            WorkspaceArchiveState::Active if policy.is_active() => archive_due_micros(
                row.get_i64("last_awake_at")?,
                row.get_opt_i64("unassigned_since")?,
                policy.idle_days,
            ),
            WorkspaceArchiveState::Active => None,
            WorkspaceArchiveState::Archiving | WorkspaceArchiveState::Restoring => Some(resume_due),
            WorkspaceArchiveState::Archived => None,
        };
        if let Some(due) = due {
            earliest = Some(earliest.map_or(due, |current| current.min(due)));
        }
    }
    Ok(earliest.and_then(Timestamp::from_microseconds))
}
