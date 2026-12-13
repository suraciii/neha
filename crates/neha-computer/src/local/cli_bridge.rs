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

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::{
    STANDARD as BASE64_STANDARD, STANDARD_NO_PAD as BASE64_STANDARD_NO_PAD,
    URL_SAFE as BASE64_URL_SAFE, URL_SAFE_NO_PAD as BASE64_URL_SAFE_NO_PAD,
};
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

/// One staged login file pinned to its staging root directory descriptor.
///
/// Re-reading walks from the pinned root directory with
/// `openat(..., O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)` for every component and
/// `O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC` for the leaf, so a child that swaps
/// any directory along the path with a symlink can never redirect the daemon's
/// read to another host file.
#[derive(Clone, Debug)]
pub(crate) struct RedactionSource {
    #[cfg(unix)]
    root: std::sync::Arc<std::fs::File>,
    #[cfg(unix)]
    relative: PathBuf,
    #[cfg(all(test, unix))]
    path: PathBuf,
}

#[cfg(all(test, unix))]
impl RedactionSource {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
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
    /// refresh; every other shell's guard owns a real file pinned to its
    /// staging root directory descriptor.
    pub(crate) redaction_sources: Vec<RedactionSource>,
    /// The canonical host path of the private staging directory, when macOS
    /// Seatbelt needs a read-only `(subpath ...)` rule for it.
    #[cfg(target_os = "macos")]
    directory_path: Option<PathBuf>,
    /// The private host directory the copies were written into.
    #[cfg(unix)]
    _directory: Option<tempfile::TempDir>,
    /// The sealed files a bubblewrap shell mounts.
    #[cfg(target_os = "linux")]
    _sealed: Vec<std::fs::File>,
}

impl StagedBridges {
    /// The canonical private staging directory, when this command staged host
    /// copies that a macOS Seatbelt fence must allow read-only.
    #[cfg(target_os = "macos")]
    pub(crate) fn directory(&self) -> Option<&Path> {
        self.directory_path.as_deref()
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

/// Writes the copies into a new private `0700` host directory.
///
/// A managed Workspace, a full-access machine, and a fenced macOS shell read
/// from this dedicated directory outside writable `TMPDIR`, and the guard
/// removes it when the command or session record ends.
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
    let root_path = directory
        .path()
        .canonicalize()
        .unwrap_or_else(|_| directory.path().to_path_buf());
    let root_fd = std::sync::Arc::new(
        super::fs::open_directory_path(&root_path)
            .map_err(|error| format!("cannot open the CLI bridge directory: {error}"))?,
    );
    write_loaded(&root_fd, &loaded)?;
    Ok(StagedBridges {
        env: environment(&root_path, &loaded),
        redactions: redactions(&loaded),
        redaction_sources: staged_sources(&root_fd, &root_path, &loaded),
        #[cfg(target_os = "macos")]
        directory_path: Some(root_path),
        _directory: Some(directory),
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
    let Some(&first) = bridges.first() else {
        return Ok(Vec::new());
    };
    let home_dir =
        open_home_directory(home).map_err(|error| auth_error(file_for(first), &error))?;
    let mut loaded = Vec::with_capacity(bridges.len());
    for bridge in bridges {
        let file = file_for(*bridge);
        let contents = read_auth(&home_dir, file)?;
        loaded.push(Loaded {
            file,
            redactions: credential_values(&contents),
            contents,
        });
    }
    Ok(loaded)
}

/// Opens the trusted home root as a directory descriptor.
///
/// The home path itself comes from the daemon's own environment or read
/// isolation and may sit under a system mount symlink; every component walked
/// below it refuses symlinks via `openat(..., O_DIRECTORY | O_NOFOLLOW)`.
#[cfg(unix)]
fn open_home_directory(home: &Path) -> std::io::Result<std::fs::File> {
    use std::ffi::CString;
    use std::os::fd::FromRawFd as _;
    use std::os::unix::ffi::OsStrExt as _;

    let name = CString::new(home.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid home path"))?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
    // SAFETY: `name` is NUL-terminated; a successful return is a fresh
    // directory descriptor owned here.
    let fd = unsafe { libc::open(name.as_ptr(), flags) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `fd` is a fresh descriptor returned by `open`.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// Reads one minimal auth file without following an intermediate symlink, leaf
/// symlink, or blocking on a special file.
///
/// The refusal names the preset and the reason only: the machine user's home
/// path is the machine's own business, and an action result travels to the
/// Space and may enter the Record and the Model context.
#[cfg(unix)]
fn read_auth(home: &std::fs::File, file: &'static BridgeFile) -> Result<String, String> {
    let opened =
        safe_open_below(home, Path::new(file.source)).map_err(|error| auth_error(file, &error))?;
    read_bounded(opened).map_err(|error| auth_error(file, &error))
}

/// Opens one login file below a verified directory descriptor without following
/// any intermediate or leaf symlink or blocking on a special file.
///
/// Every intermediate component is walked with
/// `openat(..., O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)` (matching
/// `local/fs.rs`), the leaf is opened with `O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC`,
/// and the opened descriptor's own `fstat` decides whether the object is a
/// regular file. No path is ever trusted between a check and an open.
#[cfg(unix)]
fn safe_open_below(root: &std::fs::File, relative: &Path) -> std::io::Result<std::fs::File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd as _, FromRawFd as _};
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::Component;

    let mut components: Vec<&std::ffi::OsStr> = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => components.push(part),
            _ => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "not a relative path",
                ));
            }
        }
    }
    let Some(leaf) = components.pop() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    };
    let mut current: Option<std::fs::File> = None;
    for component in components {
        let parent_fd = current
            .as_ref()
            .map_or_else(|| root.as_raw_fd(), |file| file.as_raw_fd());
        let name = CString::new(component.as_bytes()).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid path component")
        })?;
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: `parent_fd` is a live directory descriptor (`root` or an
        // owned `File` in `current`), and `name` is NUL-terminated.
        let fd = unsafe { libc::openat(parent_fd, name.as_ptr(), flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `fd` is a fresh descriptor returned by `openat`.
        current = Some(unsafe { std::fs::File::from_raw_fd(fd) });
    }
    let parent_fd = current
        .as_ref()
        .map_or_else(|| root.as_raw_fd(), |file| file.as_raw_fd());
    let leaf_name = CString::new(leaf.as_bytes()).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid path component")
    })?;
    let leaf_flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    // SAFETY: `parent_fd` is a live directory descriptor and `leaf_name` is
    // NUL-terminated.
    let fd = unsafe { libc::openat(parent_fd, leaf_name.as_ptr(), leaf_flags) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `fd` is a fresh descriptor returned by `openat`.
    let opened = unsafe { std::fs::File::from_raw_fd(fd) };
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

/// Writes every copy below `root`, readable by its owner alone, without
/// following symlinks or leaking host paths in any error.
#[cfg(unix)]
fn write_loaded(root: &std::fs::File, loaded: &[Loaded]) -> Result<(), String> {
    use std::ffi::CString;
    use std::io::Write as _;
    use std::os::fd::{AsRawFd as _, FromRawFd as _};
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::Component;

    for item in loaded {
        let mut components: Vec<&std::ffi::OsStr> = Path::new(item.file.staged)
            .components()
            .filter_map(|component| match component {
                Component::Normal(part) => Some(part),
                _ => None,
            })
            .collect();
        let leaf = components
            .pop()
            .ok_or_else(|| "cannot create a CLI bridge file: missing name".to_owned())?;
        let mut current: Option<std::fs::File> = None;
        for component in components {
            let parent_fd = current
                .as_ref()
                .map_or_else(|| root.as_raw_fd(), |file| file.as_raw_fd());
            let name = CString::new(component.as_bytes())
                .map_err(|_| "cannot create the CLI bridge directory: invalid name".to_owned())?;
            // SAFETY: `parent_fd` is a live directory descriptor and `name` is
            // NUL-terminated.
            let created = unsafe { libc::mkdirat(parent_fd, name.as_ptr(), 0o700 as libc::mode_t) };
            if created != 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(format!("cannot create the CLI bridge directory: {error}"));
                }
            }
            let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
            // SAFETY: `parent_fd` is a live directory descriptor and `name` is
            // NUL-terminated; a successful return is a fresh owned fd.
            let fd = unsafe { libc::openat(parent_fd, name.as_ptr(), flags) };
            if fd < 0 {
                let error = std::io::Error::last_os_error();
                return Err(format!("cannot create the CLI bridge directory: {error}"));
            }
            // SAFETY: `fd` is a fresh descriptor returned by `openat`.
            current = Some(unsafe { std::fs::File::from_raw_fd(fd) });
        }
        let parent_fd = current
            .as_ref()
            .map_or_else(|| root.as_raw_fd(), |file| file.as_raw_fd());
        let leaf_name = CString::new(leaf.as_bytes())
            .map_err(|_| "cannot create a CLI bridge file: invalid name".to_owned())?;
        let flags =
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: `parent_fd` is a live directory descriptor and `leaf_name` is
        // NUL-terminated; `FILE_MODE` is passed as C varargs mode (`u32`).
        let fd = unsafe { libc::openat(parent_fd, leaf_name.as_ptr(), flags, super::FILE_MODE) };
        if fd < 0 {
            let error = std::io::Error::last_os_error();
            return Err(format!("cannot create a CLI bridge file: {error}"));
        }
        // SAFETY: `fd` is a fresh descriptor returned by `openat`.
        let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
        file.write_all(item.contents.as_bytes())
            .map_err(|error| format!("cannot write a CLI bridge file: {error}"))?;
        // A CLI never needs to change the copy, and a writable copy is one
        // more place a token could be replaced without the daemon knowing.
        // SAFETY: `file` is an owned descriptor; `fchmod` operates on the
        // opened file object rather than re-resolving any path.
        if unsafe { libc::fchmod(file.as_raw_fd(), 0o400 as libc::mode_t) } != 0 {
            let error = std::io::Error::last_os_error();
            return Err(format!("cannot make a CLI bridge file read-only: {error}"));
        }
    }
    Ok(())
}

/// The staged sources a later read re-scans for a refreshed credential, each
/// pinned to the staging root directory descriptor.
#[cfg(unix)]
fn staged_sources(
    root: &std::sync::Arc<std::fs::File>,
    #[cfg_attr(not(test), allow(unused_variables))] directory: &Path,
    loaded: &[Loaded],
) -> Vec<RedactionSource> {
    loaded
        .iter()
        .map(|item| RedactionSource {
            root: std::sync::Arc::clone(root),
            relative: PathBuf::from(item.file.staged),
            #[cfg(test)]
            path: directory.join(item.file.staged),
        })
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
/// Matching covers each extracted credential in plain form, standard and
/// URL-safe base64 (full and 3-phase alignment cores), case-insensitive
/// RFC 3986 and form percent-encoding, and JSON-escaped spellings (`\/`,
/// `\"`, `\\`, control escapes, and `\uXXXX` Unicode escapes). A value that
/// starts under the answered prefix and crosses it is withheld, so a token
/// split across two reads is never answered in part.
#[derive(Clone, Debug, Default)]
pub(crate) struct Redactor {
    /// The raw extracted credential seeds kept for accumulation across token
    /// refreshes so re-compiling never re-encodes already-expanded needles.
    seeds: Vec<String>,
    /// Every plain and encoded needle to replace, longest first.
    patterns: Vec<String>,
    /// Subset of `patterns` containing `%`, used for case-insensitive `%xx`
    /// matching.
    percent_patterns: Vec<String>,
    /// Length in bytes of the longest compiled pattern.
    max_pattern_len: usize,
}

impl Redactor {
    /// Compiles one set from the raw credential values the staged files carried.
    pub(crate) fn new(mut values: Vec<String>) -> Self {
        values.retain(|value| value.len() >= MIN_REDACT_BYTES);
        values.sort();
        values.dedup();
        if values.is_empty() {
            return Self::default();
        }
        let mut patterns = Vec::new();
        for value in &values {
            patterns.push(value.clone());
            patterns.extend(base64_forms(value));
            patterns.extend(percent_forms(value));
            patterns.extend(json_escaped_forms(value));
        }
        patterns.retain(|pattern| !pattern.is_empty());
        patterns.sort();
        patterns.dedup();
        patterns.sort_by_key(|pattern| std::cmp::Reverse(pattern.len()));
        let percent_patterns: Vec<String> = patterns
            .iter()
            .filter(|pattern| pattern.contains('%'))
            .cloned()
            .collect();
        let max_pattern_len = patterns.first().map_or(0, String::len);
        Self {
            seeds: values,
            patterns,
            percent_patterns,
            max_pattern_len,
        }
    }

    /// Whether this set matches nothing.
    pub(crate) fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// The raw credential seeds this set was compiled from.
    pub(crate) fn values(&self) -> &[String] {
        &self.seeds
    }

    /// How many raw bytes at the start of an evicted ring buffer must be probed
    /// to detect any leading partial suffix (including `\uXXXX`-escaped forms)
    /// and any full match straddling its end.
    pub(crate) fn max_leading_probe_bytes(&self) -> usize {
        self.max_pattern_len.saturating_mul(12)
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
        if self.patterns.is_empty() || raw.is_empty() {
            return (raw.to_owned(), raw.len());
        }
        let limit = if at_end {
            raw.len()
        } else {
            let hold = self.partial_suffix_len(raw);
            floor_char_boundary(raw, raw.len().saturating_sub(hold))
        };
        let spans = self.match_spans(raw);
        let mut text = String::with_capacity(limit);
        let mut cursor = 0;
        let mut stop = limit;
        for (start, end) in spans {
            if start >= limit {
                break;
            }
            if end > limit {
                // The credential crosses the answer's end: withhold it
                // from its first byte so no read answers half of it.
                stop = start;
                break;
            }
            text.push_str(&raw[cursor..start]);
            text.push_str(REDACTED);
            cursor = end;
        }
        text.push_str(&raw[cursor..stop]);
        (text, stop)
    }

    /// Returns how many leading raw bytes could still complete a credential.
    ///
    /// A tail window or post-eviction ring prefix may begin in the middle of a
    /// token whose start was dropped. Such a prefix is not a whole match, so
    /// it is withheld until the boundary cannot hide part of a credential.
    pub(crate) fn leading_partial_len(&self, raw: &str) -> usize {
        if self.patterns.is_empty() || raw.is_empty() {
            return 0;
        }
        let mut longest = leading_partial_len_in(&self.patterns, raw);
        if !self.percent_patterns.is_empty()
            && let Cow::Owned(normalized) = normalize_percent_hex(raw)
        {
            longest = longest.max(leading_partial_len_in(&self.percent_patterns, &normalized));
        }
        if raw.as_bytes().contains(&b'\\') {
            let unescaped = unescape_json(raw, true);
            let mut u_len = leading_partial_len_in(&self.patterns, &unescaped.text);
            if !self.percent_patterns.is_empty()
                && let Cow::Owned(normalized) = normalize_percent_hex(&unescaped.text)
            {
                u_len = u_len.max(leading_partial_len_in(&self.percent_patterns, &normalized));
            }
            if u_len > 0 {
                longest = longest.max(unescaped.raw_end[u_len - 1]);
            }
        }
        longest
    }

    /// Returns the first byte offset at or after `from` that starts outside
    /// every full credential match in `raw`, on a UTF-8 character boundary.
    ///
    /// Cutting at a raw leading-partial offset could otherwise slice through a
    /// full credential that starts inside it (for example when a token starts
    /// and ends with the same byte) and leave its remainder in plaintext.
    pub(crate) fn trim_point(&self, raw: &str, from: usize) -> usize {
        let mut point = floor_char_boundary(raw, from);
        if point == 0 || self.patterns.is_empty() {
            return point;
        }
        for (start, end) in self.match_spans(raw) {
            if end <= point {
                continue;
            }
            if start >= point {
                break;
            }
            point = end;
        }
        point
    }

    /// Returns the ordered, disjoint byte spans of every credential match in
    /// `raw`, covering plain, base64, case-insensitive percent-encoded, and
    /// JSON-escaped forms.
    fn match_spans(&self, raw: &str) -> Vec<(usize, usize)> {
        if self.patterns.is_empty() || raw.is_empty() {
            return Vec::new();
        }
        let mut spans = Vec::new();
        collect_pattern_spans(&self.patterns, raw, &mut spans);
        if !self.percent_patterns.is_empty()
            && let Cow::Owned(normalized) = normalize_percent_hex(raw)
        {
            collect_pattern_spans(&self.percent_patterns, &normalized, &mut spans);
        }
        if raw.as_bytes().contains(&b'\\') {
            let unescaped = unescape_json(raw, true);
            let mut u_spans = Vec::new();
            collect_pattern_spans(&self.patterns, &unescaped.text, &mut u_spans);
            if !self.percent_patterns.is_empty()
                && let Cow::Owned(normalized) = normalize_percent_hex(&unescaped.text)
            {
                collect_pattern_spans(&self.percent_patterns, &normalized, &mut u_spans);
            }
            for (u_start, u_end) in u_spans {
                if u_start < u_end {
                    spans.push((unescaped.raw_start[u_start], unescaped.raw_end[u_end - 1]));
                }
            }
        }
        merge_spans(spans)
    }

    /// Returns how many trailing raw bytes could still become a credential.
    fn partial_suffix_len(&self, raw: &str) -> usize {
        if self.patterns.is_empty() || raw.is_empty() {
            return 0;
        }
        let mut longest = partial_suffix_len_in(&self.patterns, raw);
        if !self.percent_patterns.is_empty()
            && let Cow::Owned(normalized) = normalize_percent_hex_with_tail(raw)
        {
            longest = longest.max(partial_suffix_len_in(&self.percent_patterns, &normalized));
        }
        if raw.as_bytes().contains(&b'\\') {
            let unescaped = unescape_json(raw, false);
            if unescaped.incomplete_from < raw.len() {
                longest = longest.max(raw.len() - unescaped.incomplete_from);
            }
            let mut u_len = partial_suffix_len_in(&self.patterns, &unescaped.text);
            if !self.percent_patterns.is_empty()
                && let Cow::Owned(normalized) = normalize_percent_hex_with_tail(&unescaped.text)
            {
                u_len = u_len.max(partial_suffix_len_in(&self.percent_patterns, &normalized));
            }
            if u_len > 0 {
                let u_start = unescaped.text.len() - u_len;
                let raw_hold = raw.len() - unescaped.raw_start[u_start];
                longest = longest.max(raw_hold);
            }
        }
        longest
    }
}

/// Collects every literal match of `patterns` in `haystack` into `spans`.
fn collect_pattern_spans(patterns: &[String], haystack: &str, spans: &mut Vec<(usize, usize)>) {
    for pattern in patterns {
        let mut offset = 0;
        while offset < haystack.len() {
            let Some(found) = haystack[offset..].find(pattern.as_str()) else {
                break;
            };
            let start = offset + found;
            let end = start + pattern.len();
            spans.push((start, end));
            let step = haystack[start..].chars().next().map_or(1, char::len_utf8);
            offset = start + step;
        }
    }
}

/// Sorts and merges overlapping or touching byte spans.
fn merge_spans(mut spans: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    if spans.is_empty() {
        return spans;
    }
    spans.sort_unstable_by(|left, right| left.0.cmp(&right.0).then(right.1.cmp(&left.1)));
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// Longest prefix of `raw` that is a proper suffix of any pattern in `patterns`.
fn leading_partial_len_in(patterns: &[String], raw: &str) -> usize {
    let mut longest = 0;
    for value in patterns {
        let most = value.len().saturating_sub(1).min(raw.len());
        for length in (1..=most).rev() {
            if length <= longest {
                break;
            }
            if raw.is_char_boundary(length) && value.ends_with(&raw[..length]) {
                longest = length;
                break;
            }
        }
    }
    longest
}

/// Longest suffix of `raw` that is a proper prefix of any pattern in `patterns`.
fn partial_suffix_len_in(patterns: &[String], raw: &str) -> usize {
    let mut longest = 0;
    for value in patterns {
        let most = value.len().saturating_sub(1).min(raw.len());
        for length in (1..=most).rev() {
            if length <= longest {
                break;
            }
            let start = raw.len() - length;
            if raw.is_char_boundary(start) && value.starts_with(&raw[start..]) {
                longest = length;
                break;
            }
        }
    }
    longest
}

fn floor_char_boundary(text: &str, limit: usize) -> usize {
    let mut limit = limit.min(text.len());
    while limit > 0 && !text.is_char_boundary(limit) {
        limit -= 1;
    }
    limit
}

/// Standard and URL-safe base64 encodings (padded, unpadded, and 3-phase
/// byte-alignment cores) for one credential of at least [`MIN_REDACT_BYTES`].
fn base64_forms(value: &str) -> Vec<String> {
    let bytes = value.as_bytes();
    let mut forms = Vec::with_capacity(10);
    forms.push(BASE64_STANDARD.encode(bytes));
    forms.push(BASE64_STANDARD_NO_PAD.encode(bytes));
    forms.push(BASE64_URL_SAFE.encode(bytes));
    forms.push(BASE64_URL_SAFE_NO_PAD.encode(bytes));
    for offset in 0..3 {
        forms.push(base64_phase_core(bytes, offset, &BASE64_STANDARD_NO_PAD));
        forms.push(base64_phase_core(bytes, offset, &BASE64_URL_SAFE_NO_PAD));
    }
    forms
}

/// Returns the base64 substring invariant when `secret` appears at
/// `byte_position % 3 == offset` inside a larger byte stream.
fn base64_phase_core(
    secret: &[u8],
    offset: usize,
    engine: &base64::engine::GeneralPurpose,
) -> String {
    let mut buf = Vec::with_capacity(offset + secret.len());
    buf.resize(offset, 0);
    buf.extend_from_slice(secret);
    let encoded = engine.encode(&buf);
    let start = (offset * 8).div_ceil(6);
    let end = ((offset + secret.len()) * 8) / 6;
    encoded[start..end].to_owned()
}

/// Returns RFC 3986 percent-encoded (and form `+` when spaces appear) variants.
fn percent_forms(value: &str) -> Vec<String> {
    let rfc = percent_encode_with(value, false);
    if !value.contains(' ') {
        return if rfc == value { Vec::new() } else { vec![rfc] };
    }
    let form = percent_encode_with(value, true);
    let mut forms = Vec::new();
    if rfc != value {
        forms.push(rfc.clone());
    }
    if form != value && form != rfc {
        forms.push(form);
    }
    forms
}

fn percent_encode_with(value: &str, space_as_plus: bool) -> String {
    let unchanged =
        |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
    if value.bytes().all(unchanged) {
        return value.to_owned();
    }
    let mut encoded = String::with_capacity(value.len() * 3);
    for byte in value.bytes() {
        if unchanged(byte) {
            encoded.push(char::from(byte));
        } else if space_as_plus && byte == b' ' {
            encoded.push('+');
        } else {
            encoded.push('%');
            encoded.push(hex_upper(byte >> 4));
            encoded.push(hex_upper(byte & 0x0F));
        }
    }
    encoded
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        10..=15 => char::from(b'A' + (nibble - 10)),
        _ => unreachable!("nibble is 0..=15"),
    }
}

/// Returns JSON-escaped interior spellings when `value` contains control bytes,
/// `"`, `\`, or `/`.
fn json_escaped_forms(value: &str) -> Vec<String> {
    if !value
        .bytes()
        .any(|b| b < 0x20 || matches!(b, b'"' | b'\\' | b'/'))
    {
        return Vec::new();
    }
    let Ok(quoted) = serde_json::to_string(value) else {
        return Vec::new();
    };
    let interior = &quoted[1..quoted.len() - 1];
    let mut forms = Vec::new();
    if interior != value {
        forms.push(interior.to_owned());
    }
    if value.contains('/') {
        let slash_escaped = interior.replace('/', r"\/");
        if slash_escaped != value && slash_escaped != interior {
            forms.push(slash_escaped);
        }
    }
    forms
}

/// Uppercases `%[0-9a-fA-F]{2}` escapes on an equal-byte-length copy of `text`.
fn normalize_percent_hex(text: &str) -> Cow<'_, str> {
    normalize_percent_hex_inner(text, false)
}

/// Like [`normalize_percent_hex`], also uppercasing a trailing `%[a-f]` so a
/// partial lowercase percent escape at a chunk boundary still matches a prefix.
fn normalize_percent_hex_with_tail(text: &str) -> Cow<'_, str> {
    normalize_percent_hex_inner(text, true)
}

fn normalize_percent_hex_inner(text: &str, include_trailing_nibble: bool) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    let mut needs_norm = false;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            if bytes[i + 1].is_ascii_lowercase() || bytes[i + 2].is_ascii_lowercase() {
                needs_norm = true;
                break;
            }
            i += 3;
        } else if include_trailing_nibble
            && bytes[i] == b'%'
            && i + 2 == bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 1].is_ascii_lowercase()
        {
            needs_norm = true;
            break;
        } else {
            i += 1;
        }
    }
    if !needs_norm {
        return Cow::Borrowed(text);
    }
    let mut normalized = bytes.to_vec();
    let mut i = 0;
    while i < normalized.len() {
        if normalized[i] == b'%'
            && i + 2 < normalized.len()
            && normalized[i + 1].is_ascii_hexdigit()
            && normalized[i + 2].is_ascii_hexdigit()
        {
            normalized[i + 1] = normalized[i + 1].to_ascii_uppercase();
            normalized[i + 2] = normalized[i + 2].to_ascii_uppercase();
            i += 3;
        } else if include_trailing_nibble
            && normalized[i] == b'%'
            && i + 2 == normalized.len()
            && normalized[i + 1].is_ascii_hexdigit()
        {
            normalized[i + 1] = normalized[i + 1].to_ascii_uppercase();
            i += 2;
        } else {
            i += 1;
        }
    }
    Cow::Owned(String::from_utf8(normalized).expect("ASCII hex uppercasing preserves UTF-8"))
}

struct JsonUnescaped {
    text: String,
    raw_start: Vec<usize>,
    raw_end: Vec<usize>,
    incomplete_from: usize,
}

/// Decodes JSON string escapes (`\"`, `\\`, `\/`, `\b`, `\f`, `\n`, `\r`, `\t`,
/// and `\uXXXX` including UTF-16 surrogate pairs) while recording the exact raw
/// byte span for each emitted UTF-8 byte.
fn unescape_json(raw: &str, at_end: bool) -> JsonUnescaped {
    let bytes = raw.as_bytes();
    let mut text = String::with_capacity(raw.len());
    let mut raw_start = Vec::with_capacity(raw.len());
    let mut raw_end = Vec::with_capacity(raw.len());
    let mut incomplete_from = raw.len();
    let mut push_char = |ch: char, start: usize, end: usize| {
        let mut buf = [0u8; 4];
        let encoded = ch.encode_utf8(&mut buf);
        text.push_str(encoded);
        for _ in 0..encoded.len() {
            raw_start.push(start);
            raw_end.push(end);
        }
    };
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            let ch = raw[i..].chars().next().expect("non-empty UTF-8 slice");
            let next = i + ch.len_utf8();
            push_char(ch, i, next);
            i = next;
            continue;
        }
        if i + 1 == bytes.len() {
            if !at_end {
                incomplete_from = i;
                break;
            }
            push_char('\\', i, i + 1);
            i += 1;
            continue;
        }
        match bytes[i + 1] {
            b'"' => {
                push_char('"', i, i + 2);
                i += 2;
            }
            b'\\' => {
                push_char('\\', i, i + 2);
                i += 2;
            }
            b'/' => {
                push_char('/', i, i + 2);
                i += 2;
            }
            b'b' => {
                push_char('\x08', i, i + 2);
                i += 2;
            }
            b'f' => {
                push_char('\x0C', i, i + 2);
                i += 2;
            }
            b'n' => {
                push_char('\n', i, i + 2);
                i += 2;
            }
            b'r' => {
                push_char('\r', i, i + 2);
                i += 2;
            }
            b't' => {
                push_char('\t', i, i + 2);
                i += 2;
            }
            b'u' => {
                if i + 6 > bytes.len() {
                    if !at_end && bytes[i + 2..].iter().all(u8::is_ascii_hexdigit) {
                        incomplete_from = i;
                        break;
                    }
                    push_char('\\', i, i + 1);
                    i += 1;
                    continue;
                }
                let Some(code) = parse_hex4(&bytes[i + 2..i + 6]) else {
                    push_char('\\', i, i + 1);
                    i += 1;
                    continue;
                };
                if (0xD800..=0xDBFF).contains(&code) {
                    let rest = &bytes[i + 6..];
                    if rest.len() >= 6
                        && rest[0] == b'\\'
                        && rest[1] == b'u'
                        && let Some(low) = parse_hex4(&rest[2..6])
                        && (0xDC00..=0xDFFF).contains(&low)
                    {
                        let scalar = 0x10000
                            + ((u32::from(code) - 0xD800) << 10)
                            + (u32::from(low) - 0xDC00);
                        if let Some(ch) = char::from_u32(scalar) {
                            push_char(ch, i, i + 12);
                            i += 12;
                            continue;
                        }
                    } else if !at_end && is_incomplete_unicode_escape(rest) {
                        incomplete_from = i;
                        break;
                    }
                    push_char('\\', i, i + 1);
                    i += 1;
                } else if let Some(ch) = char::from_u32(u32::from(code)) {
                    push_char(ch, i, i + 6);
                    i += 6;
                } else {
                    push_char('\\', i, i + 1);
                    i += 1;
                }
            }
            _ => {
                push_char('\\', i, i + 1);
                i += 1;
            }
        }
    }
    JsonUnescaped {
        text,
        raw_start,
        raw_end,
        incomplete_from,
    }
}

fn parse_hex4(bytes: &[u8]) -> Option<u16> {
    if bytes.len() != 4 {
        return None;
    }
    let mut value = 0u16;
    for &byte in bytes {
        let digit = match byte {
            b'0'..=b'9' => u16::from(byte - b'0'),
            b'a'..=b'f' => u16::from(byte - b'a' + 10),
            b'A'..=b'F' => u16::from(byte - b'A' + 10),
            _ => return None,
        };
        value = (value << 4) | digit;
    }
    Some(value)
}

fn is_incomplete_unicode_escape(rest: &[u8]) -> bool {
    match rest {
        [] | [b'\\'] | [b'\\', b'u'] => true,
        [b'\\', b'u', tail @ ..] if tail.len() < 4 => tail.iter().all(u8::is_ascii_hexdigit),
        _ => false,
    }
}

/// Collects every credential the staged files carry now, failing closed.
///
/// A coding agent may refresh its token while a session runs. Each source is
/// pinned to its staging root directory descriptor and walked with
/// `openat(..., O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)` so a child that swaps
/// any parent directory with a symlink cannot redirect the daemon's read; the
/// caller withholds the answer if any source cannot be read safely.
#[cfg(unix)]
pub(crate) fn refreshed_values(sources: &[RedactionSource]) -> Result<Vec<String>, String> {
    let mut values = Vec::new();
    for source in sources {
        let opened = safe_open_below(&source.root, &source.relative)
            .map_err(|_| STAGED_LOGIN_UNREADABLE.to_owned())?;
        let text = read_bounded(opened).map_err(|_| STAGED_LOGIN_UNREADABLE.to_owned())?;
        values.extend(credential_values(&text));
    }
    Ok(values)
}

/// A platform with no host staging has no file to re-read.
#[cfg(not(unix))]
pub(crate) fn refreshed_values(_sources: &[RedactionSource]) -> Result<Vec<String>, String> {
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
        let source = staged.redaction_sources[0].path();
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

        std::fs::set_permissions(source.path(), std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::write(
            source.path(),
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
        std::fs::remove_file(source.path()).unwrap();
        assert!(refreshed_values(std::slice::from_ref(source)).is_err());
        std::fs::create_dir(source.path()).unwrap();
        assert!(refreshed_values(std::slice::from_ref(source)).is_err());
    }

    #[test]
    fn intermediate_directory_symlinks_are_refused_on_load_and_refresh() {
        use std::os::unix::fs::symlink;

        // 1. Intermediate symlink below home (e.g. ~/.codex -> outside dir).
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(
            outside.path().join("auth.json"),
            r#"{"tokens":{"access_token":"outside-token-0123456789"}}"#,
        )
        .unwrap();
        symlink(outside.path(), home.path().join(".codex")).unwrap();
        let error = stage_host(Some(home.path()), &bridge(CliBridge::Codex)).unwrap_err();
        assert!(error.contains("Codex"), "{error}");
        assert!(
            !error.contains(home.path().to_str().unwrap()),
            "a host path leaked into the refusal: {error}"
        );

        // 2. Intermediate symlink swapped into the staged parent directory
        // between staging and refresh must fail closed instead of following the
        // link to a host file.
        let real_home = home_with(&[(
            ".codex/auth.json",
            r#"{"tokens":{"access_token":"staged-token-0123456789"}}"#,
        )]);
        let staged = stage_host(Some(real_home.path()), &bridge(CliBridge::Codex)).unwrap();
        let source = &staged.redaction_sources[0];
        let parent_dir = source.path().parent().unwrap().to_path_buf();
        std::fs::remove_file(source.path()).unwrap();
        std::fs::remove_dir(&parent_dir).unwrap();
        symlink(outside.path(), &parent_dir).unwrap();
        assert!(
            refreshed_values(std::slice::from_ref(source)).is_err(),
            "swapping a parent directory with a symlink must fail closed"
        );
    }

    #[test]
    fn redactor_scrubs_json_escaped_base64_and_percent_encoded_tokens() {
        let token = "tok/en+1=2/secret+val==";
        let redactor = Redactor::new(vec![token.to_owned()]);

        // JSON with `\/` and `\u002b` / `\u003d` escapes (Go / Python / HTML-safe JSON).
        let json_escaped = r#"{"access_token":"tok\/en\u002b1\u003d2\/secret\u002bval\u003d="}"#;
        assert_eq!(
            redactor.scrub(json_escaped),
            r#"{"access_token":"[redacted]"}"#
        );

        // Streaming split right inside `\u002b` must withhold until complete.
        let (first, covered) = redactor.scrub_prefix(r#"k=tok\/en\u00"#, false);
        assert_eq!(first, "k=");
        assert_eq!(covered, 2);

        // Base64 (standard, URL-safe, and embedded at byte offsets 0, 1, 2).
        for prefix in [b"" as &[u8], b"a", b"ab"] {
            let mut framed = prefix.to_vec();
            framed.extend_from_slice(token.as_bytes());
            framed.extend_from_slice(b"!");
            for encoded in [
                BASE64_STANDARD.encode(&framed),
                BASE64_STANDARD_NO_PAD.encode(&framed),
                BASE64_URL_SAFE.encode(&framed),
                BASE64_URL_SAFE_NO_PAD.encode(&framed),
            ] {
                let scrubbed = redactor.scrub(&format!("b64={encoded};"));
                assert!(
                    scrubbed.contains(REDACTED) && !scrubbed.contains(&encoded),
                    "missed base64 form {encoded}: {scrubbed}"
                );
            }
        }

        // Percent-encoded (uppercase, lowercase, mixed case).
        let upper = percent_encode_with(token, false);
        let lower = upper.to_ascii_lowercase();
        let mixed = upper.replacen("%2F", "%2f", 1);
        for encoded in [&upper, &lower, &mixed] {
            assert_eq!(
                redactor.scrub(&format!("url={encoded}&x=1")),
                "url=[redacted]&x=1",
                "missed percent form {encoded}"
            );
        }

        // Recompiling from `values()` preserves only raw seeds (no exponential blowup).
        let recompiled = Redactor::new(redactor.values().to_vec());
        assert_eq!(recompiled.values(), redactor.values());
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
