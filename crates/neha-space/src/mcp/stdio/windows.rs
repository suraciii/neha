//! Windows stdio launch, environment, Job Object, and process lifetime.
//!
//! This module owns the explicit unsandboxed opt-in and the job that ends the
//! server and its descendants. The parent owns the protocol, session, and
//! shared launch validation.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use tokio::process::{Child, Command};

use super::{
    StdioError, StdioSpec, WORKING_DIRECTORY_ESCAPES, WORKING_DIRECTORY_MISSING,
    WORKING_DIRECTORY_UNCREATABLE, WORKING_DIRECTORY_UNREADABLE, base_environment, credential_of,
    finish_working_directory, package_environment, prepare_launch, sandbox_unavailable_error,
    space_roots, unreachable_error, unusable_error,
};

/// The fixed reason a Windows machine without the opt-in reports.
#[cfg(windows)]
const NO_WINDOWS_SANDBOX: &str =
    "a stdio MCP server on Windows runs unsandboxed only when NEHA_ALLOW_UNSANDBOXED_MCP=1";

/// The fixed reason a Windows launch cannot manage its child's lifetime.
///
/// The job is the only thing that ends a server and every process it starts
/// after the launcher exits, so a launch that cannot hand the child to a job
/// starts nothing.
#[cfg(windows)]
const JOB_UNMANAGED: &str =
    "the MCP server's process could not be put under the job that ends it with this client";

/// One Windows server process and the job that owns its lifetime.
pub(super) struct Process {
    /// The unsandboxed child process.
    pub(super) child: Child,
    /// The job is closed before the child on every stop and drop path.
    job: Option<job::JobObject>,
}

impl Process {
    /// Builds and starts one server, assigning it to its job before it resumes.
    pub(super) async fn start(spec: &StdioSpec) -> Result<Self, StdioError> {
        // The Windows job is created before the process it holds. The child
        // starts suspended and is put in the job before its first instruction,
        // so it cannot start a descendant outside the job; closing the handle
        // kills everything the job holds, even after this launcher has exited.
        // A launch that cannot do both starts nothing.
        let job = job::JobObject::create().ok_or_else(|| unreachable_error(JOB_UNMANAGED))?;
        let mut command = sandbox_command(spec)?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // A client that goes away without a shutdown never leaves its
            // server running: the child is killed with this struct.
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|_| unreachable_error("the MCP server could not be started"))?;
        let job = {
            let assigned = child
                .raw_handle()
                .is_some_and(|process| job.assign(process));
            if !assigned {
                return Err(stop_suspended_child(&mut child).await);
            }
            if !child.id().is_some_and(job::resume_suspended_child) {
                return Err(stop_suspended_child(&mut child).await);
            }
            job
        };
        Ok(Self {
            child,
            job: Some(job),
        })
    }

    /// Closes the job, walks the process tree, and kills the child.
    pub(super) async fn kill(&mut self) {
        self.job = None;
        if let Some(pid) = self.child.id() {
            let _ = tokio::task::spawn_blocking(move || kill_process_tree(pid)).await;
        }
        let _ = self.child.kill().await;
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // Closing the job is what reaches a descendant the launcher no longer
        // has a parent link from; the taskkill walk follows it.
        self.job = None;
        if let Some(pid) = self.child.id() {
            kill_process_tree(pid);
        }
        let _ = self.child.start_kill();
    }
}

/// Builds the command that starts one server unsandboxed on Windows.
///
/// Windows has no sandbox for these servers, so only an administrator's
/// explicit opt-in runs one. The child starts suspended and leads its own
/// process group, and gets an environment built from scratch: no variable of
/// the Space's process reaches it, so an ambient credential cannot arrive at a
/// server that was not given one. [`super::StdioClient::start`] puts it in the
/// job that owns its lifetime before it is resumed, and ending the launch ends
/// every process it started.
///
/// # Errors
///
/// Returns a [`StdioError::SandboxUnavailable`] with a fixed message when the
/// opt-in is absent, and [`StdioError::Unusable`] when the specification
/// cannot run.
#[cfg(windows)]
pub fn sandbox_command(spec: &StdioSpec) -> Result<Command, StdioError> {
    // The opt-in is checked before anything the launch would write: a refused
    // launch leaves the machine as it was.
    if !unsandboxed_allowed() {
        return Err(sandbox_unavailable_error(NO_WINDOWS_SANDBOX));
    }
    prepare_launch(spec)?;
    let environment = child_environment(spec);
    let mut command = Command::new(&spec.command);
    command
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .env_clear()
        .envs(environment);
    // The child runs no instruction until the launch has put it in the job that
    // ends it, and Windows has no process-group kill in the standard library; a
    // child in its own group is one `taskkill /T` can walk back from.
    command.creation_flags(CREATE_SUSPENDED | CREATE_NEW_PROCESS_GROUP);
    Ok(command)
}

/// The `CreateProcess` flag that starts the child suspended.
///
/// The launch resumes it only after assigning it to the job that owns its
/// lifetime, so no descendant can start outside that job.
#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;

/// The `CreateProcess` flag that puts the unsandboxed child in its own group.
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// Kills and reaps a child whose job could not take its lifetime.
///
/// The child started suspended, so it has run no instruction and started no
/// process of its own; the fixed reason names the job, never the package or a
/// credential.
#[cfg(windows)]
async fn stop_suspended_child(child: &mut Child) -> StdioError {
    let _ = child.start_kill();
    let _ = child.wait().await;
    unreachable_error(JOB_UNMANAGED)
}

/// Ends one unsandboxed child and every process it started.
///
/// This is the second layer on Windows: the job object in [`job`] is the one
/// that reaches descendants after the launcher itself exits, and `taskkill /T`
/// is the fallback that walks parent links while the child exists. It uses
/// `/F`, so a dropped or timed-out server never leaves a descendant behind.
#[cfg(windows)]
fn kill_process_tree(pid: u32) {
    let pid = pid.to_string();
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", pid.as_str(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// The Windows Job Object that takes a server's descendants down with it.
///
/// `taskkill /T` walks parent links while the process that started them still
/// exists; a launcher that exits before its server does leaves nothing to walk
/// from. A Job Object holds every process the server starts, and a job created
/// with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` kills all of them when its handle
/// closes — which is exactly when this client drops, times out, or is killed.
///
/// This module is the crate's only unsafe code: calling Win32 is inherently
/// unsafe. Each block states its safety argument, no other platform compiles
/// it, and no process handle outlives the client that owns it.
#[cfg(windows)]
mod job {
    use std::os::windows::io::RawHandle;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    /// A job object whose processes die when the handle closes.
    ///
    /// The handle is held as an integer so the client stays `Send`: a raw
    /// `HANDLE` is a pointer, and a kernel handle is usable from any thread
    /// anyway.
    pub(super) struct JobObject(usize);

    impl JobObject {
        /// Creates a job that kills every process in it when it closes.
        ///
        /// Answers `None` when Windows refuses; the launcher then starts
        /// nothing rather than a process whose lifetime it cannot manage.
        pub(super) fn create() -> Option<Self> {
            // SAFETY: `CreateJobObjectW` is called with no attributes and no
            // name; a non-null answer is an owned handle this value closes
            // exactly once.
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() {
                return None;
            }
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `job` is the live handle just created, the information
            // class matches the struct, and the pointer is valid for the
            // struct's size for the duration of the call.
            let configured = unsafe {
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&limits).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if configured == 0 {
                // SAFETY: the handle is still owned here and is not used after.
                unsafe { CloseHandle(job) };
                return None;
            }
            Some(Self(job as usize))
        }

        /// Puts one process in the job.
        ///
        /// A process assigned to a job joins every process it starts, so the
        /// server's descendants are in it too. Answers whether Windows accepted
        /// the process; the handle stays owned by this value either way. A
        /// refusal is fatal to the launch: the child is still suspended and is
        /// killed and reaped instead of run outside the job.
        pub(super) fn assign(&self, process: RawHandle) -> bool {
            // SAFETY: both handles are live: `self.0` is owned by this value and
            // `process` is the child's process handle while the child is not
            // reaped.
            unsafe { AssignProcessToJobObject(self.0 as HANDLE, process) != 0 }
        }
    }

    impl Drop for JobObject {
        fn drop(&mut self) {
            // SAFETY: `self.0` is the handle `create` returned and no other
            // value closes it. Closing it kills every process still in the job
            // because of `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
            unsafe { CloseHandle(self.0 as HANDLE) };
        }
    }

    /// Starts the primary thread of a child the launcher created suspended.
    ///
    /// A child created with `CREATE_SUSPENDED` runs no instruction until its
    /// primary thread is resumed, so a process started before the resume cannot
    /// leave the job it was just assigned to. The process handle does not name
    /// that thread, so it is found in a thread snapshot by the child's process
    /// id and opened with `THREAD_SUSPEND_RESUME`; every handle opened here is
    /// closed before the answer. Answers whether the thread was found and
    /// Windows resumed it.
    pub(super) fn resume_suspended_child(pid: u32) -> bool {
        // SAFETY: the snapshot call takes no pointers; a returned handle is
        // either `INVALID_HANDLE_VALUE` or a snapshot this function closes.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return false;
        }
        // SAFETY: `THREADENTRY32` is a C struct of plain integers, so the
        // zeroed value is a valid initial one; `dwSize` is set as the API
        // requires and no pointer field is carried.
        let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        // SAFETY: `snapshot` is live and `entry` is a valid, sized struct for
        // the call; the API writes into it and reads nothing else.
        let mut next = unsafe { Thread32First(snapshot, &mut entry) } != 0;
        let mut resumed = false;
        while next {
            if entry.th32OwnerProcessID == pid {
                // SAFETY: `entry` was filled by the snapshot API; the thread id
                // belongs to a live thread of the child, and a non-null answer
                // is an owned thread handle this branch closes.
                let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                if !thread.is_null() {
                    // SAFETY: `thread` is the live handle just opened and has
                    // the suspend/resume access right `ResumeThread` needs.
                    resumed = unsafe { ResumeThread(thread) } != u32::MAX;
                    // SAFETY: `thread` is owned here and is not used after.
                    unsafe { CloseHandle(thread) };
                    break;
                }
            }
            // SAFETY: `snapshot` is live and `entry` is the sized struct the
            // previous call left valid; the API reads and writes only it.
            next = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
        }
        // SAFETY: `snapshot` is an owned handle from the call above and is not
        // used after this point.
        unsafe { CloseHandle(snapshot) };
        resumed
    }
}

/// The complete environment a Windows server starts with.
///
/// The launcher's own environment is cleared, and this list is everything the
/// server sees: the trusted base, the package's variables, the Space's roots,
/// and the credential. Windows has no bubblewrap process whose loader the
/// values would pass through, so the list is the child's environment itself.
#[cfg(windows)]
fn child_environment(spec: &StdioSpec) -> Vec<(OsString, OsString)> {
    let mut environment = base_environment(spec);
    environment.extend(package_environment(spec));
    environment.extend(space_roots(spec));
    if let Some(credential) = credential_of(spec) {
        environment.push((OsString::from("NEHA_MCP_TOKEN"), OsString::from(credential)));
    }
    environment
}

/// The `PATH` an unsandboxed server starts from.
///
/// The command is already resolved to an absolute path; the machine's own
/// `PATH` lets the server find the tools beside it without handing the child
/// any other variable of the Space's process.
#[cfg(windows)]
pub(super) fn sandbox_path() -> OsString {
    std::env::var_os("PATH").unwrap_or_default()
}

/// The directory an unsandboxed server may treat as its temporary directory.
#[cfg(windows)]
pub(super) fn sandbox_temp_directory(spec: &StdioSpec) -> OsString {
    spec.plugin_data.as_os_str().to_owned()
}

/// The data root's walk on a platform without `openat`.
///
/// Each component is resolved by name and the resolved path checked against the
/// canonical root. A symlink is refused as an escape in every direction, and a
/// non-directory is the fixed "not a directory" refusal. A missing component is
/// created by a launch and accepted by a listing; a component another launch
/// created in the meantime is not a failure, and the canonical read that
/// follows still refuses a link or a non-directory.
#[cfg(windows)]
pub(super) fn walk_data_root(
    canonical_root: &Path,
    relative: &Path,
    create: bool,
) -> Result<PathBuf, StdioError> {
    let mut resolved = canonical_root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(unusable_error(WORKING_DIRECTORY_ESCAPES));
        };
        let candidate = resolved.join(name);
        match std::fs::symlink_metadata(&candidate) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(sandbox_unavailable_error(WORKING_DIRECTORY_ESCAPES));
                }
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
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && create => {
                match std::fs::create_dir(&candidate) {
                    Ok(()) => {}
                    // Another launch created the component between the check
                    // and the call: the canonical read below decides what is
                    // there now.
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(_) => return Err(unusable_error(WORKING_DIRECTORY_UNCREATABLE)),
                }
                resolved = std::fs::canonicalize(&candidate)
                    .map_err(|_| unusable_error(WORKING_DIRECTORY_UNREADABLE))?;
                if !resolved.starts_with(canonical_root) {
                    return Err(sandbox_unavailable_error(WORKING_DIRECTORY_ESCAPES));
                }
                if !resolved.is_dir() {
                    return Err(unusable_error(WORKING_DIRECTORY_MISSING));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && !create => {
                // A listing accepts a data-rooted directory the first launch
                // creates; nothing on disk changes.
                return Ok(resolved);
            }
            Err(_) => return Err(unusable_error(WORKING_DIRECTORY_MISSING)),
        }
    }
    finish_working_directory(&resolved)?;
    Ok(resolved)
}

/// Whether the administrator accepted an unsandboxed stdio server.
///
/// Only the documented value counts: `1`. Any other spelling of a boolean is
/// not the opt-in the contract names.
#[cfg(windows)]
fn unsandboxed_allowed() -> bool {
    std::env::var("NEHA_ALLOW_UNSANDBOXED_MCP").is_ok_and(|value| value == "1")
}

/// Whether this Space may run an explicitly opted-in Windows server.
pub(crate) fn sandbox_available() -> bool {
    unsandboxed_allowed()
}

/// Whether this Space's sandbox can actually start a program.
pub(crate) fn sandbox_smoke() -> bool {
    static SMOKE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

    *SMOKE.get_or_init(sandbox_available)
}

/// The fixed reason this machine cannot run a sandboxed stdio server.
pub(crate) fn sandbox_unavailable_reason() -> &'static str {
    NO_WINDOWS_SANDBOX
}

/// Checks one Windows launch without creating its working directory.
pub(crate) fn check_launch(spec: &StdioSpec) -> Result<(), StdioError> {
    super::check_launch_spec(spec)
}
