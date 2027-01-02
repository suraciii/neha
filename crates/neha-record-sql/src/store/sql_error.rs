//! The SQL-layer error conversion for Record backends.
//!
//! `neha-record`'s `StoreError` stays free of `sqlx`; the SQL
//! implementation keeps its own error type that converts both `sqlx::Error`
//! and domain failures, and maps to the domain error at the trait boundary.

use neha::id::Id;
use neha::seq::Seq;
use neha_record::store_error::StoreError;
use thiserror::Error;

/// The storage error as the SQL backends see it.
#[derive(Debug, Error)]
pub enum SqlError {
    /// SQLite or PostgreSQL failed.
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    /// The home could not be used.
    #[error("home error: {0}")]
    Home(String),
    /// A command identifier was reused with different parameters.
    #[error("command {0} was reused with different parameters")]
    IdempotencyConflict(Id),
    /// A command identifier belongs to another User.
    #[error("command {0} belongs to another User")]
    CommandActorMismatch(Id),
    /// A reader requested events starting before the pruned `floor_seq`.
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
    /// A deferred wake was no longer pending when its firing append ran.
    #[error("the deferred wake is no longer pending")]
    DeferredWakeUnavailable,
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
    /// A PostgreSQL-only entry point was used by a build without PostgreSQL support.
    #[error("this build does not include PostgreSQL support")]
    UnsupportedBackend,
}

impl From<crate::schema::SchemaError> for SqlError {
    fn from(error: crate::schema::SchemaError) -> Self {
        match error {
            crate::schema::SchemaError::Refused(reason) => Self::Refused(reason),
            other => Self::Schema(other.to_string()),
        }
    }
}

impl From<StoreError> for SqlError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Database(message) => Self::Database(sqlx::Error::Protocol(message)),
            StoreError::Home(message) => Self::Home(message),
            StoreError::IdempotencyConflict(id) => Self::IdempotencyConflict(id),
            StoreError::CommandActorMismatch(id) => Self::CommandActorMismatch(id),
            StoreError::CursorExpired { cursor, floor_seq } => {
                Self::CursorExpired { cursor, floor_seq }
            }
            StoreError::UpgradeRequired { kind } => Self::UpgradeRequired { kind },
            StoreError::Corrupt(message) => Self::Corrupt(message),
            StoreError::WriterGone => Self::WriterGone,
            StoreError::AlreadyOwned => Self::AlreadyOwned,
            StoreError::EmptyCommand => Self::EmptyCommand,
            StoreError::UnclaimedCommand(id) => Self::UnclaimedCommand(id),
            StoreError::DeferredWakeUnavailable => Self::DeferredWakeUnavailable,
            StoreError::InvalidEvent(message) => Self::InvalidEvent(message),
            StoreError::ProjectionRejected(message) => Self::ProjectionRejected(message),
            StoreError::FatalProjection(message) => Self::FatalProjection(message),
            StoreError::CommitUnknown(message) => Self::CommitUnknown(message),
            StoreError::Closed => Self::Closed,
            StoreError::Schema(message) => Self::Schema(message),
            StoreError::Refused(message) => Self::Refused(message),
        }
    }
}

impl From<SqlError> for StoreError {
    fn from(error: SqlError) -> Self {
        match error {
            SqlError::Database(error) => Self::Database(error.to_string()),
            SqlError::Home(message) => Self::Home(message),
            SqlError::IdempotencyConflict(id) => Self::IdempotencyConflict(id),
            SqlError::CommandActorMismatch(id) => Self::CommandActorMismatch(id),
            SqlError::CursorExpired { cursor, floor_seq } => {
                Self::CursorExpired { cursor, floor_seq }
            }
            SqlError::UpgradeRequired { kind } => Self::UpgradeRequired { kind },
            SqlError::Corrupt(message) => Self::Corrupt(message),
            SqlError::WriterGone => Self::WriterGone,
            SqlError::AlreadyOwned => Self::AlreadyOwned,
            SqlError::EmptyCommand => Self::EmptyCommand,
            SqlError::UnclaimedCommand(id) => Self::UnclaimedCommand(id),
            SqlError::DeferredWakeUnavailable => Self::DeferredWakeUnavailable,
            SqlError::InvalidEvent(message) => Self::InvalidEvent(message),
            SqlError::ProjectionRejected(message) => Self::ProjectionRejected(message),
            SqlError::FatalProjection(message) => Self::FatalProjection(message),
            SqlError::CommitUnknown(message) => Self::CommitUnknown(message),
            SqlError::Closed => Self::Closed,
            SqlError::Schema(message) => Self::Schema(message),
            SqlError::Refused(message) => Self::Refused(message),
            SqlError::UnsupportedBackend => {
                Self::Database("this build does not include PostgreSQL support".to_owned())
            }
        }
    }
}

/// Maps a raw `sqlx` failure into the domain error for trait boundaries.
pub fn sql_error(error: sqlx::Error) -> StoreError {
    StoreError::Database(error.to_string())
}
