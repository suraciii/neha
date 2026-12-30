//! The `neha-space-export/1` archive format and its streaming primitives.
//!
//! An archive is a gzip-compressed tar stream whose entries are, in order:
//!
//! 1. `data/<table>.jsonl` for each whitelisted table in [`EXPORT_TABLES`]
//!    order, one JSON object per line keyed by the canonical table column
//!    names (never `space_id`),
//! 2. `blobs/<sha256[..2]>/<sha256>` for every referenced content-addressed
//!    File, Page, Page version, File scope, and Run action image, and
//!    `blobs/plugins/<digest>.tar.gz` for every installed Plugin archive,
//! 3. `manifest.json` last, describing the source, meta markers, and the
//!    SHA-256 and size of every preceding entry.
//!
//! Export and import never touch a remote secret store. The table whitelist is
//! the single authority for which business tables may cross a deployment
//! boundary; every other table stays behind.

use std::collections::HashSet;
use std::io;

use neha::id::Id;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

use neha_record_sql::schema::SCHEMA_VERSION;

/// The archive format identifier written into and required from the manifest.
pub const EXPORT_FORMAT: &str = "neha-space-export/1";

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
/// The whitelist authority lives in `neha_record_sql::transfer`; this re-export
/// keeps every existing `neha_space::transfer` path unchanged.
pub use neha_record_sql::transfer::EXPORT_TABLES;

/// The tables and state deliberately stripped from every archive.
///
/// The manifest carries this list as an informational record so an operator
/// can see what did not travel. Export and import never read or write these
/// from the archive; the whitelist above already keeps them out.
pub const STRIPPED_TABLES: &[&str] = &[
    "events",
    "p2p_peers",
    "commands",
    "meta",
    "account_identities:non-owner",
    "password_hash",
    "vault_entries.sealed_id",
    "vault_values",
    "space_secrets",
    "space_master_keys",
    "usage_records",
    "compute_usage_records",
    "run_reasoning",
    "space_quota_policy",
    "space_member_quotas",
    "channel_connections",
    "channel_run_origins",
    "channel_inbound_messages",
    "channel_approval_tags",
    "channel_delivered_cards",
    "channel_missed_notices",
    "background_processes",
    "computer_workspace_archives",
    "vault_requests",
    "vault_uses",
    "push_subscriptions",
    "first_use_consents",
    "script_run_consents",
    "owner_computer_consents",
    "screen_generations",
    "screen_moves",
    "active_runs",
    "active_run_entries",
    "run_continuations",
    "page_public_links",
    "bot_template_links",
    "bot_usage_totals",
    "bot_usage_cost_totals",
    "bot_workspace_dir_reservations",
    "computer_codes",
    "computer_tokens",
    "computer_tickets",
    "space_cursors",
    "space_leases",
    "space_worker_cleanups",
    "space_next_wakeups",
    "cluster_nodes",
    "host_tables",
    "files derived/staging/tmp/workspaces/public-pages",
];

/// The archive entry that closes every export.
pub const MANIFEST_PATH: &str = "manifest.json";

/// The prefix of table JSONL entries.
pub const DATA_PREFIX: &str = "data/";

/// The prefix of blob entries.
pub const BLOB_PREFIX: &str = "blobs/";

/// The largest manifest entry accepted by the strict reader or writer.
pub const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;

/// The largest one table JSONL entry accepted by the strict reader.
pub const MAX_TABLE_ENTRY_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// The largest one content-addressed blob entry accepted by the reader.
pub const MAX_BLOB_BYTES: u64 = 1024 * 1024 * 1024;

/// The largest one Plugin archive entry accepted by the reader.
pub const MAX_PLUGIN_BLOB_BYTES: u64 = 64 * 1024 * 1024;

/// The largest total decompressed archive size accepted by the strict reader.
pub const MAX_ARCHIVE_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024 * 1024;

/// The largest compressed archive size accepted by the strict reader.
pub const MAX_ARCHIVE_COMPRESSED_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// The largest number of tar entries accepted by the strict reader.
pub const MAX_ARCHIVE_ENTRIES: usize = 1_000_000;

/// The most `accounts` rows one archive may carry.
pub const MAX_IMPORT_ACCOUNTS: usize = 10_000;

/// The most `space_users` rows one archive may carry.
pub const MAX_IMPORT_SPACE_USERS: usize = 10_000;

/// The most business rows one archive may carry across all exported tables.
pub const MAX_IMPORT_ROWS: u64 = 5_000_000;

/// The most `bots` rows one archive may carry. Import buffers Bot rows until
/// the manifest supplies the historical folder reservations, so this bound
/// also bounds that buffer.
pub const MAX_IMPORT_BOTS: usize = 10_000;

/// The most non-terminal `runs` rows one archive may carry.
pub const MAX_IMPORT_ACTIVE_RUNS: usize = 10_000;

/// The largest number of blobs described by one manifest.
pub const MAX_MANIFEST_BLOBS: usize = 1_000_000;

/// The largest one JSONL row line accepted while reading a table entry.
pub const MAX_JSONL_LINE_BYTES: usize = 16 * 1024 * 1024;

/// The largest one archive entry path in bytes.
///
/// The writer emits POSIX single-name-field paths; the longest generated path
/// is `blobs/plugins/<digest>.tar.gz` (85 bytes). Rejecting longer paths keeps
/// every entry in one tar name field and rejects extension-header tricks.
pub const MAX_ARCHIVE_PATH_BYTES: usize = 100;

/// The fixed placeholder written over every exported `accounts.password_hash`.
///
/// It is not a hash any verifier can match, so a restored Account cannot sign
/// in with a password; the column stays `NOT NULL`.
pub const PASSWORD_HASH_PLACEHOLDER: &str = "!";

/// The source Space metadata supplied by the caller exporting the archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceExportMeta {
    /// The source Space identity; must match the data source's `space_scope`.
    pub space_id: Id,
    /// The source Space name, or an empty string when unknown.
    pub name: String,
    /// The source Space address, or an empty string when unknown.
    pub address: String,
    /// The source Space schema version; must equal the current schema.
    pub schema_version: i64,
    /// The source Host schema version.
    pub host_schema_version: i64,
}

/// The source Space identity recorded in the manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportSource {
    /// The source Space identity.
    pub space_id: Id,
    /// The source Space name, or empty.
    pub name: String,
    /// The source Space address, or empty.
    pub address: String,
    /// The source Space schema version.
    pub schema_version: i64,
    /// The source Host schema version.
    pub host_schema_version: i64,
}

/// The non-table state markers carried out of the source Space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportMeta {
    /// The source Space schema version.
    pub schema_version: i64,
    /// The newest schema this source accepts readers of.
    pub min_reader_version: i64,
    /// The source record cursor (`meta.last_seq` / `space_cursors.last_seq`).
    pub last_seq: i64,
    /// The source pruned-event floor.
    pub floor_seq: i64,
    /// The source projection cursor; equal to `last_seq` for an export.
    pub projection_seq: i64,
    /// The source hot-state manifest version string.
    pub hot_state_manifest_version: String,
    /// The source maximum Authority kind version string.
    pub max_authority_kind_version: String,
    /// The Bot workspace folder tombstones the source recorded.
    pub used_bot_workspace_dirs: Vec<String>,
}

/// One table entry described by the manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportTable {
    /// The table name from [`EXPORT_TABLES`].
    pub name: String,
    /// The number of JSONL rows in the entry.
    pub rows: u64,
    /// The uncompressed JSONL byte length.
    pub bytes: u64,
    /// The lowercase hex SHA-256 of the uncompressed JSONL bytes.
    pub sha256: String,
}

/// One Job/File blob described by the manifest.
///
/// `path` is relative to the archive's `blobs/` prefix: `ab/<sha256>` for a
/// content-addressed blob, or `plugins/<digest>.tar.gz` for a Plugin archive.
/// The archive entry path is `blobs/<path>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportBlob {
    /// The blob path relative to the `blobs/` archive prefix.
    pub path: String,
    /// The lowercase hex SHA-256 of the blob's bytes.
    pub sha256: String,
    /// The blob's byte length.
    pub size: u64,
    /// Whether the blob is content-addressed or a Plugin archive.
    pub kind: BlobKind,
    /// The package digest for a Plugin archive; the file-map digest the
    /// `plugins.digest` column records, not the archive bytes' SHA-256.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

/// What a blob in an archive represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlobKind {
    /// A content-addressed File, Page, Page version, File scope, or Run image.
    Content,
    /// An installed Plugin archive under `plugins/<digest>.tar.gz`.
    Plugin,
}

/// The trailing manifest that closes every archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportManifest {
    /// Must equal [`EXPORT_FORMAT`].
    pub format: String,
    /// Creation time in Unix microseconds.
    pub created_at: i64,
    /// Source Space identity and version metadata.
    pub source: ExportSource,
    /// Source Space non-table state markers.
    pub meta: ExportMeta,
    /// Each whitelisted table in canonical order, including empty tables.
    pub tables: Vec<ExportTable>,
    /// Each exported blob in archive order.
    pub blobs: Vec<ExportBlob>,
    /// Informational list of stripped state and tables.
    #[serde(default)]
    pub stripped: Vec<String>,
}

/// The outcome reported by an export.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportSummary {
    /// Number of table entries written (always [`EXPORT_TABLES`] length).
    pub tables: usize,
    /// Total exported rows across all tables.
    pub rows: u64,
    /// Number of blob entries written.
    pub blobs: usize,
    /// Total bytes across all blob entries.
    pub blob_bytes: u64,
    /// The manifest written last into the archive.
    pub manifest: ExportManifest,
}

/// A failed export or import operation.
#[derive(Debug, Error)]
pub enum TransferError {
    /// Local archive file I/O failed.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    /// The archive violates the `neha-space-export/1` format contract.
    #[error("invalid export archive: {0}")]
    InvalidArchive(String),
    /// The source Space cannot be exported safely or completely.
    #[error("invalid Space export source: {0}")]
    InvalidSource(String),
    /// A referenced blob object is absent from the source store.
    #[error("missing blob: {0}")]
    MissingBlob(String),
    /// A referenced blob's bytes do not match its recorded hash or format.
    #[error("corrupt blob {path}: {reason}")]
    CorruptBlob {
        /// The blob path.
        path: String,
        /// Why the blob was refused.
        reason: String,
    },
    /// A database read or write failed.
    #[error("database error: {0}")]
    Database(String),
    /// The export destination cannot be used.
    #[error("invalid export destination: {0}")]
    InvalidDestination(String),
}

impl TransferError {
    /// Builds an [`Self::InvalidArchive`] error from a message.
    #[must_use]
    pub fn archive(message: impl Into<String>) -> Self {
        Self::InvalidArchive(message.into())
    }

    /// Builds an [`Self::InvalidSource`] error from a message.
    #[must_use]
    pub fn source(message: impl Into<String>) -> Self {
        Self::InvalidSource(message.into())
    }

    /// Builds a [`Self::Database`] error from any database error.
    #[must_use]
    pub fn database(error: impl std::fmt::Display) -> Self {
        Self::Database(error.to_string())
    }

    /// Builds a [`Self::CorruptBlob`] error.
    #[must_use]
    pub fn corrupt_blob(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::CorruptBlob {
            path: path.into(),
            reason: reason.into(),
        }
    }
}

impl From<neha_record_sql::transfer::TransferSqlError> for TransferError {
    fn from(error: neha_record_sql::transfer::TransferSqlError) -> Self {
        use neha_record_sql::transfer::TransferSqlError;
        match error {
            TransferSqlError::Database(message) | TransferSqlError::Verification(message) => {
                Self::Database(message)
            }
            TransferSqlError::InvalidSource(message) => Self::InvalidSource(message),
            TransferSqlError::InvalidTarget(message) => Self::Database(message),
            TransferSqlError::InvalidArchive(message) => Self::InvalidArchive(message),
            TransferSqlError::InvalidDestination(message) => Self::InvalidDestination(message),
            TransferSqlError::ConstraintViolation { table } => Self::InvalidArchive(format!(
                "table {table} contains a row that violates a table constraint"
            )),
        }
    }
}

/// Returns whether `text` is a lowercase 64-hex-character SHA-256 digest.
#[must_use]
pub fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Returns whether `table` is one of the whitelisted business tables.
#[must_use]
pub fn is_export_table(table: &str) -> bool {
    EXPORT_TABLES.contains(&table)
}

/// Returns the manifest blob path (`ab/<sha256>`) for a content-addressed
/// blob, or `None` when `sha256` is not a lowercase SHA-256.
#[must_use]
pub fn content_blob_path(sha256: &str) -> Option<String> {
    is_sha256_hex(sha256).then(|| format!("{}/{}", &sha256[..2], sha256))
}

/// Returns the manifest blob path (`plugins/<digest>.tar.gz`) for a Plugin
/// archive, or `None` when `digest` is not a lowercase SHA-256.
#[must_use]
pub fn plugin_blob_path(digest: &str) -> Option<String> {
    is_sha256_hex(digest).then(|| format!("plugins/{digest}.tar.gz"))
}

/// Returns the archive entry path for one manifest blob path.
#[must_use]
pub fn blob_archive_path(rel_path: &str) -> String {
    format!("{BLOB_PREFIX}{rel_path}")
}

/// Returns the archive entry path for one table's JSONL rows.
#[must_use]
pub fn table_archive_path(table: &str) -> String {
    format!("{DATA_PREFIX}{table}.jsonl")
}

/// The class of a tar entry in a `neha-space-export/1` archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArchiveEntryKind {
    /// The trailing `manifest.json`.
    Manifest,
    /// The JSONL entry of one whitelisted table.
    Table(String),
    /// One blob, with the path relative to the `blobs/` prefix.
    Blob(String),
}

/// Validates a relative archive path and rejects traversal, absolute paths,
/// backslashes, control characters, empty components, and over-long names.
pub fn validate_archive_path(path: &str) -> Result<(), TransferError> {
    if path.is_empty() {
        return Err(TransferError::archive("archive entry path is empty"));
    }
    if path.len() > MAX_ARCHIVE_PATH_BYTES {
        return Err(TransferError::archive(format!(
            "archive entry path exceeds {MAX_ARCHIVE_PATH_BYTES} bytes"
        )));
    }
    if path.starts_with('/') {
        return Err(TransferError::archive(format!(
            "absolute archive entry path {path:?}"
        )));
    }
    if path.contains('\\') {
        return Err(TransferError::archive(format!(
            "archive entry path contains a backslash: {path:?}"
        )));
    }
    if path.chars().any(char::is_control) {
        return Err(TransferError::archive(format!(
            "archive entry path contains a control character: {path:?}"
        )));
    }
    for component in path.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(TransferError::archive(format!(
                "unsafe archive entry path {path:?}"
            )));
        }
    }
    Ok(())
}

/// Classifies one archive entry path against the format whitelist.
///
/// Only `manifest.json`, `data/<table>.jsonl` for a whitelisted table, and
/// `blobs/<ab>/<sha256>` or `blobs/plugins/<digest>.tar.gz` are accepted.
pub fn classify_archive_path(path: &str) -> Result<ArchiveEntryKind, TransferError> {
    validate_archive_path(path)?;
    if path == MANIFEST_PATH {
        return Ok(ArchiveEntryKind::Manifest);
    }
    if let Some(rest) = path.strip_prefix(DATA_PREFIX) {
        if let Some(table) = rest.strip_suffix(".jsonl")
            && is_export_table(table)
        {
            return Ok(ArchiveEntryKind::Table(table.to_owned()));
        }
        return Err(TransferError::archive(format!(
            "archive entry path is not a whitelisted table: {path:?}"
        )));
    }
    if let Some(relative) = path.strip_prefix(BLOB_PREFIX) {
        if let Some(digest) = relative
            .strip_prefix("plugins/")
            .and_then(|rest| rest.strip_suffix(".tar.gz"))
            && is_sha256_hex(digest)
        {
            return Ok(ArchiveEntryKind::Blob(relative.to_owned()));
        }
        let mut parts = relative.split('/');
        if let (Some(prefix), Some(digest), None) = (parts.next(), parts.next(), parts.next())
            && prefix.len() == 2
            && is_sha256_hex(digest)
            && &digest[..2] == prefix
        {
            return Ok(ArchiveEntryKind::Blob(relative.to_owned()));
        }
        return Err(TransferError::archive(format!(
            "archive entry path is not a valid blob: {path:?}"
        )));
    }
    Err(TransferError::archive(format!(
        "unknown archive entry path {path:?}"
    )))
}

/// Returns the largest byte size permitted for one entry class.
#[must_use]
pub fn max_entry_bytes(kind: &ArchiveEntryKind) -> u64 {
    match kind {
        ArchiveEntryKind::Manifest => MAX_MANIFEST_BYTES,
        ArchiveEntryKind::Table(_) => MAX_TABLE_ENTRY_BYTES,
        ArchiveEntryKind::Blob(relative) if relative.starts_with("plugins/") => {
            MAX_PLUGIN_BLOB_BYTES
        }
        ArchiveEntryKind::Blob(_) => MAX_BLOB_BYTES,
    }
}

/// Computes the lowercase hex SHA-256 of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

/// Encodes a digest as lowercase hexadecimal.
#[must_use]
pub fn hex_lower(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        // Writing into a String cannot fail.
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Validates a manifest against the `neha-space-export/1` contract.
///
/// Checks the format identifier, schema versions, meta range and marker
/// strings, the exact ordered export-table whitelist, and every blob descriptor's
/// path/hash/size relationship. Row counts and entry hashes are additionally
/// checked by the importer against the streamed entries.
pub fn validate_manifest(manifest: &ExportManifest) -> Result<(), TransferError> {
    if manifest.format != EXPORT_FORMAT {
        return Err(TransferError::archive(format!(
            "manifest format {:?} is not {EXPORT_FORMAT}",
            manifest.format
        )));
    }
    if manifest.created_at < 0 {
        return Err(TransferError::archive("manifest created_at is negative"));
    }
    if manifest.source.schema_version != SCHEMA_VERSION {
        return Err(TransferError::archive(format!(
            "manifest source schema version {} is not this build's {SCHEMA_VERSION}",
            manifest.source.schema_version
        )));
    }
    if manifest.meta.schema_version != SCHEMA_VERSION {
        return Err(TransferError::archive(format!(
            "manifest meta schema version {} is not this build's {SCHEMA_VERSION}",
            manifest.meta.schema_version
        )));
    }
    if manifest.meta.min_reader_version < MIN_TRANSFER_READER_VERSION
        || manifest.meta.min_reader_version > SCHEMA_VERSION
    {
        return Err(TransferError::archive(format!(
            "manifest min_reader_version {} is outside \
             {MIN_TRANSFER_READER_VERSION}..={SCHEMA_VERSION}",
            manifest.meta.min_reader_version
        )));
    }
    if manifest.meta.last_seq < 0 || manifest.meta.floor_seq < 0 || manifest.meta.projection_seq < 0
    {
        return Err(TransferError::archive(
            "manifest sequence marker is negative",
        ));
    }
    if manifest.meta.floor_seq > manifest.meta.last_seq {
        return Err(TransferError::archive(format!(
            "manifest floor_seq {} exceeds last_seq {}",
            manifest.meta.floor_seq, manifest.meta.last_seq
        )));
    }
    if manifest.meta.projection_seq > manifest.meta.last_seq
        || manifest.meta.projection_seq < manifest.meta.floor_seq
    {
        return Err(TransferError::archive(format!(
            "manifest projection_seq {} is outside floor_seq {}..=last_seq {}",
            manifest.meta.projection_seq, manifest.meta.floor_seq, manifest.meta.last_seq
        )));
    }
    if !is_decimal_marker(&manifest.meta.hot_state_manifest_version) {
        return Err(TransferError::archive(
            "manifest hot_state_manifest_version is not a decimal version",
        ));
    }
    if !is_decimal_marker(&manifest.meta.max_authority_kind_version) {
        return Err(TransferError::archive(
            "manifest max_authority_kind_version is not a decimal version",
        ));
    }
    let authority: i64 = manifest
        .meta
        .max_authority_kind_version
        .parse()
        .map_err(|_| {
            TransferError::archive("manifest max_authority_kind_version is not a number")
        })?;
    if authority > neha_record::projection::MAX_AUTHORITY_KIND_VERSION {
        return Err(TransferError::archive(format!(
            "manifest max_authority_kind_version {authority} is newer than this build's {}",
            neha_record::projection::MAX_AUTHORITY_KIND_VERSION
        )));
    }
    for directory in &manifest.meta.used_bot_workspace_dirs {
        if directory.is_empty()
            || directory.len() > 255
            || directory.contains('\0')
            || directory.contains('/')
            || directory.contains('\\')
        {
            return Err(TransferError::archive(format!(
                "manifest used_bot_workspace_dirs contains an invalid folder name {directory:?}"
            )));
        }
    }
    if manifest.tables.len() != EXPORT_TABLES.len() {
        return Err(TransferError::archive(format!(
            "manifest lists {} tables but the format requires {}",
            manifest.tables.len(),
            EXPORT_TABLES.len()
        )));
    }
    for (index, (table, expected)) in manifest.tables.iter().zip(EXPORT_TABLES).enumerate() {
        if table.name != *expected {
            return Err(TransferError::archive(format!(
                "manifest table {index} is {:?}, expected {expected:?}",
                table.name
            )));
        }
        if !is_sha256_hex(&table.sha256) {
            return Err(TransferError::archive(format!(
                "manifest table {expected} has an invalid sha256"
            )));
        }
        if table.bytes > MAX_TABLE_ENTRY_BYTES {
            return Err(TransferError::archive(format!(
                "manifest table {expected} exceeds the entry size limit"
            )));
        }
        if (table.rows == 0) != (table.bytes == 0) {
            return Err(TransferError::archive(format!(
                "manifest table {expected} has inconsistent rows {} and bytes {}",
                table.rows, table.bytes
            )));
        }
        if table.bytes == 0 && table.sha256 != sha256_hex(b"") {
            return Err(TransferError::archive(format!(
                "manifest empty table {expected} has a non-empty sha256"
            )));
        }
    }
    if manifest.blobs.len() > MAX_MANIFEST_BLOBS {
        return Err(TransferError::archive(
            "manifest blob list exceeds the entry limit",
        ));
    }
    let mut paths = HashSet::with_capacity(manifest.blobs.len());
    let mut content_digests = HashSet::new();
    let mut plugin_digests = HashSet::new();
    for blob in &manifest.blobs {
        validate_archive_path(&blob_archive_path(&blob.path))?;
        if !paths.insert(blob.path.as_str()) {
            return Err(TransferError::archive(format!(
                "manifest repeats blob path {:?}",
                blob.path
            )));
        }
        if !is_sha256_hex(&blob.sha256) {
            return Err(TransferError::archive(format!(
                "manifest blob {:?} has an invalid sha256",
                blob.path
            )));
        }
        match blob.kind {
            BlobKind::Content => {
                if blob.digest.is_some() {
                    return Err(TransferError::archive(format!(
                        "manifest content blob {:?} carries a plugin digest",
                        blob.path
                    )));
                }
                if blob.size > MAX_BLOB_BYTES {
                    return Err(TransferError::archive(format!(
                        "manifest blob {:?} exceeds the blob size limit",
                        blob.path
                    )));
                }
                if content_blob_path(&blob.sha256).as_deref() != Some(blob.path.as_str()) {
                    return Err(TransferError::archive(format!(
                        "manifest content blob path {:?} does not match sha256 {}",
                        blob.path, blob.sha256
                    )));
                }
                if !content_digests.insert(blob.sha256.as_str()) {
                    return Err(TransferError::archive(format!(
                        "manifest repeats content blob {}",
                        blob.sha256
                    )));
                }
            }
            BlobKind::Plugin => {
                let Some(digest) = blob.digest.as_deref() else {
                    return Err(TransferError::archive(format!(
                        "manifest plugin blob {:?} has no digest",
                        blob.path
                    )));
                };
                if !is_sha256_hex(digest) {
                    return Err(TransferError::archive(format!(
                        "manifest plugin blob {:?} has an invalid digest",
                        blob.path
                    )));
                }
                if plugin_blob_path(digest).as_deref() != Some(blob.path.as_str()) {
                    return Err(TransferError::archive(format!(
                        "manifest plugin blob path {:?} does not match digest {digest}",
                        blob.path
                    )));
                }
                if blob.size == 0 || blob.size > MAX_PLUGIN_BLOB_BYTES {
                    return Err(TransferError::archive(format!(
                        "manifest plugin blob {:?} has an invalid size {}",
                        blob.path, blob.size
                    )));
                }
                if !plugin_digests.insert(digest) {
                    return Err(TransferError::archive(format!(
                        "manifest repeats plugin blob {digest}"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn is_decimal_marker(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// One tar entry header returned by [`ArchiveReader::next_entry`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveEntryHeader {
    /// The validated archive path.
    pub path: String,
    /// The validated entry class.
    pub kind: ArchiveEntryKind,
    /// The uncompressed entry byte length.
    pub size: u64,
}

const BLOCK: usize = 512;
const READ_CHUNK: usize = 64 * 1024;
const GZIP_HEADER: [u8; 10] = [0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff];

/// Writes a strict `neha-space-export/1` tar.gz stream.
///
/// Entries must be regular files from the format whitelist, have no duplicate
/// path, and `manifest.json` must be written last through
/// [`Self::append_manifest`]. The writer never buffers a whole entry: callers
/// stream entry data through [`Self::begin_entry`], [`Self::append_data`],
/// and [`Self::finish_entry`].
pub struct ArchiveWriter<W> {
    out: W,
    compressor: Option<flate2::Compress>,
    /// Reusable 64 KiB input staging for one compression step.
    raw_in: Vec<u8>,
    /// Reusable 64 KiB compressed output for one compression step.
    raw_out: Vec<u8>,
    crc: flate2::Crc,
    isize_mod: u32,
    total_uncompressed: u64,
    compressed_total: u64,
    compressed_limit: u64,
    uncompressed_limit: u64,
    max_entries: usize,
    seen: HashSet<String>,
    entry: Option<EntryState>,
    manifest_written: bool,
    entries: usize,
    finished: bool,
}

struct EntryState {
    path: String,
    kind: ArchiveEntryKind,
    declared: u64,
    written: u64,
    padding: u64,
}

impl<W: AsyncWrite + Unpin> ArchiveWriter<W> {
    /// Starts a gzip stream on `out`.
    pub async fn new(out: W) -> Result<Self, TransferError> {
        let mut writer = Self {
            out,
            compressor: Some(flate2::Compress::new(flate2::Compression::default(), false)),
            raw_in: Vec::with_capacity(READ_CHUNK),
            raw_out: Vec::with_capacity(READ_CHUNK),
            crc: flate2::Crc::new(),
            isize_mod: 0,
            total_uncompressed: 0,
            compressed_total: 0,
            compressed_limit: MAX_ARCHIVE_COMPRESSED_BYTES,
            uncompressed_limit: MAX_ARCHIVE_DECOMPRESSED_BYTES,
            max_entries: MAX_ARCHIVE_ENTRIES,
            seen: HashSet::new(),
            entry: None,
            manifest_written: false,
            entries: 0,
            finished: false,
        };
        writer.write_compressed(&GZIP_HEADER).await?;
        Ok(writer)
    }

    async fn write_compressed(&mut self, data: &[u8]) -> Result<(), TransferError> {
        if data.is_empty() {
            return Ok(());
        }
        let next = self
            .compressed_total
            .checked_add(data.len() as u64)
            .ok_or_else(|| TransferError::archive("compressed archive size overflow"))?;
        if next > self.compressed_limit {
            return Err(TransferError::archive(format!(
                "compressed archive exceeds {} bytes",
                self.compressed_limit
            )));
        }
        self.out.write_all(data).await?;
        self.compressed_total = next;
        Ok(())
    }

    async fn write_raw(&mut self, mut input: &[u8]) -> Result<(), TransferError> {
        if input.is_empty() {
            return Ok(());
        }
        while !input.is_empty() {
            let space = READ_CHUNK.saturating_sub(self.raw_in.len());
            let take = input.len().min(space);
            self.raw_in.extend_from_slice(&input[..take]);
            input = &input[take..];
            if self.raw_in.len() >= READ_CHUNK {
                self.flush_raw_in().await?;
            }
        }
        Ok(())
    }

    /// Compresses and emits everything currently staged in [`Self::raw_in`].
    async fn flush_raw_in(&mut self) -> Result<(), TransferError> {
        while !self.raw_in.is_empty() {
            let staged = self.raw_in.len();
            let (status, consumed) = self.compress_step(flate2::FlushCompress::None).await?;
            if consumed > staged {
                return Err(TransferError::archive("gzip encoder consumed beyond input"));
            }
            if self.raw_out.is_empty() && consumed == 0 && status != flate2::Status::StreamEnd {
                return Err(TransferError::archive("gzip encoder made no progress"));
            }
            let output = std::mem::take(&mut self.raw_out);
            let result = self.write_compressed(&output).await;
            self.raw_out = output;
            result?;
            if consumed == staged {
                self.raw_in.clear();
            } else if consumed > 0 {
                self.raw_in.drain(..consumed);
            }
        }
        Ok(())
    }

    /// Runs one compression step on the blocking pool with the shared 64 KiB
    /// buffers, restoring the compressor and buffers before returning.
    async fn compress_step(
        &mut self,
        flush: flate2::FlushCompress,
    ) -> Result<(flate2::Status, usize), TransferError> {
        let raw_in = std::mem::take(&mut self.raw_in);
        let mut raw_out = std::mem::take(&mut self.raw_out);
        raw_out.clear();
        let compressor = self
            .compressor
            .take()
            .ok_or_else(|| TransferError::archive("gzip compressor is unavailable"))?;
        let joined = tokio::task::spawn_blocking(move || {
            let mut compressor = compressor;
            let before_in = compressor.total_in();
            let result = compressor.compress_vec(&raw_in, &mut raw_out, flush);
            let consumed = compressor.total_in().saturating_sub(before_in);
            (compressor, raw_in, raw_out, result, consumed)
        })
        .await;
        let (compressor, raw_in, raw_out, result, consumed) =
            joined.map_err(|_| TransferError::archive("gzip compression task was interrupted"))?;
        self.compressor = Some(compressor);
        self.raw_in = raw_in;
        self.raw_out = raw_out;
        let status = result
            .map_err(|error| TransferError::archive(format!("gzip compression failed: {error}")))?;
        let consumed = usize::try_from(consumed)
            .map_err(|_| TransferError::archive("gzip input counter overflow"))?;
        Ok((status, consumed))
    }

    async fn write_uncompressed(&mut self, data: &[u8]) -> Result<(), TransferError> {
        if data.is_empty() {
            return Ok(());
        }
        let next = self
            .total_uncompressed
            .checked_add(data.len() as u64)
            .ok_or_else(|| TransferError::archive("archive size overflow"))?;
        if next > self.uncompressed_limit {
            return Err(TransferError::archive(format!(
                "archive exceeds {} uncompressed bytes",
                self.uncompressed_limit
            )));
        }
        self.total_uncompressed = next;
        self.crc.update(data);
        self.isize_mod = self.isize_mod.wrapping_add(data.len() as u32);
        self.write_raw(data).await
    }

    fn validate_new_entry(&mut self, path: &str) -> Result<ArchiveEntryKind, TransferError> {
        if self.finished {
            return Err(TransferError::archive("archive writer is already finished"));
        }
        if self.manifest_written {
            return Err(TransferError::archive(
                "manifest.json must be the last archive entry",
            ));
        }
        let kind = classify_archive_path(path)?;
        if kind == ArchiveEntryKind::Manifest && !path.eq(MANIFEST_PATH) {
            unreachable!("classification only returns Manifest for the manifest path");
        }
        if !self.seen.insert(path.to_owned()) {
            return Err(TransferError::archive(format!(
                "duplicate archive entry {path:?}"
            )));
        }
        if self.entries >= self.max_entries {
            return Err(TransferError::archive("archive has too many entries"));
        }
        self.entries += 1;
        Ok(kind)
    }

    /// Begins one regular-file entry of exactly `size` compressed-stream bytes.
    pub async fn begin_entry(&mut self, path: &str, size: u64) -> Result<(), TransferError> {
        if self.entry.is_some() {
            return Err(TransferError::archive(
                "previous archive entry is not finished",
            ));
        }
        let kind = self.validate_new_entry(path)?;
        if size > max_entry_bytes(&kind) {
            return Err(TransferError::archive(format!(
                "archive entry {path:?} exceeds its size limit"
            )));
        }
        let header = tar_header(path, size)?;
        self.write_uncompressed(&header).await?;
        self.entry = Some(EntryState {
            path: path.to_owned(),
            kind,
            declared: size,
            written: 0,
            padding: ((BLOCK - (size as usize % BLOCK)) % BLOCK) as u64,
        });
        Ok(())
    }

    /// Appends bytes to the entry opened by [`Self::begin_entry`].
    pub async fn append_data(&mut self, data: &[u8]) -> Result<(), TransferError> {
        let Some(entry) = self.entry.as_ref() else {
            return Err(TransferError::archive("no archive entry is open"));
        };
        let next = entry
            .written
            .checked_add(data.len() as u64)
            .ok_or_else(|| TransferError::archive("archive entry size overflow"))?;
        if next > entry.declared {
            return Err(TransferError::archive(format!(
                "entry {:?} wrote more bytes than declared",
                entry.path
            )));
        }
        self.write_uncompressed(data).await?;
        if let Some(entry) = self.entry.as_mut() {
            entry.written = next;
        }
        Ok(())
    }

    /// Finishes the current entry, writing tar padding and enforcing the
    /// declared size.
    pub async fn finish_entry(&mut self) -> Result<(), TransferError> {
        let Some(entry) = self.entry.take() else {
            return Err(TransferError::archive("no archive entry is open"));
        };
        if entry.written != entry.declared {
            // Put the entry back so the caller's cleanup remains explicit.
            self.entry = Some(entry);
            return Err(TransferError::archive(
                "archive entry ended before its declared size",
            ));
        }
        if entry.padding > 0 {
            let zeros = [0_u8; BLOCK];
            self.write_uncompressed(&zeros[..entry.padding as usize])
                .await?;
        }
        if entry.kind == ArchiveEntryKind::Manifest {
            self.manifest_written = true;
        }
        Ok(())
    }

    /// Writes one complete small entry, such as `manifest.json`.
    pub async fn append_entry_bytes(
        &mut self,
        path: &str,
        bytes: &[u8],
    ) -> Result<(), TransferError> {
        self.begin_entry(path, bytes.len() as u64).await?;
        self.append_data(bytes).await?;
        self.finish_entry().await
    }

    /// Serializes and writes the trailing `manifest.json` entry.
    pub async fn append_manifest(
        &mut self,
        manifest: &ExportManifest,
    ) -> Result<(), TransferError> {
        validate_manifest(manifest)?;
        let bytes = serde_json::to_vec(manifest)
            .map_err(|error| TransferError::archive(format!("cannot encode manifest: {error}")))?;
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(TransferError::archive("manifest exceeds the size limit"));
        }
        self.append_entry_bytes(MANIFEST_PATH, &bytes).await?;
        // The manifest is written outside `begin_entry` ordering only by path;
        // the entry above marked `manifest_written`, so no later entry is
        // accepted. Returning the writer to a clean state is all that remains.
        Ok(())
    }

    /// Finishes the gzip stream, writes the tar end blocks, and flushes.
    ///
    /// The writer must have written its manifest last. Returns the underlying
    /// writer so the caller can sync or close it before an atomic rename.
    pub async fn finish(mut self) -> Result<W, TransferError> {
        if self.entry.is_some() {
            return Err(TransferError::archive("archive entry is not finished"));
        }
        if !self.manifest_written {
            return Err(TransferError::archive(
                "archive must end with manifest.json",
            ));
        }
        let end = [0_u8; BLOCK * 2];
        self.write_uncompressed(&end).await?;
        self.flush_raw_in().await?;
        // Flush all pending deflate output.
        loop {
            self.raw_in.clear();
            let (status, _) = self.compress_step(flate2::FlushCompress::Finish).await?;
            if !self.raw_out.is_empty() {
                let output = std::mem::take(&mut self.raw_out);
                let result = self.write_compressed(&output).await;
                self.raw_out = output;
                result?;
            }
            if status == flate2::Status::StreamEnd {
                break;
            }
            if self.raw_out.is_empty() {
                return Err(TransferError::archive("gzip encoder did not finish"));
            }
        }
        let mut trailer = [0_u8; 8];
        trailer[..4].copy_from_slice(&self.crc.sum().to_le_bytes());
        trailer[4..].copy_from_slice(&self.isize_mod.to_le_bytes());
        self.write_compressed(&trailer).await?;
        self.out.flush().await?;
        self.finished = true;
        Ok(self.out)
    }
}

fn tar_header(path: &str, size: u64) -> Result<[u8; BLOCK], TransferError> {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(size);
    header.set_mode(0o644);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(0);
    header
        .set_path(path)
        .map_err(|error| TransferError::archive(format!("invalid tar path {path:?}: {error}")))?;
    header.set_cksum();
    Ok(*header.as_bytes())
}

struct ReadEntryState {
    remaining: u64,
    padding: u64,
}

/// Reads and strictly validates a `neha-space-export/1` tar.gz stream.
///
/// The reader streams through gzip and tar without buffering the archive. It
/// accepts only regular-file entries from the format whitelist, rejects
/// duplicate entries, manifest entries followed by any further entry,
/// symlinks/hardlinks/directories/other tar types, unsafe paths, over-limit
/// entries, truncated streams, non-zero tar padding, bad gzip checksums, and
/// trailing data after either the tar end or the gzip stream.
pub struct ArchiveReader<R> {
    inner: R,
    decompressor: Option<flate2::Decompress>,
    in_buf: Vec<u8>,
    in_pos: usize,
    in_len: usize,
    input_eof: bool,
    out_buf: Vec<u8>,
    out_pos: usize,
    stream_end: bool,
    trailer_checked: bool,
    crc: flate2::Crc,
    isize_mod: u32,
    compressed_total: u64,
    total_decompressed: u64,
    seen: HashSet<String>,
    manifest_seen: bool,
    entries: usize,
    current: Option<ReadEntryState>,
    ended: bool,
}

impl<R: AsyncRead + Unpin> ArchiveReader<R> {
    /// Reads and validates the gzip header.
    pub async fn open(mut inner: R) -> Result<Self, TransferError> {
        let mut header = [0_u8; 10];
        inner.read_exact(&mut header).await.map_err(|error| {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                TransferError::archive("truncated gzip header")
            } else {
                TransferError::Io(error)
            }
        })?;
        if header[0] != 0x1f || header[1] != 0x8b {
            return Err(TransferError::archive("not a gzip stream"));
        }
        if header[2] != 0x08 {
            return Err(TransferError::archive(
                "gzip compression method is not deflate",
            ));
        }
        if header[3] != 0 {
            return Err(TransferError::archive(
                "gzip header flags are not supported by this strict reader",
            ));
        }
        Ok(Self {
            inner,
            decompressor: Some(flate2::Decompress::new(false)),
            in_buf: vec![0_u8; READ_CHUNK],
            in_pos: 0,
            in_len: 0,
            input_eof: false,
            out_buf: Vec::with_capacity(READ_CHUNK),
            out_pos: 0,
            stream_end: false,
            trailer_checked: false,
            crc: flate2::Crc::new(),
            isize_mod: 0,
            compressed_total: 0,
            total_decompressed: 0,
            seen: HashSet::new(),
            manifest_seen: false,
            entries: 0,
            current: None,
            ended: false,
        })
    }

    async fn read_more_input(&mut self) -> Result<(), TransferError> {
        if self.input_eof {
            return Err(TransferError::archive("truncated gzip stream"));
        }
        let count = self.inner.read(&mut self.in_buf).await?;
        if count == 0 {
            self.input_eof = true;
            return Err(TransferError::archive("truncated gzip stream"));
        }
        self.compressed_total = self
            .compressed_total
            .checked_add(count as u64)
            .ok_or_else(|| TransferError::archive("compressed archive size overflow"))?;
        if self.compressed_total > MAX_ARCHIVE_COMPRESSED_BYTES {
            return Err(TransferError::archive(format!(
                "compressed archive exceeds {MAX_ARCHIVE_COMPRESSED_BYTES} bytes"
            )));
        }
        self.in_pos = 0;
        self.in_len = count;
        Ok(())
    }

    async fn ensure_input(&mut self, needed: usize) -> Result<(), TransferError> {
        while self.in_len - self.in_pos < needed {
            if self.input_eof {
                return Err(TransferError::archive("truncated gzip stream"));
            }
            let remaining = self.in_len - self.in_pos;
            self.in_buf.copy_within(self.in_pos..self.in_len, 0);
            self.in_pos = 0;
            self.in_len = remaining;
            let count = self.inner.read(&mut self.in_buf[self.in_len..]).await?;
            if count == 0 {
                self.input_eof = true;
                return Err(TransferError::archive("truncated gzip stream"));
            }
            self.compressed_total = self
                .compressed_total
                .checked_add(count as u64)
                .ok_or_else(|| TransferError::archive("compressed archive size overflow"))?;
            if self.compressed_total > MAX_ARCHIVE_COMPRESSED_BYTES {
                return Err(TransferError::archive(format!(
                    "compressed archive exceeds {MAX_ARCHIVE_COMPRESSED_BYTES} bytes"
                )));
            }
            self.in_len += count;
        }
        Ok(())
    }

    async fn verify_trailer(&mut self) -> Result<(), TransferError> {
        if self.trailer_checked {
            return Ok(());
        }
        self.ensure_input(8).await?;
        let mut trailer = [0_u8; 8];
        trailer.copy_from_slice(&self.in_buf[self.in_pos..self.in_pos + 8]);
        self.in_pos += 8;
        let expected_crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
        let expected_isize = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
        if expected_crc != self.crc.sum() {
            return Err(TransferError::archive("gzip CRC mismatch"));
        }
        if expected_isize != self.isize_mod {
            return Err(TransferError::archive("gzip uncompressed length mismatch"));
        }
        if self.in_pos != self.in_len {
            return Err(TransferError::archive("trailing data after gzip stream"));
        }
        let mut probe = [0_u8; 1];
        let count = self.inner.read(&mut probe).await?;
        if count != 0 {
            return Err(TransferError::archive("trailing data after gzip stream"));
        }
        self.trailer_checked = true;
        Ok(())
    }

    /// Fills the decompressed output buffer, returning `false` only at the
    /// verified end of the gzip stream.
    async fn fill_output(&mut self) -> Result<bool, TransferError> {
        loop {
            if self.out_pos < self.out_buf.len() {
                return Ok(true);
            }
            self.out_buf.clear();
            self.out_pos = 0;
            if self.stream_end {
                self.verify_trailer().await?;
                return Ok(false);
            }
            let (status, consumed) = self.decompress_step().await?;
            if consumed > self.in_len - self.in_pos {
                return Err(TransferError::archive("gzip decoder consumed beyond input"));
            }
            self.in_pos += consumed;
            if status == flate2::Status::StreamEnd {
                self.stream_end = true;
            }
            if !self.out_buf.is_empty() {
                self.total_decompressed = self
                    .total_decompressed
                    .checked_add(self.out_buf.len() as u64)
                    .ok_or_else(|| TransferError::archive("archive size overflow"))?;
                if self.total_decompressed > MAX_ARCHIVE_DECOMPRESSED_BYTES {
                    return Err(TransferError::archive(format!(
                        "archive exceeds {MAX_ARCHIVE_DECOMPRESSED_BYTES} decompressed bytes"
                    )));
                }
                self.crc.update(&self.out_buf);
                self.isize_mod = self.isize_mod.wrapping_add(self.out_buf.len() as u32);
                return Ok(true);
            }
            if status == flate2::Status::StreamEnd {
                continue;
            }
            if self.in_pos == self.in_len {
                if self.input_eof {
                    return Err(TransferError::archive("truncated gzip stream"));
                }
                self.read_more_input().await?;
            } else if consumed == 0 {
                return Err(TransferError::archive("gzip decoder made no progress"));
            }
        }
    }

    /// Runs one decompression step on the blocking pool, reusing the 64 KiB
    /// input and output buffers across calls.
    async fn decompress_step(&mut self) -> Result<(flate2::Status, usize), TransferError> {
        let decompressor = self
            .decompressor
            .take()
            .ok_or_else(|| TransferError::archive("gzip decompressor is unavailable"))?;
        let in_buf = std::mem::take(&mut self.in_buf);
        let mut out_buf = std::mem::take(&mut self.out_buf);
        out_buf.clear();
        let in_pos = self.in_pos;
        let in_len = self.in_len;
        let joined = tokio::task::spawn_blocking(move || {
            let mut decompressor = decompressor;
            let before_in = decompressor.total_in();
            let input = &in_buf[in_pos..in_len];
            let result =
                decompressor.decompress_vec(input, &mut out_buf, flate2::FlushDecompress::None);
            let consumed = decompressor.total_in().saturating_sub(before_in);
            (decompressor, in_buf, out_buf, result, consumed)
        })
        .await;
        let (decompressor, in_buf, out_buf, result, consumed) = joined
            .map_err(|_| TransferError::archive("gzip decompression task was interrupted"))?;
        self.decompressor = Some(decompressor);
        self.in_buf = in_buf;
        self.out_buf = out_buf;
        let status = result.map_err(|error| {
            TransferError::archive(format!("gzip decompression failed: {error}"))
        })?;
        let consumed = usize::try_from(consumed)
            .map_err(|_| TransferError::archive("gzip input counter overflow"))?;
        Ok((status, consumed))
    }

    async fn read_exact_decompressed(&mut self, mut dst: &mut [u8]) -> Result<(), TransferError> {
        while !dst.is_empty() {
            if self.out_pos >= self.out_buf.len() && !self.fill_output().await? {
                return Err(TransferError::archive("truncated archive entry"));
            }
            let take = (self.out_buf.len() - self.out_pos).min(dst.len());
            let (head, tail) = dst.split_at_mut(take);
            head.copy_from_slice(&self.out_buf[self.out_pos..self.out_pos + take]);
            self.out_pos += take;
            dst = tail;
        }
        Ok(())
    }

    async fn discard_decompressed(&mut self, mut count: u64) -> Result<(), TransferError> {
        let mut discard = [0_u8; 8192];
        while count > 0 {
            let want = count.min(discard.len() as u64) as usize;
            self.read_exact_decompressed(&mut discard[..want]).await?;
            count -= want as u64;
        }
        Ok(())
    }

    async fn finish_current(&mut self) -> Result<(), TransferError> {
        let Some(current) = self.current.take() else {
            return Ok(());
        };
        self.discard_decompressed(current.remaining).await?;
        if current.padding > 0 {
            let mut zeros = [0_u8; BLOCK];
            self.read_exact_decompressed(&mut zeros[..current.padding as usize])
                .await?;
            if zeros[..current.padding as usize]
                .iter()
                .any(|byte| *byte != 0)
            {
                return Err(TransferError::archive("non-zero tar entry padding"));
            }
        }
        Ok(())
    }

    /// Advances to the next tar entry header.
    ///
    /// Returns `Ok(None)` after the two zero blocks that end the tar stream
    /// and after the gzip trailer is verified. Any unread bytes of the prior
    /// entry are skipped first.
    pub async fn next_entry(&mut self) -> Result<Option<ArchiveEntryHeader>, TransferError> {
        self.finish_current().await?;
        if self.ended {
            return Ok(None);
        }
        let mut block = [0_u8; BLOCK];
        self.read_exact_decompressed(&mut block).await?;
        if block.iter().all(|byte| *byte == 0) {
            let mut second = [0_u8; BLOCK];
            self.read_exact_decompressed(&mut second).await?;
            if second.iter().any(|byte| *byte != 0) {
                return Err(TransferError::archive(
                    "tar end marker has a non-zero second block",
                ));
            }
            // No decompressed bytes may follow the tar end marker.
            if self.out_pos < self.out_buf.len() {
                return Err(TransferError::archive("trailing data after tar end"));
            }
            if self.fill_output().await? {
                return Err(TransferError::archive("trailing data after tar end"));
            }
            self.verify_trailer().await?;
            if !self.manifest_seen {
                return Err(TransferError::archive("archive has no manifest.json"));
            }
            self.ended = true;
            return Ok(None);
        }
        if self.manifest_seen {
            return Err(TransferError::archive(
                "archive has an entry after manifest.json",
            ));
        }
        verify_tar_checksum(&block)?;
        let typeflag = block[156];
        if typeflag != b'0' && typeflag != 0 {
            return Err(TransferError::archive(format!(
                "unsupported tar entry type {:?} (only regular files are allowed)",
                char::from(typeflag)
            )));
        }
        let header = tar::Header::from_byte_slice(&block);
        // Read the raw name bytes so a backslash or non-UTF-8 byte reaches the
        // path validator unchanged instead of being reinterpreted by the OS.
        let raw_path = header.path_bytes();
        let path = std::str::from_utf8(&raw_path)
            .map_err(|_| TransferError::archive("tar entry path is not UTF-8"))?
            .to_owned();
        let kind = classify_archive_path(&path)?;
        let size = header
            .size()
            .map_err(|error| TransferError::archive(format!("invalid tar entry size: {error}")))?;
        if size > max_entry_bytes(&kind) {
            return Err(TransferError::archive(format!(
                "archive entry {path:?} exceeds its size limit"
            )));
        }
        if !self.seen.insert(path.clone()) {
            return Err(TransferError::archive(format!(
                "duplicate archive entry {path:?}"
            )));
        }
        if self.entries >= MAX_ARCHIVE_ENTRIES {
            return Err(TransferError::archive("archive has too many entries"));
        }
        self.entries += 1;
        if kind == ArchiveEntryKind::Manifest {
            self.manifest_seen = true;
        }
        self.current = Some(ReadEntryState {
            remaining: size,
            padding: (BLOCK as u64 - (size % BLOCK as u64)) % BLOCK as u64,
        });
        Ok(Some(ArchiveEntryHeader { path, kind, size }))
    }

    /// Reads up to `dst.len()` bytes of the current entry's content.
    ///
    /// Returns `Ok(0)` at the end of the current entry. The caller should then
    /// call [`Self::next_entry`], which validates and consumes the padding.
    pub async fn read_chunk(&mut self, dst: &mut [u8]) -> Result<usize, TransferError> {
        let Some(current) = self.current.as_ref() else {
            return Err(TransferError::archive("no archive entry is being read"));
        };
        if current.remaining == 0 || dst.is_empty() {
            return Ok(0);
        }
        let want = usize::try_from(current.remaining.min(dst.len() as u64))
            .unwrap_or(usize::MAX)
            .min(dst.len());
        let mut filled = 0;
        while filled < want {
            if self.out_pos >= self.out_buf.len() && !self.fill_output().await? {
                return Err(TransferError::archive("truncated archive entry"));
            }
            let take = (self.out_buf.len() - self.out_pos).min(want - filled);
            dst[filled..filled + take]
                .copy_from_slice(&self.out_buf[self.out_pos..self.out_pos + take]);
            self.out_pos += take;
            filled += take;
        }
        if let Some(current) = self.current.as_mut() {
            current.remaining -= filled as u64;
        }
        Ok(filled)
    }

    /// Verifies that the whole archive was consumed and its gzip trailer is
    /// intact, after the caller observed `next_entry` return `None`.
    pub async fn finish(self) -> Result<(), TransferError> {
        if !self.ended {
            return Err(TransferError::archive(
                "archive stream was not consumed to its end",
            ));
        }
        if !self.trailer_checked {
            return Err(TransferError::archive("gzip trailer was not verified"));
        }
        Ok(())
    }
}

fn verify_tar_checksum(block: &[u8; BLOCK]) -> Result<(), TransferError> {
    let stored = parse_tar_octal(&block[148..156])
        .ok_or_else(|| TransferError::archive("invalid tar checksum field"))?;
    let mut sum = 0_u32;
    for (index, byte) in block.iter().enumerate() {
        sum = sum.wrapping_add(if (148..156).contains(&index) {
            u32::from(b' ')
        } else {
            u32::from(*byte)
        });
    }
    if u64::from(sum) != stored {
        return Err(TransferError::archive("tar header checksum mismatch"));
    }
    Ok(())
}

fn parse_tar_octal(field: &[u8]) -> Option<u64> {
    let mut value = 0_u64;
    let mut seen_digit = false;
    let mut ended = false;
    for byte in field {
        match byte {
            b'0'..=b'7' => {
                if ended {
                    return None;
                }
                seen_digit = true;
                value = value.checked_mul(8)?.checked_add(u64::from(byte - b'0'))?;
            }
            b'\0' | b' ' => {
                if seen_digit {
                    ended = true;
                }
            }
            _ => return None,
        }
    }
    seen_digit.then_some(value)
}

#[cfg(test)]
mod tests {
    #[test]
    fn direct_peer_authority_is_never_exported_or_imported() {
        assert!(!super::EXPORT_TABLES.contains(&"p2p_peers"));
        assert!(super::STRIPPED_TABLES.contains(&"p2p_peers"));
    }

    #[test]
    fn public_template_links_are_stripped_from_exports() {
        assert!(!super::EXPORT_TABLES.contains(&"bot_template_links"));
        assert!(super::STRIPPED_TABLES.contains(&"bot_template_links"));
    }

    #[test]
    fn usage_totals_are_stripped_and_rebuilt_from_the_record() {
        for table in neha_record_sql::schema::V69_TABLES {
            assert!(!super::EXPORT_TABLES.contains(&table), "{table}");
            assert!(super::STRIPPED_TABLES.contains(&table), "{table}");
        }
    }

    #[test]
    fn memory_tombstones_travel_while_events_stay_stripped() {
        assert!(super::EXPORT_TABLES.contains(&"memory_tombstones"));
        assert!(!super::EXPORT_TABLES.contains(&"events"));
        assert!(super::STRIPPED_TABLES.contains(&"events"));
        assert!(!super::STRIPPED_TABLES.contains(&"memory_tombstones"));
    }

    #[test]
    fn run_steers_travel_while_events_stay_stripped() {
        assert!(super::EXPORT_TABLES.contains(&"run_steers"));
        assert!(!super::STRIPPED_TABLES.contains(&"run_steers"));
    }

    #[test]
    fn every_projection_table_is_exported_or_stripped_exactly_once() {
        // `ProjectionTable::ALL` is the canonical catalog: a new table must
        // land in exactly one list so an archive never silently drops it or
        // leaks state the format says stays behind.
        let (exported, stripped) = (super::EXPORT_TABLES, super::STRIPPED_TABLES);
        let unclassified: Vec<&str> = neha_record::projection::ProjectionTable::ALL
            .iter()
            .map(|table| table.name())
            .filter(|name| !exported.contains(name) && !stripped.contains(name))
            .collect();
        assert!(
            unclassified.is_empty(),
            "projection tables in neither EXPORT_TABLES nor STRIPPED_TABLES: {unclassified:?}"
        );
        let ambiguous: Vec<&str> = super::EXPORT_TABLES
            .iter()
            .copied()
            .filter(|name| super::STRIPPED_TABLES.contains(name))
            .collect();
        assert!(
            ambiguous.is_empty(),
            "tables listed as both exported and stripped: {ambiguous:?}"
        );
    }

    use super::*;

    fn manifest() -> ExportManifest {
        ExportManifest {
            format: EXPORT_FORMAT.to_owned(),
            created_at: 1_700_000_000_000_000,
            source: ExportSource {
                space_id: Id::new(),
                name: "Test Space".to_owned(),
                address: "test".to_owned(),
                schema_version: SCHEMA_VERSION,
                host_schema_version: 18,
            },
            meta: ExportMeta {
                schema_version: SCHEMA_VERSION,
                min_reader_version: SCHEMA_VERSION,
                last_seq: 10,
                floor_seq: 0,
                projection_seq: 10,
                hot_state_manifest_version: neha_record::projection::HOT_STATE_MANIFEST_VERSION
                    .to_owned(),
                max_authority_kind_version: neha_record::projection::MAX_AUTHORITY_KIND_VERSION
                    .to_string(),
                used_bot_workspace_dirs: vec!["old-bot-folder".to_owned()],
            },
            tables: EXPORT_TABLES
                .iter()
                .map(|name| ExportTable {
                    name: (*name).to_owned(),
                    rows: 0,
                    bytes: 0,
                    sha256: sha256_hex(b""),
                })
                .collect(),
            blobs: Vec::new(),
            stripped: STRIPPED_TABLES
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
        }
    }

    async fn write_archive(manifest: &ExportManifest, extra: &[(&str, &[u8])]) -> Vec<u8> {
        let buffer = Vec::new();
        let mut writer = ArchiveWriter::new(buffer).await.unwrap();
        for name in EXPORT_TABLES {
            let path = table_archive_path(name);
            let bytes = "{\"row\":1}\n";
            if !extra.iter().any(|(extra_path, _)| *extra_path == path) {
                writer
                    .append_entry_bytes(&path, bytes.as_bytes())
                    .await
                    .unwrap();
            }
        }
        for (path, bytes) in extra {
            writer.append_entry_bytes(path, bytes).await.unwrap();
        }
        writer.append_manifest(manifest).await.unwrap();
        writer.finish().await.unwrap()
    }

    #[tokio::test]
    async fn writer_and_reader_round_trip_a_manifest_last_archive() {
        let mut manifest = manifest();
        let content = b"hello archive";
        let sha = sha256_hex(content);
        let rel = content_blob_path(&sha).unwrap();
        let plugin_bytes = b"plugin archive bytes";
        let plugin_digest = "a".repeat(64);
        let plugin_rel = plugin_blob_path(&plugin_digest).unwrap();
        manifest.blobs = vec![
            ExportBlob {
                path: rel.clone(),
                sha256: sha.clone(),
                size: content.len() as u64,
                kind: BlobKind::Content,
                digest: None,
            },
            ExportBlob {
                path: plugin_rel.clone(),
                sha256: sha256_hex(plugin_bytes),
                size: plugin_bytes.len() as u64,
                kind: BlobKind::Plugin,
                digest: Some(plugin_digest.clone()),
            },
        ];
        let bytes = write_archive(
            &manifest,
            &[
                (&blob_archive_path(&rel), content.as_slice()),
                (&blob_archive_path(&plugin_rel), plugin_bytes.as_slice()),
            ],
        )
        .await;

        let mut reader = ArchiveReader::open(bytes.as_slice()).await.unwrap();
        let mut tables = Vec::new();
        let mut blobs = Vec::new();
        while let Some(entry) = reader.next_entry().await.unwrap() {
            let mut data = Vec::new();
            let mut chunk = [0_u8; 7];
            loop {
                let count = reader.read_chunk(&mut chunk).await.unwrap();
                if count == 0 {
                    break;
                }
                data.extend_from_slice(&chunk[..count]);
            }
            match entry.kind {
                ArchiveEntryKind::Table(name) => tables.push((name, entry.size, sha256_hex(&data))),
                ArchiveEntryKind::Blob(path) => blobs.push((path, entry.size, data)),
                ArchiveEntryKind::Manifest => {
                    assert_eq!(entry.path, MANIFEST_PATH);
                    let parsed: ExportManifest = serde_json::from_slice(&data).unwrap();
                    assert_eq!(parsed, manifest);
                    validate_manifest(&parsed).unwrap();
                }
            }
        }
        reader.finish().await.unwrap();
        assert_eq!(tables.len(), EXPORT_TABLES.len());
        assert_eq!(
            tables
                .iter()
                .map(|(name, _, _)| name.as_str())
                .collect::<Vec<_>>(),
            EXPORT_TABLES.to_vec()
        );
        let row_line: &[u8] = b"{\"row\":1}\n";
        assert!(
            tables
                .iter()
                .all(|(_, size, hash)| *size == row_line.len() as u64
                    && *hash == sha256_hex(row_line))
        );
        assert_eq!(blobs.len(), 2);
        assert_eq!(blobs[0].1, content.len() as u64);
        assert_eq!(blobs[0].2, content.to_vec());
    }

    #[tokio::test]
    async fn reader_rejects_traversal_symlink_unknown_and_manifest_order() {
        use flate2::Compression;
        use flate2::write::GzEncoder;

        fn tar_gz(entries: &[(&str, u8, &[u8])]) -> Vec<u8> {
            let mut archive = tar::Builder::new(Vec::new());
            for (path, typeflag, data) in entries {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o644);
                header.set_uid(0);
                header.set_gid(0);
                header.set_mtime(0);
                header.set_entry_type(match typeflag {
                    b'2' => tar::EntryType::Symlink,
                    b'5' => tar::EntryType::Directory,
                    _ => tar::EntryType::Regular,
                });
                // Write raw path bytes so traversal/absolute/backslash cases
                // reach the reader instead of being refused by tar::Header.
                let name = header.as_mut_bytes();
                name[..path.len()].copy_from_slice(path.as_bytes());
                name[path.len()] = 0;
                if *typeflag == b'L' {
                    // Raw long-name typeflag; set_path would keep the path.
                    header.as_mut_bytes()[156] = b'L';
                }
                header.set_cksum();
                archive.append(&header, *data).unwrap();
            }
            let raw = archive.into_inner().unwrap();
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            std::io::Write::write_all(&mut encoder, &raw).unwrap();
            encoder.finish().unwrap()
        }

        let regular: &[u8] = b"{}";
        type BadEntry<'a> = (&'a str, u8, &'a [u8]);
        type BadCase<'a> = (&'a str, Vec<BadEntry<'a>>);
        let cases: Vec<BadCase<'_>> = vec![
            ("traversal", vec![("../escape", b'0', regular)]),
            ("absolute", vec![("/etc/passwd", b'0', regular)]),
            ("backslash", vec![("data\\messages.jsonl", b'0', regular)]),
            ("unknown table", vec![("data/secrets.jsonl", b'0', regular)]),
            ("unknown root", vec![("other.json", b'0', regular)]),
            ("symlink", vec![("data/messages.jsonl", b'2', regular)]),
            ("directory", vec![("data/", b'5', &[])]),
            ("weird type", vec![("data/messages.jsonl", b'L', regular)]),
            (
                "duplicate",
                vec![
                    ("data/messages.jsonl", b'0', regular),
                    ("data/messages.jsonl", b'0', regular),
                ],
            ),
            (
                "after manifest",
                vec![
                    ("manifest.json", b'0', regular),
                    ("data/messages.jsonl", b'0', regular),
                ],
            ),
        ];
        for (name, entries) in cases {
            let bytes = tar_gz(&entries);
            let result = async {
                let mut reader = ArchiveReader::open(bytes.as_slice()).await?;
                while let Some(header) = reader.next_entry().await? {
                    if matches!(header.kind, ArchiveEntryKind::Table(_)) {
                        let mut chunk = [0_u8; 8];
                        loop {
                            if reader.read_chunk(&mut chunk).await? == 0 {
                                break;
                            }
                        }
                    }
                }
                Ok::<(), TransferError>(())
            }
            .await;
            assert!(result.is_err(), "case {name} should be rejected");
        }
    }

    #[tokio::test]
    async fn reader_rejects_truncation_bad_crc_and_trailing_data() {
        let manifest = manifest();
        let bytes = write_archive(&manifest, &[]).await;
        // Truncated gzip stream.
        let truncated = &bytes[..bytes.len() - 12];
        let mut reader = ArchiveReader::open(truncated).await.unwrap();
        let mut failed = false;
        loop {
            match reader.next_entry().await {
                Ok(Some(entry)) => {
                    let mut chunk = [0_u8; 16];
                    while reader.read_chunk(&mut chunk).await.unwrap() > 0 {}
                    let _ = entry;
                }
                Ok(None) => break,
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        assert!(failed, "truncated archive must fail");

        // Flipped CRC byte in the trailer.
        let mut corrupt = bytes.clone();
        let last = corrupt.len() - 8;
        corrupt[last] ^= 0xff;
        let mut reader = ArchiveReader::open(corrupt.as_slice()).await.unwrap();
        let mut failed = false;
        loop {
            match reader.next_entry().await {
                Ok(Some(_)) => {
                    let mut chunk = [0_u8; 64];
                    while reader.read_chunk(&mut chunk).await.unwrap() > 0 {}
                }
                Ok(None) => break,
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        assert!(failed, "bad CRC must fail");

        // Trailing bytes after the gzip stream.
        let mut trailing = bytes.clone();
        trailing.extend_from_slice(b"extra");
        let mut reader = ArchiveReader::open(trailing.as_slice()).await.unwrap();
        let mut failed = false;
        loop {
            match reader.next_entry().await {
                Ok(Some(_)) => {
                    let mut chunk = [0_u8; 256];
                    while reader.read_chunk(&mut chunk).await.unwrap() > 0 {}
                }
                Ok(None) => break,
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        assert!(failed, "trailing bytes must fail");
    }

    #[tokio::test]
    async fn writer_enforces_the_reader_archive_limits() {
        let writer = ArchiveWriter::new(Vec::new()).await.unwrap();
        assert_eq!(writer.compressed_limit, MAX_ARCHIVE_COMPRESSED_BYTES);
        assert_eq!(writer.uncompressed_limit, MAX_ARCHIVE_DECOMPRESSED_BYTES);
        assert_eq!(writer.max_entries, MAX_ARCHIVE_ENTRIES);
        assert_eq!(writer.compressed_total, GZIP_HEADER.len() as u64);

        // Entry count cap.
        let mut writer = ArchiveWriter::new(Vec::new()).await.unwrap();
        writer.max_entries = 1;
        writer
            .append_entry_bytes("data/messages.jsonl", b"{}\n")
            .await
            .unwrap();
        let error = writer
            .append_entry_bytes("data/threads.jsonl", b"{}\n")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("too many entries"), "{error}");

        // Decompressed total cap (tar header already exceeds the lowered cap).
        let mut writer = ArchiveWriter::new(Vec::new()).await.unwrap();
        writer.uncompressed_limit = 16;
        let error = writer
            .begin_entry("data/messages.jsonl", 0)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("uncompressed bytes"), "{error}");

        // Compressed output cap: gzip header, deflate stream, and trailer all
        // count against the same byte budget the strict reader enforces.
        let mut writer = ArchiveWriter::new(Vec::new()).await.unwrap();
        writer.compressed_limit = 64;
        let data: Vec<u8> = (0..8192_u32)
            .map(|index| (index.wrapping_mul(37) % 251) as u8)
            .collect();
        let manifest = manifest();
        let error = match writer
            .append_entry_bytes("data/messages.jsonl", &data)
            .await
        {
            Ok(()) => match writer.append_manifest(&manifest).await {
                Ok(()) => writer
                    .finish()
                    .await
                    .expect_err("the compressed cap must trip before finish succeeds"),
                Err(error) => error,
            },
            Err(error) => error,
        };
        assert!(
            error.to_string().contains("compressed archive exceeds"),
            "{error}"
        );
    }

    #[test]
    fn manifest_validation_rejects_malformed_lists_and_blobs() {
        let valid = manifest();
        validate_manifest(&valid).unwrap();

        let mut wrong_format = valid.clone();
        wrong_format.format = "neha-space-export/2".to_owned();
        assert!(validate_manifest(&wrong_format).is_err());

        let mut pre_floor = valid.clone();
        pre_floor.meta.min_reader_version = MIN_TRANSFER_READER_VERSION - 1;
        let error = validate_manifest(&pre_floor).unwrap_err();
        assert!(error.to_string().contains("min_reader_version"), "{error}");

        let mut at_floor = valid.clone();
        at_floor.meta.min_reader_version = MIN_TRANSFER_READER_VERSION;
        validate_manifest(&at_floor).unwrap();

        let mut wrong_order = valid.clone();
        wrong_order.tables.swap(0, 1);
        assert!(validate_manifest(&wrong_order).is_err());

        let mut missing_table = valid.clone();
        missing_table.tables.pop();
        assert!(validate_manifest(&missing_table).is_err());

        let mut bad_blob = valid.clone();
        bad_blob.blobs.push(ExportBlob {
            path: "00/".to_owned() + &"a".repeat(64),
            sha256: "b".repeat(64),
            size: 3,
            kind: BlobKind::Content,
            digest: None,
        });
        assert!(validate_manifest(&bad_blob).is_err());

        let mut bad_plugin = valid.clone();
        bad_plugin.blobs.push(ExportBlob {
            path: plugin_blob_path(&"c".repeat(64)).unwrap(),
            sha256: "d".repeat(64),
            size: 3,
            kind: BlobKind::Plugin,
            digest: None,
        });
        assert!(validate_manifest(&bad_plugin).is_err());
    }

    #[test]
    fn path_classification_accepts_only_the_whitelist_shapes() {
        assert_eq!(
            classify_archive_path("manifest.json").unwrap(),
            ArchiveEntryKind::Manifest
        );
        assert_eq!(
            classify_archive_path("data/account_identities.jsonl").unwrap(),
            ArchiveEntryKind::Table("account_identities".to_owned())
        );
        let sha = "ab".repeat(32);
        let rel = format!("ab/{sha}");
        assert_eq!(
            classify_archive_path(&format!("blobs/{rel}")).unwrap(),
            ArchiveEntryKind::Blob(rel)
        );
        let plugin = plugin_blob_path(&"cd".repeat(32)).unwrap();
        assert_eq!(
            classify_archive_path(&format!("blobs/{plugin}")).unwrap(),
            ArchiveEntryKind::Blob(plugin)
        );
        for bad in [
            "",
            "/manifest.json",
            "data/../messages.jsonl",
            "data/messages.jsonl/",
            "data/messages.json",
            "data/unknown.jsonl",
            "blobs/../x",
            "blobs/ab/short",
            "blobs/plugins/not-a-digest.tar.gz",
            "blobs/ab/../escape",
            "data/messages.jsonl\\x",
        ] {
            assert!(
                classify_archive_path(bad).is_err(),
                "{bad:?} must be rejected"
            );
        }
    }
}
