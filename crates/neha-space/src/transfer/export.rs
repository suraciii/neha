//! Export side of `neha-space-export/1`.
//!
//! Both backends export the same 45 whitelisted business tables as JSONL
//! objects whose keys are canonical column names (never `space_id`) and whose
//! values are JSON strings, integers, or `null`. Secrets and credentials are
//! stripped or replaced before a row is recorded:
//!
//! * `accounts.password_hash` becomes [`PASSWORD_HASH_PLACEHOLDER`],
//! * `vault_entries.sealed_id` becomes `null`,
//! * `space_users.authenticator` becomes `0`,
//! * only the source Owner's `account_identities` row is kept.
//!
//! Every referenced content blob and installed Plugin archive is read,
//! verified against its recorded SHA-256/digest, and written in chunks. The
//! archive and table spools are assembled inside a private, uniquely named
//! sibling staging directory (`0700` on Unix, created with an atomic
//! `create_dir`) using no-follow `create_new` files, then atomically renamed
//! to `to` only after the manifest is written and the file is synced; any
//! failure removes the staging directory and everything in it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
#[cfg(feature = "postgres")]
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(feature = "postgres")]
use futures_util::StreamExt as _;
use futures_util::TryStreamExt as _;
use neha::id::Id;
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use sqlx::{Connection as _, Row as _};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::format::{
    self, ArchiveWriter, BlobKind, EXPORT_FORMAT, EXPORT_TABLES, ExportBlob, ExportManifest,
    ExportMeta, ExportSource, ExportSummary, ExportTable, MAX_ARCHIVE_ENTRIES, MAX_BLOB_BYTES,
    MAX_IMPORT_ACCOUNTS, MAX_IMPORT_ACTIVE_RUNS, MAX_IMPORT_ROWS, MAX_IMPORT_SPACE_USERS,
    MAX_JSONL_LINE_BYTES, MAX_MANIFEST_BLOBS, MAX_PLUGIN_BLOB_BYTES, MAX_TABLE_ENTRY_BYTES,
    PASSWORD_HASH_PLACEHOLDER, STRIPPED_TABLES, SpaceExportMeta, TransferError, blob_archive_path,
    content_blob_path, hex_lower, is_sha256_hex, plugin_blob_path, sha256_hex, table_archive_path,
};
#[cfg(feature = "postgres")]
use neha_blob::blobs::{BlobStream, Blobs, BlobsError};
use neha_record::projection::ProjectionTrust;
use neha_record_sql::db::DbExec;
use neha_record_sql::schema::SCHEMA_VERSION;
use neha_record_sql::store::SqlError;
use neha_record_sql::store::projection_metadata::read_projection_metadata;

const CHUNK_BYTES: usize = 64 * 1024;

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColumnKind {
    Text,
    BigInt,
    Integer,
}

#[derive(Clone, Debug)]
struct ColumnSpec {
    name: String,
    kind: ColumnKind,
}

struct RawSourceMeta {
    schema_version: i64,
    space_scope: Option<String>,
    last_seq: Option<String>,
    floor_seq: Option<String>,
    used_bot_workspace_dirs: Vec<String>,
    min_reader_version: Option<String>,
}

struct SpooledExport {
    export_meta: ExportMeta,
    tables: Vec<ExportTable>,
    spool_paths: Vec<PathBuf>,
    /// Content-addressed blob SHA-256 -> size recorded by a referring table
    /// row, when that table records one (`files`, `file_scopes`, `pages`, and
    /// `page_versions` carry a `size` column beside `sha256`).
    content_blobs: BTreeMap<String, Option<u64>>,
    plugin_digests: BTreeSet<String>,
    /// Source non-terminal `runs` rows normalized to cancelled on export.
    active_runs: usize,
}

pub(crate) struct ExportGuard {
    staging: PathBuf,
    partial: PathBuf,
    cleaned: AtomicBool,
}

impl ExportGuard {
    fn new(staging: PathBuf) -> Self {
        let partial = staging.join("archive.partial");
        Self {
            staging,
            partial,
            cleaned: AtomicBool::new(false),
        }
    }

    fn spool_path(&self, table: &str) -> PathBuf {
        self.staging.join(format!("{table}.spool"))
    }

    fn partial_path(&self) -> &Path {
        &self.partial
    }

    /// Removes the staging directory on the blocking pool and waits for it.
    ///
    /// Idempotent across the explicit cleanup and the [`Drop`] fallback.
    pub(crate) async fn cleanup(&self) {
        let Some(staging) = self.take_cleanup() else {
            return;
        };
        let _ = tokio::task::spawn_blocking(move || {
            let _ = std::fs::remove_dir_all(staging);
        })
        .await;
    }

    fn take_cleanup(&self) -> Option<PathBuf> {
        if self.cleaned.swap(true, Ordering::AcqRel) {
            return None;
        }
        Some(self.staging.clone())
    }
}

/// Phase-1 validated snapshot spools and staging directory ready for Phase-2
/// archive writing (either to a file or to an async HTTP response stream).
pub(crate) struct PreparedExport {
    meta: SpaceExportMeta,
    spooled: SpooledExport,
    guard: ExportGuard,
}

/// Owned snapshot metadata and spool paths passed to [`write_archive_to_writer`].
pub(crate) struct StreamingExport {
    meta: SpaceExportMeta,
    spooled: SpooledExport,
}

impl PreparedExport {
    /// Separates the staging guard so callers can share ownership between a
    /// background archive writer and a streaming response body.
    pub(crate) fn into_streaming(self) -> (StreamingExport, ExportGuard) {
        (
            StreamingExport {
                meta: self.meta,
                spooled: self.spooled,
            },
            self.guard,
        )
    }
}

impl Drop for ExportGuard {
    fn drop(&mut self) {
        let Some(staging) = self.take_cleanup() else {
            return;
        };
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn_blocking(move || {
                    let _ = std::fs::remove_dir_all(staging);
                });
            }
            Err(_) => {
                let _ = std::fs::remove_dir_all(staging);
            }
        }
    }
}

/// Opens a new archive or spool file without following an existing final
/// path component (`O_CREAT | O_EXCL`; a precreated symlink or file is refused).
async fn create_new_export_file(path: &Path) -> std::io::Result<tokio::fs::File> {
    tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await
}

fn create_private_staging_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        builder.create(path)?;
        if let Err(error) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)) {
            let _ = std::fs::remove_dir(path);
            return Err(error);
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(path)
    }
}

struct TableSink {
    file: tokio::io::BufWriter<tokio::fs::File>,
    hasher: Sha256,
    rows: u64,
    bytes: u64,
}

impl TableSink {
    async fn open(path: &Path) -> Result<Self, TransferError> {
        let file = create_new_export_file(path).await?;
        Ok(Self {
            file: tokio::io::BufWriter::new(file),
            hasher: Sha256::new(),
            rows: 0,
            bytes: 0,
        })
    }

    async fn write_row(
        &mut self,
        table: &str,
        row: &Map<String, Value>,
    ) -> Result<(), TransferError> {
        let mut line = serde_json::to_vec(row).map_err(|error| {
            TransferError::source(format!("cannot encode one {table} row as JSON: {error}"))
        })?;
        if line.len() + 1 > MAX_JSONL_LINE_BYTES {
            return Err(TransferError::source(format!(
                "a {table} row exceeds the {MAX_JSONL_LINE_BYTES}-byte JSONL line limit"
            )));
        }
        line.push(b'\n');
        let next = self
            .bytes
            .checked_add(line.len() as u64)
            .ok_or_else(|| TransferError::source("table JSONL size overflow"))?;
        if next > MAX_TABLE_ENTRY_BYTES {
            return Err(TransferError::source(format!(
                "table {table} exceeds the {MAX_TABLE_ENTRY_BYTES}-byte table limit"
            )));
        }
        self.bytes = next;
        self.rows += 1;
        self.hasher.update(&line);
        self.file.write_all(&line).await?;
        Ok(())
    }

    async fn finish(mut self, table: &str) -> Result<ExportTable, TransferError> {
        self.file.flush().await?;
        let file = self.file.into_inner();
        drop(file);
        Ok(ExportTable {
            name: table.to_owned(),
            rows: self.rows,
            bytes: self.bytes,
            sha256: hex_lower(&self.hasher.finalize()),
        })
    }
}

fn quote_ident(name: &str) -> String {
    let mut quoted = String::with_capacity(name.len() + 2);
    quoted.push('"');
    for ch in name.chars() {
        if ch == '"' {
            quoted.push('"');
        }
        quoted.push(ch);
    }
    quoted.push('"');
    quoted
}

fn now_micros() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_micros()).ok())
        .unwrap_or(0)
}

fn validate_export_destination(to: &Path) -> Result<(), TransferError> {
    if to.as_os_str().is_empty() || to.file_name().is_none() {
        return Err(TransferError::InvalidDestination(format!(
            "export destination {} has no file name",
            to.display()
        )));
    }
    match std::fs::symlink_metadata(to) {
        Ok(metadata) => {
            let file_type = metadata.file_type();
            if file_type.is_symlink() {
                return Err(TransferError::InvalidDestination(format!(
                    "export destination {} is a symbolic link",
                    to.display()
                )));
            }
            if file_type.is_dir() {
                return Err(TransferError::InvalidDestination(format!(
                    "export destination {} is a directory",
                    to.display()
                )));
            }
            if !file_type.is_file() {
                return Err(TransferError::InvalidDestination(format!(
                    "export destination {} is not a regular file",
                    to.display()
                )));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(TransferError::InvalidDestination(format!(
                "cannot inspect export destination {}: {error}",
                to.display()
            )));
        }
    }
    Ok(())
}

fn prepare_staging_dir(parent: &Path) -> Result<ExportGuard, TransferError> {
    std::fs::create_dir_all(parent).map_err(|error| {
        TransferError::InvalidDestination(format!(
            "cannot create export directory {}: {error}",
            parent.display()
        ))
    })?;
    for _ in 0..16 {
        let staging = parent.join(format!(".export-staging-{}", Id::new()));
        match create_private_staging_dir(&staging) {
            Ok(()) => return Ok(ExportGuard::new(staging)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(TransferError::InvalidDestination(format!(
                    "cannot create export staging directory in {}: {error}",
                    parent.display()
                )));
            }
        }
    }
    Err(TransferError::InvalidDestination(format!(
        "cannot allocate a private export staging directory in {}",
        parent.display()
    )))
}

fn prepare_destination(to: &Path) -> Result<ExportGuard, TransferError> {
    validate_export_destination(to)?;
    let parent = to
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    prepare_staging_dir(parent)
}

fn validate_sensitive_columns(
    columns: &BTreeMap<String, Vec<ColumnSpec>>,
) -> Result<(), TransferError> {
    const REQUIRED: &[(&str, &str)] = &[
        ("accounts", "password_hash"),
        ("vault_entries", "sealed_id"),
        ("space_users", "authenticator"),
        ("space_users", "role"),
        ("space_users", "user_id"),
        ("account_identities", "account_id"),
        ("files", "sha256"),
        ("files", "size"),
        ("file_scopes", "sha256"),
        ("file_scopes", "size"),
        ("pages", "sha256"),
        ("pages", "size"),
        ("page_versions", "sha256"),
        ("page_versions", "size"),
        ("run_actions", "image_sha256"),
        ("run_actions", "script_sha256"),
        ("skills", "scripts_json"),
        ("skills", "references_json"),
        ("skills", "assets_json"),
        ("approvals", "card_json"),
        ("plugins", "digest"),
    ];
    for (table, column) in REQUIRED {
        let present = columns
            .get(*table)
            .is_some_and(|specs| specs.iter().any(|spec| spec.name == *column));
        if !present {
            return Err(TransferError::source(format!(
                "source table {table} is missing required column {column}"
            )));
        }
    }
    Ok(())
}

fn apply_export_redaction(
    table: &str,
    owner_id: &str,
    mut row: Map<String, Value>,
) -> Result<Option<Map<String, Value>>, TransferError> {
    match table {
        "accounts" => {
            if !row.contains_key("password_hash") {
                return Err(TransferError::source(
                    "accounts row has no password_hash column",
                ));
            }
            row.insert(
                "password_hash".to_owned(),
                Value::String(PASSWORD_HASH_PLACEHOLDER.to_owned()),
            );
        }
        "vault_entries" => {
            if !row.contains_key("sealed_id") {
                return Err(TransferError::source(
                    "vault_entries row has no sealed_id column",
                ));
            }
            row.insert("sealed_id".to_owned(), Value::Null);
        }
        "space_users" => {
            if !row.contains_key("authenticator") {
                return Err(TransferError::source(
                    "space_users row has no authenticator column",
                ));
            }
            row.insert(
                "authenticator".to_owned(),
                Value::Number(serde_json::Number::from(0)),
            );
        }
        "account_identities" => {
            let account_id = row
                .get("account_id")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    TransferError::source("account_identities row has no string account_id")
                })?;
            if account_id != owner_id {
                return Ok(None);
            }
        }
        _ => {}
    }
    Ok(Some(row))
}

/// The active (non-terminal) Runs found in the source snapshot.
///
/// `active_runs`, `active_run_entries`, and run continuations are never
/// exported, so a non-terminal `runs` row would otherwise become a dangling
/// active reference in the archive and fail target hydration. Export rewrites
/// every non-terminal Run into the same terminal shape a cancelled Run has
/// (with its in-flight waits, actions, bindings, and ephemeral Vault entries
/// settled) so the archive is self-consistent and deterministic.
#[derive(Default)]
struct RunNormalization {
    run_ids: BTreeSet<String>,
}

impl RunNormalization {
    fn is_empty(&self) -> bool {
        self.run_ids.is_empty()
    }

    fn contains(&self, run_id: &str) -> bool {
        self.run_ids.contains(run_id)
    }
}

fn row_text<'a>(
    table: &str,
    row: &'a Map<String, Value>,
    column: &str,
) -> Result<&'a str, TransferError> {
    row.get(column)
        .and_then(Value::as_str)
        .ok_or_else(|| TransferError::source(format!("{table} row has no string {column} column")))
}

fn row_optional_text<'a>(
    table: &str,
    row: &'a Map<String, Value>,
    column: &str,
) -> Result<Option<&'a str>, TransferError> {
    match row.get(column) {
        Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.as_str())),
        Some(other) => Err(TransferError::source(format!(
            "{table}.{column} is neither null nor a string: {other}"
        ))),
        None => Err(TransferError::source(format!(
            "{table} row has no {column} column"
        ))),
    }
}

fn row_int(table: &str, row: &Map<String, Value>, column: &str) -> Result<i64, TransferError> {
    row.get(column)
        .and_then(Value::as_i64)
        .ok_or_else(|| TransferError::source(format!("{table} row has no integer {column} column")))
}

fn set_row_text(row: &mut Map<String, Value>, column: &str, value: &str) {
    row.insert(column.to_owned(), Value::String(value.to_owned()));
}

fn set_row_int(row: &mut Map<String, Value>, column: &str, value: i64) {
    row.insert(column.to_owned(), Value::Number(value.into()));
}

fn set_row_null(row: &mut Map<String, Value>, column: &str) {
    row.insert(column.to_owned(), Value::Null);
}

/// Rewrites non-terminal Run rows and every active reference to them into a
/// consistent terminal (cancelled) shape. Returns `false` when the row itself
/// must not be exported (a one-off Vault entry owned by a dead Run).
fn normalize_export_row(
    table: &str,
    row: &mut Map<String, Value>,
    runs: &RunNormalization,
) -> Result<bool, TransferError> {
    if runs.is_empty() {
        return Ok(true);
    }
    match table {
        "runs" => {
            let active = runs.contains(row_text("runs", row, "run_id")?);
            if active {
                // Mirror RunFinished(Cancelled): terminal status, every wait
                // slot cleared, no reply or error fabricated. `finished_at`
                // stays as recorded (null for a Run that never finished) so
                // the output is deterministic.
                set_row_text(row, "status", "cancelled");
                for column in [
                    "approval_id",
                    "question_id",
                    "vault_request_id",
                    "waiting_json",
                    "reply_id",
                    "error",
                ] {
                    set_row_null(row, column);
                }
            }
        }
        "run_actions" => {
            let active = runs.contains(row_text("run_actions", row, "run_id")?);
            if active {
                // A cancelled Run's unfinished actions receive the same
                // ActionFinished(unknown) stop_run_drafts records: a terminal
                // result with no output or image.
                if row_int("run_actions", row, "finished")? == 0 {
                    set_row_int(row, "finished", 1);
                    set_row_text(row, "status", "unknown");
                    set_row_text(row, "output", "");
                    set_row_int(row, "truncated", 0);
                    set_row_int(row, "omitted_bytes", 0);
                    set_row_null(row, "error");
                    set_row_null(row, "shell_json");
                    set_row_null(row, "image_sha256");
                }
                // RunFinished drops the Run's screenshot generations.
                set_row_null(row, "screenshot_generation");
            }
        }
        "approvals" => {
            let expire = runs.contains(row_text("approvals", row, "run_id")?)
                && matches!(row.get("decided"), Some(Value::Null))
                && row_int("approvals", row, "expired")? == 0;
            if expire {
                // A stopped Run expires an undecided Approval.
                set_row_int(row, "expired", 1);
            }
        }
        "questions" => {
            let close = runs.contains(row_text("questions", row, "run_id")?)
                && matches!(row.get("decision_json"), Some(Value::Null))
                && row_int("questions", row, "expired")? == 0
                && row_int("questions", row, "closed")? == 0;
            if close {
                // RunFinished closes every still-pending Question of the Run.
                set_row_int(row, "closed", 1);
            }
        }
        "tasks" => {
            let bound = row_optional_text("tasks", row, "active_run_id")?
                .is_some_and(|active| runs.contains(active));
            if bound {
                // A cancelled Run releases its claimed/blocked Task.
                set_row_text(row, "state", "ready");
                set_row_null(row, "active_run_id");
                set_row_null(row, "claimed_by_id");
            }
        }
        "chats" => {
            let active = row_optional_text("chats", row, "active_run_id")?.is_some();
            let status = row_text("chats", row, "status")?.to_owned();
            let failed = row_int("chats", row, "failed")?;
            if active || matches!(status.as_str(), "working" | "waiting") {
                set_row_null(row, "active_run_id");
                set_row_null(row, "plan_json");
                set_row_null(row, "waiting_json");
                if matches!(status.as_str(), "working" | "waiting") {
                    set_row_text(row, "status", if failed != 0 { "failed" } else { "idle" });
                }
            }
        }
        "groups" => {
            let status = row_text("groups", row, "status")?.to_owned();
            let active_runs = row_text("groups", row, "active_runs_json")?.to_owned();
            if active_runs != "[]" || matches!(status.as_str(), "working" | "waiting") {
                set_row_text(row, "active_runs_json", "[]");
                if matches!(status.as_str(), "working" | "waiting") {
                    set_row_text(row, "status", "idle");
                }
            }
        }
        "threads" => {
            let status = row_text("threads", row, "last_run_status")?.to_owned();
            if matches!(status.as_str(), "working" | "waiting") {
                set_row_text(row, "last_run_status", "idle");
            }
        }
        "standing_firings" => {
            let active = row_optional_text("standing_firings", row, "run_id")?
                .is_some_and(|run_id| runs.contains(run_id));
            if active {
                set_row_text(row, "run_status", "cancelled");
                set_row_null(row, "run_error");
            }
        }
        "vault_entries" => {
            let ephemeral = row_optional_text("vault_entries", row, "ephemeral_run_id")?
                .is_some_and(|run_id| runs.contains(run_id));
            if ephemeral {
                // A finished Run removes its one-off Vault entries; never
                // export a dangling ephemeral Vault ref.
                return Ok(false);
            }
        }
        _ => {}
    }
    Ok(true)
}

fn validated_sha_ref<'a>(
    table: &str,
    column: &str,
    value: &'a Value,
) -> Result<&'a str, TransferError> {
    let digest = value.as_str().ok_or_else(|| {
        TransferError::source(format!("{table}.{column} is not a string: {value}"))
    })?;
    if !is_sha256_hex(digest) {
        return Err(TransferError::source(format!(
            "{table}.{column} is not a lowercase SHA-256: {digest:?}"
        )));
    }
    Ok(digest)
}

fn insert_sha_blob_ref(
    table: &str,
    column: &str,
    value: &Value,
    content_blobs: &mut BTreeMap<String, Option<u64>>,
) -> Result<(), TransferError> {
    let digest = validated_sha_ref(table, column, value)?;
    content_blobs.entry(digest.to_owned()).or_insert(None);
    Ok(())
}

fn insert_sized_sha_blob_ref(
    table: &str,
    column: &str,
    value: &Value,
    size: u64,
    content_blobs: &mut BTreeMap<String, Option<u64>>,
) -> Result<(), TransferError> {
    let digest = validated_sha_ref(table, column, value)?;
    match content_blobs.entry(digest.to_owned()) {
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert(Some(size));
        }
        std::collections::btree_map::Entry::Occupied(mut entry) => match *entry.get() {
            None => {
                entry.insert(Some(size));
            }
            Some(existing) if existing == size => {}
            Some(existing) => {
                return Err(TransferError::source(format!(
                    "{table}.{column} records size {size} for content blob {digest}, but another source row records {existing}"
                )));
            }
        },
    }
    Ok(())
}

fn row_recorded_blob_size(table: &str, row: &Map<String, Value>) -> Result<u64, TransferError> {
    let value = row
        .get("size")
        .ok_or_else(|| TransferError::source(format!("{table} row has no size column")))?;
    let size = value
        .as_i64()
        .ok_or_else(|| TransferError::source(format!("{table}.size is not an integer: {value}")))?;
    let size = u64::try_from(size)
        .map_err(|_| TransferError::source(format!("{table}.size is negative: {size}")))?;
    if size > MAX_BLOB_BYTES {
        return Err(TransferError::source(format!(
            "{table}.size {size} exceeds {MAX_BLOB_BYTES}"
        )));
    }
    Ok(size)
}

fn insert_optional_sha_blob_ref(
    table: &str,
    column: &str,
    value: &Value,
    content_blobs: &mut BTreeMap<String, Option<u64>>,
) -> Result<(), TransferError> {
    match value {
        Value::Null => Ok(()),
        other => insert_sha_blob_ref(table, column, other, content_blobs),
    }
}

/// Collects the content-addressed digest references stored inside one Skill
/// JSON column.
///
/// `scripts_json` is either the legacy JSON array of `SkillScript` or the
/// object `{ "scripts": [...], "script_safety_history": { "<name>\0<sha>": ... } }`.
/// `references_json` and `assets_json` are JSON arrays of `SkillFile`. Each
/// digest names bytes in the Space's File store. `SkillScript` and `SkillFile`
/// carry no size field, so these references record no expected byte length.
fn collect_skill_json_refs(
    table: &str,
    column: &str,
    text: &str,
    content_blobs: &mut BTreeMap<String, Option<u64>>,
) -> Result<(), TransferError> {
    let parsed: Value = serde_json::from_str(text).map_err(|error| {
        TransferError::source(format!("{table}.{column} is not valid JSON: {error}"))
    })?;
    let entries = if column == "scripts_json" {
        match parsed {
            Value::Array(entries) => entries,
            Value::Object(mut object) => {
                if let Some(history) = object.remove("script_safety_history") {
                    let history = history.as_object().ok_or_else(|| {
                        TransferError::source(format!(
                            "{table}.{column} script_safety_history is not an object"
                        ))
                    })?;
                    for key in history.keys() {
                        if let Some((_, digest)) = key.rsplit_once('\0')
                            && is_sha256_hex(digest)
                        {
                            content_blobs.entry(digest.to_owned()).or_insert(None);
                        }
                    }
                }
                match object.remove("scripts") {
                    Some(Value::Array(entries)) => entries,
                    _ => {
                        return Err(TransferError::source(format!(
                            "{table}.{column} object has no scripts array"
                        )));
                    }
                }
            }
            _ => {
                return Err(TransferError::source(format!(
                    "{table}.{column} is neither a scripts array nor a scripts object"
                )));
            }
        }
    } else {
        match parsed {
            Value::Array(entries) => entries,
            _ => {
                return Err(TransferError::source(format!(
                    "{table}.{column} is not a JSON array"
                )));
            }
        }
    };
    for entry in entries {
        let object = entry.as_object().ok_or_else(|| {
            TransferError::source(format!("{table}.{column} contains a non-object entry"))
        })?;
        let digest = object.get("sha256").ok_or_else(|| {
            TransferError::source(format!("{table}.{column} entry has no sha256"))
        })?;
        insert_sha_blob_ref(table, column, digest, content_blobs)?;
    }
    Ok(())
}

fn collect_blob_refs(
    table: &str,
    row: &Map<String, Value>,
    content_blobs: &mut BTreeMap<String, Option<u64>>,
    plugin_digests: &mut BTreeSet<String>,
) -> Result<(), TransferError> {
    match table {
        "files" | "file_scopes" | "pages" | "page_versions" => {
            let value = row.get("sha256").ok_or_else(|| {
                TransferError::source(format!("{table} row has no sha256 column"))
            })?;
            let size = row_recorded_blob_size(table, row)?;
            insert_sized_sha_blob_ref(table, "sha256", value, size, content_blobs)?;
        }
        "run_actions" => {
            for column in ["image_sha256", "script_sha256"] {
                let value = row.get(column).ok_or_else(|| {
                    TransferError::source(format!("run_actions row has no {column} column"))
                })?;
                insert_optional_sha_blob_ref(table, column, value, content_blobs)?;
            }
        }
        "skills" => {
            for column in ["scripts_json", "references_json", "assets_json"] {
                let value = row.get(column).ok_or_else(|| {
                    TransferError::source(format!("skills row has no {column} column"))
                })?;
                let text = value.as_str().ok_or_else(|| {
                    TransferError::source(format!("skills.{column} is not a string: {value}"))
                })?;
                collect_skill_json_refs(table, column, text, content_blobs)?;
            }
        }
        "approvals" => {
            let value = row
                .get("card_json")
                .ok_or_else(|| TransferError::source("approvals row has no card_json column"))?;
            let text = value.as_str().ok_or_else(|| {
                TransferError::source(format!("approvals.card_json is not a string: {value}"))
            })?;
            // An approval card may name the skill script digest it was made
            // for. Historical cards are opaque text; only a valid JSON object
            // with a script_sha256 field contributes a blob reference. The
            // card carries no script size.
            if let Ok(parsed) = serde_json::from_str::<Value>(text)
                && let Some(digest) = parsed.get("script_sha256")
            {
                insert_optional_sha_blob_ref(
                    "approvals.card_json",
                    "script_sha256",
                    digest,
                    content_blobs,
                )?;
            }
        }
        "plugins" => {
            let value = row
                .get("digest")
                .ok_or_else(|| TransferError::source("plugins row has no digest column"))?;
            let digest = value.as_str().ok_or_else(|| {
                TransferError::source(format!("plugins.digest is not a string: {value}"))
            })?;
            if !is_sha256_hex(digest) {
                return Err(TransferError::source(format!(
                    "plugins.digest is not a lowercase SHA-256: {digest:?}"
                )));
            }
            plugin_digests.insert(digest.to_owned());
        }
        _ => {}
    }
    Ok(())
}

fn parse_required_seq(table: &str, key: &str, raw: Option<&str>) -> Result<i64, TransferError> {
    let raw = raw.ok_or_else(|| {
        TransferError::source(format!("source Space meta({table} / {key}) row is missing"))
    })?;
    let value: i64 = raw
        .parse()
        .map_err(|_| TransferError::source(format!("{table}.{key} is not an integer: {raw:?}")))?;
    if value < 0 {
        return Err(TransferError::source(format!(
            "{table}.{key} is negative: {value}"
        )));
    }
    Ok(value)
}

fn resolve_export_meta(
    meta: &SpaceExportMeta,
    raw: RawSourceMeta,
) -> Result<ExportMeta, TransferError> {
    if meta.schema_version != SCHEMA_VERSION {
        return Err(TransferError::source(format!(
            "requested source schema_version {} is not this build's {SCHEMA_VERSION}",
            meta.schema_version
        )));
    }
    if raw.schema_version != SCHEMA_VERSION {
        return Err(TransferError::source(format!(
            "source Space schema version {} is not this build's {SCHEMA_VERSION}",
            raw.schema_version
        )));
    }
    let scope_raw = raw
        .space_scope
        .as_deref()
        .ok_or_else(|| TransferError::source("source Space meta has no space_scope"))?;
    let scope: Id = scope_raw.parse().map_err(|error| {
        TransferError::source(format!("source space_scope is invalid: {error}"))
    })?;
    if scope != meta.space_id {
        return Err(TransferError::source(format!(
            "source space_scope {scope} does not match the requested Space {}",
            meta.space_id
        )));
    }
    let last_seq = parse_required_seq("meta", "last_seq", raw.last_seq.as_deref())?;
    let floor_seq = match raw.floor_seq.as_deref() {
        None => 0,
        Some(value) => parse_required_seq("meta", "floor_seq", Some(value))?,
    };
    if floor_seq > last_seq {
        return Err(TransferError::source(format!(
            "source meta.floor_seq {floor_seq} exceeds last_seq {last_seq}"
        )));
    }
    let min_reader_raw = raw
        .min_reader_version
        .as_deref()
        .ok_or_else(|| TransferError::source("source Space meta has no min_reader_version"))?;
    let min_reader_version: i64 = min_reader_raw.parse().map_err(|_| {
        TransferError::source(format!(
            "source meta.min_reader_version is not an integer: {min_reader_raw:?}"
        ))
    })?;
    if !(0..=SCHEMA_VERSION).contains(&min_reader_version) {
        return Err(TransferError::source(format!(
            "source meta.min_reader_version {min_reader_version} is outside 0..={SCHEMA_VERSION}"
        )));
    }
    let used_bot_workspace_dirs = raw.used_bot_workspace_dirs;
    for directory in &used_bot_workspace_dirs {
        if directory.is_empty()
            || directory.len() > 255
            || directory.contains('\0')
            || directory.contains('/')
            || directory.contains('\\')
        {
            return Err(TransferError::source(format!(
                "source used_bot_workspace_dirs contains an invalid folder name {directory:?}"
            )));
        }
    }
    Ok(ExportMeta {
        schema_version: SCHEMA_VERSION,
        min_reader_version,
        last_seq,
        floor_seq,
        projection_seq: last_seq,
        hot_state_manifest_version: neha_record::projection::HOT_STATE_MANIFEST_VERSION.to_owned(),
        max_authority_kind_version: neha_record::projection::MAX_AUTHORITY_KIND_VERSION.to_string(),
        used_bot_workspace_dirs,
    })
}

/// Owned source blob handle for background streaming archive assembly.
pub(crate) enum OwnedBlobSource {
    Local {
        root: PathBuf,
    },
    #[cfg(feature = "postgres")]
    Store(Arc<Blobs>),
}

impl OwnedBlobSource {
    fn as_ref(&self) -> BlobSource<'_> {
        match self {
            Self::Local { root } => BlobSource::Local { root },
            #[cfg(feature = "postgres")]
            Self::Store(blobs) => BlobSource::Store(blobs.as_ref()),
        }
    }
}

/// The source blob store an export reads from.
enum BlobSource<'a> {
    Local {
        root: &'a Path,
    },
    #[cfg(feature = "postgres")]
    Store(&'a Blobs),
}

#[cfg(feature = "postgres")]
fn map_blob_error(path: &str, error: BlobsError) -> TransferError {
    if error.is_missing() {
        TransferError::MissingBlob(path.to_owned())
    } else {
        TransferError::corrupt_blob(path, error.to_string())
    }
}

async fn read_plugin_archive(
    source: &BlobSource<'_>,
    digest: &str,
    rel: &str,
) -> Result<Vec<u8>, TransferError> {
    let bytes = match source {
        BlobSource::Local { root } => {
            let path = root.join("plugins").join(format!("{digest}.tar.gz"));
            let metadata = match tokio::fs::symlink_metadata(&path).await {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Err(TransferError::MissingBlob(rel.to_owned()));
                }
                Err(error) => return Err(TransferError::Io(error)),
            };
            if !metadata.file_type().is_file() {
                return Err(TransferError::corrupt_blob(
                    rel,
                    "plugin archive is not a regular file",
                ));
            }
            let size = metadata.len();
            if size == 0 || size > MAX_PLUGIN_BLOB_BYTES {
                return Err(TransferError::corrupt_blob(
                    rel,
                    format!("plugin archive size {size} is outside 1..={MAX_PLUGIN_BLOB_BYTES}"),
                ));
            }
            tokio::fs::read(&path).await.map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    TransferError::MissingBlob(rel.to_owned())
                } else {
                    TransferError::Io(error)
                }
            })?
        }
        #[cfg(feature = "postgres")]
        BlobSource::Store(blobs) => blobs
            .get_plugin_archive(digest)
            .await
            .map_err(|error| map_blob_error(rel, error))?,
    };
    if bytes.is_empty() || bytes.len() as u64 > MAX_PLUGIN_BLOB_BYTES {
        return Err(TransferError::corrupt_blob(
            rel,
            format!(
                "plugin archive size {} is outside 1..={MAX_PLUGIN_BLOB_BYTES}",
                bytes.len()
            ),
        ));
    }
    let files = neha_mcp::plugins::decode_stored_archive(&bytes).map_err(|error| {
        TransferError::corrupt_blob(rel, format!("plugin archive does not decode: {error}"))
    })?;
    if neha_mcp::plugins::digest(&files) != digest {
        return Err(TransferError::corrupt_blob(
            rel,
            "plugin archive file-map digest does not match the recorded plugins.digest",
        ));
    }
    Ok(bytes)
}

fn check_recorded_blob_size(
    rel: &str,
    actual: u64,
    recorded: Option<u64>,
) -> Result<(), TransferError> {
    if let Some(recorded) = recorded
        && recorded != actual
    {
        return Err(TransferError::source(format!(
            "content blob {rel} is {actual} bytes but a source row records {recorded} bytes"
        )));
    }
    Ok(())
}

async fn write_content_blob<W: tokio::io::AsyncWrite + Unpin>(
    source: &BlobSource<'_>,
    writer: &mut ArchiveWriter<W>,
    expected_sha: &str,
    recorded_size: Option<u64>,
) -> Result<u64, TransferError> {
    let rel = content_blob_path(expected_sha)
        .ok_or_else(|| TransferError::source(format!("invalid SHA-256 {expected_sha:?}")))?;
    let archive_path = blob_archive_path(&rel);
    match source {
        BlobSource::Local { root } => {
            let path = root.join(&rel);
            let metadata = match tokio::fs::symlink_metadata(&path).await {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Err(TransferError::MissingBlob(rel));
                }
                Err(error) => return Err(TransferError::Io(error)),
            };
            if !metadata.file_type().is_file() {
                return Err(TransferError::corrupt_blob(
                    &rel,
                    "content blob is not a regular file",
                ));
            }
            let size = metadata.len();
            if size > MAX_BLOB_BYTES {
                return Err(TransferError::corrupt_blob(
                    &rel,
                    format!("content blob size {size} exceeds {MAX_BLOB_BYTES}"),
                ));
            }
            let mut file = tokio::fs::File::open(&path).await.map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    TransferError::MissingBlob(rel.clone())
                } else {
                    TransferError::Io(error)
                }
            })?;
            writer.begin_entry(&archive_path, size).await?;
            let mut hasher = Sha256::new();
            let mut buffer = vec![0_u8; CHUNK_BYTES];
            let mut total = 0_u64;
            loop {
                let count = file.read(&mut buffer).await?;
                if count == 0 {
                    break;
                }
                total += count as u64;
                if total > size {
                    return Err(TransferError::corrupt_blob(
                        &rel,
                        "content blob grew while it was read",
                    ));
                }
                hasher.update(&buffer[..count]);
                writer.append_data(&buffer[..count]).await?;
            }
            if total != size {
                return Err(TransferError::corrupt_blob(
                    &rel,
                    format!("content blob changed size while it was read ({total} != {size})"),
                ));
            }
            writer.finish_entry().await?;
            let actual = hex_lower(&hasher.finalize());
            if actual != expected_sha {
                return Err(TransferError::corrupt_blob(
                    &rel,
                    format!("content hash {actual} does not match recorded {expected_sha}"),
                ));
            }
            check_recorded_blob_size(&rel, size, recorded_size)?;
            Ok(size)
        }
        #[cfg(feature = "postgres")]
        BlobSource::Store(blobs) => {
            let stream = blobs
                .get_stream(expected_sha)
                .await
                .map_err(|error| map_blob_error(&rel, error))?;
            match stream {
                BlobStream::Empty => {
                    writer.begin_entry(&archive_path, 0).await?;
                    writer.finish_entry().await?;
                    let empty = sha256_hex(b"");
                    if expected_sha != empty {
                        return Err(TransferError::corrupt_blob(
                            &rel,
                            format!("stored blob is empty but recorded {expected_sha}"),
                        ));
                    }
                    check_recorded_blob_size(&rel, 0, recorded_size)?;
                    Ok(0)
                }
                BlobStream::Read { length, mut stream } => {
                    if length > MAX_BLOB_BYTES {
                        return Err(TransferError::corrupt_blob(
                            &rel,
                            format!("content blob size {length} exceeds {MAX_BLOB_BYTES}"),
                        ));
                    }
                    writer.begin_entry(&archive_path, length).await?;
                    let mut hasher = Sha256::new();
                    let mut total = 0_u64;
                    while let Some(chunk) = stream.next().await {
                        let chunk = chunk.map_err(|error| {
                            TransferError::corrupt_blob(
                                &rel,
                                format!("content blob read failed: {error}"),
                            )
                        })?;
                        total += chunk.len() as u64;
                        if total > length {
                            return Err(TransferError::corrupt_blob(
                                &rel,
                                "content blob grew while it was read",
                            ));
                        }
                        hasher.update(&chunk);
                        writer.append_data(&chunk).await?;
                    }
                    if total != length {
                        return Err(TransferError::corrupt_blob(
                            &rel,
                            format!("content blob ended early ({total} != {length})"),
                        ));
                    }
                    writer.finish_entry().await?;
                    let actual = hex_lower(&hasher.finalize());
                    if actual != expected_sha {
                        return Err(TransferError::corrupt_blob(
                            &rel,
                            format!("content hash {actual} does not match recorded {expected_sha}"),
                        ));
                    }
                    check_recorded_blob_size(&rel, length, recorded_size)?;
                    Ok(length)
                }
            }
        }
    }
}

/// Enforces the same business-row caps the importer applies so a successful
/// export can never be refused by its own importer.
fn validate_import_caps(tables: &[ExportTable], active_runs: usize) -> Result<(), TransferError> {
    if active_runs > MAX_IMPORT_ACTIVE_RUNS {
        return Err(TransferError::source(format!(
            "source Space has more than {MAX_IMPORT_ACTIVE_RUNS} non-terminal runs"
        )));
    }
    let total_rows = tables
        .iter()
        .try_fold(0_u64, |total, table| total.checked_add(table.rows))
        .ok_or_else(|| TransferError::source("export row count overflow"))?;
    if total_rows > MAX_IMPORT_ROWS {
        return Err(TransferError::source(format!(
            "export carries more than {MAX_IMPORT_ROWS} table rows"
        )));
    }
    let accounts = tables
        .iter()
        .find(|table| table.name == "accounts")
        .map_or(0, |table| table.rows);
    if accounts > MAX_IMPORT_ACCOUNTS as u64 {
        return Err(TransferError::source(format!(
            "export carries more than {MAX_IMPORT_ACCOUNTS} accounts rows"
        )));
    }
    let space_users = tables
        .iter()
        .find(|table| table.name == "space_users")
        .map_or(0, |table| table.rows);
    if space_users > MAX_IMPORT_SPACE_USERS as u64 {
        return Err(TransferError::source(format!(
            "export carries more than {MAX_IMPORT_SPACE_USERS} space_users rows"
        )));
    }
    Ok(())
}

fn validate_spooled_caps(spooled: &SpooledExport) -> Result<(), TransferError> {
    let blob_count = spooled
        .content_blobs
        .len()
        .saturating_add(spooled.plugin_digests.len());
    if blob_count > MAX_MANIFEST_BLOBS {
        return Err(TransferError::source(format!(
            "export references more than {MAX_MANIFEST_BLOBS} blobs"
        )));
    }
    let entry_count = spooled
        .tables
        .len()
        .saturating_add(blob_count)
        .saturating_add(1);
    if entry_count > MAX_ARCHIVE_ENTRIES {
        return Err(TransferError::source(format!(
            "export needs more than {MAX_ARCHIVE_ENTRIES} archive entries"
        )));
    }
    validate_import_caps(&spooled.tables, spooled.active_runs)
}

async fn write_archive_body<W: tokio::io::AsyncWrite + Unpin>(
    meta: &SpaceExportMeta,
    spooled: SpooledExport,
    blobs: &BlobSource<'_>,
    output: W,
) -> Result<(W, ExportSummary), TransferError> {
    validate_spooled_caps(&spooled)?;
    let mut writer = ArchiveWriter::new(output).await?;
    for (table, spool_path) in spooled.tables.iter().zip(spooled.spool_paths.iter()) {
        let mut file = tokio::fs::File::open(spool_path).await?;
        let metadata = file.metadata().await?;
        if metadata.len() != table.bytes {
            return Err(TransferError::source(format!(
                "table {} spool size changed during export",
                table.name
            )));
        }
        let entry_path = table_archive_path(&table.name);
        writer.begin_entry(&entry_path, table.bytes).await?;
        let mut buffer = vec![0_u8; CHUNK_BYTES];
        let mut total = 0_u64;
        loop {
            let count = file.read(&mut buffer).await?;
            if count == 0 {
                break;
            }
            total += count as u64;
            writer.append_data(&buffer[..count]).await?;
        }
        if total != table.bytes {
            return Err(TransferError::source(format!(
                "table {} spool ended early during export",
                table.name
            )));
        }
        writer.finish_entry().await?;
    }
    let mut blob_entries = Vec::new();
    for (sha, recorded_size) in &spooled.content_blobs {
        let size = write_content_blob(blobs, &mut writer, sha, *recorded_size).await?;
        blob_entries.push(ExportBlob {
            path: content_blob_path(sha).expect("validated content digest"),
            sha256: sha.clone(),
            size,
            kind: BlobKind::Content,
            digest: None,
        });
    }
    for digest in &spooled.plugin_digests {
        let rel = plugin_blob_path(digest).expect("validated plugin digest");
        let bytes = read_plugin_archive(blobs, digest, &rel).await?;
        let size = bytes.len() as u64;
        let archive_sha = sha256_hex(&bytes);
        writer.begin_entry(&blob_archive_path(&rel), size).await?;
        writer.append_data(&bytes).await?;
        writer.finish_entry().await?;
        blob_entries.push(ExportBlob {
            path: rel,
            sha256: archive_sha,
            size,
            kind: BlobKind::Plugin,
            digest: Some(digest.clone()),
        });
    }
    let rows = spooled.tables.iter().map(|table| table.rows).sum();
    let blob_bytes = blob_entries.iter().map(|blob| blob.size).sum();
    let manifest = ExportManifest {
        format: EXPORT_FORMAT.to_owned(),
        created_at: now_micros(),
        source: ExportSource {
            space_id: meta.space_id,
            name: meta.name.clone(),
            address: meta.address.clone(),
            schema_version: meta.schema_version,
            host_schema_version: meta.host_schema_version,
        },
        meta: spooled.export_meta,
        tables: spooled.tables,
        blobs: blob_entries,
        stripped: STRIPPED_TABLES
            .iter()
            .map(|name| (*name).to_owned())
            .collect(),
    };
    format::validate_manifest(&manifest)?;
    writer.append_manifest(&manifest).await?;
    let output = writer.finish().await?;
    let summary = ExportSummary {
        tables: manifest.tables.len(),
        rows,
        blobs: manifest.blobs.len(),
        blob_bytes,
        manifest,
    };
    Ok((output, summary))
}

/// Phase-2 streaming export: writes spooled tables, blobs, and `manifest.json`
/// directly into `writer` without assembling an on-disk `.tar.gz` copy.
pub(crate) async fn write_archive_to_writer<W: tokio::io::AsyncWrite + Unpin>(
    export: StreamingExport,
    blobs: OwnedBlobSource,
    writer: W,
) -> Result<(W, ExportSummary), TransferError> {
    write_archive_body(&export.meta, export.spooled, &blobs.as_ref(), writer).await
}

async fn write_archive(
    prepared: PreparedExport,
    blobs: BlobSource<'_>,
    to: &Path,
) -> Result<ExportSummary, TransferError> {
    let PreparedExport {
        meta,
        spooled,
        guard,
    } = prepared;
    let partial = guard.partial_path().to_path_buf();
    let result = async {
        let file = create_new_export_file(&partial).await.map_err(|error| {
            TransferError::InvalidDestination(format!(
                "cannot create {}: {error}",
                partial.display()
            ))
        })?;
        let (buffered, summary) =
            write_archive_body(&meta, spooled, &blobs, tokio::io::BufWriter::new(file)).await?;
        let file = buffered.into_inner();
        file.sync_all().await?;
        drop(file);
        // Re-check immediately before the atomic replace: a directory, symlink,
        // or other non-regular destination is refused; an existing regular file
        // is atomically replaced by the rename.
        validate_export_destination(to)?;
        tokio::fs::rename(&partial, to).await?;
        Ok::<_, TransferError>(summary)
    }
    .await;
    // Finish the removal before returning so a completed or failed export
    // leaves no staging directory behind, whichever path ran.
    guard.cleanup().await;
    result
}

fn sqlite_row_to_map(
    table: &str,
    row: &sqlx::sqlite::SqliteRow,
    specs: &[ColumnSpec],
) -> Result<Map<String, Value>, TransferError> {
    let mut map = Map::new();
    for (index, spec) in specs.iter().enumerate() {
        let value = match spec.kind {
            ColumnKind::Text => row
                .try_get::<Option<String>, _>(index)
                .map_err(|error| {
                    TransferError::database(format!(
                        "cannot decode {table}.{} in SQLite: {error}",
                        spec.name
                    ))
                })?
                .map_or(Value::Null, Value::String),
            ColumnKind::BigInt | ColumnKind::Integer => row
                .try_get::<Option<i64>, _>(index)
                .map_err(|error| {
                    TransferError::database(format!(
                        "cannot decode {table}.{} in SQLite: {error}",
                        spec.name
                    ))
                })?
                .map_or(Value::Null, |value| Value::Number(value.into())),
        };
        map.insert(spec.name.clone(), value);
    }
    Ok(map)
}

/// Refuses a source whose canonical projection state is not trusted at
/// `last_seq` (unfinished offline rebuild, pruned history shape, a fresh Space
/// with saved rows, or a stale compatibility marker). The check runs on the
/// same snapshot connection the export spools from, and exports only
/// synthesized marker values afterwards.
async fn validate_source_projection_trust(exec: &mut DbExec<'_>) -> Result<(), TransferError> {
    let metadata = read_projection_metadata(exec).await.map_err(|error| match error {
        SqlError::Database(_) => TransferError::database(error),
        other => TransferError::source(format!(
            "cannot verify source Space projection state ({other}); restore the Space from a backup or open it with the previous release before exporting"
        )),
    })?;
    match metadata.trust_without_hydration() {
        ProjectionTrust::Fresh | ProjectionTrust::Trusted => Ok(()),
        ProjectionTrust::Refuse(reason) => Err(TransferError::source(format!(
            "source Space projection state at last_seq={} is not trusted ({reason}); restore the Space from a backup or open it with the previous release before exporting",
            metadata.last_seq.as_i64()
        ))),
    }
}

async fn spool_sqlite(
    connection: &mut sqlx::SqliteConnection,
    meta: &SpaceExportMeta,
    guard: &ExportGuard,
) -> Result<SpooledExport, TransferError> {
    let schema_version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *connection)
        .await?;
    if schema_version != SCHEMA_VERSION {
        return Err(TransferError::source(format!(
            "source Space schema version {schema_version} is not this build's {SCHEMA_VERSION}"
        )));
    }
    {
        let mut exec = DbExec::Sqlite(&mut *connection);
        validate_source_projection_trust(&mut exec).await?;
    }
    let table_rows = sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table'")
        .fetch_all(&mut *connection)
        .await?;
    let existing: BTreeSet<String> = table_rows
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect();
    for table in EXPORT_TABLES {
        if !existing.contains(*table) {
            return Err(TransferError::source(format!(
                "source Space database is missing table {table}"
            )));
        }
    }
    let mut columns: BTreeMap<String, Vec<ColumnSpec>> = BTreeMap::new();
    let mut order_columns: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for table in EXPORT_TABLES {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA table_info({})",
            quote_ident(table)
        )))
        .fetch_all(&mut *connection)
        .await?;
        let mut specs = Vec::new();
        let mut primary: Vec<(i64, String)> = Vec::new();
        for row in rows {
            let name: String = row.try_get("name")?;
            let declared: String = row.try_get("type")?;
            let pk_position: i64 = row.try_get("pk")?;
            if name == "space_id" {
                continue;
            }
            let kind = match declared.to_ascii_uppercase().as_str() {
                "TEXT" => ColumnKind::Text,
                "INTEGER" | "BIGINT" => ColumnKind::BigInt,
                other => {
                    return Err(TransferError::source(format!(
                        "source table {table} column {name} has unsupported SQLite type {other:?}; BLOB columns cannot be exported"
                    )));
                }
            };
            specs.push(ColumnSpec {
                name: name.clone(),
                kind,
            });
            if pk_position > 0 {
                primary.push((pk_position, name));
            }
        }
        if specs.is_empty() {
            return Err(TransferError::source(format!(
                "source table {table} has no exportable columns"
            )));
        }
        primary.sort_by_key(|(position, _)| *position);
        let order = if primary.is_empty() {
            specs.iter().map(|spec| spec.name.clone()).collect()
        } else {
            primary.into_iter().map(|(_, name)| name).collect()
        };
        columns.insert((*table).to_owned(), specs);
        order_columns.insert((*table).to_owned(), order);
    }
    validate_sensitive_columns(&columns)?;

    let owner_rows = sqlx::query("SELECT user_id FROM space_users WHERE role = 'owner'")
        .fetch_all(&mut *connection)
        .await?;
    if owner_rows.len() != 1 {
        return Err(TransferError::source(format!(
            "source Space has {} space_users owner rows; exactly one is required",
            owner_rows.len()
        )));
    }
    let owner_id: String = owner_rows[0].try_get("user_id")?;
    if owner_id.is_empty() {
        return Err(TransferError::source(
            "source Space owner row has an empty user_id",
        ));
    }

    let marker_rows = sqlx::query(
        "SELECT key, value FROM meta WHERE key IN (\
         'space_scope', 'last_seq', 'floor_seq', \
         'min_reader_version')",
    )
    .fetch_all(&mut *connection)
    .await?;
    let mut markers: BTreeMap<String, String> = BTreeMap::new();
    for row in marker_rows {
        markers.insert(row.try_get("key")?, row.try_get("value")?);
    }
    let used_bot_workspace_dirs: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT folder_name FROM bot_workspace_dir_reservations \
         ORDER BY folder_name",
    )
    .fetch_all(&mut *connection)
    .await?;
    let export_meta = resolve_export_meta(
        meta,
        RawSourceMeta {
            schema_version,
            space_scope: markers.get("space_scope").cloned(),
            last_seq: markers.get("last_seq").cloned(),
            floor_seq: markers.get("floor_seq").cloned(),
            used_bot_workspace_dirs,
            min_reader_version: markers.get("min_reader_version").cloned(),
        },
    )?;

    let active_run_rows =
        sqlx::query("SELECT run_id FROM runs WHERE status IN ('queued', 'running', 'waiting')")
            .fetch_all(&mut *connection)
            .await?;
    let mut normalized_runs = RunNormalization::default();
    for row in active_run_rows {
        normalized_runs.run_ids.insert(row.try_get("run_id")?);
    }

    let mut tables = Vec::with_capacity(EXPORT_TABLES.len());
    let mut spool_paths = Vec::with_capacity(EXPORT_TABLES.len());
    let mut content_blobs = BTreeMap::new();
    let mut plugin_digests = BTreeSet::new();
    for table in EXPORT_TABLES {
        let specs = &columns[*table];
        let select = specs
            .iter()
            .map(|spec| quote_ident(&spec.name))
            .collect::<Vec<_>>()
            .join(", ");
        let order = order_columns[*table]
            .iter()
            .map(|name| quote_ident(name))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {select} FROM {} ORDER BY {order}",
            quote_ident(table)
        );
        let spool_path = guard.spool_path(table);
        spool_paths.push(spool_path.clone());
        let mut sink = TableSink::open(&spool_path).await?;
        {
            let mut rows = sqlx::query(sqlx::AssertSqlSafe(sql)).fetch(&mut *connection);
            while let Some(row) = rows.try_next().await? {
                let map = sqlite_row_to_map(table, &row, specs)?;
                if let Some(mut map) = apply_export_redaction(table, &owner_id, map)?
                    && normalize_export_row(table, &mut map, &normalized_runs)?
                {
                    collect_blob_refs(table, &map, &mut content_blobs, &mut plugin_digests)?;
                    sink.write_row(table, &map).await?;
                }
            }
        }
        let descriptor = sink.finish(table).await?;
        tables.push(descriptor);
    }
    Ok(SpooledExport {
        export_meta,
        tables,
        spool_paths,
        content_blobs,
        plugin_digests,
        active_runs: normalized_runs.run_ids.len(),
    })
}

async fn prepare_sqlite_export_in(
    db_path: &Path,
    meta: &SpaceExportMeta,
    guard: ExportGuard,
) -> Result<PreparedExport, TransferError> {
    // Phase-1 failures must remove the staging directory before returning so
    // the caller never observes a half-written export beside its destination.
    match spool_sqlite_export(db_path, meta, &guard).await {
        Ok(spooled) => Ok(PreparedExport {
            meta: meta.clone(),
            spooled,
            guard,
        }),
        Err(error) => {
            guard.cleanup().await;
            Err(error)
        }
    }
}

async fn spool_sqlite_export(
    db_path: &Path,
    meta: &SpaceExportMeta,
    guard: &ExportGuard,
) -> Result<SpooledExport, TransferError> {
    if meta.schema_version != SCHEMA_VERSION {
        return Err(TransferError::source(format!(
            "requested source schema_version {} is not this build's {SCHEMA_VERSION}",
            meta.schema_version
        )));
    }
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(db_path)
        .read_only(true)
        .busy_timeout(Duration::from_secs(5));
    let mut connection = sqlx::SqliteConnection::connect_with(&options)
        .await
        .map_err(|error| {
            TransferError::source(format!(
                "cannot open source Space database {}: {error}",
                db_path.display()
            ))
        })?;
    sqlx::query("BEGIN").execute(&mut connection).await?;
    let spooled = spool_sqlite(&mut connection, meta, guard).await;
    // Release the read snapshot before touching the output stream and blobs.
    let _ = sqlx::query("ROLLBACK").execute(&mut connection).await;
    let _ = connection.close().await;
    let spooled = spooled?;
    validate_spooled_caps(&spooled)?;
    Ok(spooled)
}

/// Phase-1 SQLite snapshot preparation: spools all 45 whitelisted tables into
/// a private staging directory under `staging_parent` and validates all export
/// caps before any HTTP response headers are committed.
pub(crate) async fn prepare_sqlite_export(
    db_path: &Path,
    meta: &SpaceExportMeta,
    staging_parent: &Path,
) -> Result<PreparedExport, TransferError> {
    if meta.schema_version != SCHEMA_VERSION {
        return Err(TransferError::source(format!(
            "requested source schema_version {} is not this build's {SCHEMA_VERSION}",
            meta.schema_version
        )));
    }
    let guard = prepare_staging_dir(staging_parent)?;
    prepare_sqlite_export_in(db_path, meta, guard).await
}

/// Exports one SQLite Space from a consistent read-only snapshot.
///
/// A single read transaction pins the database snapshot (safe against a live
/// WAL server); every whitelisted table, marker, and blob reference is read
/// from it. `blobs_dir` is the Space home's `blobs` directory (content at
/// `<blobs_dir>/<sha[..2]>/<sha>` and Plugin archives at
/// `<blobs_dir>/plugins/<digest>.tar.gz`). A missing `blobs_dir` is accepted
/// when no blob is referenced.
///
/// The archive and its table spools are written inside a private uniquely
/// named sibling staging directory (`0700` on Unix) and the finished archive
/// is atomically renamed to `to` on success. Any error removes the staging
/// directory and everything in it, leaving no output at `to`. An existing
/// `to` directory, symlink, or other non-regular file is refused with
/// [`TransferError::InvalidDestination`]; an existing regular file is
/// atomically replaced.
pub async fn export_sqlite_snapshot(
    db_path: &Path,
    blobs_dir: &Path,
    meta: &SpaceExportMeta,
    to: &Path,
) -> Result<ExportSummary, TransferError> {
    if meta.schema_version != SCHEMA_VERSION {
        return Err(TransferError::source(format!(
            "requested source schema_version {} is not this build's {SCHEMA_VERSION}",
            meta.schema_version
        )));
    }
    let guard = prepare_destination(to)?;
    let prepared = prepare_sqlite_export_in(db_path, meta, guard).await?;
    let blobs = BlobSource::Local { root: blobs_dir };
    write_archive(prepared, blobs, to).await
}

#[cfg(feature = "postgres")]
fn postgres_row_to_map(
    table: &str,
    row: &sqlx::postgres::PgRow,
    specs: &[ColumnSpec],
) -> Result<Map<String, Value>, TransferError> {
    let mut map = Map::new();
    for (index, spec) in specs.iter().enumerate() {
        let value = match spec.kind {
            ColumnKind::Text => row
                .try_get::<Option<String>, _>(index)
                .map_err(|error| {
                    TransferError::database(format!(
                        "cannot decode {table}.{} in PostgreSQL: {error}",
                        spec.name
                    ))
                })?
                .map_or(Value::Null, Value::String),
            ColumnKind::BigInt => row
                .try_get::<Option<i64>, _>(index)
                .map_err(|error| {
                    TransferError::database(format!(
                        "cannot decode {table}.{} in PostgreSQL: {error}",
                        spec.name
                    ))
                })?
                .map_or(Value::Null, |value| Value::Number(value.into())),
            ColumnKind::Integer => row
                .try_get::<Option<i32>, _>(index)
                .map_err(|error| {
                    TransferError::database(format!(
                        "cannot decode {table}.{} in PostgreSQL: {error}",
                        spec.name
                    ))
                })?
                .map_or(Value::Null, |value| Value::Number(i64::from(value).into())),
        };
        map.insert(spec.name.clone(), value);
    }
    Ok(map)
}

#[cfg(feature = "postgres")]
async fn spool_postgres(
    connection: &mut sqlx::PgConnection,
    space_id: Id,
    meta: &SpaceExportMeta,
    guard: &ExportGuard,
) -> Result<SpooledExport, TransferError> {
    let versions = sqlx::query("SELECT version, min_reader_version FROM neha_schema")
        .fetch_all(&mut *connection)
        .await?;
    if versions.len() != 1 {
        return Err(TransferError::source(
            "PostgreSQL source has no single neha_schema version row",
        ));
    }
    let schema_version: i64 = versions[0].try_get("version")?;
    if schema_version != SCHEMA_VERSION {
        return Err(TransferError::source(format!(
            "source Space schema version {schema_version} is not this build's {SCHEMA_VERSION}"
        )));
    }
    {
        let mut exec = DbExec::Postgres {
            conn: &mut *connection,
            space_id: Some(*space_id.as_uuid()),
        };
        validate_source_projection_trust(&mut exec).await?;
    }

    let column_rows = sqlx::query(
        "SELECT c.relname::text AS table_name, \
                a.attname::text AS column_name, \
                pg_catalog.format_type(a.atttypid, a.atttypmod) AS data_type \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p') \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
           AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                OR pg_catalog.has_column_privilege(c.oid, a.attnum, 'SELECT')) \
         ORDER BY c.relname, a.attnum",
    )
    .bind(EXPORT_TABLES)
    .fetch_all(&mut *connection)
    .await?;
    let mut columns: BTreeMap<String, Vec<ColumnSpec>> = BTreeMap::new();
    for row in column_rows {
        let table: String = row.try_get("table_name")?;
        let name: String = row.try_get("column_name")?;
        let data_type: String = row.try_get("data_type")?;
        if name == "space_id" {
            continue;
        }
        let kind = match data_type.as_str() {
            "text" => ColumnKind::Text,
            "bigint" => ColumnKind::BigInt,
            "integer" => ColumnKind::Integer,
            other => {
                return Err(TransferError::source(format!(
                    "source table {table} column {name} has unsupported PostgreSQL type {other:?}; BLOB columns cannot be exported"
                )));
            }
        };
        columns
            .entry(table)
            .or_default()
            .push(ColumnSpec { name, kind });
    }
    for table in EXPORT_TABLES {
        match columns.get(*table) {
            None => {
                return Err(TransferError::source(format!(
                    "source Space database is missing table {table}"
                )));
            }
            Some(specs) if specs.is_empty() => {
                return Err(TransferError::source(format!(
                    "source table {table} has no exportable columns"
                )));
            }
            Some(_) => {}
        }
    }
    validate_sensitive_columns(&columns)?;

    let pk_rows = sqlx::query(
        "SELECT c.relname::text AS table_name, \
                a.attname::text AS column_name, \
                k.ord AS ordinal \
         FROM pg_catalog.pg_constraint con \
         JOIN pg_catalog.pg_class c ON c.oid = con.conrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         JOIN LATERAL unnest(con.conkey) WITH ORDINALITY AS k(attnum, ord) ON true \
         JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum = k.attnum \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND con.contype = 'p' \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
         ORDER BY c.relname, k.ord",
    )
    .bind(EXPORT_TABLES)
    .fetch_all(&mut *connection)
    .await?;
    let mut order_columns: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in pk_rows {
        let table: String = row.try_get("table_name")?;
        let name: String = row.try_get("column_name")?;
        if name == "space_id" {
            continue;
        }
        order_columns.entry(table).or_default().push(name);
    }
    for table in EXPORT_TABLES {
        let specs = &columns[*table];
        let order = order_columns
            .entry((*table).to_owned())
            .or_insert_with(|| specs.iter().map(|spec| spec.name.clone()).collect());
        if order.is_empty() {
            order.extend(specs.iter().map(|spec| spec.name.clone()));
        }
    }

    let owner_rows =
        sqlx::query("SELECT user_id FROM space_users WHERE space_id = $1::uuid AND role = 'owner'")
            .bind(*space_id.as_uuid())
            .fetch_all(&mut *connection)
            .await?;
    if owner_rows.len() != 1 {
        return Err(TransferError::source(format!(
            "source Space has {} space_users owner rows; exactly one is required",
            owner_rows.len()
        )));
    }
    let owner_id: String = owner_rows[0].try_get("user_id")?;
    if owner_id.is_empty() {
        return Err(TransferError::source(
            "source Space owner row has an empty user_id",
        ));
    }

    let marker_rows = sqlx::query(
        "SELECT key, value FROM meta WHERE space_id = $1::uuid AND key IN (\
         'space_scope', 'floor_seq', \
         'min_reader_version')",
    )
    .bind(*space_id.as_uuid())
    .fetch_all(&mut *connection)
    .await?;
    let mut markers: BTreeMap<String, String> = BTreeMap::new();
    for row in marker_rows {
        markers.insert(row.try_get("key")?, row.try_get("value")?);
    }
    let used_bot_workspace_dirs: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT folder_name FROM bot_workspace_dir_reservations \
         WHERE space_id = $1::uuid ORDER BY folder_name",
    )
    .bind(*space_id.as_uuid())
    .fetch_all(&mut *connection)
    .await?;
    let cursor: Option<i64> =
        sqlx::query_scalar("SELECT last_seq FROM space_cursors WHERE space_id = $1::uuid")
            .bind(*space_id.as_uuid())
            .fetch_optional(&mut *connection)
            .await?;
    let cursor =
        cursor.ok_or_else(|| TransferError::source("source Space has no space_cursors row"))?;
    if cursor < 0 {
        return Err(TransferError::source(format!(
            "source Space cursor last_seq is negative: {cursor}"
        )));
    }
    let export_meta = resolve_export_meta(
        meta,
        RawSourceMeta {
            schema_version,
            space_scope: markers.get("space_scope").cloned(),
            last_seq: Some(cursor.to_string()),
            floor_seq: markers.get("floor_seq").cloned(),
            used_bot_workspace_dirs,
            min_reader_version: markers.get("min_reader_version").cloned(),
        },
    )?;

    let active_run_rows = sqlx::query(
        "SELECT run_id FROM runs WHERE space_id = $1::uuid \
         AND status IN ('queued', 'running', 'waiting')",
    )
    .bind(*space_id.as_uuid())
    .fetch_all(&mut *connection)
    .await?;
    let mut normalized_runs = RunNormalization::default();
    for row in active_run_rows {
        normalized_runs.run_ids.insert(row.try_get("run_id")?);
    }

    let mut tables = Vec::with_capacity(EXPORT_TABLES.len());
    let mut spool_paths = Vec::with_capacity(EXPORT_TABLES.len());
    let mut content_blobs = BTreeMap::new();
    let mut plugin_digests = BTreeSet::new();
    for table in EXPORT_TABLES {
        let specs = &columns[*table];
        let select = specs
            .iter()
            .map(|spec| quote_ident(&spec.name))
            .collect::<Vec<_>>()
            .join(", ");
        let order = order_columns[*table]
            .iter()
            .map(|name| quote_ident(name))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {select} FROM {} WHERE \"space_id\" = $1::uuid ORDER BY {order}",
            quote_ident(table)
        );
        let spool_path = guard.spool_path(table);
        spool_paths.push(spool_path.clone());
        let mut sink = TableSink::open(&spool_path).await?;
        {
            let mut rows = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(*space_id.as_uuid())
                .fetch(&mut *connection);
            while let Some(row) = rows.try_next().await? {
                let map = postgres_row_to_map(table, &row, specs)?;
                if let Some(mut map) = apply_export_redaction(table, &owner_id, map)?
                    && normalize_export_row(table, &mut map, &normalized_runs)?
                {
                    collect_blob_refs(table, &map, &mut content_blobs, &mut plugin_digests)?;
                    sink.write_row(table, &map).await?;
                }
            }
        }
        let descriptor = sink.finish(table).await?;
        tables.push(descriptor);
    }
    Ok(SpooledExport {
        export_meta,
        tables,
        spool_paths,
        content_blobs,
        plugin_digests,
        active_runs: normalized_runs.run_ids.len(),
    })
}

#[cfg(feature = "postgres")]
async fn prepare_postgres_export_in(
    pool: &sqlx::PgPool,
    space_id: Id,
    meta: &SpaceExportMeta,
    guard: ExportGuard,
) -> Result<PreparedExport, TransferError> {
    // Phase-1 failures must remove the staging directory before returning so
    // the caller never observes a half-written export beside its destination.
    match spool_postgres_export(pool, space_id, meta, &guard).await {
        Ok(spooled) => Ok(PreparedExport {
            meta: meta.clone(),
            spooled,
            guard,
        }),
        Err(error) => {
            guard.cleanup().await;
            Err(error)
        }
    }
}

#[cfg(feature = "postgres")]
async fn spool_postgres_export(
    pool: &sqlx::PgPool,
    space_id: Id,
    meta: &SpaceExportMeta,
    guard: &ExportGuard,
) -> Result<SpooledExport, TransferError> {
    if meta.schema_version != SCHEMA_VERSION {
        return Err(TransferError::source(format!(
            "requested source schema_version {} is not this build's {SCHEMA_VERSION}",
            meta.schema_version
        )));
    }
    if meta.space_id != space_id {
        return Err(TransferError::source(format!(
            "requested space_id {} does not match source Space {space_id}",
            meta.space_id
        )));
    }
    let mut transaction = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *transaction)
        .await?;
    sqlx::query_scalar::<_, String>("SELECT set_config('neha.space_id', $1, true)")
        .bind(space_id.to_string())
        .fetch_one(&mut *transaction)
        .await?;
    let spooled = spool_postgres(&mut transaction, space_id, meta, guard).await;
    let spooled = match spooled {
        Ok(spooled) => {
            transaction.commit().await?;
            spooled
        }
        Err(error) => {
            let _ = transaction.rollback().await;
            return Err(error);
        }
    };
    validate_spooled_caps(&spooled)?;
    Ok(spooled)
}

/// Phase-1 PostgreSQL snapshot preparation: spools all 45 whitelisted tables
/// inside one repeatable-read read-only transaction and validates all export
/// caps before any HTTP response headers are committed.
#[cfg(feature = "postgres")]
pub(crate) async fn prepare_postgres_export(
    pool: &sqlx::PgPool,
    space_id: Id,
    meta: &SpaceExportMeta,
    staging_parent: &Path,
) -> Result<PreparedExport, TransferError> {
    if meta.schema_version != SCHEMA_VERSION {
        return Err(TransferError::source(format!(
            "requested source schema_version {} is not this build's {SCHEMA_VERSION}",
            meta.schema_version
        )));
    }
    if meta.space_id != space_id {
        return Err(TransferError::source(format!(
            "requested space_id {} does not match source Space {space_id}",
            meta.space_id
        )));
    }
    let guard = prepare_staging_dir(staging_parent)?;
    prepare_postgres_export_in(pool, space_id, meta, guard).await
}

/// Exports one PostgreSQL Space from a repeatable-read read-only snapshot.
///
/// The transaction sets `neha.space_id` session-locally and reads only
/// `pg_catalog` for source schema introspection. Blob bytes are read through
/// `blobs` (S3 or Fs), verified, and streamed into the archive.
///
/// Destination and cleanup semantics match [`export_sqlite_snapshot`].
#[cfg(feature = "postgres")]
pub async fn export_postgres_snapshot(
    pool: &sqlx::PgPool,
    space_id: Id,
    blobs: &Blobs,
    meta: &SpaceExportMeta,
    to: &Path,
) -> Result<ExportSummary, TransferError> {
    if meta.schema_version != SCHEMA_VERSION {
        return Err(TransferError::source(format!(
            "requested source schema_version {} is not this build's {SCHEMA_VERSION}",
            meta.schema_version
        )));
    }
    if meta.space_id != space_id {
        return Err(TransferError::source(format!(
            "requested space_id {} does not match source Space {space_id}",
            meta.space_id
        )));
    }
    let guard = prepare_destination(to)?;
    let prepared = prepare_postgres_export_in(pool, space_id, meta, guard).await?;
    let blobs = BlobSource::Store(blobs);
    write_archive(prepared, blobs, to).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::format::{self, ArchiveEntryKind, ArchiveReader};
    use flate2::read::GzDecoder;
    use serde_json::json;
    use std::io::Read as _;
    use tempfile::TempDir;

    #[test]
    fn export_guard_drop_outside_a_runtime_removes_the_staging_directory() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join(".export-staging-test");
        create_private_staging_dir(&staging).unwrap();
        std::fs::write(staging.join("messages.spool"), b"spool").unwrap();
        drop(ExportGuard::new(staging.clone()));
        assert!(!staging.exists());
    }

    #[tokio::test]
    async fn export_guard_cleanup_awaits_removal_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join(".export-staging-test");
        create_private_staging_dir(&staging).unwrap();
        std::fs::write(staging.join("messages.spool"), b"spool").unwrap();
        let guard = ExportGuard::new(staging.clone());
        guard.cleanup().await;
        assert!(!staging.exists());
        guard.cleanup().await;
        assert!(!staging.exists());
    }

    struct SqliteFixture {
        _dir: TempDir,
        db_path: PathBuf,
        blobs_dir: PathBuf,
        space_id: Id,
        owner_id: String,
        member_id: String,
        content_sha: String,
        page_sha: String,
        plugin_digest: String,
    }

    async fn open_write_connection(db_path: &Path) -> sqlx::SqliteConnection {
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(db_path)
            .create_if_missing(false);
        sqlx::SqliteConnection::connect_with(&options)
            .await
            .unwrap()
    }

    async fn write_blob(blobs_dir: &Path, bytes: &[u8]) -> String {
        let sha = sha256_hex(bytes);
        let path = blobs_dir.join(&sha[..2]).join(&sha);
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&path, bytes).await.unwrap();
        sha
    }

    async fn build_sqlite_fixture() -> SqliteFixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let db_path = root.join("neha.sqlite3");
        let blobs_dir = root.join("blobs");
        tokio::fs::create_dir_all(&blobs_dir).await.unwrap();
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true);
        let mut conn = sqlx::SqliteConnection::connect_with(&options)
            .await
            .unwrap();
        neha_record_sql::schema::migrate(&mut conn).await.unwrap();
        let space_id = Id::new();
        let owner_id = Id::new().to_string();
        let member_id = Id::new().to_string();
        let meta_rows = [
            ("space_scope", space_id.to_string()),
            ("last_seq", "7".to_owned()),
            ("floor_seq", "0".to_owned()),
            ("projection_seq", "7".to_owned()),
            (
                "hot_state_manifest_version",
                neha_record::projection::HOT_STATE_MANIFEST_VERSION.to_owned(),
            ),
            (
                "max_authority_kind_version",
                neha_record::projection::MAX_AUTHORITY_KIND_VERSION.to_string(),
            ),
            ("min_reader_version", SCHEMA_VERSION.to_string()),
        ];
        for (key, value) in meta_rows {
            sqlx::query(
                "INSERT INTO meta (key, value) VALUES (?, ?) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )
            .bind(key)
            .bind(value)
            .execute(&mut conn)
            .await
            .unwrap();
        }
        // The export trust check proves the physical tail event exists at
        // `last_seq`; the fixture's projection rows stand for the rest.
        sqlx::query(
            "INSERT INTO events (seq, kind, class, version, at, author, acting, command, data) \
             VALUES (7, 'space_updated', 'authority', 1, 0, '{}', NULL, NULL, '{}')",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        for folder in ["old-bot-folder", "neha"] {
            sqlx::query(
                "INSERT INTO bot_workspace_dir_reservations \
                 (computer_id, folder_name, owner_bot_id) VALUES ('computer-source', ?, NULL)",
            )
            .bind(folder)
            .execute(&mut conn)
            .await
            .unwrap();
        }
        // Populate real content, page, and plugin blobs.
        let content_bytes = b"file content bytes";
        let content_sha = write_blob(&blobs_dir, content_bytes).await;
        let page_bytes = b"<html><body>page one</body></html>";
        let page_sha = write_blob(&blobs_dir, page_bytes).await;
        let plugin_files = BTreeMap::from([
            (
                "plugin.json".to_owned(),
                br#"{"$schema":"https://agent-plugins.org/schemas/1.1.0/plugin.json","name":"fixture"}"#.to_vec(),
            ),
            ("skills/hello/SKILL.md".to_owned(), b"# Hello\n".to_vec()),
        ]);
        let plugin_digest = crate::plugins::digest(&plugin_files);
        let plugin_archive = crate::plugins::encode_stored_archive(&plugin_files).unwrap();
        let plugin_path = blobs_dir
            .join("plugins")
            .join(format!("{plugin_digest}.tar.gz"));
        tokio::fs::create_dir_all(plugin_path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&plugin_path, &plugin_archive)
            .await
            .unwrap();
        // Add unrelated derived/staging/workspace objects that must not travel.
        let junk: [(String, &[u8]); 5] = [
            (format!("derived/vision/{content_sha}"), &b"derived"[..]),
            ("staging/uploads/x".to_owned(), &b"staging"[..]),
            (
                "workspaces/computer/gen-1-deadbeef.tar.gz".to_owned(),
                &b"ws"[..],
            ),
            ("public-pages/token.html".to_owned(), &b"public"[..]),
            ("tmp/scratch".to_owned(), &b"tmp"[..]),
        ];
        for (relative, bytes) in junk {
            let path = blobs_dir.join(relative);
            tokio::fs::create_dir_all(path.parent().unwrap())
                .await
                .unwrap();
            tokio::fs::write(&path, bytes).await.unwrap();
        }

        // Accounts and Space users: one owner and one historical member.
        for (id, name, password, is_admin, role) in [
            (
                &owner_id,
                "Owner Person",
                "$argon2id$owner-secret",
                1_i64,
                "owner",
            ),
            (
                &member_id,
                "Old Member",
                "$argon2id$member-secret",
                0_i64,
                "member",
            ),
        ] {
            sqlx::query(
                "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at, role) \
                 VALUES (?, ?, ?, ?, 100, ?)",
            )
            .bind(id)
            .bind(name)
            .bind(password)
            .bind(is_admin)
            .bind(role)
            .execute(&mut conn)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO space_users (user_id, display_name, role, authenticator, updated_seq) \
                 VALUES (?, ?, ?, 1, 7)",
            )
            .bind(id)
            .bind(name)
            .bind(role)
            .execute(&mut conn)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO account_identities (account_id, issuer, subject, created_at) \
                 VALUES (?, 'neha-host', ?, 100)",
            )
            .bind(id)
            .bind(format!("source-subject-{id}"))
            .execute(&mut conn)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO messages (message_id, chat_id, author, text, text_folded, at, seq, \
             runs_json, mentions_json, all_bots, compacted, files_json) \
             VALUES ('msg-1', 'chat-1', ?, 'hello archive', 'hello archive', 10, 1, \
             '[]', '[]', 0, 0, '[]')",
        )
        .bind(format!("user:{owner_id}"))
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO files (file_id, chat_id, name, name_folded, media_type, sha256, size, \
             author, at, seq) VALUES ('file-1', 'chat-1', 'Doc.txt', 'doc.txt', 'text/plain', ?, ?, ?, 10, 1)",
        )
        .bind(&content_sha)
        .bind(content_bytes.len() as i64)
        .bind(format!("user:{owner_id}"))
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO file_scopes (chat_id, file_id, name, name_folded, media_type, sha256, \
             size, author, at, seq) VALUES ('chat-1', 'file-1', 'Doc.txt', 'doc.txt', 'text/plain', ?, ?, ?, 10, 1)",
        )
        .bind(&content_sha)
        .bind(content_bytes.len() as i64)
        .bind(format!("user:{owner_id}"))
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO pages (page_id, chat_id, owner_id, bot_id, title, access, read_only, \
             current_version, media_type, size, sha256, created, updated, seq) \
             VALUES ('page-1', 'chat-1', ?, 'bot-1', 'Page One', 'space', 0, 1, 'text/html', ?, ?, 10, 10, 1)",
        )
        .bind(&owner_id)
        .bind(page_bytes.len() as i64)
        .bind(&page_sha)
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO page_versions (page_id, version, media_type, size, sha256, at, seq) \
             VALUES ('page-1', 1, 'text/html', ?, ?, 10, 1)",
        )
        .bind(page_bytes.len() as i64)
        .bind(&page_sha)
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO run_actions (action_id, run_id, step, seq, tool, arguments_json, \
             finished, status, output, truncated, omitted_bytes, image_sha256) \
             VALUES ('action-1', 'run-1', 0, 1, 'screenshot', '{}', 1, 'ok', '', 0, 0, ?)",
        )
        .bind(&content_sha)
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO vault_entries (entry_id, owner_id, kind, name, label, hint, bots_json, \
             sealed_id, seq, ordinal) VALUES ('vault-1', ?, 'api_key', 'vault-one', 'Vault One', \
             'hint', '[]', 'sealed-1', 1, 0)",
        )
        .bind(&owner_id)
        .execute(&mut conn)
        .await
        .unwrap();
        // Secret material that must never travel.
        sqlx::query(
            "INSERT INTO vault_values (entry, owner, sealed, ciphertext) VALUES \
             ('vault-1', ?, 'sealed-1', X'DEADBEEF')",
        )
        .bind(&owner_id)
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO space_secrets (name, ciphertext, updated_at) VALUES \
             ('provider:openai', X'CAFEBABE', 10)",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO plugins (plugin_id, name, version, digest, source, enabled, \
             servers_json, skills_json, skipped_json, seq, ordinal) VALUES \
             ('plugin-1', 'fixture', '1.0.0', ?, 'url', 1, '[]', '[]', '[]', 1, 0)",
        )
        .bind(&plugin_digest)
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO standing_works (work_id, bot_id, conversation_id, creator_id, name, \
             trigger_json, prompt, time_zone, paused, done, failures, seq, trigger_generation) \
             VALUES ('automation-1', 'bot-1', 'chat-1', ?, 'Daily', '{}', 'Check things', 'UTC', \
             0, 0, 0, 1, 1)",
        )
        .bind(&owner_id)
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO memory_tombstones \
             (bot_id, scope, scope_id, acting_user_id, match_hash, text, removed_seq) \
             VALUES ('bot-1', 'owner', '', ?, ?, 'never tell', 6)",
        )
        .bind(&owner_id)
        .bind(sha256_hex(b"never tell"))
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO computers (computer_id, owner_id, kind, workspace, name, sharing, is_space) \
             VALUES ('computer-1', ?, 'local', '/tmp/ws', 'Laptop', 'exclusive', 0)",
        )
        .bind(&owner_id)
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO bots (bot_id, owner_id, access_json, manage_bots, name, computer_id, \
             chat_id, created, full_access, grants_json, read_grants_json, computer_access_json, \
             skills_json, mcps_json, response_mode, starter_prompts_json) VALUES \
             ('bot-1', ?, '{}', 0, 'Neha', 'computer-1', 'chat-1', 100, 0, '{}', '{}', '{}', '[]', '[]', 'smart', '[\"Plan the week\"]')",
        )
        .bind(&owner_id)
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO space_settings (singleton, standing_work_paused, user_order_json, \
             computer_order_json, group_order_json, updated_seq) \
             VALUES ('singleton', 0, '[]', '[]', '[]', 7)",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        // An unrelated table that is never exported.
        sqlx::query(
            "INSERT INTO page_public_links (page_id, token_hash, enabled_at, seq) \
             VALUES ('page-1', 'public-link-secret-token', 10, 1)",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO bot_template_links \
             (bot_id, token_hash, published_at, updated_at, revoked_at, seq) \
             VALUES ('bot-1', 'template-link-secret-token', 10, 10, NULL, 1)",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        conn.close().await.unwrap();
        SqliteFixture {
            _dir: dir,
            db_path,
            blobs_dir,
            space_id,
            owner_id,
            member_id,
            content_sha,
            page_sha,
            plugin_digest,
        }
    }

    fn meta_for(fixture: &SqliteFixture) -> SpaceExportMeta {
        SpaceExportMeta {
            space_id: fixture.space_id,
            name: "Source Space".to_owned(),
            address: "source".to_owned(),
            schema_version: SCHEMA_VERSION,
            host_schema_version: 18,
        }
    }

    async fn read_archive(bytes: &[u8]) -> (BTreeMap<String, Vec<u8>>, ExportManifest) {
        let mut reader = ArchiveReader::open(bytes).await.unwrap();
        let mut entries = BTreeMap::new();
        let mut manifest = None;
        while let Some(header) = reader.next_entry().await.unwrap() {
            let mut data = Vec::new();
            let mut chunk = vec![0_u8; 4096];
            loop {
                let count = reader.read_chunk(&mut chunk).await.unwrap();
                if count == 0 {
                    break;
                }
                data.extend_from_slice(&chunk[..count]);
            }
            if header.kind == ArchiveEntryKind::Manifest {
                manifest = Some(serde_json::from_slice::<ExportManifest>(&data).unwrap());
            }
            entries.insert(header.path, data);
        }
        reader.finish().await.unwrap();
        (entries, manifest.expect("manifest entry"))
    }

    #[tokio::test]
    async fn sqlite_export_writes_verified_redacted_archive() {
        let fixture = build_sqlite_fixture().await;
        let out_dir = tempfile::tempdir().unwrap();
        let out = out_dir.path().join("nested").join("export.tar.gz");
        let summary = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap();
        assert_eq!(summary.tables, EXPORT_TABLES.len());
        assert_eq!(summary.manifest.format, EXPORT_FORMAT);
        assert_eq!(summary.manifest.source.space_id, fixture.space_id);
        assert_eq!(summary.manifest.meta.last_seq, 7);
        assert_eq!(summary.manifest.meta.floor_seq, 0);
        assert_eq!(summary.manifest.meta.projection_seq, 7);
        assert_eq!(summary.manifest.meta.hot_state_manifest_version, "32");
        assert_eq!(summary.manifest.meta.max_authority_kind_version, "36");
        assert_eq!(
            summary.manifest.meta.used_bot_workspace_dirs,
            vec!["neha", "old-bot-folder"],
            "export lists the table's distinct normalized folders in ORDER BY order"
        );
        assert_eq!(summary.manifest.tables.len(), EXPORT_TABLES.len());
        assert_eq!(summary.manifest.blobs.len(), 3);
        let manifest = summary.manifest.clone();
        // Blob order: content blobs sorted by sha, then plugin archive.
        let content_paths: Vec<_> = manifest
            .blobs
            .iter()
            .filter(|blob| blob.kind == BlobKind::Content)
            .map(|blob| blob.sha256.clone())
            .collect();
        assert_eq!(content_paths.len(), 2);
        assert!(content_paths.contains(&fixture.content_sha));
        assert!(content_paths.contains(&fixture.page_sha));
        let plugin_blob = manifest
            .blobs
            .iter()
            .find(|blob| blob.kind == BlobKind::Plugin)
            .unwrap();
        assert_eq!(
            plugin_blob.digest.as_deref(),
            Some(fixture.plugin_digest.as_str())
        );
        assert_eq!(
            plugin_blob.path,
            plugin_blob_path(&fixture.plugin_digest).unwrap()
        );
        assert_ne!(plugin_blob.sha256, fixture.plugin_digest);

        // The final file exists; no partial or spool files remain.
        assert!(out.is_file());
        let leftovers: Vec<_> = std::fs::read_dir(out_dir.path().join("nested"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("export.tar.gz")]);

        let bytes = std::fs::read(&out).unwrap();
        let (entries, parsed) = read_archive(&bytes).await;
        assert_eq!(parsed, manifest);
        format::validate_manifest(&parsed).unwrap();
        // Every whitelisted table appears; no secret/runtime table appears.
        for table in EXPORT_TABLES {
            let path = table_archive_path(table);
            let data = entries.get(&path).expect("table entry");
            assert_eq!(
                data.len() as u64,
                parsed.tables[EXPORT_TABLES.iter().position(|name| name == table).unwrap()].bytes
            );
        }
        let all_paths: Vec<&str> = entries.keys().map(String::as_str).collect();
        for forbidden in [
            "data/events.jsonl",
            "data/commands.jsonl",
            "data/vault_values.jsonl",
            "data/space_secrets.jsonl",
            "data/page_public_links.jsonl",
            "data/bot_template_links.jsonl",
            "data/space_master_keys.jsonl",
            "data/space_entities.jsonl",
        ] {
            assert!(
                !all_paths.contains(&forbidden),
                "forbidden entry {forbidden}"
            );
        }
        // Blob entries exist with manifest-described bytes and names.
        for blob in &parsed.blobs {
            let path = blob_archive_path(&blob.path);
            let data = entries.get(&path).expect("blob entry");
            assert_eq!(data.len() as u64, blob.size);
            assert_eq!(sha256_hex(data), blob.sha256);
        }
        assert!(!all_paths.iter().any(|path| path.contains("derived/")));
        assert!(!all_paths.iter().any(|path| path.contains("workspace")));
        assert!(!all_paths.iter().any(|path| path.contains("public-pages")));
        let plugin_bytes = entries
            .get(&blob_archive_path(plugin_blob.path.as_str()))
            .unwrap();
        let files = crate::plugins::decode_stored_archive(plugin_bytes).unwrap();
        assert_eq!(crate::plugins::digest(&files), fixture.plugin_digest);

        // Redaction and row selection.
        let accounts = rows_of(&entries, "accounts");
        assert_eq!(accounts.len(), 2);
        for row in &accounts {
            assert_eq!(row.get("password_hash"), Some(&json!("!")));
        }
        let users = rows_of(&entries, "space_users");
        assert_eq!(users.len(), 2);
        for row in &users {
            assert_eq!(row.get("authenticator"), Some(&json!(0)));
        }
        assert!(
            users
                .iter()
                .any(|row| row.get("role") == Some(&json!("owner")))
        );
        assert!(
            users
                .iter()
                .any(|row| row.get("role") == Some(&json!("member")))
        );
        let identities = rows_of(&entries, "account_identities");
        assert_eq!(identities.len(), 1);
        assert_eq!(
            identities[0].get("account_id"),
            Some(&json!(fixture.owner_id))
        );
        assert_ne!(
            identities[0].get("account_id"),
            Some(&json!(fixture.member_id))
        );
        let vault = rows_of(&entries, "vault_entries");
        assert_eq!(vault.len(), 1);
        assert_eq!(vault[0].get("sealed_id"), Some(&Value::Null));
        assert_eq!(vault[0].get("name"), Some(&json!("vault-one")));
        let standing = rows_of(&entries, "standing_works");
        assert_eq!(standing.len(), 1);
        assert_eq!(standing[0].get("paused"), Some(&json!(0))); // export preserves; import pauses
        let tombstones = rows_of(&entries, "memory_tombstones");
        assert_eq!(tombstones.len(), 1);
        assert_eq!(tombstones[0].get("bot_id"), Some(&json!("bot-1")));
        assert_eq!(tombstones[0].get("scope"), Some(&json!("owner")));
        assert_eq!(
            tombstones[0].get("acting_user_id"),
            Some(&json!(fixture.owner_id))
        );
        assert_eq!(
            tombstones[0].get("match_hash"),
            Some(&json!(sha256_hex(b"never tell")))
        );
        assert_eq!(tombstones[0].get("text"), Some(&json!("never tell")));
        assert_eq!(tombstones[0].get("removed_seq"), Some(&json!(6)));
        let messages = rows_of(&entries, "messages");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].get("text"), Some(&json!("hello archive")));
        assert!(!messages[0].contains_key("space_id"));
        let bots = rows_of(&entries, "bots");
        assert_eq!(bots.len(), 1);
        assert_eq!(
            bots[0].get("starter_prompts_json"),
            Some(&json!("[\"Plan the week\"]"))
        );
        // No raw secret bytes or hashes appear anywhere in the decompressed entries.
        let mut decoder = GzDecoder::new(bytes.as_slice());
        let mut decompressed = Vec::new();
        decoder.read_to_end(&mut decompressed).unwrap();
        let text = String::from_utf8_lossy(&decompressed);
        for secret in [
            "owner-secret",
            "member-secret",
            "public-link-secret-token",
            "template-link-secret-token",
            "CAFEBABE",
            "DEADBEEF",
            "sealed-1",
        ] {
            assert!(!text.contains(secret), "archive leaked {secret}");
        }
    }

    fn rows_of(
        entries: &BTreeMap<String, Vec<u8>>,
        table: &str,
    ) -> Vec<serde_json::Map<String, Value>> {
        let data = entries.get(&table_archive_path(table)).unwrap();
        data.split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice::<Map<String, Value>>(line).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn missing_and_corrupt_blobs_refuse_export_and_clean_partial() {
        let fixture = build_sqlite_fixture().await;
        let out_dir = tempfile::tempdir().unwrap();
        let out = out_dir.path().join("export.tar.gz");

        // Missing content blob.
        let content_path = fixture
            .blobs_dir
            .join(&fixture.content_sha[..2])
            .join(&fixture.content_sha);
        let saved = tokio::fs::read(&content_path).await.unwrap();
        tokio::fs::remove_file(&content_path).await.unwrap();
        let error = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap_err();
        assert!(matches!(error, TransferError::MissingBlob(_)), "{error}");
        assert!(!out.exists());
        assert_no_export_leftovers(out_dir.path());

        // Corrupt content blob (wrong bytes under the recorded hash).
        tokio::fs::write(&content_path, b"not the recorded bytes")
            .await
            .unwrap();
        let error = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, TransferError::CorruptBlob { .. }),
            "{error}"
        );
        assert!(!out.exists());
        assert_no_export_leftovers(out_dir.path());

        // Restore the content blob, then corrupt the plugin archive.
        tokio::fs::write(&content_path, &saved).await.unwrap();
        let plugin_path = fixture
            .blobs_dir
            .join("plugins")
            .join(format!("{}.tar.gz", fixture.plugin_digest));
        tokio::fs::write(&plugin_path, b"broken archive")
            .await
            .unwrap();
        let error = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, TransferError::CorruptBlob { .. }),
            "{error}"
        );
        assert!(!out.exists());
        assert_no_export_leftovers(out_dir.path());
    }

    fn assert_no_export_leftovers(dir: &Path) {
        let names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.is_empty(), "leftover export files: {names:?}");
    }

    #[tokio::test]
    async fn skill_references_and_script_digests_are_exported_and_round_trip() {
        let fixture = build_sqlite_fixture().await;
        let script_bytes: &[u8] = b"#!/bin/sh\necho skill-script\n";
        let reference_bytes: &[u8] = b"reference document bytes";
        let asset_bytes: &[u8] = b"asset image bytes";
        let history_bytes: &[u8] = b"old script bytes";
        let run_script_bytes: &[u8] = b"run action script bytes";
        let approval_script_bytes: &[u8] = b"approval script bytes";
        let script_sha = write_blob(&fixture.blobs_dir, script_bytes).await;
        let reference_sha = write_blob(&fixture.blobs_dir, reference_bytes).await;
        let asset_sha = write_blob(&fixture.blobs_dir, asset_bytes).await;
        let history_sha = write_blob(&fixture.blobs_dir, history_bytes).await;
        let run_script_sha = write_blob(&fixture.blobs_dir, run_script_bytes).await;
        let approval_script_sha = write_blob(&fixture.blobs_dir, approval_script_bytes).await;
        let scripts_json = json!({
            "scripts": [{
                "name": "run.sh",
                "sha256": script_sha,
                "external_read": true,
                "always_ask": false,
            }],
            "script_safety_history": {
                format!("run.sh\0{history_sha}"): {"external_read": true},
            },
        })
        .to_string();
        let legacy_scripts_json = json!([{
            "name": "legacy.sh",
            "sha256": script_sha,
        }])
        .to_string();
        let references_json = json!([{
            "name": "notes.md",
            "sha256": reference_sha,
        }])
        .to_string();
        let assets_json = json!([{
            "name": "logo.bin",
            "sha256": asset_sha,
        }])
        .to_string();
        let card_json = json!({
            "approval": "approval-1",
            "tool": "run_skill_script",
            "script": "run.sh",
            "script_sha256": approval_script_sha,
        })
        .to_string();
        let mut conn = open_write_connection(&fixture.db_path).await;
        sqlx::query(
            "INSERT INTO skills (skill_id, library, bot_id, name, description, body, \
             scripts_json, references_json, assets_json, by_user_id, plugin_id, seq, ordinal) \
             VALUES ('skill-modern', 'space', NULL, 'modern', 'description', 'body', ?, ?, ?, ?, \
             NULL, 1, 0)",
        )
        .bind(&scripts_json)
        .bind(&references_json)
        .bind(&assets_json)
        .bind(&fixture.owner_id)
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO skills (skill_id, library, bot_id, name, description, body, \
             scripts_json, references_json, assets_json, by_user_id, plugin_id, seq, ordinal) \
             VALUES ('skill-legacy', 'space', NULL, 'legacy', 'description', 'body', ?, '[]', '[]', \
             ?, NULL, 1, 1)",
        )
        .bind(&legacy_scripts_json)
        .bind(&fixture.owner_id)
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO run_actions (action_id, run_id, step, seq, tool, arguments_json, \
             script, script_sha256, finished, status, output, truncated, omitted_bytes) \
             VALUES ('action-skill', 'run-1', 0, 2, 'run_skill_script', '{}', 'run.sh', ?, \
             1, 'succeeded', '', 0, 0)",
        )
        .bind(&run_script_sha)
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO approvals (approval_id, run_id, chat_id, bot_id, action_id, tool, \
             summary, reason, decided, expired, expires_at, seq, handoff, card_json) \
             VALUES ('approval-1', 'run-1', 'chat-1', 'bot-1', 'action-skill', \
             'run_skill_script', 'summary', 'rule', NULL, 0, NULL, 1, 0, ?)",
        )
        .bind(&card_json)
        .execute(&mut conn)
        .await
        .unwrap();
        conn.close().await.unwrap();

        let out_dir = tempfile::tempdir().unwrap();
        let out = out_dir.path().join("skills.tar.gz");
        let summary = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap();
        // Two base content blobs plus six Skill/Action/Approval script blobs,
        // and the base Plugin archive.
        assert_eq!(summary.blobs, 9);
        let expected = [
            (script_sha.as_str(), script_bytes),
            (reference_sha.as_str(), reference_bytes),
            (asset_sha.as_str(), asset_bytes),
            (history_sha.as_str(), history_bytes),
            (run_script_sha.as_str(), run_script_bytes),
            (approval_script_sha.as_str(), approval_script_bytes),
        ];
        for (sha, expected_bytes) in expected {
            let relative = format!("{}/{}", &sha[..2], sha);
            let blob = summary
                .manifest
                .blobs
                .iter()
                .find(|blob| blob.kind == BlobKind::Content && blob.path == relative)
                .unwrap_or_else(|| panic!("manifest is missing content blob {sha}"));
            assert_eq!(blob.sha256, sha);
            assert_eq!(blob.size, expected_bytes.len() as u64);
        }

        let bytes = std::fs::read(&out).unwrap();
        let (entries, parsed) = read_archive(&bytes).await;
        assert_eq!(parsed, summary.manifest);
        for (sha, expected_bytes) in expected {
            let entry_path = format!("blobs/{}/{}", &sha[..2], sha);
            let data = entries
                .get(&entry_path)
                .unwrap_or_else(|| panic!("archive is missing {entry_path}"));
            assert_eq!(sha256_hex(data), sha);
            assert_eq!(data.as_slice(), expected_bytes);
        }
        // The Skill rows and their JSON references survive untouched.
        let skills = rows_of(&entries, "skills");
        assert_eq!(skills.len(), 2);
        let modern = skills
            .iter()
            .find(|row| row.get("skill_id") == Some(&json!("skill-modern")))
            .unwrap();
        assert_eq!(modern.get("scripts_json"), Some(&json!(scripts_json)));
        assert_eq!(modern.get("references_json"), Some(&json!(references_json)));
        assert_eq!(modern.get("assets_json"), Some(&json!(assets_json)));
        let legacy = skills
            .iter()
            .find(|row| row.get("skill_id") == Some(&json!("skill-legacy")))
            .unwrap();
        assert_eq!(
            legacy.get("scripts_json"),
            Some(&json!(legacy_scripts_json))
        );
        let actions = rows_of(&entries, "run_actions");
        let action = actions
            .iter()
            .find(|row| row.get("action_id") == Some(&json!("action-skill")))
            .unwrap();
        assert_eq!(action.get("script_sha256"), Some(&json!(run_script_sha)));
        let approvals = rows_of(&entries, "approvals");
        assert_eq!(approvals.len(), 1);
        assert_eq!(approvals[0].get("card_json"), Some(&json!(card_json)));
    }

    #[tokio::test]
    async fn missing_or_corrupt_skill_blob_refuses_export_and_cleans_up() {
        let fixture = build_sqlite_fixture().await;
        let script_bytes: &[u8] = b"skill script bytes";
        let reference_bytes: &[u8] = b"skill reference bytes";
        let script_sha = write_blob(&fixture.blobs_dir, script_bytes).await;
        let reference_sha = write_blob(&fixture.blobs_dir, reference_bytes).await;
        let scripts_json = json!([{"name": "run.sh", "sha256": script_sha}]).to_string();
        let references_json = json!([{"name": "ref.md", "sha256": reference_sha}]).to_string();
        let mut conn = open_write_connection(&fixture.db_path).await;
        sqlx::query(
            "INSERT INTO skills (skill_id, library, bot_id, name, description, body, \
             scripts_json, references_json, assets_json, by_user_id, plugin_id, seq, ordinal) \
             VALUES ('skill-blobs', 'space', NULL, 'blobs', 'description', 'body', ?, ?, '[]', ?, \
             NULL, 1, 0)",
        )
        .bind(&scripts_json)
        .bind(&references_json)
        .bind(&fixture.owner_id)
        .execute(&mut conn)
        .await
        .unwrap();
        conn.close().await.unwrap();

        let out_dir = tempfile::tempdir().unwrap();
        let out = out_dir.path().join("skills.tar.gz");
        let script_path = fixture.blobs_dir.join(&script_sha[..2]).join(&script_sha);
        let saved_script = tokio::fs::read(&script_path).await.unwrap();
        tokio::fs::remove_file(&script_path).await.unwrap();
        let error = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap_err();
        assert!(matches!(error, TransferError::MissingBlob(_)), "{error}");
        assert!(!out.exists());
        assert_no_export_leftovers(out_dir.path());

        tokio::fs::write(&script_path, &saved_script).await.unwrap();
        let reference_path = fixture
            .blobs_dir
            .join(&reference_sha[..2])
            .join(&reference_sha);
        tokio::fs::write(&reference_path, b"tampered reference bytes")
            .await
            .unwrap();
        let error = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, TransferError::CorruptBlob { .. }),
            "{error}"
        );
        assert!(!out.exists());
        assert_no_export_leftovers(out_dir.path());
    }

    #[tokio::test]
    async fn active_run_rows_and_references_export_terminal_and_consistent() {
        let fixture = build_sqlite_fixture().await;
        let mut conn = open_write_connection(&fixture.db_path).await;
        let active_runs_json = json!([{
            "run": "run-active",
            "bot": "bot-1",
            "status": "running",
        }])
        .to_string();
        for (run_id, status, seq, reply, error) in [
            (
                "run-active",
                "running",
                7_i64,
                Some("reply-stale"),
                Some("stale-error"),
            ),
            ("run-queued", "queued", 7_i64, None, None),
            ("run-terminal", "failed", 7_i64, None, Some("old error")),
        ] {
            sqlx::query(
                "INSERT INTO runs (run_id, chat_id, thread_id, bot_id, acting_id, command_id, \
                 message_id, origin, quiet, status, seq, usage_seq, reply_id, error, approval_id, \
                 question_id, vault_request_id, waiting_json, cwd_writable, usage_uncached_input, \
                 usage_cache_read, usage_cache_write, usage_output, usage_reasoning, steps_json, \
                 plan_json, delivered, finished_at) \
                 VALUES (?, 'chat-1', 'thread-1', 'bot-1', ?, \
                 '00000000-0000-7000-8000-000000000001', 'msg-1', 'user', 0, ?, ?, ?, ?, ?, \
                 'approval-pending', 'question-pending', 'vault-request-1', \
                 '{\"reason\":\"control\"}', 0, 0, 0, 0, 0, 0, '[]', '[]', 0, ?)",
            )
            .bind(run_id)
            .bind(&fixture.owner_id)
            .bind(status)
            .bind(seq)
            .bind(seq)
            .bind(reply)
            .bind(error)
            .bind(if run_id == "run-terminal" {
                Some(55_i64)
            } else {
                None
            })
            .execute(&mut conn)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO run_metadata (run, model_name, thinking_level) VALUES \
             ('run-active', 'model-a', 'high')",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO run_actions (action_id, run_id, step, seq, tool, arguments_json, \
             finished, status, output, truncated, omitted_bytes, error, image_sha256, \
             screenshot_generation) VALUES \
             ('action-active-done', 'run-active', 0, 7, 'read', '{}', 1, 'succeeded', 'done', \
             0, 0, NULL, ?, 3)",
        )
        .bind(&fixture.content_sha)
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO run_actions (action_id, run_id, step, seq, tool, arguments_json, \
             finished, status, output, truncated, omitted_bytes, error, shell_json, \
             screenshot_generation) VALUES \
             ('action-active-pending', 'run-active', 1, 7, 'shell', '{}', 0, 'unknown', '', \
             0, 0, NULL, NULL, 4)",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO run_actions (action_id, run_id, step, seq, tool, arguments_json, \
             finished, status, output, truncated, omitted_bytes, error, screenshot_generation) \
             VALUES ('action-terminal', 'run-terminal', 0, 7, 'shell', '{}', 1, 'failed', \
             'bad', 0, 0, 'old failure', 7)",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        for (approval, run, decided, expired) in [
            ("approval-pending", "run-active", None, 0_i64),
            ("approval-decided", "run-active", Some(1_i64), 0_i64),
            ("approval-terminal", "run-terminal", None, 0_i64),
        ] {
            sqlx::query(
                "INSERT INTO approvals (approval_id, run_id, chat_id, bot_id, action_id, tool, \
                 summary, reason, decided, expired, expires_at, seq, handoff, card_json) \
                 VALUES (?, ?, 'chat-1', 'bot-1', 'action-active-pending', 'shell', 'summary', \
                 'rule', ?, ?, NULL, 7, 0, '{}')",
            )
            .bind(approval)
            .bind(run)
            .bind(decided)
            .bind(expired)
            .execute(&mut conn)
            .await
            .unwrap();
        }
        for (question, run, decision, closed) in [
            ("question-pending", "run-active", None, 0_i64),
            (
                "question-decided",
                "run-active",
                Some("{\"allow\":true}"),
                0_i64,
            ),
            ("question-terminal", "run-terminal", None, 0_i64),
        ] {
            sqlx::query(
                "INSERT INTO questions (question_id, message_id, run_id, chat_id, bot_id, \
                 acting_id, step, call_index, call, input_json, decision_json, expired, closed, \
                 seq) VALUES (?, 'msg-1', ?, 'chat-1', 'bot-1', ?, 0, 0, 'ask', '{}', ?, 0, ?, 7)",
            )
            .bind(question)
            .bind(run)
            .bind(&fixture.owner_id)
            .bind(decision)
            .bind(closed)
            .execute(&mut conn)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO tasks (task_id, group_id, root_message_id, thread_id, owner_id, state, \
             active_run_id, claimed_by_id, created, changed_seq, tags_json, needs_json) VALUES \
             ('task-active', 'group-1', 'msg-1', 'thread-1', ?, 'claimed', 'run-active', \
             'bot-1', 100, 7, '[]', '[]')",
        )
        .bind(&fixture.owner_id)
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO tasks (task_id, group_id, root_message_id, thread_id, owner_id, state, \
             active_run_id, claimed_by_id, created, changed_seq, tags_json, needs_json) VALUES \
             ('task-terminal', 'group-1', 'msg-1', 'thread-1', ?, 'blocked', 'run-terminal', \
             'bot-1', 100, 7, '[]', '[]')",
        )
        .bind(&fixture.owner_id)
        .execute(&mut conn)
        .await
        .unwrap();
        for (chat, status, active_run, failed) in [
            ("chat-1", "working", Some("run-active"), 0_i64),
            ("chat-failed", "working", Some("run-active"), 1_i64),
            ("chat-idle", "idle", None, 0_i64),
        ] {
            sqlx::query(
                "INSERT INTO chats (chat_id, owner_id, bot_id, status, active_run_id, plan_json, \
                 waiting_json, failed) VALUES (?, ?, 'bot-1', ?, ?, '[]', \
                 '{\"reason\":\"control\"}', ?)",
            )
            .bind(chat)
            .bind(&fixture.owner_id)
            .bind(status)
            .bind(active_run)
            .bind(failed)
            .execute(&mut conn)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO groups (group_id, owner_id, name, created, status, active_runs_json, \
             deleted_bots_json, failed) VALUES ('group-1', ?, 'Group', 100, 'working', ?, '[]', 0)",
        )
        .bind(&fixture.owner_id)
        .bind(&active_runs_json)
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO groups (group_id, owner_id, name, created, status, active_runs_json, \
             deleted_bots_json, failed) VALUES ('group-idle', ?, 'Idle', 100, 'idle', '[]', '[]', 0)",
        )
        .bind(&fixture.owner_id)
        .execute(&mut conn)
        .await
        .unwrap();
        for (thread, status) in [("thread-1", "working"), ("thread-2", "failed")] {
            sqlx::query(
                "INSERT INTO threads (thread_id, group_id, author, preview, created, created_seq, \
                 reply_count, participants_json, last_activity, last_activity_seq, last_run_status) \
                 VALUES (?, 'group-1', ?, 'preview', 100, 1, 0, '[]', 100, 1, ?)",
            )
            .bind(thread)
            .bind(&fixture.owner_id)
            .bind(status)
            .execute(&mut conn)
            .await
            .unwrap();
        }
        for (scheduled, run, status, error) in [
            (100_i64, "run-active", "running", Some("stale")),
            (200_i64, "run-terminal", "failed", Some("old")),
        ] {
            sqlx::query(
                "INSERT INTO standing_firings (work_id, scheduled_at, fired_at, seq, outcome_json, \
                 run_id, run_status, run_error) VALUES \
                 ('automation-1', ?, ?, 7, '{\"kind\":\"started\",\"run\":\"run-active\"}', ?, ?, ?)",
            )
            .bind(scheduled)
            .bind(scheduled)
            .bind(run)
            .bind(status)
            .bind(error)
            .execute(&mut conn)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO vault_entries (entry_id, owner_id, kind, name, label, hint, bots_json, \
             ephemeral_run_id, sealed_id, seq, ordinal) VALUES \
             ('vault-ephemeral', ?, 'api_key', 'ephemeral', 'Ephemeral', '', '[]', \
             'run-active', NULL, 7, 1)",
        )
        .bind(&fixture.owner_id)
        .execute(&mut conn)
        .await
        .unwrap();
        conn.close().await.unwrap();

        let out_dir = tempfile::tempdir().unwrap();
        let out = out_dir.path().join("active.tar.gz");
        let summary = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap();
        format::validate_manifest(&summary.manifest).unwrap();
        let bytes = std::fs::read(&out).unwrap();
        let (entries, parsed) = read_archive(&bytes).await;
        assert_eq!(parsed, summary.manifest);

        let runs = rows_of(&entries, "runs");
        let active = runs
            .iter()
            .find(|row| row.get("run_id") == Some(&json!("run-active")))
            .unwrap();
        assert_eq!(active.get("status"), Some(&json!("cancelled")));
        for cleared in [
            "approval_id",
            "question_id",
            "vault_request_id",
            "waiting_json",
            "reply_id",
            "error",
        ] {
            assert_eq!(active.get(cleared), Some(&Value::Null), "runs.{cleared}");
        }
        let queued = runs
            .iter()
            .find(|row| row.get("run_id") == Some(&json!("run-queued")))
            .unwrap();
        assert_eq!(queued.get("status"), Some(&json!("cancelled")));
        let terminal = runs
            .iter()
            .find(|row| row.get("run_id") == Some(&json!("run-terminal")))
            .unwrap();
        assert_eq!(terminal.get("status"), Some(&json!("failed")));
        assert_eq!(terminal.get("error"), Some(&json!("old error")));
        assert_eq!(terminal.get("reply_id"), Some(&json!(Value::Null)));
        assert_eq!(terminal.get("finished_at"), Some(&json!(55)));

        let actions = rows_of(&entries, "run_actions");
        let action_done = actions
            .iter()
            .find(|row| row.get("action_id") == Some(&json!("action-active-done")))
            .unwrap();
        assert_eq!(action_done.get("finished"), Some(&json!(1)));
        assert_eq!(action_done.get("status"), Some(&json!("succeeded")));
        assert_eq!(action_done.get("output"), Some(&json!("done")));
        assert_eq!(
            action_done.get("image_sha256"),
            Some(&json!(fixture.content_sha))
        );
        assert_eq!(action_done.get("screenshot_generation"), Some(&Value::Null));
        let action_pending = actions
            .iter()
            .find(|row| row.get("action_id") == Some(&json!("action-active-pending")))
            .unwrap();
        assert_eq!(action_pending.get("finished"), Some(&json!(1)));
        assert_eq!(action_pending.get("status"), Some(&json!("unknown")));
        assert_eq!(action_pending.get("output"), Some(&json!("")));
        assert_eq!(action_pending.get("truncated"), Some(&json!(0)));
        assert_eq!(action_pending.get("omitted_bytes"), Some(&json!(0)));
        assert_eq!(action_pending.get("error"), Some(&Value::Null));
        assert_eq!(action_pending.get("shell_json"), Some(&Value::Null));
        assert_eq!(action_pending.get("image_sha256"), Some(&Value::Null));
        assert_eq!(
            action_pending.get("screenshot_generation"),
            Some(&Value::Null)
        );
        let action_terminal = actions
            .iter()
            .find(|row| row.get("action_id") == Some(&json!("action-terminal")))
            .unwrap();
        assert_eq!(action_terminal.get("status"), Some(&json!("failed")));
        assert_eq!(action_terminal.get("error"), Some(&json!("old failure")));
        assert_eq!(
            action_terminal.get("screenshot_generation"),
            Some(&json!(7))
        );

        let approvals = rows_of(&entries, "approvals");
        let pending = approvals
            .iter()
            .find(|row| row.get("approval_id") == Some(&json!("approval-pending")))
            .unwrap();
        assert_eq!(pending.get("expired"), Some(&json!(1)));
        assert_eq!(pending.get("decided"), Some(&Value::Null));
        let decided = approvals
            .iter()
            .find(|row| row.get("approval_id") == Some(&json!("approval-decided")))
            .unwrap();
        assert_eq!(decided.get("expired"), Some(&json!(0)));
        assert_eq!(decided.get("decided"), Some(&json!(1)));
        let approval_terminal = approvals
            .iter()
            .find(|row| row.get("approval_id") == Some(&json!("approval-terminal")))
            .unwrap();
        assert_eq!(approval_terminal.get("expired"), Some(&json!(0)));

        let questions = rows_of(&entries, "questions");
        let pending_question = questions
            .iter()
            .find(|row| row.get("question_id") == Some(&json!("question-pending")))
            .unwrap();
        assert_eq!(pending_question.get("closed"), Some(&json!(1)));
        let decided_question = questions
            .iter()
            .find(|row| row.get("question_id") == Some(&json!("question-decided")))
            .unwrap();
        assert_eq!(decided_question.get("closed"), Some(&json!(0)));
        let terminal_question = questions
            .iter()
            .find(|row| row.get("question_id") == Some(&json!("question-terminal")))
            .unwrap();
        assert_eq!(terminal_question.get("closed"), Some(&json!(0)));

        let tasks = rows_of(&entries, "tasks");
        let active_task = tasks
            .iter()
            .find(|row| row.get("task_id") == Some(&json!("task-active")))
            .unwrap();
        assert_eq!(active_task.get("state"), Some(&json!("ready")));
        assert_eq!(active_task.get("active_run_id"), Some(&Value::Null));
        assert_eq!(active_task.get("claimed_by_id"), Some(&Value::Null));
        let terminal_task = tasks
            .iter()
            .find(|row| row.get("task_id") == Some(&json!("task-terminal")))
            .unwrap();
        assert_eq!(terminal_task.get("state"), Some(&json!("blocked")));
        assert_eq!(
            terminal_task.get("active_run_id"),
            Some(&json!("run-terminal"))
        );

        let chats = rows_of(&entries, "chats");
        let active_chat = chats
            .iter()
            .find(|row| row.get("chat_id") == Some(&json!("chat-1")))
            .unwrap();
        assert_eq!(active_chat.get("status"), Some(&json!("idle")));
        for cleared in ["active_run_id", "plan_json", "waiting_json"] {
            assert_eq!(
                active_chat.get(cleared),
                Some(&Value::Null),
                "chats.{cleared}"
            );
        }
        let failed_chat = chats
            .iter()
            .find(|row| row.get("chat_id") == Some(&json!("chat-failed")))
            .unwrap();
        assert_eq!(failed_chat.get("status"), Some(&json!("failed")));
        assert_eq!(failed_chat.get("active_run_id"), Some(&Value::Null));
        let idle_chat = chats
            .iter()
            .find(|row| row.get("chat_id") == Some(&json!("chat-idle")))
            .unwrap();
        assert_eq!(idle_chat.get("status"), Some(&json!("idle")));
        assert_eq!(idle_chat.get("plan_json"), Some(&json!("[]")));

        let groups = rows_of(&entries, "groups");
        let active_group = groups
            .iter()
            .find(|row| row.get("group_id") == Some(&json!("group-1")))
            .unwrap();
        assert_eq!(active_group.get("status"), Some(&json!("idle")));
        assert_eq!(active_group.get("active_runs_json"), Some(&json!("[]")));

        let threads = rows_of(&entries, "threads");
        assert_eq!(
            threads
                .iter()
                .find(|row| row.get("thread_id") == Some(&json!("thread-1")))
                .unwrap()
                .get("last_run_status"),
            Some(&json!("idle"))
        );
        assert_eq!(
            threads
                .iter()
                .find(|row| row.get("thread_id") == Some(&json!("thread-2")))
                .unwrap()
                .get("last_run_status"),
            Some(&json!("failed"))
        );

        let firings = rows_of(&entries, "standing_firings");
        let active_firing = firings
            .iter()
            .find(|row| row.get("scheduled_at") == Some(&json!(100)))
            .unwrap();
        assert_eq!(active_firing.get("run_status"), Some(&json!("cancelled")));
        assert_eq!(active_firing.get("run_error"), Some(&Value::Null));
        let terminal_firing = firings
            .iter()
            .find(|row| row.get("scheduled_at") == Some(&json!(200)))
            .unwrap();
        assert_eq!(terminal_firing.get("run_status"), Some(&json!("failed")));
        assert_eq!(terminal_firing.get("run_error"), Some(&json!("old")));

        let vault = rows_of(&entries, "vault_entries");
        assert_eq!(vault.len(), 1);
        assert_eq!(vault[0].get("entry_id"), Some(&json!("vault-1")));
        assert_eq!(vault[0].get("sealed_id"), Some(&Value::Null));
        assert_eq!(rows_of(&entries, "run_metadata").len(), 1);

        // A second export of the same snapshot produces byte-identical table
        // and blob entries (the manifest differs only in its creation time).
        let out2 = out_dir.path().join("active-again.tar.gz");
        let summary2 = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out2,
        )
        .await
        .unwrap();
        let bytes2 = std::fs::read(&out2).unwrap();
        let (entries2, _) = read_archive(&bytes2).await;
        assert_eq!(summary2.tables, summary.tables);
        assert_eq!(summary2.manifest.tables, summary.manifest.tables);
        assert_eq!(summary2.manifest.blobs, summary.manifest.blobs);
        for table in EXPORT_TABLES {
            let path = table_archive_path(table);
            assert_eq!(
                entries.get(&path),
                entries2.get(&path),
                "table {table} export must be deterministic"
            );
        }
        for blob in &summary.manifest.blobs {
            let path = blob_archive_path(&blob.path);
            assert_eq!(entries.get(&path), entries2.get(&path));
        }
    }

    #[tokio::test]
    async fn recorded_blob_size_mismatch_refuses_export() {
        let fixture = build_sqlite_fixture().await;
        let out_dir = tempfile::tempdir().unwrap();
        let out = out_dir.path().join("size.tar.gz");
        let mut conn = open_write_connection(&fixture.db_path).await;
        // The File blob's sha256 matches its bytes, but the row records a
        // different size.
        sqlx::query("UPDATE files SET size = size + 1 WHERE file_id = 'file-1'")
            .execute(&mut conn)
            .await
            .unwrap();
        let error = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap_err();
        assert!(matches!(error, TransferError::InvalidSource(_)), "{error}");
        assert!(error.to_string().contains("records"), "{error}");
        assert!(!out.exists());
        assert_no_export_leftovers(out_dir.path());

        // Restore the File row, then mutate a Page's recorded size.
        sqlx::query("UPDATE files SET size = size - 1 WHERE file_id = 'file-1'")
            .execute(&mut conn)
            .await
            .unwrap();
        sqlx::query("UPDATE pages SET size = size + 1 WHERE page_id = 'page-1'")
            .execute(&mut conn)
            .await
            .unwrap();
        let error = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap_err();
        assert!(matches!(error, TransferError::InvalidSource(_)), "{error}");
        assert!(!out.exists());
        assert_no_export_leftovers(out_dir.path());

        // Restore the Page row, then make two rows disagree on the recorded
        // size of the same content-addressed blob.
        sqlx::query("UPDATE pages SET size = size - 1 WHERE page_id = 'page-1'")
            .execute(&mut conn)
            .await
            .unwrap();
        sqlx::query("UPDATE file_scopes SET size = size + 1 WHERE file_id = 'file-1'")
            .execute(&mut conn)
            .await
            .unwrap();
        let error = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap_err();
        assert!(matches!(error, TransferError::InvalidSource(_)), "{error}");
        assert!(error.to_string().contains("same") || error.to_string().contains("another"));
        assert!(!out.exists());
        assert_no_export_leftovers(out_dir.path());
        conn.close().await.unwrap();
    }

    #[test]
    fn export_import_caps_match_shared_limits() {
        // import.rs imports these same constants from format.rs.
        let tables = |overrides: &[(&str, u64)]| -> Vec<ExportTable> {
            EXPORT_TABLES
                .iter()
                .map(|name| {
                    let rows = overrides
                        .iter()
                        .find(|(table, _)| *table == *name)
                        .map_or(0, |(_, rows)| *rows);
                    ExportTable {
                        name: (*name).to_owned(),
                        rows,
                        bytes: 0,
                        sha256: sha256_hex(b""),
                    }
                })
                .collect()
        };
        validate_import_caps(&tables(&[]), 0).unwrap();
        validate_import_caps(
            &tables(&[
                ("accounts", MAX_IMPORT_ACCOUNTS as u64),
                ("space_users", MAX_IMPORT_SPACE_USERS as u64),
            ]),
            MAX_IMPORT_ACTIVE_RUNS,
        )
        .unwrap();
        assert!(
            validate_import_caps(&tables(&[("accounts", MAX_IMPORT_ACCOUNTS as u64 + 1)]), 0)
                .is_err()
        );
        assert!(
            validate_import_caps(
                &tables(&[("space_users", MAX_IMPORT_SPACE_USERS as u64 + 1)]),
                0
            )
            .is_err()
        );
        assert!(
            validate_import_caps(
                &tables(&[
                    ("accounts", MAX_IMPORT_ACCOUNTS as u64),
                    ("space_users", MAX_IMPORT_SPACE_USERS as u64),
                ]),
                MAX_IMPORT_ACTIVE_RUNS + 1
            )
            .is_err()
        );
        let base_rows = MAX_IMPORT_ACCOUNTS as u64 + MAX_IMPORT_SPACE_USERS as u64;
        let at_row_cap = tables(&[
            ("accounts", MAX_IMPORT_ACCOUNTS as u64),
            ("space_users", MAX_IMPORT_SPACE_USERS as u64),
            ("messages", MAX_IMPORT_ROWS - base_rows),
        ]);
        validate_import_caps(&at_row_cap, 0).unwrap();
        let over_row_cap = tables(&[
            ("accounts", MAX_IMPORT_ACCOUNTS as u64),
            ("space_users", MAX_IMPORT_SPACE_USERS as u64),
            ("messages", MAX_IMPORT_ROWS - base_rows + 1),
        ]);
        let error = validate_import_caps(&over_row_cap, 0).unwrap_err();
        assert!(error.to_string().contains("table rows"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn staging_directory_is_private_to_the_owner() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        create_private_staging_dir(&staging).unwrap();
        let mode = std::fs::symlink_metadata(&staging)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
        std::fs::remove_dir(&staging).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn export_staging_ignores_predictable_symlink_traps_and_refuses_symlink_destination() {
        let fixture = build_sqlite_fixture().await;
        let out_dir = tempfile::tempdir().unwrap();
        let victim_dir = tempfile::tempdir().unwrap();
        let victim = victim_dir.path().join("victim.txt");
        std::fs::write(&victim, b"do not touch").unwrap();
        let out = out_dir.path().join("secure.tar.gz");
        // The old predictable sibling names are precreated as symlinks to a
        // victim file; the new private staging directory never uses them.
        let old_partial = out_dir.path().join("secure.tar.gz.partial");
        let old_spool = out_dir.path().join("secure.tar.gz.partial.messages.spool");
        std::os::unix::fs::symlink(&victim, &old_partial).unwrap();
        std::os::unix::fs::symlink(&victim, &old_spool).unwrap();
        // A symlink destination is refused (including a dangling one) and its
        // target is never overwritten or created.
        let dest_link = out_dir.path().join("dest-link.tar.gz");
        std::os::unix::fs::symlink(&victim, &dest_link).unwrap();
        let error = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &dest_link,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, TransferError::InvalidDestination(_)),
            "{error}"
        );
        assert_eq!(std::fs::read(&victim).unwrap(), b"do not touch");
        assert_eq!(std::fs::read_link(&dest_link).unwrap(), victim);
        let dangling_target = victim_dir.path().join("must-not-be-created");
        let dangling = out_dir.path().join("dangling.tar.gz");
        std::os::unix::fs::symlink(&dangling_target, &dangling).unwrap();
        let error = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &dangling,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, TransferError::InvalidDestination(_)),
            "{error}"
        );
        assert!(!dangling_target.exists());
        assert_eq!(std::fs::read_link(&dangling).unwrap(), dangling_target);

        let summary = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap();
        assert_eq!(summary.tables, EXPORT_TABLES.len());
        assert_eq!(std::fs::read(&victim).unwrap(), b"do not touch");
        assert_eq!(std::fs::read_link(&old_partial).unwrap(), victim);
        assert_eq!(std::fs::read_link(&old_spool).unwrap(), victim);
        assert_eq!(std::fs::read_link(&dest_link).unwrap(), victim);
        assert_eq!(std::fs::read_link(&dangling).unwrap(), dangling_target);
        let bytes = std::fs::read(&out).unwrap();
        let (entries, parsed) = read_archive(&bytes).await;
        assert_eq!(parsed, summary.manifest);
        assert!(entries.contains_key("manifest.json"));
        assert!(entries.contains_key(&table_archive_path("messages")));
        let mut names: Vec<String> = std::fs::read_dir(out_dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "dangling.tar.gz",
                "dest-link.tar.gz",
                "secure.tar.gz",
                "secure.tar.gz.partial",
                "secure.tar.gz.partial.messages.spool",
            ]
        );

        // An existing regular destination file is atomically replaced.
        std::fs::write(&out, b"old archive bytes").unwrap();
        let summary = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap();
        let replacement = std::fs::read(&out).unwrap();
        let (replacement_entries, replacement_manifest) = read_archive(&replacement).await;
        assert_eq!(replacement_manifest, summary.manifest);
        assert_eq!(
            replacement_entries.get(&table_archive_path("messages")),
            entries.get(&table_archive_path("messages"))
        );
        // A directory destination is refused without leaving staging output.
        let directory = out_dir.path().join("directory.tar.gz");
        std::fs::create_dir(&directory).unwrap();
        let error = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &directory,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, TransferError::InvalidDestination(_)),
            "{error}"
        );
        let mut names_after: Vec<String> = std::fs::read_dir(out_dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names_after.sort();
        assert_eq!(
            names_after,
            [
                "dangling.tar.gz",
                "dest-link.tar.gz",
                "directory.tar.gz",
                "secure.tar.gz",
                "secure.tar.gz.partial",
                "secure.tar.gz.partial.messages.spool",
            ]
        );

        // The no-follow constructor itself refuses a precreated symlink.
        let trap = out_dir.path().join("create-new-trap");
        std::os::unix::fs::symlink(&victim, &trap).unwrap();
        let error = create_new_export_file(&trap).await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&victim).unwrap(), b"do not touch");
    }

    #[tokio::test]
    async fn export_refuses_bad_sources_and_destination() {
        let fixture = build_sqlite_fixture().await;
        let out_dir = tempfile::tempdir().unwrap();
        let out = out_dir.path().join("export.tar.gz");

        // Destination is a directory.
        let dir_holder = tempfile::tempdir().unwrap();
        let directory = dir_holder.path().join("dir");
        std::fs::create_dir(&directory).unwrap();
        let error = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &directory,
        )
        .await
        .unwrap_err();
        assert!(matches!(error, TransferError::InvalidDestination(_)));

        // Wrong schema version in requested meta.
        let mut wrong = meta_for(&fixture);
        wrong.schema_version = SCHEMA_VERSION - 1;
        let error = export_sqlite_snapshot(&fixture.db_path, &fixture.blobs_dir, &wrong, &out)
            .await
            .unwrap_err();
        assert!(matches!(error, TransferError::InvalidSource(_)), "{error}");

        // Wrong space id.
        let mut wrong = meta_for(&fixture);
        wrong.space_id = Id::new();
        let error = export_sqlite_snapshot(&fixture.db_path, &fixture.blobs_dir, &wrong, &out)
            .await
            .unwrap_err();
        assert!(matches!(error, TransferError::InvalidSource(_)), "{error}");

        let pool = sqlx::SqlitePool::connect_with(
            sqlx::sqlite::SqliteConnectOptions::new()
                .filename(&fixture.db_path)
                .create_if_missing(false),
        )
        .await
        .unwrap();

        // Database schema version is not this build's.
        sqlx::query("PRAGMA user_version = 60")
            .execute(&pool)
            .await
            .unwrap();
        let error = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap_err();
        assert!(matches!(error, TransferError::InvalidSource(_)), "{error}");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {}",
            neha_record_sql::schema::SCHEMA_VERSION
        )))
        .execute(&pool)
        .await
        .unwrap();

        // Missing owner row.
        sqlx::query("UPDATE space_users SET role = 'admin' WHERE role = 'owner'")
            .execute(&pool)
            .await
            .unwrap();
        let error = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap_err();
        assert!(matches!(error, TransferError::InvalidSource(_)), "{error}");
        sqlx::query("UPDATE space_users SET role = 'owner' WHERE role = 'admin'")
            .execute(&pool)
            .await
            .unwrap();

        // Missing whitelisted table.
        sqlx::query("DROP TABLE notification_mutes")
            .execute(&pool)
            .await
            .unwrap();
        let error = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap_err();
        assert!(matches!(error, TransferError::InvalidSource(_)), "{error}");
        pool.close().await;
        assert!(!out.exists());
        assert_no_export_leftovers(out_dir.path());
    }

    #[tokio::test]
    async fn sqlite_export_refuses_untrusted_projection_state() {
        let fixture = build_sqlite_fixture().await;
        let pool = sqlx::SqlitePool::connect_with(
            sqlx::sqlite::SqliteConnectOptions::new()
                .filename(&fixture.db_path)
                .create_if_missing(false),
        )
        .await
        .unwrap();
        let out_dir = tempfile::tempdir().unwrap();
        // Schema 78 retires projection_seq for current readers, while a rolling
        // schema-77 reader still depends on it. An unfinished rebuild remains
        // untrusted at every reader version.
        for (case, refusals) in [
            (
                "missing legacy cursor",
                &[
                    "UPDATE meta SET value = '77' WHERE key = 'min_reader_version'",
                    "DELETE FROM meta WHERE key = 'projection_seq'",
                ][..],
            ),
            (
                "stale legacy cursor",
                &[
                    "UPDATE meta SET value = '77' WHERE key = 'min_reader_version'",
                    "UPDATE meta SET value = '6' WHERE key = 'projection_seq'",
                ][..],
            ),
            (
                "unfinished rebuild",
                &["INSERT OR REPLACE INTO meta (key, value) VALUES ('rebuild_cursor', '3')"][..],
            ),
        ] {
            for refusal in refusals {
                sqlx::query(*refusal).execute(&pool).await.unwrap();
            }
            let out = out_dir.path().join("refused.tar.gz");
            let error = export_sqlite_snapshot(
                &fixture.db_path,
                &fixture.blobs_dir,
                &meta_for(&fixture),
                &out,
            )
            .await
            .unwrap_err();
            assert!(
                matches!(&error, TransferError::InvalidSource(_)),
                "{case}: unexpected error {error:?}"
            );
            let message = error.to_string();
            assert!(
                message.contains("not trusted") && message.contains("previous release"),
                "{case}: {message}"
            );
            assert!(
                !out.exists(),
                "{case}: a refused export produced an archive"
            );
            assert_no_export_leftovers(out_dir.path());
            sqlx::query(
                "INSERT INTO meta (key, value) VALUES ('projection_seq', '7') \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query("UPDATE meta SET value = '78' WHERE key = 'min_reader_version'")
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("DELETE FROM meta WHERE key = 'rebuild_cursor'")
                .execute(&pool)
                .await
                .unwrap();
        }
        // Restored trust still exports normally.
        let out = out_dir.path().join("trusted.tar.gz");
        let summary = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap();
        assert_eq!(summary.manifest.meta.projection_seq, 7);
        assert!(out.is_file());
        pool.close().await;
    }

    #[test]
    fn export_manifest_synthesizes_canonical_markers_from_last_seq() {
        let space_id = Id::new();
        let meta = SpaceExportMeta {
            space_id,
            name: "Source Space".to_owned(),
            address: "source".to_owned(),
            schema_version: SCHEMA_VERSION,
            host_schema_version: 18,
        };
        let raw = |last_seq: Option<&str>| RawSourceMeta {
            schema_version: SCHEMA_VERSION,
            space_scope: Some(space_id.to_string()),
            last_seq: last_seq.map(str::to_owned),
            floor_seq: Some("0".to_owned()),
            used_bot_workspace_dirs: Vec::new(),
            min_reader_version: Some(SCHEMA_VERSION.to_string()),
        };
        let resolved = resolve_export_meta(&meta, raw(Some("7"))).unwrap();
        assert_eq!(resolved.projection_seq, 7);
        assert_eq!(
            resolved.hot_state_manifest_version,
            neha_record::projection::HOT_STATE_MANIFEST_VERSION
        );
        assert_eq!(
            resolved.max_authority_kind_version,
            neha_record::projection::MAX_AUTHORITY_KIND_VERSION.to_string()
        );
        let error = resolve_export_meta(&meta, raw(None)).unwrap_err();
        assert!(
            matches!(error, TransferError::InvalidSource(_)),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn sqlite_export_reads_committed_wal_snapshot_while_writer_is_open() {
        let fixture = build_sqlite_fixture().await;
        let pool = sqlx::SqlitePool::connect_with(
            sqlx::sqlite::SqliteConnectOptions::new()
                .filename(&fixture.db_path)
                .create_if_missing(false)
                .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal),
        )
        .await
        .unwrap();
        // An uncommitted write must neither block the read-only export nor
        // appear in the snapshot it reads.
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO messages (message_id, chat_id, author, text, text_folded, at, seq, \
             runs_json, mentions_json, all_bots, compacted) \
             VALUES ('msg-uncommitted', 'chat-1', 'user:owner', 'unseen', 'unseen', 11, 8, \
             '[]', '[]', 0, 0)",
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        let out_dir = tempfile::tempdir().unwrap();
        let out = out_dir.path().join("wal.tar.gz");
        let summary = export_sqlite_snapshot(
            &fixture.db_path,
            &fixture.blobs_dir,
            &meta_for(&fixture),
            &out,
        )
        .await
        .unwrap();
        assert_eq!(summary.manifest.meta.last_seq, 7);
        tx.rollback().await.unwrap();
        let bytes = std::fs::read(&out).unwrap();
        let (entries, _) = read_archive(&bytes).await;
        let messages = rows_of(&entries, "messages");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].get("text"), Some(&json!("hello archive")));
        pool.close().await;
    }

    #[tokio::test]
    async fn minimal_space_without_blobs_dir_exports() {
        let dir = tempfile::tempdir().unwrap();
        let home = crate::Home::open(dir.path()).unwrap();
        let store = std::sync::Arc::new(neha_record_sql::store::Store::open(&home).await.unwrap());
        let space_id: Id = store.space_scope().parse().unwrap();
        let projected = store.open_projected().await.unwrap();
        let owner = Id::new();
        projected
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "export:minimal",
                vec![neha::record::EventDraft::new(
                    neha::record::EventKind::UserJoined,
                    neha::record::Author::User(owner),
                    json!({"display_name": "Owner", "is_admin": true}),
                )],
            ))
            .await
            .unwrap();
        drop(projected);
        std::sync::Arc::try_unwrap(store)
            .ok()
            .expect("the projection released its record")
            .close()
            .await
            .unwrap();
        let out = dir.path().join("minimal.tar.gz");
        // The blobs directory intentionally does not exist.
        let meta = SpaceExportMeta {
            space_id,
            name: String::new(),
            address: String::new(),
            schema_version: SCHEMA_VERSION,
            host_schema_version: 18,
        };
        let summary =
            export_sqlite_snapshot(&home.db_path(), &dir.path().join("absent"), &meta, &out)
                .await
                .unwrap();
        assert!(summary.rows >= 1);
        assert_eq!(summary.blobs, 0);
        assert_eq!(summary.manifest.meta.last_seq, 1);
        assert_eq!(summary.manifest.meta.projection_seq, 1);
        assert!(out.is_file());
    }

    #[cfg(feature = "postgres")]
    mod postgres_export {
        use super::*;
        use sqlx::PgPool;

        async fn insert_fixture(
            pool: &PgPool,
            space_id: Id,
            owner_id: &str,
            content_sha: &str,
            plugin_digest: &str,
        ) {
            let mut tx = pool.begin().await.unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(space_id.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(space_id.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO space_cursors (space_id, last_seq) VALUES ($1::uuid, 4) \
                 ON CONFLICT (space_id) DO UPDATE SET last_seq = excluded.last_seq",
            )
            .bind(*space_id.as_uuid())
            .execute(&mut *tx)
            .await
            .unwrap();
            for (key, value) in [
                ("space_scope", space_id.to_string()),
                ("floor_seq", "0".to_owned()),
                ("projection_seq", "4".to_owned()),
                (
                    "hot_state_manifest_version",
                    neha_record::projection::HOT_STATE_MANIFEST_VERSION.to_owned(),
                ),
                (
                    "max_authority_kind_version",
                    neha_record::projection::MAX_AUTHORITY_KIND_VERSION.to_string(),
                ),
                ("min_reader_version", SCHEMA_VERSION.to_string()),
            ] {
                sqlx::query(
                    "INSERT INTO meta (space_id, key, value) VALUES ($1::uuid, $2, $3) \
                     ON CONFLICT (space_id, key) DO UPDATE SET value = excluded.value",
                )
                .bind(*space_id.as_uuid())
                .bind(key)
                .bind(value)
                .execute(&mut *tx)
                .await
                .unwrap();
            }
            // The export trust check proves the physical tail event exists at
            // `last_seq`; the fixture's projection rows stand for the rest.
            sqlx::query(
                "INSERT INTO events (space_id, seq, kind, class, version, at, author, acting, command, data) \
                 VALUES ($1::uuid, 4, 'space_updated', 'authority', 1, 0, '{}', NULL, NULL, '{}')",
            )
            .bind(*space_id.as_uuid())
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO bot_workspace_dir_reservations \
                 (space_id, computer_id, folder_name, owner_bot_id) \
                 VALUES ($1::uuid, 'computer-source', 'old-bot-folder', NULL)",
            )
            .bind(*space_id.as_uuid())
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO accounts (space_id, id, display_name, password_hash, is_admin, created_at, role) \
                 VALUES ($1::uuid, $2, 'Owner', 'source-password-hash', 1, 1, 'owner')",
            )
            .bind(*space_id.as_uuid())
            .bind(owner_id)
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO space_users (space_id, user_id, display_name, role, authenticator, updated_seq) \
                 VALUES ($1::uuid, $2, 'Owner', 'owner', 1, 4)",
            )
            .bind(*space_id.as_uuid())
            .bind(owner_id)
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO account_identities (space_id, account_id, issuer, subject, created_at) \
                 VALUES ($1::uuid, $2, 'neha-host', 'source-subject', 1)",
            )
            .bind(*space_id.as_uuid())
            .bind(owner_id)
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO messages (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                 runs_json, mentions_json, all_bots, compacted) \
                 VALUES ($1::uuid, 'msg-1', 'chat-1', $2, 'pg message', 'pg message', 10, 1, '[]', '[]', 0, 0)",
            )
            .bind(*space_id.as_uuid())
            .bind(format!("user:{owner_id}"))
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO files (space_id, file_id, chat_id, name, name_folded, media_type, sha256, size, author, at, seq) \
                 VALUES ($1::uuid, 'file-1', 'chat-1', 'pg.txt', 'pg.txt', 'text/plain', $2, $3, $4, 10, 1)",
            )
            .bind(*space_id.as_uuid())
            .bind(content_sha)
            .bind(16_i64)
            .bind(format!("user:{owner_id}"))
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO vault_entries (space_id, entry_id, owner_id, kind, name, label, hint, bots_json, sealed_id, seq, ordinal) \
                 VALUES ($1::uuid, 'vault-1', $2, 'api_key', 'vault-pg', 'Vault PG', 'hint', '[]', 'sealed-1', 1, 0)",
            )
            .bind(*space_id.as_uuid())
            .bind(owner_id)
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO memory_tombstones \
                 (space_id, bot_id, scope, scope_id, acting_user_id, match_hash, text, removed_seq) \
                 VALUES ($1::uuid, 'bot-1', 'owner', '', $2, $3, 'pg never tell', 3)",
            )
            .bind(*space_id.as_uuid())
            .bind(owner_id)
            .bind(sha256_hex(b"pg never tell"))
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO plugins (space_id, plugin_id, name, version, digest, source, enabled, servers_json, skills_json, skipped_json, seq, ordinal) \
                 VALUES ($1::uuid, 'plugin-1', 'fixture', '1.0.0', $2, 'url', 1, '[]', '[]', '[]', 1, 0)",
            )
            .bind(*space_id.as_uuid())
            .bind(plugin_digest)
            .execute(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }

        #[tokio::test]
        async fn postgres_export_reads_snapshot_and_redacts() {
            let Some(url) = neha_record_sql::postgres::test_database_url() else {
                eprintln!("skipping PostgreSQL export test: NEHA_TEST_DATABASE_URL is not set");
                return;
            };
            let (pool, schema) = neha_record_sql::postgres::test_pool(&url).await.unwrap();
            let blobs_dir = tempfile::tempdir().unwrap();
            let blobs = Blobs::open(
                &blobs_dir.path().join("blobs"),
                &crate::config::Storage::Local,
            )
            .unwrap();
            let content = b"postgres content";
            let content_sha = blobs.put_slice(content).await.unwrap();
            let plugin_files = BTreeMap::from([(
                "plugin.json".to_owned(),
                br#"{"$schema":"https://agent-plugins.org/schemas/1.1.0/plugin.json","name":"fixture"}"#.to_vec(),
            )]);
            let plugin_digest = crate::plugins::digest(&plugin_files);
            let archive = crate::plugins::encode_stored_archive(&plugin_files).unwrap();
            blobs
                .put_plugin_archive(&plugin_digest, &archive)
                .await
                .unwrap();
            let space_id = Id::new();
            let owner_id = Id::new().to_string();
            let admin = neha_record_sql::postgres::test_admin_pool(&url, &schema)
                .await
                .unwrap();
            insert_fixture(&admin, space_id, &owner_id, &content_sha, &plugin_digest).await;
            let out_dir = tempfile::tempdir().unwrap();
            let out = out_dir.path().join("pg-export.tar.gz");
            let meta = SpaceExportMeta {
                space_id,
                name: "PG Space".to_owned(),
                address: String::new(),
                schema_version: SCHEMA_VERSION,
                host_schema_version: 18,
            };
            let summary = export_postgres_snapshot(pool.as_ref(), space_id, &blobs, &meta, &out)
                .await
                .unwrap();
            assert_eq!(summary.tables, EXPORT_TABLES.len());
            assert_eq!(summary.manifest.meta.last_seq, 4);
            assert_eq!(
                summary.manifest.meta.used_bot_workspace_dirs,
                vec!["old-bot-folder"]
            );
            assert_eq!(summary.blobs, 2);
            let bytes = std::fs::read(&out).unwrap();
            let (entries, parsed) = read_archive(&bytes).await;
            assert_eq!(parsed, summary.manifest);
            let accounts = rows_of(&entries, "accounts");
            assert_eq!(accounts.len(), 1);
            assert_eq!(accounts[0].get("password_hash"), Some(&json!("!")));
            let users = rows_of(&entries, "space_users");
            assert_eq!(users[0].get("authenticator"), Some(&json!(0)));
            let vault = rows_of(&entries, "vault_entries");
            assert_eq!(vault[0].get("sealed_id"), Some(&Value::Null));
            let identities = rows_of(&entries, "account_identities");
            assert_eq!(identities.len(), 1);
            assert_eq!(identities[0].get("account_id"), Some(&json!(owner_id)));
            let tombstones = rows_of(&entries, "memory_tombstones");
            assert_eq!(tombstones.len(), 1);
            assert_eq!(tombstones[0].get("text"), Some(&json!("pg never tell")));
            assert_eq!(tombstones[0].get("removed_seq"), Some(&json!(3)));
            assert_eq!(
                tombstones[0].get("match_hash"),
                Some(&json!(sha256_hex(b"pg never tell")))
            );
            let messages = rows_of(&entries, "messages");
            assert_eq!(messages[0].get("text"), Some(&json!("pg message")));
            assert!(!messages[0].contains_key("space_id"));
            assert_eq!(entries.len(), EXPORT_TABLES.len() + 2 + 1);
            assert!(!out_dir.path().join("pg-export.tar.gz.partial").exists());

            // A stale compatibility marker refuses the export and leaves no
            // archive or staging directory behind.
            sqlx::query(
                "UPDATE meta SET value = '77' WHERE space_id = $1::uuid AND key = 'min_reader_version'",
            )
            .bind(*space_id.as_uuid())
            .execute(&admin)
            .await
            .unwrap();
            sqlx::query(
                "UPDATE meta SET value = '3' WHERE space_id = $1::uuid AND key = 'projection_seq'",
            )
            .bind(*space_id.as_uuid())
            .execute(&admin)
            .await
            .unwrap();
            let refused = out_dir.path().join("pg-refused.tar.gz");
            let error = export_postgres_snapshot(pool.as_ref(), space_id, &blobs, &meta, &refused)
                .await
                .unwrap_err();
            assert!(
                matches!(error, TransferError::InvalidSource(_)),
                "unexpected error {error:?}"
            );
            assert!(error.to_string().contains("not trusted"), "{error}");
            assert!(!refused.exists());
            let leftovers: Vec<_> = std::fs::read_dir(out_dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name != "pg-export.tar.gz")
                .collect();
            assert!(leftovers.is_empty(), "leftover export files: {leftovers:?}");
            admin.close().await;
        }
    }
}
