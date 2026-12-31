//! Lazy full-output spill files for oversized `shell` and `process_*` streams.
//!
//! Normal outputs that fit the in-memory window create no file at all. Once a
//! stream overflows its in-memory bound—and only when the command carries no
//! Vault credentials—the Computer writes the complete stream to a managed
//! `.neha-outputs/` folder under the Bot's workspace root so the Bot can read
//! or search it with `read_file(offset, limit)` or `shell` without re-running
//! the command.

use std::ffi::OsStr;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use neha::redact::SecretSet;
use neha::vault::SecretString;
use zeroize::Zeroize as _;

use super::fs::SpillDir;
use super::shell::is_neha_env_key;
use super::{LocalRuntime, Mode};

/// Directory under a Bot's workspace folder holding lazy full-output spill files.
pub(super) const OUTPUT_SPILL_DIR_NAME: &str = ".neha-outputs";
/// Hard per-stream spill cap (20 MiB) so runaway output cannot fill the disk.
pub(super) const MAX_SPILL_BYTES: u64 = 20 * 1024 * 1024;
/// Maximum spill files kept per Bot workspace before oldest files are pruned.
const MAX_SPILL_FILES: usize = 50;
/// Maximum age of a spill file before opportunistic pruning removes it.
const MAX_SPILL_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// Longest sanitized stem in a spill file name.
const MAX_STEM_CHARS: usize = 64;

/// Runtime-injected short-lived tokens (`NEHA_BOT_TOKEN`) that must never be
/// persisted into a spill file even when no Vault credentials are present.
#[derive(Clone, Default)]
pub(super) struct SpillGuard {
    tokens: Vec<SecretString>,
}

impl std::fmt::Debug for SpillGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpillGuard")
            .field("token_count", &self.tokens.len())
            .finish()
    }
}

/// Where one Bot's spill files live and how their paths are shown to the Bot.
#[derive(Clone, Debug)]
pub(super) struct SpillTarget {
    /// Verified root directory walked from without following symlinks.
    anchor: PathBuf,
    /// Relative subdirectories between `anchor` and `.neha-outputs/`.
    relative_parent: PathBuf,
    /// Whether ancestors above `anchor` must also reject Windows reparse points.
    strict_ancestors: bool,
    /// Relative prefix from the Run's working directory to `.neha-outputs`, or
    /// `None` to show the full absolute path (used in Machine mode with an
    /// external working directory so the repo stays clean).
    relative_prefix: Option<String>,
    /// Tokens that abort spilling if detected in plain or encoded output.
    guard: SpillGuard,
}

impl SpillTarget {
    /// Builds one spill target for a Bot workspace.
    pub(super) fn for_runtime(runtime: &LocalRuntime, guard: SpillGuard) -> Self {
        let base = runtime.base();
        match runtime.mode {
            Mode::Managed => {
                // On Hosted and Worker Computers, `runtime.root` is the
                // Computer's workspace and `runtime.base()` is the Bot's own
                // folder inside it. Spilling into `base/.neha-outputs/` isolates
                // each Bot's quota and avoids `../` components that Windows
                // managed `read_file` rejects.
                let relative_parent = base
                    .strip_prefix(&runtime.root)
                    .map(Path::to_path_buf)
                    .unwrap_or_default();
                Self {
                    anchor: runtime.root.clone(),
                    relative_parent,
                    strict_ancestors: true,
                    relative_prefix: Some(OUTPUT_SPILL_DIR_NAME.to_owned()),
                    guard,
                }
            }
            Mode::Machine => {
                // On a Local Computer, `runtime.root` is always the Bot's own
                // folder while `runtime.base()` may be an external git repo.
                // Spilling under `runtime.root/.neha-outputs/` keeps external
                // repos clean.
                let relative_prefix =
                    (base == runtime.root).then(|| OUTPUT_SPILL_DIR_NAME.to_owned());
                Self {
                    anchor: runtime.root.clone(),
                    relative_parent: PathBuf::new(),
                    strict_ancestors: false,
                    relative_prefix,
                    guard,
                }
            }
        }
    }

    fn dir_path(&self) -> PathBuf {
        if self.relative_parent.as_os_str().is_empty() {
            self.anchor.join(OUTPUT_SPILL_DIR_NAME)
        } else {
            self.anchor
                .join(&self.relative_parent)
                .join(OUTPUT_SPILL_DIR_NAME)
        }
    }

    /// Formats the Bot-facing path for `file_name`.
    fn shown_path(&self, file_name: &str) -> String {
        match self.relative_prefix.as_deref() {
            Some(prefix) => format!("{prefix}/{file_name}"),
            None => self
                .dir_path()
                .join(file_name)
                .to_string_lossy()
                .into_owned(),
        }
    }
}

/// Returns whether a shell or process start carries Vault credentials.
///
/// The `NEHA_` prefix is reserved by [`neha::vault`] so Space-injected system
/// variables (`NEHA_BOT_TOKEN`, `NEHA_SPACE_URL`, `NEHA_CHAT`, etc.) never
/// collide with Vault entries; any non-`NEHA_` environment entry or any
/// `secret_files` entry means Vault secrets were delivered and spilling to
/// disk is skipped.
fn has_vault_credentials(env: &[(String, String)], secret_files: &[(String, String)]) -> bool {
    !secret_files.is_empty()
        || env
            .iter()
            .any(|(key, _)| !is_neha_env_key(OsStr::new(key.as_str())))
}

/// Builds the spill guard for one shell or process start, or returns `None` to
/// disable spilling completely when Vault credentials are present.
pub(super) fn spill_guard(
    env: &[(String, String)],
    secret_files: &[(String, String)],
) -> Option<SpillGuard> {
    if has_vault_credentials(env, secret_files) {
        return None;
    }
    let tokens = env
        .iter()
        .filter(|(key, value)| key.eq_ignore_ascii_case("NEHA_BOT_TOKEN") && !value.is_empty())
        .map(|(_, value)| SecretString::from(value.as_str()))
        .collect();
    Some(SpillGuard { tokens })
}

/// Lazy single-stream spill writer.
///
/// Performs zero filesystem I/O until [`Self::spill_initial_and_chunk`] is
/// called on first overflow. Any write failure, symlink refusal, token match,
/// or cap exceedance removes the incomplete file via its pinned directory
/// handle, disables spilling, and never interrupts stream collection.
pub(super) struct OutputSpill {
    target: SpillTarget,
    file_name: String,
    max_bytes: u64,
    dir: Option<SpillDir>,
    file: Option<File>,
    shown_path: Option<String>,
    written: u64,
    disabled: bool,
    secrets: Option<SecretSet>,
    holdback: usize,
    pending: Vec<u8>,
}

impl OutputSpill {
    /// Creates a lazy spill handle for one stream.
    pub(super) fn new(target: SpillTarget, stem: &str, stream: &'static str) -> Self {
        Self::with_max_bytes(target, stem, stream, MAX_SPILL_BYTES)
    }

    /// Creates a lazy spill handle with an explicit byte cap (used in tests).
    pub(super) fn with_max_bytes(
        target: SpillTarget,
        stem: &str,
        stream: &'static str,
        max_bytes: u64,
    ) -> Self {
        let safe_stem = sanitize_stem(stem);
        let file_name = format!("{safe_stem}.{stream}.log");
        Self {
            target,
            file_name,
            max_bytes,
            dir: None,
            file: None,
            shown_path: None,
            written: 0,
            disabled: false,
            secrets: None,
            holdback: 0,
            pending: Vec::new(),
        }
    }

    /// Whether a spill file is currently open and accepting bytes.
    pub(super) fn is_active(&self) -> bool {
        self.file.is_some() && !self.disabled
    }

    /// Whether spilling was permanently disabled (cap exceeded, token detected,
    /// or I/O failed).
    pub(super) fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// Returns the Bot-facing spill path when the complete stream spilled cleanly.
    pub(super) fn shown_path(&self) -> Option<&str> {
        (!self.disabled)
            .then_some(self.shown_path.as_deref())
            .flatten()
    }

    /// Opens the spill file on first overflow and writes `prior` followed by `chunk`.
    pub(super) fn spill_initial_and_chunk(&mut self, prior: &[u8], chunk: &[u8]) {
        if self.disabled || self.file.is_some() {
            return;
        }
        let initial_bytes = (prior.len() as u64).saturating_add(chunk.len() as u64);
        if initial_bytes > self.max_bytes {
            self.disabled = true;
            return;
        }
        if !self.target.guard.tokens.is_empty() {
            let mut builder = SecretSet::builder();
            let mut max_token_len = 0usize;
            for token in &self.target.guard.tokens {
                max_token_len = max_token_len.max(token.len());
                builder.add_secret(token.as_str());
            }
            let secrets = builder.build();
            let holdback = max_token_len.saturating_mul(6).clamp(64, 4096);
            self.pending
                .reserve(prior.len().saturating_add(chunk.len()));
            self.pending.extend_from_slice(prior);
            self.pending.extend_from_slice(chunk);
            if secrets.contains_in_bytes(&self.pending) {
                self.pending.zeroize();
                self.pending.clear();
                self.disabled = true;
                return;
            }
            let Ok(dir) = SpillDir::open_or_create(
                &self.target.anchor,
                &self.target.relative_parent,
                OUTPUT_SPILL_DIR_NAME,
                self.target.strict_ancestors,
            ) else {
                self.pending.zeroize();
                self.pending.clear();
                self.disabled = true;
                return;
            };
            dir.prune_logs(SystemTime::now(), MAX_SPILL_FILES, MAX_SPILL_AGE);
            let Ok(mut file) = dir.create_new_file(&self.file_name) else {
                self.pending.zeroize();
                self.pending.clear();
                self.disabled = true;
                return;
            };
            let flush_len = self.pending.len().saturating_sub(holdback);
            if flush_len > 0 {
                if file.write_all(&self.pending[..flush_len]).is_err() {
                    drop(file);
                    dir.unlink(&self.file_name);
                    self.pending.zeroize();
                    self.pending.clear();
                    self.disabled = true;
                    return;
                }
                self.pending.drain(..flush_len);
            }
            self.written = initial_bytes;
            self.secrets = Some(secrets);
            self.holdback = holdback;
            self.dir = Some(dir);
            self.file = Some(file);
            self.shown_path = Some(self.target.shown_path(&self.file_name));
            return;
        }
        let Ok(dir) = SpillDir::open_or_create(
            &self.target.anchor,
            &self.target.relative_parent,
            OUTPUT_SPILL_DIR_NAME,
            self.target.strict_ancestors,
        ) else {
            self.disabled = true;
            return;
        };
        dir.prune_logs(SystemTime::now(), MAX_SPILL_FILES, MAX_SPILL_AGE);
        let Ok(mut file) = dir.create_new_file(&self.file_name) else {
            self.disabled = true;
            return;
        };
        if file.write_all(prior).is_err() || file.write_all(chunk).is_err() {
            drop(file);
            dir.unlink(&self.file_name);
            self.disabled = true;
            return;
        }
        self.written = initial_bytes;
        self.dir = Some(dir);
        self.file = Some(file);
        self.shown_path = Some(self.target.shown_path(&self.file_name));
    }

    /// Appends one chunk to an already-open spill file.
    pub(super) fn push(&mut self, chunk: &[u8]) {
        if self.disabled || self.file.is_none() {
            return;
        }
        let next = self.written.saturating_add(chunk.len() as u64);
        if next > self.max_bytes {
            self.abort();
            return;
        }
        if let Some(secrets) = &self.secrets {
            self.pending.extend_from_slice(chunk);
            if secrets.contains_in_bytes(&self.pending) {
                self.abort();
                return;
            }
            let flush_len = self.pending.len().saturating_sub(self.holdback);
            if flush_len > 0 {
                let Some(file) = self.file.as_mut() else {
                    self.abort();
                    return;
                };
                if file.write_all(&self.pending[..flush_len]).is_err() {
                    self.abort();
                    return;
                }
                self.pending.drain(..flush_len);
            }
        } else if let Some(file) = self.file.as_mut()
            && file.write_all(chunk).is_err()
        {
            self.abort();
            return;
        }
        self.written = next;
    }

    /// Flushes and closes the spill handle when the stream finishes.
    pub(super) fn finish(&mut self) {
        if self.disabled {
            self.pending.zeroize();
            self.pending.clear();
            return;
        }
        if let Some(mut file) = self.file.take() {
            if !self.pending.is_empty() {
                if file.write_all(&self.pending).is_err() {
                    drop(file);
                    self.abort();
                    return;
                }
                self.pending.zeroize();
                self.pending.clear();
            }
            if file.flush().is_err() {
                drop(file);
                self.abort();
                return;
            }
        }
        self.dir = None;
    }

    fn abort(&mut self) {
        self.file = None;
        self.shown_path = None;
        self.disabled = true;
        self.pending.zeroize();
        self.pending.clear();
        if let Some(dir) = self.dir.take() {
            dir.unlink(&self.file_name);
        }
    }
}

impl Drop for OutputSpill {
    fn drop(&mut self) {
        self.pending.zeroize();
        self.pending.clear();
    }
}

/// Formats one stream's byte length for the concise `shell` spill pointer.
pub(super) fn format_spill_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} bytes")
    }
}

fn sanitize_stem(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_STEM_CHARS));
    for ch in raw.chars() {
        if out.len() >= MAX_STEM_CHARS {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "output".to_owned()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn vault_credential_detection_ignores_reserved_neha_vars_only() {
        let neha_only = vec![
            ("NEHA_BOT_TOKEN".to_owned(), "tok".to_owned()),
            (
                "NEHA_SPACE_URL".to_owned(),
                "https://example.test".to_owned(),
            ),
            ("NEHA_CHAT".to_owned(), "chat-1".to_owned()),
        ];
        assert!(!has_vault_credentials(&neha_only, &[]));

        let with_vault_env = vec![
            ("NEHA_BOT_TOKEN".to_owned(), "tok".to_owned()),
            ("GH_TOKEN".to_owned(), "ghp_secret".to_owned()),
        ];
        assert!(has_vault_credentials(&with_vault_env, &[]));

        let with_secret_file = vec![("SSH_KEY_FILE".to_owned(), "key".to_owned())];
        assert!(has_vault_credentials(&neha_only, &with_secret_file));
    }

    #[test]
    fn spill_is_lazy_writes_complete_stream_and_discards_when_cap_exceeded() {
        let temp = TempDir::new().expect("tempdir");
        let root = std::fs::canonicalize(temp.path()).expect("canonical tempdir");
        let target = SpillTarget {
            anchor: root.clone(),
            relative_parent: PathBuf::new(),
            strict_ancestors: true,
            relative_prefix: Some(OUTPUT_SPILL_DIR_NAME.to_owned()),
            guard: SpillGuard::default(),
        };

        // Lazy: never touches disk until overflow triggers it.
        let idle = OutputSpill::with_max_bytes(target.clone(), "idle", "stdout", 64);
        assert_eq!(idle.shown_path(), None);
        assert!(!idle.is_disabled());
        assert!(!root.join(OUTPUT_SPILL_DIR_NAME).exists());

        // Clean spill within cap writes prior + chunks and exposes path.
        let mut clean = OutputSpill::with_max_bytes(target.clone(), "clean-1", "stdout", 64);
        clean.spill_initial_and_chunk(b"head-", b"mid-");
        clean.push(b"tail");
        clean.finish();
        assert_eq!(clean.shown_path(), Some(".neha-outputs/clean-1.stdout.log"));
        let disk =
            std::fs::read_to_string(root.join(OUTPUT_SPILL_DIR_NAME).join("clean-1.stdout.log"))
                .unwrap();
        assert_eq!(disk, "head-mid-tail");

        // Exceeding cap discards incomplete file, marks disabled, and suppresses path.
        let mut capped = OutputSpill::with_max_bytes(target.clone(), "capped-1", "stdout", 10);
        capped.spill_initial_and_chunk(b"12345", b"678");
        assert!(capped.shown_path().is_some());
        capped.push(b"901234");
        assert!(capped.is_disabled());
        assert_eq!(capped.shown_path(), None);
        assert!(
            !root
                .join(OUTPUT_SPILL_DIR_NAME)
                .join("capped-1.stdout.log")
                .exists()
        );
    }

    #[test]
    fn prune_enforces_max_files_and_keeps_non_log_files_untouched() {
        let temp = TempDir::new().expect("tempdir");
        let root = std::fs::canonicalize(temp.path()).expect("canonical tempdir");
        let dir = SpillDir::open_or_create(&root, Path::new(""), OUTPUT_SPILL_DIR_NAME, true)
            .expect("open spill dir");
        let dir_path = root.join(OUTPUT_SPILL_DIR_NAME);
        std::fs::write(dir_path.join("keep.txt"), "non-log").unwrap();
        for i in 0..5 {
            std::fs::write(
                dir_path.join(format!("s{i}.stdout.log")),
                format!("data-{i}"),
            )
            .unwrap();
        }
        dir.prune_logs(SystemTime::now(), 3, MAX_SPILL_AGE);
        let logs: Vec<_> = std::fs::read_dir(&dir_path)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().and_then(OsStr::to_str) == Some("log"))
            .collect();
        assert_eq!(logs.len(), 2, "leaves one slot under max_files=3");
        assert!(dir_path.join("keep.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn spill_refuses_symlinked_outputs_dir_without_writing_or_pruning_outside() {
        let workspace = TempDir::new().expect("workspace");
        let outside = TempDir::new().expect("outside");
        let outside_log = outside.path().join("victim.stdout.log");
        std::fs::write(&outside_log, "do-not-delete").unwrap();

        let root = std::fs::canonicalize(workspace.path()).expect("canonical workspace");
        std::os::unix::fs::symlink(outside.path(), root.join(OUTPUT_SPILL_DIR_NAME))
            .expect("symlink");

        let target = SpillTarget {
            anchor: root,
            relative_parent: PathBuf::new(),
            strict_ancestors: true,
            relative_prefix: Some(OUTPUT_SPILL_DIR_NAME.to_owned()),
            guard: SpillGuard::default(),
        };
        let mut spill = OutputSpill::with_max_bytes(target, "escape-1", "stdout", 1024);
        spill.spill_initial_and_chunk(b"hello", b"world");
        assert!(spill.is_disabled());
        assert_eq!(spill.shown_path(), None);
        assert!(
            outside_log.exists(),
            "symlinked .neha-outputs must never prune files outside the workspace"
        );
        assert!(!outside.path().join("escape-1.stdout.log").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_spills_oversized_output_into_readable_workspace_file_and_skips_vault() {
        use crate::action::{Action, ActionStatus, ComputerRuntime};
        use neha::computer::{HEAD_BYTES, TAIL_BYTES};

        let temp = TempDir::new().expect("tempdir");
        let runtime = LocalRuntime::new(temp.path()).expect("runtime");

        // Small output creates no `.neha-outputs/` directory.
        let small = runtime
            .execute(Action::Shell {
                command: "echo small-ok".to_owned(),
            })
            .await;
        assert_eq!(small.status, ActionStatus::Succeeded);
        assert!(!small.output.truncated);
        assert!(!temp.path().join(OUTPUT_SPILL_DIR_NAME).exists());

        // Oversized output spills to `.neha-outputs/` and is directly readable via ReadFile.
        let head_pad = HEAD_BYTES + 4096;
        let tail_pad = TAIL_BYTES + 4096;
        let cmd = format!(
            "head -c {head_pad} /dev/zero | tr '\\0' 'A'; echo; echo MIDDLE_SENTINEL_MARKER; head -c {tail_pad} /dev/zero | tr '\\0' 'B'"
        );
        let large = runtime
            .execute(Action::Shell {
                command: cmd.clone(),
            })
            .await;
        assert_eq!(large.status, ActionStatus::Succeeded);
        assert!(large.output.truncated);
        assert!(
            !large.output.text.contains("MIDDLE_SENTINEL_MARKER"),
            "middle marker must be omitted from the bounded shell preview"
        );
        let prefix = "[full stdout: ";
        let start = large
            .output
            .text
            .find(prefix)
            .expect("truncated shell output carries full stdout pointer")
            + prefix.len();
        let rest = &large.output.text[start..];
        let spill_path = rest.split(" (").next().expect("spill path").to_owned();
        assert!(spill_path.starts_with(".neha-outputs/shell-"));

        // Verify ReadFile reads the spilled file directly inside the workspace fence.
        let read = runtime
            .execute(Action::ReadFile {
                path: spill_path.clone(),
                offset: Some(2),
                limit: Some(10),
            })
            .await;
        assert_eq!(read.status, ActionStatus::Succeeded);
        assert!(read.output.text.contains("MIDDLE_SENTINEL_MARKER"));
        let full_disk = std::fs::read_to_string(temp.path().join(&spill_path)).unwrap();
        assert!(full_disk.len() > HEAD_BYTES + TAIL_BYTES);
        assert!(full_disk.contains("MIDDLE_SENTINEL_MARKER"));

        // Vault-bearing shell command never creates a spill file.
        let vault_temp = TempDir::new().expect("vault tempdir");
        let vault_runtime = LocalRuntime::new(vault_temp.path()).expect("vault runtime");
        vault_runtime.set_env(vec![("GH_TOKEN".to_owned(), "ghp_secret".to_owned())]);
        let vault_large = vault_runtime.execute(Action::Shell { command: cmd }).await;
        assert_eq!(vault_large.status, ActionStatus::Succeeded);
        assert!(vault_large.output.truncated);
        assert!(!vault_large.output.text.contains("[full stdout:"));
        assert!(!vault_temp.path().join(OUTPUT_SPILL_DIR_NAME).exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn managed_nested_bot_folder_spills_under_bot_dir_without_parent_traversal() {
        use crate::action::{Action, ActionStatus, ComputerRuntime};
        use neha::computer::{HEAD_BYTES, TAIL_BYTES};

        let workspace = TempDir::new().expect("workspace");
        let bot_dir = workspace.path().join("bot-alpha");
        std::fs::create_dir_all(&bot_dir).unwrap();
        let mut runtime = LocalRuntime::new(workspace.path()).expect("managed runtime");
        runtime.cwd = Some(std::fs::canonicalize(&bot_dir).unwrap());

        let head_pad = HEAD_BYTES + 4096;
        let tail_pad = TAIL_BYTES + 4096;
        let cmd = format!(
            "head -c {head_pad} /dev/zero | tr '\\0' 'A'; echo; echo BOT_FOLDER_MARKER; head -c {tail_pad} /dev/zero | tr '\\0' 'B'"
        );
        let large = runtime.execute(Action::Shell { command: cmd }).await;
        assert_eq!(large.status, ActionStatus::Succeeded);
        assert!(large.output.truncated);
        let prefix = "[full stdout: ";
        let start = large
            .output
            .text
            .find(prefix)
            .expect("nested managed shell carries spill path")
            + prefix.len();
        let spill_path = large.output.text[start..]
            .split(" (")
            .next()
            .expect("spill path")
            .to_owned();
        assert!(
            spill_path.starts_with(".neha-outputs/shell-"),
            "must stay relative to the Bot folder with no `..`: {spill_path}"
        );
        assert!(!workspace.path().join(OUTPUT_SPILL_DIR_NAME).exists());
        assert!(bot_dir.join(&spill_path).exists());

        let read = runtime
            .execute(Action::ReadFile {
                path: spill_path,
                offset: Some(2),
                limit: Some(10),
            })
            .await;
        assert_eq!(read.status, ActionStatus::Succeeded);
        assert!(read.output.text.contains("BOT_FOLDER_MARKER"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn machine_mode_spills_under_bot_root_instead_of_external_cwd() {
        use crate::action::{Action, ActionStatus, ComputerRuntime};
        use neha::computer::{HEAD_BYTES, TAIL_BYTES};

        let bot_root = TempDir::new().expect("bot root");
        let external_repo = TempDir::new().expect("external repo");
        let mut runtime = LocalRuntime::machine(bot_root.path()).expect("machine runtime");
        runtime.cwd = Some(external_repo.path().to_path_buf());
        let bot_root_path = std::fs::canonicalize(bot_root.path()).expect("canonical bot root");

        let head_pad = HEAD_BYTES + 4096;
        let tail_pad = TAIL_BYTES + 4096;
        let cmd = format!(
            "head -c {head_pad} /dev/zero | tr '\\0' 'A'; echo; echo REPO_SPILL_MARKER; head -c {tail_pad} /dev/zero | tr '\\0' 'B'"
        );
        let large = runtime.execute(Action::Shell { command: cmd }).await;
        assert_eq!(large.status, ActionStatus::Succeeded);
        assert!(large.output.truncated);
        assert!(
            !external_repo.path().join(OUTPUT_SPILL_DIR_NAME).exists(),
            "spill must never dirty an external git repo cwd"
        );
        let prefix = "[full stdout: ";
        let start = large
            .output
            .text
            .find(prefix)
            .expect("machine shell output carries spill path")
            + prefix.len();
        let spill_path = large.output.text[start..]
            .split(" (")
            .next()
            .expect("spill path")
            .to_owned();
        assert!(
            Path::new(&spill_path).starts_with(bot_root_path.join(OUTPUT_SPILL_DIR_NAME)),
            "spill path must live under bot_root/.neha-outputs: {spill_path}"
        );
        let read = runtime
            .execute(Action::ReadFile {
                path: spill_path,
                offset: Some(2),
                limit: Some(10),
            })
            .await;
        assert_eq!(read.status, ActionStatus::Succeeded);
        assert!(read.output.text.contains("REPO_SPILL_MARKER"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn process_session_spills_past_ring_cap_and_skips_when_vault_present() {
        use super::super::process_sessions::{Cursors, Owner, ProcessManager, StartRequest};

        let temp = TempDir::new().expect("tempdir");
        let runtime = LocalRuntime::new(temp.path()).expect("runtime");
        // Use a realistic 69-char production scope (`<uuid>-<32hex>`) and verify
        // multiple consecutive sessions produce distinct spill files.
        let scope = format!("{}-0123456789abcdef0123456789abcdef", neha::id::Id::new());
        let manager = ProcessManager::with_scope(scope);

        // Overflow the 512 KiB ring buffer (~600 KiB total) without reading first.
        let cmd = "printf 'EVICTED_HEAD_MARKER\\n'; head -c 620000 /dev/zero | tr '\\0' 'Z'; printf '\\nTAIL_MARKER\\n'";
        let mut spill_paths = Vec::new();
        for index in 0..2 {
            let run_id = format!("run-{index}");
            let started = manager
                .start_now(
                    &runtime,
                    StartRequest {
                        bot: "bot-1",
                        run: &run_id,
                        command: cmd,
                        cwd: None,
                        pty: false,
                        wait: Duration::from_millis(200),
                        env: &[],
                        secret_files: &[],
                        background: false,
                        owner_key: None,
                        label: None,
                        notify_on_exit: false,
                        watch: None,
                        max_ttl: None,
                        unwatched_idle_ttl: None,
                    },
                )
                .await
                .expect("process starts");
            let reply = manager
                .read(
                    Owner {
                        bot: "bot-1",
                        run: &run_id,
                    },
                    &started.session,
                    Cursors {
                        stdout: 0,
                        stderr: 0,
                    },
                    Duration::from_secs(10),
                    true,
                    neha::computer::ProcessReadView::Stream,
                    None,
                )
                .await
                .expect("process reads to exit");
            assert!(reply.exited);
            assert!(
                reply.stdout.lost_bytes > 0,
                "620 KiB must evict past 512 KiB ring"
            );
            let spill_path = reply
                .stdout
                .full_output_path
                .expect("evicted process stream must report full_output_path");
            assert!(spill_path.starts_with(".neha-outputs/proc-"));
            let full_disk = std::fs::read_to_string(temp.path().join(&spill_path)).unwrap();
            assert!(full_disk.starts_with("EVICTED_HEAD_MARKER\n"));
            assert!(full_disk.ends_with("\nTAIL_MARKER\n"));
            spill_paths.push(spill_path);
        }
        assert_ne!(
            spill_paths[0], spill_paths[1],
            "consecutive sessions on a long scope must not collide on spill filenames"
        );

        // Background exit wake snapshot stays within MAX_PROCESS_READ_BYTES so
        // Space wake truncation never chops off `[full stdout: ...]`.
        let mut events = manager.attach_events();
        let bg = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: "bot-1",
                    run: "run-bg",
                    command: cmd,
                    cwd: None,
                    pty: false,
                    wait: Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                    background: true,
                    owner_key: Some("owner-1"),
                    label: Some("spill-wake"),
                    notify_on_exit: true,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("background process starts");
        let ended = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match events.recv().await {
                    Some(super::super::process_sessions::SessionEvent::Ended(ended))
                        if ended.session == bg.session =>
                    {
                        break ended;
                    }
                    Some(_) => continue,
                    None => panic!("event stream closed before background exit"),
                }
            }
        })
        .await
        .expect("background exit wake arrives");
        let snapshot = ended
            .snapshot
            .as_deref()
            .expect("background exit wake carries snapshot");
        assert!(
            snapshot.len() <= neha::computer::MAX_PROCESS_READ_BYTES,
            "wake snapshot ({} bytes) must fit inside MAX_PROCESS_READ_BYTES so footer survives",
            snapshot.len()
        );
        assert!(
            snapshot.contains("[full stdout: .neha-outputs/proc-"),
            "wake snapshot must carry full stdout pointer: {:?}",
            &snapshot[snapshot.len().saturating_sub(120)..]
        );

        // With a Vault env var, the session must not create a spill file.
        let vault_temp = TempDir::new().expect("vault tempdir");
        let vault_runtime = LocalRuntime::new(vault_temp.path()).expect("vault runtime");
        let vault_env = vec![("GH_TOKEN".to_owned(), "ghp_secret".to_owned())];
        let vault_started = manager
            .start_now(
                &vault_runtime,
                StartRequest {
                    bot: "bot-2",
                    run: "run-2",
                    command: cmd,
                    cwd: None,
                    pty: false,
                    wait: Duration::from_millis(200),
                    env: &vault_env,
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("vault process starts");
        let vault_reply = manager
            .read(
                Owner {
                    bot: "bot-2",
                    run: "run-2",
                },
                &vault_started.session,
                Cursors {
                    stdout: 0,
                    stderr: 0,
                },
                Duration::from_secs(10),
                true,
                neha::computer::ProcessReadView::Stream,
                None,
            )
            .await
            .expect("vault process reads to exit");
        assert!(vault_reply.exited);
        assert!(vault_reply.stdout.lost_bytes > 0);
        assert_eq!(vault_reply.stdout.full_output_path, None);
        assert!(!vault_temp.path().join(OUTPUT_SPILL_DIR_NAME).exists());
    }

    #[test]
    fn spill_guard_collects_bot_tokens_redacts_debug_and_disables_on_vault() {
        let token = "bot-tok-supersecret-9876543210";
        let neha_env = vec![
            ("NEHA_BOT_TOKEN".to_owned(), token.to_owned()),
            (
                "NEHA_SPACE_URL".to_owned(),
                "https://space.example".to_owned(),
            ),
        ];
        let guard = spill_guard(&neha_env, &[]).expect("non-vault env yields a SpillGuard");
        assert_eq!(guard.tokens.len(), 1);
        let debug = format!("{guard:?}");
        assert!(!debug.contains(token), "Debug must redact token: {debug}");

        let vault_env = vec![
            ("NEHA_BOT_TOKEN".to_owned(), token.to_owned()),
            ("GH_TOKEN".to_owned(), "ghp_secret".to_owned()),
        ];
        assert!(spill_guard(&vault_env, &[]).is_none());
        assert!(spill_guard(&neha_env, &[("KEY".to_owned(), "val".to_owned())]).is_none());
    }

    #[test]
    fn output_spill_aborts_on_bot_token_initial_and_split_plain_or_base64_and_flushes_clean() {
        use base64::Engine as _;

        let token = "neha_bot_secret_token_alpha_0123456789";
        let token_b64 = base64::engine::general_purpose::STANDARD.encode(token);

        // 1. Token in initial chunk aborts BEFORE creating `.neha-outputs/`.
        let init_dir = TempDir::new().expect("init tempdir");
        let init_root = std::fs::canonicalize(init_dir.path()).expect("canonical");
        let guard = SpillGuard {
            tokens: vec![SecretString::from(token)],
        };
        let target = |root: PathBuf| SpillTarget {
            anchor: root,
            relative_parent: PathBuf::new(),
            strict_ancestors: true,
            relative_prefix: Some(OUTPUT_SPILL_DIR_NAME.to_owned()),
            guard: guard.clone(),
        };
        let mut init_spill =
            OutputSpill::with_max_bytes(target(init_root.clone()), "init-leak", "stdout", 4096);
        init_spill.spill_initial_and_chunk(b"prefix ", format!("val={token}\n").as_bytes());
        assert!(init_spill.is_disabled());
        assert_eq!(init_spill.shown_path(), None);
        assert!(
            !init_root.join(OUTPUT_SPILL_DIR_NAME).exists(),
            "token in initial overflow must never create .neha-outputs/"
        );

        // 2. Clean stream with guard flushes complete output including held-back tail.
        let clean_dir = TempDir::new().expect("clean tempdir");
        let clean_root = std::fs::canonicalize(clean_dir.path()).expect("canonical");
        let mut clean =
            OutputSpill::with_max_bytes(target(clean_root.clone()), "clean-guard", "stdout", 4096);
        let pad_a = vec![b'A'; 512];
        let pad_b = vec![b'B'; 512];
        clean.spill_initial_and_chunk(&pad_a, b"mid-");
        clean.push(&pad_b);
        clean.push(b"-end");
        clean.finish();
        assert_eq!(
            clean.shown_path(),
            Some(".neha-outputs/clean-guard.stdout.log")
        );
        let disk = std::fs::read(
            clean_root
                .join(OUTPUT_SPILL_DIR_NAME)
                .join("clean-guard.stdout.log"),
        )
        .expect("clean file");
        assert_eq!(disk.len(), 512 + 4 + 512 + 4);
        assert!(disk.ends_with(b"-end"));

        // 3. Plain token split across two chunks aborts and unlinks spill file.
        let split_dir = TempDir::new().expect("split tempdir");
        let split_root = std::fs::canonicalize(split_dir.path()).expect("canonical");
        let mut split =
            OutputSpill::with_max_bytes(target(split_root.clone()), "split-plain", "stdout", 4096);
        let (first_half, second_half) = token.split_at(token.len() / 2);
        split.spill_initial_and_chunk(&pad_a, first_half.as_bytes());
        assert!(split.is_active());
        split.push(second_half.as_bytes());
        assert!(split.is_disabled());
        assert_eq!(split.shown_path(), None);
        assert!(
            !split_root
                .join(OUTPUT_SPILL_DIR_NAME)
                .join("split-plain.stdout.log")
                .exists(),
            "aborted spill file must be unlinked"
        );

        // 4. Base64-encoded token split across two chunks aborts and unlinks spill file.
        let b64_dir = TempDir::new().expect("b64 tempdir");
        let b64_root = std::fs::canonicalize(b64_dir.path()).expect("canonical");
        let mut b64 =
            OutputSpill::with_max_bytes(target(b64_root.clone()), "split-b64", "stdout", 4096);
        let (b64_first, b64_second) = token_b64.split_at(token_b64.len() / 2);
        b64.spill_initial_and_chunk(&pad_a, b64_first.as_bytes());
        assert!(b64.is_active());
        b64.push(b64_second.as_bytes());
        assert!(b64.is_disabled());
        assert_eq!(b64.shown_path(), None);
        assert!(
            !b64_root
                .join(OUTPUT_SPILL_DIR_NAME)
                .join("split-b64.stdout.log")
                .exists(),
            "aborted base64 spill file must be unlinked"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_suppresses_spill_when_oversized_output_echoes_neha_bot_token() {
        use crate::action::{Action, ActionStatus, ComputerRuntime};
        use neha::computer::{HEAD_BYTES, TAIL_BYTES};

        let token = "neha_bot_live_token_998877665544332211";
        let head_pad = HEAD_BYTES + 4096;
        let tail_pad = TAIL_BYTES + 4096;

        // Oversized output echoing `$NEHA_BOT_TOKEN` must not persist any spill file.
        let leak_dir = TempDir::new().expect("leak tempdir");
        let leak_runtime = LocalRuntime::new(leak_dir.path()).expect("runtime");
        leak_runtime.set_env(vec![("NEHA_BOT_TOKEN".to_owned(), token.to_owned())]);
        let leak_cmd = format!(
            "head -c {head_pad} /dev/zero | tr '\\0' 'A'; printf '\\n%s\\n' \"$NEHA_BOT_TOKEN\"; head -c {tail_pad} /dev/zero | tr '\\0' 'B'"
        );
        let leaked = leak_runtime
            .execute(Action::Shell { command: leak_cmd })
            .await;
        assert_eq!(leaked.status, ActionStatus::Succeeded);
        assert!(leaked.output.truncated);
        assert!(
            !leaked.output.text.contains("[full stdout:"),
            "spill pointer must be suppressed when output echoes NEHA_BOT_TOKEN"
        );
        let outputs_dir = leak_dir.path().join(OUTPUT_SPILL_DIR_NAME);
        if outputs_dir.exists() {
            assert!(
                std::fs::read_dir(&outputs_dir)
                    .expect("read .neha-outputs")
                    .next()
                    .is_none(),
                "no spill file may remain on disk after NEHA_BOT_TOKEN detection"
            );
        }

        // Clean oversized output with NEHA_BOT_TOKEN set still spills normally.
        let clean_dir = TempDir::new().expect("clean tempdir");
        let clean_runtime = LocalRuntime::new(clean_dir.path()).expect("runtime");
        clean_runtime.set_env(vec![("NEHA_BOT_TOKEN".to_owned(), token.to_owned())]);
        let clean_cmd = format!(
            "head -c {head_pad} /dev/zero | tr '\\0' 'A'; printf '\\nCLEAN_MIDDLE_OK\\n'; head -c {tail_pad} /dev/zero | tr '\\0' 'B'"
        );
        let clean = clean_runtime
            .execute(Action::Shell { command: clean_cmd })
            .await;
        assert_eq!(clean.status, ActionStatus::Succeeded);
        assert!(clean.output.truncated);
        assert!(
            clean
                .output
                .text
                .contains("[full stdout: .neha-outputs/shell-"),
            "clean oversized output with NEHA_BOT_TOKEN set must still spill"
        );
    }
}
