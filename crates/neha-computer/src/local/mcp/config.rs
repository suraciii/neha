//! Configuration loading, validation, and atomic persistence for
//! Computer-local MCP servers (`<computer_home>/mcp.json` and
//! `mcp-timeouts.json`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::channel::ComputerMcpServerConfig;

/// The file inside the Computer's configuration directory that holds its MCP
/// servers.
pub const CONFIG_FILE_NAME: &str = "mcp.json";
/// The largest configuration file this Computer reads.
pub const MAX_CONFIG_BYTES: usize = 256 * 1024;
/// Per-server startup/call timeout overrides, stored beside `mcp.json`.
///
/// Older daemons use `deny_unknown_fields` on `mcp.json`; keeping the newer
/// timeout fields in this sidecar lets them read the same `mcp.json` instead
/// of rejecting the whole Computer MCP configuration.
pub const TIMEOUTS_FILE_NAME: &str = "mcp-timeouts.json";
/// The most MCP servers one machine may configure.
pub const MAX_SERVERS: usize = neha::computer::COMPUTER_MCP_MAX_SERVERS;
/// The longest configured server name a machine can store.
pub const MAX_NAME_CHARS: usize = neha::computer::COMPUTER_MCP_MAX_NAME_CHARS;
/// The most arguments one server entry may name.
pub const MAX_ARGS: usize = neha::computer::COMPUTER_MCP_MAX_ARGS;
/// The most environment entries one server entry may carry.
pub const MAX_ENV: usize = neha::computer::COMPUTER_MCP_MAX_ENV;
/// The longest command line one server entry may name, in bytes.
const MAX_COMMAND_BYTES: usize = neha::computer::COMPUTER_MCP_MAX_COMMAND_BYTES;
/// The most argument bytes one server entry may carry.
const MAX_ARGS_BYTES: usize = neha::computer::COMPUTER_MCP_MAX_ARGS_BYTES;
/// The most environment bytes one server entry may carry.
const MAX_ENV_BYTES: usize = neha::computer::COMPUTER_MCP_MAX_ENV_BYTES;
/// The default idle window before a running server is stopped, in seconds.
pub const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 15 * 60;
/// The shortest idle window a configuration may ask for, in seconds.
pub const MIN_IDLE_TIMEOUT_SECS: u64 = 1;
/// The longest idle window a configuration may ask for, in seconds.
pub const MAX_IDLE_TIMEOUT_SECS: u64 = 24 * 60 * 60;
/// The default time a server may take to start and finish its handshake.
pub const DEFAULT_STARTUP_TIMEOUT_SECS: u64 = 60;
/// The longest startup window a configuration may ask for, in seconds.
pub const MAX_STARTUP_TIMEOUT_SECS: u64 = neha::computer::COMPUTER_MCP_MAX_STARTUP_TIMEOUT_SECS;
/// The default time one Computer MCP tool call may take.
pub const DEFAULT_CALL_TIMEOUT_SECS: u64 = 180;
/// The longest call window a configuration may ask for, in seconds.
pub const MAX_CALL_TIMEOUT_SECS: u64 = 600;
/// How long a server may take to start and finish its handshake by default.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(DEFAULT_STARTUP_TIMEOUT_SECS);
/// How long one Computer MCP tool call may take by default.
pub const MCP_CALL_TIMEOUT: Duration = Duration::from_secs(DEFAULT_CALL_TIMEOUT_SECS);
/// The longest call window any server configuration may ask for.
pub const MAX_MCP_CALL_TIMEOUT: Duration = Duration::from_secs(MAX_CALL_TIMEOUT_SECS);

/// The `<computer_home>/mcp.json` content.
///
/// The file has one object field, `servers`, mapping each configured server
/// name to its launch description. Unknown fields are refused so a field
/// copied from a Space MCP entry (for example a URL, header, or credential)
/// never becomes a silent no-op.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpConfig {
    /// The configured servers, by name.
    #[serde(default)]
    pub servers: BTreeMap<String, ServerConfig>,
}

/// One Computer-local MCP server's launch description.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    /// The executable to start. Resolved like a shell command: an absolute
    /// path, a name on `PATH`, or a path relative to the server's `cwd`.
    pub command: String,
    /// The arguments passed to `command`.
    #[serde(default)]
    pub args: Vec<String>,
    /// Environment entries for this server only. These are the owner's local
    /// configuration, never a Space Vault credential.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// The working directory to start the server in. A relative path resolves
    /// against `<computer_home>`; absent uses the daemon's Workspace when one
    /// is known, otherwise the machine user's home (or the system temp
    /// directory), never `<computer_home>` itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// How long the server may sit idle before its process group is stopped.
    /// Absent uses [`DEFAULT_IDLE_TIMEOUT_SECS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_timeout_secs: Option<u64>,
    /// Total time the server may take to start, answer `initialize`, and
    /// finish every `tools/list` page. Absent uses
    /// [`DEFAULT_STARTUP_TIMEOUT_SECS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_timeout_secs: Option<u64>,
    /// How long one `tools/call` may take. Absent uses
    /// [`DEFAULT_CALL_TIMEOUT_SECS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_timeout_secs: Option<u64>,
}

impl ServerConfig {
    /// Converts one owner-editable wire entry into the local configuration
    /// model.
    #[must_use]
    pub fn from_wire(server: &ComputerMcpServerConfig) -> Self {
        Self {
            command: server.command.clone(),
            args: server.args.clone(),
            env: server.env.clone(),
            cwd: server.cwd.clone(),
            idle_timeout_secs: server.idle_timeout_secs,
            startup_timeout_secs: server.startup_timeout_secs,
            call_timeout_secs: server.call_timeout_secs,
        }
    }

    /// Converts this server entry to the owner-editable wire model under
    /// `name`.
    #[must_use]
    pub fn to_wire(&self, name: &str) -> ComputerMcpServerConfig {
        ComputerMcpServerConfig {
            name: name.to_owned(),
            command: self.command.clone(),
            args: self.args.clone(),
            env: self.env.clone(),
            cwd: self.cwd.clone(),
            idle_timeout_secs: self.idle_timeout_secs,
            startup_timeout_secs: self.startup_timeout_secs,
            call_timeout_secs: self.call_timeout_secs,
        }
    }

    /// The startup/handshake budget this server asked for.
    #[must_use]
    pub fn startup_timeout(&self) -> Duration {
        Duration::from_secs(
            self.startup_timeout_secs
                .unwrap_or(DEFAULT_STARTUP_TIMEOUT_SECS),
        )
    }

    /// The per-call budget this server asked for.
    #[must_use]
    pub fn call_timeout(&self) -> Duration {
        Duration::from_secs(self.call_timeout_secs.unwrap_or(DEFAULT_CALL_TIMEOUT_SECS))
    }
}

/// Returns the path of the Computer's MCP configuration file.
#[must_use]
pub fn config_path(directory: &Path) -> PathBuf {
    directory.join(CONFIG_FILE_NAME)
}

/// Returns the path of the per-server timeout sidecar.
#[must_use]
pub fn timeouts_path(directory: &Path) -> PathBuf {
    directory.join(TIMEOUTS_FILE_NAME)
}

#[cfg(unix)]
pub(super) fn check_config_owner(
    path: &Path,
    metadata: &std::fs::Metadata,
    euid: u32,
) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt as _;
    if metadata.uid() != euid {
        return Err(format!(
            "{} must be owned by the user running Neha (uid {euid})",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn check_config_mode(path: &Path, metadata: &std::fs::Metadata) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "{} must be private to its owner (run `chmod 600 {}`)",
            path.display(),
            path.display()
        ));
    }
    Ok(())
}

/// Validates one configured server name.
///
/// Names stay readable inside the catalog group `computer:<server>` and the
/// model-facing tool name, so only ASCII letters, digits, `-`, `_`, and `.`
/// are accepted, and the first character must be alphanumeric.
pub fn validate_server_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return Err(format!(
            "a Computer MCP server name must be 1 to {MAX_NAME_CHARS} characters"
        ));
    }
    let mut chars = name.chars();
    let first = chars.next().expect("name is not empty");
    if !first.is_ascii_alphanumeric() {
        return Err(format!(
            "the Computer MCP server name {name:?} must start with a letter or digit"
        ));
    }
    if !chars
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.'))
    {
        return Err(format!(
            "the Computer MCP server name {name:?} may contain only letters, digits, '-', '_', and '.'"
        ));
    }
    Ok(())
}

/// Validates one server entry, naming the server but never echoing its env
/// values.
pub fn validate_server(name: &str, config: &ServerConfig) -> Result<(), String> {
    validate_server_name(name)?;
    if config.command.trim().is_empty() {
        return Err(format!("the Computer MCP server {name:?} needs a command"));
    }
    if config
        .command
        .chars()
        .any(|character| matches!(character, '\0' | '\r' | '\n' | '"'))
        || config.command.len() > MAX_COMMAND_BYTES
    {
        return Err(format!(
            "the Computer MCP server {name:?} has an unusable command"
        ));
    }
    if config.args.len() > MAX_ARGS {
        return Err(format!(
            "the Computer MCP server {name:?} lists more than {MAX_ARGS} arguments"
        ));
    }
    let mut args_bytes = 0_usize;
    for arg in &config.args {
        if arg
            .chars()
            .any(|character| matches!(character, '\0' | '\r' | '\n'))
        {
            return Err(format!(
                "the Computer MCP server {name:?} has an argument that is not usable"
            ));
        }
        args_bytes = args_bytes.saturating_add(arg.len()).saturating_add(1);
        if args_bytes > MAX_ARGS_BYTES {
            return Err(format!(
                "the Computer MCP server {name:?} has more than {} KiB of arguments",
                MAX_ARGS_BYTES / 1024
            ));
        }
    }
    if config.env.len() > MAX_ENV {
        return Err(format!(
            "the Computer MCP server {name:?} lists more than {MAX_ENV} environment entries"
        ));
    }
    let mut env_bytes = 0_usize;
    for (key, value) in &config.env {
        if !valid_env_name(key) {
            return Err(format!(
                "the Computer MCP server {name:?} has an invalid environment variable name {key:?}"
            ));
        }
        if value.contains('\0') {
            return Err(format!(
                "the Computer MCP server {name:?} has an environment value that is not usable for {key:?}"
            ));
        }
        env_bytes = env_bytes
            .saturating_add(key.len())
            .saturating_add(value.len())
            .saturating_add(2);
        if env_bytes > MAX_ENV_BYTES {
            return Err(format!(
                "the Computer MCP server {name:?} has more than {} KiB of environment entries",
                MAX_ENV_BYTES / 1024
            ));
        }
    }
    if let Some(cwd) = &config.cwd
        && (cwd.trim().is_empty() || cwd.contains('\0'))
    {
        return Err(format!(
            "the Computer MCP server {name:?} has an unusable working directory"
        ));
    }
    if let Some(seconds) = config.idle_timeout_secs
        && !(MIN_IDLE_TIMEOUT_SECS..=MAX_IDLE_TIMEOUT_SECS).contains(&seconds)
    {
        return Err(format!(
            "the Computer MCP server {name:?} must set idle_timeout_secs between {MIN_IDLE_TIMEOUT_SECS} and {MAX_IDLE_TIMEOUT_SECS}"
        ));
    }
    if let Some(seconds) = config.startup_timeout_secs
        && !(1..=MAX_STARTUP_TIMEOUT_SECS).contains(&seconds)
    {
        return Err(format!(
            "the Computer MCP server {name:?} must set startup_timeout_secs between 1 and {MAX_STARTUP_TIMEOUT_SECS}"
        ));
    }
    if let Some(seconds) = config.call_timeout_secs
        && !(1..=MAX_CALL_TIMEOUT_SECS).contains(&seconds)
    {
        return Err(format!(
            "the Computer MCP server {name:?} must set call_timeout_secs between 1 and {MAX_CALL_TIMEOUT_SECS}"
        ));
    }
    Ok(())
}

fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|character| character.is_ascii_alphanumeric() || character == '_')
        && name.len() <= 128
}

/// Validates a whole configuration.
pub fn validate_config(config: &McpConfig) -> Result<(), String> {
    if config.servers.len() > MAX_SERVERS {
        return Err(format!(
            "mcp.json configures more than {MAX_SERVERS} MCP servers"
        ));
    }
    for (name, server) in &config.servers {
        validate_server(name, server)?;
    }
    Ok(())
}

/// Converts one owner-editable server table into the local configuration model
/// and validates it with the same limits a saved `mcp.json` obeys.
///
/// The Space command layer runs this before a Set frame leaves the Space, so
/// an oversized table never reaches a Computer's channel; the daemon runs the
/// same check before it saves.
pub fn config_from_servers(servers: &[ComputerMcpServerConfig]) -> Result<McpConfig, String> {
    if servers.len() > MAX_SERVERS {
        return Err(format!(
            "the Computer MCP configuration lists more than {MAX_SERVERS} servers"
        ));
    }
    let mut config = McpConfig::default();
    for server in servers {
        if config.servers.contains_key(&server.name) {
            return Err(format!(
                "the Computer MCP server {:?} is listed more than once",
                server.name
            ));
        }
        config
            .servers
            .insert(server.name.clone(), ServerConfig::from_wire(server));
    }
    validate_config(&config)?;
    // The saved file omits the timeout overrides (they live in the sidecar);
    // it must still fit the same byte bound an owner-edited file has.
    let mut persisted = config.clone();
    for server in persisted.servers.values_mut() {
        server.startup_timeout_secs = None;
        server.call_timeout_secs = None;
    }
    let bytes = serde_json::to_vec_pretty(&persisted)
        .map_err(|error| format!("cannot encode the Computer MCP configuration: {error}"))?;
    if bytes.len().saturating_add(1) > MAX_CONFIG_BYTES {
        return Err(format!(
            "the Computer MCP configuration would be larger than {MAX_CONFIG_BYTES} bytes"
        ));
    }
    Ok(config)
}

/// Returns the owner-editable configuration for one loaded server table.
#[cfg(test)]
#[must_use]
pub(super) fn config_entries(config: &McpConfig) -> Vec<ComputerMcpServerConfig> {
    config
        .servers
        .iter()
        .map(|(name, server)| server.to_wire(name))
        .collect()
}

/// Reads one owner-private configuration file, bounded by [`MAX_CONFIG_BYTES`].
#[allow(unsafe_code)]
fn read_config_file(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    };
    if metadata.file_type().is_symlink() {
        return Err(format!(
            "{} must be a regular file, not a symbolic link",
            path.display()
        ));
    }
    if !metadata.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    #[cfg(unix)]
    {
        // SAFETY: `geteuid` takes no arguments, reads only this process's
        // effective user id, and cannot fail or touch memory.
        let euid = unsafe { libc::geteuid() };
        check_config_owner(path, &metadata, euid)?;
        check_config_mode(path, &metadata)?;
    }
    if metadata.len() > MAX_CONFIG_BYTES as u64 {
        return Err(format!(
            "{} is larger than {MAX_CONFIG_BYTES} bytes",
            path.display()
        ));
    }
    #[cfg(unix)]
    let bytes = {
        use std::io::Read as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        // O_NOFOLLOW closes the swap between the path checks above and the
        // read; ownership, mode, and size are checked again on the opened
        // descriptor, and the read itself is bounded.
        let mut file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
                return Err(format!(
                    "{} must be a regular file, not a symbolic link",
                    path.display()
                ));
            }
            Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
        };
        let opened = file
            .metadata()
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if !opened.is_file() {
            return Err(format!("{} is not a regular file", path.display()));
        }
        // SAFETY: `geteuid` takes no arguments, reads only this process's
        // effective user id, and cannot fail or touch memory.
        let euid = unsafe { libc::geteuid() };
        check_config_owner(path, &opened, euid)?;
        check_config_mode(path, &opened)?;
        if opened.len() > MAX_CONFIG_BYTES as u64 {
            return Err(format!(
                "{} is larger than {MAX_CONFIG_BYTES} bytes",
                path.display()
            ));
        }
        let mut bytes = Vec::new();
        (&mut file)
            .take(MAX_CONFIG_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if bytes.len() > MAX_CONFIG_BYTES {
            return Err(format!(
                "{} is larger than {MAX_CONFIG_BYTES} bytes",
                path.display()
            ));
        }
        bytes
    };
    #[cfg(not(unix))]
    let bytes =
        std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    Ok(Some(bytes))
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TimeoutStore {
    #[serde(default)]
    servers: BTreeMap<String, TimeoutEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TimeoutEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    startup_timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    call_timeout_secs: Option<u64>,
}

fn load_timeouts(directory: &Path) -> Result<TimeoutStore, String> {
    let path = timeouts_path(directory);
    let Some(bytes) = read_config_file(&path)? else {
        return Ok(TimeoutStore::default());
    };
    let store: TimeoutStore = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "{} is not valid Computer MCP timeout configuration: {error}",
            path.display()
        )
    })?;
    for (name, entry) in &store.servers {
        validate_server_name(name)?;
        if let Some(seconds) = entry.startup_timeout_secs
            && !(1..=MAX_STARTUP_TIMEOUT_SECS).contains(&seconds)
        {
            return Err(format!(
                "mcp-timeouts.json entry {name:?} must set startup_timeout_secs between 1 and {MAX_STARTUP_TIMEOUT_SECS}"
            ));
        }
        if let Some(seconds) = entry.call_timeout_secs
            && !(1..=MAX_CALL_TIMEOUT_SECS).contains(&seconds)
        {
            return Err(format!(
                "mcp-timeouts.json entry {name:?} must set call_timeout_secs between 1 and {MAX_CALL_TIMEOUT_SECS}"
            ));
        }
    }
    Ok(store)
}

/// Reads and validates `<directory>/mcp.json` plus any timeout sidecar.
///
/// A missing file is an empty configuration. A symbolic link, a file larger
/// than [`MAX_CONFIG_BYTES`], a file readable or writable by another user on
/// Unix, or any schema violation fails closed with a readable reason.
pub fn load_config(directory: &Path) -> Result<McpConfig, String> {
    let path = config_path(directory);
    let Some(bytes) = read_config_file(&path)? else {
        return Ok(McpConfig::default());
    };
    let mut config: McpConfig = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "{} is not valid Computer MCP configuration: {error}",
            path.display()
        )
    })?;
    // When both forms name a timeout, the sidecar entry wins for that field;
    // an inline hand-edited value is read only when the sidecar has no entry
    // for it, and the next save migrates inline values into the sidecar.
    for (name, entry) in load_timeouts(directory)?.servers {
        if let Some(server) = config.servers.get_mut(&name) {
            if entry.startup_timeout_secs.is_some() {
                server.startup_timeout_secs = entry.startup_timeout_secs;
            }
            if entry.call_timeout_secs.is_some() {
                server.call_timeout_secs = entry.call_timeout_secs;
            }
        }
    }
    validate_config(&config)?;
    Ok(config)
}

/// Checks that a configuration path may be replaced: it must not be a symbolic
/// link, and an existing regular file must belong to this user.
#[allow(unsafe_code)]
fn check_private_target(path: &Path) -> Result<(), String> {
    if let Ok(metadata) = std::fs::symlink_metadata(path) {
        if metadata.file_type().is_symlink() {
            return Err(format!(
                "{} must be a regular file, not a symbolic link",
                path.display()
            ));
        }
        #[cfg(unix)]
        if metadata.is_file() {
            // SAFETY: `geteuid` takes no arguments, reads only this process's
            // effective user id, and cannot fail or touch memory.
            let euid = unsafe { libc::geteuid() };
            check_config_owner(path, &metadata, euid)?;
        }
    }
    Ok(())
}

/// Writes one owner-private file to a temporary path in its directory and
/// returns it for a later atomic rename. Nothing at `path` changes yet.
#[allow(unsafe_code)]
fn prepare_private_file(path: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile, String> {
    check_private_target(path)?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    use std::io::Write as _;
    temp.write_all(bytes)
        .and_then(|()| temp.write_all(b"\n"))
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("cannot protect {}: {error}", path.display()))?;
    }
    Ok(temp)
}

/// Copies an existing regular file into an owner-private rollback file.
///
/// The live file is never moved away: a crash leaves either the previous
/// `mcp.json` or the fully written new one in place.
#[allow(unsafe_code)]
fn backup_existing_private_file(path: &Path) -> Result<Option<tempfile::NamedTempFile>, String> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot inspect {}: {error}", path.display())),
    };
    if !metadata.is_file() {
        return Ok(None);
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut source = std::fs::File::open(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut backup = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| format!("cannot write rollback for {}: {error}", path.display()))?;
    std::io::copy(&mut source, backup.as_file_mut())
        .map_err(|error| format!("cannot copy {}: {error}", path.display()))?;
    backup
        .as_file()
        .sync_all()
        .map_err(|error| format!("cannot copy {}: {error}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(backup.path(), std::fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("cannot protect rollback of {}: {error}", path.display()))?;
    }
    Ok(Some(backup))
}

/// Puts the previous server table back after the sidecar commit failed.
fn restore_previous_mcp(
    path: &Path,
    backup: Option<tempfile::NamedTempFile>,
) -> Result<(), String> {
    match backup {
        Some(backup) => backup
            .persist(path)
            .map(|_| ())
            .map_err(|error| format!("cannot restore {}: {}", path.display(), error.error)),
        None => match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("cannot remove {}: {error}", path.display())),
        },
    }
}

#[allow(unsafe_code)]
fn remove_private_file_if_exists(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(format!(
                    "{} must be a regular file, not a symbolic link",
                    path.display()
                ));
            }
            if !metadata.is_file() {
                return Err(format!("{} is not a regular file", path.display()));
            }
            #[cfg(unix)]
            {
                // SAFETY: `geteuid` takes no arguments, reads only this
                // process's effective user id, and cannot fail or touch memory.
                let euid = unsafe { libc::geteuid() };
                check_config_owner(path, &metadata, euid)?;
            }
            std::fs::remove_file(path)
                .map_err(|error| format!("cannot remove {}: {error}", path.display()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("cannot inspect {}: {error}", path.display())),
    }
}

/// Replaces the validated Computer MCP configuration: the server table in
/// `<directory>/mcp.json` and the timeout overrides in its sidecar.
///
/// Per-server timeout overrides live in [`TIMEOUTS_FILE_NAME`] instead of
/// `mcp.json`, so an older daemon whose schema denies unknown fields can still
/// read the server list.
///
/// Both new files are fully written and synced as temporary files before either
/// live path changes, and the previous `mcp.json` is copied to a rollback file
/// rather than moved away. If the sidecar cannot be written, the previous
/// server table is restored and the error is reported. A process crash between
/// the two renames cannot lose the server table: it leaves the fully written
/// new `mcp.json` beside the previous sidecar, whose entries for missing
/// servers are ignored and whose absent entries use default timeouts; the next
/// save reconciles the sidecar.
pub fn save_config(directory: &Path, config: &McpConfig) -> Result<(), String> {
    validate_config(config)?;
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700));
    }
    let mut persisted = config.clone();
    for server in persisted.servers.values_mut() {
        server.startup_timeout_secs = None;
        server.call_timeout_secs = None;
    }
    let bytes = serde_json::to_vec_pretty(&persisted)
        .map_err(|error| format!("cannot encode mcp.json: {error}"))?;
    if bytes.len().saturating_add(1) > MAX_CONFIG_BYTES {
        return Err(format!(
            "the Computer MCP configuration would be larger than {MAX_CONFIG_BYTES} bytes"
        ));
    }
    let store = TimeoutStore {
        servers: config
            .servers
            .iter()
            .filter_map(|(name, server)| {
                let entry = TimeoutEntry {
                    startup_timeout_secs: server.startup_timeout_secs,
                    call_timeout_secs: server.call_timeout_secs,
                };
                (entry.startup_timeout_secs.is_some() || entry.call_timeout_secs.is_some())
                    .then_some((name.clone(), entry))
            })
            .collect(),
    };
    let mcp_path = config_path(directory);
    let timeouts = timeouts_path(directory);
    let timeout_bytes = if store.servers.is_empty() {
        None
    } else {
        let timeout_bytes = serde_json::to_vec_pretty(&store)
            .map_err(|error| format!("cannot encode {}: {error}", timeouts.display()))?;
        if timeout_bytes.len().saturating_add(1) > MAX_CONFIG_BYTES {
            return Err(format!(
                "{TIMEOUTS_FILE_NAME} would be larger than {MAX_CONFIG_BYTES} bytes"
            ));
        }
        Some(timeout_bytes)
    };
    let mcp_temp = prepare_private_file(&mcp_path, &bytes)?;
    let timeout_temp = match &timeout_bytes {
        Some(bytes) => Some(prepare_private_file(&timeouts, bytes)?),
        None => {
            check_private_target(&timeouts)?;
            None
        }
    };
    let backup = backup_existing_private_file(&mcp_path)?;
    mcp_temp
        .persist(&mcp_path)
        .map_err(|error| format!("cannot save {}: {}", mcp_path.display(), error.error))?;
    let sidecar = match timeout_temp {
        Some(temp) => temp
            .persist(&timeouts)
            .map(|_| ())
            .map_err(|error| format!("cannot save {}: {}", timeouts.display(), error.error)),
        None => remove_private_file_if_exists(&timeouts),
    };
    if let Err(error) = sidecar {
        return match restore_previous_mcp(&mcp_path, backup) {
            Ok(()) => Err(error),
            Err(restore) => Err(format!(
                "{error}; additionally the previous mcp.json could not be restored: {restore}"
            )),
        };
    }
    Ok(())
}

/// Adds one server entry to `<directory>/mcp.json`.
pub fn add_server(directory: &Path, name: &str, server: ServerConfig) -> Result<(), String> {
    validate_server(name, &server)?;
    let mut config = load_config(directory)?;
    if config.servers.contains_key(name) {
        return Err(format!(
            "the Computer MCP server {name:?} is already configured; remove it first"
        ));
    }
    if config.servers.len() >= MAX_SERVERS {
        return Err(format!(
            "mcp.json already configures {MAX_SERVERS} MCP servers"
        ));
    }
    config.servers.insert(name.to_owned(), server);
    save_config(directory, &config)
}

/// Removes one server entry from `<directory>/mcp.json`.
pub fn remove_server(directory: &Path, name: &str) -> Result<(), String> {
    let mut config = load_config(directory)?;
    if config.servers.remove(name).is_none() {
        return Err(format!(
            "no Computer MCP server named {name:?} is configured"
        ));
    }
    save_config(directory, &config)
}
