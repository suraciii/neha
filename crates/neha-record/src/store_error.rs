//! The backend-neutral storage error type shared by storage primitives and
//! Record backends.

use neha::id::Id;
use neha::seq::Seq;
use thiserror::Error;

/// The record cannot be read or written.
#[derive(Debug, Error)]
pub enum StoreError {
    /// A database backend failed.
    #[error("database error: {0}")]
    Database(String),
    /// The home could not be used.
    #[error("home error: {0}")]
    Home(String),
    /// A command identifier was reused with different parameters.
    #[error("command {0} was reused with different parameters")]
    IdempotencyConflict(Id),
    /// A command identifier belongs to another User.
    #[error("command {0} belongs to another User")]
    CommandActorMismatch(Id),
    /// A client or reader requested events starting before the pruned `floor_seq`.
    #[error("event cursor {cursor:?} was pruned (floor_seq={floor_seq:?})")]
    CursorExpired {
        /// The caller's requested cursor.
        cursor: Seq,
        /// The Space's current durable `floor_seq`.
        floor_seq: Seq,
    },
    /// The record holds an authority event this version does not know.
    #[error("this version must understand the recorded event kind {kind}")]
    UpgradeRequired {
        /// The unknown kind.
        kind: String,
    },
    /// A stored value does not decode.
    #[error("record is corrupt: {0}")]
    Corrupt(String),
    /// The writer task is gone.
    #[error("record writer is gone")]
    WriterGone,
    /// Another process owns this PostgreSQL Space.
    #[error("another process owns this Space")]
    AlreadyOwned,
    /// A command wrote no events.
    #[error("a command must write at least one event")]
    EmptyCommand,
    /// A command was not claimed before its result was settled.
    #[error("command {0} was not claimed")]
    UnclaimedCommand(Id),
    /// An event does not fit its kind's schema.
    #[error("invalid event: {0}")]
    InvalidEvent(String),
    /// The commit plan refused the batch before anything was written.
    #[error("the event batch was refused before commit: {0}")]
    ProjectionRejected(String),
    /// The committed batch could not be applied to the live projection.
    #[error("the committed event batch could not be applied: {0}")]
    FatalProjection(String),
    /// COMMIT failed and the database outcome is unknown.
    #[error("the commit outcome is unknown: {0}")]
    CommitUnknown(String),
    /// The Space no longer accepts appends.
    #[error("this Space is closed")]
    Closed,
    /// The database schema cannot be created or is newer than this build.
    #[error("schema error: {0}")]
    Schema(String),
    /// The Space's saved state cannot be trusted; the operator must restore a backup.
    #[error(
        "this Space cannot be opened safely ({0}); restore it from a backup taken before the upgrade (the Desktop app keeps an automatic backup of local Spaces before installing an update)"
    )]
    Refused(String),
}

impl From<neha::schema::SchemaError> for StoreError {
    fn from(error: neha::schema::SchemaError) -> Self {
        match error {
            neha::schema::SchemaError::Refused(reason) => Self::Refused(reason),
            other => Self::Schema(other.to_string()),
        }
    }
}

impl StoreError {
    /// Wraps a filesystem I/O failure with the error text the former
    /// `sqlx::Error::Io` source produced, so callers and tests keep the same
    /// observable `database error: error communicating with database: ...`
    /// message.
    #[must_use]
    pub fn from_io(error: impl std::fmt::Display) -> Self {
        Self::Database(format!("error communicating with database: {error}"))
    }

    /// Whether callers must not compensate external effects for this failure.
    #[must_use]
    pub const fn is_fatal(&self) -> bool {
        matches!(
            self,
            Self::FatalProjection(_) | Self::CommitUnknown(_) | Self::Closed
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_failures_keep_the_database_error_prefix() {
        let error = StoreError::from_io(std::io::Error::other("disk full"));
        assert_eq!(
            error.to_string(),
            "database error: error communicating with database: disk full"
        );
    }
}
