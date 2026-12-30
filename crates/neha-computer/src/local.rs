//! The in-process Computer runtime.
//!
//! It executes real shell commands and real file operations. A managed
//! workspace keeps every file tool inside one directory, and its shell is not
//! isolated. A Hosted runtime keeps the same file rules but runs its shell in a
//! minimal bubblewrap rootfs, so a Space can give a Bot an isolated Computer on
//! its own machine.
//!
//! A Local runtime is one Bot's view of a real machine, executed natively as
//! the machine user: the shell inherits the machine's own environment and the
//! file tools reach any place that user may reach. Only the Computer's own
//! configuration stays refused, so a model cannot rewrite the channel
//! credential or the Space's record by accident. The owner's per-machine
//! execution policy and the Space's approvals are the governance; the runtime
//! itself presents no operating-system sandbox for a Local Computer.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::time::Duration;

use thiserror::Error;

use neha::coding_conversation::CodingAgentKind;
use neha::coding_transcript::CodingTranscriptSlice;
use neha::time::Timestamp;

use crate::action::{Action, ActionResult, ByteError, ComputerRuntime};
use crate::picture::Picture;

#[cfg(any(windows, test))]
mod clixml;
pub(crate) mod coding_transcript;
mod document_engine;
mod fs;
#[cfg(feature = "daemon")]
pub(crate) use fs::normalize_dos_path;
pub mod mcp;
pub mod office_runtime;
mod output_spill;
mod process;
mod process_sessions;
#[cfg(unix)]
mod pty;
#[cfg(windows)]
mod pty_windows;
mod shell;
#[cfg(feature = "daemon")]
pub(crate) use shell::worker_tool_capabilities;
mod toolchain_path;
#[cfg(windows)]
mod windows_fs;

pub use document_engine::{
    DocumentPreview, MAX_RENDER_IMAGES, PreviewError, convert_document_preview,
    document_preview_available, document_preview_etag,
};
pub use office_runtime::office_python;
pub use process_sessions::{
    Chunk as ProcessChunk, Cursors as ProcessCursors, DEFAULT_WATCH_MAX_SECS,
    EXITED_BACKGROUND_RETENTION, HOSTED_BACKGROUND_MAX_TTL, HOSTED_BACKGROUND_UNWATCHED_IDLE_TTL,
    MAX_BACKGROUND_PER_BOT as MAX_PROCESS_BACKGROUND_PER_BOT,
    MAX_BACKGROUND_PER_OWNER_PER_BOT as MAX_PROCESS_BACKGROUND_PER_OWNER_PER_BOT,
    MAX_INPUT_BYTES as MAX_PROCESS_INPUT_BYTES, MAX_READ_BYTES as MAX_PROCESS_READ_BYTES,
    MAX_SESSIONS_PER_BOT, MAX_START_WAIT as MAX_PROCESS_START_WAIT, MAX_WAIT as MAX_PROCESS_WAIT,
    MAX_WATCH_IDLE_SECS, MAX_WATCH_MAX_SECS, MIN_WATCH_IDLE_SECS, MIN_WATCH_MAX_SECS,
    Owner as ProcessOwner, ProcessCall, ProcessInfo, ProcessListReply, ProcessManager,
    ProcessReply, ProcessScreen, SessionEnded, SessionEvent, SessionOwner, SessionScope,
    StartRequest as ProcessStartRequest, StartTicket, WatchFired, WatchRequest, WatchUpdate,
};
#[cfg(all(test, unix, feature = "daemon", feature = "test-support"))]
pub(crate) use process_sessions::{wait_for_exit, wait_for_pid};
pub use toolchain_path::machine_home;

#[cfg(windows)]
use process::ActiveShell;
pub use process::DEFAULT_TIMEOUT;
#[cfg(target_os = "linux")]
pub(super) use shell::SCRIPT_FD;
pub use shell::{MAX_COMMAND_BYTES, probe_hosted};
use shell::{find_bwrap, validate_hosted_mounts};

#[cfg(not(windows))]
use fs::open_directory_path;
use fs::path_within;
#[cfg(any(unix, windows))]
use fs::{opened_path, unsafe_folder};

/// The largest file a write tool accepts.
pub use neha::computer::MAX_WRITE_BYTES;
/// The file mode a real-machine write keeps: private to the machine user.
#[cfg(unix)]
const FILE_MODE: u32 = 0o600;

/// Returns the directory holding this build's `neha` binary, when known.
fn default_cli_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
}

/// A Computer runtime backed by one directory.
pub struct LocalRuntime {
    /// The managed workspace, or the Bot's folder on a real machine.
    root: PathBuf,
    mode: Mode,
    /// The bubblewrap binary a Hosted runtime starts its shell under. The file
    /// tools keep the managed rules either way; this field changes only the
    /// shell.
    hosted: Option<PathBuf>,
    /// Whether this runtime is the inside of a Hosted Computer's worker
    /// container. The container is the fence, so the shell runs without
    /// bubblewrap and uses the container's own `/tmp`; file tools keep the
    /// managed Workspace rules.
    container: bool,
    /// The Computer's own configuration directories. A Local Bot reads and
    /// writes the machine natively, and these stay refused by the file tools
    /// so a model cannot rewrite the channel credential or the Space's record.
    system_hidden: Vec<PathBuf>,
    /// Paths the file tools must refuse even when they do not exist yet: a
    /// credential or ticket file the daemon created after the runtime started.
    /// An entry matches itself and anything below it.
    denied: Vec<PathBuf>,
    timeout: Duration,
    /// The process group id of the shell that is running, or 0.
    ///
    /// A channel that goes away must kill the work it asked for, and it cannot
    /// see the child: this slot is the hook. [`cancel_in_flight`] reads it.
    ///
    /// [`cancel_in_flight`]: LocalRuntime::cancel_in_flight
    in_flight: AtomicU32,
    /// The Windows job that owns the in-flight shell's whole process tree.
    ///
    /// The pid keeps cancellation tied to the shell whose slot was taken: an
    /// earlier task finishing late must not close a newer shell's job.
    #[cfg(windows)]
    in_flight_job: std::sync::Mutex<Option<ActiveShell>>,
    /// Serializes the whole shell lifetime, from spawn through output drain.
    /// Overlapping actions therefore cannot replace or close each other's Job.
    shell_lock: tokio::sync::Mutex<()>,
    /// The directory a run works in. It is where relative paths resolve and
    /// where the shell starts.
    cwd: Option<PathBuf>,
    /// Whether the requested run directory was missing or not a folder and the
    /// runtime fell back to the Bot's folder instead.
    cwd_fallback: bool,
    /// Environment entries a shell command sees, on top of the fixed PATH,
    /// HOME, and TMPDIR. A Space puts its short-lived Bot token here. The
    /// daemon reuses one runtime across runs, so its actions update this slot
    /// before they run instead of holding one token forever.
    env: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    /// File credentials a shell command reads as `VAR=<path>` entries.
    ///
    /// The Space replaces the whole list before each action, exactly like the
    /// environment entries. A shell action writes each file into the command's
    /// private directory and removes it when the action ends.
    secret_files: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    /// The directory holding this build's `neha` binary. A Bot's shell finds
    /// the CLI by name, so the skill's commands run where a `neha` install
    /// is not on the fixed system PATH.
    cli_dir: Option<PathBuf>,
    /// The pictures the last action returned, until the loop takes them.
    picture: std::sync::Mutex<Vec<Picture>>,
    /// The sessions this runtime serves, when the Space runs a Computer inside
    /// its own process. A daemon over a channel keeps its sessions in the
    /// channel's own manager instead.
    process_manager: Option<Arc<ProcessManager>>,
}

/// Which kind of machine a runtime drives.
#[derive(Clone, Copy)]
enum Mode {
    /// A managed workspace: the root is also everything a read may reach.
    Managed,
    /// A real machine, executed natively as the machine user.
    Machine,
}

impl LocalRuntime {
    /// A read-only copy of the path fence, so a blocking file read can move
    /// off the async thread without moving the live runtime (its shell slot,
    /// pictures, and process manager) with it.
    pub(super) fn read_handle(&self) -> Self {
        Self {
            root: self.root.clone(),
            mode: self.mode,
            hosted: self.hosted.clone(),
            container: self.container,
            system_hidden: self.system_hidden.clone(),
            denied: self.denied.clone(),
            timeout: self.timeout,
            in_flight: std::sync::atomic::AtomicU32::new(0),
            #[cfg(windows)]
            in_flight_job: std::sync::Mutex::new(None),
            shell_lock: tokio::sync::Mutex::new(()),
            cwd: self.cwd.clone(),
            cwd_fallback: self.cwd_fallback,
            env: Arc::new(std::sync::Mutex::new(Vec::new())),
            secret_files: Arc::new(std::sync::Mutex::new(Vec::new())),
            cli_dir: self.cli_dir.clone(),
            picture: std::sync::Mutex::new(Vec::new()),
            process_manager: None,
        }
    }

    /// Opens a managed workspace, creating it when absent.
    pub fn new(workspace: impl Into<PathBuf>) -> Result<Self, RuntimeError> {
        Self::managed(workspace.into())
    }

    /// Opens a Hosted workspace: a managed workspace whose shell runs in a
    /// minimal bubblewrap rootfs.
    ///
    /// The workspace is created and resolved like a managed one, and it is the
    /// only writable place in the sandbox, where it appears at `/workspace`.
    /// The sandbox is probed here, so a Space never promises a Hosted Computer
    /// on a machine where bubblewrap cannot start it.
    pub fn hosted(workspace: impl Into<PathBuf>) -> Result<Self, RuntimeError> {
        Self::hosted_with_hidden(workspace, Vec::new())
    }

    /// Opens a Hosted workspace with the roots its sandbox must not expose.
    ///
    /// A Hosted sandbox mounts the Space machine's system directories and the
    /// CLI's directory read-only. If the Space home lives under one of those
    /// mounts, the sandbox would expose the record, secrets, or another
    /// Workspace despite the read-only mount, so this constructor refuses that
    /// layout instead of starting it. The Space passes its home here.
    pub fn hosted_with_hidden(
        workspace: impl Into<PathBuf>,
        hidden: Vec<PathBuf>,
    ) -> Result<Self, RuntimeError> {
        let requested = workspace.into();
        std::fs::create_dir_all(&requested)?;
        let workspace = std::fs::canonicalize(&requested)?;
        // The path is built from the Space's resolved home and a Computer id,
        // so a difference after resolving means a symlink sits on it. A later
        // bind would follow that link and expose or write another directory.
        Self::hosted_checked(requested, workspace, hidden)
    }

    fn hosted_checked(
        requested: PathBuf,
        workspace: PathBuf,
        hidden: Vec<PathBuf>,
    ) -> Result<Self, RuntimeError> {
        if requested != workspace {
            return Err(RuntimeError::UnsafeFolder(format!(
                "the Hosted Workspace path uses a symlink: {}",
                requested.display()
            )));
        }
        let hidden: Vec<PathBuf> = hidden
            .into_iter()
            .map(|root| std::fs::canonicalize(&root).map_err(RuntimeError::Io))
            .collect::<Result<_, _>>()?;
        validate_hosted_mounts(&hidden, default_cli_dir().as_deref())?;
        // The old managed runtime ran with the Space user's rights, so a
        // Workspace can already hold a hard link or symlink to a host file.
        // Refuse it before the writable bind: a reset is the owner's repair.
        #[cfg(unix)]
        {
            let folder = Self::open_workspace(&workspace)?;
            fs::scan_bot_folder(&folder, &workspace).map_err(|error| {
                RuntimeError::UnsafeFolder(format!(
                    "{error}; reset the Hosted Computer to clear its Workspace"
                ))
            })?;
        }
        let mut runtime = Self::managed(workspace)?;
        let bwrap = find_bwrap().ok_or_else(no_sandbox)?;
        probe_hosted(&bwrap, &runtime.root)?;
        runtime.hosted = Some(bwrap);

        Ok(runtime)
    }

    /// Creates and resolves a managed workspace and its temporary folder.
    fn managed(workspace: PathBuf) -> Result<Self, RuntimeError> {
        Self::managed_with_scratch(workspace, true)
    }

    /// Creates a managed workspace, optionally preparing its scratch folder.
    ///
    /// A worker's scratch space is the container's `/tmp`, and the Workspace
    /// root is Bot-writable, so a worker must not require a `.tmp` directory
    /// there: a Bot could replace it with a file and break every run.
    fn managed_with_scratch(workspace: PathBuf, scratch: bool) -> Result<Self, RuntimeError> {
        #[cfg(windows)]
        let workspace =
            windows_fs::create_verified_directory(&workspace).map_err(RuntimeError::Io)?;
        #[cfg(not(windows))]
        let workspace = {
            std::fs::create_dir_all(&workspace)?;
            std::fs::canonicalize(&workspace)?
        };
        if scratch {
            #[cfg(windows)]
            windows_fs::create_verified_directory(&workspace.join(".tmp"))
                .map_err(RuntimeError::Io)?;
            #[cfg(not(windows))]
            std::fs::create_dir_all(workspace.join(".tmp"))?;
        }

        Ok(Self {
            root: workspace,
            mode: Mode::Managed,
            hosted: None,
            container: false,
            system_hidden: Vec::new(),
            denied: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            in_flight: AtomicU32::new(0),
            #[cfg(windows)]
            in_flight_job: std::sync::Mutex::new(None),
            shell_lock: tokio::sync::Mutex::new(()),
            cwd: None,
            cwd_fallback: false,
            env: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            secret_files: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            cli_dir: default_cli_dir(),
            picture: std::sync::Mutex::new(Vec::new()),
            process_manager: None,
        })
    }

    /// Opens a Hosted Computer worker's Workspace root.
    ///
    /// The worker container is the fence: this runtime starts no nested
    /// bubblewrap and keeps the managed file rules, so a Bot can reach the
    /// Computer Workspace while the container confines it to that mount. A run
    /// is given its Bot's directory as its working directory by the caller.
    pub fn worker(workspace: impl Into<PathBuf>) -> Result<Self, RuntimeError> {
        let mut runtime = Self::managed_with_scratch(workspace.into(), false)?;
        runtime.container = true;
        Ok(runtime)
    }

    /// Opens one Bot's folder on a real machine, natively.
    pub fn machine(folder: impl Into<PathBuf>) -> Result<Self, RuntimeError> {
        Self::machine_with_hidden(folder, Vec::new())
    }

    /// Opens one Bot's folder on a real machine, with the Computer's own
    /// configuration directories refused by the file tools.
    ///
    /// The folder is created when absent and resolved without a fence. The
    /// hidden roots are the daemon's configuration and credential locations;
    /// a file tool refuses them by their resolved spelling, so a symlink or a
    /// different case cannot reach one.
    pub fn machine_with_hidden(
        folder: impl Into<PathBuf>,
        hidden: Vec<PathBuf>,
    ) -> Result<Self, RuntimeError> {
        let folder = folder.into();
        std::fs::create_dir_all(&folder)?;
        let folder = canonical_machine_folder(&folder)?;
        let hidden = hidden
            .into_iter()
            .map(|root| canonical_machine_folder_or_file(&root))
            .collect::<Result<Vec<_>, _>>()?;
        for root in &hidden {
            if path_within(root, &folder) {
                return Err(unsafe_folder(
                    &folder,
                    format!("it contains the configuration directory {}", root.display()),
                ));
            }
            if path_within(&folder, root) {
                return Err(unsafe_folder(
                    &folder,
                    format!("it sits inside the hidden directory {}", root.display()),
                ));
            }
        }
        Ok(Self::machine_at_root(folder, hidden))
    }

    /// Opens one Bot's folder under a workspace root the caller opened.
    ///
    /// `workspace` is a directory descriptor the daemon opened, and `bot` is
    /// one path component under it: the Bot's locked folder name, or its
    /// identifier when the Space named none. The folder is created when absent.
    pub fn machine_at(
        workspace: &std::fs::File,
        bot: &str,
        hidden: Vec<PathBuf>,
    ) -> Result<Self, RuntimeError> {
        if !is_one_component(OsStr::new(bot)) {
            return Err(RuntimeError::UnsafeFolder(format!(
                "{} is not one folder name; clean it and start again (the default is ~/.neha/local/<bot-folder>)",
                bot
            )));
        }
        let workspace_path = opened_path(workspace).map_err(RuntimeError::Io)?;
        Self::machine_with_hidden(workspace_path.join(bot), hidden)
    }

    /// Builds a native machine runtime around an already resolved folder.
    fn machine_at_root(root: PathBuf, hidden: Vec<PathBuf>) -> Self {
        Self {
            root,
            mode: Mode::Machine,
            hosted: None,
            container: false,
            system_hidden: hidden,
            denied: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            in_flight: AtomicU32::new(0),
            #[cfg(windows)]
            in_flight_job: std::sync::Mutex::new(None),
            shell_lock: tokio::sync::Mutex::new(()),
            cwd: None,
            cwd_fallback: false,
            env: Arc::new(std::sync::Mutex::new(Vec::new())),
            secret_files: Arc::new(std::sync::Mutex::new(Vec::new())),
            cli_dir: default_cli_dir(),
            picture: std::sync::Mutex::new(Vec::new()),
            process_manager: None,
        }
    }

    /// Opens a machine's workspace root without following a symlink, creating
    /// it when absent.
    pub fn open_workspace(workspace: impl AsRef<Path>) -> Result<std::fs::File, RuntimeError> {
        let workspace = workspace.as_ref();
        workspace_is_reachable(workspace).map_err(RuntimeError::Unavailable)?;
        #[cfg(windows)]
        let workspace =
            windows_fs::create_workspace_directory(workspace).map_err(RuntimeError::Io)?;
        #[cfg(not(windows))]
        let workspace = workspace.to_path_buf();
        #[cfg(not(windows))]
        std::fs::create_dir_all(&workspace)?;
        workspace_is_writable(&workspace).map_err(RuntimeError::Unavailable)?;
        #[cfg(windows)]
        {
            windows_fs::open_workspace_for_write(&workspace).map_err(RuntimeError::Io)
        }
        #[cfg(not(windows))]
        {
            open_directory_path(&workspace).map_err(RuntimeError::Io)
        }
    }

    /// Marks paths the file tools must refuse even when they do not exist yet.
    ///
    /// The daemon passes its configuration, session credential, and ticket
    /// locations here: the file tools refuse the paths themselves even when a
    /// file appears later.
    #[must_use]
    pub fn with_denied(mut self, denied: Vec<PathBuf>) -> Self {
        #[cfg(windows)]
        let denied = denied
            .into_iter()
            .map(|path| {
                let dos = windows_fs::normalize_dos_path(&path);
                windows_fs::final_target_path(&dos).unwrap_or_else(|_| {
                    neha::folder::normalize_recorded_for(
                        &dos.to_string_lossy(),
                        neha::folder::PathStyle::Windows,
                    )
                    .map(PathBuf::from)
                    .unwrap_or(dos)
                })
            })
            .collect::<Vec<_>>();
        self.denied = denied;
        self
    }

    /// Sets the environment every shell command sees.
    #[must_use]
    pub fn with_env(mut self, env: Vec<(String, String)>) -> Self {
        self.env = Arc::new(std::sync::Mutex::new(env));
        self
    }

    /// Replaces the environment for the next action on this runtime.
    pub fn set_env(&self, env: Vec<(String, String)>) {
        if let Ok(mut slot) = self.env.lock() {
            *slot = env;
        }
    }

    /// Sets the file credentials every shell action of this run can read.
    #[must_use]
    pub fn with_secret_files(mut self, secret_files: Vec<(String, String)>) -> Self {
        self.secret_files = Arc::new(std::sync::Mutex::new(secret_files));
        self
    }

    /// Replaces the file credentials for the next action on this runtime.
    ///
    /// Like [`set_env`](Self::set_env), the whole list is replaced: a
    /// credential the User removes stops arriving with the next action.
    pub fn set_secret_files(&self, secret_files: Vec<(String, String)>) {
        if let Ok(mut slot) = self.secret_files.lock() {
            *slot = secret_files;
        }
    }

    /// Serves managed process sessions through one session manager.
    ///
    /// A Computer the Space runs inside its own process owns the manager; a
    /// daemon over a channel passes the frame's own credentials to
    /// [`ProcessManager::start`] instead and never sets this.
    #[must_use]
    pub fn with_process_manager(mut self, manager: Arc<ProcessManager>) -> Self {
        self.process_manager = Some(manager);
        self
    }

    /// Reads one historical transcript slice for a coding-agent session.
    ///
    /// Only events inside `[started_at, ended_at]` are returned, and the
    /// session id, path whitelist, symlink refusal, and size bounds apply
    /// exactly as they do for the daemon's WebSocket RPC. The raw text must
    /// still pass the Space's scrubber before it is stored or shown.
    pub async fn coding_transcript_slice(
        &self,
        tool: CodingAgentKind,
        agent_session_id: &str,
        started_at: Timestamp,
        ended_at: Timestamp,
    ) -> Result<CodingTranscriptSlice, String> {
        coding_transcript::read_historical_slice(self, tool, agent_session_id, started_at, ended_at)
            .await
    }

    /// Serves one managed process call in this Computer's own process.
    ///
    /// The runtime serves no sessions without a manager, which is the state of
    /// a runtime a channel drives: its sessions belong to the channel.
    pub async fn process(
        &self,
        bot: neha::id::Id,
        run: neha::id::Id,
        call: ProcessCall,
        cursors: ProcessCursors,
    ) -> ActionResult {
        let Some(manager) = self.process_manager.clone() else {
            return ActionResult::failed(
                "this Computer serves no managed process sessions in this process",
            );
        };
        let bot = bot.to_string();
        let run = run.to_string();
        let owner = ProcessOwner {
            bot: &bot,
            run: &run,
        };
        match call {
            ProcessCall::Start {
                command,
                cwd,
                pty,
                wait_ms,
                background,
                label,
                notify_on_exit,
                watch_idle_secs,
                watch_max_secs,
            } => {
                let env = self.env.lock().map(|env| env.clone()).unwrap_or_default();
                let secret_files = self
                    .secret_files
                    .lock()
                    .map(|files| files.clone())
                    .unwrap_or_default();
                process_reply(
                    manager
                        .start_now(
                            self,
                            ProcessStartRequest {
                                bot: owner.bot,
                                run: owner.run,
                                command: &command,
                                cwd: cwd.as_deref(),
                                pty,
                                wait: Duration::from_millis(wait_ms),
                                env: &env,
                                secret_files: &secret_files,
                                background,
                                // A Computer the Space runs in its own
                                // process has no separate owner key on the
                                // tool call; the manager falls back to the Run
                                // that asked, which is still Space-chosen.
                                owner_key: None,
                                label: label.as_deref(),
                                notify_on_exit,
                                watch: watch_idle_secs
                                    .filter(|secs| *secs > 0)
                                    .map(|secs| WatchRequest::from_secs(secs, watch_max_secs)),
                                max_ttl: None,
                                unwatched_idle_ttl: None,
                            },
                        )
                        .await,
                )
            }
            ProcessCall::Read {
                session,
                wait_ms,
                wait_for_exit,
                view,
                watch_idle_secs,
                watch_max_secs,
                ..
            } => process_reply(
                manager
                    .read(
                        owner,
                        &session,
                        cursors,
                        Duration::from_millis(wait_ms),
                        wait_for_exit,
                        view,
                        watch_idle_secs
                            .map(|secs| WatchUpdate::from_secs_with_max(secs, watch_max_secs)),
                    )
                    .await,
            ),
            ProcessCall::Write {
                session,
                input,
                signal,
                watch_idle_secs,
                watch_max_secs,
            } => process_reply(
                manager
                    .write(
                        owner,
                        &session,
                        input.as_deref(),
                        signal,
                        watch_idle_secs
                            .map(|secs| WatchUpdate::from_secs_with_max(secs, watch_max_secs)),
                    )
                    .await,
            ),
            ProcessCall::Stop { session } => {
                process_reply(manager.stop(owner, &session, cursors).await)
            }
            ProcessCall::List => process_list_reply(manager.list(owner).await),
        }
    }

    /// Applies one request's access choice and this run's directory.
    ///
    /// A Local Computer executes natively, so the frame's `full_access`,
    /// `write_roots`, `read_roots`, and grants no longer fence anything: the
    /// wire fields stay for v18 compatibility and the Space's approval logic,
    /// and this runtime serves every Local action the same way. The run's
    /// directory alone changes the runtime: it is where relative paths resolve
    /// and where the shell starts.
    pub fn with_machine_access(
        &self,
        full_access: bool,
        grants: &[String],
        cwd: Option<&str>,
    ) -> Result<Self, RuntimeError> {
        self.with_request_access(full_access, grants, &[], cwd, Some(grants), Some(&[]))
    }

    pub(crate) fn with_request_access(
        &self,
        full_access: bool,
        roots: &[String],
        read_roots: &[String],
        cwd: Option<&str>,
        current_grants: Option<&[String]>,
        current_read_grants: Option<&[String]>,
    ) -> Result<Self, RuntimeError> {
        self.with_request_access_fallback(
            full_access,
            roots,
            read_roots,
            cwd,
            current_grants,
            current_read_grants,
            false,
        )
    }

    /// Applies one request's access choice and run directory, optionally
    /// falling back to the Bot's folder when the configured directory is
    /// missing or is not a folder.
    ///
    /// Only a missing directory, a non-directory component, or an existing
    /// non-directory falls back. A permission or other I/O failure stays an
    /// error so the action reports it instead of running somewhere else.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn with_request_access_fallback(
        &self,
        full_access: bool,
        roots: &[String],
        read_roots: &[String],
        cwd: Option<&str>,
        current_grants: Option<&[String]>,
        current_read_grants: Option<&[String]>,
        fallback: bool,
    ) -> Result<Self, RuntimeError> {
        let _ = (
            full_access,
            roots,
            read_roots,
            current_grants,
            current_read_grants,
        );
        let mut runtime = self.reopened()?;
        if let Some(directory) = cwd {
            match runtime.open_run_directory(directory) {
                Ok(path) => {
                    runtime.cwd = Some(path);
                }
                Err(error) if fallback && run_directory_can_fallback(&error) => {
                    runtime.cwd = None;
                    runtime.cwd_fallback = true;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(runtime)
    }

    /// Returns whether a missing configured run directory fell back to the
    /// Bot's folder for this request.
    #[must_use]
    #[cfg_attr(not(feature = "daemon"), allow(dead_code))]
    pub(crate) fn cwd_fallback(&self) -> bool {
        self.cwd_fallback
    }

    /// Copies this runtime's opened machine and Bot folder without an access
    /// decision: the copy starts with no run directory.
    fn reopened(&self) -> Result<Self, RuntimeError> {
        let env = self.env.lock().map(|env| env.clone()).unwrap_or_default();
        let secret_files = self
            .secret_files
            .lock()
            .map(|files| files.clone())
            .unwrap_or_default();

        Ok(Self {
            root: self.root.clone(),
            mode: match self.mode {
                Mode::Managed => Mode::Managed,
                Mode::Machine => Mode::Machine,
            },
            hosted: self.hosted.clone(),
            container: self.container,
            system_hidden: self.system_hidden.clone(),
            denied: self.denied.clone(),
            timeout: self.timeout,
            in_flight: AtomicU32::new(0),
            #[cfg(windows)]
            in_flight_job: std::sync::Mutex::new(None),
            shell_lock: tokio::sync::Mutex::new(()),
            cwd: None,
            cwd_fallback: false,
            env: Arc::new(std::sync::Mutex::new(env)),
            secret_files: Arc::new(std::sync::Mutex::new(secret_files)),
            cli_dir: self.cli_dir.clone(),
            picture: std::sync::Mutex::new(Vec::new()),
            process_manager: None,
        })
    }

    /// Opens the directory a run works in.
    ///
    /// The directory must already exist. A relative path resolves against the
    /// runtime's current base. A hidden or denied directory is refused: the
    /// run may not start inside the Computer's own configuration.
    fn open_run_directory(&self, directory: &str) -> Result<PathBuf, RuntimeError> {
        // As with a grant, the Space hands over an already normalized path:
        // this edge trims nothing, so a name with a trailing space still names
        // its own folder.
        let raw = requested_input(directory).map_err(RuntimeError::Access)?;
        let requested = Path::new(&raw);
        let joined = if requested.is_absolute() {
            requested.to_path_buf()
        } else {
            self.base().join(requested)
        };
        let resolved = std::fs::canonicalize(&joined).map_err(|error| {
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) {
                RuntimeError::Access(format!("{NOT_FOLDER_ERROR}: {directory}"))
            } else {
                RuntimeError::Io(error)
            }
        })?;
        #[cfg(windows)]
        let resolved = windows_fs::normalize_dos_path(&resolved);
        let metadata = std::fs::metadata(&resolved).map_err(RuntimeError::Io)?;
        if !metadata.is_dir() {
            return Err(RuntimeError::Access(format!(
                "{NOT_FOLDER_ERROR}: {directory}"
            )));
        }
        if self.is_hidden(&resolved) || self.is_denied(&resolved) {
            return Err(RuntimeError::Access(format!(
                "the folder is hidden or protected on this Computer: {directory}"
            )));
        }
        if matches!(self.mode, Mode::Managed) && !path_within(&resolved, &self.root) {
            return Err(RuntimeError::Access(format!(
                "the working directory must stay inside this Computer's workspace: {directory}"
            )));
        }
        Ok(resolved)
    }

    /// Sets the directory a run works in.
    ///
    /// The directory must exist; it is never created. Relative file paths
    /// resolve against it and the shell starts there. A machine runtime takes
    /// its per-request directory through
    /// [`with_machine_access`](LocalRuntime::with_machine_access) instead.
    ///
    /// A Hosted runtime only accepts a directory inside its workspace: the
    /// sandbox sees the workspace at `/workspace` and no other host path
    /// reaches it, so a host working directory would name nothing there.
    pub fn with_working_dir(mut self, directory: &str) -> Result<Self, RuntimeError> {
        let path = std::fs::canonicalize(directory.trim()).map_err(|error| {
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) {
                RuntimeError::Access(format!("{NOT_FOLDER_ERROR}: {directory}"))
            } else {
                RuntimeError::Io(error)
            }
        })?;
        #[cfg(windows)]
        let path = windows_fs::normalize_dos_path(&path);
        let metadata = std::fs::metadata(&path).map_err(RuntimeError::Io)?;
        if !metadata.is_dir() {
            return Err(RuntimeError::Access(format!(
                "{NOT_FOLDER_ERROR}: {}",
                path.display()
            )));
        }
        if self.is_hidden(&path) || self.is_denied(&path) {
            return Err(RuntimeError::Access(format!(
                "the folder is hidden or protected on this Computer: {}",
                path.display()
            )));
        }
        if self.hosted.is_some() && !path_within(&path, &self.root) {
            return Err(RuntimeError::Access(format!(
                "a Hosted working directory must stay inside its workspace: {}",
                path.display()
            )));
        }
        self.cwd = Some(path);
        Ok(self)
    }

    /// Returns the managed workspace, or the Bot's folder on a real machine.
    #[must_use]
    pub fn workspace(&self) -> &Path {
        &self.root
    }

    /// The directory relative paths resolve against.
    fn base(&self) -> &Path {
        self.cwd.as_deref().unwrap_or(&self.root)
    }
}

/// Returns whether a Workspace directory can be opened, creating it when it is
/// only missing.
///
/// An existing directory is reachable, while an existing non-directory is an
/// error the owner can act on. A directory under a removable-volume mount
/// point is reachable only when that volume is really mounted: a plain folder
/// someone made under `/mnt`, `/media`, `/run/media`, or `/Volumes` is not a
/// disk, and writing there would fill the system disk instead of the one the
/// owner meant to attach. A normal directory the owner removed stays
/// reachable, so the caller can recreate it.
pub fn workspace_is_reachable(path: &Path) -> Result<(), String> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(format!(
                "working directory {} is not a directory; choose another working directory in Settings",
                path.display()
            ));
        }
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) => {}
        Err(error) => {
            return Err(format!(
                "working directory {} is unavailable: {error}; reconnect the disk or choose another working directory in Settings",
                path.display()
            ));
        }
    }
    // Resolve the longest existing prefix first: a symlink can place even an
    // existing or not-yet-created path under a volume mount point.
    let resolved = resolved_workspace_path(path);
    workspace_volume_attached(path, &resolved)
}

/// Returns whether a Workspace directory accepts a new file.
///
/// A directory can exist and still refuse writes, such as a read-only disk or
/// a restricted folder; a Run cannot work there. A short-lived probe file named
/// `NEHA_WRITE_PROBE-<random>` is created exclusively and removed at once, so
/// the check tests the real permission instead of guessing from file modes.
pub fn workspace_is_writable(path: &Path) -> Result<(), String> {
    let probe = path.join(format!("NEHA_WRITE_PROBE-{}", neha::id::Id::new()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
            Ok(())
        }
        Err(error) => Err(format!(
            "the working directory {} is not writable: {error}; choose another working directory in Settings",
            path.display()
        )),
    }
}

/// Resolves a path through the symlinks of its longest existing prefix.
///
/// A path that does not exist yet keeps its missing tail where it was named,
/// so a not-yet-created Workspace still finds the volume it belongs to.
fn resolved_workspace_path(path: &Path) -> PathBuf {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |dir| dir.join(path))
    };
    let mut existing = path.as_path();
    let mut missing = Vec::new();
    loop {
        if let Ok(resolved) = std::fs::canonicalize(existing) {
            let mut resolved = resolved;
            for part in missing.iter().rev() {
                resolved.push(part);
            }
            return resolved;
        }
        let Some(name) = existing.file_name() else {
            return path;
        };
        missing.push(name.to_owned());
        match existing.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => existing = parent,
            _ => return path,
        }
    }
}

/// Refuses a path whose external-volume area has no real mount above it.
#[cfg(target_os = "linux")]
fn workspace_volume_attached(path: &Path, resolved: &Path) -> Result<(), String> {
    let mount_points = linux_mount_points().unwrap_or_default();
    for candidate in [path, resolved] {
        if linux_mount_base(candidate).is_none() {
            continue;
        }
        if linux_mounted_ancestor(candidate, &mount_points, different_device).is_none() {
            let anchor = linux_volume_anchor(candidate);
            return Err(unmounted_workspace_error(path, &anchor));
        }
    }
    Ok(())
}

/// Returns the removable-volume base a Linux path belongs to, if any.
///
/// `/mnt`, `/media`, and `/run/media` are where desktop Linux mounts external
/// disks; the base itself is included because a disk can be mounted directly
/// there. Anywhere else is an ordinary internal directory.
#[cfg(target_os = "linux")]
fn linux_mount_base(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let names: Vec<&OsStr> = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect();
    match names.first()?.to_str()? {
        "mnt" => Some(PathBuf::from("/mnt")),
        "media" => Some(PathBuf::from("/media")),
        "run" if names.get(1).and_then(|name| name.to_str()) == Some("media") => {
            Some(PathBuf::from("/run/media"))
        }
        _ => None,
    }
}

/// Returns the first ancestor of `path` that is a real mount, if any.
///
/// The walk starts at the path itself and climbs to the external-volume base,
/// so a disk mounted at `/mnt` or at a two-segment `/media/usb` admits its
/// descendants, while an ordinary directory under those areas has no mounted
/// ancestor and is refused before a ghost folder could be created.
#[cfg(target_os = "linux")]
fn linux_mounted_ancestor(
    path: &Path,
    mount_points: &[PathBuf],
    device_differs: impl Fn(&Path, &Path) -> bool,
) -> Option<PathBuf> {
    let base = linux_mount_base(path)?;
    let mut current = path;
    loop {
        let mounted = linux_mountinfo_lists(current, mount_points)
            || current
                .parent()
                .is_some_and(|parent| device_differs(current, parent));
        if mounted {
            return Some(current.to_path_buf());
        }
        if current == base {
            return None;
        }
        let parent = current.parent()?;
        if !parent.starts_with(&base) {
            return None;
        }
        current = parent;
    }
}

/// Returns the path named in the refusal for an unmounted Linux volume.
///
/// The first component below the external-volume base is the volume the owner
/// meant to attach, such as `/mnt/disk` or `/media/usb`.
#[cfg(target_os = "linux")]
fn linux_volume_anchor(path: &Path) -> PathBuf {
    let Some(base) = linux_mount_base(path) else {
        return path.to_path_buf();
    };
    let mut anchor = base.clone();
    if let Ok(relative) = path.strip_prefix(&base)
        && let Some(first) = relative.components().next()
    {
        anchor.push(first.as_os_str());
    }
    anchor
}

/// Returns whether `/proc/self/mountinfo` names `anchor` as a mount point.
#[cfg(target_os = "linux")]
fn linux_mountinfo_lists(anchor: &Path, mount_points: &[PathBuf]) -> bool {
    let canonical = std::fs::canonicalize(anchor).unwrap_or_else(|_| anchor.to_path_buf());
    mount_points
        .iter()
        .any(|point| *point == anchor || *point == canonical)
}

/// Returns every mount point Linux reports for this process.
#[cfg(target_os = "linux")]
fn linux_mount_points() -> Option<Vec<PathBuf>> {
    let text = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    Some(
        text.lines()
            .filter_map(|line| line.split(' ').nth(4))
            .map(|field| PathBuf::from(decode_mountinfo_field(field)))
            .collect(),
    )
}

/// Decodes one `/proc/self/mountinfo` field's octal escapes.
///
/// The kernel writes spaces, tabs, newlines, and backslashes as `\040`,
/// `\011`, `\012`, and `\134`; every other byte stays as written.
#[cfg(target_os = "linux")]
fn decode_mountinfo_field(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\'
            && index + 3 < bytes.len()
            && bytes[index + 1..=index + 3]
                .iter()
                .all(|byte| matches!(byte, b'0'..=b'7'))
        {
            let value = (bytes[index + 1] - b'0') * 64
                + (bytes[index + 2] - b'0') * 8
                + (bytes[index + 3] - b'0');
            decoded.push(value);
            index += 4;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Returns whether two paths sit on different filesystems.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn different_device(left: &Path, right: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(left), std::fs::metadata(right)) {
        (Ok(left), Ok(right)) => left.dev() != right.dev(),
        _ => false,
    }
}

/// Refuses a path under an unmounted macOS volume.
///
/// `/Volumes/<name>` is a mounted volume when it lives on another device than
/// `/Volumes`, or when it is the system volume's link to `/` (for example
/// `/Volumes/Macintosh HD`). A plain folder on the system disk is not a disk.
#[cfg(target_os = "macos")]
fn workspace_volume_attached(path: &Path, resolved: &Path) -> Result<(), String> {
    for candidate in [path, resolved] {
        let Some(anchor) = macos_mount_anchor(candidate) else {
            continue;
        };
        let is_dir = std::fs::metadata(&anchor).is_ok_and(|metadata| metadata.is_dir());
        let attached = macos_volume_decision(
            is_dir,
            symlink_to_root(&anchor),
            different_device(&anchor, Path::new("/Volumes")),
        );
        if !attached {
            return Err(unmounted_workspace_error(path, &anchor));
        }
    }
    Ok(())
}

/// Returns the mounted-volume prefix a macOS path lives under, if any.
#[cfg(target_os = "macos")]
fn macos_mount_anchor(path: &Path) -> Option<PathBuf> {
    let names: Vec<&OsStr> = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect();
    if names.first().and_then(|name| name.to_str()) != Some("Volumes") {
        return None;
    }
    let volume = names.get(1)?;
    Some(Path::new("/Volumes").join(volume))
}

/// Whether a macOS `/Volumes/<name>` anchor names an attached volume.
#[cfg(any(target_os = "macos", test))]
fn macos_volume_decision(is_dir: bool, links_to_root: bool, different_device: bool) -> bool {
    links_to_root || (is_dir && different_device)
}

/// Whether `path` is a symlink whose target is the filesystem root.
///
/// macOS maps its system volume to `/Volumes/Macintosh HD -> /`; that is a
/// mounted volume even though it shares `/Volumes`'s device.
#[cfg(any(target_os = "macos", test))]
fn symlink_to_root(path: &Path) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return false;
    };
    metadata.file_type().is_symlink()
        && std::fs::canonicalize(path).is_ok_and(|target| target == Path::new("/"))
}

/// Refuses a path on a drive that is not connected.
#[cfg(windows)]
fn workspace_volume_attached(path: &Path, _resolved: &Path) -> Result<(), String> {
    use std::path::Prefix;

    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Ok(());
    };
    let root = match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            PathBuf::from(format!("{}:\\", char::from(letter)))
        }
        _ => return Ok(()),
    };
    match std::fs::metadata(&root) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        _ => Err(format!(
            "working directory {} is unavailable: drive {} is not connected; reconnect the disk or choose another working directory in Settings",
            path.display(),
            root.display()
        )),
    }
}

/// Accepts every path on a platform without removable-volume paths.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn workspace_volume_attached(_path: &Path, _resolved: &Path) -> Result<(), String> {
    Ok(())
}

/// The human refusal for a Workspace under an unmounted volume.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn unmounted_workspace_error(path: &Path, anchor: &Path) -> String {
    format!(
        "working directory {} is unavailable: {} is not mounted; reconnect the disk or choose another working directory in Settings",
        path.display(),
        anchor.display()
    )
}

/// Resolves a machine directory path, creating it when absent.
fn canonical_machine_folder(path: &Path) -> Result<PathBuf, RuntimeError> {
    let resolved = std::fs::canonicalize(path)?;
    #[cfg(windows)]
    let resolved = windows_fs::normalize_dos_path(&resolved);
    let metadata = std::fs::metadata(&resolved)?;
    if !metadata.is_dir() {
        return Err(unsafe_folder(path, "it is not a directory"));
    }
    Ok(resolved)
}

/// Resolves a hidden root, which may be a directory or a single file.
fn canonical_machine_folder_or_file(path: &Path) -> Result<PathBuf, RuntimeError> {
    let resolved = std::fs::canonicalize(path)?;
    #[cfg(windows)]
    let resolved = windows_fs::normalize_dos_path(&resolved);
    let metadata = std::fs::metadata(&resolved)?;
    if !metadata.is_file() && !metadata.is_dir() {
        return Err(RuntimeError::NoSandbox(format!(
            "the hidden path {} is not a regular file or a directory",
            resolved.display()
        )));
    }
    Ok(resolved)
}

/// Family of a path argument the runtime accepts from a frame.
fn requested_input(input: &str) -> Result<String, String> {
    if input.trim().is_empty() {
        return Err("the path is empty".to_owned());
    }
    Ok(input.to_owned())
}

/// Turns one session answer into the tool result the loop records.
fn process_reply(result: Result<ProcessReply, String>) -> ActionResult {
    match result {
        Ok(reply) => match serde_json::to_string(&reply) {
            Ok(text) => ActionResult::succeeded(crate::ToolOutput::full(text)),
            Err(error) => {
                ActionResult::failed(format!("cannot serialize the session's answer: {error}"))
            }
        },
        Err(message) => ActionResult::failed(message),
    }
}

/// Turns one session listing into the tool result the loop records.
fn process_list_reply(reply: ProcessListReply) -> ActionResult {
    match serde_json::to_string(&reply) {
        Ok(text) => ActionResult::succeeded(crate::ToolOutput::full(text)),
        Err(error) => {
            ActionResult::failed(format!("cannot serialize the session listing: {error}"))
        }
    }
}

impl ComputerRuntime for LocalRuntime {
    // The trait promises a `Send` future; `async fn` would not state that.
    #[allow(clippy::manual_async_fn)]
    fn execute(&self, action: Action) -> impl std::future::Future<Output = ActionResult> + Send {
        async move {
            self.clear_picture();
            match action {
                Action::Shell { command } => self.shell(&command).await,
                Action::ReadFile {
                    path,
                    offset,
                    limit,
                } => self.read_file(&path, offset, limit).await,
                Action::WriteFile { path, content } => self.write_file(&path, &content, false),
                Action::AppendFile { path, content } => self.write_file(&path, &content, true),
                Action::EditFile {
                    path,
                    old_string,
                    new_string,
                    replace_all,
                } => {
                    self.edit_file(&path, &old_string, &new_string, replace_all)
                        .await
                }
                Action::ListFiles { path } => self.list_files(&path),
                // A desktop is the Computer daemon's, not a runtime's: a
                // runtime that reaches here has no screen to act on.
                Action::Screen { .. } => {
                    ActionResult::failed("this Computer has no screen for a run to act on")
                }
                Action::RunScript {
                    name,
                    content,
                    arguments,
                } => self.run_script(&name, &content, &arguments).await,
                Action::Document { operation } => self.document(&operation).await,
            }
        }
    }

    fn take_picture(&self) -> Option<Picture> {
        self.picture
            .lock()
            .ok()
            .and_then(|mut pictures| (!pictures.is_empty()).then(|| pictures.remove(0)))
    }

    fn take_pictures(&self) -> Vec<Picture> {
        self.picture
            .lock()
            .map(|mut pictures| std::mem::take(&mut *pictures))
            .unwrap_or_default()
    }

    fn put_picture(&self, picture: Picture) {
        self.keep_picture(picture);
    }

    // A File take reads what the runtime can reach: the managed workspace, or
    // anything the machine user can read. One transfer is at most
    // `neha::file::MAX_TRANSFER_BYTES`, keeping in-memory WebSocket frames
    // bounded; the tool action above keeps its own 8 MiB read cap.
    fn read_bytes(
        &self,
        path: &str,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, ByteError>> + Send {
        self.read_bytes_future(path)
    }

    // A File delivery writes where the runtime lets it write: the managed
    // workspace, or anywhere the machine user may write on a real machine.
    // The limit is one `neha::file::MAX_TRANSFER_BYTES` transfer; the write
    // tool above keeps its own 64 KiB cap.
    fn write_bytes(
        &self,
        path: &str,
        bytes: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<(), ByteError>> + Send {
        self.write_bytes_future(path, bytes)
    }
}

impl LocalRuntime {
    /// Clears the one-action picture slot before another action starts.
    fn clear_picture(&self) {
        if let Ok(mut slot) = self.picture.lock() {
            slot.clear();
        }
    }

    /// Keeps the picture a successful image read produced for the loop.
    fn keep_picture(&self, picture: Picture) {
        if let Ok(mut slot) = self.picture.lock() {
            slot.push(picture);
        }
    }

    /// Keeps every picture a document render produced for the loop.
    fn keep_pictures(&self, pictures: Vec<Picture>) {
        if let Ok(mut slot) = self.picture.lock() {
            slot.extend(pictures);
        }
    }
}

/// The error a Hosted constructor returns when bubblewrap is absent.
fn no_sandbox() -> RuntimeError {
    RuntimeError::NoSandbox("bwrap was not found on PATH; install bubblewrap".to_owned())
}

/// Returns whether a name is exactly one normal path component.
fn is_one_component(name: &OsStr) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(part)) if part == name)
        && components.next().is_none()
}

/// The runtime cannot open its workspace or start a Hosted sandbox.
#[derive(Debug, Error)]
pub enum RuntimeError {
    /// A directory could not be created or read.
    #[error("workspace error: {0}")]
    Io(#[from] std::io::Error),
    /// Bubblewrap is missing or cannot start a Hosted sandbox on this machine.
    #[error("the machine cannot be fenced: {0}")]
    NoSandbox(String),
    /// The Bot's folder cannot be served because of what it holds or where it
    /// sits; the message names the folder and what to clean.
    #[error("{0}")]
    UnsafeFolder(String),
    /// A folder the owner granted, or a run's directory, cannot be used.
    #[error("access error: {0}")]
    Access(String),
    /// A Workspace cannot be opened because its directory or volume is not
    /// reachable.
    #[error("{0}")]
    Unavailable(String),
}

/// Whether a configured run directory failed only because it is missing or is
/// not a folder, so the Bot's own folder is a safe fallback.
fn run_directory_can_fallback(error: &RuntimeError) -> bool {
    match error {
        RuntimeError::Io(error) => matches!(
            error.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        ),
        RuntimeError::Access(message) => message.starts_with(NOT_FOLDER_ERROR),
        _ => false,
    }
}

/// The error prefix `open_run_directory` uses for a non-directory path.
const NOT_FOLDER_ERROR: &str = "the working directory is not a folder";

/// What the integration tests need from inside this module.
///
/// Integration tests live in `tests/` and see only the crate's public
/// interface. The fixtures that build a runtime by hand and the accessors for
/// the fields the tests inspect live here, behind the `test-support` feature,
/// so a production build keeps them out.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    use std::path::{Path, PathBuf};

    pub use super::toolchain_path::machine_home;
    pub use super::{DEFAULT_TIMEOUT, LocalRuntime, RuntimeError};

    /// The largest content a write tool accepts, and a skill script's bytes.
    pub const MAX_WRITE_BYTES: usize = super::MAX_WRITE_BYTES;

    /// The longest file name a skill script may be written under.
    pub const MAX_SCRIPT_NAME_BYTES: usize = super::shell::MAX_SCRIPT_NAME_BYTES;

    /// How many arguments one skill script may take.
    pub const MAX_SCRIPT_ARGUMENTS: usize = super::shell::MAX_SCRIPT_ARGUMENTS;

    /// How large one skill script argument may be.
    pub const MAX_SCRIPT_ARGUMENT_BYTES: usize = super::shell::MAX_SCRIPT_ARGUMENT_BYTES;

    /// Builds a real-machine runtime for the file tools alone.
    ///
    /// Creating a machine runtime probes no sandbox, so these tests run on any
    /// host. The hidden root is attached after construction, so a test may
    /// hide the Bot's own folder and prove the file tools refuse everything
    /// under it.
    pub fn file_runtime(root: &Path, hidden: &Path) -> LocalRuntime {
        let mut runtime =
            LocalRuntime::machine(root).expect("a machine runtime opens without a sandbox");
        runtime
            .system_hidden
            .push(std::fs::canonicalize(hidden).unwrap_or_else(|_| hidden.to_path_buf()));
        runtime
    }

    /// Builds a real-machine runtime for the file tools that hides nothing.
    pub fn file_runtime_without_hidden(root: &Path) -> LocalRuntime {
        LocalRuntime::machine(root).expect("a machine runtime opens without a sandbox")
    }

    /// Makes one request's access choice, which changes only the run directory.
    ///
    /// The frame's grants are accepted for wire compatibility and then
    /// ignored: this is what the integration tests prove.
    pub fn request_access(
        runtime: &LocalRuntime,
        full_access: bool,
        write: &[String],
        read: &[String],
        cwd: Option<&str>,
    ) -> Result<LocalRuntime, RuntimeError> {
        runtime.with_request_access(full_access, write, read, cwd, Some(write), Some(read))
    }

    /// The Computer's own configuration roots a runtime hides.
    pub fn system_hidden(runtime: &LocalRuntime) -> &[PathBuf] {
        &runtime.system_hidden
    }

    /// Whether a listing hides one child of a folder it lists.
    pub fn hides_listed_child(runtime: &LocalRuntime, child: &Path) -> bool {
        runtime.hides_listed_child(child)
    }

    /// Finds the bubblewrap binary a Hosted sandbox needs.
    pub fn find_bwrap() -> Option<PathBuf> {
        super::shell::find_bwrap()
    }

    /// Probes a Hosted sandbox.
    pub fn probe_hosted(bwrap: &Path, workspace: &Path) -> Result<(), RuntimeError> {
        super::shell::probe_hosted(bwrap, workspace)
    }

    /// Reads a file up to a byte limit.
    pub fn read_file_bounded(
        reader: impl std::io::Read,
        limit: u64,
        shown: &str,
    ) -> Result<Vec<u8>, crate::action::ByteError> {
        super::fs::read_file_bounded(reader, limit, shown)
    }

    /// Refuses hosted mounts that would expose the Computer's own state.
    pub fn validate_hosted_mounts(
        hidden: &[PathBuf],
        cli_dir: Option<&Path>,
    ) -> Result<(), RuntimeError> {
        super::shell::validate_hosted_mounts(hidden, cli_dir)
    }
}

/// Removes one empty Bot folder under a Computer's Workspace root.
///
/// `workspace_dir` is the Bot's single-component folder name. The folder must
/// pass [`neha::folder::is_safe_bot_folder_name`] (which refuses `shared`) and
/// resolve to a direct, non-symlink child of the resolved Workspace root.
/// Removal is a non-recursive `std::fs::remove_dir`: a missing, non-empty, or
/// replaced path is left alone and nothing is ever deleted recursively. A
/// symlink swapped in after the check is refused by `remove_dir` itself.
pub fn remove_empty_bot_dir(workspace: &Path, workspace_dir: &str) {
    if !neha::folder::is_safe_bot_folder_name(workspace_dir) {
        tracing::warn!(
            target: "neha::computer",
            event = "computer.bot_dir.refused",
            "the Space asked to remove an unsafe Bot folder name"
        );
        return;
    }
    let Ok(root) = std::fs::canonicalize(workspace) else {
        return;
    };
    let Ok(root_metadata) = std::fs::symlink_metadata(&root) else {
        return;
    };
    if !root_metadata.is_dir() {
        return;
    }
    let candidate = root.join(workspace_dir);
    let metadata = match std::fs::symlink_metadata(&candidate) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            tracing::debug!(
                target: "neha::computer",
                event = "computer.bot_dir.skipped",
                %error,
                "the Bot folder could not be inspected"
            );
            return;
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        tracing::warn!(
            target: "neha::computer",
            event = "computer.bot_dir.refused",
            "the Bot folder is not a real directory"
        );
        return;
    }
    let Ok(resolved) = std::fs::canonicalize(&candidate) else {
        return;
    };
    let style = workspace_path_style(&root);
    if !resolved.parent().is_some_and(|parent| {
        neha::folder::paths_equal(&parent.to_string_lossy(), &root.to_string_lossy(), style)
    }) {
        tracing::warn!(
            target: "neha::computer",
            event = "computer.bot_dir.refused",
            "the Bot folder resolves outside its Workspace root"
        );
        return;
    }
    match std::fs::remove_dir(&candidate) {
        Ok(()) => {}
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
            ) => {}
        Err(error) => {
            tracing::debug!(
                target: "neha::computer",
                event = "computer.bot_dir.skipped",
                %error,
                "the Bot folder could not be removed"
            );
        }
    }
}

fn workspace_path_style(workspace: &Path) -> neha::folder::PathStyle {
    let text = workspace.to_string_lossy();
    let bytes = text.as_bytes();
    let drive_letter = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if drive_letter || text.starts_with("\\\\") {
        neha::folder::PathStyle::Windows
    } else {
        neha::folder::PathStyle::Posix
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_removed_workspace_is_recreated_when_its_volume_is_reachable() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        drop(LocalRuntime::open_workspace(&workspace).unwrap());
        std::fs::remove_dir(&workspace).unwrap();
        assert!(!workspace.exists());

        let root = LocalRuntime::open_workspace(&workspace).unwrap();
        assert!(
            workspace.is_dir(),
            "an ordinary removed directory is rebuilt"
        );
        drop(root);
    }

    #[test]
    fn an_existing_file_is_not_a_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("plain.txt");
        std::fs::write(&file, "not a folder").unwrap();

        let error = LocalRuntime::open_workspace(&file).unwrap_err();
        assert!(error.to_string().contains("is not a directory"), "{error}");
        assert!(file.is_file(), "the existing file is left alone");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_mount_bases_cover_the_external_volume_areas() {
        assert_eq!(
            linux_mount_base(Path::new("/mnt")),
            Some(PathBuf::from("/mnt"))
        );
        assert_eq!(
            linux_mount_base(Path::new("/mnt/disk/sub")),
            Some(PathBuf::from("/mnt"))
        );
        assert_eq!(
            linux_mount_base(Path::new("/media/usb")),
            Some(PathBuf::from("/media"))
        );
        assert_eq!(
            linux_mount_base(Path::new("/media/ada/usb/sub")),
            Some(PathBuf::from("/media"))
        );
        assert_eq!(
            linux_mount_base(Path::new("/run/media/ada/usb/sub")),
            Some(PathBuf::from("/run/media"))
        );
        assert_eq!(
            linux_mount_base(Path::new("/run/media")),
            Some(PathBuf::from("/run/media"))
        );
        assert_eq!(linux_mount_base(Path::new("/home/ada/.neha/local")), None);
        assert_eq!(linux_mount_base(Path::new("/mntworld/x")), None);
        assert_eq!(linux_mount_base(Path::new("/run/other")), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_external_volumes_need_a_real_mount_at_or_above_the_path() {
        let unmounted = |path: &str| linux_mounted_ancestor(Path::new(path), &[], |_, _| false);
        assert_eq!(unmounted("/mnt/disk/sub"), None);
        assert_eq!(unmounted("/mnt"), None);
        assert_eq!(unmounted("/media/usb"), None);
        assert_eq!(unmounted("/media/ada/usb/sub"), None);
        assert_eq!(unmounted("/run/media/ada/usb"), None);

        // A disk mounted directly at /mnt admits every descendant, including
        // a path that has no mount of its own.
        let at_mnt = vec![PathBuf::from("/mnt")];
        assert_eq!(
            linux_mounted_ancestor(Path::new("/mnt/disk/sub"), &at_mnt, |_, _| false),
            Some(PathBuf::from("/mnt"))
        );
        // A two-segment /media/usb mount admits its descendants.
        let at_usb = vec![PathBuf::from("/media/usb")];
        assert_eq!(
            linux_mounted_ancestor(Path::new("/media/usb/sub/deeper"), &at_usb, |_, _| false),
            Some(PathBuf::from("/media/usb"))
        );
        // A device change from the parent proves a mount even without the table.
        assert_eq!(
            linux_mounted_ancestor(Path::new("/mnt/disk/sub"), &[], |left, right| {
                left == Path::new("/mnt/disk") && right == Path::new("/mnt")
            }),
            Some(PathBuf::from("/mnt/disk"))
        );
        assert_eq!(
            linux_volume_anchor(Path::new("/mnt/disk/sub")),
            PathBuf::from("/mnt/disk")
        );
        assert_eq!(
            linux_volume_anchor(Path::new("/media/usb/sub")),
            PathBuf::from("/media/usb")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mountinfo_fields_decode_kernel_escapes() {
        assert_eq!(decode_mountinfo_field("/mnt/my\\040disk"), "/mnt/my disk");
        assert_eq!(decode_mountinfo_field("/mnt/a\\134b"), "/mnt/a\\b");
        assert_eq!(
            decode_mountinfo_field("/mnt/tab\\011name"),
            "/mnt/tab\tname"
        );
        assert_eq!(decode_mountinfo_field("/mnt/中文"), "/mnt/中文");
        if let Some(points) = linux_mount_points() {
            assert!(
                points.iter().any(|point| point == Path::new("/")),
                "the mount table names the root filesystem"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_mount_table_entry_names_only_its_own_path() {
        let temp = tempfile::tempdir().unwrap();
        let anchor = temp.path().join("volume");
        std::fs::create_dir(&anchor).unwrap();
        let canonical = std::fs::canonicalize(&anchor).unwrap();

        // The table proves a bind mount whose device matches its parent.
        assert!(linux_mountinfo_lists(
            &anchor,
            std::slice::from_ref(&canonical)
        ));
        // A table entry for some other path does not bless this anchor.
        let other = vec![temp.path().join("other")];
        assert!(!linux_mountinfo_lists(&anchor, &other));
    }

    #[cfg(any(target_os = "macos", test))]
    #[test]
    fn a_macos_volume_symlink_to_the_system_root_is_attached() {
        assert!(macos_volume_decision(true, true, false));
        assert!(macos_volume_decision(true, false, true));
        assert!(!macos_volume_decision(true, false, false));
        assert!(!macos_volume_decision(false, false, false));

        #[cfg(unix)]
        {
            let temp = tempfile::tempdir().unwrap();
            let system_link = temp.path().join("Macintosh HD");
            std::os::unix::fs::symlink("/", &system_link).unwrap();
            assert!(symlink_to_root(&system_link));

            let other = temp.path().join("other");
            std::fs::create_dir(&other).unwrap();
            let other_link = temp.path().join("link-other");
            std::os::unix::fs::symlink(&other, &other_link).unwrap();
            assert!(!symlink_to_root(&other_link));
            assert!(!symlink_to_root(&other));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_unmounted_volume_under_mnt_is_refused_without_creating_a_ghost() {
        let missing = PathBuf::from(format!("/mnt/neha-workspace-test-{}", neha::id::Id::new()));
        let error = LocalRuntime::open_workspace(&missing).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("is unavailable"), "{message}");
        assert!(message.contains("is not mounted"), "{message}");
        assert!(!missing.exists(), "no ghost directory is created");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_existing_plain_directory_under_mnt_is_not_a_mounted_volume() {
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir(&self.0);
            }
        }

        let plain = PathBuf::from(format!("/mnt/neha-workspace-test-{}", neha::id::Id::new()));
        match std::fs::create_dir(&plain) {
            Ok(()) => {}
            // A normal user cannot write /mnt on most hosts; the missing-path
            // test and the mount-table test cover the same refusal without
            // requiring privileges.
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return,
            Err(error) => panic!("cannot create {}: {error}", plain.display()),
        }
        let cleanup = Cleanup(plain.clone());

        let error = workspace_is_reachable(&plain).unwrap_err();
        assert!(error.contains("is not mounted"), "{error}");
        let child = plain.join("child");
        let error = LocalRuntime::open_workspace(&child).unwrap_err();
        assert!(error.to_string().contains("is not mounted"), "{error}");
        assert!(
            !child.exists(),
            "no ghost directory is created under the plain folder"
        );
        drop(cleanup);
        assert!(!plain.exists());
    }

    #[cfg(unix)]
    #[test]
    fn real_mount_points_are_not_mistaken_for_unmounted_volumes() {
        assert!(workspace_is_reachable(Path::new("/")).is_ok());
        assert!(workspace_is_reachable(Path::new("/tmp")).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_workspace_is_refused() {
        use std::os::unix::fs::PermissionsExt;

        struct Restore(PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("read-only");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::set_permissions(&workspace, std::fs::Permissions::from_mode(0o555)).unwrap();
        let restore = Restore(workspace.clone());
        let probe = workspace.join(format!("probe-{}", neha::id::Id::new()));
        if std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .is_ok()
        {
            let _ = std::fs::remove_file(&probe);
            // A privileged test user can write a 0555 directory; the refusal
            // cannot be observed here.
            drop(restore);
            return;
        }
        let error = workspace_is_writable(&workspace).unwrap_err();
        assert!(error.contains("is not writable"), "{error}");
        let error = LocalRuntime::open_workspace(&workspace).unwrap_err();
        assert!(error.to_string().contains("is not writable"), "{error}");
        assert!(
            std::fs::read_dir(&workspace).unwrap().next().is_none(),
            "the probe leaves no file behind"
        );
        drop(restore);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_unmounted_volume_under_volumes_is_refused_without_creating_a_ghost() {
        if std::fs::metadata("/Volumes").is_err() {
            return;
        }
        let missing = PathBuf::from(format!(
            "/Volumes/neha-workspace-test-{}",
            neha::id::Id::new()
        ));
        let error = LocalRuntime::open_workspace(&missing).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("is not mounted"), "{message}");
        assert!(!missing.exists(), "no ghost directory is created");
    }

    #[cfg(windows)]
    #[test]
    fn a_missing_drive_is_refused_without_creating_a_ghost() {
        let drive = ('R'..='Z')
            .find(|letter| std::fs::metadata(format!("{letter}:\\")).is_err())
            .expect("a disconnected drive letter");
        let missing = PathBuf::from(format!(
            "{drive}:\\neha-workspace-test-{}",
            neha::id::Id::new()
        ));
        let error = LocalRuntime::open_workspace(&missing).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("is not connected"), "{message}");
        assert!(!missing.exists(), "no ghost directory is created");
    }

    #[test]
    fn a_configured_run_directory_falls_back_only_for_missing_or_non_folders() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("bot");
        std::fs::create_dir_all(&root).unwrap();
        let runtime = LocalRuntime::machine(&root).unwrap();

        let missing = temp.path().join("missing");
        let missing_text = missing.to_string_lossy().into_owned();
        let fell_back = runtime
            .with_request_access_fallback(
                false,
                &[],
                &[],
                Some(&missing_text),
                Some(&[]),
                Some(&[]),
                true,
            )
            .unwrap();
        assert!(fell_back.cwd_fallback());
        assert_eq!(fell_back.cwd, None);
        assert!(
            runtime
                .with_request_access_fallback(
                    false,
                    &[],
                    &[],
                    Some(&missing_text),
                    Some(&[]),
                    Some(&[]),
                    false,
                )
                .is_err(),
            "an explicit missing folder stays an error"
        );

        let file = temp.path().join("plain.txt");
        std::fs::write(&file, "not a folder").unwrap();
        for path in [file.clone(), file.join("child")] {
            let text = path.to_string_lossy().into_owned();
            let fell_back = runtime
                .with_request_access_fallback(
                    false,
                    &[],
                    &[],
                    Some(&text),
                    Some(&[]),
                    Some(&[]),
                    true,
                )
                .unwrap();
            assert!(fell_back.cwd_fallback(), "{path:?}");
            assert_eq!(fell_back.cwd, None);
        }

        // The directory can disappear between the Space's choice and this
        // open; the configured fallback still serves the Bot's folder.
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let project_text = project.to_string_lossy().into_owned();
        let opened = runtime
            .with_request_access_fallback(
                false,
                &[],
                &[],
                Some(&project_text),
                Some(&[]),
                Some(&[]),
                true,
            )
            .unwrap();
        assert_eq!(
            opened.cwd.as_deref(),
            Some(std::fs::canonicalize(&project).unwrap().as_path())
        );
        assert!(!opened.cwd_fallback());
        std::fs::remove_dir(&project).unwrap();
        let disappeared = runtime
            .with_request_access_fallback(
                false,
                &[],
                &[],
                Some(&project_text),
                Some(&[]),
                Some(&[]),
                true,
            )
            .unwrap();
        assert!(disappeared.cwd_fallback());
        assert_eq!(disappeared.cwd, None);
    }

    #[cfg(unix)]
    #[test]
    fn a_permission_denied_configured_directory_is_not_a_fallback() {
        use std::os::unix::fs::PermissionsExt;

        struct Restore(PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("bot");
        std::fs::create_dir_all(&root).unwrap();
        let runtime = LocalRuntime::machine(&root).unwrap();
        let parent = temp.path().join("locked");
        let child = parent.join("project");
        std::fs::create_dir_all(&child).unwrap();
        let restore = Restore(parent.clone());
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::metadata(&child).is_ok() {
            // A root-run test cannot observe a permission denial.
            return;
        }
        let child_text = child.to_string_lossy().into_owned();
        let error = runtime
            .with_request_access_fallback(
                false,
                &[],
                &[],
                Some(&child_text),
                Some(&[]),
                Some(&[]),
                true,
            )
            .map(|_| ())
            .unwrap_err();
        assert!(
            matches!(&error, RuntimeError::Io(error) if error.kind() == std::io::ErrorKind::PermissionDenied),
            "the real I/O error survives: {error:?}"
        );
        drop(restore);
    }
}
