//! Process launch, OS lifetime management (Unix process groups / Windows Job
//! Objects), safe environment inheritance, Windows command/batch quoting, and
//! stderr tail capture for Computer-local MCP servers.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt as _, BufReader};
use tokio::process::Command;

use super::config::{DEFAULT_IDLE_TIMEOUT_SECS, ServerConfig};
use super::redact::{inherited_proxy_environment, redact_failure_against};
use super::rpc::MAX_RPC_LINE_BYTES;
use super::{RunningServer, RuntimeState};

/// The most recent server stderr bytes kept for diagnostics.
const MAX_STDERR_BYTES: usize = 8 * 1024;

#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// The environment variable names a server inherits from this machine.
///
/// Everything else in the daemon's own environment — including Space tokens,
/// Vault values, and the Space's injected shell environment — is withheld.
pub(super) const SAFE_ENV_KEYS: &[&str] = &[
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

#[cfg(test)]
thread_local! {
    /// Counts augmented-PATH construction on this test thread.
    pub(super) static AUGMENTED_PATH_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Kills one server's process group from synchronous code (a dropped request
/// or host).
pub(super) struct ProcessControl {
    pid: AtomicU32,
    pub(super) dirty: AtomicBool,
    #[cfg(windows)]
    job: Mutex<Option<neha_sandbox::win32::JobObject>>,
}

impl ProcessControl {
    pub(super) fn new(pid: u32) -> Self {
        Self {
            pid: AtomicU32::new(pid),
            dirty: AtomicBool::new(false),
            #[cfg(windows)]
            job: Mutex::new(None),
        }
    }

    #[cfg(unix)]
    #[allow(unsafe_code)]
    pub(super) fn kill_sync(&self) {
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
    pub(super) fn kill_sync(&self) {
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
    pub(super) fn forget_sync(&self) {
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

/// Starts one server process with its stdin/stdout pipes and process-group
/// lifetime handle.
pub(super) async fn spawn_process(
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
                    text.push_str(&neha::computer::decode_utf8_lossy(&buffer[..read]));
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
        line_buffer: neha::mcp::LineFrameBuffer::new(MAX_RPC_LINE_BYTES),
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
    if let Some(home) = crate::local::machine_home() {
        extra.extend(crate::local::toolchain_path::toolchain_bin_dirs(&home));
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
pub(super) fn default_server_cwd(directory: &Path, workspace: Option<PathBuf>) -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(workspace) = workspace {
        candidates.push(workspace);
    }
    if let Some(home) = crate::local::machine_home() {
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
pub(super) async fn stderr_tail_after_drain(state: &RuntimeState) -> Option<String> {
    // The stderr pipe is drained by a background task; give it a moment to
    // consume bytes the server wrote before its failure reply.
    tokio::time::sleep(Duration::from_millis(15)).await;
    stderr_tail(state)
}

pub(super) fn attach_stderr(config: &ServerConfig, message: String, tail: Option<&str>) -> String {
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
pub(super) fn resolve_windows_command_in(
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
pub(super) fn is_cmd_script(path: &Path) -> bool {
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
pub(super) fn quote_cmd_arg(argument: &str) -> String {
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
pub(super) fn quote_cmd_command(argument: &str) -> String {
    format!("\"{}\"", escape_cmd_percent(argument))
}

/// Resolves the search `PATH` and `PATHEXT` a server's command sees.
///
/// The owner's configured `env` is read first, matching names without case,
/// because that is the environment the child inherits; the daemon's own
/// process environment is only the fallback.
#[cfg(any(windows, test))]
pub(super) fn windows_search_environment(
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
