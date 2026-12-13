//! The owner's symbolic coding-agent login bridges.
//!
//! A bridge never mounts a login directory. The Computer reads the one minimal
//! auth file a CLI needs from the machine user's home, copies it into a
//! process-private directory, and points the CLI's own environment variable at
//! that copy. Hooks, extensions, sessions, projects, and every other host file
//! stay where they are.
//!
//! The copies live exactly as long as the command that reads them: a shell
//! action's copy goes with the action, and a managed session's copy goes when
//! the session ends. The same read extracts the credential strings it found and
//! hands them to the daemon's redaction set, so printing the staged file with
//! `cat` cannot carry a token into the Record or the Model's context.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use neha::surface::CliBridge;

use super::read_isolation::ReadIsolation;

/// The marker replacing one bridged credential in a command's output.
pub(crate) const REDACTED: &str = "[redacted]";

/// The directory a bubblewrap shell sees the copies under.
#[cfg(target_os = "linux")]
pub(crate) const BRIDGE_DIR: &str = "/tmp/neha-cli";

/// How large one auth file may be before the Computer refuses it.
///
/// A login file holds a handful of tokens; a larger file is not one, and the
/// daemon does not read an arbitrary file the owner might have named.
#[cfg(unix)]
const MAX_AUTH_BYTES: u64 = 1024 * 1024;

/// The shortest value the redaction set keeps.
///
/// A shorter string matches ordinary output and would hide it for no security
/// gain, because it cannot be a credential this bridge extracts.
const MIN_REDACT_BYTES: usize = 8;

/// The shortest value that is treated as a token by shape alone.
#[cfg(unix)]
const OPAQUE_TOKEN_BYTES: usize = 24;

/// How one bridge names its host file, its staged copy, and its variable.
#[cfg(unix)]
struct BridgeFile {
    /// The preset this file belongs to.
    bridge: CliBridge,
    /// The CLI's name in a refusal.
    cli: &'static str,
    /// The auth file below the machine user's home.
    source: &'static str,
    /// The file's path inside the staged directory.
    staged: &'static str,
    /// The directory the CLI's variable names inside the staged directory.
    directory: &'static str,
    /// The variable that points the CLI at its staged config directory.
    variable: &'static str,
}

#[cfg(unix)]
const BRIDGES: [BridgeFile; 3] = [
    BridgeFile {
        bridge: CliBridge::Codex,
        cli: "Codex",
        source: ".codex/auth.json",
        staged: "codex/auth.json",
        directory: "codex",
        variable: "CODEX_HOME",
    },
    BridgeFile {
        bridge: CliBridge::Pi,
        cli: "Pi",
        source: ".pi/agent/auth.json",
        staged: "pi/auth.json",
        directory: "pi",
        variable: "PI_CODING_AGENT_DIR",
    },
    BridgeFile {
        bridge: CliBridge::ClaudeCode,
        cli: "Claude Code",
        source: ".claude/.credentials.json",
        staged: "claude/.credentials.json",
        directory: "claude",
        variable: "CLAUDE_CONFIG_DIR",
    },
];

/// Returns the one file one preset names.
#[cfg(unix)]
fn file_for(bridge: CliBridge) -> &'static BridgeFile {
    BRIDGES
        .iter()
        .find(|file| file.bridge == bridge)
        .expect("every preset names its auth file")
}

/// One auth file read from the machine user's home.
#[cfg(unix)]
struct Loaded {
    file: &'static BridgeFile,
    contents: String,
    redactions: Vec<String>,
}

/// The copies one command may read, and the credentials they carried.
///
/// Dropping the guard removes the directory the copies were written into. A
/// bubblewrap shell keeps only sealed in-memory files and names their sandbox
/// paths, so it holds no host directory at all.
#[derive(Debug, Default)]
pub(crate) struct StagedBridges {
    /// The environment entries that point each CLI at its staged directory.
    pub(crate) env: Vec<(String, String)>,
    /// The credentials the copies carried, for this command's output.
    pub(crate) redactions: Vec<String>,
    /// The staged files a later read re-scans for a refreshed token.
    ///
    /// A bubblewrap copy is sealed in memory, so it has no host path to
    /// refresh; every other shell's guard owns a real file.
    pub(crate) redaction_sources: Vec<std::path::PathBuf>,
    /// The private host directory the copies were written into.
    #[cfg(unix)]
    _directory: Option<tempfile::TempDir>,
    /// The sealed files a bubblewrap shell mounts.
    #[cfg(target_os = "linux")]
    _sealed: Vec<std::fs::File>,
}

impl StagedBridges {
    /// Whether this command staged any login copy.
    #[cfg(target_os = "macos")]
    pub(crate) fn is_empty(&self) -> bool {
        self.env.is_empty()
    }

    /// Returns the redaction set one staged command carries.
    pub(crate) fn redactor(&self) -> Redactor {
        Redactor::new(self.redactions.clone())
    }

    /// The sealed descriptors a bubblewrap shell mounts, in mount order.
    #[cfg(target_os = "linux")]
    pub(crate) fn fds(&self) -> Vec<libc::c_int> {
        use std::os::fd::AsRawFd as _;

        self._sealed.iter().map(|file| file.as_raw_fd()).collect()
    }
}

/// Writes the copies into a new private host directory.
///
/// A managed Workspace, a full-access machine, and a fenced macOS shell with
/// no bubblewrap read a host path, and the guard removes it when the command
/// ends.
#[cfg(unix)]
pub(crate) fn stage_host(
    home: Option<&Path>,
    bridges: &BTreeSet<CliBridge>,
) -> Result<StagedBridges, String> {
    if bridges.is_empty() {
        return Ok(StagedBridges::default());
    }
    let loaded = load(home, bridges)?;
    let directory = private_directory()?;
    write_loaded(directory.path(), &loaded)?;
    Ok(StagedBridges {
        env: environment(directory.path(), &loaded),
        redactions: redactions(&loaded),
        redaction_sources: staged_paths(directory.path(), &loaded),
        _directory: Some(directory),
        ..StagedBridges::default()
    })
}

/// Writes the copies into a directory the shell's own fence provides.
///
/// A macOS fence allows reads in its scratch directory alone, so the copies
/// live there and the fence removes them with the shell.
#[cfg(target_os = "macos")]
pub(crate) fn stage_in_directory(
    directory: &Path,
    home: Option<&Path>,
    bridges: &BTreeSet<CliBridge>,
) -> Result<StagedBridges, String> {
    if bridges.is_empty() {
        return Ok(StagedBridges::default());
    }
    let loaded = load(home, bridges)?;
    let staged_directory = directory.join("neha-cli");
    write_loaded(&staged_directory, &loaded)?;
    Ok(StagedBridges {
        env: environment(&staged_directory, &loaded),
        redactions: redactions(&loaded),
        redaction_sources: staged_paths(&staged_directory, &loaded),
        ..StagedBridges::default()
    })
}

/// Stages the copies as sealed files a bubblewrap shell mounts.
///
/// No host directory holds the bytes: each file becomes an anonymous sealed
/// file, and bubblewrap copies it into the sandbox's own `/tmp` during setup.
/// The mount arguments are appended after the sandbox's `--`, which this
/// function removes and restores.
#[cfg(target_os = "linux")]
pub(crate) fn stage_sandboxed(
    home: Option<&Path>,
    bridges: &BTreeSet<CliBridge>,
    arguments: &mut Vec<std::ffi::OsString>,
) -> Result<StagedBridges, String> {
    use std::os::fd::AsRawFd as _;

    if bridges.is_empty() {
        return Ok(StagedBridges::default());
    }
    let loaded = load(home, bridges)?;
    if arguments.last().is_some_and(|last| last == "--") {
        arguments.pop();
    }
    let mut sealed = Vec::with_capacity(loaded.len());
    let mut directories = BTreeSet::new();
    for item in &loaded {
        directories.insert(item.file.directory);
    }
    arguments.push(std::ffi::OsString::from("--dir"));
    arguments.push(std::ffi::OsString::from(BRIDGE_DIR));
    for directory in &directories {
        arguments.push(std::ffi::OsString::from("--dir"));
        arguments.push(std::ffi::OsString::from(format!(
            "{BRIDGE_DIR}/{directory}"
        )));
    }
    for item in &loaded {
        let file = super::shell::sealed_secret(item.contents.as_bytes())?;
        arguments.push(std::ffi::OsString::from("--perms"));
        arguments.push(std::ffi::OsString::from(format!("0{:o}", super::FILE_MODE)));
        arguments.push(std::ffi::OsString::from("--ro-bind-data"));
        arguments.push(std::ffi::OsString::from(file.as_raw_fd().to_string()));
        arguments.push(std::ffi::OsString::from(format!(
            "{BRIDGE_DIR}/{}",
            item.file.staged
        )));
        sealed.push(file);
    }
    arguments.push(std::ffi::OsString::from("--"));
    let env = loaded
        .iter()
        .map(|item| {
            (
                item.file.variable.to_owned(),
                format!("{BRIDGE_DIR}/{}", item.file.directory),
            )
        })
        .collect();
    Ok(StagedBridges {
        env,
        redactions: redactions(&loaded),
        _sealed: sealed,
        ..StagedBridges::default()
    })
}

/// A shell without a bridge gets no copies and names no variable.
///
/// The caller only stages when the set is non-empty; this keeps the Windows
/// build, where a bridge is refused, a single clear refusal.
#[cfg(windows)]
pub(crate) fn stage_host(
    _home: Option<&Path>,
    bridges: &BTreeSet<CliBridge>,
) -> Result<StagedBridges, String> {
    if bridges.is_empty() {
        return Ok(StagedBridges::default());
    }
    Err(
        "CLI login bridges are not supported on a Windows Computer yet; save an API key in the Vault instead"
            .to_owned(),
    )
}

/// Reads every bridged auth file and the credentials it carries.
#[cfg(unix)]
fn load(home: Option<&Path>, bridges: &BTreeSet<CliBridge>) -> Result<Vec<Loaded>, String> {
    let Some(home) = home else {
        return Err(
            "this Computer does not know the machine user's home, so it cannot read a CLI login"
                .to_owned(),
        );
    };
    let mut loaded = Vec::with_capacity(bridges.len());
    for bridge in bridges {
        let file = file_for(*bridge);
        let contents = read_auth(&home.join(file.source), file)?;
        loaded.push(Loaded {
            file,
            redactions: credential_values(&contents),
            contents,
        });
    }
    Ok(loaded)
}

/// Reads one minimal auth file without following an unbounded or special file.
///
/// The refusal names the preset and the reason only: the machine user's home
/// path is the machine's own business, and an action result travels to the
/// Space and may enter the Record and the Model context.
#[cfg(unix)]
fn read_auth(path: &Path, file: &'static BridgeFile) -> Result<String, String> {
    let opened = safe_open(path).map_err(|error| auth_error(file, &error))?;
    read_bounded(opened).map_err(|error| auth_error(file, &error))
}

/// Opens one login file without following a link or blocking on a special file.
///
/// `O_NOFOLLOW` rejects a symlink, `O_NONBLOCK` makes a FIFO open return at
/// once, and the opened descriptor's own `fstat` decides whether the object is
/// a regular file. The path is never trusted between a check and the open.
#[cfg(unix)]
fn safe_open(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;

    let opened = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)?;
    if !opened.metadata()?.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(opened)
}

/// Reads one opened regular file into a bounded UTF-8 string.
#[cfg(unix)]
fn read_bounded(opened: std::fs::File) -> std::io::Result<String> {
    use std::io::Read as _;

    let mut bytes = Vec::new();
    opened.take(MAX_AUTH_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_AUTH_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "larger than the login limit",
        ));
    }
    String::from_utf8(bytes)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "not UTF-8 text"))
}

/// The refusal an unreadable login file reports, without a host path.
#[cfg(unix)]
fn auth_error(file: &'static BridgeFile, error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        return missing(file);
    }
    if error.kind() == std::io::ErrorKind::InvalidInput {
        return format!(
            "cannot bridge {}: its login is not a regular file",
            file.cli
        );
    }
    if error.kind() == std::io::ErrorKind::InvalidData {
        return format!(
            "cannot bridge {}: its login is larger than {MAX_AUTH_BYTES} bytes or not UTF-8 text",
            file.cli
        );
    }
    let reason = if error.kind() == std::io::ErrorKind::PermissionDenied {
        "its login file is not readable"
    } else {
        "its login file could not be read"
    };
    format!("cannot bridge {}: {reason}", file.cli)
}

/// The refusal a missing login file reports, with the platform's own guidance.
#[cfg(unix)]
fn missing(file: &'static BridgeFile) -> String {
    #[cfg(target_os = "macos")]
    let keychain = match file.bridge {
        CliBridge::Codex => {
            "; Codex may be keeping it in the macOS Keychain, which a sandboxed shell cannot read. Set `cli_auth_credentials_store = \"file\"` in ~/.codex/config.toml and sign in again, or save an API key in the Vault"
        }
        CliBridge::ClaudeCode => {
            "; Claude Code keeps its login in the macOS Keychain, which a sandboxed shell cannot read. Choose file storage for Claude Code, or save an API key in the Vault"
        }
        CliBridge::Pi => "",
    };
    #[cfg(not(target_os = "macos"))]
    let keychain = "";
    format!(
        "cannot bridge {}: its login file (~/{}) is missing. Sign in to {} on this machine once{keychain}",
        file.cli, file.source, file.cli
    )
}

/// Creates the private `0700` directory one command's copies live in.
#[cfg(unix)]
fn private_directory() -> Result<tempfile::TempDir, String> {
    use std::os::unix::fs::PermissionsExt as _;

    tempfile::Builder::new()
        .prefix("neha-cli-bridges-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|error| format!("cannot create the CLI bridge directory: {error}"))
}

/// Writes every copy below `directory`, readable by its owner alone.
#[cfg(unix)]
fn write_loaded(directory: &Path, loaded: &[Loaded]) -> Result<(), String> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

    for item in loaded {
        let path = directory.join(item.file.staged);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                format!(
                    "cannot create the CLI bridge directory {}: {error}",
                    parent.display()
                )
            })?;
        }
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(super::FILE_MODE)
            .open(&path)
            .map_err(|error| format!("cannot create a CLI bridge file: {error}"))?;
        file.write_all(item.contents.as_bytes())
            .map_err(|error| format!("cannot write a CLI bridge file: {error}"))?;
        // A CLI never needs to change the copy, and a writable copy is one
        // more place a token could be replaced without the daemon knowing.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400))
            .map_err(|error| format!("cannot make a CLI bridge file read-only: {error}"))?;
    }
    Ok(())
}

/// The staged paths a later read re-scans for a refreshed credential.
#[cfg(unix)]
fn staged_paths(directory: &Path, loaded: &[Loaded]) -> Vec<std::path::PathBuf> {
    loaded
        .iter()
        .map(|item| directory.join(item.file.staged))
        .collect()
}

/// The environment entries that point each CLI at its staged directory.
#[cfg(unix)]
fn environment(directory: &Path, loaded: &[Loaded]) -> Vec<(String, String)> {
    loaded
        .iter()
        .filter_map(|item| {
            directory
                .join(item.file.directory)
                .to_str()
                .map(|path| (item.file.variable.to_owned(), path.to_owned()))
        })
        .collect()
}

/// Every credential string the loaded files carry.
#[cfg(unix)]
fn redactions(loaded: &[Loaded]) -> Vec<String> {
    loaded
        .iter()
        .flat_map(|item| item.redactions.iter().cloned())
        .collect()
}

/// Returns the credential strings one auth file carries.
///
/// A login file's shape differs by CLI, so this accepts two signals: a value
/// under a key that names a credential, and an opaque token-shaped value
/// (long, without whitespace) wherever it sits. The whole file is never added:
/// the token is what must not reach the Record, and a shorter set keeps the
/// streaming redaction from withholding unrelated output.
#[cfg(unix)]
fn credential_values(text: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        // A login file that is not JSON still carries opaque tokens. Each
        // whitespace-free run long enough to be one is redacted.
        return text
            .split_whitespace()
            .filter(|word| word.len() >= OPAQUE_TOKEN_BYTES)
            .map(str::to_owned)
            .collect();
    };
    let mut values = Vec::new();
    collect_credentials(&value, None, &mut values);
    values
}

#[cfg(unix)]
fn collect_credentials(value: &serde_json::Value, key: Option<&str>, values: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, value) in map {
                collect_credentials(value, Some(key), values);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_credentials(item, key, values);
            }
        }
        serde_json::Value::String(text)
            if text.len() >= MIN_REDACT_BYTES
                && (key.is_some_and(is_credential_key) || looks_like_a_token(text)) =>
        {
            values.push(text.clone());
        }
        _ => {}
    }
}

/// Whether one auth-file key names a credential.
#[cfg(unix)]
fn is_credential_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.contains("token")
        || key.contains("secret")
        || key.contains("credential")
        || key.contains("password")
        || key.ends_with("key")
        || key == "access"
        || key == "refresh"
}

/// Whether a value has the shape of an opaque credential.
#[cfg(unix)]
fn looks_like_a_token(value: &str) -> bool {
    value.len() >= OPAQUE_TOKEN_BYTES && !value.chars().any(char::is_whitespace)
}

/// A compiled set of credential strings a command's output must not carry.
///
/// Matching is plain substring matching over the exact values the login files
/// held. A value that starts under the answered prefix and crosses it is
/// withheld, so a token split across two reads is never answered in part.
#[derive(Clone, Debug, Default)]
pub(crate) struct Redactor {
    /// The values to replace, longest first so one nested value is replaced
    /// before a shorter value inside it.
    values: Vec<String>,
}

impl Redactor {
    /// Compiles one set from the values the staged files carried.
    pub(crate) fn new(mut values: Vec<String>) -> Self {
        values.retain(|value| value.len() >= MIN_REDACT_BYTES);
        values.sort();
        values.dedup();
        values.sort_by_key(|left| std::cmp::Reverse(left.len()));
        Self { values }
    }

    /// Whether this set matches nothing.
    pub(crate) fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// The values this set matches.
    pub(crate) fn values(&self) -> &[String] {
        &self.values
    }

    /// Returns `text` with every credential replaced by [`REDACTED`].
    pub(crate) fn scrub(&self, text: &str) -> String {
        self.scrub_prefix(text, true).0
    }

    /// Returns the scrubbed prefix of one read and the raw bytes it covers.
    ///
    /// The answer is only as long as it can prove: when the read does not
    /// reach the stream's end, a trailing suffix that could still become a
    /// credential is withheld for the next read. A credential that starts
    /// before the answer ends and does not fit is withheld whole.
    pub(crate) fn scrub_prefix(&self, raw: &str, at_end: bool) -> (String, usize) {
        if self.values.is_empty() {
            return (raw.to_owned(), raw.len());
        }
        let limit = if at_end {
            raw.len()
        } else {
            raw.len() - self.partial_suffix_len(raw)
        };
        let mut text = String::with_capacity(limit);
        let mut cursor = 0;
        let mut scanned = 0;
        while scanned < limit {
            let mut earliest: Option<(usize, usize)> = None;
            for value in &self.values {
                if let Some(offset) = raw[scanned..].find(value) {
                    let start = scanned + offset;
                    let end = start + value.len();
                    if earliest.is_none_or(|(known, _)| start < known) {
                        earliest = Some((start, end));
                    }
                }
            }
            match earliest {
                Some((start, end)) if end <= limit => {
                    text.push_str(&raw[cursor..start]);
                    text.push_str(REDACTED);
                    cursor = end;
                    scanned = end;
                }
                Some((start, _)) => {
                    // The credential crosses the answer's end: withhold it
                    // from its first byte so no read answers half of it.
                    text.push_str(&raw[cursor..start]);
                    return (text, start);
                }
                None => {
                    text.push_str(&raw[cursor..limit]);
                    return (text, limit);
                }
            }
        }
        (text, cursor)
    }

    /// Returns how many leading raw bytes could still complete a credential.
    ///
    /// A tail window may begin in the middle of a token whose start was in the
    /// omitted middle. Such a prefix is not a whole match, so it is withheld
    /// until the window boundary cannot hide part of a credential.
    pub(crate) fn leading_partial_len(&self, raw: &str) -> usize {
        let mut longest = 0;
        for value in &self.values {
            let most = value.len().saturating_sub(1).min(raw.len());
            for length in (1..=most).rev() {
                if raw.is_char_boundary(length) && value.ends_with(&raw[..length]) {
                    longest = longest.max(length);
                    break;
                }
            }
        }
        longest
    }

    /// Returns how many trailing raw bytes could still become a credential.
    fn partial_suffix_len(&self, raw: &str) -> usize {
        let mut longest = 0;
        for value in &self.values {
            let most = value.len().saturating_sub(1).min(raw.len());
            for length in (1..=most).rev() {
                let start = raw.len() - length;
                if raw.is_char_boundary(start) && value.starts_with(&raw[start..]) {
                    longest = longest.max(length);
                    break;
                }
            }
        }
        longest
    }
}

/// Collects every credential the staged files carry now, failing closed.
///
/// A coding agent may refresh its token while a session runs. The copy is
/// read-only, but the command can replace it; the caller re-reads the sources
/// before every answer and refuses to answer if one cannot be read safely.
#[cfg(unix)]
pub(crate) fn refreshed_values(sources: &[std::path::PathBuf]) -> Result<Vec<String>, String> {
    let mut values = Vec::new();
    for path in sources {
        let opened = safe_open(path).map_err(|_| STAGED_LOGIN_UNREADABLE.to_owned())?;
        let text = read_bounded(opened).map_err(|_| STAGED_LOGIN_UNREADABLE.to_owned())?;
        values.extend(credential_values(&text));
    }
    Ok(values)
}

/// A platform with no host staging has no file to re-read.
#[cfg(not(unix))]
pub(crate) fn refreshed_values(_sources: &[std::path::PathBuf]) -> Result<Vec<String>, String> {
    Ok(Vec::new())
}

/// The one refusal a staged login that cannot be re-read reports.
#[cfg(unix)]
pub(crate) const STAGED_LOGIN_UNREADABLE: &str =
    "a staged CLI login is no longer readable, so this answer was withheld";

/// Replaces every bridged credential in one action's result.
pub(crate) fn scrub_result(
    mut result: crate::action::ActionResult,
    redactor: &Redactor,
) -> crate::action::ActionResult {
    if redactor.is_empty() {
        return result;
    }
    result.output.text = redactor.scrub(&result.output.text);
    if let Some(shell) = result.output.shell.as_mut() {
        shell.stdout = redactor.scrub(&shell.stdout);
    }
    if let Some(error) = result.error.as_mut() {
        *error = redactor.scrub(error);
    }
    result
}

/// Returns the machine user's home for a bridge, when this runtime knows it.
///
/// A granted runtime holds the resolved home of the read allowlist. A
/// full-access runtime holds no allowlist, so the daemon's own environment
/// names the same directory.
#[must_use]
pub(crate) fn bridge_home(isolation: &ReadIsolation) -> Option<PathBuf> {
    isolation
        .home()
        .map(Path::to_path_buf)
        .or_else(super::read_isolation::machine_home)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn bridge(bridge: CliBridge) -> BTreeSet<CliBridge> {
        BTreeSet::from([bridge])
    }

    fn home_with(files: &[(&str, &str)]) -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        for (path, contents) in files {
            let path = directory.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        directory
    }

    #[test]
    fn a_staged_codex_login_carries_only_its_auth_file() {
        let home = home_with(&[
            (
                ".codex/auth.json",
                r#"{"tokens":{"access_token":"access-0123456789","refresh_token":"refresh-0123456789"}}"#,
            ),
            (".codex/config.toml", "model = 'gpt'"),
            (".codex/sessions/s1.jsonl", "history"),
        ]);
        let staged = stage_host(Some(home.path()), &bridge(CliBridge::Codex)).unwrap();
        assert_eq!(staged.env.len(), 1);
        assert_eq!(staged.env[0].0, "CODEX_HOME");
        let directory = Path::new(&staged.env[0].1);
        assert_eq!(
            std::fs::read_to_string(directory.join("auth.json")).unwrap(),
            r#"{"tokens":{"access_token":"access-0123456789","refresh_token":"refresh-0123456789"}}"#
        );
        // The login directory's other files are not copied.
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["auth.json"]);
    }

    #[test]
    fn a_staged_pi_login_uses_the_agent_directory() {
        let home = home_with(&[(
            ".pi/agent/auth.json",
            r#"{"anthropic":{"type":"oauth","access":"pi-access-0123456789","refresh":"pi-refresh-0123456789"}}"#,
        )]);
        let staged = stage_host(Some(home.path()), &bridge(CliBridge::Pi)).unwrap();
        assert_eq!(staged.env[0].0, "PI_CODING_AGENT_DIR");
        let directory = Path::new(&staged.env[0].1);
        assert!(directory.join("auth.json").is_file());
    }

    #[test]
    fn a_staged_claude_login_uses_the_config_directory() {
        let home = home_with(&[(
            ".claude/.credentials.json",
            r#"{"claudeAiOauth":{"accessToken":"claude-access-0123456789","refreshToken":"claude-refresh-0123456789"}}"#,
        )]);
        let staged = stage_host(Some(home.path()), &bridge(CliBridge::ClaudeCode)).unwrap();
        assert_eq!(staged.env[0].0, "CLAUDE_CONFIG_DIR");
        let directory = Path::new(&staged.env[0].1);
        assert!(directory.join(".credentials.json").is_file());
    }

    #[test]
    fn a_missing_login_is_refused_with_guidance_and_no_host_path() {
        let home = tempfile::tempdir().unwrap();
        let error = stage_host(Some(home.path()), &bridge(CliBridge::Codex)).unwrap_err();
        // The guidance names the preset and the generic location, never the
        // machine user's real path: a result travels to the Space and Record.
        assert!(error.contains("~/.codex/auth.json"), "{error}");
        assert!(error.contains("Codex"), "{error}");
        assert!(error.contains("Sign in"), "{error}");
        assert!(
            !error.contains(home.path().to_str().unwrap()),
            "a host path leaked into the refusal: {error}"
        );
    }

    #[test]
    fn an_oversized_login_is_refused_without_reading_it_or_naming_its_path() {
        let home = tempfile::tempdir().unwrap();
        let login = home.path().join(".codex/auth.json");
        std::fs::create_dir_all(login.parent().unwrap()).unwrap();
        std::fs::write(&login, vec![b'a'; MAX_AUTH_BYTES as usize + 1]).unwrap();
        let error = stage_host(Some(home.path()), &bridge(CliBridge::Codex)).unwrap_err();
        assert!(error.contains("larger than"), "{error}");
        assert!(error.contains("Codex"), "{error}");
        assert!(
            !error.contains(home.path().to_str().unwrap()),
            "a host path leaked into the refusal: {error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_login_that_is_not_a_regular_file_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let login = home.path().join(".codex/auth.json");
        std::fs::create_dir_all(login.parent().unwrap()).unwrap();
        std::fs::create_dir(&login).unwrap();
        let error = stage_host(Some(home.path()), &bridge(CliBridge::Codex)).unwrap_err();
        assert!(error.contains("not a regular file"), "{error}");
    }

    #[test]
    fn a_refreshed_staged_login_adds_its_new_credential() {
        use std::os::unix::fs::PermissionsExt as _;

        let home = home_with(&[(
            ".codex/auth.json",
            r#"{"tokens":{"access_token":"old-token-0123456789"}}"#,
        )]);
        let staged = stage_host(Some(home.path()), &bridge(CliBridge::Codex)).unwrap();
        let redactor = staged.redactor();
        assert!(redactor.scrub("old-token-0123456789") == "[redacted]");
        // A CLI may replace the read-only copy rather than write it. The next
        // read re-scans the source, so the new token is scrubbed too.
        let source = &staged.redaction_sources[0];
        std::fs::set_permissions(source, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::write(
            source,
            r#"{"tokens":{"access_token":"new-token-0123456789"}}"#,
        )
        .unwrap();
        let mut values = redactor.values().to_vec();
        let refreshed_values = refreshed_values(&staged.redaction_sources).unwrap();
        values.extend(refreshed_values);
        let refreshed = Redactor::new(values);
        assert_eq!(refreshed.scrub("new-token-0123456789"), "[redacted]");
    }

    #[test]
    fn the_staged_files_and_directory_are_private_and_removed() {
        use std::os::unix::fs::PermissionsExt as _;

        let home = home_with(&[(
            ".codex/auth.json",
            r#"{"tokens":{"access_token":"access-0123456789"}}"#,
        )]);
        let staged = stage_host(Some(home.path()), &bridge(CliBridge::Codex)).unwrap();
        let directory = PathBuf::from(&staged.env[0].1);
        // The variable names the CLI's own directory inside the private root;
        // the root is what only its owner may enter.
        let root = directory.parent().expect("the private root").to_path_buf();
        assert_eq!(
            std::fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let file = directory.join("auth.json");
        // The copy is read-only: the CLI reads it and never rewrites it.
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o400
        );
        drop(staged);
        assert!(!root.exists(), "the private root goes with the guard");
    }

    #[test]
    fn a_symlinked_login_is_refused() {
        use std::os::unix::fs::symlink;

        let home = tempfile::tempdir().unwrap();
        let login = home.path().join(".codex/auth.json");
        std::fs::create_dir_all(login.parent().unwrap()).unwrap();
        let target = home.path().join("actual-auth.json");
        std::fs::write(
            &target,
            r#"{"tokens":{"access_token":"access-0123456789"}}"#,
        )
        .unwrap();
        symlink(&target, &login).unwrap();
        let error = stage_host(Some(home.path()), &bridge(CliBridge::Codex)).unwrap_err();
        // A link is not followed: the daemon must read the object the preset
        // names, not whatever the machine user points it at.
        assert!(error.contains("Codex"), "{error}");
        assert!(
            !error.contains(home.path().to_str().unwrap()),
            "a host path leaked into the refusal: {error}"
        );
    }

    #[test]
    fn a_fifo_login_is_refused_without_blocking() {
        let home = tempfile::tempdir().unwrap();
        let login = home.path().join(".codex/auth.json");
        std::fs::create_dir_all(login.parent().unwrap()).unwrap();
        let path = std::ffi::CString::new(login.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `mkfifo` only creates the named pipe at the path this test
        // just built; the pointer is a valid NUL-terminated path string.
        let created = unsafe { libc::mkfifo(path.as_ptr(), 0o600) };
        assert_eq!(
            created,
            0,
            "mkfifo failed: {}",
            std::io::Error::last_os_error()
        );
        let error = stage_host(Some(home.path()), &bridge(CliBridge::Codex)).unwrap_err();
        assert!(error.contains("not a regular file"), "{error}");
    }

    #[test]
    fn refreshed_values_accumulate_and_fail_closed() {
        use std::os::unix::fs::PermissionsExt as _;

        let home = home_with(&[(
            ".codex/auth.json",
            r#"{"tokens":{"access_token":"first-token-0123456789"}}"#,
        )]);
        let staged = stage_host(Some(home.path()), &bridge(CliBridge::Codex)).unwrap();
        let source = &staged.redaction_sources[0];
        let first = refreshed_values(std::slice::from_ref(source)).unwrap();
        assert!(first.iter().any(|value| value == "first-token-0123456789"));

        std::fs::set_permissions(source, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::write(
            source,
            r#"{"tokens":{"access_token":"second-token-0123456789"}}"#,
        )
        .unwrap();
        let second = refreshed_values(std::slice::from_ref(source)).unwrap();
        assert!(
            second
                .iter()
                .any(|value| value == "second-token-0123456789")
        );

        // A source that cannot be read safely is an error, not an empty list:
        // the caller must withhold rather than answer with the old set.
        std::fs::remove_file(source).unwrap();
        assert!(refreshed_values(std::slice::from_ref(source)).is_err());
        std::fs::create_dir(source).unwrap();
        assert!(refreshed_values(std::slice::from_ref(source)).is_err());
    }

    #[test]
    fn credentials_are_extracted_by_key_and_by_shape() {
        let values = credential_values(
            r#"{"tokens":{"access_token":"access-0123456789","id_token":"eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl"},"OPENAI_API_KEY":null,"email":"ada@example.com","account_id":"3f2c1b2a-4e5d-4c6b-8a7f-0123456789ab"}"#,
        );
        assert!(values.iter().any(|value| value == "access-0123456789"));
        // An opaque JWT is a credential by shape even without a telling key.
        assert!(
            values
                .iter()
                .any(|value| value.starts_with("eyJhbGciOiJIUzI1NiJ9"))
        );
        // A null is not a credential, and an ordinary address is left alone.
        assert!(!values.iter().any(|value| value == "ada@example.com"));
    }

    #[test]
    fn a_redactor_scrubs_every_credential() {
        let redactor = Redactor::new(vec!["token-0123456789".to_owned()]);
        assert_eq!(
            redactor.scrub("before token-0123456789 after"),
            "before [redacted] after"
        );
        assert_eq!(redactor.scrub("nothing to hide"), "nothing to hide");
    }

    #[test]
    fn a_split_credential_is_withheld_until_it_is_whole() {
        let redactor = Redactor::new(vec!["token-0123456789".to_owned()]);
        let raw = "before token-0123";
        let (text, covered) = redactor.scrub_prefix(raw, false);
        assert_eq!(text, "before ");
        assert_eq!(covered, "before ".len());

        // Once the rest of the value arrives, the whole match is answered.
        let raw = "before token-0123456789 after";
        let (text, covered) = redactor.scrub_prefix(raw, false);
        assert_eq!(text, "before [redacted] after");
        assert_eq!(covered, raw.len());
    }

    #[test]
    fn a_credential_crossing_the_answer_end_is_withheld_whole() {
        // The trailing bytes could start the second value, so the first
        // value's match crosses the safe end. Neither half is answered.
        let redactor = Redactor::new(vec!["abcdefgh".to_owned(), "ghijklmn".to_owned()]);
        let raw = "abcdefghij";
        let (text, covered) = redactor.scrub_prefix(raw, false);
        assert_eq!(text, "");
        assert_eq!(covered, 0);

        // At the stream's end the whole credential is replaced.
        let (text, covered) = redactor.scrub_prefix(raw, true);
        assert_eq!(text, "[redacted]ij");
        assert_eq!(covered, raw.len());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod sandbox_tests {
    use std::collections::BTreeSet;

    use neha::surface::CliBridge;

    use super::stage_sandboxed;

    #[test]
    fn sandboxed_staging_names_both_cli_directories() {
        let home = tempfile::tempdir().unwrap();
        for (path, contents) in [
            (
                ".codex/auth.json",
                r#"{"tokens":{"access_token":"access-0123456789"}}"#,
            ),
            (
                ".pi/agent/auth.json",
                r#"{"anthropic":{"access":"pi-access-0123456789"}}"#,
            ),
        ] {
            let path = home.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        let mut arguments: Vec<std::ffi::OsString> = vec!["--".into()];
        let staged = stage_sandboxed(
            Some(home.path()),
            &BTreeSet::from([CliBridge::Codex, CliBridge::Pi]),
            &mut arguments,
        )
        .unwrap();
        assert_eq!(
            staged.env,
            vec![
                ("CODEX_HOME".to_owned(), "/tmp/neha-cli/codex".to_owned()),
                (
                    "PI_CODING_AGENT_DIR".to_owned(),
                    "/tmp/neha-cli/pi".to_owned()
                ),
            ]
        );
        assert_eq!(arguments.last().unwrap(), "--");
    }
}
