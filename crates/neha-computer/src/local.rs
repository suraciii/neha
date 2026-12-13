//! The in-process Computer runtime.
//!
//! It executes real shell commands and real file operations. In managed mode
//! the file tools stay inside one workspace directory; Windows also fences shell
//! writes, while a Unix managed shell is not isolated. A hosted runtime
//! keeps the same file rules but runs its shell in a minimal bubblewrap rootfs,
//! so a Space can give a Bot an isolated Computer on its own machine. In real
//! mode it is one Bot's view of a real machine: with granted folders it reads
//! its Workspace, its granted folders, a selected toolchain, and the system's
//! runtime environment, and it writes its folder, its read-write grants, and
//! the run's own directory. The machine user's home is not readable by
//! default, and the Computer's own configuration plus a fixed set of
//! user-sensitive paths stay refused even inside a grant. The shell runs under
//! bubblewrap, macOS Seatbelt, or the Windows read-and-write restricted-token
//! fence.
//!
//! The owner can instead give a Bot full access, the `danger-full-access`
//! model: the shell runs directly as the machine user with no sandbox at all,
//! and the file tools read and write with the machine user's own rights. The
//! hidden and protected roots and the write fence do not apply then; only the
//! approvals a Space asks for still stand.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::time::Duration;

use thiserror::Error;

use crate::action::{Action, ActionResult, ByteError, ComputerRuntime};
use crate::picture::Picture;

#[cfg(target_os = "macos")]
pub(crate) mod darwin_process;
mod fs;
mod process;
mod process_sessions;
#[cfg(unix)]
mod pty;
mod read_isolation;
#[cfg(target_os = "macos")]
mod seatbelt;
mod shell;
#[cfg(windows)]
mod windows_fs;
#[cfg(windows)]
mod windows_sandbox;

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
pub use read_isolation::{ReadIsolation, machine_home, protected_paths, toolchain_read_roots};

#[cfg(windows)]
use process::ActiveShell;
pub use process::DEFAULT_TIMEOUT;
#[cfg(all(unix, not(target_os = "macos")))]
pub(super) use shell::MOUNT_FD;
#[cfg(target_os = "linux")]
pub(super) use shell::SCRIPT_FD;
#[cfg(not(any(windows, target_os = "macos")))]
use shell::probe_bwrap;
pub use shell::{MAX_COMMAND_BYTES, probe_hosted};
#[cfg(windows)]
pub(crate) fn reconcile_grants(bot_folder: &Path, current: &[String]) {
    windows_sandbox::reconcile_grants(bot_folder, current);
}

/// Drops the read capability of folders a Windows Bot no longer has.
#[cfg(windows)]
pub(crate) fn reconcile_read_grants(bot_folder: &Path, current: &[String]) {
    windows_sandbox::reconcile_read_grants(bot_folder, current);
}
use shell::{find_bwrap, validate_hosted_mounts};

use fs::{is_symlink_error, open_directory_path, open_write_root, path_within};
#[cfg(any(unix, windows))]
use fs::{open_or_create_machine_folder, opened_path, scan_bot_folder, unsafe_folder};

/// The largest file a write tool accepts.
pub const MAX_WRITE_BYTES: usize = 64 * 1024;
/// The file mode a real-machine write keeps: private to the machine user.
#[cfg(unix)]
const FILE_MODE: u32 = 0o600;
/// The reach of a Bot on a real machine: it reads the machine and writes one
/// folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineAccess {
    /// This Bot's folder: its default working directory and its only writable
    /// place.
    pub folder: PathBuf,
}

/// Returns the directory holding this build's `neha` binary, when known.
fn default_cli_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
}

/// A Computer runtime backed by one directory.
pub struct LocalRuntime {
    /// The only root writes may reach: the managed workspace, or the Bot's
    /// folder on a real machine.
    root: PathBuf,
    mode: Mode,
    /// The bubblewrap binary a Hosted runtime starts its shell under, or
    /// `None` for a managed workspace or a real machine. The file tools keep
    /// the managed rules either way; this field changes only the shell.
    hosted: Option<PathBuf>,
    /// Whether this runtime is the inside of a Hosted Computer's worker
    /// container. The container is the fence, so the shell runs without
    /// bubblewrap and uses the container's own `/tmp`; file tools keep the
    /// managed Workspace rules.
    container: bool,
    /// The directories a real Bot must not read or write: the Computer's own
    /// configuration directory, which holds its channel credential. Resolved,
    /// so an opened file's real path can be compared against them. They only
    /// take part in the granted mode's sandbox mounts; a full-access runtime
    /// ignores them, because the owner gave the Bot the machine user's rights.
    system_hidden: Vec<PathBuf>,
    /// Paths the file tools must refuse even when they do not exist yet: a
    /// credential or ticket file the daemon created after the runtime started.
    /// An entry matches itself and anything below it.
    denied: Vec<PathBuf>,
    /// The read reach a granted Bot has on this machine: the system's runtime
    /// environment, a selected toolchain, and the user-sensitive paths it never
    /// reads. A managed runtime, a Hosted worker, and a full-access runtime
    /// ignore it.
    isolation: ReadIsolation,
    /// Read-only folders the owner granted for this request, opened as
    /// directory descriptors so a later rename cannot point a read elsewhere.
    read_roots: Vec<(PathBuf, std::fs::File)>,
    /// The read roots a standing grant keeps for the shell's mounts; a
    /// one-off read root serves the file tools alone.
    standing_read_roots: Vec<PathBuf>,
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
    /// Whether the owner gave this Bot the daemon's own rights. A full-access
    /// runtime runs the shell with no sandbox and lets the file tools use the
    /// machine user's own rights, so the write fence and the hidden roots do
    /// not apply.
    full_access: bool,
    /// The folders writes may reach besides `root`: the owner's grants and,
    /// without full access, the run's own directory. Each is opened as a
    /// directory descriptor so a later path swap cannot redirect a write, and
    /// no root sits inside `root`. Unix shells mount only the standing roots
    /// that pass their own scan, and an inner root stays a candidate because
    /// an outer root the scan refuses must not take it down too.
    write_roots: Vec<(PathBuf, std::fs::File)>,
    /// Canonical request roots the owner still grants. On Windows these keep
    /// their capability ACE after the command; a one-off answer does not. A
    /// Unix shell mounts these plus the run's own directory.
    standing_write_roots: Vec<PathBuf>,
    /// The directory a run works in. It is where relative paths resolve and
    /// where the shell starts; without full access it is also a file-tool write
    /// root.
    cwd: Option<PathBuf>,
    /// Environment entries a shell command sees, on top of the fixed PATH,
    /// HOME, and TMPDIR. A Space puts its short-lived Bot token here. The
    /// daemon reuses one runtime across runs, so its actions update this slot
    /// before they run instead of holding one token forever.
    env: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    /// File credentials a shell command reads as `VAR=<path>` entries.
    ///
    /// The Space replaces the whole list before each action, exactly like the
    /// environment entries. A shell action writes each file into the sandbox
    /// and removes it when the action ends.
    secret_files: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    /// The directory holding this build's `neha` binary. A Bot's shell finds
    /// the CLI by name, so the skill's commands run where a `neha` install
    /// is not on the fixed system PATH.
    cli_dir: Option<PathBuf>,
    /// The picture the last action returned, until the loop takes it.
    picture: std::sync::Mutex<Option<Picture>>,
    /// The sessions this runtime serves, when the Space runs a Computer inside
    /// its own process. A daemon over a channel keeps its sessions in the
    /// channel's own manager instead.
    process_manager: Option<Arc<ProcessManager>>,
}

/// Which kind of machine a runtime drives.
enum Mode {
    /// A managed workspace: the root is also everything a read may reach.
    Managed,
    /// A real machine using the platform's shell fence.
    Machine {
        /// The resolved `bwrap` binary for Linux machine shells.
        bwrap: Option<PathBuf>,
        /// The Bot's folder, opened without following a symlink or reparse
        /// point and checked once. Every write and every listing starts from
        /// this handle, so a swap on disk cannot move the root between calls.
        folder: std::fs::File,
    },
}

impl LocalRuntime {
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
            scan_bot_folder(&folder, &workspace).map_err(|error| {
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
        let workspace = windows_sandbox::create_verified_directory(&workspace)
            .map_err(|error| RuntimeError::Io(std::io::Error::other(error.to_string())))?;
        #[cfg(not(windows))]
        let workspace = {
            std::fs::create_dir_all(&workspace)?;
            std::fs::canonicalize(&workspace)?
        };
        if scratch {
            #[cfg(windows)]
            windows_sandbox::create_verified_directory(&workspace.join(".tmp"))
                .map_err(|error| RuntimeError::Io(std::io::Error::other(error.to_string())))?;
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
            isolation: ReadIsolation::none(),
            read_roots: Vec::new(),
            standing_read_roots: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            in_flight: AtomicU32::new(0),
            #[cfg(windows)]
            in_flight_job: std::sync::Mutex::new(None),
            shell_lock: tokio::sync::Mutex::new(()),
            full_access: false,
            write_roots: Vec::new(),
            standing_write_roots: Vec::new(),
            cwd: None,
            env: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            secret_files: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            cli_dir: default_cli_dir(),
            picture: std::sync::Mutex::new(None),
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

    /// Opens one Bot's folder on a real machine.
    ///
    /// The folder is opened without following a symlink and is scanned once
    /// for links and special files. See
    /// [`machine_at`](LocalRuntime::machine_at) for the form a daemon uses.
    pub fn machine(folder: impl Into<PathBuf>) -> Result<Self, RuntimeError> {
        Self::machine_with_bwrap(folder.into(), find_bwrap(), Vec::new())
    }

    /// Opens one Bot's folder on a real machine, with directories it must not
    /// reach.
    ///
    /// A hidden root is invisible to both of this Bot's read paths: the file
    /// tools resolve the opened descriptor's real path, and the shell gets a
    /// fresh tmpfs mounted over each root. A write never leaves the Bot's
    /// folder, and a target that lands under a hidden root is refused before
    /// it is opened.
    pub fn machine_with_hidden(
        folder: impl Into<PathBuf>,
        hidden: Vec<PathBuf>,
    ) -> Result<Self, RuntimeError> {
        Self::machine_with_bwrap(folder.into(), find_bwrap(), hidden)
    }

    /// Opens one Bot's folder under a workspace root the caller opened.
    ///
    /// `workspace` is a directory descriptor (a daemon opens it with
    /// `O_DIRECTORY | O_NOFOLLOW`), and `bot` is one path component under it.
    /// The folder is created when absent and opened with `O_DIRECTORY |
    /// O_NOFOLLOW`; every symlink on the way is refused. The folder is then
    /// scanned once, and refused when it holds a hard link, a symlink, or a
    /// special file.
    pub fn machine_at(
        workspace: &std::fs::File,
        bot: &str,
        hidden: Vec<PathBuf>,
    ) -> Result<Self, RuntimeError> {
        Self::machine_at_with(workspace, OsStr::new(bot), find_bwrap(), hidden)
    }

    /// Opens one Bot's folder on a real machine with full access.
    ///
    /// The owner gave the Bot the machine user's own rights, so this path
    /// probes no sandbox and scans nothing: the folder is opened without
    /// following a symlink and created when absent, and a Bot's own symlink,
    /// hard link, or special file is not this runtime's business. A machine
    /// without bubblewrap can still run a full-access Bot, and a Bot that made
    /// itself a symlink is still served after a restart.
    pub fn full_access(workspace: &std::fs::File, bot: &str) -> Result<Self, RuntimeError> {
        Self::full_access_at(workspace, OsStr::new(bot))
    }

    /// Opens one Bot's folder with full access under a verified workspace root
    /// descriptor.
    #[cfg(unix)]
    fn full_access_at(workspace: &std::fs::File, bot: &OsStr) -> Result<Self, RuntimeError> {
        if !is_one_component(bot) {
            return Err(RuntimeError::UnsafeFolder(format!(
                "{} is not one folder name; clean it and start again (the default is ~/Neha/<bot-id>)",
                bot.to_string_lossy()
            )));
        }
        let workspace_path = opened_path(workspace).map_err(RuntimeError::Io)?;
        let folder_path = workspace_path.join(bot);
        let folder = open_or_create_machine_folder(workspace, bot, &folder_path)?;

        Ok(Self {
            root: folder_path,
            mode: Mode::Machine {
                bwrap: None,
                folder,
            },
            hosted: None,
            container: false,
            system_hidden: Vec::new(),
            denied: Vec::new(),
            isolation: ReadIsolation::none(),
            read_roots: Vec::new(),
            standing_read_roots: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            in_flight: AtomicU32::new(0),
            #[cfg(windows)]
            in_flight_job: std::sync::Mutex::new(None),
            shell_lock: tokio::sync::Mutex::new(()),
            full_access: true,
            write_roots: Vec::new(),
            standing_write_roots: Vec::new(),
            cwd: None,
            env: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            secret_files: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            cli_dir: default_cli_dir(),
            picture: std::sync::Mutex::new(None),
            process_manager: None,
        })
    }

    /// Opens a Windows full-access runtime under a verified workspace handle.
    #[cfg(windows)]
    fn full_access_at(workspace: &std::fs::File, bot: &OsStr) -> Result<Self, RuntimeError> {
        if !is_one_component(bot) {
            return Err(RuntimeError::UnsafeFolder(format!(
                "{} is not one folder name; clean it and start again (the default is ~/Neha/<bot-id>)",
                bot.to_string_lossy()
            )));
        }
        let workspace_path = opened_path(workspace).map_err(RuntimeError::Io)?;
        let folder_path = workspace_path.join(bot);
        let folder = open_or_create_machine_folder(workspace, bot, &folder_path)?;
        Ok(Self {
            root: folder_path,
            mode: Mode::Machine {
                bwrap: None,
                folder,
            },
            hosted: None,
            container: false,
            system_hidden: Vec::new(),
            denied: Vec::new(),
            isolation: ReadIsolation::none(),
            read_roots: Vec::new(),
            standing_read_roots: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            in_flight: AtomicU32::new(0),
            #[cfg(windows)]
            in_flight_job: std::sync::Mutex::new(None),
            shell_lock: tokio::sync::Mutex::new(()),
            full_access: true,
            write_roots: Vec::new(),
            standing_write_roots: Vec::new(),
            cwd: None,
            env: Arc::new(std::sync::Mutex::new(Vec::new())),
            secret_files: Arc::new(std::sync::Mutex::new(Vec::new())),
            cli_dir: default_cli_dir(),
            picture: std::sync::Mutex::new(None),
            process_manager: None,
        })
    }

    /// A platform without machine directory handles refuses full access.
    #[cfg(not(any(unix, windows)))]
    fn full_access_at(_workspace: &std::fs::File, _bot: &OsStr) -> Result<Self, RuntimeError> {
        Err(RuntimeError::NoSandbox(
            "a real Computer runs only on Unix".to_owned(),
        ))
    }

    /// Opens a machine's workspace root without following a symlink, creating
    /// it when absent.
    pub fn open_workspace(workspace: impl AsRef<Path>) -> Result<std::fs::File, RuntimeError> {
        let workspace = workspace.as_ref();
        #[cfg(windows)]
        let workspace = windows_sandbox::create_verified_directory(workspace)
            .map_err(|error| RuntimeError::Io(std::io::Error::other(error.to_string())))?;
        #[cfg(not(windows))]
        let workspace = workspace.to_path_buf();
        #[cfg(not(windows))]
        std::fs::create_dir_all(&workspace)?;
        #[cfg(windows)]
        {
            windows_fs::open_directory_for_write(&workspace).map_err(RuntimeError::Io)
        }
        #[cfg(not(windows))]
        {
            open_directory_path(&workspace).map_err(RuntimeError::Io)
        }
    }

    /// Checks that this machine can start a fenced shell.
    ///
    /// A daemon calls this before it serves, so a machine that cannot start its
    /// platform's fence never accepts a Computer.
    pub fn probe_sandbox() -> Result<(), RuntimeError> {
        Self::probe_sandbox_with_hidden(&[])
    }

    /// Proves the Linux bubblewrap fence can mount the minimal rootfs.
    ///
    /// The probe uses a temporary folder as the Bot's folder, so it never
    /// mounts the host's root writable, and the configuration roots take part
    /// in the resolver check exactly as they will for a real shell.
    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn probe_sandbox_with_hidden(system_hidden: &[PathBuf]) -> Result<(), RuntimeError> {
        let bwrap = find_bwrap().ok_or_else(no_sandbox)?;
        let folder = tempfile::tempdir().map_err(RuntimeError::Io)?;
        probe_bwrap(&bwrap, folder.path(), system_hidden).map_err(RuntimeError::NoSandbox)
    }

    /// Checks the Seatbelt policy and the actual configuration roots before serving.
    #[cfg(target_os = "macos")]
    pub fn probe_sandbox_with_hidden(hidden: &[PathBuf]) -> Result<(), RuntimeError> {
        seatbelt::probe_sandbox(hidden).map_err(|error| {
            RuntimeError::NoSandbox(format!("macOS sandbox-exec fence probe failed: {error}"))
        })
    }

    /// Proves the Windows restricted token can run and cannot escape its roots.
    #[cfg(windows)]
    pub fn probe_sandbox_with_hidden(hidden: &[PathBuf]) -> Result<(), RuntimeError> {
        let report = Self::windows_probe_report(hidden)?;
        Self::log_windows_probe(report);
        Self::windows_grant_containment()?;
        Ok(())
    }

    /// Proves a grant that contains a protected store is refused before a
    /// fence is built.
    ///
    /// The read-restricted token inherits a granted folder's read ACE into
    /// every child, so a grant of a parent that holds `.ssh`, a cloud
    /// credential, or a browser profile would re-open the store the token
    /// exists to close. A clean sibling folder must still be accepted, so the
    /// refusal is about the protected store and not about all grants.
    #[cfg(windows)]
    fn windows_grant_containment() -> Result<(), RuntimeError> {
        let directory = tempfile::tempdir().map_err(RuntimeError::Io)?;
        let home = directory.path().join("home");
        std::fs::create_dir_all(home.join(".ssh")).map_err(RuntimeError::Io)?;
        std::fs::write(home.join(".ssh/id_ed25519"), b"probe").map_err(RuntimeError::Io)?;
        std::fs::create_dir_all(home.join("project")).map_err(RuntimeError::Io)?;
        std::fs::write(home.join("project/notes.txt"), b"readable").map_err(RuntimeError::Io)?;
        // The probe's temporary layout needs no configuration roots: the rule
        // under test is the protected store, which the isolation names.
        let runtime = Self::machine_with_hidden(&home.join("project"), Vec::new())?
            .with_read_isolation(ReadIsolation::for_home(&home));
        let home_text = home.to_string_lossy().into_owned();
        let refused = runtime
            .with_request_access(
                false,
                std::slice::from_ref(&home_text),
                &[],
                None,
                Some(std::slice::from_ref(&home_text)),
                Some(&[]),
            )
            .err()
            .is_some_and(|error| error.to_string().contains("user-sensitive"));
        if !refused {
            return Err(RuntimeError::NoSandbox(
                "the Windows fence accepted a grant over a protected store".to_owned(),
            ));
        }
        let project = home.join("project").to_string_lossy().into_owned();
        runtime
            .with_request_access(
                false,
                std::slice::from_ref(&project),
                &[],
                None,
                Some(std::slice::from_ref(&project)),
                Some(&[]),
            )
            .map_err(|error| {
                RuntimeError::NoSandbox(format!("the Windows fence refused a clean grant: {error}"))
            })?;
        Ok(())
    }

    /// Reports whether the public Windows probe hid every pre-existing marker.
    #[cfg(all(windows, feature = "test-support"))]
    pub fn probe_sandbox_read_hiding(hidden: &[PathBuf]) -> Result<bool, RuntimeError> {
        Ok(Self::windows_probe_report(hidden)?.read_hidden)
    }

    #[cfg(windows)]
    fn windows_probe_report(
        hidden: &[PathBuf],
    ) -> Result<windows_sandbox::ProbeReport, RuntimeError> {
        let root = tempfile::tempdir().map_err(RuntimeError::Io)?;
        let temporary = tempfile::tempdir().map_err(RuntimeError::Io)?;
        windows_sandbox::probe_sandbox(root.path(), temporary.path(), hidden)
            .map_err(|error| RuntimeError::NoSandbox(error.to_string()))
    }

    #[cfg(windows)]
    fn log_windows_probe(report: windows_sandbox::ProbeReport) {
        if !report.read_hidden {
            tracing::warn!(target: "neha::computer", event = "computer.fence.read_hiding", "the write fence is active, but hidden configuration reads are not blocked");
        }
        for warning in report.warnings {
            tracing::warn!(target: "neha::computer", event = "computer.fence.probe_warning", message = %warning);
        }
    }

    /// Opens a real-machine runtime with a specific `bwrap`, for tests.
    fn machine_with_bwrap(
        folder: impl Into<PathBuf>,
        bwrap: Option<PathBuf>,
        hidden: Vec<PathBuf>,
    ) -> Result<Self, RuntimeError> {
        let folder = folder.into();

        // Windows has no bubblewrap. Its machine runtime keeps the Bot folder
        // and every write root as verified directory handles, and its shell
        // starts through the restricted-token write fence.
        #[cfg(windows)]
        {
            let _ = bwrap;
            let parent = folder
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let name = folder.file_name().ok_or_else(|| {
                RuntimeError::UnsafeFolder(format!(
                    "{} does not name one folder; clean it and start again (the default is ~/Neha/<bot-id>)",
                    folder.display()
                ))
            })?;
            let parent = windows_sandbox::create_verified_directory(parent)
                .map_err(|error| RuntimeError::Io(std::io::Error::other(error.to_string())))?;
            let parent = open_directory_path(&parent).map_err(RuntimeError::Io)?;
            Self::machine_at_with(&parent, name, bwrap, hidden)
        }

        #[cfg(not(windows))]
        {
            let parent = folder
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let name = folder.file_name().ok_or_else(|| {
                RuntimeError::UnsafeFolder(format!(
                    "{} does not name one folder; clean it and start again (the default is ~/Neha/<bot-id>)",
                    folder.display()
                ))
            })?;
            // The configured parent may be a new path; its final component is
            // still opened without following a symlink.
            std::fs::create_dir_all(parent)?;
            let parent = open_directory_path(parent).map_err(RuntimeError::Io)?;

            Self::machine_at_with(&parent, name, bwrap, hidden)
        }
    }

    /// Opens a real-machine runtime under a verified workspace root descriptor.
    #[cfg(unix)]
    fn machine_at_with(
        workspace: &std::fs::File,
        bot: &OsStr,
        bwrap: Option<PathBuf>,
        hidden: Vec<PathBuf>,
    ) -> Result<Self, RuntimeError> {
        if !is_one_component(bot) {
            return Err(RuntimeError::UnsafeFolder(format!(
                "{} is not one folder name; clean it and start again (the default is ~/Neha/<bot-id>)",
                bot.to_string_lossy()
            )));
        }
        let workspace_path = opened_path(workspace).map_err(RuntimeError::Io)?;
        let folder_path = workspace_path.join(bot);
        let folder = open_or_create_machine_folder(workspace, bot, &folder_path)?;
        // A hidden root must exist: it is the directory the daemon wrote its
        // own configuration into, and a missing one would mean the tmpfs that
        // hides it cannot be mounted.
        let hidden = hidden
            .into_iter()
            .map(|root| std::fs::canonicalize(&root).map_err(RuntimeError::Io))
            .collect::<Result<Vec<_>, _>>()?;
        for root in &hidden {
            let metadata = std::fs::metadata(root).map_err(RuntimeError::Io)?;
            if !metadata.is_file() && !metadata.is_dir() {
                return Err(RuntimeError::NoSandbox(format!(
                    "the hidden path {} is not a regular file or a directory",
                    root.display()
                )));
            }
            if path_within(root, &folder_path) {
                return Err(unsafe_folder(
                    &folder_path,
                    format!("it contains the configuration directory {}", root.display()),
                ));
            }
            if path_within(&folder_path, root) {
                return Err(unsafe_folder(
                    &folder_path,
                    format!("it sits inside the hidden directory {}", root.display()),
                ));
            }
        }
        scan_bot_folder(&folder, &folder_path)?;
        #[cfg(not(target_os = "macos"))]
        let bwrap = {
            let bwrap = bwrap.ok_or_else(no_sandbox)?;
            probe_bwrap(&bwrap, &folder_path, &hidden).map_err(RuntimeError::NoSandbox)?;
            Some(bwrap)
        };
        #[cfg(target_os = "macos")]
        Self::probe_sandbox_with_hidden(&hidden)?;

        Ok(Self {
            root: folder_path,
            mode: Mode::Machine { bwrap, folder },
            hosted: None,
            container: false,
            system_hidden: hidden,
            denied: Vec::new(),
            isolation: ReadIsolation::none(),
            read_roots: Vec::new(),
            standing_read_roots: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            in_flight: AtomicU32::new(0),
            #[cfg(windows)]
            in_flight_job: std::sync::Mutex::new(None),
            shell_lock: tokio::sync::Mutex::new(()),
            full_access: false,
            write_roots: Vec::new(),
            standing_write_roots: Vec::new(),
            cwd: None,
            env: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            secret_files: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            cli_dir: default_cli_dir(),
            picture: std::sync::Mutex::new(None),
            process_manager: None,
        })
    }

    /// Opens a Windows real-machine runtime under a verified workspace handle.
    #[cfg(windows)]
    fn machine_at_with(
        workspace: &std::fs::File,
        bot: &OsStr,
        bwrap: Option<PathBuf>,
        hidden: Vec<PathBuf>,
    ) -> Result<Self, RuntimeError> {
        let _ = bwrap;
        if !is_one_component(bot) {
            return Err(RuntimeError::UnsafeFolder(format!(
                "{} is not one folder name; clean it and start again (the default is ~/Neha/<bot-id>)",
                bot.to_string_lossy()
            )));
        }
        let workspace_path = opened_path(workspace).map_err(RuntimeError::Io)?;
        let folder_path = workspace_path.join(bot);
        let hidden = hidden
            .into_iter()
            .map(|root| {
                windows_sandbox::verified_directory_path(&root)
                    .map_err(|error| RuntimeError::Io(std::io::Error::other(error.to_string())))
            })
            .collect::<Result<Vec<_>, _>>()?;
        for root in &hidden {
            let metadata = std::fs::metadata(root).map_err(RuntimeError::Io)?;
            if !metadata.is_file() && !metadata.is_dir() {
                return Err(RuntimeError::NoSandbox(format!(
                    "the hidden path {} is not a regular file or a directory",
                    root.display()
                )));
            }
            if path_within(root, &folder_path) {
                return Err(unsafe_folder(
                    &folder_path,
                    format!("it contains the configuration directory {}", root.display()),
                ));
            }
            if path_within(&folder_path, root) {
                return Err(unsafe_folder(
                    &folder_path,
                    format!("it sits inside the hidden directory {}", root.display()),
                ));
            }
        }
        let folder = open_or_create_machine_folder(workspace, bot, &folder_path)?;
        scan_bot_folder(&folder, &folder_path)?;
        Ok(Self {
            root: folder_path,
            mode: Mode::Machine {
                bwrap: None,
                folder,
            },
            hosted: None,
            container: false,
            system_hidden: hidden,
            denied: Vec::new(),
            isolation: ReadIsolation::none(),
            read_roots: Vec::new(),
            standing_read_roots: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            in_flight: AtomicU32::new(0),
            #[cfg(windows)]
            in_flight_job: std::sync::Mutex::new(None),
            shell_lock: tokio::sync::Mutex::new(()),
            full_access: false,
            write_roots: Vec::new(),
            standing_write_roots: Vec::new(),
            cwd: None,
            env: Arc::new(std::sync::Mutex::new(Vec::new())),
            secret_files: Arc::new(std::sync::Mutex::new(Vec::new())),
            cli_dir: default_cli_dir(),
            picture: std::sync::Mutex::new(None),
            process_manager: None,
        })
    }

    /// A platform without machine directory handles refuses the runtime.
    #[cfg(not(any(unix, windows)))]
    fn machine_at_with(
        _workspace: &std::fs::File,
        _bot: &OsStr,
        _bwrap: Option<PathBuf>,
        _hidden: Vec<PathBuf>,
    ) -> Result<Self, RuntimeError> {
        Err(RuntimeError::NoSandbox(
            "a real Computer runs only on Unix".to_owned(),
        ))
    }

    /// Marks paths the file tools must refuse even when they do not exist yet.
    ///
    /// The daemon passes its configuration, session credential, and ticket
    /// locations here: they are hidden from the sandbox by directory mounts,
    /// and the file tools read with the machine user's rights, so they must
    /// refuse the paths themselves even when a file appears later.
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

    /// Marks which places a granted Bot may read, and which it never may.
    ///
    /// The daemon sets this once per machine from [`ReadIsolation::detect`]; a
    /// runtime that never receives one keeps the older machine-wide read reach
    /// its unit tests exercise. A full-access runtime ignores it.
    #[must_use]
    pub fn with_read_isolation(mut self, isolation: ReadIsolation) -> Self {
        self.isolation = isolation;
        self
    }

    /// The read rules this runtime applies.
    #[must_use]
    pub fn read_isolation(&self) -> &ReadIsolation {
        &self.isolation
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
                        watch_idle_secs.map(WatchUpdate::from_secs),
                    )
                    .await,
            ),
            ProcessCall::Write {
                session,
                input,
                signal,
                watch_idle_secs,
            } => process_reply(
                manager
                    .write(
                        owner,
                        &session,
                        input.as_deref(),
                        signal,
                        watch_idle_secs.map(WatchUpdate::from_secs),
                    )
                    .await,
            ),
            ProcessCall::Stop { session } => {
                process_reply(manager.stop(owner, &session, cursors).await)
            }
            ProcessCall::List => process_list_reply(manager.list(owner).await),
        }
    }
    /// Applies the owner's access choice and this run's directory.
    ///
    /// Returns a runtime over this machine and Bot folder with one request's
    /// access. A daemon caches a runtime per Bot and calls this for every
    /// request: the grants and the run's directory are opened for that request
    /// alone, so a directory archived and rebuilt between two runs is reopened
    /// instead of being served from an older descriptor.
    ///
    /// Grant roots and the run's directory are opened now, so a later rename
    /// cannot point a write somewhere else, and every later write and shell
    /// bind uses the opened descriptor.
    ///
    /// Full access is the `danger-full-access` model: the runtime takes the
    /// machine user's own rights, so it keeps no write roots and ignores the
    /// hidden roots. Without it, `cwd` is this run's one-off write root: the
    /// shell binds it read-write and the file tools write through its
    /// descriptor. It is never persisted as a grant.
    ///
    /// A root inside the Bot's folder is dropped, because the folder covers
    /// it. Every other opened root stays a candidate for the file tools; the
    /// shell mounts only the candidates its scan accepts, and an outer accepted
    /// root covers an inner one.
    ///
    /// A grant that cannot be opened is skipped: the Space checked it when the
    /// owner added it. A run directory that cannot be opened, or one that is
    /// hidden, is an error: the run named a directory it cannot use.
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
        let mut runtime = self.reopened()?;
        runtime.apply_machine_access(
            full_access,
            roots,
            read_roots,
            cwd,
            current_grants,
            current_read_grants,
        )?;
        Ok(runtime)
    }

    /// Copies this runtime's opened machine and Bot folder without an access
    /// decision: the copy starts with no grants and no run directory.
    fn reopened(&self) -> Result<Self, RuntimeError> {
        let mode = match &self.mode {
            Mode::Managed => Mode::Managed,
            Mode::Machine { bwrap, folder } => Mode::Machine {
                bwrap: bwrap.clone(),
                folder: folder.try_clone().map_err(RuntimeError::Io)?,
            },
        };
        let env = self.env.lock().map(|env| env.clone()).unwrap_or_default();
        let secret_files = self
            .secret_files
            .lock()
            .map(|files| files.clone())
            .unwrap_or_default();

        Ok(Self {
            root: self.root.clone(),
            mode,
            hosted: self.hosted.clone(),
            container: self.container,
            system_hidden: self.system_hidden.clone(),
            denied: self.denied.clone(),
            isolation: self.isolation.clone(),
            read_roots: Vec::new(),
            standing_read_roots: Vec::new(),
            timeout: self.timeout,
            in_flight: AtomicU32::new(0),
            #[cfg(windows)]
            in_flight_job: std::sync::Mutex::new(None),
            shell_lock: tokio::sync::Mutex::new(()),
            full_access: false,
            write_roots: Vec::new(),
            standing_write_roots: Vec::new(),
            cwd: None,
            env: Arc::new(std::sync::Mutex::new(env)),
            secret_files: Arc::new(std::sync::Mutex::new(secret_files)),
            cli_dir: self.cli_dir.clone(),
            picture: std::sync::Mutex::new(None),
            process_manager: None,
        })
    }

    /// Opens one request's grants and run directory on a copied runtime.
    #[allow(clippy::too_many_arguments)]
    fn apply_machine_access(
        &mut self,
        full_access: bool,
        grants: &[String],
        read_grants: &[String],
        cwd: Option<&str>,
        _current_grants: Option<&[String]>,
        _current_read_grants: Option<&[String]>,
    ) -> Result<(), RuntimeError> {
        let cwd = match cwd {
            Some(directory) => Some(self.open_run_directory(directory, full_access)?),
            None => None,
        };
        if full_access {
            self.full_access = true;
            self.write_roots.clear();
            self.read_roots.clear();
            self.cwd = cwd.map(|(path, _file)| path);
            return Ok(());
        }

        let mut roots = Vec::new();
        #[cfg(windows)]
        let canonical_grants = std::cell::LazyCell::new(|| {
            _current_grants
                .unwrap_or_default()
                .iter()
                .filter_map(|name| open_write_root(name).ok().map(|(path, _)| path))
                .collect::<Vec<_>>()
        });
        for grant in grants {
            #[cfg(windows)]
            if neha::folder::PathStyle::Windows.is_drive_root(grant) {
                return Err(RuntimeError::Access(
                    "a write root cannot be a drive root".into(),
                ));
            }
            // The Space already trimmed the grant at the edge where the owner
            // typed it and folds the path without touching component names
            // (`logs ` and `logs` stay two folders). Trimming again here would
            // grant the wrong folder for a name with a trailing space.
            //
            // Open first, then judge the descriptor: a path replaced between a
            // check and the open could otherwise point the grant somewhere
            // else. The open never blocks, requires a directory at every
            // component, and follows no symlink, so a grant that is or became
            // a link is skipped instead of authorizing the link's target.
            let Ok((root, file)) = open_write_root(grant) else {
                continue;
            };
            if self.is_hidden(&root) || self.is_denied(&root) || self.isolation.refuses(&root) {
                return Err(RuntimeError::Access(format!(
                    "the granted folder is hidden or protected on this Computer: {}",
                    root.display()
                )));
            }
            // A request that names no current list makes no statement about
            // persistence, so every root it carries is treated as standing;
            // a request with a complete list marks the one-off roots apart.
            let standing = _current_grants.is_none_or(|current| {
                current
                    .iter()
                    .any(|current| current.eq_ignore_ascii_case(grant))
            });
            // A standing grant that contains a hidden root would re-expose it
            // after the hidden tmpfs is mounted. A one-off root is not a shell
            // mount and each hidden or protected child stays refused by the
            // file tools, so it may name a folder that holds one.
            if standing
                && self
                    .system_hidden
                    .iter()
                    .any(|hidden| path_within(hidden, &root))
            {
                return Err(RuntimeError::Access(format!(
                    "the granted folder contains a hidden path: {}",
                    root.display()
                )));
            }
            if standing && let Some(protected) = self.protected_below(&root) {
                return Err(RuntimeError::Access(format!(
                    "the granted folder contains a user-sensitive path ({}): {}",
                    protected.display(),
                    root.display()
                )));
            }
            #[cfg(windows)]
            let standing = standing || canonical_grants.contains(&root);
            if standing {
                self.standing_write_roots.push(root.clone());
            }
            roots.push((root, file));
        }
        if let Some((path, file)) = cwd {
            self.cwd = Some(path.clone());
            if !path_within(&path, &self.root) {
                // The run's directory is mounted for this run's shell, but
                // its ACL edits stay command-scoped: it is not a lasting
                // grant, and a one-off root is restored when the command ends.
                roots.push((path, file));
            }
        }
        // The Bot's folder is already a write root; a root inside it adds
        // nothing. The rest stay as candidates because the shell decides which
        // of them it can mount after its own scan.
        roots.retain(|(root, _)| !path_within(root, &self.root));
        self.standing_write_roots
            .retain(|standing| roots.iter().any(|(root, _)| root == standing));
        self.write_roots = roots;

        // Read-only grants are opened the same way. They are never write roots;
        // the file tools accept a read through them and the shell mounts them
        // read-only. A grant that is, or became, a link is skipped like a write
        // grant, and one that names a hidden or protected directory is refused:
        // an owner's grant never reaches the Computer's own credential or a
        // sensitive store.
        let mut read_roots = Vec::new();
        for grant in read_grants {
            let Ok((root, file)) = open_write_root(grant) else {
                continue;
            };
            if self.is_hidden(&root) || self.is_denied(&root) || self.isolation.refuses(&root) {
                return Err(RuntimeError::Access(format!(
                    "the granted read-only folder is hidden or protected on this Computer: {}",
                    root.display()
                )));
            }
            // A read-only grant the owner keeps is a standing capability: the
            // shell mounts it on Linux, and on Windows the read-restricted
            // token needs one read ACE for the Workspace's SID. A one-off read
            // root (this action only) serves the file tools and is never a
            // shell mount or a standing capability.
            let standing = _current_read_grants.is_none_or(|current| {
                current
                    .iter()
                    .any(|current| current.eq_ignore_ascii_case(grant))
            });
            if standing
                && self
                    .system_hidden
                    .iter()
                    .any(|hidden| path_within(hidden, &root))
            {
                return Err(RuntimeError::Access(format!(
                    "the granted read-only folder contains a hidden path: {}",
                    root.display()
                )));
            }
            if standing && let Some(protected) = self.protected_below(&root) {
                return Err(RuntimeError::Access(format!(
                    "the granted read-only folder contains a user-sensitive path ({}): {}",
                    protected.display(),
                    root.display()
                )));
            }
            if standing {
                self.standing_read_roots.push(root.clone());
            }
            #[cfg(windows)]
            if standing {
                windows_sandbox::grant_read_root(&self.root, &root).map_err(|error| {
                    RuntimeError::Access(format!(
                        "cannot grant read access to {}: {error}",
                        root.display()
                    ))
                })?;
            }
            read_roots.push((root, file));
        }
        // A folder the Bot may write is also readable, and the Bot's own folder
        // covers anything inside it.
        read_roots.retain(|(root, _)| {
            !path_within(root, &self.root)
                && !self
                    .write_roots
                    .iter()
                    .any(|(write, _)| path_within(root, write))
        });
        self.standing_read_roots
            .retain(|standing| read_roots.iter().any(|(root, _)| root == standing));
        self.read_roots = read_roots;
        Ok(())
    }

    /// Opens the directory a run works in.
    ///
    /// The descriptor names the directory, so a rename after the open cannot
    /// point the run somewhere else. The directory must already exist. Without
    /// full access a hidden directory is refused, and so is one that contains a
    /// hidden path: binding it read-write would re-expose that path after the
    /// hidden tmpfs is mounted.
    fn open_run_directory(
        &self,
        directory: &str,
        full_access: bool,
    ) -> Result<(PathBuf, std::fs::File), RuntimeError> {
        // As with a grant, the Space hands over an already normalized path:
        // this edge trims nothing, so a name with a trailing space still names
        // its own folder.
        let (path, file) = open_write_root(directory).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotADirectory {
                RuntimeError::Access(format!(
                    "the working directory is not a folder: {directory}"
                ))
            } else if is_symlink_error(&error) {
                RuntimeError::Access(format!(
                    "the working directory uses a symlink, which is not followed: {directory}"
                ))
            } else {
                RuntimeError::Io(error)
            }
        })?;
        if full_access {
            return Ok((path, file));
        }
        if self.is_hidden(&path) || self.is_denied(&path) || self.isolation.refuses(&path) {
            return Err(RuntimeError::Access(format!(
                "the folder is hidden or protected on this Computer: {}",
                path.display()
            )));
        }
        if self
            .system_hidden
            .iter()
            .any(|hidden| path_within(hidden, &path))
        {
            return Err(RuntimeError::Access(format!(
                "the working directory contains a hidden path: {}",
                path.display()
            )));
        }
        if let Some(protected) = self.protected_below(&path) {
            return Err(RuntimeError::Access(format!(
                "the working directory contains a user-sensitive path ({}): {}",
                protected.display(),
                path.display()
            )));
        }
        Ok((path, file))
    }

    /// Sets the directory a run works in.
    ///
    /// The directory must exist; it is never created and never becomes a
    /// writable root. Relative file paths resolve against it and the shell
    /// starts there. A machine runtime takes its per-request directory through
    /// [`with_machine_access`](LocalRuntime::with_machine_access) instead: that
    /// one also opens it now, so a rename cannot move the run, and, without
    /// full access, makes it this run's one-off write root.
    ///
    /// A Hosted runtime only accepts a directory inside its workspace: the
    /// sandbox sees the workspace at `/workspace` and no other host path
    /// reaches it, so a host working directory would name nothing there.
    pub fn with_working_dir(mut self, directory: &str) -> Result<Self, RuntimeError> {
        let path = std::fs::canonicalize(directory.trim()).map_err(RuntimeError::Io)?;
        let metadata = std::fs::metadata(&path).map_err(RuntimeError::Io)?;
        if !metadata.is_dir() {
            return Err(RuntimeError::Access(format!(
                "the working directory is not a folder: {}",
                path.display()
            )));
        }
        if self.is_hidden(&path) || self.is_denied(&path) || self.isolation.refuses(&path) {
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

    /// Returns the only root writes reach: the workspace in managed mode, the
    /// Bot's folder in real mode.
    #[must_use]
    pub fn workspace(&self) -> &Path {
        &self.root
    }

    /// The directory relative paths resolve against.
    fn base(&self) -> &Path {
        self.cwd.as_deref().unwrap_or(&self.root)
    }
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
                Action::ReadFile { path } => self.read_file(&path),
                Action::WriteFile { path, content } => self.write_file(&path, &content),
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
            }
        }
    }

    fn take_picture(&self) -> Option<Picture> {
        self.picture
            .lock()
            .ok()
            .and_then(|mut picture| picture.take())
    }

    // A File take reads what the runtime can reach: the managed workspace, or
    // anything the real machine's user can read. One File is at most
    // `neha::file::MAX_FILE_BYTES`, the same limit the managed mode has always
    // applied; the tool action above keeps its own 8 MiB read cap.
    fn read_bytes(
        &self,
        path: &str,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, ByteError>> + Send {
        self.read_bytes_future(path)
    }

    // A File delivery writes where the runtime lets it write: the managed
    // workspace, or only the Bot's folder on a real machine. The limit is one
    // `neha::file::MAX_FILE_BYTES` File; the write tool above keeps its own
    // 64 KiB cap.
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
            *slot = None;
        }
    }

    /// Keeps the picture a successful image read produced for the loop.
    fn keep_picture(&self, picture: Picture) {
        if let Ok(mut slot) = self.picture.lock() {
            *slot = Some(picture);
        }
    }
}

/// The error a real-machine constructor returns when bubblewrap is absent.
fn no_sandbox() -> RuntimeError {
    RuntimeError::NoSandbox("bwrap was not found on PATH; install bubblewrap".to_owned())
}

/// Returns whether a name is exactly one normal path component.
fn is_one_component(name: &OsStr) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(part)) if part == name)
        && components.next().is_none()
}

/// The runtime cannot open its workspace or fence a real machine.
#[derive(Debug, Error)]
pub enum RuntimeError {
    /// A directory could not be created or read.
    #[error("workspace error: {0}")]
    Io(#[from] std::io::Error),
    /// Bubblewrap is missing or cannot start a sandbox on this machine, so a
    /// real Computer would run unfenced.
    #[error("the machine cannot be fenced: {0}")]
    NoSandbox(String),
    /// The Bot's folder cannot be served because of what it holds or where it
    /// sits; the message names the folder and what to clean.
    #[error("{0}")]
    UnsafeFolder(String),
    /// A folder the owner granted, or a run's directory, cannot be used.
    #[error("access error: {0}")]
    Access(String),
}

/// What the integration tests need from inside this module.
///
/// Integration tests live in `tests/` and see only the crate's public
/// interface. The fixtures that build a runtime by hand and the accessors for
/// the fields the fence tests inspect live here, behind the `test-support`
/// feature, so a production build keeps them out.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    use std::ffi::{OsStr, OsString};
    use std::path::{Path, PathBuf};

    pub use super::read_isolation::{ReadIsolation, protected_paths, toolchain_read_roots};
    pub use super::{DEFAULT_TIMEOUT, LocalRuntime, RuntimeError};

    /// Forces the next public Windows fence probe to fail at token creation.
    #[cfg(windows)]
    pub fn force_next_windows_token_failure() {
        super::windows_sandbox::force_next_token_failure();
    }

    /// Runs the public fence probe against caller-provided temporary paths.
    #[cfg(windows)]
    pub fn windows_probe_sandbox_at(
        root: &Path,
        temporary: &Path,
        hidden: &[PathBuf],
    ) -> Result<bool, RuntimeError> {
        Ok(
            super::windows_sandbox::probe_sandbox(root, temporary, hidden)
                .map_err(|error| RuntimeError::NoSandbox(error.to_string()))?
                .read_hidden,
        )
    }

    /// How deep the folder scan goes before it refuses a tree.
    pub const MAX_SCAN_DEPTH: usize = super::fs::MAX_SCAN_DEPTH;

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
    /// The file tools never start a sandbox, so a test of their rules does not
    /// need bubblewrap; the shell rules have their own gated tests. Both paths
    /// are resolved, as the constructor resolves them. The `bwrap` path does
    /// not exist, so code that wrongly started a sandbox would fail the test.
    pub fn file_runtime(root: &Path, hidden: &Path) -> LocalRuntime {
        LocalRuntime {
            root: std::fs::canonicalize(root).unwrap(),
            mode: super::Mode::Machine {
                bwrap: Some(PathBuf::from("/nonexistent/neha-test-bwrap")),
                folder: super::fs::open_directory_path(&std::fs::canonicalize(root).unwrap())
                    .unwrap(),
            },
            hosted: None,
            container: false,
            system_hidden: vec![std::fs::canonicalize(hidden).unwrap()],
            denied: Vec::new(),
            isolation: ReadIsolation::none(),
            read_roots: Vec::new(),
            standing_read_roots: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            in_flight: std::sync::atomic::AtomicU32::new(0),
            #[cfg(windows)]
            in_flight_job: std::sync::Mutex::new(None),
            shell_lock: tokio::sync::Mutex::new(()),
            full_access: false,
            write_roots: Vec::new(),
            standing_write_roots: Vec::new(),
            cwd: None,
            env: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            secret_files: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            cli_dir: None,
            picture: std::sync::Mutex::new(None),
            process_manager: None,
        }
    }

    /// Builds a real-machine runtime for the file tools that hides nothing.
    pub fn file_runtime_without_hidden(root: &Path) -> LocalRuntime {
        let mut runtime = file_runtime(root, root);
        runtime.system_hidden.clear();
        runtime
    }

    /// Builds a full-access runtime.
    ///
    /// Full access needs no sandbox, so the runtime's `bwrap` path is absent:
    /// code that tried to start one would fail the test instead of hiding the
    /// mistake. The hidden directory keeps its meaning only for the granted
    /// mode, so a test can pass one and see full access ignore it.
    pub fn full_access_runtime(root: &Path, hidden: &Path) -> LocalRuntime {
        file_runtime(root, hidden)
            .with_machine_access(true, &[], None)
            .expect("full access opens no sandbox")
    }

    /// The folders writes may reach besides the root.
    pub fn write_roots(runtime: &LocalRuntime) -> &[(PathBuf, std::fs::File)] {
        &runtime.write_roots
    }

    /// The Computer's own configuration roots a granted runtime hides.
    pub fn system_hidden(runtime: &LocalRuntime) -> &[PathBuf] {
        &runtime.system_hidden
    }

    /// Whether a listing hides one child of a folder it lists.
    pub fn hides_listed_child(runtime: &LocalRuntime, child: &Path) -> bool {
        runtime.hides_listed_child(child)
    }

    /// Whether the owner gave this Bot the machine user's rights.
    pub fn is_full_access(runtime: &LocalRuntime) -> bool {
        runtime.full_access
    }

    /// Whether a real-machine runtime starts a shell without a sandbox.
    pub fn machine_mode_is_bwrap_less(runtime: &LocalRuntime) -> bool {
        matches!(runtime.mode, super::Mode::Machine { bwrap: None, .. })
    }

    /// The arguments that start a fenced shell.
    ///
    /// A test names the overlays, the toolchain roots, the read-only grants,
    /// and the write roots it wants mounted. A grant is its open descriptor
    /// number and the sandbox path it appears at; the host's real system
    /// folders are discovered by the builder itself.
    #[allow(clippy::too_many_arguments)]
    pub fn sandbox_args(
        source: &OsStr,
        folder: &Path,
        cwd: &Path,
        system_hidden: &[PathBuf],
        denied: &[PathBuf],
        protected: &[PathBuf],
        toolchain: &[PathBuf],
        read_roots: &[(i32, PathBuf)],
        write_roots: &[(i32, PathBuf)],
    ) -> Vec<OsString> {
        super::shell::sandbox_args(&super::shell::GrantedSandbox {
            source,
            folder,
            cwd,
            system_hidden,
            denied,
            protected,
            toolchain,
            write_roots,
            read_roots,
            cli_dir: None,
            pty: false,
        })
        .expect("the test's resolver layout is mountable")
    }

    /// Applies one request's write and read-only grants to a file runtime.
    ///
    /// The file tools never start a sandbox, so this exercises the request
    /// access rules without bubblewrap. The lists are their own standing
    /// snapshots: a test passes the same list twice when a grant persists.
    pub fn request_access(
        runtime: &LocalRuntime,
        full_access: bool,
        write: &[String],
        read: &[String],
        cwd: Option<&str>,
    ) -> Result<LocalRuntime, RuntimeError> {
        runtime.with_request_access(full_access, write, read, cwd, Some(write), Some(read))
    }

    /// Applies one request's roots when none of them is a standing grant.
    ///
    /// This is a one-off read or write answer: the root serves this action's
    /// file tools and is never a shell mount or a lasting capability.
    pub fn request_access_once(
        runtime: &LocalRuntime,
        write: &[String],
        read: &[String],
        cwd: Option<&str>,
    ) -> Result<LocalRuntime, RuntimeError> {
        runtime.with_request_access(false, write, read, cwd, Some(&[]), Some(&[]))
    }

    /// Reconciles the read-only grants of a Bot folder, so a test can revoke
    /// a grant the way a reconnect's complete list does.
    #[cfg(windows)]
    pub fn reconcile_read_grants(bot: &Path, current: &[String]) {
        super::reconcile_read_grants(bot, current);
    }

    /// The first regular file under a toolchain read root, if one exists.
    ///
    /// A Windows integration test uses it to prove a second Bot's shell can
    /// read an entry the first Bot's toolchain fence already covered.
    #[cfg(windows)]
    pub fn toolchain_probe_file() -> Option<PathBuf> {
        let home = super::read_isolation::machine_home()?;
        for root in super::read_isolation::toolchain_read_roots(&home) {
            if let Some(file) = first_file_below(&root, 0) {
                return Some(file);
            }
        }
        None
    }

    #[cfg(windows)]
    fn first_file_below(directory: &Path, depth: usize) -> Option<PathBuf> {
        if depth > 8 {
            return None;
        }
        let entries = std::fs::read_dir(directory).ok()?;
        let mut directories = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            match std::fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_file() => return Some(path),
                Ok(metadata) if metadata.is_dir() => directories.push(path),
                _ => {}
            }
        }
        for directory in directories {
            if let Some(file) = first_file_below(&directory, depth + 1) {
                return Some(file);
            }
        }
        None
    }

    /// Opens a folder a write may reach.
    pub fn open_write_root(directory: &str) -> std::io::Result<(PathBuf, std::fs::File)> {
        super::fs::open_write_root(directory)
    }

    /// Opens a real-machine runtime with an explicit bubblewrap binary.
    pub fn machine_with_bwrap(
        folder: impl Into<PathBuf>,
        bwrap: Option<PathBuf>,
        hidden: Vec<PathBuf>,
    ) -> Result<LocalRuntime, RuntimeError> {
        LocalRuntime::machine_with_bwrap(folder, bwrap, hidden)
    }

    /// Finds the bubblewrap binary the sandbox needs.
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
