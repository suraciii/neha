//! Shell and process execution for the in-process Computer runtime.
//!
//! This module owns command and skill-script execution, sandbox process setup,
//! cancellation, process-tree cleanup, and bounded output draining. The parent
//! module owns runtime assembly, access decisions, action dispatch, and file I/O.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

#[cfg(target_os = "linux")]
use std::io::{Seek as _, SeekFrom};

use tokio::io::AsyncReadExt as _;
use tokio::process::Command;

use crate::action::{ActionResult, ActionStatus, ToolOutput};
use crate::output::{HEAD_BYTES, TAIL_BYTES};

#[cfg(unix)]
use super::FILE_MODE;
use super::fs::hidden_is_file;
#[cfg(unix)]
use super::fs::scan_bot_folder;
use super::{LocalRuntime, MAX_WRITE_BYTES, Mode, RuntimeError};

/// The time a shell command may run before its process group is killed.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// The largest shell command a tool accepts.
pub const MAX_COMMAND_BYTES: usize = 64 * 1024;
/// The longest file name a skill script may be written under.
pub(super) const MAX_SCRIPT_NAME_BYTES: usize = 255;
/// How many arguments one skill script may take.
pub(super) const MAX_SCRIPT_ARGUMENTS: usize = 64;
/// How large one skill script argument may be.
pub(super) const MAX_SCRIPT_ARGUMENT_BYTES: usize = 4 * 1024;
/// Scripts are readable and executable only by their owner.
#[cfg(unix)]
const SCRIPT_MODE: u32 = 0o500;
/// The descriptor bubblewrap reads a sealed script's bytes from.
///
/// One digit: the shell a sandbox starts closes it before the user command
/// runs, and a plain POSIX shell only accepts a one-digit `IO_NUMBER`.
#[cfg(target_os = "linux")]
pub(crate) const SCRIPT_FD: libc::c_int = 3;
/// The sandbox directory a sealed skill script is mounted in.
///
/// It is created after the sandbox's own `/tmp` tmpfs, so the script exists
/// only inside that sandbox and disappears with it.
#[cfg(target_os = "linux")]
const SCRIPT_DIR: &str = "/tmp/neha-script";
/// The name the anonymous file holding a skill script's bytes carries.
#[cfg(target_os = "linux")]
const SCRIPT_MEMFD_NAME: &std::ffi::CStr = c"neha-script";
const DRAIN_GRACE: Duration = Duration::from_secs(2);
/// The system directories a shell searches for its commands.
const SHELL_PATH: &str = "/usr/local/bin:/usr/bin:/bin";
/// The sandbox's own `/tmp`, which a fenced shell gets instead of the host's.
const SANDBOX_TMPDIR: &str = "/tmp";
/// The directory a Hosted sandbox mounts this build's `neha` binary at. The
/// skill's commands call `neha` by name, and the Space's installation is not
/// inside the minimal rootfs.
const HOSTED_CLI_DIR: &str = "/opt/neha-cli";
/// The one writable folder in a Hosted sandbox: the runtime's workspace.
const HOSTED_WORKSPACE: &str = "/workspace";

impl LocalRuntime {
    /// Kills the running shell and every process below it, if one is.
    ///
    /// A caller whose channel closed has no result to wait for: this ends the
    /// work instead of leaving it running. The running [`execute`] sees its
    /// child die and returns its normal failed or timed-out result. Returns
    /// whether a shell was running.
    ///
    /// [`execute`]: crate::action::ComputerRuntime::execute
    pub fn cancel_in_flight(&self) -> bool {
        let pid = self.in_flight.swap(0, Ordering::SeqCst);
        if pid == 0 {
            return false;
        }
        kill_tree(Some(pid));
        true
    }

    /// Changes the shell time limit.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Runs one skill script through this runtime's shell, without writing it
    /// into the Workspace.
    ///
    /// The script is the Space's verified bytes, not the Bot's, and it runs
    /// through the shell a command gets, so the sandbox, the write fence, the
    /// output limits, and the time limit apply exactly as they do to a
    /// command. A fenced runtime hands bubblewrap an anonymous descriptor
    /// holding the bytes and runs the sandbox's own read-only copy of it, so
    /// no other run can name or change what executes. A runtime with no
    /// sandbox runs a private file outside the Workspace, removed when the
    /// action ends; that path has no immutable object to offer, so a process
    /// with the machine user's own rights could still change the file. A
    /// script that this platform's shell cannot run as written ends as its own
    /// failed command; nothing else is tried instead.
    pub(super) async fn run_script(
        &self,
        name: &str,
        content: &str,
        arguments: &[String],
    ) -> ActionResult {
        if let Err(message) = check_script_name(name) {
            return ActionResult::failed(message);
        }
        if content.len() > MAX_WRITE_BYTES {
            return ActionResult::failed(format!(
                "the content is larger than {MAX_WRITE_BYTES} bytes"
            ));
        }
        if arguments.len() > MAX_SCRIPT_ARGUMENTS {
            return ActionResult::failed(format!(
                "a script takes at most {MAX_SCRIPT_ARGUMENTS} arguments"
            ));
        }
        for argument in arguments {
            if argument.is_empty() {
                return ActionResult::failed("a script argument is empty");
            }
            if argument.len() > MAX_SCRIPT_ARGUMENT_BYTES {
                return ActionResult::failed(format!(
                    "a script argument is larger than {MAX_SCRIPT_ARGUMENT_BYTES} bytes"
                ));
            }
        }
        // Every check passes before a byte is written, so a refused script
        // leaves the Workspace as it was.
        #[cfg(windows)]
        {
            ActionResult::failed("a skill script cannot run on a Windows Computer yet")
        }
        #[cfg(all(not(unix), not(windows)))]
        {
            ActionResult::failed("a skill script cannot run on this platform yet")
        }
        #[cfg(unix)]
        {
            if self.script_runs_under_a_sandbox() {
                #[cfg(target_os = "linux")]
                {
                    self.run_sandboxed_script(name, content, arguments).await
                }
                #[cfg(not(target_os = "linux"))]
                {
                    ActionResult::failed(
                        "a sandboxed skill script needs bubblewrap, which only Linux has",
                    )
                }
            } else {
                self.run_private_script(name, content, arguments).await
            }
        }
    }

    /// Returns whether this runtime's shell runs under bubblewrap.
    ///
    /// A Hosted runtime always has one; a real-machine runtime has one unless
    /// the owner gave the Bot full access. A managed workspace has no sandbox.
    /// The answer is the mode's promise, not whether the binary is present: a
    /// fenced runtime that lost its `bwrap` must fail the script, never run it
    /// unfenced.
    #[cfg(unix)]
    fn script_runs_under_a_sandbox(&self) -> bool {
        self.hosted.is_some() || (matches!(&self.mode, Mode::Machine { .. }) && !self.full_access)
    }

    /// Runs one skill script from an anonymous in-memory file under
    /// bubblewrap.
    ///
    /// The bytes are written to a `memfd`, made executable, and handed to
    /// bubblewrap as a read-only data mount inside the sandbox's own
    /// `/tmp/neha-script`. The shell runs that sandbox path, never a path in
    /// the Workspace, and nothing on disk names the bytes before or after the
    /// run.
    #[cfg(target_os = "linux")]
    async fn run_sandboxed_script(
        &self,
        name: &str,
        content: &str,
        arguments: &[String],
    ) -> ActionResult {
        let bwrap = match self.script_bwrap() {
            Ok(bwrap) => bwrap,
            Err(message) => return ActionResult::failed(message),
        };
        if let Err(message) = probe_script_binding(bwrap) {
            return ActionResult::failed(message);
        }
        let script = match SealedScript::create(name, content.as_bytes()) {
            Ok(script) => script,
            Err(message) => return ActionResult::failed(message),
        };
        let command = script_command(&script.destination.to_string_lossy(), arguments);
        if let Err(result) = check_shell_command(&command) {
            return result;
        }
        let process = match self.shell_command_with(&command, Some(&script)) {
            Ok(process) => process,
            Err(result) => return result,
        };
        // The descriptor must outlive the child that starts bubblewrap; it is
        // released as soon as that child exists.
        self.run_shell(process, || drop(script)).await
    }

    /// Runs one skill script where the shell has no sandbox.
    ///
    /// A managed workspace and the full-access model have no bubblewrap to
    /// seal the bytes with. The script goes to a private file in the system
    /// temporary directory, mode 0500, which the run removes; it is never
    /// written inside the Workspace, so a Workspace writer cannot name it.
    /// This path has no immutable object to offer: the file lives under the
    /// same machine user, so a process with that user's rights could change it
    /// before the shell opens it. Full access is the owner's explicit grant of
    /// those rights to the Bot's shell, and this limit stays inside it.
    #[cfg(unix)]
    async fn run_private_script(
        &self,
        name: &str,
        content: &str,
        arguments: &[String],
    ) -> ActionResult {
        let path = std::env::temp_dir().join(unique_script_name(name));
        let Some(shown) = path.to_str() else {
            return ActionResult::failed("the private script path is not valid UTF-8");
        };
        let command = script_command(shown, arguments);
        if let Err(result) = check_shell_command(&command) {
            return result;
        }
        let script = match TemporaryScript::create(path, content.as_bytes()) {
            Ok(script) => script,
            Err(message) => return ActionResult::failed(message),
        };
        // The guard unlinks the file when this future ends, including when a
        // channel drop cancels it.
        let result = self.shell(&command).await;
        drop(script);

        result
    }

    /// Returns the bubblewrap binary this runtime's scripts start under.
    ///
    /// A runtime that needs a sandbox but has none refuses the script instead
    /// of running it unfenced.
    #[cfg(target_os = "linux")]
    fn script_bwrap(&self) -> Result<&Path, String> {
        if let Some(bwrap) = &self.hosted {
            return Ok(bwrap.as_path());
        }
        match &self.mode {
            Mode::Machine {
                bwrap: Some(bwrap), ..
            } if !self.full_access => Ok(bwrap.as_path()),
            Mode::Machine { .. } | Mode::Managed => {
                Err("this runtime has no sandbox to start a skill script".to_owned())
            }
        }
    }

    /// Builds the shell process for this mode, without starting it.
    ///
    /// A Hosted shell runs in a minimal rootfs: bubblewrap mounts the workspace
    /// at `/workspace` and changes into it, so the host process's own working
    /// directory is never involved. A granted shell rechecks what it is about to
    /// mount: the Bot's folder and every candidate write root are scanned now,
    /// because the machine's host may have added a link since the runtime opened
    /// them, and only the accepted roots are mounted. A full-access shell builds
    /// no fence at all.
    fn shell_command(&self, command: &str) -> Result<Command, ActionResult> {
        self.shell_command_with(command, None)
    }

    /// Builds one shell process, mounting `script` when it is a sealed script.
    ///
    /// A Hosted or granted shell mounts the sealed descriptor read-only inside
    /// its sandbox and runs that path; the command the sandbox runs closes the
    /// descriptor once bubblewrap has read it.
    fn shell_command_with(
        &self,
        command: &str,
        script: Option<&SealedScript>,
    ) -> Result<Command, ActionResult> {
        let mut process = if let Some(bwrap) = &self.hosted {
            let mut arguments = hosted_sandbox_args(
                bwrap,
                &self.root,
                self.cwd.as_deref(),
                self.cli_dir.as_deref(),
            );
            mount_script(&mut arguments, script);
            #[cfg(target_os = "linux")]
            let command = match script {
                Some(_) => format!("exec {SCRIPT_FD}>&-; {command}"),
                None => command.to_owned(),
            };
            #[cfg(not(target_os = "linux"))]
            let command = command.to_owned();
            let mut process = Command::new(bwrap);
            process.args(arguments);
            #[cfg(target_os = "linux")]
            if let Some(script) = script {
                let script_fd = script.raw_fd();
                // SAFETY: the closure runs in the child between `fork` and
                // `exec`, where only async-signal-safe calls are allowed;
                // `install_script_fd` only moves this child's descriptors and
                // allocates nothing. The sealed file is still open in the
                // parent, so the descriptor is valid when the child forks.
                unsafe {
                    process.pre_exec(move || install_script_fd(script_fd));
                }
            }
            process.arg("/usr/bin/sh").arg("-c").arg(command);
            process
        } else {
            match &self.mode {
                Mode::Managed => {
                    #[cfg(windows)]
                    {
                        windows_shell(command, self.base())
                    }
                    #[cfg(not(windows))]
                    {
                        let mut process = Command::new("sh");
                        process.arg("-c").arg(command).current_dir(self.base());
                        process
                    }
                }
                // Full access has no fence to build: the command runs as the
                // machine user from the run's directory, and bubblewrap is never
                // started. Its wrapper ends every process the command leaves
                // behind, including one that moved to its own process group.
                Mode::Machine { .. } if self.full_access => {
                    full_access_shell_command(command, self.base())
                }
                #[cfg(windows)]
                Mode::Machine { .. } => {
                    // Windows never constructs a Machine runtime; it uses the
                    // managed folder. Keep the arm unreachable rather than
                    // compiling Unix descriptor and bubblewrap code here.
                    let mut process = Command::new("cmd.exe");
                    process.args(["/C", "exit 1"]);
                    process
                }
                #[cfg(not(windows))]
                Mode::Machine { bwrap, folder } => {
                    let Some(bwrap) = bwrap else {
                        return Err(ActionResult::failed(
                            "this runtime has no sandbox to start a fenced shell",
                        ));
                    };
                    // A host that added a hard link or a symlink below the Bot's
                    // folder since the runtime started would otherwise be mounted
                    // writable for this shell: scan the folder again for every
                    // shell, exactly as the write roots are scanned.
                    scan_bot_folder(folder, &self.root)
                        .map_err(|error| ActionResult::failed(error.to_string()))?;
                    #[cfg(unix)]
                    let source = folder_mount_source();
                    #[cfg(not(unix))]
                    let source = self.root.as_os_str().to_owned();
                    #[cfg(unix)]
                    let (write_roots, grant_fds): (
                        Vec<(OsString, PathBuf)>,
                        Vec<libc::c_int>,
                    ) = {
                        // A write root the scan refuses is not mounted writable
                        // for the shell: a hard link or symlink in it could
                        // otherwise change a file outside the root. The accepted
                        // roots are deduped here, after the scan: an outer root
                        // the scan refuses must not take a clean inner root down
                        // with it.
                        let mut mounted: Vec<&(PathBuf, std::fs::File)> = self
                            .write_roots
                            .iter()
                            .filter(|(root, file)| scan_bot_folder(file, root).is_ok())
                            .collect();
                        mounted.sort_by(|(left, _), (right, _)| left.cmp(right));
                        mounted.dedup_by(|inner, outer| inner.0.starts_with(&outer.0));
                        mounted
                            .into_iter()
                            .map(|(root, file)| {
                                use std::os::fd::AsRawFd as _;
                                (
                                    (
                                        OsString::from(format!(
                                            "/proc/self/fd/{}",
                                            file.as_raw_fd()
                                        )),
                                        root.clone(),
                                    ),
                                    file.as_raw_fd(),
                                )
                            })
                            .unzip()
                    };
                    #[cfg(not(unix))]
                    let (write_roots, grant_fds): (
                        Vec<(OsString, PathBuf)>,
                        Vec<i32>,
                    ) = (Vec::new(), Vec::new());
                    #[cfg(windows)]
                    let _ = &grant_fds;
                    let mut arguments =
                        sandbox_args(&source, &self.root, self.base(), &self.hidden, &write_roots);
                    mount_script(&mut arguments, script);
                    let mut process = Command::new(bwrap);
                    process.args(arguments);
                    // The parent keeps these descriptors close-on-exec, so other
                    // runtimes' folders are never inherited. In the child, after
                    // fork and before exec, move this runtime's folder descriptor
                    // to a one-digit number, clear the close-on-exec flags, and
                    // move the sealed script to its own number, so bwrap can bind
                    // `/proc/self/fd/<fd>` without trusting a path a later rename
                    // could point somewhere else.
                    #[cfg(unix)]
                    {
                        use std::os::fd::AsRawFd as _;

                        let folder_fd = folder.as_raw_fd();
                        #[cfg(target_os = "linux")]
                        let script_fd = script.map(SealedScript::raw_fd);
                        #[cfg(not(target_os = "linux"))]
                        let _ = script;
                        // SAFETY: the closure runs in the child between `fork` and
                        // `exec`, where only async-signal-safe calls are allowed;
                        // `dup2`, `fcntl`, and `close` are, they touch only this
                        // child's descriptor table, and they allocate nothing. A
                        // failure is returned so `spawn` reports it instead of
                        // exec'ing without the descriptors.
                        unsafe {
                            process.pre_exec(move || {
                                if folder_fd != MOUNT_FD && libc::dup2(folder_fd, MOUNT_FD) < 0 {
                                    return Err(std::io::Error::last_os_error());
                                }
                                if libc::fcntl(MOUNT_FD, libc::F_SETFD, 0) < 0 {
                                    return Err(std::io::Error::last_os_error());
                                }
                                for fd in &grant_fds {
                                    if libc::fcntl(*fd, libc::F_SETFD, 0) < 0 {
                                        return Err(std::io::Error::last_os_error());
                                    }
                                }
                                #[cfg(target_os = "linux")]
                                if let Some(script_fd) = script_fd {
                                    install_script_fd(script_fd)?;
                                }
                                Ok(())
                            });
                        }
                        // The wrapper is our own shell script: it closes the
                        // mount and script descriptors and only then execs the
                        // user's command, which arrives as a separate argv
                        // element and is never interpolated into the script.
                        #[cfg(target_os = "linux")]
                        let close_script = match script {
                            Some(_) => format!("exec {SCRIPT_FD}>&-; "),
                            None => String::new(),
                        };
                        #[cfg(not(target_os = "linux"))]
                        let close_script = String::new();
                        process
                            .arg("/bin/sh")
                            .arg("-c")
                            .arg(format!(
                                "exec {MOUNT_FD}>&-; {close_script}exec /bin/sh -c \"$1\""
                            ))
                            .arg("neha")
                            .arg(command);
                    }
                    #[cfg(not(unix))]
                    process.arg("/bin/sh").arg("-c").arg(command);
                    process.current_dir(self.base());
                    process
                }
            }
        };
        let (home, temporary) = if self.container {
            (
                self.cwd.clone().unwrap_or_else(|| self.root.clone()),
                PathBuf::from(SANDBOX_TMPDIR),
            )
        } else if self.hosted.is_some() {
            let home = self
                .cwd
                .as_deref()
                .and_then(|cwd| cwd.strip_prefix(&self.root).ok())
                .map(|relative| {
                    let mut path = PathBuf::from(HOSTED_WORKSPACE);
                    path.push(relative);
                    path
                })
                .unwrap_or_else(|| PathBuf::from(HOSTED_WORKSPACE));
            (home, PathBuf::from(SANDBOX_TMPDIR))
        } else {
            let temporary = match &self.mode {
                Mode::Managed => self.root.join(".tmp"),
                Mode::Machine { .. } => PathBuf::from(SANDBOX_TMPDIR),
            };
            (self.root.clone(), temporary)
        };
        #[cfg(windows)]
        let path = {
            let inherited = std::env::var_os("PATH").unwrap_or_default();
            match &self.cli_dir {
                Some(directory) => {
                    format!("{};{}", directory.display(), inherited.to_string_lossy())
                }
                None => inherited.to_string_lossy().into_owned(),
            }
        };
        #[cfg(not(windows))]
        let path = if self.hosted.is_some() {
            match &self.cli_dir {
                // The CLI is mounted at a fixed sandbox path, not where it
                // sits on the host.
                Some(_) => format!("{HOSTED_CLI_DIR}:{SHELL_PATH}"),
                None => SHELL_PATH.to_owned(),
            }
        } else {
            match &self.cli_dir {
                Some(directory) => format!("{}:{SHELL_PATH}", directory.display()),
                None => SHELL_PATH.to_owned(),
            }
        };
        process
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // A Bot gets Windows' system variables it needs to start a shell, not
        // the daemon's environment: NEHA_MASTER_KEY, provider keys, and proxy
        // credentials must not reach a command.
        #[cfg(windows)]
        {
            process.env_clear();
            for key in [
                "SystemRoot",
                "SystemDrive",
                "windir",
                "COMSPEC",
                "PATHEXT",
                "APPDATA",
                "LOCALAPPDATA",
                "PROGRAMDATA",
                "PROGRAMFILES",
                "PROGRAMFILES(X86)",
                "COMMONPROGRAMFILES",
                "COMMONPROGRAMFILES(X86)",
                "PSModulePath",
                "OS",
                "NUMBER_OF_PROCESSORS",
                "PROCESSOR_ARCHITECTURE",
                "PROCESSOR_IDENTIFIER",
                "USERNAME",
                "USERDOMAIN",
                "COMPUTERNAME",
            ] {
                if let Some(value) = std::env::var_os(key) {
                    process.env(key, value);
                }
            }
            process
                .env("HOME", &home)
                .env("USERPROFILE", &home)
                .env("TMP", &temporary)
                .env("TEMP", &temporary)
                .env("PATH", path);
        }
        #[cfg(not(windows))]
        {
            process
                .env_clear()
                .env("PATH", path)
                .env("HOME", home)
                .env("TMPDIR", temporary);
        }
        process
            .envs(self.env.lock().map(|env| env.clone()).unwrap_or_default())
            .kill_on_drop(true);
        Ok(process)
    }

    pub(super) async fn shell(&self, command: &str) -> ActionResult {
        if let Err(result) = check_shell_command(command) {
            return result;
        }
        let process = match self.shell_command(command) {
            Ok(process) => process,
            Err(result) => return result,
        };
        self.run_shell(process, || {}).await
    }

    /// Starts one built shell process and collects its bounded result.
    ///
    /// `release` runs as soon as the child exists, or fails to: a sealed
    /// script's descriptor must stay open until bubblewrap has inherited it,
    /// and the parent's copy should not outlive that start.
    async fn run_shell(&self, mut process: Command, release: impl FnOnce()) -> ActionResult {
        #[cfg(unix)]
        process.process_group(0);
        let spawned = process.spawn();
        release();
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => return ActionResult::failed(format!("cannot start a shell: {error}")),
        };
        let pid = child.id();
        // The guard owns the shell until this task disarms it after its own
        // cleanup. A future dropped mid-run (a closed channel, a shut-down
        // worker) then finds the pid still registered and ends the whole
        // process tree before the child below it is released.
        let mut in_flight = InFlight::start(&self.in_flight, pid);
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let stdout_task = stdout.map(|stdout| tokio::spawn(read_bounded(stdout)));
        let stderr_task = stderr.map(|stderr| tokio::spawn(read_bounded(stderr)));
        let deadline = tokio::time::Instant::now() + self.timeout;

        let mut timed_out = false;
        let status = match tokio::time::timeout_at(deadline, child.wait()).await {
            Ok(Ok(status)) => Some(status),
            Ok(Err(error)) => {
                kill_tree(pid);
                in_flight.disarm();
                return ActionResult::failed(format!("the shell failed: {error}"));
            }
            Err(_) => {
                timed_out = true;
                kill_tree(pid);
                let _ = child.wait().await;
                None
            }
        };
        // The shell may have left children holding the pipes open. The
        // command is over, so the group goes; the readers then drain what
        // the pipes still hold. A full-access shell's wrapper has already
        // ended the descendants that left its process group. The tree is
        // cleaned here, so the guard no longer owns it.
        kill_group(pid);
        in_flight.disarm();
        let grace = if timed_out {
            DRAIN_GRACE
        } else {
            deadline
                .saturating_duration_since(tokio::time::Instant::now())
                .clamp(Duration::from_millis(50), DRAIN_GRACE)
        };
        let (stdout, stdout_lost) = drain(stdout_task, grace).await;
        let (stderr, stderr_lost) = drain(stderr_task, grace).await;
        let code = status
            .as_ref()
            .and_then(std::process::ExitStatus::code)
            .map_or_else(|| "none".to_owned(), |code| code.to_string());
        let output = render_shell_output(
            &stdout,
            &stderr,
            &code,
            timed_out,
            stdout_lost || stderr_lost,
        );
        if timed_out {
            return ActionResult {
                status: ActionStatus::TimedOut,
                output,
                error: Some("timed out".to_owned()),
            };
        }
        if status
            .as_ref()
            .is_some_and(std::process::ExitStatus::success)
        {
            ActionResult::succeeded(output)
        } else {
            ActionResult {
                status: ActionStatus::Failed,
                output,
                error: Some(format!("the command exited with code {code}")),
            }
        }
    }
}

/// Finds `bwrap` on the machine user's `PATH`.
pub(super) fn find_bwrap() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join("bwrap"))
        .find(|candidate| candidate.is_file())
}

/// Checks that one `bwrap` binary runs at all.
fn check_bwrap_version(bwrap: &Path) -> Result<(), String> {
    let version = std::process::Command::new(bwrap)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("bwrap cannot run: {error}; install bubblewrap"))?;
    if !version.status.success() {
        return Err("bwrap --version failed; install a working bubblewrap".to_owned());
    }

    Ok(())
}

/// Starts one empty sandbox, so a Computer never serves a machine where
/// bubblewrap is installed but cannot run.
pub(super) fn probe_bwrap(bwrap: &Path, folder: &Path, hidden: &[PathBuf]) -> Result<(), String> {
    check_bwrap_version(bwrap)?;
    let output = std::process::Command::new(bwrap)
        .args(sandbox_args(
            folder.as_os_str(),
            folder,
            folder,
            hidden,
            &[],
        ))
        .arg("/bin/sh")
        .arg("-c")
        .arg("true")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("bwrap cannot run: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(format!(
        "bwrap cannot start a sandbox: {}",
        stderr.lines().next().unwrap_or("no error output")
    ))
}

/// Starts one empty Hosted sandbox, so a Space never promises a Hosted
/// Computer on a machine where bubblewrap cannot mount the minimal rootfs.
///
/// `workspace` must exist: it is bound into the sandbox as `/workspace`, and
/// the probe fails the way a real action would if the path cannot be mounted.
pub fn probe_hosted(bwrap: &Path, workspace: &Path) -> Result<(), RuntimeError> {
    check_bwrap_version(bwrap).map_err(RuntimeError::NoSandbox)?;
    let output = std::process::Command::new(bwrap)
        .args(hosted_sandbox_args(bwrap, workspace, None, None))
        .arg("/usr/bin/sh")
        .arg("-c")
        .arg("true")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| {
            RuntimeError::NoSandbox(format!("bwrap cannot run: {error}; install bubblewrap"))
        })?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(RuntimeError::NoSandbox(format!(
        "bwrap cannot start a Hosted sandbox: {}",
        stderr.lines().next().unwrap_or("no error output")
    )))
}

/// The bubblewrap arguments that fence one real shell.
///
/// The machine is read-only, `/dev` is a minimal device set of the sandbox's
/// own (with its own `/dev/shm`), `/tmp` is fresh, the PID namespace is
/// private, the sandbox dies with its daemon, and the Bot's folder is a
/// writable root. Each hidden root gets a fresh empty tmpfs, so the Computer's
/// own directory and its credential are absent from the sandbox. The network is
/// not unshared: a real Computer uses its machine's network as before.
///
/// `write_roots` are the owner's grants and the run's own directory; each is
/// bound read-write after the machine. The writable mount's source is `source`
/// — the runtime's opened folder by descriptor — while its target, and the
/// working directory, stay the folder's path.
pub(super) fn sandbox_args(
    source: &OsStr,
    folder: &Path,
    cwd: &Path,
    hidden: &[PathBuf],
    write_roots: &[(OsString, PathBuf)],
) -> Vec<OsString> {
    let folder = folder.as_os_str();
    let mut arguments: Vec<OsString> = ["--ro-bind", "/", "/"]
        .into_iter()
        .map(OsString::from)
        .collect();
    // Hidden roots are mounted before /tmp's: a root inside /tmp must be
    // mounted while the host's /tmp is still what the sandbox sees. A
    // directory root is replaced by an empty tmpfs; a single hidden file (a
    // credential file) is replaced by `/dev/null`, so reading it yields
    // nothing and writing it still reaches nothing on the machine.
    for root in hidden {
        if hidden_is_file(root) {
            arguments.push(OsString::from("--ro-bind"));
            arguments.push(OsString::from("/dev/null"));
            arguments.push(root.as_os_str().to_owned());
        } else {
            arguments.push(OsString::from("--tmpfs"));
            arguments.push(root.as_os_str().to_owned());
        }
    }
    arguments.extend(
        [
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--tmpfs",
            "/tmp",
            "--tmpfs",
            "/dev/shm",
            "--unshare-pid",
            "--die-with-parent",
        ]
        .into_iter()
        .map(OsString::from),
    );
    arguments.push(OsString::from("--bind"));
    arguments.push(source.to_owned());
    arguments.push(folder.to_owned());
    for (source, target) in write_roots {
        arguments.push(OsString::from("--bind"));
        arguments.push(source.clone());
        arguments.push(target.as_os_str().to_owned());
    }
    arguments.push(OsString::from("--chdir"));
    arguments.push(cwd.as_os_str().to_owned());
    arguments.push(OsString::from("--"));

    arguments
}

/// Refuses a Hosted layout whose read-only mounts would expose a protected
/// root.
///
/// The sandbox mounts the system directories and the CLI's directory. The
/// Space home must not sit inside either mount, and the CLI directory must not
/// sit inside the Space home: in both cases the read-only mount would still
/// reveal the record, a secret, or another Workspace.
pub(super) fn validate_hosted_mounts(
    hidden: &[PathBuf],
    cli_dir: Option<&Path>,
) -> Result<(), RuntimeError> {
    let cli_dir = cli_dir
        .map(std::fs::canonicalize)
        .transpose()
        .map_err(RuntimeError::Io)?;
    for root in hidden {
        if root == Path::new("/") {
            return Err(RuntimeError::NoSandbox(
                "NEHA_HOME cannot be the file-system root".to_owned(),
            ));
        }
        for system in ["/usr", "/bin", "/lib", "/lib64", "/etc"] {
            let Ok(system) = std::fs::canonicalize(system) else {
                continue;
            };
            if root.starts_with(&system) {
                return Err(RuntimeError::NoSandbox(format!(
                    "NEHA_HOME is inside {}; a Hosted sandbox would mount that directory. Move NEHA_HOME outside the system directories",
                    system.display()
                )));
            }
        }
        if let Some(cli_dir) = &cli_dir
            && (root.starts_with(cli_dir) || cli_dir.starts_with(root))
        {
            return Err(RuntimeError::NoSandbox(
                "NEHA_HOME and the CLI directory overlap; a Hosted sandbox would mount one of them"
                    .to_owned(),
            ));
        }
    }

    Ok(())
}

/// The bubblewrap arguments that give one Hosted shell a minimal rootfs.
///
/// A Hosted Computer is the Space's own environment, so its sandbox starts
/// from an empty root rather than the machine: only the host's system
/// directories are mounted, read-only, because that is what the shell and the
/// programs it starts need to run. Nothing else of the host reaches the
/// sandbox — not the Space's home, its record, its credentials, or another
/// Computer's workspace. The workspace is the one writable folder, bound at
/// `/workspace`, and it is the working directory. `/dev`, `/proc`, and a fresh
/// `/tmp` are the sandbox's own, the PID namespace is private, and the sandbox
/// dies with its daemon. The network is not unshared: a Hosted shell reaches
/// the Space's own loopback for the Bot CLI's token API.
///
/// The CLI this build runs is mounted read-only at [`HOSTED_CLI_DIR`], so the
/// skill's `neha` commands work in the shell; the mount is skipped when the
/// caller has no CLI directory. `_bwrap` is the binary that will run these
/// arguments; they are the same for every bwrap path.
fn hosted_sandbox_args(
    _bwrap: &Path,
    workspace: &Path,
    cwd: Option<&Path>,
    cli_dir: Option<&Path>,
) -> Vec<OsString> {
    let mut arguments = Vec::new();
    // A system directory that does not exist is skipped, so the same rootfs
    // works on a distribution where it is missing.
    for directory in ["/usr", "/bin", "/lib", "/lib64", "/etc"] {
        if Path::new(directory).is_dir() {
            arguments.push(OsString::from("--ro-bind"));
            arguments.push(OsString::from(directory));
            arguments.push(OsString::from(directory));
        }
    }
    arguments.extend(
        [
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--tmpfs",
            "/tmp",
            "--tmpfs",
            "/dev/shm",
            "--unshare-pid",
            "--die-with-parent",
        ]
        .into_iter()
        .map(OsString::from),
    );
    if let Some(directory) = cli_dir {
        arguments.push(OsString::from("--dir"));
        arguments.push(OsString::from("/opt"));
        arguments.push(OsString::from("--ro-bind"));
        arguments.push(directory.as_os_str().to_owned());
        arguments.push(OsString::from(HOSTED_CLI_DIR));
    }
    arguments.push(OsString::from("--bind"));
    arguments.push(workspace.as_os_str().to_owned());
    arguments.push(OsString::from(HOSTED_WORKSPACE));
    // The Computer's Workspace is mounted whole, so Bots on it can see each
    // other's files. The run starts in its Bot's directory when the caller
    // named one; a probe starts at the root.
    let mut start = PathBuf::from(HOSTED_WORKSPACE);
    if let Some(relative) = cwd.and_then(|cwd| cwd.strip_prefix(workspace).ok())
        && !relative.as_os_str().is_empty()
    {
        start.push(relative);
    }
    arguments.push(OsString::from("--chdir"));
    arguments.push(start.into_os_string());
    arguments.push(OsString::from("--"));

    arguments
}

/// The one-digit descriptor the shell mounts as the Bot's folder.
///
/// POSIX shells only accept a one-digit `IO_NUMBER` (`dash` rejects
/// `exec 10>&-`), so the child process moves the folder descriptor here before
/// bwrap starts and the wrapper shell closes it before the user command runs.
#[cfg(unix)]
pub(crate) const MOUNT_FD: libc::c_int = 9;

/// Names the opened Bot folder as a path the sandbox can bind.
#[cfg(unix)]
fn folder_mount_source() -> OsString {
    OsString::from(format!("/proc/self/fd/{MOUNT_FD}"))
}

/// Adds one sealed script to a sandbox's arguments as a read-only data mount.
///
/// The arguments end with the `--` separating bubblewrap's own arguments, and
/// the mount goes last: a later bind (a grant, the run's directory) must not
/// hide the private directory it lands in.
#[cfg(target_os = "linux")]
fn mount_script(arguments: &mut Vec<OsString>, script: Option<&SealedScript>) {
    let Some(script) = script else {
        return;
    };
    if arguments.last().is_some_and(|last| last == "--") {
        arguments.pop();
    }
    arguments.push(OsString::from("--dir"));
    arguments.push(OsString::from(SCRIPT_DIR));
    arguments.push(OsString::from("--perms"));
    arguments.push(OsString::from(format!("0{SCRIPT_MODE:o}")));
    arguments.push(OsString::from("--ro-bind-data"));
    arguments.push(OsString::from(SCRIPT_FD.to_string()));
    arguments.push(script.destination.as_os_str().to_owned());
    arguments.push(OsString::from("--"));
}

/// Only a Linux sandbox can mount a sealed script's descriptor.
#[cfg(not(target_os = "linux"))]
fn mount_script(_arguments: &mut Vec<OsString>, _script: Option<&SealedScript>) {}

/// Moves one sealed script's descriptor to `SCRIPT_FD` in the child that is
/// about to start bubblewrap.
///
/// The hook runs between `fork` and `exec`, where only async-signal-safe calls
/// are allowed: `dup2`, `fcntl`, and `close` are, and they allocate nothing.
/// `dup2` also clears the close-on-exec flag on the destination, so bubblewrap
/// inherits the descriptor; a separate descriptor number is closed so only the
/// one copy remains.
#[cfg(target_os = "linux")]
fn install_script_fd(script_fd: libc::c_int) -> std::io::Result<()> {
    // SAFETY: `script_fd` is an open descriptor of the parent process, inherited
    // by the child running this hook; the calls only change the child's own
    // descriptor table and allocate nothing.
    unsafe {
        if script_fd != SCRIPT_FD && libc::dup2(script_fd, SCRIPT_FD) < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if libc::fcntl(SCRIPT_FD, libc::F_SETFD, 0) < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if script_fd != SCRIPT_FD && libc::close(script_fd) < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }

    Ok(())
}

/// The bytes the capability probe mounts and reads back.
#[cfg(target_os = "linux")]
const SCRIPT_PROBE_BYTES: &[u8] = b"neha-script-probe";

/// Checks that this bubblewrap can turn a sealed descriptor into a file.
///
/// `--ro-bind-data` and `--perms` are the options that mount an anonymous
/// descriptor instead of a path. A bubblewrap without them cannot run the
/// verified bytes, so the action fails with this message instead of falling
/// back to a file a Workspace writer could change.
#[cfg(target_os = "linux")]
fn probe_script_binding(bwrap: &Path) -> Result<(), String> {
    use std::os::unix::process::CommandExt as _;

    let probe = SealedScript::create("probe", SCRIPT_PROBE_BYTES)?;
    let mut process = std::process::Command::new(bwrap);
    process
        .arg("--ro-bind")
        .arg("/")
        .arg("/")
        .arg("--tmpfs")
        .arg(SANDBOX_TMPDIR)
        .arg("--dir")
        .arg(SCRIPT_DIR)
        .arg("--perms")
        .arg(format!("0{SCRIPT_MODE:o}"))
        .arg("--ro-bind-data")
        .arg(SCRIPT_FD.to_string())
        .arg(&probe.destination)
        .arg("--")
        .arg("/bin/cat")
        .arg(&probe.destination);
    let script_fd = probe.raw_fd();
    // SAFETY: the closure runs in the child between `fork` and `exec`, where
    // only async-signal-safe calls are allowed; `install_script_fd` only moves
    // this child's descriptors and allocates nothing. The probe's file stays
    // open in the parent until the child exists.
    unsafe {
        process.pre_exec(move || install_script_fd(script_fd));
    }
    let output = process
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("cannot check bubblewrap's script mount: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "this bubblewrap cannot mount a verified script: {}",
            String::from_utf8_lossy(&output.stderr)
                .lines()
                .next()
                .unwrap_or("no error output")
        ));
    }
    if output.stdout != SCRIPT_PROBE_BYTES {
        return Err("this bubblewrap did not mount a verified script's exact bytes".to_owned());
    }

    Ok(())
}

/// The shell script a full-access command runs under.
///
/// A full-access shell has no sandbox, so a descendant that moves to its own
/// process group (a `setsid` daemon) or double-forks out of it would outlive
/// the command. This wrapper is a child subreaper: every orphaned descendant is
/// reparented to it instead of to init, and its exit trap kills those children
/// before it exits. The command arrives as its own argv element (`$1`) and is
/// never interpolated into this script.
#[cfg(target_os = "linux")]
const FULL_ACCESS_WRAPPER: &str = r#"
cleanup() {
    neha_round=0
    while [ "$neha_round" -lt 100 ]; do
        neha_found=0
        for neha_stat in /proc/[0-9]*/stat; do
            neha_pid=${neha_stat#/proc/}
            neha_pid=${neha_pid%/stat}
            [ "$neha_pid" = "$$" ] && continue
            read -r neha_line < "$neha_stat" 2>/dev/null || continue
            neha_rest=${neha_line##*') '}
            set -- $neha_rest
            if [ "$2" = "$$" ]; then
                kill -KILL "$neha_pid" 2>/dev/null
                neha_found=1
            fi
        done
        [ "$neha_found" = 0 ] && return 0
        neha_round=$((neha_round + 1))
    done
}
trap 'neha_status=$?; cleanup; exit $neha_status' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
/bin/sh -c "$1"
"#;

/// Builds a full-access shell process: no bubblewrap, and a wrapper that ends
/// the command's whole process tree when the command ends.
///
/// The wrapper needs `/proc` to find descendants that left the process group,
/// and only Linux has the tracking that a timeout or a closed channel uses; on
/// another Unix the command keeps the plain process-group rule.
fn full_access_shell_command(command: &str, base: &Path) -> Command {
    let mut process = Command::new("sh");
    #[cfg(target_os = "linux")]
    {
        process
            .arg("-c")
            .arg(FULL_ACCESS_WRAPPER)
            .arg("neha")
            .arg(command);
        // SAFETY: the closure runs in the child between `fork` and `exec`,
        // where only async-signal-safe calls are allowed; `prctl` is a plain
        // syscall that changes only this child's attribute and allocates
        // nothing. The attribute survives `exec`, so the wrapper script below
        // is the subreaper that collects the command's orphaned descendants.
        unsafe {
            process.pre_exec(|| {
                if libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        process.arg("-c").arg(command);
    }
    process.current_dir(base);
    process
}

/// Checks that one skill script name is exactly one path component.
///
/// The name becomes a file name inside the Workspace, so a name that could
/// point somewhere else — a separator, a dot, whitespace, or a control
/// character — is refused before anything is written.
fn check_script_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("the script name is empty".to_owned());
    }
    if name.len() > MAX_SCRIPT_NAME_BYTES {
        return Err(format!(
            "the script name is larger than {MAX_SCRIPT_NAME_BYTES} bytes"
        ));
    }
    if name != name.trim() {
        return Err("the script name has leading or trailing whitespace".to_owned());
    }
    if name.chars().any(char::is_control) {
        return Err("the script name holds a control character".to_owned());
    }
    if name.contains('/') || name.contains('\\') || matches!(name, "." | "..") {
        return Err(format!("{name:?} is not one script file name"));
    }

    Ok(())
}

/// Keep one action's script file name within the limit of a script name.
///
/// The name keeps the script's own name as a readable prefix and adds a
/// process-wide counter, the process id, and the current time in nanoseconds,
/// so two actions never share a name; the whole name stays within one file
/// name.
#[cfg(unix)]
fn unique_script_name(name: &str) -> String {
    use std::sync::atomic::AtomicU64;
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let counter = NEXT.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let suffix = format!(".{counter}-{pid}-{nanos}");
    let prefix = &name[..name.floor_char_boundary(MAX_SCRIPT_NAME_BYTES - suffix.len())];
    format!("{prefix}{suffix}")
}

/// The verified bytes of one skill script, held by an anonymous in-memory
/// file.
///
/// The descriptor is the only handle the bytes have before they enter the
/// sandbox: nothing in the Workspace names them, and bubblewrap mounts the
/// descriptor read-only. The file also keeps mode 0500, so the sandbox's user
/// cannot rewrite what it runs.
#[cfg(target_os = "linux")]
struct SealedScript {
    file: std::fs::File,
    /// The path the sandbox mounts the bytes at.
    destination: PathBuf,
}

#[cfg(target_os = "linux")]
impl SealedScript {
    /// Writes `bytes` to a fresh `memfd`, makes it executable, and rewinds it.
    fn create(name: &str, bytes: &[u8]) -> Result<Self, String> {
        use std::io::Write as _;
        use std::os::fd::{AsRawFd as _, FromRawFd as _};
        use std::os::unix::fs::PermissionsExt as _;

        // SAFETY: the name is a NUL-terminated literal and MFD_CLOEXEC keeps
        // the descriptor out of every other child; a successful return is a
        // fresh descriptor this function owns.
        let fd = unsafe { libc::memfd_create(SCRIPT_MEMFD_NAME.as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(format!(
                "cannot create a private script file: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: `fd` is a fresh descriptor from `memfd_create`, owned here.
        let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
        file.write_all(bytes)
            .map_err(|error| format!("cannot write a private script file: {error}"))?;
        file.set_permissions(std::fs::Permissions::from_mode(SCRIPT_MODE))
            .map_err(|error| format!("cannot mark a private script file executable: {error}"))?;
        // bubblewrap reads the descriptor from its start.
        file.seek(SeekFrom::Start(0))
            .map_err(|error| format!("cannot rewind a private script file: {error}"))?;
        // Sandbox setup moves descriptors to `SCRIPT_FD` and `MOUNT_FD` in the
        // child. A script file that already landed on one of those numbers
        // would be overwritten before the child read it, so move it away.
        let file = if matches!(file.as_raw_fd(), SCRIPT_FD | MOUNT_FD) {
            // SAFETY: `F_DUPFD_CLOEXEC` duplicates the live descriptor to a
            // fresh number; a successful return is owned by this scope.
            let moved =
                unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, MOUNT_FD + 1) };
            if moved < 0 {
                return Err(format!(
                    "cannot keep a private script's descriptor: {}",
                    std::io::Error::last_os_error()
                ));
            }
            // SAFETY: `moved` is a fresh descriptor owned here; the original
            // number is closed when the old file is dropped.
            let moved_file = unsafe { std::fs::File::from_raw_fd(moved) };
            drop(file);
            moved_file
        } else {
            file
        };

        Ok(Self {
            file,
            destination: Path::new(SCRIPT_DIR).join(unique_script_name(name)),
        })
    }

    /// Returns the descriptor bubblewrap reads.
    fn raw_fd(&self) -> libc::c_int {
        use std::os::fd::AsRawFd as _;

        self.file.as_raw_fd()
    }
}

/// Only Linux has both `memfd_create` and bubblewrap's anonymous data mounts.
#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
struct SealedScript(());

/// A skill script's private file where the shell has no sandbox.
///
/// Dropping the guard unlinks the file: a run that succeeded, failed, or was
/// cancelled all clean up the same way, and no Workspace writer ever sees the
/// path in a directory it controls.
#[cfg(unix)]
struct TemporaryScript {
    path: PathBuf,
}

#[cfg(unix)]
impl TemporaryScript {
    fn create(path: PathBuf, bytes: &[u8]) -> Result<Self, String> {
        use std::io::Write as _;
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(FILE_MODE)
            .open(&path)
            .map_err(|error| format!("cannot create a private script file: {error}"))?;
        file.write_all(bytes)
            .map_err(|error| format!("cannot write a private script file: {error}"))?;
        file.set_permissions(std::fs::Permissions::from_mode(SCRIPT_MODE))
            .map_err(|error| format!("cannot mark a private script file executable: {error}"))?;

        Ok(Self { path })
    }
}

#[cfg(unix)]
impl Drop for TemporaryScript {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Refuses a shell command the tool will not run.
///
/// The same limits apply whether the command is a Bot's or a skill script's.
fn check_shell_command(command: &str) -> Result<(), ActionResult> {
    if command.trim().is_empty() {
        return Err(ActionResult::failed("the command is empty"));
    }
    if command.len() > MAX_COMMAND_BYTES {
        return Err(ActionResult::failed("the command is too long"));
    }

    Ok(())
}

/// Quotes the absolute path and each argument for the runtime's POSIX shell.
#[cfg(unix)]
fn script_command(path: &str, arguments: &[String]) -> String {
    let mut command = single_quoted(path);
    for argument in arguments {
        command.push(' ');
        command.push_str(&single_quoted(argument));
    }
    command
}

/// Quotes one word for the POSIX shell a runtime starts.
#[cfg(not(windows))]
fn single_quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// Marks the shell whose process group is running until it is gone.
struct InFlight<'a> {
    slot: &'a AtomicU32,
    pid: u32,
}

impl<'a> InFlight<'a> {
    fn start(slot: &'a AtomicU32, pid: Option<u32>) -> Self {
        let pid = pid.unwrap_or(0);
        slot.store(pid, Ordering::SeqCst);
        Self { slot, pid }
    }

    /// Marks the shell finished and its process tree already cleaned by the
    /// caller, so dropping the guard kills nothing.
    fn disarm(&mut self) {
        let _ = self
            .slot
            .compare_exchange(self.pid, 0, Ordering::SeqCst, Ordering::SeqCst);
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        // Whoever takes the pid from the slot owns the cleanup: the running
        // task disarms after its own kill, a cancel takes the slot first, and
        // a future dropped mid-run lands here. A second taker sees the slot
        // empty and does nothing, so every path cleans once.
        if self
            .slot
            .compare_exchange(self.pid, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            kill_tree(Some(self.pid));
        }
    }
}

#[derive(Default)]
struct Bounded {
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    total: u64,
}

impl Bounded {
    fn full(&self) -> Vec<u8> {
        let mut bytes = self.head.clone();
        bytes.extend(self.tail.iter().copied());
        bytes
    }

    fn prefix(&self, length: usize) -> Vec<u8> {
        let length = length.min(self.total as usize).min(self.head.len());
        self.head[..length].to_vec()
    }

    fn suffix(&self, length: usize) -> Vec<u8> {
        let length = length.min(self.total as usize);
        if length == 0 {
            return Vec::new();
        }
        if length <= self.tail.len() {
            return self
                .tail
                .iter()
                .skip(self.tail.len() - length)
                .copied()
                .collect();
        }
        let from_head = length - self.tail.len();
        let mut bytes = self.head[self.head.len() - from_head..].to_vec();
        bytes.extend(self.tail.iter().copied());
        bytes
    }
}

fn render_shell_output(
    stdout: &Bounded,
    stderr: &Bounded,
    code: &str,
    timed_out: bool,
    drain_lost: bool,
) -> ToolOutput {
    let total = stdout.total.saturating_add(stderr.total);
    let mut text = String::new();
    if timed_out {
        text.push_str("the command ran past its time limit and was killed\n");
    }
    text.push_str(&format!("exit code: {code}\n"));
    if drain_lost {
        text.push_str("[the shell's output could not be drained]\n");
    }

    if total <= (HEAD_BYTES + TAIL_BYTES) as u64 {
        if stdout.total > 0 {
            text.push_str("stdout:\n");
            text.push_str(&String::from_utf8_lossy(&stdout.full()));
            text.push('\n');
        }
        if stderr.total > 0 {
            text.push_str("stderr:\n");
            text.push_str(&String::from_utf8_lossy(&stderr.full()));
            text.push('\n');
        }
        return ToolOutput {
            text,
            truncated: false,
            omitted_bytes: 0,
        };
    }

    // One shared budget: the first HEAD_BYTES of the output and then its
    // last TAIL_BYTES. The omitted count is the real number of bytes
    // between what is shown.
    let head_stdout = HEAD_BYTES.min(stdout.total as usize);
    let head_stderr = (HEAD_BYTES - head_stdout).min(stderr.total as usize);
    let tail_stderr = TAIL_BYTES.min(stderr.total as usize);
    let tail_stdout = (TAIL_BYTES - tail_stderr).min(stdout.total as usize);
    if head_stdout > 0 {
        text.push_str("stdout:\n");
        text.push_str(&String::from_utf8_lossy(&stdout.prefix(head_stdout)));
        text.push('\n');
    }
    if head_stderr > 0 {
        text.push_str("stderr:\n");
        text.push_str(&String::from_utf8_lossy(&stderr.prefix(head_stderr)));
        text.push('\n');
    }
    let omitted = total
        .saturating_sub(head_stdout as u64 + head_stderr as u64)
        .saturating_sub(tail_stdout as u64 + tail_stderr as u64);
    text.push_str(&format!("[... {omitted} bytes omitted ...]\n"));
    if tail_stdout > 0 {
        text.push_str("stdout tail:\n");
        text.push_str(&String::from_utf8_lossy(&stdout.suffix(tail_stdout)));
        text.push('\n');
    }
    if tail_stderr > 0 {
        text.push_str("stderr tail:\n");
        text.push_str(&String::from_utf8_lossy(&stderr.suffix(tail_stderr)));
        text.push('\n');
    }

    ToolOutput {
        text,
        truncated: true,
        omitted_bytes: omitted,
    }
}

async fn read_bounded(mut reader: impl tokio::io::AsyncRead + Unpin) -> std::io::Result<Bounded> {
    let mut bounded = Bounded::default();
    let mut buffer = [0_u8; 8 * 1024];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        bounded.total = bounded.total.saturating_add(read as u64);
        let mut rest = &buffer[..read];
        if bounded.head.len() < HEAD_BYTES {
            let room = HEAD_BYTES - bounded.head.len();
            let take = rest.len().min(room);
            bounded.head.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
        }
        for byte in rest {
            if bounded.tail.len() == TAIL_BYTES {
                bounded.tail.pop_front();
            }
            bounded.tail.push_back(*byte);
        }
    }

    Ok(bounded)
}

async fn drain(
    task: Option<tokio::task::JoinHandle<std::io::Result<Bounded>>>,
    grace: Duration,
) -> (Bounded, bool) {
    let Some(task) = task else {
        return (Bounded::default(), false);
    };
    let abort = task.abort_handle();
    match tokio::time::timeout(grace, task).await {
        Ok(Ok(Ok(bounded))) => (bounded, false),
        Ok(_) => (Bounded::default(), true),
        Err(_) => {
            abort.abort();
            (Bounded::default(), true)
        }
    }
}

#[cfg(unix)]
fn kill_group(pid: Option<u32>) {
    if let Some(pid) = pid {
        // The child was spawned as its own process group leader.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
}

#[cfg(windows)]
fn windows_shell(command: &str, root: &Path) -> Command {
    // Real Windows machines have Windows PowerShell 5.1 beside the system
    // directory. Use it with an absolute path so a Bot's PATH cannot shadow
    // the shell; fall back to cmd.exe on a minimal image.
    let powershell = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .map(|root| {
            root.join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe")
        });
    let mut process = if powershell.as_ref().is_some_and(|path| path.is_file()) {
        let mut process = Command::new(powershell.expect("checked above"));
        process
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
            .arg(command);
        process
    } else {
        let mut process = Command::new("cmd.exe");
        process.args(["/D", "/S", "/C"]).arg(command);
        process
    };
    process.current_dir(root);
    process
}

#[cfg(windows)]
fn kill_group(pid: Option<u32>) {
    if let Some(pid) = pid {
        // Windows has no process-group kill in the standard library. taskkill
        // /T walks the child tree and /F ends it, matching the Unix path's
        // intent for a timed-out or cancelled command.
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(all(not(unix), not(windows)))]
fn kill_group(_pid: Option<u32>) {}

/// Kills one shell and every process below it.
///
/// A fenced shell dies with its bubblewrap namespace and a shell's own group
/// with it, but an unsandboxed command can move a descendant to another process
/// group (a `setsid` daemon) or double-fork it out of reach of the group signal.
/// The descendants are recorded before the group goes, while their parent links
/// still exist, and killed after it; the recorded start time refuses a process
/// id the kernel reused in between.
fn kill_tree(pid: Option<u32>) {
    let Some(pid) = pid else {
        return;
    };
    #[cfg(target_os = "linux")]
    let descendants = process_descendants(pid);
    kill_group(Some(pid));
    #[cfg(target_os = "linux")]
    for (child, start_time) in descendants {
        if process_start_time(child) != Some(start_time) {
            continue;
        }
        // SAFETY: `child` names a live process with the recorded start time, so
        // it is the descendant the snapshot saw and not a reused process id.
        unsafe {
            libc::kill(child as i32, libc::SIGKILL);
        }
    }
}

/// Returns the live descendants of `root` and their start times.
///
/// A `/proc` snapshot is what lets an unsandboxed shell's whole tree be found:
/// the parent links name every process, including one in its own process group.
/// A machine without `/proc` records nothing and falls back to the group.
#[cfg(target_os = "linux")]
fn process_descendants(root: u32) -> Vec<(u32, u64)> {
    let mut parents: std::collections::HashMap<u32, (u32, u64)> = std::collections::HashMap::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if let Some(parent) = process_parent_and_start(pid) {
            parents.insert(pid, parent);
        }
    }
    let mut children: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for (pid, (parent, _)) in &parents {
        children.entry(*parent).or_default().push(*pid);
    }
    let mut descendants = Vec::new();
    let mut seen = std::collections::HashSet::from([root]);
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        let Some(kids) = children.get(&parent) else {
            continue;
        };
        for child in kids {
            if !seen.insert(*child) {
                continue;
            }
            if let Some((_, start_time)) = parents.get(child) {
                descendants.push((*child, *start_time));
            }
            frontier.push(*child);
        }
    }

    descendants
}

/// A process's parent and start time from one `/proc/<pid>/stat` snapshot.
///
/// The command name is parenthesized and may itself hold spaces or `)`, so the
/// fields are read after its last `)`.
#[cfg(target_os = "linux")]
fn process_parent_and_start(pid: u32) -> Option<(u32, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.get(stat.rfind(')')? + 1..)?;
    let mut fields = rest.split_whitespace();
    let _state = fields.next()?;
    let parent = fields.next()?.parse().ok()?;
    // `starttime` is the 22nd field of /proc/<pid>/stat; `state` and `ppid` are
    // the 3rd and 4th, so it is the 18th field after `ppid`.
    let start_time = fields.nth(17)?.parse().ok()?;

    Some((parent, start_time))
}

/// Returns a process's start time from `/proc`, or `None` when it is gone.
#[cfg(target_os = "linux")]
fn process_start_time(pid: u32) -> Option<u64> {
    process_parent_and_start(pid).map(|(_, start_time)| start_time)
}
