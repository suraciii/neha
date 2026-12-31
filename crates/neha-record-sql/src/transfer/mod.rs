//! SQL snapshot and import primitives for `neha-space-export/1`.
//!
//! `neha-space` owns the archive format, blob/Plugin orchestration, redaction,
//! streaming caps, and HTTP staging. This module owns the SQL side: the export
//! table whitelist authority, schema introspection, consistent snapshots,
//! ordered table reads, target schema validation, and batched insertion.

pub mod export;
pub mod import;

/// The oldest reader floor a Transfer archive may carry.
///
/// Current readers no longer maintain the pre-78 compatibility fallbacks, so
/// an archive whose `min_reader_version` promises an older reader cannot be
/// imported without losing the facts those fallbacks reconstructed. Export and
/// import both refuse it.
pub const MIN_TRANSFER_READER_VERSION: i64 =
    neha_record::projection::MARKER_RETIREMENT_SCHEMA_VERSION;

/// The ordered whitelist of business tables carried by an export archive.
///
/// The order is part of the format: `data/<table>.jsonl` entries and the
/// manifest's `tables` array both follow it, and every table appears exactly
/// once even when it has no rows.
pub const EXPORT_TABLES: &[&str] = &[
    "messages",
    "threads",
    "files",
    "file_scopes",
    "runs",
    "run_actions",
    "run_metadata",
    "approvals",
    "questions",
    "pages",
    "page_versions",
    "compactions",
    "tasks",
    "standing_firings",
    "group_bot_activity",
    "memories",
    "vault_entries",
    "bots",
    "computers",
    "computer_grants",
    "chats",
    "groups",
    "group_members",
    "boards",
    "board_grants",
    "standing_works",
    "space_settings",
    "space_users",
    "providers",
    "models",
    "approval_rules",
    "skills",
    "mcps",
    "plugins",
    "user_preferences",
    "notification_mutes",
    "accounts",
    "account_identities",
    "library_pins",
    "approval_exceptions",
    "labs_overrides",
    "user_locales",
    "digest_watermarks",
    "read_watermarks",
    "deferred_wakes",
    "memory_tombstones",
    "run_steers",
];

/// The scalar kind of one canonical exportable/importable column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnKind {
    Text,
    BigInt,
    Integer,
}

/// One canonical non-`space_id` column of a source snapshot table.
#[derive(Clone, Debug)]
pub struct ColumnSpec {
    pub name: String,
    pub kind: ColumnKind,
}

/// One source table's export plan: canonical columns and row order.
#[derive(Clone, Debug)]
pub struct SnapshotTablePlan {
    pub table: &'static str,
    pub columns: Vec<ColumnSpec>,
    pub order: Vec<String>,
}

/// One canonical non-`space_id` column of a destination table.
#[derive(Clone, Debug)]
pub struct ColumnDef {
    pub name: String,
    pub kind: ColumnKind,
}

/// The destination schema of one whitelisted business table.
#[derive(Clone, Debug)]
pub struct TableSchema {
    pub table: &'static str,
    pub columns: Vec<ColumnDef>,
}

impl TableSchema {
    /// Returns the canonical column index for `name`.
    pub fn column_index(&self, name: &str) -> Result<usize, TransferSqlError> {
        self.columns
            .iter()
            .position(|column| column.name == name)
            .ok_or_else(|| {
                TransferSqlError::InvalidTarget(format!(
                    "target table {} has no canonical column {name}",
                    self.table
                ))
            })
    }
}

/// One scalar cell of a validated table row.
#[derive(Clone, Debug)]
pub enum Cell {
    Null,
    Text(String),
    Int(i64),
}

/// One validated table row aligned with its [`TableSchema`] columns.
#[derive(Clone, Debug)]
pub struct Row {
    pub cells: Vec<Cell>,
}

/// A SQL-layer transfer failure, classified for `neha-space`'s public
/// `TransferError` mapping.
#[derive(Debug, Clone, thiserror::Error)]
pub enum TransferSqlError {
    /// A database read, write, or decode failed.
    #[error("database error: {0}")]
    Database(String),
    /// The source Space cannot be exported safely or completely.
    #[error("invalid Space export source: {0}")]
    InvalidSource(String),
    /// The destination schema is not this build's canonical target schema.
    #[error("invalid target schema: {0}")]
    InvalidTarget(String),
    /// The archive/import input violates the transfer contract.
    #[error("invalid export archive: {0}")]
    InvalidArchive(String),
    /// The import destination cannot be used.
    #[error("invalid export destination: {0}")]
    InvalidDestination(String),
    /// A table row violates a destination table constraint.
    #[error("table {table} contains a row that violates a table constraint")]
    ConstraintViolation {
        /// The table whose constraint was violated.
        table: String,
    },
    /// The imported record failed final verification.
    #[error("database error: {0}")]
    Verification(String),
}

impl TransferSqlError {
    pub(crate) fn database(error: impl std::fmt::Display) -> Self {
        Self::Database(error.to_string())
    }

    pub(crate) fn source(message: impl Into<String>) -> Self {
        Self::InvalidSource(message.into())
    }

    pub(crate) fn target(message: impl Into<String>) -> Self {
        Self::InvalidTarget(message.into())
    }

    #[allow(dead_code)]
    pub(crate) fn archive(message: impl Into<String>) -> Self {
        Self::InvalidArchive(message.into())
    }
}

/// Quotes a SQL identifier with dialect-independent double quotes.
pub(crate) fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
