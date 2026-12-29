//! The durable Workspace archive ledger row shared with Record backends.

use std::str::FromStr;

use neha::id::Id;
use neha::time::Timestamp;

use crate::store_error::StoreError;

/// Microseconds in one day, the unit of the idle-days setting.
const MICROS_PER_DAY: i64 = 86_400_000_000;

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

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
pub const ARCHIVE_RESUME_SECONDS: i64 = 60;

/// [`ARCHIVE_RESUME_SECONDS`] in Unix microseconds.
pub const ARCHIVE_RESUME_MICROS: i64 = ARCHIVE_RESUME_SECONDS * 1_000_000;

/// The durable archive state of one Hosted Computer's Workspace.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkspaceArchiveState {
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
    pub const fn as_str(self) -> &'static str {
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
/// `multipart_upload_id` is the in-flight S3 multipart upload for the pending
/// archive object and is cleared by the same transitions that settle or retire
/// the attempt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceArchiveRow {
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
    /// The in-flight S3 multipart upload id for the pending archive object,
    /// while an archive is writing its parts.
    pub multipart_upload_id: Option<String>,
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
    pub fn archive_due_at(&self, idle_days: u32) -> Option<Timestamp> {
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
pub fn archive_due_micros(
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
pub fn archive_resume_deadline(now: Timestamp) -> Timestamp {
    Timestamp::from_microseconds(now.as_microseconds().saturating_add(ARCHIVE_RESUME_MICROS))
        .unwrap_or(Timestamp::UNIX_EPOCH)
}
