//! Computer-local MCP servers the machine's owner configured.
//!
//! A Computer MCP server runs as a child process of this Computer (or of the
//! Hosted Worker container that hosts the Computer), with the machine's own
//! trust boundary: a Local Computer runs it natively without the Space's
//! Seatbelt or bubblewrap process sandbox, and a Hosted Worker runs it inside
//! its container. It never receives a Space Vault credential: the only
//! environment a server gets is a small safe allowlist of the machine's own
//! system variables plus the environment the machine's owner wrote into
//! `<computer_home>/mcp.json`.
//!
//! The configuration file is the owner's local authority. Only the owner can
//! read or replace it over the owner-only channel (channel version 27): the
//! daemon on the machine validates the complete table, saves it atomically
//! with owner-private permissions, and hot-reloads the servers. The Space
//! never writes the file itself and never records its contents. Its schema is
//! deliberately closed (`deny_unknown_fields`) and its Unix mode must stay
//! private to the owner (`0600`), so a loose file or a Space-shaped credential
//! field is refused before any process starts. No Space Vault credential ever
//! travels to this host or into a server's environment.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::watch;

use crate::channel::{
    ComputerMcpServerConfig, McpContentBlock, McpServerInfo, McpServerState, McpToolInfo,
    McpToolResult, WirePicture,
};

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
/// The most tools one server may expose to the Model.
pub const MAX_TOOLS: usize = 128;
/// The longest tool description kept from a server.
pub const MAX_TOOL_DESCRIPTION_BYTES: usize = 4 * 1024;
/// The largest tool input schema kept from a server.
pub const MAX_INPUT_SCHEMA_BYTES: usize = 64 * 1024;
/// The most text one tool result carries back to the Space.
pub const MAX_RESULT_TEXT_BYTES: usize = 256 * 1024;
/// Static note replacing any server text or error that exceeds the result
/// limit. It never carries a server-supplied prefix, because the Space scrubs
/// Vault values only after this Computer answers.
const MCP_OMITTED_TEXT: &str =
    "[the MCP server's answer was omitted: it exceeded the Computer MCP result limit]";
/// Static note for an oversized configuration error (which never includes
/// the server's text).
const MCP_CONFIG_ERROR_OMITTED: &str =
    "this Computer's mcp.json is not usable: the error text exceeded the Computer MCP result limit";
/// The most inline images one tool result carries back to the Space.
pub const MAX_RESULT_IMAGES: usize = 4;
/// The largest single JSON-RPC line this client accepts from a server.
pub const MAX_RPC_LINE_BYTES: usize = 32 * 1024 * 1024;
/// The largest decoded image data this client accepts from a server.
const MAX_IMAGE_DATA_BYTES: usize = 16 * 1024 * 1024;
/// The most recent server stderr bytes kept for diagnostics.
const MAX_STDERR_BYTES: usize = 8 * 1024;
/// The largest pixel edge this client will decode from a server image before
/// shrinking it to the shared JPEG picture bounds.
const MAX_SOURCE_IMAGE_EDGE: u32 = 8_192;
/// How long a server may take to start and finish its handshake by default.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(DEFAULT_STARTUP_TIMEOUT_SECS);
/// How long one Computer MCP tool call may take by default.
pub const MCP_CALL_TIMEOUT: Duration = Duration::from_secs(DEFAULT_CALL_TIMEOUT_SECS);
/// The longest call window any server configuration may ask for.
pub const MAX_MCP_CALL_TIMEOUT: Duration = Duration::from_secs(MAX_CALL_TIMEOUT_SECS);
/// How long a cancelled or timed-out call waits for the server to settle its
/// pending request before the connection is treated as unusable.
const CANCEL_GRACE: Duration = Duration::from_secs(3);
/// How long the idle reaper waits between checks.
const REAP_INTERVAL: Duration = Duration::from_secs(10);
/// The MCP protocol revision this client offers in its handshake.
pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
/// The MCP protocol revisions this client accepts from a server's handshake.
///
/// The client offers [`MCP_PROTOCOL_VERSION`]; a server may answer with an
/// older revision of the compatibility window or with a newer one it supports.
/// The window matches the Space's own MCP clients and also accepts the older
/// `2024-11-05` revision that older stdio servers still negotiate.
pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 4] =
    ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

/// The environment variable names a server inherits from this machine.
///
/// Everything else in the daemon's own environment — including Space tokens,
/// Vault values, and the Space's injected shell environment — is withheld.
const SAFE_ENV_KEYS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "PATHEXT",
    "SystemRoot",
    "SystemDrive",
    "COMSPEC",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "USERNAME",
    "HOMEDRIVE",
    "HOMEPATH",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "WINDIR",
    "NUMBER_OF_PROCESSORS",
    "OS",
    // Linux desktop session and XDG directories so GUI automation sees the
    // owner's display and caches when the daemon runs under a minimal service
    // environment.
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_SESSION_TYPE",
    "XDG_CURRENT_DESKTOP",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    // Windows machine-wide directories and architecture.
    "ProgramData",
    "CommonProgramFiles",
    "CommonProgramFiles(x86)",
    "PROCESSOR_ARCHITECTURE",
    "PUBLIC",
    // Proxy and TLS variables, inherited only when the owner already set them.
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "NODE_EXTRA_CA_CERTS",
];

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
fn check_config_owner(path: &Path, metadata: &std::fs::Metadata, euid: u32) -> Result<(), String> {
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

/// Returns the owner-editable configuration for one server table.
#[must_use]
fn wire_entries(slots: &BTreeMap<String, Arc<ServerSlot>>) -> Vec<ComputerMcpServerConfig> {
    slots
        .iter()
        .map(|(name, slot)| slot.config.to_wire(name))
        .collect()
}

/// Returns the owner-editable configuration for one loaded server table.
#[cfg(test)]
#[must_use]
fn config_entries(config: &McpConfig) -> Vec<ComputerMcpServerConfig> {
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

/// One configured Computer MCP server's runtime state.
enum RuntimeState {
    /// Not started yet, or stopped after idle timeout.
    Idle,
    /// A live child process and its JSON-RPC streams.
    Running(Box<RunningServer>),
}

struct RunningServer {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    /// Bytes already read from stdout that belong to an incomplete line.
    ///
    /// Keeping them across a cancelled read makes line framing cancel-safe:
    /// a timeout may drop a pending read without losing half a frame.
    pending: Vec<u8>,
    next_id: u64,
    last_used: Instant,
    idle_timeout: Duration,
    startup_timeout: Duration,
    /// One deadline for the whole startup phase: initialize plus every
    /// `tools/list` page. Pages share this budget instead of resetting it.
    startup_deadline: Instant,
    call_timeout: Duration,
    /// The last bytes this server wrote to stderr, bounded and redacted.
    stderr: Arc<Mutex<String>>,
    /// Requests this client cancelled recently. MCP forbids a response to a
    /// cancelled request, but a server may still race one out; a late frame
    /// for such an id is dropped instead of proving the stream out of order.
    cancelled: VecDeque<u64>,
}

/// Kills one server's process group from synchronous code (a dropped request
/// or host).
struct ProcessControl {
    pid: AtomicU32,
    dirty: AtomicBool,
    #[cfg(windows)]
    job: Mutex<Option<neha_sandbox::win32::JobObject>>,
}

impl ProcessControl {
    fn new(pid: u32) -> Self {
        Self {
            pid: AtomicU32::new(pid),
            dirty: AtomicBool::new(false),
            #[cfg(windows)]
            job: Mutex::new(None),
        }
    }

    #[cfg(unix)]
    #[allow(unsafe_code)]
    fn kill_sync(&self) {
        let pid = self.pid.swap(0, Ordering::SeqCst);
        if pid != 0 {
            // SAFETY: `pid` is the process group id of the child this client
            // spawned with `process_group(0)` and has not yet reaped; the
            // group id is still owned by that unreaped leader, so signalling
            // the negative id reaches the child and every descendant in it.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        self.dirty.store(true, Ordering::SeqCst);
    }

    #[cfg(windows)]
    fn kill_sync(&self) {
        let job = self
            .job
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(job) = job {
            job.terminate();
            job.close();
        }
        self.pid.store(0, Ordering::SeqCst);
        self.dirty.store(true, Ordering::SeqCst);
    }

    /// Drops this handle after the child was already reaped with `try_wait`.
    ///
    /// Once a process-group leader is reaped its group id may be reused by an
    /// unrelated process, so this never signals the old id; only the local
    /// bookkeeping and Windows job handle are released.
    fn forget_sync(&self) {
        self.pid.store(0, Ordering::SeqCst);
        self.dirty.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        {
            let job = self
                .job
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take();
            if let Some(job) = job {
                job.close();
            }
        }
    }
}

/// One configured server's slot.
struct ServerSlot {
    /// Identifies this slot's process control, so retiring a changed server
    /// can never touch a replacement slot that reuses its name.
    id: u64,
    config: ServerConfig,
    /// Whether a configuration replacement removed or changed this slot.
    ///
    /// A request that already took this slot's handle checks it before
    /// starting or using a process, so a removed server cannot be revived
    /// after the owner's save.
    retired: AtomicBool,
    runtime: AsyncMutex<RuntimeState>,
    control: Mutex<Option<Arc<ProcessControl>>>,
    running: AtomicBool,
    failed: AtomicBool,
    /// `u32::MAX` means the tool count is not known yet.
    tool_count: AtomicU32,
    /// The last successfully listed tools. Keeping them lets a later Run's
    /// discovery reuse the list without starting an idle-stopped server
    /// (such as a cold `npx`) again; only a real `tools/call` starts it.
    tools: Mutex<Option<Vec<McpToolInfo>>>,
}

fn new_slot(id: u64, config: ServerConfig) -> Arc<ServerSlot> {
    Arc::new(ServerSlot {
        id,
        config,
        retired: AtomicBool::new(false),
        runtime: AsyncMutex::new(RuntimeState::Idle),
        control: Mutex::new(None),
        running: AtomicBool::new(false),
        failed: AtomicBool::new(false),
        tool_count: AtomicU32::new(u32::MAX),
        tools: Mutex::new(None),
    })
}

/// A cancellation token for one in-flight request.
struct CancelToken {
    sender: watch::Sender<bool>,
    cancelled: AtomicBool,
    /// The request this token belongs to, when it is a request token rather
    /// than the host-wide shutdown token. Test hooks match on this so only
    /// the installed request can pause.
    request_id: Option<u64>,
}

impl CancelToken {
    fn new() -> Self {
        let (sender, _) = watch::channel(false);
        Self {
            sender,
            cancelled: AtomicBool::new(false),
            request_id: None,
        }
    }

    fn for_request(request_id: u64) -> Self {
        let mut token = Self::new();
        token.request_id = Some(request_id);
        token
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let _ = self.sender.send(true);
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let mut receiver = self.sender.subscribe();
        if *receiver.borrow() {
            return;
        }
        while receiver.changed().await.is_ok() {
            if *receiver.borrow() {
                return;
            }
        }
    }
}

struct HostInner {
    directory: PathBuf,
    /// The default server working directory when a server names no `cwd`.
    /// Never the configuration directory itself, which holds the machine's
    /// pairing credentials.
    default_cwd: PathBuf,
    /// The current server table and the refusal of the last load or save.
    ///
    /// The owner may replace the table at any time over the owner-only
    /// channel, so every reader takes this lock briefly and releases it before
    /// awaiting a server process.
    config: Mutex<ConfigState>,
    /// Request registration and early cancellation share one lock: `cancel`
    /// and `begin_request` are linearized so a cancellation that arrives
    /// while a request is being registered can never fall between them.
    requests: Mutex<Requests>,
    /// Cancelled once by `shutdown`; every RPC read and write selects on it,
    /// so a blocked frame write or line read stops with the host.
    shutdown_token: CancelToken,
    /// Live server process controls by slot id, so a replacement slot that
    /// reuses a retired server's name never shares its control entry.
    controls: Mutex<HashMap<u64, Arc<ProcessControl>>>,
    shutdown: AtomicBool,
    next_slot_id: AtomicU64,
}

struct ConfigState {
    config_error: Option<String>,
    slots: BTreeMap<String, Arc<ServerSlot>>,
}

#[derive(Default)]
struct Requests {
    active: HashMap<u64, Arc<CancelToken>>,
    early: VecDeque<u64>,
}

/// Deterministic test rendezvous points for the cancellation windows.
///
/// Each hook is installed once, reached once, and taken by the first call,
/// so only the test that installs it can block there.
#[cfg(test)]
type BeginPause = (Arc<std::sync::Barrier>, Arc<std::sync::Barrier>);
#[cfg(test)]
type BarrierPause = (Arc<tokio::sync::Barrier>, Arc<tokio::sync::Barrier>);
#[cfg(test)]
type AfterBeginPause = (u64, Arc<tokio::sync::Barrier>, Arc<tokio::sync::Barrier>);
#[cfg(test)]
static BEGIN_REQUEST_PAUSE: Mutex<Option<(u64, BeginPause)>> = Mutex::new(None);
#[cfg(test)]
static AFTER_BEGIN_PAUSE: Mutex<Option<AfterBeginPause>> = Mutex::new(None);
#[cfg(test)]
static WRITE_PAUSE: Mutex<Option<(u64, BarrierPause)>> = Mutex::new(None);
#[cfg(test)]
static CALL_WAIT_NOTIFY: Mutex<Option<(u64, tokio::sync::oneshot::Sender<()>)>> = Mutex::new(None);

#[cfg(test)]
#[cfg_attr(windows, allow(dead_code))]
fn pause_begin_request_for_test(request_id: u64) -> BeginPause {
    let pair = (
        Arc::new(std::sync::Barrier::new(2)),
        Arc::new(std::sync::Barrier::new(2)),
    );
    *BEGIN_REQUEST_PAUSE
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some((request_id, pair.clone()));
    pair
}

#[cfg(test)]
#[cfg_attr(windows, allow(dead_code))]
fn pause_call_after_begin_for_test(request_id: u64) -> BarrierPause {
    let pair = (
        Arc::new(tokio::sync::Barrier::new(2)),
        Arc::new(tokio::sync::Barrier::new(2)),
    );
    *AFTER_BEGIN_PAUSE
        .lock()
        .unwrap_or_else(|error| error.into_inner()) =
        Some((request_id, pair.0.clone(), pair.1.clone()));
    pair
}

#[cfg(test)]
#[cfg_attr(windows, allow(dead_code))]
fn pause_write_for_test(request_id: u64) -> BarrierPause {
    let pair = (
        Arc::new(tokio::sync::Barrier::new(2)),
        Arc::new(tokio::sync::Barrier::new(2)),
    );
    *WRITE_PAUSE
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some((request_id, pair.clone()));
    pair
}

#[cfg(test)]
#[cfg_attr(windows, allow(dead_code))]
fn notify_call_wait_for_test(request_id: u64) -> tokio::sync::oneshot::Receiver<()> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    *CALL_WAIT_NOTIFY
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some((request_id, sender));
    receiver
}

#[cfg(test)]
fn wait_begin_request_pause(request_id: u64) {
    let hook = {
        let mut slot = BEGIN_REQUEST_PAUSE
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if slot.as_ref().is_some_and(|(id, _)| *id == request_id) {
            slot.take().map(|(_, pair)| pair)
        } else {
            None
        }
    };
    if let Some((entered, release)) = hook {
        entered.wait();
        release.wait();
    }
}

#[cfg(test)]
async fn wait_after_begin_pause(request_id: u64) {
    let hook = {
        let mut slot = AFTER_BEGIN_PAUSE
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if slot.as_ref().is_some_and(|(id, _, _)| *id == request_id) {
            slot.take().map(|(_, entered, release)| (entered, release))
        } else {
            None
        }
    };
    if let Some((entered, release)) = hook {
        entered.wait().await;
        release.wait().await;
    }
}

#[cfg(test)]
async fn wait_write_pause(request_id: Option<u64>) {
    let Some(request_id) = request_id else {
        return;
    };
    let hook = {
        let mut slot = WRITE_PAUSE
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if slot.as_ref().is_some_and(|(id, _)| *id == request_id) {
            slot.take().map(|(_, pair)| pair)
        } else {
            None
        }
    };
    if let Some((entered, release)) = hook {
        entered.wait().await;
        release.wait().await;
    }
}

#[cfg(test)]
fn notify_call_waiting(request_id: u64) {
    let sender = {
        let mut slot = CALL_WAIT_NOTIFY
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if slot.as_ref().is_some_and(|(id, _)| *id == request_id) {
            slot.take().map(|(_, sender)| sender)
        } else {
            None
        }
    };
    if let Some(sender) = sender {
        let _ = sender.send(());
    }
}

impl Drop for HostInner {
    fn drop(&mut self) {
        let controls: Vec<Arc<ProcessControl>> = self
            .controls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .cloned()
            .collect();
        for control in controls {
            control.kill_sync();
        }
    }
}

/// The Computer-local MCP host of one daemon connection or CLI test.
#[derive(Clone)]
pub struct McpHost {
    inner: Arc<HostInner>,
}

/// Failure of one JSON-RPC exchange.
enum RpcFailure {
    Cancelled { keep: bool },
    Timeout { keep: bool },
    Server(String),
    Protocol(String),
    Transport(String),
}

impl RpcFailure {
    fn into_message(self) -> String {
        match self {
            Self::Cancelled { .. } => "the MCP call was cancelled".to_owned(),
            Self::Timeout { .. } => "the MCP server did not answer in time".to_owned(),
            Self::Server(message) | Self::Protocol(message) | Self::Transport(message) => message,
        }
    }

    /// Whether the server's line framing can no longer be trusted, so its
    /// process must be stopped before another request runs.
    fn kills_server(&self) -> bool {
        !matches!(
            self,
            Self::Server(_) | Self::Cancelled { keep: true } | Self::Timeout { keep: true }
        )
    }
}

impl McpHost {
    /// Opens the host for one Computer configuration directory.
    ///
    /// An invalid `mcp.json` does not stop the daemon: the host keeps the
    /// readable reason and refuses Computer MCP requests until the file is
    /// fixed, while every other Computer tool keeps working.
    #[must_use]
    pub fn open(directory: impl Into<PathBuf>) -> Self {
        Self::open_with_default_cwd(directory, None)
    }

    /// Opens the host for one Computer configuration directory with an
    /// explicit default server working directory (the daemon's Workspace).
    #[must_use]
    pub fn open_with_default_cwd(
        directory: impl Into<PathBuf>,
        workspace: Option<PathBuf>,
    ) -> Self {
        let directory = directory.into();
        let default_cwd = default_server_cwd(&directory, workspace);
        match load_config(&directory) {
            Ok(config) => Self::from_config_inner(directory, default_cwd, config),
            Err(error) => Self::unusable(directory, default_cwd, error),
        }
    }

    /// Opens the host from an already validated configuration.
    #[must_use]
    pub fn from_config(directory: impl Into<PathBuf>, config: McpConfig) -> Self {
        let directory = directory.into();
        let default_cwd = default_server_cwd(&directory, None);
        Self::from_config_inner(directory, default_cwd, config)
    }

    /// A host whose configuration directory could not be determined.
    ///
    /// It refuses every Computer MCP request with the given reason and never
    /// falls back to a Bot-writable Workspace path.
    #[must_use]
    pub fn unavailable(reason: impl Into<String>) -> Self {
        let directory = PathBuf::new();
        Self::unusable(directory.clone(), std::env::temp_dir(), reason.into())
    }

    fn from_config_inner(directory: PathBuf, default_cwd: PathBuf, config: McpConfig) -> Self {
        let mut next_slot_id = 0_u64;
        let slots = config
            .servers
            .into_iter()
            .map(|(name, server)| {
                let id = next_slot_id;
                next_slot_id += 1;
                (name, new_slot(id, server))
            })
            .collect();
        Self {
            inner: Arc::new(HostInner {
                directory,
                default_cwd,
                config: Mutex::new(ConfigState {
                    config_error: None,
                    slots,
                }),
                requests: Mutex::new(Requests::default()),
                shutdown_token: CancelToken::new(),
                controls: Mutex::new(HashMap::new()),
                shutdown: AtomicBool::new(false),
                next_slot_id: AtomicU64::new(next_slot_id),
            }),
        }
    }

    fn unusable(directory: PathBuf, default_cwd: PathBuf, error: String) -> Self {
        Self {
            inner: Arc::new(HostInner {
                directory,
                default_cwd,
                config: Mutex::new(ConfigState {
                    config_error: Some(error),
                    slots: BTreeMap::new(),
                }),
                requests: Mutex::new(Requests::default()),
                shutdown_token: CancelToken::new(),
                controls: Mutex::new(HashMap::new()),
                shutdown: AtomicBool::new(false),
                next_slot_id: AtomicU64::new(0),
            }),
        }
    }

    /// The directory whose `mcp.json` this host reads.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.inner.directory
    }

    /// Why `mcp.json` was refused, when it was.
    #[must_use]
    pub fn config_error(&self) -> Option<String> {
        self.inner
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .config_error
            .clone()
    }

    /// The configured servers and their current state.
    ///
    /// Carries only names, state, and known tool counts: never a command,
    /// argument, working directory, or environment value.
    #[must_use]
    pub fn servers(&self) -> Vec<McpServerInfo> {
        let slots = self
            .inner
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .slots
            .clone();
        slots
            .iter()
            .map(|(name, slot)| {
                let state = if slot.running.load(Ordering::SeqCst) {
                    McpServerState::Running
                } else if slot.failed.load(Ordering::SeqCst) {
                    McpServerState::Failed
                } else {
                    McpServerState::Idle
                };
                let count = slot.tool_count.load(Ordering::SeqCst);
                McpServerInfo {
                    name: name.clone(),
                    state,
                    tool_count: (count != u32::MAX).then_some(count),
                }
            })
            .collect()
    }

    /// Returns the complete owner-editable configuration this host serves.
    ///
    /// # Errors
    ///
    /// Returns the readable configuration refusal when the last load failed,
    /// so Settings can show why instead of an empty server table.
    pub fn config_entries(&self) -> Result<Vec<ComputerMcpServerConfig>, String> {
        let config = self
            .inner
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(error) = &config.config_error {
            return Err(error.clone());
        }
        Ok(wire_entries(&config.slots))
    }

    /// Replaces the owner's Computer MCP servers, saves them atomically, and
    /// hot-reloads the running servers.
    ///
    /// A validation or save failure leaves the current table, its running
    /// processes, and any configuration error untouched. On success an
    /// unchanged server keeps its live process and cached tools; a removed or
    /// changed server is retired and its process group stopped; a new or
    /// changed entry starts idle on its first request.
    ///
    /// # Errors
    ///
    /// Returns a readable reason when the table fails validation, when this
    /// host has no writable configuration directory, when the host is shutting
    /// down, or when the atomic save fails.
    pub async fn replace_config(
        &self,
        servers: &[ComputerMcpServerConfig],
    ) -> Result<Vec<ComputerMcpServerConfig>, String> {
        if self.inner.shutdown.load(Ordering::SeqCst) {
            return Err("this Computer is shutting down".to_owned());
        }
        if self.inner.directory.as_os_str().is_empty() {
            return Err(
                "this Computer has no configuration directory to store its MCP servers".to_owned(),
            );
        }
        let config = config_from_servers(servers)?;
        save_config(&self.inner.directory, &config)?;
        let retired = self.install_config(config);
        for slot in retired {
            retire_slot(&self.inner, &slot).await;
        }
        self.config_entries()
    }

    /// Swaps one validated server table into the host, returning the slots it
    /// retired so the caller can stop their processes.
    fn install_config(&self, config: McpConfig) -> Vec<Arc<ServerSlot>> {
        let mut state = self
            .inner
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut previous = std::mem::take(&mut state.slots);
        let mut next = BTreeMap::new();
        let mut retired = Vec::new();
        for (name, server) in config.servers {
            match previous.remove(&name) {
                Some(existing) if existing.config == server => {
                    next.insert(name, existing);
                }
                Some(existing) => {
                    existing.retired.store(true, Ordering::SeqCst);
                    retired.push(existing);
                    let id = self.inner.next_slot_id.fetch_add(1, Ordering::SeqCst);
                    next.insert(name, new_slot(id, server));
                }
                None => {
                    let id = self.inner.next_slot_id.fetch_add(1, Ordering::SeqCst);
                    next.insert(name, new_slot(id, server));
                }
            }
        }
        for (_, slot) in previous {
            slot.retired.store(true, Ordering::SeqCst);
            retired.push(slot);
        }
        state.slots = next;
        state.config_error = None;
        retired
    }

    /// A stable snapshot of the current slots, taken under the configuration
    /// lock and released before any process is awaited.
    fn slot_snapshot(&self) -> Vec<Arc<ServerSlot>> {
        self.inner
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .slots
            .values()
            .cloned()
            .collect()
    }

    /// Requests cancellation of one in-flight tool call or list request.
    pub fn cancel(&self, request_id: u64) {
        let mut requests = self
            .inner
            .requests
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(token) = requests.active.get(&request_id).cloned() {
            drop(requests);
            token.cancel();
            return;
        }
        if !requests.early.contains(&request_id) {
            if requests.early.len() >= 64 {
                requests.early.pop_front();
            }
            requests.early.push_back(request_id);
        }
    }

    /// Lists the tools of one configured server, starting it lazily.
    ///
    /// # Errors
    ///
    /// Returns a readable failure when the configuration is unusable, the
    /// server is unknown, cannot start, or does not answer.
    pub async fn list_tools(&self, server: &str) -> Result<Vec<McpToolInfo>, String> {
        self.list_tools_inner(None, server).await
    }

    /// Lists one configured server's tools for one cancellable request.
    ///
    /// A Space request carries its channel id so `Cancel` stops a queued call
    /// or a `tools/list` the server has not finished.
    pub async fn list_tools_request(
        &self,
        request_id: u64,
        server: &str,
    ) -> Result<Vec<McpToolInfo>, String> {
        self.list_tools_inner(Some(request_id), server).await
    }

    async fn list_tools_inner(
        &self,
        request_id: Option<u64>,
        server: &str,
    ) -> Result<Vec<McpToolInfo>, String> {
        self.ready()?;
        let slot = self.slot(server)?;
        if slot.retired.load(Ordering::SeqCst) {
            return Err(format!(
                "the Computer MCP server {server:?} is no longer configured"
            ));
        }
        let token = match request_id {
            Some(id) => Some(self.begin_request(id)?),
            None => None,
        };
        let mut guard = CallGuard {
            host: self,
            request_id,
            slot: Arc::clone(&slot),
            armed: false,
        };
        if token.as_ref().is_some_and(|token| token.is_cancelled()) {
            return Err("the MCP call was cancelled".to_owned());
        }
        // A cached list serves later discovery without starting a cold server.
        if let Some(tools) = slot
            .tools
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
        {
            return Ok(tools);
        }
        let result = {
            let mut state = {
                let lock = slot.runtime.lock();
                tokio::pin!(lock);
                tokio::select! {
                    biased;
                    _ = wait_stopped(token.as_deref(), &self.inner.shutdown_token) => {
                        return Err(stop_message(token.as_deref(), &self.inner.shutdown_token));
                    }
                    state = &mut lock => state,
                }
            };
            self.ready()?;
            if token.as_ref().is_some_and(|token| token.is_cancelled()) {
                return Err("the MCP call was cancelled".to_owned());
            }
            // The runtime lock is held, so no other request is in flight on
            // this server; from here on a dropped caller may stop the process
            // group. Cancellation while waiting for the lock above never arms.
            guard.armed = true;
            let started = match self
                .ensure_running(server, &slot, &mut state, token.as_deref())
                .await
            {
                Ok(started) => started,
                Err(error) => {
                    guard.armed = false;
                    return Err(error);
                }
            };
            if !started && let RuntimeState::Running(running) = &mut *state {
                // Reusing a live server for a new discovery gets a fresh
                // startup window; a freshly started one keeps the deadline
                // shared with initialize.
                running.startup_deadline = Instant::now() + running.startup_timeout;
            }
            let listed = match &mut *state {
                RuntimeState::Running(running) => {
                    list_pages(running, token.as_deref(), &self.inner.shutdown_token).await
                }
                RuntimeState::Idle => Err(RpcFailure::Transport(
                    "the MCP server did not start".to_owned(),
                )),
            };
            match listed {
                Ok(tools) => {
                    guard.armed = false;
                    if let RuntimeState::Running(running) = &mut *state {
                        running.last_used = Instant::now();
                    }
                    slot.failed.store(false, Ordering::SeqCst);
                    slot.tool_count.store(
                        u32::try_from(tools.len()).unwrap_or(u32::MAX),
                        Ordering::SeqCst,
                    );
                    *slot.tools.lock().unwrap_or_else(|error| error.into_inner()) =
                        Some(tools.clone());
                    Ok(tools)
                }
                Err(failure) => {
                    guard.armed = false;
                    let kills = failure.kills_server();
                    let cancelled = matches!(&failure, RpcFailure::Cancelled { .. });
                    let tail = stderr_tail_after_drain(&state).await;
                    let message =
                        attach_stderr(&slot.config, failure.into_message(), tail.as_deref());
                    *slot.tools.lock().unwrap_or_else(|error| error.into_inner()) = None;
                    if kills {
                        stop_running(&self.inner, &slot, state).await;
                        slot.tool_count.store(u32::MAX, Ordering::SeqCst);
                        if !cancelled {
                            slot.failed.store(true, Ordering::SeqCst);
                        }
                    }
                    Err(message)
                }
            }
        };
        guard.armed = false;
        result
    }

    /// Calls one tool of a configured server, starting it lazily.
    ///
    /// # Errors
    ///
    /// Returns a readable failure when the configuration is unusable, the
    /// server is unknown, cannot start, is cancelled, or does not answer.
    pub async fn call(
        &self,
        request_id: u64,
        server: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<McpToolResult, String> {
        self.ready()?;
        if tool.is_empty() || tool.len() > 256 || tool.contains('\0') {
            return Err("the Computer MCP tool name is not usable".to_owned());
        }
        if !arguments.is_object() {
            return Err("Computer MCP tool arguments must be a JSON object".to_owned());
        }
        let encoded = serde_json::to_vec(&arguments)
            .map_err(|_| "the Computer MCP tool arguments cannot be encoded".to_owned())?;
        if encoded.len() > 1024 * 1024 {
            return Err("the Computer MCP tool arguments are larger than 1 MiB".to_owned());
        }
        let slot = self.slot(server)?;
        if slot.retired.load(Ordering::SeqCst) {
            return Err(format!(
                "the Computer MCP server {server:?} is no longer configured"
            ));
        }
        let token = self.begin_request(request_id)?;
        let mut guard = CallGuard {
            host: self,
            request_id: Some(request_id),
            slot: Arc::clone(&slot),
            armed: false,
        };
        #[cfg(test)]
        wait_after_begin_pause(request_id).await;
        if token.is_cancelled() {
            return Err("the MCP call was cancelled".to_owned());
        }
        #[cfg(test)]
        notify_call_waiting(request_id);
        let result = {
            let mut state = {
                let lock = slot.runtime.lock();
                tokio::pin!(lock);
                tokio::select! {
                    biased;
                    _ = wait_stopped(Some(&token), &self.inner.shutdown_token) => {
                        return Err(stop_message(Some(&token), &self.inner.shutdown_token));
                    }
                    state = &mut lock => state,
                }
            };
            self.ready()?;
            if token.is_cancelled() || self.inner.shutdown_token.is_cancelled() {
                return Err("the MCP call was cancelled".to_owned());
            }
            guard.armed = true;
            if let Err(error) = self
                .ensure_running(server, &slot, &mut state, Some(&token))
                .await
            {
                drop(state);
                guard.armed = false;
                return Err(error);
            }
            let outcome = match &mut *state {
                RuntimeState::Running(running) => {
                    let params = json!({"name": tool, "arguments": arguments});
                    let outcome =
                        rpc_call(running, params, Some(&token), &self.inner.shutdown_token).await;
                    if outcome.is_ok() {
                        running.last_used = Instant::now();
                    }
                    outcome
                }
                RuntimeState::Idle => Err(RpcFailure::Transport(
                    "the MCP server did not start".to_owned(),
                )),
            };
            match outcome {
                Ok(result) => {
                    guard.armed = false;
                    match parse_call_result(&slot.config, &result) {
                        Ok(parsed) => {
                            // A successful call proves the server healthy
                            // again after an earlier kept timeout.
                            slot.failed.store(false, Ordering::SeqCst);
                            Ok(parsed)
                        }
                        Err(error) => Err(error),
                    }
                }
                Err(failure) => {
                    guard.armed = false;
                    let kills = failure.kills_server();
                    let cancelled = matches!(&failure, RpcFailure::Cancelled { .. });
                    let timed_out = matches!(&failure, RpcFailure::Timeout { .. });
                    let tail = stderr_tail_after_drain(&state).await;
                    let message =
                        attach_stderr(&slot.config, failure.into_message(), tail.as_deref());
                    if kills {
                        stop_running(&self.inner, &slot, state).await;
                        if !cancelled {
                            slot.failed.store(true, Ordering::SeqCst);
                        }
                    } else if timed_out {
                        slot.failed.store(true, Ordering::SeqCst);
                    }
                    Err(message)
                }
            }
        };
        guard.armed = false;
        drop(guard);
        result
    }

    /// Stops servers whose idle window has elapsed.
    pub async fn reap_idle(&self, now: Instant) {
        for slot in self.slot_snapshot() {
            let Ok(state) = slot.runtime.try_lock() else {
                continue;
            };
            let idle = match &*state {
                RuntimeState::Running(running) if running.last_used > now => false,
                RuntimeState::Running(running) => {
                    now.saturating_duration_since(running.last_used) >= running.idle_timeout
                }
                RuntimeState::Idle => false,
            };
            if idle {
                stop_running(&self.inner, &slot, state).await;
            }
        }
    }

    /// Spawns the background idle reaper.
    #[must_use]
    pub fn spawn_reaper(&self) -> tokio::task::JoinHandle<()> {
        let host = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(REAP_INTERVAL);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            tick.tick().await;
            loop {
                tick.tick().await;
                if host.inner.shutdown.load(Ordering::SeqCst) {
                    break;
                }
                host.reap_idle(Instant::now()).await;
            }
        })
    }

    /// Stops every running server and refuses new requests.
    pub async fn shutdown(&self) {
        self.inner.shutdown.store(true, Ordering::SeqCst);
        self.inner.shutdown_token.cancel();
        let tokens: Vec<Arc<CancelToken>> = self
            .inner
            .requests
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .active
            .values()
            .cloned()
            .collect();
        for token in tokens {
            token.cancel();
        }
        for slot in self.slot_snapshot() {
            let state = slot.runtime.lock().await;
            if matches!(&*state, RuntimeState::Running(_)) {
                stop_running(&self.inner, &slot, state).await;
            }
        }
        let controls: Vec<Arc<ProcessControl>> = self
            .inner
            .controls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .drain()
            .map(|(_, control)| control)
            .collect();
        for control in controls {
            control.kill_sync();
        }
    }

    fn ready(&self) -> Result<(), String> {
        if let Some(error) = self.config_error() {
            let detail = format!("this Computer's mcp.json is not usable: {error}");
            return Err(if detail.len() > MAX_RESULT_TEXT_BYTES {
                MCP_CONFIG_ERROR_OMITTED.to_owned()
            } else {
                detail
            });
        }
        if self.inner.shutdown.load(Ordering::SeqCst) {
            return Err("this Computer is shutting down".to_owned());
        }
        Ok(())
    }

    fn slot(&self, server: &str) -> Result<Arc<ServerSlot>, String> {
        self.inner
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .slots
            .get(server)
            .cloned()
            .ok_or_else(|| format!("this Computer has no MCP server named {server:?}"))
    }

    fn begin_request(&self, request_id: u64) -> Result<Arc<CancelToken>, String> {
        // One lock covers the early-cancel check and the active registration:
        // `cancel` either sees this request here or leaves an early mark this
        // same critical section consumes. No interleaving can lose a cancel.
        let mut requests = self
            .inner
            .requests
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let early = requests
            .early
            .iter()
            .position(|id| *id == request_id)
            .map(|index| requests.early.remove(index))
            .is_some();
        #[cfg(test)]
        wait_begin_request_pause(request_id);
        let token = Arc::new(CancelToken::for_request(request_id));
        if early {
            token.cancel();
        }
        requests.active.insert(request_id, Arc::clone(&token));
        Ok(token)
    }

    /// Ensures the server is running. Returns `true` when this call spawned
    /// and handshook a fresh process, `false` when an existing process was
    /// reused (so tool discovery on it starts with a fresh startup budget).
    async fn ensure_running(
        &self,
        server: &str,
        slot: &Arc<ServerSlot>,
        state: &mut RuntimeState,
        cancel: Option<&CancelToken>,
    ) -> Result<bool, String> {
        self.ready()?;
        if slot.retired.load(Ordering::SeqCst) {
            return Err(format!(
                "the Computer MCP server {server:?} is no longer configured"
            ));
        }
        if stopped(cancel, &self.inner.shutdown_token) {
            return Err("the MCP call was cancelled".to_owned());
        }
        // A server that exited while idle must be restarted; otherwise a kept
        // `Running` slot would send requests into a closed pipe. `try_wait`
        // reaps the leader, so its old process-group id can already belong to
        // an unrelated process: forget that handle without signalling it.
        let exited = match &mut *state {
            RuntimeState::Running(running) => {
                matches!(running.child.try_wait(), Ok(Some(_)))
            }
            RuntimeState::Idle => false,
        };
        if exited {
            if let RuntimeState::Running(stale) = std::mem::replace(state, RuntimeState::Idle) {
                forget_exited_server(&self.inner, slot, *stale);
            }
        } else if let RuntimeState::Running(_) = state {
            let dirty = slot
                .control
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .as_ref()
                .is_none_or(|control| control.dirty.load(Ordering::SeqCst));
            if dirty {
                let stale = std::mem::replace(state, RuntimeState::Idle);
                if let RuntimeState::Running(running) = stale {
                    stop_server(&self.inner, slot, None, *running).await;
                }
            } else {
                return Ok(false);
            }
        }
        let (mut running, control) =
            match spawn_process(&slot.config, &self.inner.directory, &self.inner.default_cwd).await
            {
                Ok(spawned) => spawned,
                Err(error) => {
                    slot.running.store(false, Ordering::SeqCst);
                    slot.failed.store(true, Ordering::SeqCst);
                    return Err(redact_failure(&slot.config, error));
                }
            };
        self.inner
            .controls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(slot.id, Arc::clone(&control));
        *slot
            .control
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(control.clone());
        // Shutdown can race the spawn: it sets the flag and cancels every
        // active request before taking this slot's lock, which this task
        // still holds. Check both here so a server never outlives the start
        // that spawned it.
        let retired = slot.retired.load(Ordering::SeqCst);
        if self.inner.shutdown.load(Ordering::SeqCst)
            || retired
            || stopped(cancel, &self.inner.shutdown_token)
        {
            let shutdown = self.inner.shutdown.load(Ordering::SeqCst);
            abort_started(&self.inner, slot, &control, running).await;
            return Err(if shutdown {
                "this Computer is shutting down".to_owned()
            } else if retired {
                format!("the Computer MCP server {server:?} is no longer configured")
            } else {
                "the MCP call was cancelled".to_owned()
            });
        }
        if let Err(error) = handshake(&mut running, cancel, &self.inner.shutdown_token).await {
            // Let the stderr drain task catch up with what the server wrote
            // before reporting the failure.
            tokio::time::sleep(Duration::from_millis(15)).await;
            let tail = running
                .stderr
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone();
            abort_started(&self.inner, slot, &control, running).await;
            if !matches!(&error, RpcFailure::Cancelled { .. }) {
                slot.failed.store(true, Ordering::SeqCst);
            }
            let message = attach_stderr(
                &slot.config,
                error.into_message(),
                (!tail.trim().is_empty()).then_some(tail.as_str()),
            );
            return Err(message);
        }
        // The handshake may have completed while shutdown or a cancel was
        // racing it; do not publish a Running server in that case.
        let retired = slot.retired.load(Ordering::SeqCst);
        if self.inner.shutdown.load(Ordering::SeqCst)
            || retired
            || stopped(cancel, &self.inner.shutdown_token)
        {
            let shutdown = self.inner.shutdown.load(Ordering::SeqCst);
            abort_started(&self.inner, slot, &control, running).await;
            return Err(if shutdown {
                "this Computer is shutting down".to_owned()
            } else if retired {
                format!("the Computer MCP server {server:?} is no longer configured")
            } else {
                "the MCP call was cancelled".to_owned()
            });
        }
        *state = RuntimeState::Running(Box::new(running));
        slot.running.store(true, Ordering::SeqCst);
        slot.failed.store(false, Ordering::SeqCst);
        Ok(true)
    }
}

/// Kills a server whose start was abandoned before it became `Running`.
async fn abort_started(
    inner: &HostInner,
    slot: &Arc<ServerSlot>,
    control: &Arc<ProcessControl>,
    mut running: RunningServer,
) {
    control.kill_sync();
    let _ = running.child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(2), running.child.wait()).await;
    inner
        .controls
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&slot.id);
    *slot
        .control
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = None;
    slot.running.store(false, Ordering::SeqCst);
}

/// Kills a server whose request future was dropped before it finished.
struct CallGuard<'a> {
    host: &'a McpHost,
    request_id: Option<u64>,
    slot: Arc<ServerSlot>,
    armed: bool,
}

impl Drop for CallGuard<'_> {
    fn drop(&mut self) {
        if let Some(request_id) = self.request_id {
            self.host
                .inner
                .requests
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .active
                .remove(&request_id);
        }
        if self.armed {
            let control = self
                .slot
                .control
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone();
            if let Some(control) = control {
                control.kill_sync();
            }
        }
    }
}

/// Remaining total startup budget shared by initialize and tool-list pages.
fn startup_remaining(running: &RunningServer) -> Result<Duration, RpcFailure> {
    let remaining = running
        .startup_deadline
        .saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(RpcFailure::Timeout { keep: false })
    } else {
        Ok(remaining)
    }
}

async fn list_pages(
    running: &mut RunningServer,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
) -> Result<Vec<McpToolInfo>, RpcFailure> {
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..16 {
        if stopped(cancel, shutdown) {
            return Err(RpcFailure::Cancelled { keep: false });
        }
        let params = cursor
            .as_ref()
            .map_or_else(|| json!({}), |cursor| json!({ "cursor": cursor }));
        let result = rpc(
            running,
            "tools/list",
            Some(params),
            startup_remaining(running)?,
            cancel,
            shutdown,
        )
        .await?;
        running.last_used = Instant::now();
        let page = result
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                RpcFailure::Protocol("the MCP server's tool list is not an array".to_owned())
            })?;
        for tool in page {
            if tools.len() >= MAX_TOOLS {
                break;
            }
            if let Some(parsed) = parse_tool(tool) {
                tools.push(parsed);
            }
        }
        cursor = result
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|cursor| !cursor.is_empty())
            .map(ToOwned::to_owned);
        if cursor.is_none() || tools.len() >= MAX_TOOLS {
            break;
        }
    }
    Ok(tools)
}

/// Stops one running server while its runtime lock is held.
async fn stop_running(
    inner: &HostInner,
    slot: &Arc<ServerSlot>,
    mut state: tokio::sync::MutexGuard<'_, RuntimeState>,
) {
    let previous = std::mem::replace(&mut *state, RuntimeState::Idle);
    if let RuntimeState::Running(running) = previous {
        stop_server(inner, slot, None, *running).await;
    }
    slot.running.store(false, Ordering::SeqCst);
}

/// Stops one running server's process group.
///
/// `control` carries a control handle the caller already took out of the
/// host's table (a retiring slot does that before killing the group); `None`
/// takes the slot's own entry.
async fn stop_server(
    inner: &HostInner,
    slot: &Arc<ServerSlot>,
    control: Option<Arc<ProcessControl>>,
    mut running: RunningServer,
) {
    let control = control.or_else(|| {
        inner
            .controls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&slot.id)
    });
    // Reaped leaders never get signalled: their process-group id may have
    // been reused. A live leader keeps its group until this process reaps it.
    let exited = matches!(running.child.try_wait(), Ok(Some(_)));
    if let Some(control) = control {
        if exited {
            control.forget_sync();
        } else {
            control.kill_sync();
        }
    }
    if !exited {
        let _ = running.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), running.child.wait()).await;
    }
    *slot
        .control
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = None;
}

/// Drops an already-reaped server without signalling its old process group.
fn forget_exited_server(inner: &HostInner, slot: &Arc<ServerSlot>, running: RunningServer) {
    let control = inner
        .controls
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&slot.id);
    if let Some(control) = control {
        control.forget_sync();
    }
    drop(running);
    *slot
        .control
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = None;
    slot.running.store(false, Ordering::SeqCst);
}

/// Retires one slot a configuration replacement removed or changed.
///
/// The process group is killed synchronously first, so an in-flight call that
/// holds the slot's runtime lock cannot keep the old server alive while this
/// replacement returns. An idle or settled slot is then stopped and reaped in
/// place; a busy slot's own failure path reaps its child and drops the
/// control handle.
async fn retire_slot(inner: &HostInner, slot: &Arc<ServerSlot>) {
    slot.retired.store(true, Ordering::SeqCst);
    let control = inner
        .controls
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&slot.id);
    if let Some(control) = &control {
        control.kill_sync();
    }
    if let Ok(mut state) = slot.runtime.try_lock() {
        let previous = std::mem::replace(&mut *state, RuntimeState::Idle);
        if let RuntimeState::Running(running) = previous {
            stop_server(inner, slot, control, *running).await;
        } else {
            slot.running.store(false, Ordering::SeqCst);
        }
        *slot
            .control
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
    } else {
        // An in-flight call holds the runtime lock. Its process group is
        // already killed above; the call's own guard reaps the child.
        slot.running.store(false, Ordering::SeqCst);
    }
    *slot.tools.lock().unwrap_or_else(|error| error.into_inner()) = None;
    slot.tool_count.store(u32::MAX, Ordering::SeqCst);
    slot.failed.store(false, Ordering::SeqCst);
}

/// Starts one server process with its stdin/stdout pipes and process-group
/// lifetime handle.
async fn spawn_process(
    config: &ServerConfig,
    directory: &Path,
    default_cwd: &Path,
) -> Result<(RunningServer, Arc<ProcessControl>), String> {
    let cwd = match &config.cwd {
        Some(cwd) => {
            let path = Path::new(cwd);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                directory.join(path)
            }
        }
        // Never start the server inside the Computer home that holds the
        // machine's pairing file and mcp.json credentials.
        None => default_cwd.to_path_buf(),
    };
    #[cfg(windows)]
    let mut command = windows_command(config, &cwd);
    #[cfg(not(windows))]
    let mut command = {
        let mut command = Command::new(&config.command);
        command.args(&config.args);
        command
    };
    command.stdin(std::process::Stdio::piped());
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    command.kill_on_drop(true);
    command.env_clear();
    for (key, value) in safe_environment() {
        command.env(key, value);
    }
    for (key, value) in &config.env {
        command.env(key, value);
    }
    command.current_dir(&cwd);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(CREATE_SUSPENDED | CREATE_NEW_PROCESS_GROUP);
    #[cfg(windows)]
    let job = neha_sandbox::win32::JobObject::create()
        .ok_or_else(|| "Windows could not create the MCP server's process job".to_owned())?;
    let mut child = command.spawn().map_err(|error| {
        format!(
            "cannot start the MCP server {:?} in {}: {error}",
            config.command,
            cwd.display()
        )
    })?;
    let pid = child
        .id()
        .ok_or_else(|| "the MCP server did not report a process id".to_owned())?;
    #[cfg(windows)]
    {
        #[allow(unsafe_code)]
        let assigned = child.raw_handle().is_some_and(|handle| {
            // SAFETY: `raw_handle` is the live child process handle and
            // the child is suspended and not yet reaped.
            unsafe { job.assign(handle) }
        });
        if !assigned {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err("Windows could not put the MCP server under its process job".to_owned());
        }
        if !neha_sandbox::win32::JobObject::resume_suspended_child(pid) {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err("Windows could not resume the MCP server's process job child".to_owned());
        }
    }
    let control = Arc::new(ProcessControl::new(pid));
    #[cfg(windows)]
    {
        *control
            .job
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(job);
    }
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "the MCP server has no input pipe".to_owned())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "the MCP server has no output pipe".to_owned())?;
    let stderr = Arc::new(Mutex::new(String::new()));
    if let Some(mut pipe) = child.stderr.take() {
        let sink = Arc::clone(&stderr);
        tokio::spawn(async move {
            let mut buffer = [0_u8; 4096];
            loop {
                let read = match pipe.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => read,
                };
                if let Ok(mut text) = sink.lock() {
                    text.push_str(&String::from_utf8_lossy(&buffer[..read]));
                    if text.len() > MAX_STDERR_BYTES {
                        let mut start = text.len() - MAX_STDERR_BYTES;
                        while start < text.len() && !text.is_char_boundary(start) {
                            start += 1;
                        }
                        text.drain(..start);
                    }
                }
            }
        });
    }
    let startup_timeout = config.startup_timeout();
    let running = RunningServer {
        child,
        stdin,
        stdout: BufReader::new(stdout),
        pending: Vec::new(),
        next_id: 1,
        last_used: Instant::now(),
        idle_timeout: Duration::from_secs(
            config
                .idle_timeout_secs
                .unwrap_or(DEFAULT_IDLE_TIMEOUT_SECS),
        ),
        startup_timeout,
        startup_deadline: Instant::now() + startup_timeout,
        call_timeout: config.call_timeout(),
        stderr,
        cancelled: VecDeque::new(),
    };
    Ok((running, control))
}

/// Performs the MCP `initialize` handshake and sends `notifications/initialized`.
async fn handshake(
    running: &mut RunningServer,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
) -> Result<(), RpcFailure> {
    let params = json!({
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "capabilities": {},
        "clientInfo": { "name": "neha-computer", "version": env!("CARGO_PKG_VERSION") },
    });
    let result = rpc(
        running,
        "initialize",
        Some(params),
        startup_remaining(running)?,
        cancel,
        shutdown,
    )
    .await?;
    let negotiated = result
        .get("protocolVersion")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            RpcFailure::Protocol("the MCP server's handshake named no protocol version".to_owned())
        })?;
    if !SUPPORTED_PROTOCOL_VERSIONS.contains(&negotiated) {
        return Err(RpcFailure::Protocol(format!(
            "the MCP server speaks MCP protocol {negotiated:?}, which this Computer does not"
        )));
    }
    write_message(
        &mut running.stdin,
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        cancel,
        shutdown,
    )
    .await?;
    running.last_used = Instant::now();
    Ok(())
}

/// The safe system variables a server inherits from the machine.
fn safe_environment() -> Vec<(String, String)> {
    let mut inherited = Vec::new();
    for (key, value) in std::env::vars_os() {
        let Some(key_text) = key.to_str() else {
            continue;
        };
        let allowed = SAFE_ENV_KEYS.iter().any(|allowed| {
            #[cfg(windows)]
            {
                key_text.eq_ignore_ascii_case(allowed)
            }
            #[cfg(not(windows))]
            {
                key_text == *allowed
            }
        });
        if allowed && let Some(value_text) = value.to_str() {
            inherited.push((key_text.to_owned(), value_text.to_owned()));
        }
    }
    // GUI-started daemons inherit a minimal PATH. Append the machine user's
    // standard locations and toolchain bin directories so shebang scripts
    // such as `#!/usr/bin/env node` (npx, dsh) resolve.
    let path_index = inherited.iter().position(|(key, _)| {
        #[cfg(windows)]
        {
            key.eq_ignore_ascii_case("PATH")
        }
        #[cfg(not(windows))]
        {
            key == "PATH"
        }
    });
    let inherited_path = path_index.map(|index| inherited[index].1.clone());
    let augmented = augmented_path(inherited_path.as_deref());
    if !augmented.is_empty() {
        match path_index {
            Some(index) => inherited[index].1 = augmented,
            None => inherited.push(("PATH".to_owned(), augmented)),
        }
    }
    inherited
}

#[cfg(test)]
thread_local! {
    /// Counts augmented-PATH construction on this test thread.
    static AUGMENTED_PATH_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Counts inherited proxy-environment reads on this test thread.
    static INHERITED_PROXY_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The startup `PATH` one configured server inherits.
fn augmented_path(inherited: Option<&str>) -> String {
    #[cfg(test)]
    AUGMENTED_PATH_CALLS.with(|calls| calls.set(calls.get() + 1));
    let mut directories: Vec<PathBuf> = Vec::new();
    if let Some(inherited) = inherited {
        for directory in std::env::split_paths(inherited) {
            if !directory.as_os_str().is_empty() && !directories.contains(&directory) {
                directories.push(directory);
            }
        }
    }
    let mut extra: Vec<PathBuf> = Vec::new();
    #[cfg(all(unix, target_os = "macos"))]
    extra.extend(
        [
            "/opt/homebrew/bin",
            "/opt/homebrew/sbin",
            "/usr/local/bin",
            "/usr/bin",
            "/bin",
            "/usr/sbin",
            "/sbin",
        ]
        .map(PathBuf::from),
    );
    #[cfg(all(unix, not(target_os = "macos")))]
    extra.extend(["/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    if let Some(home) = super::machine_home() {
        extra.extend(super::toolchain_path::toolchain_bin_dirs(&home));
    }
    for directory in extra {
        if !directory.as_os_str().is_empty() && !directories.contains(&directory) {
            directories.push(directory);
        }
    }
    std::env::join_paths(&directories)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The default working directory for a server whose config names none.
///
/// The configuration directory itself holds `computer.json` and `mcp.json`,
/// so it is never a server's default working directory; the daemon's
/// Workspace or the machine user's home comes first.
fn default_server_cwd(directory: &Path, workspace: Option<PathBuf>) -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(workspace) = workspace {
        candidates.push(workspace);
    }
    if let Some(home) = super::machine_home() {
        candidates.push(home);
    }
    candidates.push(std::env::temp_dir());
    for candidate in candidates {
        if !candidate.as_os_str().is_empty() && candidate != directory {
            return candidate;
        }
    }
    std::env::temp_dir()
}

/// The last stderr bytes of a running server, when it has any.
fn stderr_tail(state: &RuntimeState) -> Option<String> {
    let RuntimeState::Running(running) = state else {
        return None;
    };
    let tail = running
        .stderr
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    (!tail.trim().is_empty()).then_some(tail)
}

/// Redacts a failure message and appends the server's bounded, redacted stderr
/// tail so the owner sees why a start, listing, or call failed.
async fn stderr_tail_after_drain(state: &RuntimeState) -> Option<String> {
    // The stderr pipe is drained by a background task; give it a moment to
    // consume bytes the server wrote before its failure reply.
    tokio::time::sleep(Duration::from_millis(15)).await;
    stderr_tail(state)
}

fn attach_stderr(config: &ServerConfig, message: String, tail: Option<&str>) -> String {
    let inherited = inherited_proxy_environment();
    let message = redact_failure_against(config, message, &inherited);
    match tail.map(str::trim).filter(|tail| !tail.is_empty()) {
        None => message,
        Some(tail) => redact_failure_against(
            config,
            format!(
                "{message}\nMCP server stderr (last {} bytes):\n{tail}",
                tail.len()
            ),
            &inherited,
        ),
    }
}

#[cfg(any(windows, test))]
fn windows_command_extensions(pathext: Option<&std::ffi::OsStr>) -> Vec<String> {
    let raw = pathext
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_owned());
    let mut extensions: Vec<String> = raw
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| {
            if part.starts_with('.') {
                part.to_owned()
            } else {
                format!(".{part}")
            }
        })
        .collect();
    if extensions.is_empty() {
        extensions = vec![
            ".COM".to_owned(),
            ".EXE".to_owned(),
            ".BAT".to_owned(),
            ".CMD".to_owned(),
        ];
    }
    extensions
}

#[cfg(any(windows, test))]
fn command_candidates_in_dir(directory: &Path, name: &str, extensions: &[String]) -> Vec<PathBuf> {
    let base = directory.join(name);
    if Path::new(name).extension().is_some() {
        return vec![base];
    }
    extensions
        .iter()
        .map(|extension| PathBuf::from(format!("{}{extension}", base.display())))
        .collect()
}

/// Resolves a Windows command with `PATHEXT`, preferring `.cmd`/`.exe`
/// siblings over an npm POSIX shim.
#[cfg(any(windows, test))]
fn resolve_windows_command_in(
    command: &str,
    cwd: &Path,
    path_dirs: &[PathBuf],
    pathext: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    let extensions = windows_command_extensions(pathext);
    let has_separator = command.contains(['/', '\\']) || Path::new(command).is_absolute();
    if has_separator || Path::new(command).is_absolute() {
        let base = if Path::new(command).is_absolute() {
            PathBuf::from(command)
        } else {
            cwd.join(command)
        };
        let parent = base.parent().unwrap_or(cwd);
        let name = base.file_name()?.to_str()?;
        return command_candidates_in_dir(parent, name, &extensions)
            .into_iter()
            .find(|candidate| candidate.is_file());
    }
    for directory in path_dirs {
        if let Some(found) = command_candidates_in_dir(directory, command, &extensions)
            .into_iter()
            .find(|candidate| candidate.is_file())
        {
            return Some(found);
        }
    }
    None
}

#[cfg(any(windows, test))]
fn is_cmd_script(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
    })
}

#[cfg(any(windows, test))]
fn escape_cmd_percent(text: &str) -> String {
    // `%VAR%` expands even inside quotes, and a caret cannot stop it. This
    // sequence interrupts the name and expands to nothing, leaving one `%`;
    // it needs the command extensions `/e:on` enables.
    text.replace('%', "%%cd:~,%")
}

/// Quotes one argument for a `.cmd`/`.bat` command line through `cmd.exe`.
///
/// A batch file forwards arguments with `%*` or reads them with `"%~1"`, which
/// makes `cmd.exe` parse them a second time after caret escapes are consumed.
/// Like Rust's standard library and cross-spawn after BatBadBut, this keeps
/// metacharacters literal inside double quotes instead of caret-escaping them:
/// inner quotes are doubled, backslashes before a quote or the ending quote
/// are doubled, and every `%` is neutralized.
#[cfg(any(windows, test))]
fn quote_cmd_arg(argument: &str) -> String {
    let mut quoted = String::with_capacity(argument.len() + 4);
    quoted.push('"');
    let mut backslashes = 0_usize;
    for character in argument.chars() {
        match character {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..backslashes * 2 {
                    quoted.push('\\');
                }
                quoted.push_str("\"\"");
                backslashes = 0;
            }
            other => {
                for _ in 0..backslashes {
                    quoted.push('\\');
                }
                quoted.push(other);
                backslashes = 0;
            }
        }
    }
    // Backslashes before the closing quote are doubled the same way.
    for _ in 0..backslashes * 2 {
        quoted.push('\\');
    }
    quoted.push('"');
    escape_cmd_percent(&quoted)
}

/// Quotes the batch file path itself for the `cmd.exe` command line.
#[cfg(any(windows, test))]
fn quote_cmd_command(argument: &str) -> String {
    format!("\"{}\"", escape_cmd_percent(argument))
}

/// Resolves the search `PATH` and `PATHEXT` a server's command sees.
///
/// The owner's configured `env` is read first, matching names without case,
/// because that is the environment the child inherits; the daemon's own
/// process environment is only the fallback.
#[cfg(any(windows, test))]
fn windows_search_environment(
    config: &ServerConfig,
) -> (Option<String>, Option<std::ffi::OsString>) {
    let path = config
        .env
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| value.clone())
        .or_else(|| std::env::var_os("PATH").map(|path| path.to_string_lossy().into_owned()));
    let pathext = config
        .env
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("PATHEXT"))
        .map(|(_, value)| std::ffi::OsString::from(value.clone()))
        .or_else(|| std::env::var_os("PATHEXT"));
    (path, pathext)
}

#[cfg(windows)]
fn windows_command(config: &ServerConfig, cwd: &Path) -> Command {
    // Resolve against the same augmented PATH the child inherits, not only
    // the daemon's possibly minimal parent PATH.
    let (raw, pathext) = windows_search_environment(config);
    let augmented = augmented_path(raw.as_deref());
    let path_dirs: Vec<PathBuf> = std::env::split_paths(&augmented).collect();
    let target = resolve_windows_command_in(&config.command, cwd, &path_dirs, pathext.as_deref())
        .unwrap_or_else(|| PathBuf::from(&config.command));
    if is_cmd_script(&target) {
        // `.cmd`/`.bat` are batch scripts; run them through cmd.exe with the
        // standard /d /s /c form and batch-safe quoting. `/e:on` enables the
        // command extensions the `%` guard needs; `/v:off` keeps `!` literal.
        let comspec =
            std::env::var_os("COMSPEC").unwrap_or_else(|| std::ffi::OsString::from("cmd.exe"));
        let mut command = Command::new(comspec);
        command
            .arg("/d")
            .arg("/e:on")
            .arg("/v:off")
            .arg("/s")
            .arg("/c");
        let mut line = quote_cmd_command(&target.to_string_lossy());
        for argument in &config.args {
            line.push(' ');
            line.push_str(&quote_cmd_arg(argument));
        }
        command.raw_arg(format!("\"{line}\""));
        command
    } else {
        let mut command = Command::new(target);
        command.args(&config.args);
        command
    }
}

/// Sends one JSON-RPC request and reads the answer that names its id.
async fn rpc(
    server: &mut RunningServer,
    method: &str,
    params: Option<Value>,
    timeout: Duration,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
) -> Result<Value, RpcFailure> {
    if stopped(cancel, shutdown) {
        return Err(RpcFailure::Cancelled { keep: false });
    }
    let id = server.next_id;
    server.next_id = server.next_id.saturating_add(1);
    let mut message = json!({"jsonrpc": "2.0", "id": id, "method": method});
    if let Some(params) = params {
        message["params"] = params;
    }
    let exchange = exchange(server, &message, id, cancel, shutdown);
    match tokio::time::timeout(timeout, exchange).await {
        Ok(result) => result,
        Err(_) => Err(RpcFailure::Timeout { keep: false }),
    }
}

async fn exchange(
    server: &mut RunningServer,
    message: &Value,
    id: u64,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
) -> Result<Value, RpcFailure> {
    if stopped(cancel, shutdown) {
        return Err(RpcFailure::Cancelled { keep: false });
    }
    write_message(&mut server.stdin, message, cancel, shutdown).await?;
    wait_for_reply(server, id, cancel, shutdown).await
}

/// Sends one `tools/call` request and keeps a stateful server alive when the
/// call times out or is cancelled.
///
/// Cancellation sends the standard MCP `notifications/cancelled` and probes
/// the stream with a fresh `ping`; a server that still answers keeps its
/// process and state such as a `cua_run_code` REPL. Only a stream that fails
/// the probe or framing is treated as a dirty connection and stopped.
async fn rpc_call(
    server: &mut RunningServer,
    params: Value,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
) -> Result<Value, RpcFailure> {
    if stopped(cancel, shutdown) {
        return Err(RpcFailure::Cancelled { keep: false });
    }
    let id = server.next_id;
    server.next_id = server.next_id.saturating_add(1);
    let message = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": params,
    });
    let start = Instant::now();
    // A cancel or timeout during the write may leave a partial frame on the
    // server's input; that connection must be killed, not settled.
    match tokio::time::timeout(
        server.call_timeout,
        write_message(&mut server.stdin, &message, cancel, shutdown),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(failure)) => return Err(failure),
        Err(_) => return Err(RpcFailure::Timeout { keep: false }),
    }
    let remaining = server.call_timeout.saturating_sub(start.elapsed());
    let outcome =
        tokio::time::timeout(remaining, wait_for_reply(server, id, cancel, shutdown)).await;
    let (failure, timed_out) = match outcome {
        Ok(Ok(result)) => return Ok(result),
        Ok(Err(failure)) => {
            let timed_out = matches!(failure, RpcFailure::Timeout { .. });
            let cancelled = matches!(failure, RpcFailure::Cancelled { .. });
            if !timed_out && !cancelled {
                return Err(failure);
            }
            (failure, timed_out)
        }
        Err(_) => (RpcFailure::Timeout { keep: false }, true),
    };
    if shutdown.is_cancelled() {
        return Err(failure);
    }
    let reason = if timed_out {
        "the Computer timed out the MCP call"
    } else {
        "the user cancelled the MCP call"
    };
    if settle_cancelled(server, id, reason, shutdown).await {
        if timed_out {
            Err(RpcFailure::Timeout { keep: true })
        } else {
            Err(RpcFailure::Cancelled { keep: true })
        }
    } else {
        Err(failure)
    }
}

/// Sends `notifications/cancelled` and probes the server with a fresh `ping`.
///
/// MCP forbids answering a cancelled request, so waiting for the original id
/// would kill every spec-compliant stateful server. The `ping` proves the
/// stream is framed and the server alive; a late frame for the cancelled id
/// is recorded and dropped quietly by [`wait_for_reply`].
async fn settle_cancelled(
    server: &mut RunningServer,
    id: u64,
    reason: &str,
    shutdown: &CancelToken,
) -> bool {
    // Record the id before the notification leaves: a server may race a late
    // response out before the ping answer arrives.
    if server.cancelled.len() >= 32 {
        server.cancelled.pop_front();
    }
    server.cancelled.push_back(id);
    let notification = json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": {"requestId": id, "reason": reason},
    });
    let Ok(mut bytes) = serde_json::to_vec(&notification) else {
        return false;
    };
    bytes.push(b'\n');
    let write = async {
        server.stdin.write_all(&bytes).await?;
        server.stdin.flush().await
    };
    if !matches!(
        tokio::time::timeout(Duration::from_secs(2), write).await,
        Ok(Ok(()))
    ) {
        return false;
    }
    if shutdown.is_cancelled() {
        return false;
    }
    // A fresh request id proves framing and liveness without waiting on the
    // cancelled request: Ok or a JSON-RPC error (such as MethodNotFound for a
    // server without `ping`) both mean the stream is intact.
    let ping_id = server.next_id;
    server.next_id = server.next_id.saturating_add(1);
    let ping = json!({"jsonrpc": "2.0", "id": ping_id, "method": "ping"});
    let Ok(mut bytes) = serde_json::to_vec(&ping) else {
        return false;
    };
    bytes.push(b'\n');
    let write = async {
        server.stdin.write_all(&bytes).await?;
        server.stdin.flush().await
    };
    if !matches!(
        tokio::time::timeout(Duration::from_secs(2), write).await,
        Ok(Ok(()))
    ) {
        return false;
    }
    if shutdown.is_cancelled() {
        return false;
    }
    matches!(
        tokio::time::timeout(
            CANCEL_GRACE,
            wait_for_reply(server, ping_id, None, shutdown)
        )
        .await,
        Ok(Ok(_)) | Ok(Err(RpcFailure::Server(_)))
    )
}

async fn wait_for_reply(
    server: &mut RunningServer,
    id: u64,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
) -> Result<Value, RpcFailure> {
    loop {
        if stopped(cancel, shutdown) {
            return Err(RpcFailure::Cancelled { keep: false });
        }
        let line = read_line_or_cancel(server, cancel, shutdown).await?;
        if line.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_slice(&line)
            .map_err(|_| RpcFailure::Protocol("the MCP server's answer is not JSON".to_owned()))?;
        let Some(object) = value.as_object() else {
            return Err(RpcFailure::Protocol(
                "the MCP server's answer is not a JSON-RPC message".to_owned(),
            ));
        };
        if object.contains_key("method") {
            // A server-initiated request (such as `ping`) needs an answer of
            // its own; a notification answers nothing.
            if let Some(request_id) = object.get("id") {
                let reply = if object.get("method").and_then(Value::as_str) == Some("ping") {
                    json!({"jsonrpc": "2.0", "id": request_id, "result": {}})
                } else {
                    json!({
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "error": {"code": -32601_i64, "message": "method not found"},
                    })
                };
                if stopped(cancel, shutdown) {
                    return Err(RpcFailure::Cancelled { keep: false });
                }
                write_message(&mut server.stdin, &reply, cancel, shutdown).await?;
            }
            continue;
        }
        if object.get("jsonrpc") != Some(&Value::from("2.0")) {
            return Err(RpcFailure::Protocol(
                "the MCP server's answer names another JSON-RPC version".to_owned(),
            ));
        }
        // A late response to a request this client already cancelled must
        // not be judged as the wrong answer of the request waiting now.
        if let Some(frame_id) = object.get("id").and_then(Value::as_u64)
            && frame_id != id
            && let Some(position) = server.cancelled.iter().position(|known| *known == frame_id)
        {
            server.cancelled.remove(position);
            continue;
        }
        if object.get("id") != Some(&Value::from(id)) {
            return Err(RpcFailure::Protocol(
                "the MCP server's answer did not match the request".to_owned(),
            ));
        }
        if let Some(error) = object.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("the server reported an error");
            let prefix = "the MCP server reported an error: ";
            if prefix.len().saturating_add(message.len()) > MAX_RESULT_TEXT_BYTES {
                return Err(RpcFailure::Server(MCP_OMITTED_TEXT.to_owned()));
            }
            return Err(RpcFailure::Server(format!("{prefix}{message}")));
        }
        if let Some(result) = object.get("result") {
            return Ok(result.clone());
        }
        return Err(RpcFailure::Protocol(
            "the MCP server's answer is neither a result nor an error".to_owned(),
        ));
    }
}

async fn read_line_or_cancel(
    server: &mut RunningServer,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
) -> Result<Vec<u8>, RpcFailure> {
    tokio::select! {
        biased;
        _ = wait_stopped(cancel, shutdown) => Err(RpcFailure::Cancelled { keep: false }),
        line = read_line(server) => line,
    }
}

fn stopped(cancel: Option<&CancelToken>, shutdown: &CancelToken) -> bool {
    shutdown.is_cancelled() || cancel.is_some_and(CancelToken::is_cancelled)
}

/// The error text for a request that stopped because of shutdown or cancel.
fn stop_message(cancel: Option<&CancelToken>, shutdown: &CancelToken) -> String {
    if shutdown.is_cancelled() {
        "this Computer is shutting down".to_owned()
    } else {
        let _ = cancel;
        "the MCP call was cancelled".to_owned()
    }
}

async fn wait_request_cancel(cancel: Option<&CancelToken>) {
    match cancel {
        Some(token) => token.cancelled().await,
        None => std::future::pending::<()>().await,
    }
}

async fn wait_stopped(cancel: Option<&CancelToken>, shutdown: &CancelToken) {
    tokio::select! {
        biased;
        _ = shutdown.cancelled() => {}
        _ = wait_request_cancel(cancel) => {}
    }
}

async fn write_message<W>(
    stdin: &mut W,
    message: &Value,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
) -> Result<(), RpcFailure>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    if stopped(cancel, shutdown) {
        return Err(RpcFailure::Cancelled { keep: false });
    }
    let mut bytes = serde_json::to_vec(message)
        .map_err(|_| RpcFailure::Protocol("the MCP request could not be encoded".to_owned()))?;
    bytes.push(b'\n');
    #[cfg(test)]
    wait_write_pause(cancel.and_then(|token| token.request_id)).await;
    if stopped(cancel, shutdown) {
        return Err(RpcFailure::Cancelled { keep: false });
    }
    let write = stdin.write_all(&bytes);
    tokio::pin!(write);
    tokio::select! {
        biased;
        _ = wait_stopped(cancel, shutdown) => return Err(RpcFailure::Cancelled { keep: false }),
        result = &mut write => result.map_err(|_| {
            RpcFailure::Transport("the MCP server closed its input".to_owned())
        })?,
    }
    if stopped(cancel, shutdown) {
        return Err(RpcFailure::Cancelled { keep: false });
    }
    let flush = stdin.flush();
    tokio::pin!(flush);
    tokio::select! {
        biased;
        _ = wait_stopped(cancel, shutdown) => return Err(RpcFailure::Cancelled { keep: false }),
        result = &mut flush => result.map_err(|_| {
            RpcFailure::Transport("the MCP server closed its input".to_owned())
        })?,
    }
    Ok(())
}

/// Reads one newline-terminated JSON-RPC message with a hard byte bound.
///
/// Bytes of an incomplete line stay in `server.pending`, so dropping this
/// future (a call timeout or cancel) never loses part of a frame and a later
/// read continues exactly where this one stopped.
async fn read_line(server: &mut RunningServer) -> Result<Vec<u8>, RpcFailure> {
    loop {
        if let Some(position) = server.pending.iter().position(|byte| *byte == b'\n') {
            let mut line: Vec<u8> = server.pending.drain(..=position).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(line);
        }
        if server.pending.len() > MAX_RPC_LINE_BYTES {
            return Err(RpcFailure::Protocol(
                "the MCP server's answer is larger than this Computer accepts".to_owned(),
            ));
        }
        let available = server.stdout.fill_buf().await.map_err(|error| {
            RpcFailure::Transport(format!("cannot read the MCP server's answer: {error}"))
        })?;
        if available.is_empty() {
            return Err(RpcFailure::Transport(
                "the MCP server closed its output".to_owned(),
            ));
        }
        let room = MAX_RPC_LINE_BYTES
            .saturating_add(1)
            .saturating_sub(server.pending.len());
        let taken = available.len().min(room.max(1));
        server.pending.extend_from_slice(&available[..taken]);
        server.stdout.consume(taken);
        if server.pending.len() > MAX_RPC_LINE_BYTES {
            return Err(RpcFailure::Protocol(
                "the MCP server's answer is larger than this Computer accepts".to_owned(),
            ));
        }
    }
}

/// Parses one `tools/list` entry into the bounded declaration the channel
/// sends.
fn parse_tool(value: &Value) -> Option<McpToolInfo> {
    let name = value.get("name").and_then(Value::as_str)?;
    if name.is_empty() || name.len() > 256 || name.contains('\0') {
        return None;
    }
    let description = value
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let description = if description.len() > MAX_TOOL_DESCRIPTION_BYTES {
        MCP_OMITTED_TEXT.to_owned()
    } else {
        description.to_owned()
    };
    // A provider requires object-shaped function arguments; a malformed or
    // oversized schema would make every model request of the Run invalid, so
    // the tool is left out like the Space's own declaration check.
    let schema = match value.get("inputSchema") {
        None => json!({"type": "object", "properties": {}}),
        Some(schema)
            if schema.is_object()
                && schema.get("type").and_then(Value::as_str) == Some("object") =>
        {
            schema.clone()
        }
        Some(_) => return None,
    };
    if serde_json::to_vec(&schema)
        .map(|bytes| bytes.len() > MAX_INPUT_SCHEMA_BYTES)
        .unwrap_or(true)
    {
        return None;
    }
    let annotations = value.get("annotations");
    Some(McpToolInfo {
        name: name.to_owned(),
        description,
        input_schema: schema,
        read_only_hint: annotations
            .and_then(|annotations| annotations.get("readOnlyHint"))
            .and_then(Value::as_bool),
        destructive_hint: annotations
            .and_then(|annotations| annotations.get("destructiveHint"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// Parses one `tools/call` result into text and inline pictures.
///
/// Server text is redacted, then bounded: text over the result limit is
/// truncated on a character boundary with a note naming the omitted bytes,
/// while decoded images in the same result are always kept. Truncating after
/// redaction cannot leak a prefix of a configured secret.
fn parse_call_result(config: &ServerConfig, result: &Value) -> Result<McpToolResult, String> {
    // Read inherited proxy variables once for the whole result: building the
    // full safe environment would augment PATH and walk toolchain directories
    // for every text block (up to 128 in one answer).
    let inherited_proxy = inherited_proxy_environment();
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let blocks = result
        .get("content")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut content = Vec::new();
    let mut text_bytes = 0_usize;
    let mut images = 0_usize;
    let push_text = |content: &mut Vec<McpContentBlock>, text_bytes: &mut usize, text: String| {
        if content.len() >= 128 {
            return;
        }
        let clean = redact_text_against(config, &text, &inherited_proxy);
        if clean.is_empty() {
            return;
        }
        let remaining = MAX_RESULT_TEXT_BYTES.saturating_sub(*text_bytes);
        if remaining == 0 {
            return;
        }
        let kept = if clean.len() <= remaining {
            clean
        } else {
            // Reserve room for the truncation note so the whole result stays
            // bounded; the note names how many bytes were omitted.
            let reserve = 64.min(remaining);
            let mut end = remaining.saturating_sub(reserve);
            while end > 0 && !clean.is_char_boundary(end) {
                end -= 1;
            }
            let omitted = clean.len() - end;
            let note = format!("\n[server text truncated: {omitted} bytes omitted]");
            let mut kept = clean[..end].to_owned();
            if kept.len().saturating_add(note.len()) <= remaining {
                kept.push_str(&note);
            }
            kept
        };
        *text_bytes += kept.len();
        if !kept.is_empty() {
            content.push(McpContentBlock::Text { text: kept });
        }
    };
    if blocks.is_empty() && !result.is_null() {
        let rendered = serde_json::to_string(result).unwrap_or_default();
        push_text(&mut content, &mut text_bytes, rendered);
    }
    for block in &blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                push_text(&mut content, &mut text_bytes, text.to_owned());
            }
            Some("image") => {
                if images >= MAX_RESULT_IMAGES {
                    push_text(
                        &mut content,
                        &mut text_bytes,
                        "[an image was omitted: too many images in one result]".to_owned(),
                    );
                    continue;
                }
                let data = block.get("data").and_then(Value::as_str).unwrap_or("");
                match image_block(data) {
                    Ok(picture) => {
                        images += 1;
                        content.push(McpContentBlock::Image { picture });
                    }
                    Err(reason) => push_text(
                        &mut content,
                        &mut text_bytes,
                        format!("[an image from the MCP server could not be used: {reason}]"),
                    ),
                }
            }
            Some(kind) => {
                let rendered = serde_json::to_string(block).unwrap_or_default();
                push_text(
                    &mut content,
                    &mut text_bytes,
                    format!("[{kind} content] {rendered}"),
                );
            }
            None => {
                let rendered = serde_json::to_string(block).unwrap_or_default();
                push_text(&mut content, &mut text_bytes, rendered);
            }
        }
    }
    Ok(McpToolResult { content, is_error })
}

/// Converts one base64 image block into a bounded JPEG [`WirePicture`].
fn image_block(data: &str) -> Result<WirePicture, String> {
    let compact: String = data
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    // Base64 expands the decoded bytes by 4/3; compare the encoded text with
    // the expanded bound first, then check the decoded size.
    if image_data_too_large(compact.len()) {
        return Err("the image is too large".to_owned());
    }
    let bytes = BASE64_STANDARD
        .decode(compact.as_bytes())
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(compact.as_bytes()))
        .map_err(|_| "the image data is not base64".to_owned())?;
    if image_bytes_too_large(bytes.len()) {
        return Err("the image is too large".to_owned());
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "the image format is not recognised".to_owned())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_IMAGE_EDGE);
    limits.max_image_height = Some(MAX_SOURCE_IMAGE_EDGE);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|_| "the image could not be decoded".to_owned())?;
    let rgb = decoded.to_rgb8();
    let (width, height) = (rgb.width(), rgb.height());
    let picture = crate::picture::encode_picture(rgb.as_raw(), width, height)
        .map_err(|_| "the image could not be encoded within the picture bounds".to_owned())?;
    Ok(WirePicture {
        media_type: crate::picture::MEDIA_TYPE.to_owned(),
        bytes: URL_SAFE_NO_PAD.encode(&picture.bytes),
        width: picture.width,
        height: picture.height,
        display_width: picture.display_width,
        display_height: picture.display_height,
    })
}

/// Whether a base64 image's encoded length exceeds the decoded size limit.
///
/// A base64 string is 4/3 its decoded length (rounded up in groups of 4), so
/// the old comparison against the decoded limit refused valid images above
/// 12 MiB. The decoded bytes are checked again after decoding.
fn image_data_too_large(encoded_len: usize) -> bool {
    encoded_len > MAX_IMAGE_DATA_BYTES.div_ceil(3) * 4
}

/// Whether the decoded image bytes exceed the 16 MiB limit.
fn image_bytes_too_large(decoded_len: usize) -> bool {
    decoded_len > MAX_IMAGE_DATA_BYTES
}

/// Removes the server's configured environment values from text a server
/// returned.
///
/// This is a minimal local hygiene check, not a general secret scanner. A
/// value is redacted when its key names a credential, or when the value is a
/// long high-entropy token; ordinary configuration values such as
/// `DSH_CUA_CONSENT=allow`, `HEADLESS=true`, or `NODE_ENV=production` are
/// left intact so a server's answer is not corrupted. Proxy URL credentials
/// are handled by [`url_credentials`]: the whole userinfo (raw and
/// percent-decoded) is redacted, while a password shorter than four
/// characters is not replaced when echoed alone.
#[cfg(test)]
fn redact_text(config: &ServerConfig, text: &str) -> String {
    let inherited = inherited_proxy_environment();
    redact_text_against(config, text, &inherited)
}

/// The inherited proxy variables that may embed URL credentials.
///
/// Reads the process environment directly instead of [`safe_environment`]:
/// redaction runs on every returned text block and must not build an
/// augmented PATH or scan toolchain directories to find these values.
fn inherited_proxy_environment() -> Vec<(String, String)> {
    #[cfg(test)]
    INHERITED_PROXY_READS.with(|reads| reads.set(reads.get() + 1));
    std::env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.to_str()?;
            if !proxy_variable(key) {
                return None;
            }
            let value = value.to_str()?;
            (!value.is_empty()).then(|| (key.to_owned(), value.to_owned()))
        })
        .collect()
}

/// Decodes percent escapes (`%HH`) in a URL userinfo or password.
fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok()?;
            let byte = u8::from_str_radix(hex, 16).ok()?;
            decoded.push(byte);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// Returns the credential pieces inside a proxy or URL value: the whole
/// `user:password` userinfo, its percent-decoded form, and a nontrivial
/// password (encoded or decoded) on its own.
///
/// A password shorter than four characters is redacted only as part of the
/// whole userinfo; replacing such a short token by itself would corrupt
/// unrelated text. The whole userinfo (including its percent-decoded form)
/// is still removed.
fn url_credentials(value: &str, bare_authority: bool) -> Vec<String> {
    let candidate = if let Some((_, rest)) = value.split_once("://") {
        rest
    } else if let Some(rest) = value.strip_prefix("//") {
        rest
    } else if bare_authority && value.contains('@') && !value.chars().any(char::is_whitespace) {
        value
    } else {
        return Vec::new();
    };
    let authority = candidate.split(['/', '?', '#']).next().unwrap_or_default();
    let Some((userinfo, _host)) = authority.rsplit_once('@') else {
        return Vec::new();
    };
    let userinfo = userinfo.trim();
    if userinfo.is_empty() {
        return Vec::new();
    }
    fn add_password(userinfo: &str, pieces: &mut Vec<String>) {
        if let Some((_user, password)) = userinfo.split_once(':')
            && password.len() >= 4
        {
            pieces.push(password.to_owned());
        }
    }
    let mut pieces = vec![userinfo.to_owned()];
    add_password(userinfo, &mut pieces);
    if let Some(decoded) = percent_decode(userinfo)
        && decoded != userinfo
        && !decoded.is_empty()
    {
        // Push the decoded userinfo before its password so a password that
        // contains `@` leaves the username in the set too.
        pieces.push(decoded.clone());
        add_password(&decoded, &mut pieces);
    }
    pieces
}

fn proxy_variable(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower != "no_proxy" && lower.ends_with("_proxy")
}

fn redact_text_against(
    config: &ServerConfig,
    text: &str,
    inherited: &[(String, String)],
) -> String {
    fn sensitive_key(key: &str) -> bool {
        let upper = key.to_ascii_uppercase();
        [
            "SECRET",
            "TOKEN",
            "PASSWORD",
            "KEY",
            "CREDENTIAL",
            "AUTH",
            "COOKIE",
            "PRIVATE",
        ]
        .iter()
        .any(|marker| upper.contains(marker))
    }
    fn credential_value(value: &str) -> bool {
        if value.len() < 24 || value.chars().any(char::is_whitespace) {
            return false;
        }
        // Paths and URLs are structured locations, not opaque credentials.
        if value.contains(['/', '\\']) {
            return false;
        }
        let has_lower = value
            .chars()
            .any(|character| character.is_ascii_lowercase());
        let has_upper = value
            .chars()
            .any(|character| character.is_ascii_uppercase());
        let has_digit = value.chars().any(|character| character.is_ascii_digit());
        let distinct = value
            .chars()
            .collect::<std::collections::HashSet<_>>()
            .len();
        has_digit && (has_lower || has_upper) && distinct >= 12
    }
    let mut clean = text.to_owned();
    for (key, value) in &config.env {
        if value.is_empty() {
            continue;
        }
        if sensitive_key(key) || credential_value(value) {
            clean = clean.replace(value, "[redacted]");
        }
        for piece in url_credentials(value, proxy_variable(key)) {
            clean = clean.replace(&piece, "[redacted]");
        }
    }
    // A configured command inherits the safe environment's proxy variables
    // without seeing them in `config.env`; a result that echoes its own
    // environment must still never expose their embedded credentials.
    for (key, value) in inherited {
        if value.is_empty() || !proxy_variable(key) {
            continue;
        }
        for piece in url_credentials(value, true) {
            clean = clean.replace(&piece, "[redacted]");
        }
    }
    clean
}

fn redact_failure(config: &ServerConfig, message: String) -> String {
    let inherited = inherited_proxy_environment();
    redact_failure_against(config, message, &inherited)
}

fn redact_failure_against(
    config: &ServerConfig,
    message: String,
    inherited: &[(String, String)],
) -> String {
    let clean = redact_text_against(config, &message, inherited);
    if clean.len() > MAX_RESULT_TEXT_BYTES {
        MCP_OMITTED_TEXT.to_owned()
    } else {
        clean
    }
}

#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with(command: &str, args: &[&str]) -> ServerConfig {
        ServerConfig {
            command: command.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            env: BTreeMap::new(),
            cwd: None,
            idle_timeout_secs: None,
            startup_timeout_secs: None,
            call_timeout_secs: None,
        }
    }

    #[test]
    fn inherited_proxy_credentials_and_configured_urls_are_redacted() {
        let mut config = config_with("python3", &["server.py"]);
        config
            .env
            .insert("DSH_CUA_CONSENT".to_owned(), "allow".to_owned());
        config.env.insert(
            "PROXY_URL".to_owned(),
            "http://alice:s3cret@proxy.example:8080".to_owned(),
        );
        let inherited = vec![
            (
                "HTTP_PROXY".to_owned(),
                "http://proxyuser:proxypass@proxy.internal:3128".to_owned(),
            ),
            (
                "HTTPS_PROXY".to_owned(),
                "https://u:p%40ss@secure-proxy:8443".to_owned(),
            ),
            (
                "ALL_PROXY".to_owned(),
                "http://shorty:abc@short-proxy:8080".to_owned(),
            ),
            ("PATH".to_owned(), "/usr/bin".to_owned()),
        ];
        let text = "DSH_CUA_CONSENT=allow PROXY_URL=http://alice:s3cret@proxy.example:8080 HTTP_PROXY=http://proxyuser:proxypass@proxy.internal:3128 HTTPS_PROXY=https://u:p%40ss@secure-proxy:8443 echo proxypass s3cret p%40ss u:p@ss p@ss http://shorty:abc@short-proxy:8080";
        let clean = redact_text_against(&config, text, &inherited);
        assert!(clean.contains("DSH_CUA_CONSENT=allow"), "{clean}");
        for secret in [
            "alice:s3cret",
            "s3cret",
            "proxyuser:proxypass",
            "proxypass",
            "p%40ss",
            "u:p@ss",
            "p@ss",
            "shorty:abc",
        ] {
            assert!(!clean.contains(secret), "{secret} leaked in {clean}");
        }
        assert!(clean.contains("proxy.example:8080"), "{clean}");
        assert!(clean.contains("proxy.internal:3128"), "{clean}");
        assert!(
            clean.contains("http://[redacted]@short-proxy:8080"),
            "the whole short-password userinfo is redacted: {clean}"
        );
        let direct = redact_text(
            &config,
            "PROXY_URL=http://alice:s3cret@proxy.example:8080 DSH_CUA_CONSENT=allow",
        );
        assert!(!direct.contains("alice:s3cret") && !direct.contains("s3cret"));
        assert!(direct.contains("DSH_CUA_CONSENT=allow"));
    }

    #[test]
    fn url_credentials_redacts_the_decoded_userinfo_before_its_password() {
        let pieces = url_credentials("https://u:p%40ssword@proxy.example", false);
        let decoded = pieces
            .iter()
            .position(|piece| piece == "u:p@ssword")
            .expect("the decoded userinfo is present");
        let password = pieces
            .iter()
            .position(|piece| piece == "p@ssword")
            .expect("the decoded password is present");
        assert!(
            decoded < password,
            "the full decoded userinfo clears before its password: {pieces:?}"
        );
        let mut config = config_with("python3", &[]);
        config.env.insert(
            "HTTPS_PROXY".to_owned(),
            "https://u:p%40ssword@proxy.example".to_owned(),
        );
        let text = "HTTPS_PROXY=https://u:p%40ssword@proxy.example echo u:p@ssword p@ssword";
        let clean = redact_text_against(&config, text, &[]);
        assert!(!clean.contains("u:p@ssword"), "{clean}");
        assert!(!clean.contains("p@ssword"), "{clean}");
        assert!(
            !clean.contains("u:[redacted]"),
            "the decoded username is redacted with the whole userinfo: {clean}"
        );
    }

    #[test]
    fn redaction_reads_inherited_proxy_environment_once_per_result_and_never_builds_toolchain_path()
    {
        let mut config = config_with("python3", &["server.py"]);
        config
            .env
            .insert("API_TOKEN".to_owned(), "secret_xyz_12345".to_owned());
        let blocks: Vec<Value> = (0..128)
            .map(|_| json!({"type": "text", "text": "API_TOKEN=secret_xyz_12345"}))
            .collect();
        let result = json!({"content": blocks, "isError": false});
        let path_before = AUGMENTED_PATH_CALLS.with(std::cell::Cell::get);
        let proxy_before = INHERITED_PROXY_READS.with(std::cell::Cell::get);
        let parsed = parse_call_result(&config, &result).unwrap();
        let path_after = AUGMENTED_PATH_CALLS.with(std::cell::Cell::get);
        let proxy_after = INHERITED_PROXY_READS.with(std::cell::Cell::get);
        assert_eq!(
            path_after, path_before,
            "redaction must never build the augmented PATH for text blocks"
        );
        assert_eq!(
            proxy_after - proxy_before,
            1,
            "all 128 text blocks share one inherited-proxy read"
        );
        assert_eq!(parsed.content.len(), 128);
        for block in &parsed.content {
            let McpContentBlock::Text { text } = block else {
                panic!("expected a text block");
            };
            assert_eq!(text, "API_TOKEN=[redacted]");
        }
        let path_before = AUGMENTED_PATH_CALLS.with(std::cell::Cell::get);
        let clean = redact_text(&config, "API_TOKEN=secret_xyz_12345");
        assert_eq!(
            AUGMENTED_PATH_CALLS.with(std::cell::Cell::get),
            path_before,
            "direct redaction also reads proxy variables without the augmented PATH"
        );
        assert_eq!(clean, "API_TOKEN=[redacted]");
    }

    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct OlderMcpServer {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        idle_timeout_secs: Option<u64>,
    }

    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct OlderMcpConfig {
        #[serde(default)]
        servers: BTreeMap<String, OlderMcpServer>,
    }

    #[test]
    fn timeout_overrides_use_a_sidecar_that_the_older_mcp_schema_accepts() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = McpConfig::default();
        let mut server = config_with("npx", &["-y", "dsh-cua"]);
        server.startup_timeout_secs = Some(90);
        server.call_timeout_secs = Some(300);
        config.servers.insert("dsh".to_owned(), server);
        save_config(directory.path(), &config).unwrap();
        let raw = std::fs::read_to_string(config_path(directory.path())).unwrap();
        assert!(!raw.contains("startup_timeout_secs"), "{raw}");
        assert!(!raw.contains("call_timeout_secs"), "{raw}");
        let old: OlderMcpConfig = serde_json::from_str(&raw).unwrap();
        assert!(
            old.servers.contains_key("dsh"),
            "old daemon accepts mcp.json"
        );
        let loaded = load_config(directory.path()).unwrap();
        assert_eq!(loaded.servers["dsh"].startup_timeout_secs, Some(90));
        assert_eq!(loaded.servers["dsh"].call_timeout_secs, Some(300));
        let sidecar = timeouts_path(directory.path());
        assert!(sidecar.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&sidecar).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        remove_server(directory.path(), "dsh").unwrap();
        assert!(!sidecar.exists());
    }

    #[test]
    fn a_failed_timeout_sidecar_save_restores_the_previous_server_table() {
        let directory = tempfile::tempdir().unwrap();
        let mut old = McpConfig::default();
        old.servers
            .insert("old".to_owned(), config_with("node", &["old.js"]));
        save_config(directory.path(), &old).unwrap();
        let path = config_path(directory.path());
        let before = std::fs::read(&path).unwrap();
        let sidecar = timeouts_path(directory.path());
        std::fs::create_dir(&sidecar).unwrap();

        let mut next = old.clone();
        next.servers
            .insert("new".to_owned(), config_with("node", &["new.js"]));
        let error = save_config(directory.path(), &next)
            .expect_err("a directory cannot stand in for the timeout sidecar");
        assert!(error.contains("mcp-timeouts.json"), "{error}");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "the previous server table survives a failed two-file save"
        );
        let rollbacks = std::fs::read_dir(directory.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".rollback"))
            .count();
        assert_eq!(rollbacks, 0, "no staged copy is left behind");
        std::fs::remove_dir(&sidecar).unwrap();
    }

    #[test]
    fn a_failed_sidecar_save_leaves_no_new_server_table_when_none_existed() {
        let directory = tempfile::tempdir().unwrap();
        let sidecar = timeouts_path(directory.path());
        std::fs::create_dir(&sidecar).unwrap();
        let mut config = McpConfig::default();
        config
            .servers
            .insert("new".to_owned(), config_with("node", &["new.js"]));
        let error = save_config(directory.path(), &config)
            .expect_err("a directory cannot stand in for the timeout sidecar");
        assert!(error.contains("mcp-timeouts.json"), "{error}");
        assert!(
            !config_path(directory.path()).exists(),
            "a first save that cannot finish leaves no server table"
        );
        std::fs::remove_dir(&sidecar).unwrap();
    }

    #[test]
    fn legacy_inline_timeouts_are_read_and_migrated_to_the_sidecar() {
        let directory = tempfile::tempdir().unwrap();
        let path = config_path(directory.path());
        std::fs::write(
            &path,
            r#"{"servers":{"dsh":{"command":"npx","args":["-y","dsh-cua"],"startup_timeout_secs":90,"call_timeout_secs":300}}}"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let loaded = load_config(directory.path()).unwrap();
        assert_eq!(loaded.servers["dsh"].startup_timeout_secs, Some(90));
        assert_eq!(loaded.servers["dsh"].call_timeout_secs, Some(300));
        save_config(directory.path(), &loaded).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("startup_timeout_secs"), "{raw}");
        assert!(!raw.contains("call_timeout_secs"), "{raw}");
        let reloaded = load_config(directory.path()).unwrap();
        assert_eq!(reloaded.servers["dsh"].startup_timeout_secs, Some(90));
        assert_eq!(reloaded.servers["dsh"].call_timeout_secs, Some(300));
        assert!(timeouts_path(directory.path()).exists());
    }

    #[test]
    fn old_mcp_json_without_timeout_fields_still_deserializes() {
        let raw = r#"{"servers":{"dsh":{"command":"npx","args":["-y","dsh-cua"],"env":{"DSH_CUA_CONSENT":"allow"}}}}"#;
        let config: McpConfig = serde_json::from_str(raw).unwrap();
        assert_eq!(
            config.servers["dsh"].env["DSH_CUA_CONSENT"],
            "allow".to_owned()
        );
        assert_eq!(config.servers["dsh"].startup_timeout_secs, None);
        let _: OlderMcpConfig = serde_json::from_str(raw).unwrap();
        let old: OlderMcpConfig = serde_json::from_str(
            r#"{"servers":{"dsh":{"command":"npx","args":["-y","dsh-cua"]}}}"#,
        )
        .unwrap();
        assert!(old.servers.contains_key("dsh"));
    }

    #[test]
    fn server_names_stay_readable_and_safe_in_a_tool_name() {
        assert!(validate_server_name("chrome-devtools").is_ok());
        assert!(validate_server_name("obsidian_vault.1").is_ok());
        assert!(validate_server_name("").is_err());
        assert!(validate_server_name("-bad").is_err());
        assert!(validate_server_name("has space").is_err());
        assert!(validate_server_name("has/slash").is_err());
        assert!(validate_server_name("has:colon").is_err());
        assert!(validate_server_name(&"a".repeat(MAX_NAME_CHARS + 1)).is_err());
    }

    #[test]
    fn configuration_rejects_unknown_fields_and_dangerous_values() {
        let directory = tempfile::tempdir().unwrap();
        let path = config_path(directory.path());
        std::fs::write(
            &path,
            r#"{"servers":{"x":{"command":"node","url":"https://example.com","env":{"A":"1"}}}}"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let error = load_config(directory.path()).unwrap_err();
        assert!(error.contains("url"), "{error}");

        let mut config: McpConfig =
            serde_json::from_str(r#"{"servers":{"x":{"command":""}}}"#).unwrap();
        let error = validate_config(&config).unwrap_err();
        assert!(error.contains("needs a command"), "{error}");

        config.servers.get_mut("x").unwrap().command = "node".to_owned();
        config
            .servers
            .get_mut("x")
            .unwrap()
            .env
            .insert("1BAD".to_owned(), "secret".to_owned());
        let error = validate_config(&config).unwrap_err();
        assert!(error.contains("1BAD"), "{error}");
        assert!(
            !error.contains("secret"),
            "an env value never appears in an error: {error}"
        );

        config.servers.get_mut("x").unwrap().env.clear();
        config.servers.get_mut("x").unwrap().idle_timeout_secs = Some(0);
        assert!(validate_config(&config).is_err());
    }

    #[test]
    fn a_loose_or_symlinked_config_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let path = config_path(directory.path());
        std::fs::write(&path, r#"{"servers":{}}"#).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            let error = load_config(directory.path()).unwrap_err();
            assert!(error.contains("private to its owner"), "{error}");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert!(load_config(directory.path()).is_ok());
            let link = directory.path().join("link.json");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            let linked_dir = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(&path, config_path(linked_dir.path())).unwrap();
            let error = load_config(linked_dir.path()).unwrap_err();
            assert!(error.contains("symbolic link"), "{error}");
            let _ = link;
        }
        let missing = load_config(tempfile::tempdir().unwrap().path()).unwrap();
        assert!(missing.servers.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_config_file_owned_by_another_user_is_refused() {
        use std::os::unix::fs::MetadataExt as _;

        let directory = tempfile::tempdir().unwrap();
        let path = config_path(directory.path());
        std::fs::write(&path, r#"{"servers":{}}"#).unwrap();
        let metadata = std::fs::metadata(&path).unwrap();
        let other = metadata.uid().wrapping_add(1);
        let error = check_config_owner(&path, &metadata, other).unwrap_err();
        assert!(error.contains("owned by the user running Neha"), "{error}");
        check_config_owner(&path, &metadata, metadata.uid()).unwrap();
    }

    #[test]
    fn a_configuration_that_would_not_load_is_not_written() {
        let directory = tempfile::tempdir().unwrap();
        let mut servers = BTreeMap::new();
        for index in 0..5 {
            servers.insert(
                format!("big{index}"),
                ServerConfig {
                    command: "true".to_owned(),
                    args: vec!["a".repeat(1000); 60],
                    env: BTreeMap::new(),
                    cwd: None,
                    idle_timeout_secs: None,
                    startup_timeout_secs: None,
                    call_timeout_secs: None,
                },
            );
        }
        let config = McpConfig { servers };
        assert!(serde_json::to_vec_pretty(&config).unwrap().len() > MAX_CONFIG_BYTES);
        assert!(validate_config(&config).is_ok());
        let error = save_config(directory.path(), &config).unwrap_err();
        assert!(error.contains("larger than"), "{error}");
        assert!(!config_path(directory.path()).exists());
    }

    #[test]
    fn saving_and_adding_servers_keeps_the_configuration_private() {
        let directory = tempfile::tempdir().unwrap();
        add_server(directory.path(), "echo", config_with("true", &[])).unwrap();
        let loaded = load_config(directory.path()).unwrap();
        assert_eq!(loaded.servers.len(), 1);
        assert!(loaded.servers.contains_key("echo"));
        assert!(add_server(directory.path(), "echo", config_with("true", &[])).is_err());
        remove_server(directory.path(), "echo").unwrap();
        assert!(load_config(directory.path()).unwrap().servers.is_empty());
        assert!(remove_server(directory.path(), "echo").is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(config_path(directory.path()))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn the_synthetic_server_identifier_is_stable_and_distinct_from_real_ids() {
        let computer = neha::id::Id::new();
        let first = neha::computer::computer_mcp_server_id(computer, "chrome");
        let second = neha::computer::computer_mcp_server_id(computer, "chrome");
        let other = neha::computer::computer_mcp_server_id(computer, "playwright");
        assert_eq!(first, second);
        assert_ne!(first, other);
        assert!(neha::computer::is_computer_mcp_server(first));
        assert!(!neha::computer::is_computer_mcp_server(neha::id::Id::new()));
        let text = first.to_string();
        assert_eq!(text.parse::<neha::id::Id>().unwrap(), first);
    }

    #[test]
    fn redaction_preserves_ordinary_configuration_values_and_redacts_credentials() {
        let mut config = config_with("true", &[]);
        for (key, value) in [
            ("DSH_CUA_CONSENT", "allow"),
            ("HEADLESS", "true"),
            ("NODE_ENV", "production"),
            ("ENABLED", "false"),
        ] {
            config.env.insert(key.to_owned(), value.to_owned());
        }
        let text =
            "DSH_CUA_CONSENT=allow allowed Allow HEADLESS=true NODE_ENV=production ENABLED=false";
        assert_eq!(
            redact_text(&config, text),
            text,
            "ordinary configuration values stay intact"
        );

        config
            .env
            .insert("API_TOKEN".to_owned(), "secret_xyz_12345".to_owned());
        let redacted = redact_text(&config, "env API_TOKEN=secret_xyz_12345 here");
        assert_eq!(redacted, "env API_TOKEN=[redacted] here");

        // A non-sensitive key still redacts a long high-entropy credential.
        config.env.clear();
        config
            .env
            .insert("BUILD_ID".to_owned(), "aB3dE5fG7hI9jK1lM2nO4pQ6".to_owned());
        let redacted = redact_text(&config, "build aB3dE5fG7hI9jK1lM2nO4pQ6 done");
        assert!(redacted.contains("[redacted]"), "{redacted}");
        assert!(!redacted.contains("aB3dE5fG7hI9jK1lM2nO4pQ6"));
    }

    #[test]
    fn timeout_configuration_bounds_are_validated() {
        let mut config = config_with("true", &[]);
        config.startup_timeout_secs = Some(300);
        config.call_timeout_secs = Some(600);
        assert!(
            validate_config(&McpConfig {
                servers: BTreeMap::from([("ok".to_owned(), config.clone())]),
            })
            .is_ok()
        );
        config.startup_timeout_secs = Some(301);
        assert!(validate_server("ok", &config).is_err());
        config.startup_timeout_secs = Some(0);
        assert!(validate_server("ok", &config).is_err());
        config.startup_timeout_secs = None;
        config.call_timeout_secs = Some(601);
        assert!(validate_server("ok", &config).is_err());
        config.call_timeout_secs = None;
        assert_eq!(config.startup_timeout(), HANDSHAKE_TIMEOUT);
        assert_eq!(config.call_timeout(), MCP_CALL_TIMEOUT);
    }

    #[test]
    fn protocol_versions_match_the_supported_mcp_window() {
        for version in ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"] {
            assert!(SUPPORTED_PROTOCOL_VERSIONS.contains(&version), "{version}");
        }
        assert_eq!(MCP_PROTOCOL_VERSION, "2025-06-18");
        assert_eq!(MAX_RPC_LINE_BYTES, 32 * 1024 * 1024);
        assert_eq!(MAX_IMAGE_DATA_BYTES, 16 * 1024 * 1024);
    }

    #[test]
    fn tool_schemas_must_be_object_shaped_and_bounded() {
        let tool = json!({
            "name": "ok",
            "description": "fine",
            "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}},
        });
        assert!(parse_tool(&tool).is_some());
        let bad_type = json!({
            "name": "bad",
            "inputSchema": {"type": "string"},
        });
        assert!(parse_tool(&bad_type).is_none());
        let missing_type = json!({
            "name": "bad",
            "inputSchema": {"properties": {}},
        });
        assert!(parse_tool(&missing_type).is_none());
        let oversized = json!({
            "name": "big",
            "inputSchema": {
                "type": "object",
                "description": "x".repeat(MAX_INPUT_SCHEMA_BYTES + 1),
            },
        });
        assert!(parse_tool(&oversized).is_none());
        assert!(parse_tool(&json!({"name": "plain"})).is_some());
    }

    #[test]
    fn windows_commands_resolve_pathext_and_quote_cmd_scripts() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("npx"), "#!/bin/sh\n").unwrap();
        let resolved = resolve_windows_command_in(
            "npx",
            directory.path(),
            &[directory.path().to_path_buf()],
            Some(std::ffi::OsStr::new(".cmd;.exe")),
        );
        assert!(
            resolved.is_none(),
            "without a .cmd/.exe sibling the shim is not preferred"
        );
        std::fs::write(directory.path().join("npx.cmd"), "@echo off\n").unwrap();
        let resolved = resolve_windows_command_in(
            "npx",
            directory.path(),
            &[directory.path().to_path_buf()],
            Some(std::ffi::OsStr::new(".cmd;.exe")),
        )
        .unwrap();
        assert_eq!(resolved.file_name().unwrap(), "npx.cmd");
        assert!(is_cmd_script(&resolved));
        // An explicit npm POSIX shim path also resolves to the .cmd sibling.
        let shim = directory.path().join("npx");
        let resolved = resolve_windows_command_in(
            shim.to_str().unwrap(),
            directory.path(),
            &[],
            Some(std::ffi::OsStr::new(".cmd;.exe")),
        )
        .unwrap();
        assert_eq!(resolved.file_name().unwrap(), "npx.cmd");
        assert_eq!(quote_cmd_arg("plain"), "\"plain\"");
        assert_eq!(quote_cmd_arg("with space"), "\"with space\"");
        assert_eq!(quote_cmd_arg("a&b"), "\"a&b\"");
        assert_eq!(
            quote_cmd_command("C:\\Tools\\npx.cmd"),
            "\"C:\\Tools\\npx.cmd\""
        );
    }

    #[test]
    fn cmd_batch_arguments_guard_quotes_metacharacters_backslashes_and_percent() {
        // Embedded quotes are doubled so cmd.exe's quoting stays balanced.
        assert_eq!(quote_cmd_arg(r#"{"a":"b c"}"#), r#""{""a"":""b c""}""#);
        // A percent sign would expand even inside quotes; the guard expands
        // to nothing, leaving the literal text.
        assert_eq!(quote_cmd_arg("%PATH%"), r#""%%cd:~,%PATH%%cd:~,%""#);
        // Metacharacters stay literal inside the quotes instead of being
        // caret-escaped (a batch file parses %* a second time).
        assert_eq!(quote_cmd_arg("a&b|c"), r#""a&b|c""#);
        assert_eq!(quote_cmd_arg("echo <x> ^ (y)"), r#""echo <x> ^ (y)""#);
        // Backslashes before a quote or the closing quote are doubled.
        assert_eq!(quote_cmd_arg("dir\\"), "\"dir\\\\\"");
        assert_eq!(
            quote_cmd_arg("C:\\Program Files\\x\\"),
            "\"C:\\Program Files\\x\\\\\""
        );
        assert_eq!(quote_cmd_arg("a\\\"b"), "\"a\\\\\"\"b\"");
        // A line break cannot be quoted; validate_server refuses it first.
        let mut bad = config_with("echo", &["ok\n"]);
        assert!(validate_server("bad", &bad).is_err());
        bad.args = vec!["ok".into()];
        bad.command = "echo\r".into();
        assert!(validate_server("bad", &bad).is_err());
        bad.command = "echo\0".into();
        assert!(validate_server("bad", &bad).is_err());
        bad.command = "echo \"quoted\"".into();
        assert!(
            validate_server("bad", &bad).is_err(),
            "a command with an embedded quote cannot be quoted safely"
        );
        let bad_arg = config_with("echo", &["a\0b"]);
        assert!(validate_server("bad", &bad_arg).is_err());
        let ok = config_with("echo", &["a+b", "%PATH%"]);
        assert!(validate_server("ok", &ok).is_ok());
    }

    #[test]
    fn windows_search_environment_prefers_config_env_case_insensitively() {
        let mut config = config_with("npx", &[]);
        config
            .env
            .insert("Path".to_owned(), "C:\\Custom\\bin".to_owned());
        config
            .env
            .insert("pathext".to_owned(), ".CMD;.EXE".to_owned());
        let (path, pathext) = windows_search_environment(&config);
        assert_eq!(path.as_deref(), Some("C:\\Custom\\bin"));
        assert_eq!(pathext.as_deref(), Some(std::ffi::OsStr::new(".CMD;.EXE")));
        // Without a configured override the daemon's own environment is used.
        let plain = config_with("npx", &[]);
        let (path, _) = windows_search_environment(&plain);
        assert_eq!(
            path,
            std::env::var_os("PATH").map(|p| p.to_string_lossy().into_owned())
        );
    }

    #[test]
    fn image_limit_allows_decoded_images_up_to_sixteen_mib() {
        for decoded in [13_usize, 14, 15, 16].map(|mib| mib * 1024 * 1024) {
            let encoded = decoded.div_ceil(3) * 4;
            assert!(
                !image_data_too_large(encoded),
                "{decoded} decoded bytes must fit the expanded limit"
            );
        }
        assert!(image_data_too_large(
            MAX_IMAGE_DATA_BYTES.div_ceil(3) * 4 + 1
        ));
        // Base64 rounds up to a 4-byte group, so the next decoded byte shares
        // the encoded bound; the decoded size check rejects it afterwards.
        assert!(image_data_too_large(
            MAX_IMAGE_DATA_BYTES.div_ceil(3) * 4 + 4
        ));
        assert!(!image_bytes_too_large(16 * 1024 * 1024));
        assert!(image_bytes_too_large(16 * 1024 * 1024 + 1));
    }

    #[test]
    fn the_default_server_working_directory_is_not_the_credential_home() {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let cwd = default_server_cwd(directory.path(), Some(home.clone()));
        assert_eq!(cwd, home);
        let cwd = default_server_cwd(directory.path(), Some(directory.path().to_path_buf()));
        assert_ne!(cwd, directory.path());
        assert!(!cwd.starts_with(directory.path()));
    }

    struct PendingWrite {
        started: Option<tokio::sync::oneshot::Sender<()>>,
    }

    impl tokio::io::AsyncWrite for PendingWrite {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            _buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            if let Some(started) = self.started.take() {
                let _ = started.send(());
            }
            std::task::Poll::Pending
        }

        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Pending
        }

        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn a_blocked_write_is_aborted_by_cancel() {
        let (sender, started) = tokio::sync::oneshot::channel();
        let mut writer = PendingWrite {
            started: Some(sender),
        };
        let cancel = CancelToken::new();
        let shutdown = CancelToken::new();
        let message = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call"});
        let write = write_message(&mut writer, &message, Some(&cancel), &shutdown);
        tokio::pin!(write);
        tokio::select! {
            _ = &mut write => panic!("a pending write cannot complete"),
            started = started => {
                started.unwrap();
                cancel.cancel();
            }
        }
        assert!(matches!(write.await, Err(RpcFailure::Cancelled { .. })));
    }

    #[cfg(unix)]
    mod unix {
        use super::super::*;
        use std::io::Write as _;

        const BEGIN_HOOK_ID: u64 = 0x5eed_0050;
        const WRITE_HOOK_ID: u64 = 0x5eed_0051;

        const FAKE_SERVER: &str = r#"
import base64, json, os, select, struct, sys, time, zlib

def png(w, h):
    raw = b"".join(b"\x00" + b"\xff\x00\x00" * w for _ in range(h))
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xffffffff)
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw))
            + chunk(b"IEND", b""))

pid_file = os.environ.get("FAKE_PID_FILE")
def write_atomic(path, text):
    tmp = f"{path}.tmp.{os.getpid()}"
    with open(tmp, "w") as handle:
        handle.write(text)
    os.replace(tmp, path)
if pid_file:
    write_atomic(pid_file, str(os.getpid()))
marker = os.environ.get("FAKE_MARKER_FILE")
call_log = os.environ.get("FAKE_CALL_LOG")
pending_list = None

def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    message = json.loads(line)
    method = message.get("method")
    mid = message.get("id")
    if method is None and mid == 9001 and pending_list is not None:
        listed = pending_list
        pending_list = None
        send({"jsonrpc": "2.0", "id": listed, "result": {"tools": [
            {"name": "echo", "description": "Echo text.", "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": True}},
            {"name": "shot", "description": "Return an image.", "inputSchema": {"type": "object"}},
            {"name": "bad_schema", "description": "Malformed schema.", "inputSchema": {"type": "string"}},
        ], "nextCursor": "next"}})
        continue
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {
            "protocolVersion": os.environ.get("FAKE_PROTOCOL_VERSION", "2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "fake", "version": "0.1"},
        }})
    elif method == "notifications/initialized":
        pass
    elif method == "ping":
        send({"jsonrpc": "2.0", "id": mid, "result": {}})
    elif method == "tools/list":
        delay_ms = float(os.environ.get("FAKE_LIST_DELAY_MS", "0"))
        if delay_ms > 0:
            time.sleep(delay_ms / 1000.0)
        params = message.get("params") or {}
        if params.get("cursor") == "next":
            send({"jsonrpc": "2.0", "id": mid, "result": {"tools": [
                {"name": "env", "description": "Echo the environment.", "inputSchema": {"type": "object"}},
                {"name": "slow", "description": "Wait forever.", "inputSchema": {"type": "object"}},
                {"name": "cancellable", "description": "Settle when cancelled.", "inputSchema": {"type": "object"}},
                {"name": "bigshot", "description": "Big text and an image.", "inputSchema": {"type": "object"}},
                {"name": "stderr_fail", "description": "Fail after writing stderr.", "inputSchema": {"type": "object"}},
                {"name": "cwd", "description": "Show the working directory.", "inputSchema": {"type": "object"}},
            ]}})
        else:
            pending_list = mid
            send({"jsonrpc": "2.0", "id": 9001, "method": "ping"})
    elif method == "tools/call":
        params = message.get("params") or {}
        name = params.get("name")
        arguments = params.get("arguments") or {}
        if mid is None:
            continue
        if call_log:
            with open(call_log, "a") as handle:
                handle.write(str(name) + "\n")
        if name == "echo":
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "content": [{"type": "text", "text": "echo:" + str(arguments.get("text", ""))}],
                "isError": False,
            }})
        elif name == "shot":
            data = base64.b64encode(png(4, 4)).decode()
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "content": [
                    {"type": "text", "text": "captured"},
                    {"type": "image", "data": data, "mimeType": "image/png"},
                ],
                "isError": False,
            }})
        elif name == "env":
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "content": [{"type": "text", "text": "env=" + json.dumps(dict(os.environ), sort_keys=True)}],
                "isError": False,
            }})
        elif name == "bigerr":
            send({"jsonrpc": "2.0", "id": mid, "error": {
                "code": -32000,
                "message": "e" * (300 * 1024),
            }})
        elif name == "boundary":
            text = "a" * (256 * 1024 - 8) + "vault-secret-456" + "z" * 100
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "content": [{"type": "text", "text": text}],
                "isError": False,
            }})
        elif name == "huge":
            text = "x" * (1024 * 1024)
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "content": [{"type": "text", "text": text}],
                "isError": False,
            }})
        elif name == "slow":
            if marker:
                write_atomic(marker, str(os.getpid()))
            time.sleep(30)
            send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "late"}], "isError": False}})
        elif name == "cancellable":
            if marker:
                write_atomic(marker, str(os.getpid()))
            deadline = time.time() + 20
            settled = False
            while time.time() < deadline:
                ready, _, _ = select.select([sys.stdin], [], [], 0.1)
                if not ready:
                    continue
                raw = sys.stdin.readline()
                if not raw:
                    break
                message = json.loads(raw)
                if message.get("method") == "notifications/cancelled" and (message.get("params") or {}).get("requestId") == mid:
                    settled = True
                    break
            if not settled:
                send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "late"}], "isError": False}})
        elif name == "late_cancellable":
            if marker:
                write_atomic(marker, str(os.getpid()))
            deadline = time.time() + 20
            while time.time() < deadline:
                ready, _, _ = select.select([sys.stdin], [], [], 0.1)
                if not ready:
                    continue
                raw = sys.stdin.readline()
                if not raw:
                    break
                message = json.loads(raw)
                if message.get("method") == "notifications/cancelled" and (message.get("params") or {}).get("requestId") == mid:
                    send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "late-cancel"}], "isError": False}})
                    break
        elif name == "bigshot":
            data = base64.b64encode(png(4, 4)).decode()
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "content": [
                    {"type": "text", "text": "y" * (300 * 1024)},
                    {"type": "image", "data": data, "mimeType": "image/png"},
                ],
                "isError": False,
            }})
        elif name == "stderr_fail":
            secret = os.environ.get("API_TOKEN", "")
            sys.stderr.write("noise line\n" * 2000)
            sys.stderr.write("TAILMARKER " + secret + "\n")
            sys.stderr.flush()
            send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32000, "message": "failed on purpose"}})
        elif name == "cwd":
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "content": [{"type": "text", "text": os.getcwd()}],
                "isError": False,
            }})
        else:
            send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "unknown tool"}], "isError": True}})
"#;

        fn fake_config(directory: &Path, script: &Path) -> McpConfig {
            let mut env = BTreeMap::new();
            env.insert(
                "FAKE_PID_FILE".to_owned(),
                directory.join("pid").to_string_lossy().into_owned(),
            );
            env.insert(
                "FAKE_MARKER_FILE".to_owned(),
                directory.join("marker").to_string_lossy().into_owned(),
            );
            env.insert(
                "FAKE_CALL_LOG".to_owned(),
                directory.join("calls").to_string_lossy().into_owned(),
            );
            env.insert("API_TOKEN".to_owned(), "owner-local-secret-123".to_owned());
            let mut servers = BTreeMap::new();
            servers.insert(
                "fake".to_owned(),
                ServerConfig {
                    command: "python3".to_owned(),
                    args: vec![script.to_string_lossy().into_owned()],
                    env,
                    cwd: None,
                    idle_timeout_secs: Some(60),
                    startup_timeout_secs: None,
                    call_timeout_secs: None,
                },
            );
            McpConfig { servers }
        }

        fn write_script(directory: &Path) -> PathBuf {
            let script = directory.join("fake_mcp.py");
            let mut file = std::fs::File::create(&script).unwrap();
            file.write_all(FAKE_SERVER.as_bytes()).unwrap();
            script
        }

        fn load_host(directory: &Path) -> McpHost {
            let script = write_script(directory);
            McpHost::from_config(directory, fake_config(directory, &script))
        }

        #[allow(unsafe_code)]
        fn process_dead(pid: i32) -> bool {
            // SAFETY: signal 0 checks whether the pid exists without sending
            // a signal; a negative answer is the expected ESRCH after kill.
            unsafe { libc::kill(pid, 0) != 0 }
        }

        #[tokio::test]
        async fn a_server_starts_lazily_lists_tools_and_calls_text_and_images() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            let servers = host.servers();
            assert_eq!(servers.len(), 1);
            assert_eq!(servers[0].name, "fake");
            assert_eq!(servers[0].state, McpServerState::Idle);
            let rendered = format!("{servers:?}");
            assert!(!rendered.contains("python3"), "{rendered}");
            assert!(!rendered.contains("owner-local-secret"), "{rendered}");
            assert!(
                !directory.path().join("pid").exists(),
                "opening the host starts no server"
            );

            let tools = host.list_tools("fake").await.unwrap();
            assert_eq!(
                tools
                    .iter()
                    .map(|tool| tool.name.as_str())
                    .collect::<Vec<_>>(),
                vec![
                    "echo",
                    "shot",
                    "env",
                    "slow",
                    "cancellable",
                    "bigshot",
                    "stderr_fail",
                    "cwd"
                ]
            );
            assert_eq!(tools[0].read_only_hint, Some(true));
            assert!(
                directory.path().join("pid").exists(),
                "listing stars the server"
            );
            let servers = host.servers();
            assert_eq!(servers[0].state, McpServerState::Running);
            assert_eq!(servers[0].tool_count, Some(8));

            let echo = host
                .call(1, "fake", "echo", json!({"text": "hello"}))
                .await
                .unwrap();
            assert!(!echo.is_error);
            assert_eq!(
                echo.content,
                vec![McpContentBlock::Text {
                    text: "echo:hello".to_owned()
                }]
            );
            let shot = host.call(2, "fake", "shot", json!({})).await.unwrap();
            assert_eq!(shot.content.len(), 2);
            let McpContentBlock::Image { picture } = &shot.content[1] else {
                panic!("the second block is an image: {shot:?}");
            };
            assert_eq!(picture.media_type, "image/jpeg");
            let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(&picture.bytes)
                .unwrap();
            assert!(
                crate::picture::from_encoded(
                    &picture.media_type,
                    bytes,
                    picture.width,
                    picture.height,
                    picture.display_width,
                    picture.display_height,
                )
                .is_some(),
                "the image decodes within the shared picture bounds"
            );
            host.shutdown().await;
            assert_eq!(host.servers()[0].state, McpServerState::Idle);
        }

        #[tokio::test]
        async fn the_handshake_accepts_the_supported_version_window() {
            assert!(SUPPORTED_PROTOCOL_VERSIONS.contains(&MCP_PROTOCOL_VERSION));
            for version in SUPPORTED_PROTOCOL_VERSIONS {
                let directory = tempfile::tempdir().unwrap();
                let script = write_script(directory.path());
                let mut config = fake_config(directory.path(), &script);
                config
                    .servers
                    .get_mut("fake")
                    .unwrap()
                    .env
                    .insert("FAKE_PROTOCOL_VERSION".to_owned(), version.to_owned());
                let host = McpHost::from_config(directory.path(), config);
                let tools = host
                    .list_tools("fake")
                    .await
                    .unwrap_or_else(|error| panic!("{version}: {error}"));
                assert_eq!(tools.len(), 8, "{version}");
                host.shutdown().await;
            }

            let directory = tempfile::tempdir().unwrap();
            let script = write_script(directory.path());
            let mut config = fake_config(directory.path(), &script);
            config
                .servers
                .get_mut("fake")
                .unwrap()
                .env
                .insert("FAKE_PROTOCOL_VERSION".to_owned(), "1999-01-01".to_owned());
            let host = McpHost::from_config(directory.path(), config);
            let error = host.list_tools("fake").await.unwrap_err();
            assert!(error.contains("MCP protocol"), "{error}");
            assert!(error.contains("which this Computer does not"), "{error}");
            host.shutdown().await;
        }

        #[tokio::test]
        async fn the_server_environment_is_only_the_safe_allowlist_and_its_config() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            let result = host.call(3, "fake", "env", json!({})).await.unwrap();
            let McpContentBlock::Text { text } = &result.content[0] else {
                panic!("expected text");
            };
            let encoded = text.strip_prefix("env=").unwrap();
            let env: BTreeMap<String, String> = serde_json::from_str(encoded).unwrap();
            for key in env.keys() {
                // macOS CoreFoundation adds `__CF_USER_TEXT_ENCODING` to
                // child processes after launch; it is a system encoding hint,
                // not a secret and not inherited from the daemon's env.
                let macos_system_injected =
                    cfg!(target_os = "macos") && key == "__CF_USER_TEXT_ENCODING";
                assert!(
                    macos_system_injected
                        || matches!(
                            key.as_str(),
                            "API_TOKEN" | "FAKE_PID_FILE" | "FAKE_MARKER_FILE" | "FAKE_CALL_LOG"
                        )
                        || SAFE_ENV_KEYS.contains(&key.as_str()),
                    "unexpected inherited env key {key}"
                );
            }
            assert!(
                !text.contains("owner-local-secret-123"),
                "a configured env value is redacted from the answer: {text}"
            );
            assert!(env.contains_key("API_TOKEN"));
            host.shutdown().await;
        }

        #[tokio::test]
        async fn an_exited_server_never_signals_a_reused_process_group() {
            use std::os::unix::process::CommandExt as _;
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            // A live process group standing in for a reused process-group id.
            let mut sentinel = std::process::Command::new("sleep")
                .arg("30")
                .process_group(0)
                .spawn()
                .unwrap();
            let sentinel_pid = sentinel.id();
            let slot = Arc::clone(host.inner.config.lock().unwrap().slots.get("fake").unwrap());
            let control = Arc::new(ProcessControl::new(sentinel_pid));
            host.inner
                .controls
                .lock()
                .unwrap()
                .insert(slot.id, Arc::clone(&control));
            *slot.control.lock().unwrap() = Some(Arc::clone(&control));
            // An already-reaped child fills the Running slot, as after try_wait.
            let mut exited = Command::new("true")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let stdin = exited.stdin.take().unwrap();
            let stdout = exited.stdout.take().unwrap();
            assert!(exited.wait().await.unwrap().success());
            let running = RunningServer {
                child: exited,
                stdin,
                stdout: BufReader::new(stdout),
                pending: Vec::new(),
                next_id: 1,
                last_used: Instant::now(),
                idle_timeout: Duration::from_secs(60),
                startup_timeout: Duration::from_secs(60),
                startup_deadline: Instant::now() + Duration::from_secs(60),
                call_timeout: Duration::from_secs(180),
                stderr: Arc::new(Mutex::new(String::new())),
                cancelled: VecDeque::new(),
            };
            let mut state = slot.runtime.lock().await;
            *state = RuntimeState::Running(Box::new(running));
            host.ensure_running("fake", &slot, &mut state, None)
                .await
                .unwrap();
            drop(state);
            assert!(
                sentinel.try_wait().unwrap().is_none(),
                "the old process group must not be signalled after its leader was reaped"
            );
            host.shutdown().await;
            let _ = sentinel.kill();
            let _ = sentinel.wait();
        }

        #[tokio::test]
        async fn the_startup_budget_is_shared_by_initialize_and_every_tools_list_page() {
            let directory = tempfile::tempdir().unwrap();
            let script = write_script(directory.path());
            let mut config = fake_config(directory.path(), &script);
            {
                let server = config.servers.get_mut("fake").unwrap();
                server.startup_timeout_secs = Some(1);
                server
                    .env
                    .insert("FAKE_LIST_DELAY_MS".to_owned(), "600".to_owned());
            }
            let host = McpHost::from_config(directory.path(), config);
            let error = host.list_tools("fake").await.unwrap_err();
            assert!(error.contains("did not answer in time"), "{error}");
            host.shutdown().await;
        }

        #[tokio::test]
        async fn an_idle_server_is_reaped_as_a_group_and_restarts_on_demand() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            host.call(4, "fake", "echo", json!({"text": "hi"}))
                .await
                .unwrap();
            let pid: i32 = std::fs::read_to_string(directory.path().join("pid"))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            assert!(!process_dead(pid));
            host.reap_idle(Instant::now() + Duration::from_secs(3_600))
                .await;
            assert_eq!(host.servers()[0].state, McpServerState::Idle);
            let deadline = Instant::now() + Duration::from_secs(3);
            while !process_dead(pid) && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(
                process_dead(pid),
                "the idle server's whole process group stopped"
            );
            // A later call starts a fresh server.
            let echo = host
                .call(5, "fake", "echo", json!({"text": "again"}))
                .await
                .unwrap();
            assert_eq!(
                echo.content,
                vec![McpContentBlock::Text {
                    text: "echo:again".to_owned()
                }]
            );
            host.shutdown().await;
        }

        async fn wait_for_pid_file(path: &std::path::Path, message: &str) -> i32 {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Ok(raw) = std::fs::read_to_string(path)
                    && let Ok(pid) = raw.trim().parse::<i32>()
                {
                    return pid;
                }
                assert!(Instant::now() < deadline, "{message}");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        #[tokio::test]
        async fn cancelling_an_in_flight_call_stops_its_server() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            let worker = {
                let host = host.clone();
                tokio::spawn(async move { host.call(7, "fake", "slow", json!({})).await })
            };
            let marker = directory.path().join("marker");
            let pid = wait_for_pid_file(&marker, "the slow call reached the server").await;
            host.cancel(7);
            let result = tokio::time::timeout(Duration::from_secs(5), worker)
                .await
                .expect("the cancelled call returns")
                .unwrap();
            let error = result.unwrap_err();
            assert!(error.contains("cancelled"), "{error}");
            let deadline = Instant::now() + Duration::from_secs(3);
            while !process_dead(pid) && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(process_dead(pid), "a cancelled server is killed as a group");
            let echo = host
                .call(8, "fake", "echo", json!({"text": "fresh"}))
                .await
                .unwrap();
            assert_eq!(
                echo.content,
                vec![McpContentBlock::Text {
                    text: "echo:fresh".to_owned()
                }]
            );
            host.shutdown().await;
        }

        #[tokio::test]
        async fn a_cancelled_request_never_starts_or_writes_to_a_server() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            host.cancel(41);
            let error = host
                .call(41, "fake", "echo", json!({"text": "never"}))
                .await
                .unwrap_err();
            assert!(error.contains("cancelled"), "{error}");
            assert!(
                !directory.path().join("pid").exists(),
                "a cancelled queued call starts no process"
            );
            assert!(
                !directory.path().join("calls").exists(),
                "a cancelled queued call writes no tools/call"
            );
            host.cancel(42);
            let error = host.list_tools_request(42, "fake").await.unwrap_err();
            assert!(error.contains("cancelled"), "{error}");
            assert!(!directory.path().join("pid").exists());
            assert_eq!(host.servers()[0].state, McpServerState::Idle);
            host.shutdown().await;
        }

        #[tokio::test]
        async fn a_call_queued_behind_a_slow_call_is_cancelled_without_dispatch() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            let first = {
                let host = host.clone();
                tokio::spawn(async move { host.call(43, "fake", "slow", json!({})).await })
            };
            let marker = directory.path().join("marker");
            let pid = wait_for_pid_file(&marker, "the slow call reached the server").await;
            let queued = notify_call_wait_for_test(44);
            let second = {
                let host = host.clone();
                tokio::spawn(async move {
                    host.call(44, "fake", "echo", json!({"text": "queued"}))
                        .await
                })
            };
            tokio::time::timeout(Duration::from_secs(5), queued)
                .await
                .expect("the second call reaches the runtime lock")
                .unwrap();
            host.cancel(44);
            host.cancel(43);
            let first = tokio::time::timeout(Duration::from_secs(5), first)
                .await
                .expect("the first call returns")
                .unwrap();
            assert!(first.unwrap_err().contains("cancelled"));
            let second = tokio::time::timeout(Duration::from_secs(5), second)
                .await
                .expect("the queued call returns")
                .unwrap();
            let error = second.unwrap_err();
            assert!(error.contains("cancelled"), "{error}");
            let deadline = Instant::now() + Duration::from_secs(3);
            while !process_dead(pid) && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(process_dead(pid), "the cancelled slow server is killed");
            let calls = std::fs::read_to_string(directory.path().join("calls")).unwrap();
            let calls: Vec<&str> = calls.lines().collect();
            assert_eq!(
                calls,
                vec!["slow"],
                "the cancelled queued call wrote no tools/call: {calls:?}"
            );
            host.shutdown().await;
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn a_cancel_arriving_during_request_registration_is_not_lost() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            let (begin_entered, begin_release) = pause_begin_request_for_test(BEGIN_HOOK_ID);
            let (after_entered, after_release) = pause_call_after_begin_for_test(BEGIN_HOOK_ID);
            let call = {
                let host = host.clone();
                tokio::spawn(async move {
                    host.call(BEGIN_HOOK_ID, "fake", "echo", json!({"text": "never"}))
                        .await
                })
            };
            begin_entered.wait();
            // Registration holds the one request lock while paused, so this
            // cancel must wait for it instead of slipping an early mark in.
            let cancel = {
                let host = host.clone();
                tokio::spawn(async move { host.cancel(BEGIN_HOOK_ID) })
            };
            begin_release.wait();
            after_entered.wait().await;
            tokio::time::timeout(Duration::from_secs(5), cancel)
                .await
                .expect("cancel completes")
                .unwrap();
            after_release.wait().await;
            let result = tokio::time::timeout(Duration::from_secs(5), call)
                .await
                .expect("the call returns")
                .unwrap();
            let error = result.unwrap_err();
            assert!(error.contains("cancelled"), "{error}");
            assert!(
                !directory.path().join("pid").exists(),
                "a cancelled registering call starts no process"
            );
            assert!(!directory.path().join("calls").exists());
            host.shutdown().await;
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn a_cancel_between_the_check_and_the_write_prevents_dispatch() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            // Warm the server so the next write is the `tools/call` frame
            // rather than the handshake.
            host.list_tools("fake").await.unwrap();
            let (write_entered, write_release) = pause_write_for_test(WRITE_HOOK_ID);
            let call = {
                let host = host.clone();
                tokio::spawn(async move {
                    host.call(WRITE_HOOK_ID, "fake", "echo", json!({"text": "never"}))
                        .await
                })
            };
            write_entered.wait().await;
            host.cancel(WRITE_HOOK_ID);
            write_release.wait().await;
            let result = tokio::time::timeout(Duration::from_secs(5), call)
                .await
                .expect("the call returns")
                .unwrap();
            let error = result.unwrap_err();
            assert!(error.contains("cancelled"), "{error}");
            assert!(
                !directory.path().join("calls").exists(),
                "a cancel after the check still writes no tools/call"
            );
            let pid: i32 = std::fs::read_to_string(directory.path().join("pid"))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            while !process_dead(pid) && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(process_dead(pid), "the cancelled server is killed");
            host.shutdown().await;
        }

        #[tokio::test]
        async fn shutdown_stops_an_in_flight_call_and_refuses_new_work() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            let worker = {
                let host = host.clone();
                tokio::spawn(async move { host.call(45, "fake", "slow", json!({})).await })
            };
            let marker = directory.path().join("marker");
            let pid = wait_for_pid_file(&marker, "the slow call reached the server").await;
            host.shutdown().await;
            let result = tokio::time::timeout(Duration::from_secs(5), worker)
                .await
                .expect("the in-flight call returns")
                .unwrap();
            assert!(
                result.is_err(),
                "shutdown cancels the in-flight call: {result:?}"
            );
            let deadline = Instant::now() + Duration::from_secs(3);
            while !process_dead(pid) && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(process_dead(pid), "shutdown kills the server process group");
            let error = host
                .call(46, "fake", "echo", json!({"text": "after"}))
                .await
                .unwrap_err();
            assert!(error.contains("shutting down"), "{error}");
            let error = host.list_tools_request(47, "fake").await.unwrap_err();
            assert!(error.contains("shutting down"), "{error}");
            assert!(
                !directory.path().join("pid").exists()
                    || process_dead(
                        std::fs::read_to_string(directory.path().join("pid"))
                            .unwrap()
                            .trim()
                            .parse()
                            .unwrap()
                    ),
                "no new server starts after shutdown"
            );
        }

        #[tokio::test]
        async fn unknown_servers_and_unusable_configurations_fail_readably() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            let error = host.list_tools("missing").await.unwrap_err();
            assert!(error.contains("no MCP server named"), "{error}");
            host.shutdown().await;

            let broken = tempfile::tempdir().unwrap();
            let path = config_path(broken.path());
            std::fs::write(&path, "{not json").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
            let host = McpHost::open(broken.path());
            assert!(host.config_error().is_some());
            let error = host.list_tools("any").await.unwrap_err();
            assert!(error.contains("mcp.json is not usable"), "{error}");
            assert!(host.servers().is_empty());
        }

        #[tokio::test]
        async fn a_server_error_message_is_bounded_like_result_text() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            let error = host
                .call(53, "fake", "bigerr", json!({}))
                .await
                .unwrap_err();
            assert!(
                error.len() <= MAX_RESULT_TEXT_BYTES,
                "the server error is capped: {} bytes",
                error.len()
            );
            assert_eq!(
                error, MCP_OMITTED_TEXT,
                "an oversized error is omitted whole"
            );
            assert!(
                !error.starts_with("the MCP server reported an error:"),
                "no server prefix survives"
            );
            host.shutdown().await;
        }

        #[tokio::test]
        async fn text_crossing_the_result_limit_is_omitted_without_a_prefix() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            let boundary = host.call(54, "fake", "boundary", json!({})).await.unwrap();
            let McpContentBlock::Text { text } = &boundary.content[0] else {
                panic!("expected text");
            };
            assert!(
                text.contains("[server text truncated:"),
                "oversized text is truncated with an omitted-byte note"
            );
            assert!(
                text.starts_with(&"a".repeat(100)),
                "the text prefix is kept"
            );
            assert!(
                text.len() <= MAX_RESULT_TEXT_BYTES,
                "the truncated text stays within the result limit"
            );
            let rendered = format!("{boundary:?}");
            assert!(
                !rendered.contains("vault-secret-456") && !rendered.contains("vault-"),
                "a secret beyond the limit leaves no prefix in the answer"
            );
            let huge = host.call(55, "fake", "huge", json!({})).await.unwrap();
            let McpContentBlock::Text { text } = &huge.content[0] else {
                panic!("expected text");
            };
            assert!(text.len() <= MAX_RESULT_TEXT_BYTES);
            assert!(text.contains("[server text truncated:"));
            assert!(
                format!("{huge:?}").len() < 300 * 1024,
                "a 1 MiB server answer is bounded before it reaches the channel"
            );
            host.shutdown().await;
        }
        #[tokio::test]
        async fn a_cancelled_call_keeps_a_stateful_server_that_settles() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            host.list_tools("fake").await.unwrap();
            let worker = {
                let host = host.clone();
                tokio::spawn(async move { host.call(60, "fake", "cancellable", json!({})).await })
            };
            let marker = directory.path().join("marker");
            let pid = wait_for_pid_file(&marker, "the cancellable call reached the server").await;
            host.cancel(60);
            let result = tokio::time::timeout(Duration::from_secs(5), worker)
                .await
                .expect("the cancelled call returns")
                .unwrap();
            assert!(result.unwrap_err().contains("cancelled"));
            assert!(
                !process_dead(pid),
                "a server that settles the cancelled request stays alive"
            );
            let echo = host
                .call(61, "fake", "echo", json!({"text": "kept"}))
                .await
                .unwrap();
            assert_eq!(
                echo.content,
                vec![McpContentBlock::Text {
                    text: "echo:kept".to_owned()
                }]
            );
            assert!(!process_dead(pid), "the next call reused the same process");
            host.shutdown().await;
        }

        #[tokio::test]
        async fn a_late_answer_for_a_cancelled_id_does_not_kill_the_server() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            host.list_tools("fake").await.unwrap();
            let worker = {
                let host = host.clone();
                tokio::spawn(
                    async move { host.call(64, "fake", "late_cancellable", json!({})).await },
                )
            };
            let marker = directory.path().join("marker");
            let pid =
                wait_for_pid_file(&marker, "the late-cancelling call reached the server").await;
            host.cancel(64);
            let result = tokio::time::timeout(Duration::from_secs(5), worker)
                .await
                .expect("the cancelled call returns")
                .unwrap();
            assert!(result.unwrap_err().contains("cancelled"));
            assert!(
                !process_dead(pid),
                "a late answer to the cancelled id is dropped instead of killing the server"
            );
            let echo = host
                .call(65, "fake", "echo", json!({"text": "after-late"}))
                .await
                .unwrap();
            assert_eq!(
                echo.content,
                vec![McpContentBlock::Text {
                    text: "echo:after-late".to_owned()
                }]
            );
            assert!(!process_dead(pid), "the next call reused the same process");
            host.shutdown().await;
        }

        #[tokio::test]
        async fn a_call_timeout_settles_with_notifications_cancelled_and_keeps_the_server() {
            let directory = tempfile::tempdir().unwrap();
            let script = write_script(directory.path());
            let mut config = fake_config(directory.path(), &script);
            config.servers.get_mut("fake").unwrap().call_timeout_secs = Some(1);
            let host = McpHost::from_config(directory.path(), config);
            let result = host.call(62, "fake", "cancellable", json!({})).await;
            let error = result.unwrap_err();
            assert!(
                error.contains("did not answer in time"),
                "the configured call timeout fires: {error}"
            );
            let marker = directory.path().join("marker");
            let pid = wait_for_pid_file(&marker, "the timed-out call reached the server").await;
            assert!(
                !process_dead(pid),
                "the server settled the timed-out call and stayed alive"
            );
            let slot = Arc::clone(
                host.inner
                    .config
                    .lock()
                    .unwrap()
                    .slots
                    .get("fake")
                    .expect("the configured slot"),
            );
            assert!(
                slot.failed.load(Ordering::SeqCst),
                "a kept timeout marks the server failed until a call succeeds"
            );
            let echo = host
                .call(63, "fake", "echo", json!({"text": "after-timeout"}))
                .await
                .unwrap();
            assert_eq!(
                echo.content,
                vec![McpContentBlock::Text {
                    text: "echo:after-timeout".to_owned()
                }]
            );
            assert!(
                !slot.failed.load(Ordering::SeqCst),
                "a successful call clears the failed flag"
            );
            host.shutdown().await;
        }

        #[tokio::test]
        async fn server_stderr_tail_is_bounded_redacted_and_reported_on_failure() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            let error = host
                .call(64, "fake", "stderr_fail", json!({}))
                .await
                .unwrap_err();
            assert!(
                error.contains("MCP server stderr"),
                "the failure names the server stderr: {error}"
            );
            assert!(error.contains("TAILMARKER"), "the tail is kept: {error}");
            assert!(
                !error.contains("owner-local-secret-123"),
                "the stderr tail is redacted: {error}"
            );
            assert!(
                error.len() <= MAX_RESULT_TEXT_BYTES,
                "the stderr tail is bounded: {} bytes",
                error.len()
            );
            host.shutdown().await;
        }

        #[tokio::test]
        async fn oversized_text_is_truncated_while_images_in_the_same_result_survive() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            let result = host.call(65, "fake", "bigshot", json!({})).await.unwrap();
            let mut text_ok = false;
            let mut image_ok = false;
            for block in &result.content {
                match block {
                    McpContentBlock::Text { text } => {
                        assert!(text.len() <= MAX_RESULT_TEXT_BYTES);
                        text_ok = text.contains("[server text truncated:");
                    }
                    McpContentBlock::Image { .. } => image_ok = true,
                }
            }
            assert!(text_ok, "the oversized text is truncated with a note");
            assert!(image_ok, "the image in the same result is kept");
            host.shutdown().await;
        }

        #[tokio::test]
        async fn cached_tools_avoid_starting_an_idle_stopped_server_again() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            let listed = host.list_tools("fake").await.unwrap();
            assert_eq!(
                listed
                    .iter()
                    .map(|tool| tool.name.as_str())
                    .collect::<Vec<_>>(),
                vec![
                    "echo",
                    "shot",
                    "env",
                    "slow",
                    "cancellable",
                    "bigshot",
                    "stderr_fail",
                    "cwd"
                ],
                "a non-object schema is omitted and valid tools remain"
            );
            host.reap_idle(Instant::now() + Duration::from_secs(3_600))
                .await;
            assert_eq!(host.servers()[0].state, McpServerState::Idle);
            let pid_file = directory.path().join("pid");
            let _ = std::fs::remove_file(&pid_file);
            let cached = host.list_tools("fake").await.unwrap();
            assert_eq!(cached.len(), listed.len());
            assert!(
                !pid_file.exists(),
                "reusing the cached list starts no new server process"
            );
            assert_eq!(host.servers()[0].tool_count, Some(listed.len() as u32));
            host.shutdown().await;
        }

        fn read_pid(path: &Path) -> i32 {
            std::fs::read_to_string(path)
                .expect("the fake server wrote its pid")
                .trim()
                .parse()
                .expect("the fake server wrote a numeric pid")
        }

        #[tokio::test]
        async fn hot_reload_keeps_unchanged_servers_and_stops_changed_or_removed_ones() {
            let directory = tempfile::tempdir().unwrap();
            let script = write_script(directory.path());
            let initial = fake_config(directory.path(), &script);
            let host = McpHost::from_config(directory.path(), initial.clone());
            let listed = host.list_tools("fake").await.unwrap();
            let pid_file = directory.path().join("pid");
            let pid = wait_for_pid_file(&pid_file, "the fake server started").await;

            let mut servers = config_entries(&initial);
            let mut second = servers[0].clone();
            second.name = "second".to_owned();
            servers.push(second);
            let saved = host.replace_config(&servers).await.unwrap();
            assert_eq!(saved, servers, "the answer names the effective table");
            let states = host.servers();
            assert_eq!(states.len(), 2);
            let fake = states
                .iter()
                .find(|entry| entry.name == "fake")
                .expect("the unchanged server stays configured");
            assert_eq!(fake.state, McpServerState::Running);
            assert_eq!(fake.tool_count, Some(listed.len() as u32));
            assert_eq!(
                read_pid(&pid_file),
                pid,
                "an unchanged server keeps its live process"
            );
            let loaded = load_config(directory.path()).unwrap();
            assert_eq!(loaded.servers.len(), 2, "the replacement is saved");
            assert_eq!(loaded.servers["fake"], initial.servers["fake"]);

            // Changing one field retires that server's old process and clears
            // its cache, while the untouched server keeps its live process.
            let changed: Vec<_> = servers
                .iter()
                .map(|entry| {
                    let mut entry = entry.clone();
                    if entry.name == "fake" {
                        entry
                            .env
                            .insert("API_TOKEN".to_owned(), "changed".to_owned());
                    }
                    entry
                })
                .collect();
            host.replace_config(&changed).await.unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            while !process_dead(pid) && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(process_dead(pid), "the changed server's process stops");
            let states = host.servers();
            let fake = states
                .iter()
                .find(|entry| entry.name == "fake")
                .expect("the changed server stays configured");
            assert_eq!(fake.state, McpServerState::Idle);
            assert_eq!(
                fake.tool_count, None,
                "the changed server's cached tools are cleared"
            );

            // Removing a server leaves only the untouched one.
            let trimmed: Vec<_> = changed
                .iter()
                .filter(|entry| entry.name != "fake")
                .cloned()
                .collect();
            let saved = host.replace_config(&trimmed).await.unwrap();
            assert_eq!(
                saved
                    .iter()
                    .map(|entry| entry.name.as_str())
                    .collect::<Vec<_>>(),
                vec!["second"]
            );
            assert_eq!(host.servers().len(), 1);
            host.shutdown().await;
        }

        #[tokio::test]
        async fn an_invalid_replacement_leaves_the_running_configuration_alone() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            let listed = host.list_tools("fake").await.unwrap();
            let pid_file = directory.path().join("pid");
            let pid = wait_for_pid_file(&pid_file, "the fake server started").await;
            let before = host.config_entries().unwrap();

            let mut broken = before.clone();
            broken[0].command = "   ".to_owned();
            let error = host.replace_config(&broken).await.unwrap_err();
            assert!(error.contains("needs a command"), "{error}");
            assert_eq!(host.config_entries().unwrap(), before);
            let fake = host
                .servers()
                .into_iter()
                .find(|entry| entry.name == "fake")
                .expect("the running server stays configured");
            assert_eq!(fake.state, McpServerState::Running);
            assert_eq!(fake.tool_count, Some(listed.len() as u32));
            assert!(
                !process_dead(pid),
                "a refused replacement keeps the running server"
            );
            assert!(
                !config_path(directory.path()).exists(),
                "a refused replacement writes nothing"
            );
            host.shutdown().await;
        }

        #[tokio::test]
        async fn an_owner_save_recovers_an_unusable_configuration_file() {
            let directory = tempfile::tempdir().unwrap();
            let path = config_path(directory.path());
            std::fs::write(&path, r#"{"servers":{"bad":{}}}"#).unwrap();
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
            let host = McpHost::open(directory.path());
            let error = host.config_error().expect("an invalid file is refused");
            assert!(
                error.contains("is not valid Computer MCP configuration"),
                "{error}"
            );
            assert!(host.config_entries().is_err());
            let script = write_script(directory.path());
            let servers = config_entries(&fake_config(directory.path(), &script));
            let saved = host.replace_config(&servers).await.unwrap();
            assert_eq!(saved, servers);
            assert_eq!(host.config_error(), None);
            assert_eq!(host.servers()[0].name, "fake");
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = std::fs::metadata(&path).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o600);
            }
            host.shutdown().await;
        }

        #[tokio::test]
        async fn a_complete_table_round_trips_cwd_and_timeout_overrides() {
            let directory = tempfile::tempdir().unwrap();
            let server = ServerConfig {
                command: "true".to_owned(),
                args: vec!["--flag".to_owned()],
                env: BTreeMap::from([("API_TOKEN".to_owned(), "local".to_owned())]),
                cwd: Some("/home/ada/work".to_owned()),
                idle_timeout_secs: Some(600),
                startup_timeout_secs: Some(30),
                call_timeout_secs: Some(120),
            };
            let config = McpConfig {
                servers: BTreeMap::from([("s".to_owned(), server)]),
            };
            let servers = config_entries(&config);
            let host = McpHost::from_config(directory.path(), config.clone());
            let saved = host.replace_config(&servers).await.unwrap();
            assert_eq!(saved, servers);
            assert_eq!(
                load_config(directory.path()).unwrap(),
                config,
                "cwd and all three timeout overrides survive the save and load"
            );
            assert_eq!(
                host.config_entries().unwrap(),
                servers,
                "the live host reports the complete table"
            );
            host.shutdown().await;
        }

        #[tokio::test]
        async fn the_default_working_directory_is_not_the_credential_home() {
            let directory = tempfile::tempdir().unwrap();
            let host = load_host(directory.path());
            let result = host.call(66, "fake", "cwd", json!({})).await.unwrap();
            let McpContentBlock::Text { text } = &result.content[0] else {
                panic!("expected text");
            };
            assert_ne!(
                text.as_str(),
                directory.path().to_string_lossy(),
                "a server without cwd must not start in the computer home"
            );
            assert!(
                !Path::new(text).starts_with(directory.path()),
                "a server without cwd must not start below the computer home: {text}"
            );
            host.shutdown().await;
        }
    }
}
