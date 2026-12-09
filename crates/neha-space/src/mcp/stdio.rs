//! The Model Context Protocol client for the stdio transport.
//!
//! A `stdio` server is a program on the Space's machine. The Space runs it
//! under a sandbox that mounts the system read-only, the package read-only,
//! and the server's data directory read-write; the two speak JSON-RPC 2.0
//! over the child's standard input and output, one message per line.
//!
//! This module owns the stdio exchange, the shared launch rules, and the
//! child's session; the parent owns the protocol shared by the transports. A
//! client is one use: [`StdioClient::open`] performs the handshake, and the
//! other methods work only after it. A server that misses a deadline, closes a
//! pipe, or writes a line this client cannot trust is killed, and its
//! credential never enters an error message.
//!
//! The Linux, macOS, and Windows modules own their platform's sandbox, launch,
//! probe, and process lifetime. The sandbox policy is stated once, in the Linux
//! module's `sandbox_arguments`: the system directories are mounted read-only,
//! no directory of the Space's home is mounted, the package directory is
//! read-only, its data directory is the only writable place, and the working
//! directory is inside one of them. A home a system mount would expose refuses
//! the launch. The macOS module states the same policy as a Seatbelt profile:
//! the Space's home is unreadable, the package directory is read-only, its data
//! directory is writable, and a server cannot inspect another process.
//!
//! The package's data stays out of the pre-sandbox process: bubblewrap itself
//! starts with only values the Space builds, and the package's environment
//! enters the sandbox as `--setenv` pairs. The credential is the exception
//! that never travels as an argument: bubblewrap inherits it and the server
//! reads it from its environment, so `/proc/<pid>/cmdline` never holds it.

use std::collections::BTreeMap;
use std::ffi::OsStr;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader,
};
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
use tokio::process::Command;
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};

use crate::mcp::{self, APP_MIME_TYPE, MAX_ANSWER_BYTES, McpAnswer, McpResource, McpTool};
use crate::plugins::PackageExtraction;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use platform::sandbox_command;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) use platform::{check_launch, sandbox_smoke, sandbox_unavailable_reason};
#[cfg(windows)]
use windows as platform;

/// Platforms without a stdio sandbox keep the same client shape, but no launch
/// can produce a process for it to hold.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod platform {
    use tokio::process::Child;

    use super::{StdioError, StdioSpec};

    pub(super) struct Process {
        pub(super) child: Child,
    }

    impl Process {
        pub(super) async fn start(spec: &StdioSpec) -> Result<Self, StdioError> {
            let _ = super::sandbox_command(spec)?;
            unreachable!("a platform without a stdio sandbox cannot launch a server")
        }

        pub(super) async fn kill(&mut self) {
            let _ = self.child.kill().await;
        }
    }

    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.child.start_kill();
        }
    }
}

/// The client's name in the handshake.
const CLIENT_NAME: &str = "neha";

/// The client's version in the handshake.
const CLIENT_VERSION: &str = "1";

/// How long the handshake and one discovery request may take.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long one tool call or one resource read may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// The most of a server's standard error this transport keeps.
///
/// Only draining the pipe matters; the bytes are dropped once the buffer is
/// full. They are never logged or returned in an error: a server may print its
/// credential to standard error.
const MAX_STDERR_BYTES: usize = 8 * 1024;

/// The fixed reason a platform without a sandbox reports.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
const NO_SANDBOX: &str = "a sandboxed stdio MCP server runs only under bubblewrap on Linux or Seatbelt on macOS, which this platform does not provide";

/// The fixed reason a command cannot be executed.
const NOT_EXECUTABLE: &str = "the MCP server's command is not an executable file";

/// The fixed reason a working directory leaves the directory the sandbox
/// mounts.
const WORKING_DIRECTORY_ESCAPES: &str =
    "the MCP server's working directory leaves the directory the sandbox mounts";

/// The fixed reason a working directory cannot be read.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const WORKING_DIRECTORY_UNREADABLE: &str = "the MCP server's working directory cannot be read";

/// The fixed reason the directory a working directory hangs from cannot be
/// read.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const MOUNT_UNREADABLE: &str = "the MCP server's package or data directory cannot be read";

/// The fixed reason a working directory cannot be created.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const WORKING_DIRECTORY_UNCREATABLE: &str = "the MCP server's working directory cannot be created";

/// The fixed reason a package-rooted working directory is not there.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const WORKING_DIRECTORY_MISSING: &str = "the MCP server's working directory is not a directory";

/// A stdio MCP server failed.
/// Names a stdio MCP failure without its display text.
fn stdio_error_kind(error: &StdioError) -> &'static str {
    match error {
        StdioError::Unusable(_) => "unusable",
        StdioError::SandboxUnavailable(_) => "sandbox_unavailable",
        StdioError::Unreachable(_) => "unreachable",
        StdioError::Protocol(_) => "protocol",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StdioError {
    /// The server cannot be run with the specification it was given.
    Unusable(String),
    /// This machine has no sandbox a stdio server may run in.
    SandboxUnavailable(String),
    /// The server process could not be started, ended early, or missed a
    /// deadline.
    Unreachable(String),
    /// The server's answer did not fit the protocol.
    Protocol(String),
}

impl std::fmt::Display for StdioError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unusable(message)
            | Self::SandboxUnavailable(message)
            | Self::Unreachable(message)
            | Self::Protocol(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for StdioError {}

impl From<mcp::McpError> for StdioError {
    fn from(error: mcp::McpError) -> Self {
        match error {
            mcp::McpError::Unreachable(message) => Self::Unreachable(message),
            // The parsing helpers this module shares with the HTTP client
            // report only protocol failures; the other variants cannot occur
            // while reading an answer, and mapping them keeps one error type.
            mcp::McpError::Protocol(message) => Self::Protocol(message),
            mcp::McpError::NotConnected { status } => {
                Self::Protocol(format!("the MCP server is not connected (HTTP {status})"))
            }
        }
    }
}

/// How to start one stdio MCP server.
///
/// The address is already resolved: [`resolve_command`] turns a package's
/// command name into an executable path. The environment values are the
/// package's own, already expanded; the sandbox adds the Space's variables
/// after them.
#[derive(Clone, Debug)]
pub struct StdioSpec {
    /// The executable to start.
    pub command: PathBuf,
    /// The arguments the package gives the executable.
    pub args: Vec<String>,
    /// The environment the package declares, already expanded.
    pub env: BTreeMap<String, String>,
    /// The directory the server starts in; inside the package or its data.
    pub cwd: PathBuf,
    /// The package directory, mounted read-only.
    pub plugin_root: PathBuf,
    /// The server's data directory, mounted read-write and its `HOME`.
    pub plugin_data: PathBuf,
    /// The Space's home directory; no system mount may expose it.
    pub space_home: PathBuf,
    /// Every root this server's sandbox denies outright.
    ///
    /// The Space home is always one. A Hosted Deployment adds its deployment
    /// root, where the Control Plane's host key and databases live. A platform
    /// with a path-based sandbox denies each root; a platform whose sandbox
    /// mounts only chosen directories may ignore the list.
    pub private_roots: Vec<PathBuf>,
    /// The bearer token the server may use, when the Space has one.
    pub credential: Option<String>,
    /// The temporary package copy owned by this launch. It is dropped after
    /// the process, so the archive never becomes a persistent local install.
    pub(crate) package_guard: Option<Arc<PackageExtraction>>,
}

impl PartialEq for StdioSpec {
    fn eq(&self, other: &Self) -> bool {
        self.command == other.command
            && self.args == other.args
            && self.env == other.env
            && self.cwd == other.cwd
            && self.plugin_root == other.plugin_root
            && self.plugin_data == other.plugin_data
            && self.space_home == other.space_home
            && self.private_roots == other.private_roots
            && self.credential == other.credential
    }
}

impl Eq for StdioSpec {}

/// The placeholder that stands for the plugin root in one launch value.
const PLUGIN_ROOT_PLACEHOLDER: &str = "${PLUGIN_ROOT}";

/// The placeholder that stands for the plugin data directory in one launch
/// value.
const PLUGIN_DATA_PLACEHOLDER: &str = "${PLUGIN_DATA}";

/// The first recognized placeholder in `value`, with the index it starts at,
/// the text it is, and the root it names.
fn next_placeholder<'a>(
    value: &str,
    plugin_root: &'a Path,
    plugin_data: &'a Path,
) -> Option<(usize, &'static str, &'a Path)> {
    [
        (
            value.find(PLUGIN_ROOT_PLACEHOLDER),
            PLUGIN_ROOT_PLACEHOLDER,
            plugin_root,
        ),
        (
            value.find(PLUGIN_DATA_PLACEHOLDER),
            PLUGIN_DATA_PLACEHOLDER,
            plugin_data,
        ),
    ]
    .into_iter()
    .filter_map(|(index, placeholder, path)| index.map(|index| (index, placeholder, path)))
    .min_by_key(|(index, _, _)| *index)
}

/// Expands the two Agent Plugins placeholders in one launch value.
///
/// The expansion is one pass, left to right: a replacement is never expanded
/// again, and `${...}` text that names no placeholder this Space defines stays
/// literal. The package loader keeps a symbolic working directory, and an
/// install and a launch resolve it against the Space's own roots through this
/// function, so there is one rule for what is expanded.
pub(crate) fn expand_placeholders(value: &str, plugin_root: &Path, plugin_data: &Path) -> String {
    let mut expanded = String::with_capacity(value.len());
    let mut rest = value;
    while let Some((index, placeholder, path)) = next_placeholder(rest, plugin_root, plugin_data) {
        expanded.push_str(&rest[..index]);
        expanded.push_str(&path.to_string_lossy());
        rest = &rest[index + placeholder.len()..];
    }
    expanded.push_str(rest);
    expanded
}

/// One piece of a working directory component, in the order the expansion
/// writes it: text the package wrote, or a placeholder's root.
enum LaunchPiece<'a> {
    /// Text the package wrote, with no `/` in it.
    Literal(&'a str),
    /// A recognized placeholder, naming the root it expands to.
    Root(&'a Path),
}

/// Resolves one recorded working directory expression under the root it hangs
/// from.
///
/// `symbolic_relative` is the record's symbolic path: `/`-separated and
/// relative to `root`, the plugin root or the plugin data directory. It may
/// hold the two recognized placeholders and `..` components, so the directory
/// it names is known only after the expansion. The expansion is textual —
/// every placeholder becomes the directory it names, a `.` is dropped, and a
/// `..` removes the component before it — and the result must be `root` or a
/// directory below it.
///
/// The path is built from `root` as a path, component by component. A
/// placeholder contributes the components of the root it names, not that
/// root's text: a canonical Windows home is a verbatim path (`\\?\C:\...`),
/// and a `/` written after one is a character of a file name rather than a
/// separator. Joining text would make `${PLUGIN_DATA}/work` one name directly
/// under the home, so the containment check would refuse an ordinary
/// configured working directory.
///
/// # Errors
///
/// Returns [`StdioError::Unusable`] when the expansion normalizes outside
/// `root`, when a `..` would remove `root` itself, or when the recorded path
/// holds text no path component may hold.
pub(crate) fn resolve_launch_cwd(
    root: &Path,
    symbolic_relative: &str,
    plugin_root: &Path,
    plugin_data: &Path,
) -> Result<PathBuf, StdioError> {
    let mut resolved = root.to_path_buf();
    for component in symbolic_relative.split('/') {
        expand_launch_component(&mut resolved, root, component, plugin_root, plugin_data)?;
    }
    if !resolved.starts_with(root) {
        return Err(unusable_error(WORKING_DIRECTORY_ESCAPES));
    }

    Ok(resolved)
}

/// Expands one `/`-separated component of a symbolic working directory.
///
/// A component is text the package wrote, one or more placeholders, or a mix:
/// `${PLUGIN_ROOT}/a${PLUGIN_DATA}b` expands to the plugin root, then `a`, then
/// the data root — with `b` glued to the data root's last component, because
/// the expansion is textual and nothing separates them.
fn expand_launch_component(
    resolved: &mut PathBuf,
    root: &Path,
    component: &str,
    plugin_root: &Path,
    plugin_data: &Path,
) -> Result<(), StdioError> {
    let mut pieces = Vec::new();
    let mut rest = component;
    while let Some((index, placeholder, path)) = next_placeholder(rest, plugin_root, plugin_data) {
        if index > 0 {
            pieces.push(LaunchPiece::Literal(&rest[..index]));
        }
        pieces.push(LaunchPiece::Root(path));
        rest = &rest[index + placeholder.len()..];
    }
    if !rest.is_empty() {
        pieces.push(LaunchPiece::Literal(rest));
    }
    let mut index = 0;
    while index < pieces.len() {
        match pieces[index] {
            LaunchPiece::Literal(text) => push_launch_component(resolved, root, text)?,
            LaunchPiece::Root(source) => {
                // A root's text starts at a separator, so a literal before it
                // is already one component. The literal right after it has no
                // separator before it, so the expansion glues it to the root's
                // last component.
                let trailing = match pieces.get(index + 1) {
                    Some(LaunchPiece::Literal(text)) => {
                        index += 1;
                        Some(*text)
                    }
                    _ => None,
                };
                push_launch_root(resolved, root, source, trailing)?;
            }
        }
        index += 1;
    }

    Ok(())
}

/// Pushes the path components a placeholder's root contributes.
///
/// `source`'s prefix and root directory name the filesystem, not a path text
/// the expansion writes: only its normal components continue the path. A
/// literal glued to the last of them makes that component's name longer.
fn push_launch_root(
    resolved: &mut PathBuf,
    root: &Path,
    source: &Path,
    trailing: Option<&str>,
) -> Result<(), StdioError> {
    let components: Vec<&OsStr> = source
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect();
    let Some((last, leading)) = components.split_last() else {
        // The root is a bare filesystem root, whose text is one separator:
        // text after it is the next component.
        if let Some(text) = trailing {
            push_launch_component(resolved, root, text)?;
        }
        return Ok(());
    };
    for name in leading {
        resolved.push(name);
    }
    match trailing {
        Some(text) => {
            let mut merged = last.to_os_string();
            merged.push(text);
            resolved.push(merged);
        }
        None => resolved.push(last),
    }

    Ok(())
}

/// Applies one expanded path component to the resolved path.
///
/// Empty text and `.` name the directory itself, `..` removes the last
/// component without passing `root`, and any other text is a component name. A
/// backslash or a control character cannot name a component on every platform
/// a record may reach, so it is a refusal rather than part of a name.
fn push_launch_component(
    resolved: &mut PathBuf,
    root: &Path,
    component: &str,
) -> Result<(), StdioError> {
    match component {
        "" | "." => Ok(()),
        ".." => {
            if resolved == root || !resolved.pop() || !resolved.starts_with(root) {
                return Err(unusable_error(WORKING_DIRECTORY_ESCAPES));
            }
            Ok(())
        }
        _ => {
            if component.contains('\\') || component.chars().any(char::is_control) {
                return Err(unusable_error(WORKING_DIRECTORY_ESCAPES));
            }
            resolved.push(component);
            Ok(())
        }
    }
}

/// Resolves a package's command name to an executable path.
///
/// A bare name is a program on this machine's `PATH`; a name with a separator
/// is a program inside the package's directory; an absolute path is used as
/// given. Only a file this machine may execute is a command.
///
/// # Errors
///
/// Returns [`StdioError::Unusable`] when the name is empty, leaves the
/// package's directory, or names no executable file.
pub fn resolve_command(name: &str, package_root: &Path) -> Result<PathBuf, StdioError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(unusable_error("the MCP server names no command"));
    }
    let command = Path::new(name);
    if command
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(unusable_error(
            "the MCP server's command leaves the package's directory",
        ));
    }
    if command.is_absolute() {
        return if is_executable(command) {
            Ok(command.to_path_buf())
        } else {
            Err(unusable_error(NOT_EXECUTABLE))
        };
    }
    if name.chars().any(std::path::is_separator) {
        if !package_root.is_absolute() {
            return Err(unusable_error(
                "the package's directory is not an absolute path",
            ));
        }
        return first_executable(program_candidates(package_root, name))
            .ok_or_else(|| unusable_error(NOT_EXECUTABLE));
    }
    let path = std::env::var_os("PATH")
        .ok_or_else(|| unusable_error("this machine has no PATH to resolve a command"))?;
    for directory in std::env::split_paths(&path) {
        if let Some(found) = first_executable(program_candidates(&directory, name)) {
            return Ok(found);
        }
    }
    Err(unusable_error(
        "the MCP server's command is not on this machine's PATH",
    ))
}

/// The files one program name in one directory may name.
///
/// Windows resolves a bare name by its `PATHEXT` extensions; every other
/// platform uses the name as written.
fn program_candidates(directory: &Path, name: &str) -> Vec<PathBuf> {
    let candidate = directory.join(name);
    #[cfg(windows)]
    {
        let mut candidates = vec![candidate];
        if Path::new(name).extension().is_none() {
            let extensions = std::env::var_os("PATHEXT")
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_else(|| ".EXE;.CMD;.BAT;.COM".to_owned());
            for extension in extensions.split(';').filter(|part| !part.trim().is_empty()) {
                candidates.push(directory.join(format!("{name}{}", extension.trim())));
            }
        }
        candidates
    }
    #[cfg(not(windows))]
    {
        vec![candidate]
    }
}

/// The first candidate this machine may execute.
fn first_executable(candidates: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    candidates
        .into_iter()
        .find(|candidate| is_executable(candidate))
}

/// Whether one path names a file this machine may execute.
fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

/// One MCP server running as a child process.
///
/// A client is one use: [`StdioClient::open`] performs the handshake, and
/// [`StdioClient::tools`], [`StdioClient::call`], and
/// [`StdioClient::read_resource`] work only after it. A drop kills the child
/// and every descendant the platform's sandbox can reach: Linux's bubblewrap
/// namespace and Windows's Job Object take the whole tree, while macOS reaches
/// the process group and the sampled tree, so a descendant that leaves the
/// group and is reparented before a scan can survive (the macOS module states
/// that limit).
pub struct StdioClient {
    /// The server process and the platform resources that own its lifetime.
    process: platform::Process,
    /// The child's standard input: one JSON-RPC message per line.
    stdin: ChildStdin,
    /// The child's standard output: one JSON-RPC message per line.
    stdout: BufReader<ChildStdout>,
    /// The token the server may use, when the Space has one.
    scrubber: crate::vault::SecretSet,
    /// The next JSON-RPC request id.
    next_id: u64,
    /// Whether the handshake completed.
    opened: bool,
    /// Whether the wire can no longer be trusted because the child was killed.
    failed: bool,
    /// How long the handshake and one discovery request may take.
    handshake_timeout: Duration,
    /// How long one tool call or resource read may take.
    call_timeout: Duration,
    /// Dropped after `process`: the package copy outlives no running server.
    _package_guard: Option<Arc<PackageExtraction>>,
}

impl StdioClient {
    /// Starts one server under this platform's sandbox.
    ///
    /// The command is not spoken to until [`StdioClient::open`] runs. A client
    /// dropped without a shutdown kills the child and the descendants the
    /// platform's sandbox can reach; the `StdioClient` documentation states
    /// the macOS limit.
    ///
    /// # Errors
    ///
    /// Returns [`StdioError::Unusable`] when the specification cannot run,
    /// [`StdioError::SandboxUnavailable`] when this machine has no sandbox for
    /// it or a system mount would expose the Space's home, and
    /// [`StdioError::Unreachable`] when the process cannot be started.
    pub async fn start(spec: StdioSpec) -> Result<Self, StdioError> {
        let mut process = platform::Process::start(&spec).await?;
        let stdin = process
            .child
            .stdin
            .take()
            .ok_or_else(|| unreachable_error("the MCP server has no input pipe"))?;
        let stdout = process
            .child
            .stdout
            .take()
            .ok_or_else(|| unreachable_error("the MCP server has no output pipe"))?;
        if let Some(stderr) = process.child.stderr.take() {
            drain_stderr(stderr);
        }

        let scrubber = spec
            .credential
            .as_deref()
            .filter(|credential| !credential.is_empty())
            .map_or_else(
                crate::vault::SecretSet::empty,
                crate::vault::SecretSet::single,
            );
        Ok(Self {
            process,
            stdin,
            stdout: BufReader::new(stdout),
            scrubber,
            next_id: 1,
            opened: false,
            failed: false,
            handshake_timeout: HANDSHAKE_TIMEOUT,
            call_timeout: CALL_TIMEOUT,
            _package_guard: spec.package_guard,
        })
    }

    /// Performs the `initialize` handshake and the `notifications/initialized`
    /// notification.
    ///
    /// Call it once, before [`StdioClient::tools`],
    /// [`StdioClient::call`], or [`StdioClient::read_resource`].
    ///
    /// # Errors
    ///
    /// Returns [`StdioError::Unreachable`] when the server cannot be started or
    /// does not answer in time, and [`StdioError::Protocol`] when its answer
    /// does not finish the handshake.
    pub async fn open(&mut self) -> Result<(), StdioError> {
        if self.opened {
            return Ok(());
        }
        self.require_live()?;
        // The extension tells a server this host renders an app's HTML; a
        // server that offers none still answers the handshake.
        let mut extensions = serde_json::Map::new();
        extensions.insert(
            mcp::UI_EXTENSION.to_owned(),
            json!({"mimeTypes": [APP_MIME_TYPE]}),
        );
        let params = json!({
            "protocolVersion": mcp::PROTOCOL_VERSION,
            "capabilities": {"extensions": extensions},
            "clientInfo": {"name": CLIENT_NAME, "version": CLIENT_VERSION},
        });
        let result = self
            .rpc("initialize", Some(params), self.handshake_timeout)
            .await?;
        let negotiated = result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                protocol_error("the MCP server's handshake named no protocol version")
            })?;
        if negotiated != mcp::PROTOCOL_VERSION {
            // A server that speaks another revision cannot be used for this
            // client's remaining lifetime; the sandboxed process is stopped.
            self.kill().await;
            return Err(protocol_error(
                "the MCP server speaks a protocol version this Space does not",
            ));
        }
        self.notify("notifications/initialized").await?;
        self.opened = true;
        Ok(())
    }

    /// Lists every tool the server offers, following `nextCursor` pagination.
    ///
    /// # Errors
    ///
    /// Returns [`StdioError::Protocol`] when the client is not open or the
    /// server's answer does not fit the protocol, and the transport failures
    /// [`StdioClient::open`] reports.
    pub async fn tools(&mut self) -> Result<Vec<McpTool>, StdioError> {
        self.require_open()?;
        let mut pages = mcp::ToolPages::new();
        loop {
            let result = self
                .rpc("tools/list", Some(pages.params()), self.handshake_timeout)
                .await?;
            if !pages.accept(&result)? {
                return Ok(pages.into_tools());
            }
        }
    }

    /// Calls one tool by its original name.
    ///
    /// A tool result with `isError: true` is a normal call: it returns an
    /// [`McpAnswer`] whose `is_error` is true.
    ///
    /// # Errors
    ///
    /// Returns [`StdioError::Protocol`] when the client is not open or the
    /// server's answer does not fit the protocol, and the transport failures
    /// [`StdioClient::open`] reports.
    pub async fn call(&mut self, tool: &str, arguments: Value) -> Result<McpAnswer, StdioError> {
        self.require_open()?;
        let params = json!({"name": tool, "arguments": arguments});
        let result = self
            .rpc("tools/call", Some(params), self.call_timeout)
            .await?;
        mcp::answer_from_json(&result).map_err(StdioError::from)
    }

    /// Reads one resource by its URI.
    ///
    /// The answer's `contents` may hold more than one resource; only the
    /// entries that name the requested URI count, and exactly one must.
    ///
    /// # Errors
    ///
    /// Returns [`StdioError::Protocol`] when the client is not open or the
    /// server's answer does not fit the protocol, and the transport failures
    /// [`StdioClient::open`] reports.
    pub async fn read_resource(&mut self, uri: &str) -> Result<McpResource, StdioError> {
        self.require_open()?;
        let params = json!({"uri": uri});
        let result = self
            .rpc("resources/read", Some(params), self.call_timeout)
            .await?;
        mcp::resource_from_answer(uri, &result).map_err(StdioError::from)
    }

    /// Rejects a request once the child is gone.
    fn require_live(&self) -> Result<(), StdioError> {
        if self.failed {
            Err(unreachable_error("the MCP server is no longer running"))
        } else {
            Ok(())
        }
    }

    /// Rejects a request that comes before the handshake.
    fn require_open(&self) -> Result<(), StdioError> {
        self.require_live()?;
        if self.opened {
            Ok(())
        } else {
            Err(protocol_error("the MCP client has not been opened"))
        }
    }

    /// Sends one JSON-RPC request and returns the answer's `result`.
    async fn rpc(
        &mut self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, StdioError> {
        self.require_live()?;
        use tracing::Instrument as _;

        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let span = tracing::info_span!(
            target: "neha::mcp",
            "mcp.call",
            method,
            transport = "stdio",
            otel.kind = "client",
        );
        let mut message = json!({"jsonrpc": "2.0", "id": id, "method": method});
        if let Some(mut params) = params {
            span.in_scope(|| crate::diagnostics::inject_json_meta(&mut params));
            message["params"] = params;
        }

        let result = match tokio::time::timeout(
            timeout,
            self.exchange(&message, id).instrument(span.clone()),
        )
        .await
        {
            Ok(answer) => answer,
            Err(_) => {
                self.kill().await;
                Err(unreachable_error("the MCP server did not answer in time"))
            }
        };
        crate::metrics::install().mcp_call(if result.is_ok() { "ok" } else { "failed" });
        span.in_scope(|| match &result {
            Ok(_) => tracing::debug!(target: "neha::mcp", event = "mcp.call", outcome = "ok", "an MCP stdio call answered"),
            Err(error) => tracing::warn!(target: "neha::mcp", event = "mcp.call", outcome = "failed", error_kind = stdio_error_kind(error), "an MCP stdio call failed"),
        });
        result
    }

    /// Sends one JSON-RPC notification; the protocol has no answer.
    async fn notify(&mut self, method: &str) -> Result<(), StdioError> {
        self.require_live()?;
        let message = json!({"jsonrpc": "2.0", "method": method});
        match tokio::time::timeout(self.handshake_timeout, self.write(&message)).await {
            Ok(result) => result,
            Err(_) => {
                self.kill().await;
                Err(unreachable_error(
                    "the MCP server did not accept the handshake in time",
                ))
            }
        }
    }

    /// Writes one request and reads the line that answers its id.
    ///
    /// A line that starts a server request is answered: `ping` succeeds with an
    /// empty result, as MCP requires, and every other method gets a JSON-RPC
    /// "method not found" error. A notification is ignored, and only an answer
    /// that names JSON-RPC 2.0 and this request's id is taken: anything else
    /// means the line framing can no longer be trusted, so no later request may
    /// run.
    async fn exchange(&mut self, message: &Value, id: u64) -> Result<Value, StdioError> {
        if let Err(error) = self.write(message).await {
            self.kill().await;
            return Err(error);
        }
        loop {
            let line = match read_line(&mut self.stdout).await {
                Ok(line) => line,
                Err(error) => {
                    self.kill().await;
                    return Err(error);
                }
            };
            let message: Value = match serde_json::from_slice(&line) {
                Ok(message) => message,
                Err(_) => {
                    self.kill().await;
                    return Err(protocol_error("the MCP server's answer is not JSON"));
                }
            };
            let Some(object) = message.as_object() else {
                self.kill().await;
                return Err(protocol_error(
                    "the MCP server's answer is not a JSON-RPC message",
                ));
            };
            if object.contains_key("method") {
                // A notification answers nothing and is ignored. A request
                // needs an answer of its own: `ping` is the one request MCP
                // requires every client to serve, and every other method is
                // reported as not found. The answer keeps the server's own id
                // so it can match the reply to its request, and the next line
                // may carry ours.
                let Some(request_id) = object.get("id") else {
                    continue;
                };
                let reply = if object.get("method").and_then(Value::as_str) == Some("ping") {
                    json!({"jsonrpc": "2.0", "id": request_id, "result": {}})
                } else {
                    json!({
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "error": {"code": -32601_i64, "message": "method not found"},
                    })
                };
                if let Err(error) = self.write(&reply).await {
                    self.kill().await;
                    return Err(error);
                }
                continue;
            }
            if object.get("jsonrpc") != Some(&Value::from("2.0")) {
                self.kill().await;
                return Err(protocol_error(
                    "the MCP server's answer names another JSON-RPC version",
                ));
            }
            if object.get("id") != Some(&Value::from(id)) {
                self.kill().await;
                return Err(protocol_error(
                    "the MCP server's answer did not match the request",
                ));
            }
            if let Some(error) = object.get("error") {
                return Err(self.server_error(error));
            }
            if let Some(result) = object.get("result") {
                return Ok(result.clone());
            }
            self.kill().await;
            return Err(protocol_error(
                "the MCP server's answer is neither a result nor an error",
            ));
        }
    }

    /// Writes one JSON-RPC message as one line.
    async fn write(&mut self, message: &Value) -> Result<(), StdioError> {
        let mut bytes = serde_json::to_vec(message)
            .map_err(|_| protocol_error("the MCP request could not be encoded"))?;
        bytes.push(b'\n');
        self.stdin
            .write_all(&bytes)
            .await
            .map_err(|_| unreachable_error("the MCP server closed its input"))?;
        self.stdin
            .flush()
            .await
            .map_err(|_| unreachable_error("the MCP server closed its input"))
    }

    /// The message of a JSON-RPC error a server reported.
    fn server_error(&self, error: &Value) -> StdioError {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("the server reported an error");
        protocol_error(&format!(
            "the MCP server reported an error: {}",
            self.redact(message)
        ))
    }

    /// Removes the credential from text a server supplied.
    fn redact(&self, text: &str) -> String {
        let scrubbed = self.scrubber.scrub_text(text);
        if self.scrubber.contains_unredacted_in_text(&scrubbed) {
            crate::vault::REDACTED.to_owned()
        } else {
            scrubbed
        }
    }

    /// Kills the child and makes this client unusable.
    ///
    /// The line framing cannot be trusted after a timeout, a closed pipe, or a
    /// malformed line, so no later request is sent to this server. Windows has
    /// no sandbox to take the child's descendants with it, so the job's handle
    /// is closed here — its `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` ends every
    /// process the server started, even one whose launcher is already gone —
    /// and `taskkill /T` follows as the second layer. Linux's
    /// `--die-with-parent` covers the sandbox.
    async fn kill(&mut self) {
        self.failed = true;
        self.process.kill().await;
    }
}

/// Reads one newline-terminated message from the server's output.
///
/// The line is bounded by [`MAX_ANSWER_BYTES`]: bytes past it mean the server
/// wrote a message this client will not buffer, and the transport is unusable.
async fn read_line<R>(reader: &mut R) -> Result<Vec<u8>, StdioError>
where
    R: AsyncBufRead + Unpin,
{
    let mut line = Vec::new();
    loop {
        let available = reader
            .fill_buf()
            .await
            .map_err(|_| unreachable_error("the MCP server closed its output"))?;
        if available.is_empty() {
            return Err(unreachable_error(
                "the MCP server closed its output before answering",
            ));
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let taken = newline.map_or(available.len(), |position| position + 1);
        line.extend_from_slice(&available[..taken]);
        reader.consume(taken);
        if newline.is_some() {
            break;
        }
        if line.len() > MAX_ANSWER_BYTES {
            return Err(protocol_error("the MCP server's answer is too large"));
        }
    }
    // The terminating newline is framing, not message bytes: a message of
    // exactly the bound is read, and one byte more is refused.
    if line.len().saturating_sub(1) > MAX_ANSWER_BYTES {
        return Err(protocol_error("the MCP server's answer is too large"));
    }
    Ok(line)
}

/// Reads a server's standard error, keeping at most [`MAX_STDERR_BYTES`].
///
/// The read never lets a server block on a full pipe. The bounded buffer is
/// dropped once the pipe closes; standard error is the server's own output and
/// never enters the protocol, a log, or an error message, because it may hold
/// the credential.
fn drain_stderr(mut stderr: ChildStderr) {
    tokio::spawn(async move {
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 1024];
        loop {
            match stderr.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if buffer.len() < MAX_STDERR_BYTES {
                        let keep = (MAX_STDERR_BYTES - buffer.len()).min(read);
                        buffer.extend_from_slice(&chunk[..keep]);
                    }
                }
            }
        }
        drop(buffer);
    });
}

/// The resolved path, or the path as written when it does not exist.
///
/// A path that does not exist cannot resolve to anything else, and keeping it
/// as written still lets a home that is not there yet be compared with the
/// directory that would expose it once it is.
fn canonical_or_original(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// This platform has no sandbox a stdio server may run in.
///
/// # Errors
///
/// Returns [`StdioError::Unusable`] when the specification cannot run, and
/// always otherwise a [`StdioError::SandboxUnavailable`] with a fixed message.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub fn sandbox_command(spec: &StdioSpec) -> Result<Command, StdioError> {
    validate_spec(spec)?;
    Err(sandbox_unavailable_error(NO_SANDBOX))
}

/// This platform has no sandbox a listing can check a launch against.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn check_launch(spec: &StdioSpec) -> Result<(), StdioError> {
    validate_spec(spec)
}

/// Whether this Space can run a stdio server in the sandbox the contract
/// requires: bubblewrap on Linux, Seatbelt on macOS, or the administrator's
/// explicit opt-in on Windows. Every other machine cannot launch one at all.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn sandbox_available() -> bool {
    false
}

/// Whether this Space's sandbox can actually start a program.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn sandbox_smoke() -> bool {
    static SMOKE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

    *SMOKE.get_or_init(sandbox_available)
}

/// The fixed reason this machine cannot run a sandboxed stdio server.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn sandbox_unavailable_reason() -> &'static str {
    NO_SANDBOX
}

/// The trusted variables every server's environment starts from.
///
/// These are values the Space builds, never a package's: a fixed sandbox
/// `PATH`, a `HOME` and a `TMPDIR` inside the mounts. A sandboxed server
/// inherits them from the bubblewrap process; an unsandboxed one gets them from
/// its launch environment.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn base_environment(spec: &StdioSpec) -> Vec<(OsString, OsString)> {
    vec![
        (OsString::from("PATH"), platform::sandbox_path()),
        (
            OsString::from("HOME"),
            spec.plugin_data.as_os_str().to_owned(),
        ),
        (
            OsString::from("TMPDIR"),
            platform::sandbox_temp_directory(spec),
        ),
    ]
}

/// The environment the bubblewrap process itself starts with.
///
/// Bubblewrap is a dynamically linked program, and its loader acts on variables
/// such as `LD_PRELOAD` before any namespace exists. So this list never holds a
/// package's value: only the trusted base and, when the Space has one, the
/// credential. The credential is inherited by bubblewrap — not passed as an
/// argument — and therefore reaches the server's environment without appearing
/// in `/proc/<pid>/cmdline`.
#[cfg(target_os = "linux")]
fn bwrap_environment(spec: &StdioSpec) -> Vec<(OsString, OsString)> {
    let mut environment = base_environment(spec);
    if let Some(credential) = credential_of(spec) {
        environment.push((OsString::from("NEHA_MCP_TOKEN"), OsString::from(credential)));
    }
    environment
}

/// The package's variables and the Space's roots, as values the sandbox
/// receives.
///
/// The package's variables come first and the Space's `PLUGIN_ROOT` and
/// `PLUGIN_DATA` after them, so a package value with either name is overridden
/// by the Space's own. The token's name is removed: the credential is inherited
/// by bubblewrap and never an argument, so a package's value for that name must
/// not shadow it. These are package data, not Space secrets, so the rest may
/// travel as bubblewrap `--setenv` arguments.
#[cfg(target_os = "linux")]
fn sandboxed_environment(spec: &StdioSpec) -> Vec<(OsString, OsString)> {
    // The credential is never a `--setenv` pair, so a package's value for the
    // token's name could only shadow the one the Space inherits: it is dropped
    // rather than allowed to replace the Space's credential in the server.
    let mut environment: Vec<(OsString, OsString)> = package_environment(spec)
        .into_iter()
        .filter(|(name, _)| name != "NEHA_MCP_TOKEN")
        .collect();
    environment.extend(space_roots(spec));
    environment
}

/// The package's variables, in the order the record holds them.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn package_environment(spec: &StdioSpec) -> Vec<(OsString, OsString)> {
    spec.env
        .iter()
        .map(|(name, value)| (OsString::from(name), OsString::from(value)))
        .collect()
}

/// The Space's two roots, written after the package's variables so they win.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn space_roots(spec: &StdioSpec) -> Vec<(OsString, OsString)> {
    vec![
        (
            OsString::from("PLUGIN_ROOT"),
            spec.plugin_root.as_os_str().to_owned(),
        ),
        (
            OsString::from("PLUGIN_DATA"),
            spec.plugin_data.as_os_str().to_owned(),
        ),
    ]
}

/// The Space's credential, when this server has one.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn credential_of(spec: &StdioSpec) -> Option<&str> {
    spec.credential
        .as_deref()
        .filter(|credential| !credential.is_empty())
}

/// The data root's walk on Linux or macOS, anchored to opened descriptors.
///
/// The root is opened first, and every step is relative to the descriptor of
/// the directory before it: `statat` with `AT_SYMLINK_NOFOLLOW` classifies the
/// component, and `openat` with `O_DIRECTORY | O_NOFOLLOW` opens it only when
/// it is a real directory. A symlink is a fixed escape refusal and any other
/// non-directory is the fixed "not a directory" refusal, so nothing is created
/// through a path the walk did not verify. A missing component is created with
/// `mkdirat` beside the same descriptor and opened the same way, and the
/// working directory is built from the canonical root plus the names the
/// descriptors verified.
///
/// Linux's bubblewrap launch and macOS's Seatbelt launch share this walk: both
/// mount the package's data directory at its canonical path, and both must
/// refuse a symlink another process planted in it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn walk_data_root(
    canonical_root: &Path,
    relative: &Path,
    create: bool,
) -> Result<PathBuf, StdioError> {
    use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, openat, statat};

    let directory_flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut directory = openat(CWD, canonical_root, directory_flags, Mode::empty())
        .map_err(|_| unusable_error(MOUNT_UNREADABLE))?;
    let mut resolved = canonical_root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(unusable_error(WORKING_DIRECTORY_ESCAPES));
        };
        let path = Path::new(name);
        // Classify the component before opening it: with `O_DIRECTORY` a
        // symlink fails as "not a directory", and the fixed reason a link
        // deserves is the escape one.
        let exists = match statat(&directory, path, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => match FileType::from_raw_mode(stat.st_mode) {
                FileType::Symlink => {
                    return Err(sandbox_unavailable_error(WORKING_DIRECTORY_ESCAPES));
                }
                FileType::Directory => true,
                _ => return Err(unusable_error(WORKING_DIRECTORY_MISSING)),
            },
            Err(error) if error == rustix::io::Errno::NOENT => false,
            Err(_) => return Err(unusable_error(WORKING_DIRECTORY_MISSING)),
        };
        if !exists {
            if !create {
                // A listing checks only what is there; the launch creates the
                // missing components and everything after them.
                return Ok(resolved);
            }
            create_data_component(&directory, path)?;
        }
        match openat(&directory, path, directory_flags, Mode::empty()) {
            Ok(opened) => {
                directory = opened;
                resolved.push(name);
            }
            Err(error) => return Err(working_directory_open_error(error)),
        }
    }
    finish_working_directory(&resolved)?;
    Ok(resolved)
}

/// Creates one missing data-rooted component beside its parent descriptor.
///
/// A component another launch created after the walk classified it as missing
/// is not a failure: `mkdirat` answers `EEXIST`, and the caller's `openat`
/// still decides whether the component is a directory it can enter. A file or
/// link that replaced it is refused there.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn create_data_component(directory: &rustix::fd::OwnedFd, name: &Path) -> Result<(), StdioError> {
    use rustix::fs::{Mode, mkdirat};

    match mkdirat(directory, name, Mode::from_bits_truncate(0o777)) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => Ok(()),
        Err(_) => Err(unusable_error(WORKING_DIRECTORY_UNCREATABLE)),
    }
}

/// Maps an error opening one working-directory component to its fixed reason.
///
/// The component's type was checked with `statat` first, so these are the
/// races and permission failures left: either way the walk refuses instead of
/// creating or starting anything through the path.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn working_directory_open_error(error: rustix::io::Errno) -> StdioError {
    match error {
        // `O_NOFOLLOW` refuses a symlink that replaced the checked directory
        // between the two calls, and a path below one could leave the root.
        rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR => {
            sandbox_unavailable_error(WORKING_DIRECTORY_ESCAPES)
        }
        rustix::io::Errno::ACCESS | rustix::io::Errno::PERM => {
            unusable_error(WORKING_DIRECTORY_UNREADABLE)
        }
        _ => unusable_error(WORKING_DIRECTORY_MISSING),
    }
}

/// Checks one specification and prepares the directories its launch needs.
///
/// Validation is static; this also resolves the working directory, creating a
/// missing data-rooted one a component at a time.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn prepare_launch(spec: &StdioSpec) -> Result<(), StdioError> {
    validate_spec(spec)?;
    resolve_working_directory(spec, true)?;
    Ok(())
}

/// Checks one specification the way a launch would, without writing anything.
///
/// A list row uses this: a data-rooted working directory may not be there until
/// the first launch creates it, but every component that is there must be a
/// directory inside the root the sandbox mounts. The checks are the launch's
/// own, minus the directory creation, so a listing reports the reason a launch
/// would and leaves the disk as it was.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn check_launch_spec(spec: &StdioSpec) -> Result<(), StdioError> {
    validate_spec(spec)?;
    resolve_working_directory(spec, false)?;
    Ok(())
}

/// Resolves the working directory inside the directory the sandbox mounts.
///
/// A package-rooted working directory is present in the launch extraction and must
/// already be there. A data-rooted one may be named by a first launch: missing
/// components are then created one at a time. On Unix every step of that walk —
/// the check, the creation, and the next step — is anchored to an opened
/// directory descriptor, so another process renaming or linking a parent
/// between two steps cannot move the traversal, the creation, or the server's
/// working directory outside the canonical data root. A symlink or a
/// non-directory component is a fixed refusal.
///
/// `create` is false for the checks a listing makes: a data-rooted component
/// that does not exist yet is accepted there (the launch creates it), and
/// nothing on disk changes.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn resolve_working_directory(spec: &StdioSpec, create: bool) -> Result<PathBuf, StdioError> {
    let (root, relative, data_rooted) =
        if let Ok(relative) = spec.cwd.strip_prefix(&spec.plugin_root) {
            (&spec.plugin_root, relative, false)
        } else if let Ok(relative) = spec.cwd.strip_prefix(&spec.plugin_data) {
            (&spec.plugin_data, relative, true)
        } else {
            return Err(unusable_error(WORKING_DIRECTORY_ESCAPES));
        };
    let canonical_root =
        std::fs::canonicalize(root).map_err(|_| unusable_error(MOUNT_UNREADABLE))?;
    if data_rooted {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        return walk_data_root(&canonical_root, relative, create);
        #[cfg(windows)]
        return platform::walk_data_root(&canonical_root, relative, create);
    }
    walk_package_working_directory(&canonical_root, relative)
}

/// The package-rooted walk: the extraction created every component already.
///
/// The path is resolved and checked against the canonical package root, so the
/// server starts in the package and never outside it. Nothing is created: a
/// package directory is read-only to the Space.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn walk_package_working_directory(
    canonical_root: &Path,
    relative: &Path,
) -> Result<PathBuf, StdioError> {
    let mut resolved = canonical_root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(unusable_error(WORKING_DIRECTORY_ESCAPES));
        };
        let candidate = resolved.join(name);
        match std::fs::symlink_metadata(&candidate) {
            Ok(_) => {
                let canonical = std::fs::canonicalize(&candidate)
                    .map_err(|_| unusable_error(WORKING_DIRECTORY_UNREADABLE))?;
                if !canonical.starts_with(canonical_root) {
                    return Err(sandbox_unavailable_error(WORKING_DIRECTORY_ESCAPES));
                }
                if !canonical.is_dir() {
                    return Err(unusable_error(WORKING_DIRECTORY_MISSING));
                }
                resolved = canonical;
            }
            Err(_) => return Err(unusable_error(WORKING_DIRECTORY_MISSING)),
        }
    }
    finish_working_directory(&resolved)?;
    Ok(resolved)
}

/// Checks that the server can read the directory it will start in.
///
/// The final directory is opened as a directory, not merely named: the sandbox
/// `chdir`s the server into it, so a path that no longer opens is refused.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn finish_working_directory(resolved: &Path) -> Result<(), StdioError> {
    std::fs::read_dir(resolved).map_err(|_| unusable_error(WORKING_DIRECTORY_UNREADABLE))?;
    Ok(())
}

/// Rejects a specification a sandbox cannot mount or start.
fn validate_spec(spec: &StdioSpec) -> Result<(), StdioError> {
    for (label, path) in [
        ("plugin root", &spec.plugin_root),
        ("plugin data", &spec.plugin_data),
        ("working directory", &spec.cwd),
        ("command", &spec.command),
        ("Space home", &spec.space_home),
    ] {
        if !path.is_absolute() {
            return Err(unusable_error(&format!(
                "the MCP server's {label} is not an absolute path"
            )));
        }
    }
    for (label, path) in [
        ("plugin root", &spec.plugin_root),
        ("plugin data", &spec.plugin_data),
        ("working directory", &spec.cwd),
        ("Space home", &spec.space_home),
    ] {
        if path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(unusable_error(&format!(
                "the MCP server's {label} contains a parent directory"
            )));
        }
    }
    // The sandbox mounts the package and its data; a working directory
    // outside both would be a directory the server cannot see, and a
    // containment check keeps a package from asking for one.
    if !spec.cwd.starts_with(&spec.plugin_root) && !spec.cwd.starts_with(&spec.plugin_data) {
        return Err(unusable_error(
            "the MCP server's working directory is outside the directories the sandbox mounts",
        ));
    }
    for (label, path) in [
        ("plugin root", &spec.plugin_root),
        ("plugin data", &spec.plugin_data),
    ] {
        if path.parent().is_none() {
            return Err(unusable_error(&format!(
                "the MCP server's {label} is the filesystem root"
            )));
        }
        // Mounting a directory that holds either home would show the sandbox
        // the home itself. A package inside a home is mounted by its subtree,
        // which stays fine: the home is the ancestor of the mount, never the
        // mount.
        for variable in ["NEHA_HOME", "HOME"] {
            if let Some(home) = std::env::var_os(variable)
                && Path::new(&home).starts_with(path)
            {
                return Err(unusable_error(&format!(
                    "the MCP server's {label} would mount a home directory"
                )));
            }
        }
    }
    // The explicit launch paths are the package's own subtree, which usually
    // lives inside the Space's home: that subtree is mounted intentionally.
    // The reverse would put the home itself in front of the sandbox, so a path
    // that is the home or holds it is refused.
    let space_home = canonical_or_original(&spec.space_home);
    for (label, path) in [
        ("plugin root", &spec.plugin_root),
        ("plugin data", &spec.plugin_data),
        ("working directory", &spec.cwd),
        ("command", &spec.command),
    ] {
        if space_home.starts_with(canonical_or_original(path)) {
            return Err(unusable_error(&format!(
                "the MCP server's {label} would mount the Space's home directory"
            )));
        }
    }
    for (label, path) in [
        ("plugin root", &spec.plugin_root),
        ("plugin data", &spec.plugin_data),
    ] {
        if !path.is_dir() {
            return Err(unusable_error(&format!(
                "the MCP server's {label} is not a directory"
            )));
        }
    }
    if !is_executable(&spec.command) {
        return Err(unusable_error(NOT_EXECUTABLE));
    }
    Ok(())
}

/// Builds a [`StdioError::Unusable`].
fn unusable_error(message: &str) -> StdioError {
    StdioError::Unusable(message.to_owned())
}

/// Builds a [`StdioError::SandboxUnavailable`].
fn sandbox_unavailable_error(message: &str) -> StdioError {
    StdioError::SandboxUnavailable(message.to_owned())
}

/// Builds a [`StdioError::Unreachable`].
fn unreachable_error(message: &str) -> StdioError {
    StdioError::Unreachable(message.to_owned())
}

/// Builds a [`StdioError::Protocol`].
fn protocol_error(message: &str) -> StdioError {
    StdioError::Protocol(message.to_owned())
}

#[cfg(test)]
mod tests;
