//! Windows stdio launch, environment, Job Object, and process lifetime.
//!
//! This module owns the explicit unsandboxed opt-in and the job that ends the
//! server and its descendants. The parent owns the protocol, session, and
//! shared launch validation.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use tokio::process::{Child, Command};

use neha_sandbox::win32::JobObject;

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
    job: Option<JobObject>,
}

impl Process {
    /// Builds and starts one server, assigning it to its job before it resumes.
    pub(super) async fn start(spec: &StdioSpec) -> Result<Self, StdioError> {
        // The Windows job is created before the process it holds. The child
        // starts suspended and is put in the job before its first instruction,
        // so it cannot start a descendant outside the job; closing the handle
        // kills everything the job holds, even after this launcher has exited.
        // A launch that cannot do both starts nothing.
        let job = JobObject::create().ok_or_else(|| unreachable_error(JOB_UNMANAGED))?;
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
            #[allow(unsafe_code)]
            let assigned = child.raw_handle().is_some_and(|process| {
                // SAFETY: this is the live child process handle and the
                // child has not been reaped.
                unsafe { job.assign(process) }
            });
            if !assigned {
                return Err(stop_suspended_child(&mut child).await);
            }
            if !child.id().is_some_and(JobObject::resume_suspended_child) {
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
        // has a parent link from; the taskkill walk follows it while the child
        // still exists.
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
/// This is the second layer on Windows: the job object is the one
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
pub fn sandbox_available() -> bool {
    unsandboxed_allowed()
}

/// Whether this Space's sandbox can actually start a program.
pub fn sandbox_smoke() -> bool {
    static SMOKE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

    *SMOKE.get_or_init(sandbox_available)
}

/// The fixed reason this machine cannot run a sandboxed stdio server.
pub fn sandbox_unavailable_reason() -> &'static str {
    NO_WINDOWS_SANDBOX
}

/// Checks one Windows launch without creating its working directory.
pub fn check_launch(spec: &StdioSpec) -> Result<(), StdioError> {
    super::check_launch_spec(spec)
}
