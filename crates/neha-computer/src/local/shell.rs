//! Shell and skill-script execution for the in-process Computer runtime.
//!
//! This module owns command and skill-script construction, sandbox process
//! setup, spawning, and the cancellation entry point. The process module owns
//! process lifetime, tree cleanup, and bounded output draining. The parent
//! module owns runtime assembly, access decisions, action dispatch, and file I/O.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[cfg(target_os = "linux")]
use std::io::{Seek as _, SeekFrom};
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd as _;

use tokio::process::Command;

use crate::action::ActionResult;
use crate::sandbox::resolver_mount_args;
#[cfg(windows)]
use crate::win32::JobObject;

#[cfg(unix)]
use super::FILE_MODE;
use super::fs::hidden_is_file;
#[cfg(all(unix, not(target_os = "macos")))]
use super::fs::scan_bot_folder;
#[cfg(windows)]
use super::process::ActiveShell;
use super::process::{InFlight, kill_tree};
use super::{LocalRuntime, MAX_WRITE_BYTES, Mode, RuntimeError};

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
/// The fixed sandbox directory one action's secret files are mounted in.
///
/// It is created after the sandbox's own `/tmp` tmpfs, so the files exist only
/// inside that sandbox and disappear with it.
#[cfg(target_os = "linux")]
const SECRET_DIR: &str = "/tmp/neha-secrets";
/// The name the anonymous file holding a skill script's bytes carries.
#[cfg(target_os = "linux")]
const SCRIPT_MEMFD_NAME: &std::ffi::CStr = c"neha-script";
/// The system directories a macOS shell searches for its commands.
///
/// A macOS app starts with a minimal `PATH`, and Homebrew installs its
/// programs under `/opt/homebrew` on Apple silicon and `/usr/local` on Intel.
/// Both prefixes and the system directories are searched, so a command finds
/// the same tools the User's own terminal does.
#[cfg(target_os = "macos")]
const SHELL_PATH: &str =
    "/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
/// The system directories a shell searches on the other Unix platforms.
#[cfg(all(not(windows), not(target_os = "macos")))]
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
        #[cfg(windows)]
        {
            self.cancel_windows_shell()
        }
        #[cfg(not(windows))]
        {
            let pid = self.in_flight.swap(0, Ordering::SeqCst);
            if pid == 0 {
                return false;
            }
            kill_tree(Some(pid));
            true
        }
    }

    /// Cancels the registered Windows shell without racing its publication.
    #[cfg(windows)]
    fn cancel_windows_shell(&self) -> bool {
        let active = {
            let mut jobs = self
                .in_flight_job
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let pid = self.in_flight.load(Ordering::SeqCst);
            if pid == 0 || !jobs.as_ref().is_some_and(|active| active.pid == pid) {
                return false;
            }
            jobs.as_ref()
                .expect("the matching shell is still registered")
                .canceled
                .store(true, Ordering::SeqCst);
            let active = jobs.take().expect("the matching shell is still registered");
            self.in_flight.store(0, Ordering::SeqCst);
            active
        };
        let _ = active.job.terminate();
        active.job.close();
        kill_tree(Some(active.pid));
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
            use windows_command::{
                MAX_WINDOWS_COMMAND_LINE_UTF16, ShellEnvironment, ShellProgram,
                WINDOWS_SCRIPT_WRAPPER, command_line_utf16_len, powershell_file_bytes,
                resolve_shell, script_arguments_file,
            };

            if !name.rsplit_once('.').is_some_and(|(stem, extension)| {
                !stem.is_empty() && extension.eq_ignore_ascii_case("ps1")
            }) {
                return ActionResult::failed("a Windows skill script must be a .ps1");
            }
            let environment = ShellEnvironment::from_process();
            let Some(shell) = resolve_shell(&environment, &|path| Path::new(path).is_file()) else {
                return ActionResult::failed("cannot find an absolute Windows shell executable");
            };
            if matches!(shell.program, ShellProgram::Cmd) {
                return ActionResult::failed("a skill script needs PowerShell");
            }

            let script = match TemporaryScript::create(name, content.as_bytes()) {
                Ok(script) => script,
                Err(message) => return ActionResult::failed(message),
            };
            let Some(path) = script.path().to_str() else {
                return ActionResult::failed("the private script path is not valid UTF-8");
            };
            let arguments_file = match TemporaryScript::create(
                "neha-script-arguments.txt",
                &script_arguments_file(arguments),
            ) {
                Ok(arguments) => arguments,
                Err(message) => return ActionResult::failed(message),
            };
            let Some(arguments_path) = arguments_file.path().to_str() else {
                return ActionResult::failed("the private script argument path is not valid UTF-8");
            };
            let wrapper = match TemporaryScript::create(
                "neha-script-wrapper.ps1",
                &powershell_file_bytes(WINDOWS_SCRIPT_WRAPPER),
            ) {
                Ok(wrapper) => wrapper,
                Err(message) => return ActionResult::failed(message),
            };
            let Some(wrapper_path) = wrapper.path().to_str() else {
                return ActionResult::failed("the private script wrapper path is not valid UTF-8");
            };
            let argv = vec![
                "-NoLogo".to_owned(),
                "-NoProfile".to_owned(),
                "-NonInteractive".to_owned(),
                "-ExecutionPolicy".to_owned(),
                "Bypass".to_owned(),
                "-File".to_owned(),
                wrapper_path.to_owned(),
            ];
            if command_line_utf16_len(&shell.path, &argv) > MAX_WINDOWS_COMMAND_LINE_UTF16 {
                return ActionResult::failed("the script wrapper command line is too long");
            }
            let secret_entries = self
                .secret_files
                .lock()
                .map(|files| files.clone())
                .unwrap_or_default();
            let secrets = match host_secret_files(&secret_entries) {
                Ok(secrets) => secrets,
                Err(message) => return ActionResult::failed(message),
            };
            let mut command = Command::new(&shell.path);
            command
                .current_dir(self.base())
                .args([
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ])
                .arg(wrapper.path());
            let mut command = self.configure_shell_command_with_env(
                command,
                &[
                    ("NEHA_SCRIPT_PATH".to_owned(), path.to_owned()),
                    ("NEHA_SCRIPT_ARGS".to_owned(), arguments_path.to_owned()),
                ],
            );
            command.envs(secrets.env.iter().cloned());
            let process = PreparedShell {
                command,
                _secret_files: secrets,
                _temporary_files: vec![script, arguments_file, wrapper],
                #[cfg(windows)]
                sandboxed: !self.full_access,
            };
            // The guards unlink all staged files when this future ends,
            // including when a channel drop cancels it.
            self.run_shell(process, || {}).await
        }
        #[cfg(all(not(unix), not(windows)))]
        {
            ActionResult::failed("a skill script cannot run on this platform yet")
        }
        #[cfg(unix)]
        {
            #[cfg(target_os = "macos")]
            if matches!(self.mode, Mode::Machine { .. }) && !self.full_access {
                return self.run_piped_script(content, arguments).await;
            }
            #[cfg(target_os = "linux")]
            if self.hosted.is_some()
                || (matches!(self.mode, Mode::Machine { .. }) && !self.full_access)
            {
                return self.run_sandboxed_script(name, content, arguments).await;
            }
            self.run_private_script(name, content, arguments).await
        }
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

    /// Give the interpreter a read-only pipe. No grant over a temporary
    /// directory can name or replace the bytes, even before the child starts.
    #[cfg(any(target_os = "macos", all(test, unix)))]
    async fn run_piped_script(&self, content: &str, arguments: &[String]) -> ActionResult {
        use tokio::io::AsyncWriteExt as _;

        let interpreter = content
            .strip_prefix("#!")
            .map_or("/bin/sh", |rest| rest.lines().next().unwrap_or(""));
        let mut words = interpreter.split_ascii_whitespace();
        let Some(program) = words.next().filter(|path| Path::new(path).is_absolute()) else {
            return ActionResult::failed("a script must name an absolute interpreter");
        };
        let mut argv: Vec<_> = words.map(str::to_owned).collect();
        argv.push("/dev/fd/3".into());
        argv.extend_from_slice(arguments);
        let command = format!(
            "exec 3<&0 </dev/null; exec {}",
            script_command(program, &argv)
        );
        if let Err(result) = check_shell_command(&command) {
            return result;
        }
        let mut shell = match self.shell_command(&command) {
            Ok(shell) => shell,
            Err(result) => return result,
        };
        let (reader, mut writer) = match tokio::net::unix::pipe::pipe()
            .and_then(|(writer, reader)| Ok((reader.into_blocking_fd()?, writer)))
        {
            Ok(pipe) => pipe,
            Err(error) => {
                return ActionResult::failed(format!("cannot open a private script pipe: {error}"));
            }
        };
        shell.command.stdin(reader);
        let bytes = content.as_bytes().to_vec();
        // The bytes may exceed the pipe buffer. The action owns the feeder
        // and aborts it on cancellation, even if a child kept the pipe open.
        let mut feeder = tokio::task::JoinSet::new();
        feeder.spawn(async move { writer.write_all(&bytes).await });
        self.run_shell(shell, || {}).await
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
    fn shell_command(&self, command: &str) -> Result<PreparedShell, ActionResult> {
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
    ) -> Result<PreparedShell, ActionResult> {
        #[cfg(windows)]
        let mut temporary_script = None;
        // The action's file credentials, written once where its shell can read
        // them: a private directory bound into a bubblewrap sandbox, the
        // fence's own scratch directory, or a host directory.
        let secret_entries = self
            .secret_files
            .lock()
            .map(|files| files.clone())
            .unwrap_or_default();
        let mut secrets: Option<SecretFiles> = None;
        let process = if let Some(bwrap) = &self.hosted {
            let mut arguments = hosted_sandbox_args(
                bwrap,
                &self.root,
                self.cwd.as_deref(),
                self.cli_dir.as_deref(),
                &self.system_hidden,
            )
            .map_err(ActionResult::failed)?;
            mount_script(&mut arguments, script);
            #[cfg(target_os = "linux")]
            let (secret, _secret_mount) =
                bubblewrap_secret_files(&secret_entries, &mut arguments, &[])
                    .map_err(ActionResult::failed)?;
            #[cfg(not(target_os = "linux"))]
            let secret = sandbox_secret_files(&secret_entries).map_err(ActionResult::failed)?;
            secrets = Some(secret);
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
            {
                let script_fd = script.map(SealedScript::raw_fd);
                if script_fd.is_some() || _secret_mount.is_some() {
                    // SAFETY: the closure runs in the child between `fork` and
                    // `exec`, where only async-signal-safe calls are allowed;
                    // `install_script_fd` and `inherit_secret_dir` only move
                    // this child's descriptors and allocate nothing. The sealed
                    // file and the secret directory are still open in the
                    // parent, so the descriptors are valid when the child
                    // forks.
                    unsafe {
                        process.pre_exec(move || {
                            if let Some(script_fd) = script_fd {
                                install_script_fd(script_fd)?;
                            }
                            if let Some((source, target)) = _secret_mount {
                                inherit_secret_dir(source, target)?;
                            }
                            Ok(())
                        });
                    }
                }
            }
            process.arg("/usr/bin/sh").arg("-c").arg(command);
            process
        } else {
            match &self.mode {
                Mode::Managed => {
                    #[cfg(windows)]
                    {
                        let (process, script) = windows_shell(command, self.base())?;
                        temporary_script = script;
                        process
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
                    #[cfg(windows)]
                    {
                        let (process, script) = windows_shell(command, self.base())?;
                        temporary_script = script;
                        process
                    }
                    #[cfg(not(windows))]
                    full_access_shell_command(command, self.base())
                }
                #[cfg(windows)]
                Mode::Machine { .. } => {
                    let (process, script) = windows_shell(command, self.base())?;
                    temporary_script = script;
                    process
                }
                #[cfg(target_os = "macos")]
                Mode::Machine { folder, .. } => {
                    let (mut process, fence) = super::seatbelt::shell(self, folder, command)
                        .map_err(|error| {
                            ActionResult::failed(format!(
                                "cannot start a fenced macOS shell: {error}"
                            ))
                        })?;
                    // The fence allows reads in its scratch directory alone,
                    // so the secret files live there and the fence removes
                    // them with the shell.
                    let secret = SecretFiles::in_directory(fence.temporary.path(), &secret_entries)
                        .map_err(ActionResult::failed)?;
                    process = self.configure_shell_command(process);
                    process.env("TMPDIR", fence.temporary.path());
                    process.envs(secret.env.iter().cloned());
                    return Ok(PreparedShell {
                        command: process,
                        _secret_files: secret,
                        _seatbelt: Some(fence),
                    });
                }
                #[cfg(not(any(windows, target_os = "macos")))]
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
                    let (write_roots, read_roots, grant_fds): MountedRoots = {
                        use std::os::fd::AsRawFd as _;

                        // A write root the scan refuses is not mounted writable
                        // for the shell: a hard link or symlink in it could
                        // otherwise change a file outside the root. Only the
                        // owner's standing grants and the run's own directory
                        // are shell mounts; a one-off answer for one write
                        // action serves that action's file tool alone. The
                        // accepted roots are deduped here, after the scan: an
                        // outer root the scan refuses must not take a clean
                        // inner root down with it.
                        let mut mounted: Vec<&(PathBuf, std::fs::File)> = self
                            .write_roots
                            .iter()
                            .filter(|(root, _)| {
                                self.standing_write_roots
                                    .iter()
                                    .any(|standing| standing == root)
                                    || self.cwd.as_deref() == Some(root.as_path())
                            })
                            .filter(|(root, file)| scan_bot_folder(file, root).is_ok())
                            .collect();
                        mounted.sort_by(|(left, _), (right, _)| left.cmp(right));
                        mounted.dedup_by(|inner, outer| inner.0.starts_with(&outer.0));
                        let mut write_roots = Vec::new();
                        let mut read_roots = Vec::new();
                        let mut grant_fds = Vec::new();
                        for (root, file) in mounted {
                            let fd = file.as_raw_fd();
                            grant_fds.push(fd);
                            write_roots.push((
                                OsString::from(format!("/proc/self/fd/{fd}")),
                                root.clone(),
                            ));
                        }
                        // A standing read-only grant is mounted read-only: the
                        // shell can list and read the folder, and cannot change
                        // it. A one-off read root serves the file tools alone.
                        for (root, file) in self.read_roots.iter().filter(|(root, _)| {
                            self.standing_read_roots
                                .iter()
                                .any(|standing| standing == root)
                        }) {
                            let fd = file.as_raw_fd();
                            grant_fds.push(fd);
                            read_roots.push((
                                OsString::from(format!("/proc/self/fd/{fd}")),
                                root.clone(),
                            ));
                        }
                        (write_roots, read_roots, grant_fds)
                    };
                    #[cfg(not(unix))]
                    let (write_roots, read_roots, grant_fds): MountedRoots =
                        (Vec::new(), Vec::new(), Vec::new());
                    #[cfg(windows)]
                    let _ = (&grant_fds, &read_roots);
                    let mut arguments = sandbox_args(&GrantedSandbox {
                        source: &source,
                        folder: &self.root,
                        cwd: self.base(),
                        system_hidden: &self.system_hidden,
                        denied: &self.denied,
                        protected: self.isolation.protected(),
                        toolchain: self.isolation.toolchain(),
                        write_roots: &write_roots,
                        read_roots: &read_roots,
                        cli_dir: self.cli_dir.as_deref(),
                    })
                    .map_err(ActionResult::failed)?;
                    mount_script(&mut arguments, script);
                    #[cfg(target_os = "linux")]
                    let (secret, _secret_mount) = {
                        let mut used = grant_fds.clone();
                        used.push(folder.as_raw_fd());
                        if let Some(script) = script {
                            used.push(script.raw_fd());
                        }
                        bubblewrap_secret_files(&secret_entries, &mut arguments, &used)
                            .map_err(ActionResult::failed)?
                    };
                    #[cfg(not(target_os = "linux"))]
                    let secret =
                        sandbox_secret_files(&secret_entries).map_err(ActionResult::failed)?;
                    secrets = Some(secret);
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
                                // Defense in depth: every descriptor the
                                // daemon opens is close-on-exec, but one that
                                // another request inherited must not reach the
                                // sandbox either. Mark the whole range
                                // close-on-exec first; the descriptors bwrap
                                // is meant to read have their flag cleared
                                // below. A kernel without close_range leaves
                                // the parent's own flags in effect.
                                #[cfg(target_os = "linux")]
                                {
                                    // The raw system call avoids a new glibc
                                    // symbol requirement on an older machine;
                                    // a kernel without it returns `ENOSYS`,
                                    // and the parent's close-on-exec flags
                                    // still keep other descriptors out.
                                    let _ = libc::syscall(
                                        libc::SYS_close_range,
                                        libc::c_long::from(3_i32),
                                        libc::c_long::from(u32::MAX),
                                        libc::c_long::from(
                                            libc::CLOSE_RANGE_CLOEXEC as libc::c_int,
                                        ),
                                    );
                                }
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
                                #[cfg(target_os = "linux")]
                                if let Some((source, target)) = _secret_mount {
                                    inherit_secret_dir(source, target)?;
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
        let secrets = match secrets {
            Some(secrets) => secrets,
            None => host_secret_files(&secret_entries).map_err(ActionResult::failed)?,
        };
        let mut process = self.configure_shell_command(process);
        process.envs(secrets.env.iter().cloned());
        Ok(PreparedShell {
            command: process,
            _secret_files: secrets,
            #[cfg(target_os = "macos")]
            _seatbelt: None,
            #[cfg(windows)]
            _temporary_files: temporary_script.into_iter().collect(),
            #[cfg(windows)]
            sandboxed: !self.full_access,
        })
    }

    /// Applies the common working environment, stdio, and drop behaviour.
    fn configure_shell_command(&self, process: Command) -> Command {
        self.configure_shell_command_with_env(process, &[])
    }

    /// Applies the common configuration and invocation-specific environment.
    fn configure_shell_command_with_env(
        &self,
        mut process: Command,
        extra_env: &[(String, String)],
    ) -> Command {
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
                Mode::Machine { .. } => {
                    #[cfg(windows)]
                    {
                        std::env::temp_dir()
                    }
                    #[cfg(not(windows))]
                    {
                        PathBuf::from(SANDBOX_TMPDIR)
                    }
                }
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
            .envs(extra_env.iter().cloned())
            .kill_on_drop(true);
        process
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
    async fn run_shell(&self, shell: PreparedShell, release: impl FnOnce()) -> ActionResult {
        let _shell_guard = self.shell_lock.lock().await;
        #[cfg(windows)]
        let sandboxed = shell.sandboxed;
        let mut process = shell.command;
        let _secret_files = shell._secret_files;
        #[cfg(windows)]
        let _temporary_files = shell._temporary_files;
        #[cfg(unix)]
        process.process_group(0);
        #[cfg(windows)]
        if sandboxed {
            // A private script lives in the system temporary directory, where
            // its inherited ACL grants the machine user alone; the
            // read-restricted token needs one read ACE for the Workspace's
            // capability SID before it can open the file.
            for file in &_temporary_files {
                if let Err(error) = super::windows_sandbox::grant_read_file(&self.root, file.path())
                {
                    return ActionResult::failed(format!(
                        "cannot let the fenced shell read its private script: {error}"
                    ));
                }
            }
            // The secret files live in the same temporary directory and need
            // the same read entry for the restricted token.
            for file in _secret_files.files() {
                if let Err(error) = super::windows_sandbox::grant_read_file(&self.root, file.path())
                {
                    return ActionResult::failed(format!(
                        "cannot let the fenced shell read its secret file: {error}"
                    ));
                }
            }
            release();
            return self.run_windows_sandbox_shell(process).await;
        }
        #[cfg(windows)]
        process.creation_flags(CREATE_SUSPENDED | CREATE_NEW_PROCESS_GROUP);
        #[cfg(windows)]
        let job = match JobObject::create() {
            Some(job) => job,
            None => {
                return ActionResult::failed(
                    "cannot start a shell: Windows could not create its process job",
                );
            }
        };
        let spawned = process.spawn();
        release();
        let child = match spawned {
            Ok(child) => child,
            Err(error) => return ActionResult::failed(super::process::spawn_error(&error)),
        };
        #[cfg(windows)]
        {
            let mut child = child;
            let Some(pid) = child.id() else {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return ActionResult::failed(
                    "cannot start a shell: Windows did not return a process id",
                );
            };
            let assigned = child.raw_handle().is_some_and(|handle| {
                // SAFETY: `raw_handle` is the live child process handle and the
                // child has not been reaped.
                unsafe { job.assign(handle) }
            });
            if !assigned {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return ActionResult::failed(
                    "cannot start a shell: Windows could not put it under its process job",
                );
            }

            // Spawn and assign are separate Win32 calls. The child is
            // suspended, so it cannot start descendants before assignment, but
            // a daemon that dies in this tiny spawn→assign window can still
            // leave the suspended child behind; the existing API cannot make
            // the two steps atomic. After assignment, closing the job is the
            // lifetime guarantee.
            let active = ActiveShell::new(pid, job);
            // Publish the pid, job, and cancellation flag before resume so a
            // cancellation that arrives before the first instruction still
            // owns this exact child.
            let mut in_flight = InFlight::start(&self.in_flight, active, &self.in_flight_job);
            if !JobObject::resume_suspended_child(pid) {
                let canceled = in_flight.finish();
                let _ = child.start_kill();
                let _ = child.wait().await;
                return ActionResult::failed(if canceled {
                    "the command was cancelled"
                } else {
                    "cannot start a shell: Windows could not resume its process job child"
                });
            }
            super::process::run(child, in_flight, self.timeout).await
        }
        #[cfg(not(windows))]
        {
            let in_flight = InFlight::start(&self.in_flight, child.id());
            super::process::run(child, in_flight, self.timeout).await
        }
    }

    /// Starts one Managed Windows command under the restricted-token fence.
    #[cfg(windows)]
    async fn run_windows_sandbox_shell(&self, process: Command) -> ActionResult {
        let mut process = process;
        let _temporary = match tempfile::Builder::new().prefix("neha-shell-").tempdir() {
            Ok(temporary) => temporary,
            Err(error) => {
                return ActionResult::failed(format!("cannot start a fenced shell: {error}"));
            }
        };
        let temporary = _temporary.path().to_path_buf();
        process.env("TMP", &temporary).env("TEMP", &temporary);
        let root = self.root.clone();
        let system_hidden = self.system_hidden.clone();
        // The token carries a capability SID per read-only grant the owner
        // still holds, so a revoked grant's SID never reaches a new token.
        let read_grants = self.standing_read_roots.clone();
        let mut extra = Vec::new();
        for (path, file) in &self.write_roots {
            if self
                .denied
                .iter()
                .any(|denied| super::fs::path_within(denied, path))
            {
                return ActionResult::failed(format!(
                    "the shell write root contains a denied path: {}",
                    path.display()
                ));
            }
            let file = match file.try_clone() {
                Ok(file) => file,
                Err(error) => {
                    return ActionResult::failed(format!(
                        "cannot open a fenced write root: {error}"
                    ));
                }
            };
            extra.push(super::windows_sandbox::ExtraRoot {
                path: path.clone(),
                file,
                standing: self.standing_write_roots.contains(path),
            });
        }
        // Commands sharing an external directory must finish restoring a one-off
        // label before the next command reads that directory's descriptor.
        static EXTERNAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let lease = if extra.is_empty() {
            None
        } else {
            Some(EXTERNAL.lock().await)
        };
        // Tuple fields drop in order, including when the future is cancelled
        // during initialization: restore the descriptor before releasing the lease.
        let fenced = match tokio::task::spawn_blocking(move || {
            super::windows_sandbox::WindowsSandbox::new(
                &root,
                &temporary,
                extra,
                &system_hidden,
                &read_grants,
            )
            .map(|sandbox| (sandbox, lease))
        })
        .await
        {
            Ok(Ok(sandbox)) => sandbox,
            Ok(Err(error)) => {
                return ActionResult::failed(format!("cannot start a fenced shell: {error}"));
            }
            Err(error) => {
                return ActionResult::failed(format!("cannot start a fenced shell: {error}"));
            }
        };
        let mut prepared = match fenced.0.spawn(&process) {
            Ok(prepared) => prepared,
            Err(error) => {
                return ActionResult::failed(format!("cannot start a fenced shell: {error}"));
            }
        };
        let active = ActiveShell::new(prepared.pid(), prepared.job());
        // The pid, Job, and cancellation flag are visible before resume, so a
        // cancellation in the suspended window still owns this exact child.
        let mut in_flight = InFlight::start(&self.in_flight, active, &self.in_flight_job);
        if let Err(error) = prepared.resume() {
            let canceled = in_flight.finish();
            drop(prepared);
            return ActionResult::failed(if canceled {
                "the command was cancelled".to_owned()
            } else {
                format!("cannot start a fenced shell: {error}")
            });
        }
        let running = prepared.into_running();
        super::process::run_running(running, in_flight, self.timeout).await
    }
}

/// A built shell command and the private file, if any, that must outlive it.
struct PreparedShell {
    command: Command,
    /// The private files this command's `secret_files` entries name.
    ///
    /// Dropping the guard removes the files, so a shell that finished, failed
    /// to start, or was cancelled all clean up the same way.
    _secret_files: SecretFiles,
    #[cfg(target_os = "macos")]
    _seatbelt: Option<super::seatbelt::Fence>,
    #[cfg(windows)]
    _temporary_files: Vec<TemporaryScript>,
    #[cfg(windows)]
    sandboxed: bool,
}

/// The private files one action's `secret_files` are delivered in.
///
/// Each pair is written to its own file, readable only by its owner
/// ([`FILE_MODE`]), and the shell sees `VAR=<path>`. The guard owns whatever
/// removes them: a private directory it created, a Seatbelt fence's scratch
/// directory, or the Windows files that unlink themselves.
#[derive(Default)]
struct SecretFiles {
    /// Environment entries naming the files, as the shell must see them.
    env: Vec<(String, String)>,
    /// The private directory this guard created, when it created one.
    ///
    /// A Seatbelt shell writes into the fence's own scratch directory, whose
    /// guard removes it; that shell's files leave this empty.
    #[cfg(unix)]
    directory: Option<tempfile::TempDir>,
    /// The directory descriptor bubblewrap binds into the sandbox.
    ///
    /// The sandbox's `/tmp` is its own tmpfs by the time the bind runs, so a
    /// host path under `/tmp` no longer resolves there; the descriptor does.
    #[cfg(target_os = "linux")]
    descriptor: Option<std::fs::File>,
    /// The Windows files, which unlink themselves when the guard drops.
    #[cfg(windows)]
    files: Vec<TemporaryScript>,
}

/// The name one delivered file carries in its private directory.
///
/// The environment variable carries the only name a command needs, so the file
/// name stays fixed and no Vault entry can steer a path.
fn secret_file_name(index: usize) -> String {
    format!("secret-{index}")
}

/// Writes each entry to its own private file under a new `0700` directory.
#[cfg(unix)]
impl SecretFiles {
    fn host(entries: &[(String, String)]) -> Result<Self, String> {
        use std::os::unix::fs::PermissionsExt as _;

        if entries.is_empty() {
            return Ok(Self::default());
        }
        let directory = tempfile::Builder::new()
            .prefix("neha-secrets-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .map_err(|error| format!("cannot create the secret file directory: {error}"))?;
        let env = write_secret_files(directory.path(), entries)?;
        Ok(Self {
            env,
            directory: Some(directory),
            ..Self::default()
        })
    }

    /// Writes each entry into a directory the shell's own fence provides.
    ///
    /// The macOS fence allows reads only in its scratch directory, so a file
    /// there needs no further mount and the fence removes it.
    #[cfg(target_os = "macos")]
    fn in_directory(directory: &Path, entries: &[(String, String)]) -> Result<Self, String> {
        Ok(Self {
            env: write_secret_files(directory, entries)?,
            ..Self::default()
        })
    }

    /// Writes each entry under a private host directory and names the sandbox
    /// path bubblewrap mounts it at.
    #[cfg(target_os = "linux")]
    fn sandboxed(entries: &[(String, String)]) -> Result<Self, String> {
        let mut files = Self::host(entries)?;
        let Some(directory) = &files.directory else {
            return Ok(files);
        };
        // Open the directory now: a rename cannot move the bytes the
        // descriptor names between this action's build and its spawn.
        let mut descriptor = std::fs::File::open(directory.path())
            .map_err(|error| format!("cannot open the secret file directory: {error}"))?;
        // The child moves fixed one-digit numbers to its own mounts before
        // this bind runs, so a source descriptor that already used one would
        // be closed first. A duplicate is a fresh number.
        while matches!(descriptor.as_raw_fd(), MOUNT_FD | SCRIPT_FD) {
            descriptor = descriptor
                .try_clone()
                .map_err(|error| format!("cannot duplicate the secret file descriptor: {error}"))?;
        }
        for (index, entry) in files.env.iter_mut().enumerate() {
            entry.1 = format!("{SECRET_DIR}/{}", secret_file_name(index));
        }
        files.descriptor = Some(descriptor);
        Ok(files)
    }

    /// The descriptor a bubblewrap shell binds, when it has one.
    #[cfg(target_os = "linux")]
    fn descriptor(&self) -> Option<libc::c_int> {
        self.descriptor
            .as_ref()
            .map(|descriptor| descriptor.as_raw_fd())
    }
}

/// Writes each entry to its own file under `directory` and returns the
/// environment entries naming them.
#[cfg(unix)]
fn write_secret_files(
    directory: &Path,
    entries: &[(String, String)],
) -> Result<Vec<(String, String)>, String> {
    let mut env = Vec::with_capacity(entries.len());
    for (index, (variable, contents)) in entries.iter().enumerate() {
        let path = directory.join(secret_file_name(index));
        write_secret_file(&path, contents)?;
        let path = path
            .to_str()
            .ok_or_else(|| "the secret file path is not valid UTF-8".to_owned())?;
        env.push((variable.clone(), path.to_owned()));
    }
    Ok(env)
}

#[cfg(unix)]
fn write_secret_file(path: &Path, contents: &str) -> Result<(), String> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(path)
        .map_err(|error| format!("cannot create a secret file: {error}"))?;
    file.write_all(contents.as_bytes())
        .map_err(|error| format!("cannot write a secret file: {error}"))?;
    Ok(())
}

/// Writes each entry to a private file in the Windows temporary directory.
#[cfg(windows)]
impl SecretFiles {
    fn windows(entries: &[(String, String)]) -> Result<Self, String> {
        let mut files = Vec::with_capacity(entries.len());
        let mut env = Vec::with_capacity(entries.len());
        for (index, (variable, contents)) in entries.iter().enumerate() {
            let file = TemporaryScript::create(&secret_file_name(index), contents.as_bytes())?;
            let Some(path) = file.path().to_str() else {
                return Err("the secret file path is not valid UTF-8".to_owned());
            };
            env.push((variable.clone(), path.to_owned()));
            files.push(file);
        }
        Ok(Self { env, files })
    }

    /// The files a fenced shell needs a read access-control entry for.
    fn files(&self) -> &[TemporaryScript] {
        &self.files
    }
}

/// Writes the entries where a shell without a sandbox reads them.
#[cfg(unix)]
fn host_secret_files(entries: &[(String, String)]) -> Result<SecretFiles, String> {
    SecretFiles::host(entries)
}

/// Writes the entries where a shell without a sandbox reads them.
#[cfg(windows)]
fn host_secret_files(entries: &[(String, String)]) -> Result<SecretFiles, String> {
    SecretFiles::windows(entries)
}

/// Writes the entries where a bubblewrap shell reads them.
///
/// Only Linux builds a bubblewrap fence; another platform keeps the values as
/// host paths because its hosted branch never runs.
#[cfg(all(unix, not(target_os = "linux")))]
fn sandbox_secret_files(entries: &[(String, String)]) -> Result<SecretFiles, String> {
    SecretFiles::host(entries)
}

/// Writes the entries where a bubblewrap shell reads them.
#[cfg(windows)]
fn sandbox_secret_files(entries: &[(String, String)]) -> Result<SecretFiles, String> {
    SecretFiles::windows(entries)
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
#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn probe_bwrap(bwrap: &Path, folder: &Path, hidden: &[PathBuf]) -> Result<(), String> {
    check_bwrap_version(bwrap)?;
    let arguments = sandbox_args(&GrantedSandbox {
        source: folder.as_os_str(),
        folder,
        cwd: folder,
        system_hidden: hidden,
        denied: &[],
        protected: &[],
        toolchain: &[],
        write_roots: &[],
        read_roots: &[],
        cli_dir: None,
    })?;
    let output = std::process::Command::new(bwrap)
        .args(arguments)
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

/// Resolves an absolute PowerShell executable for the Windows fence probe.
#[cfg(windows)]
pub(super) fn resolve_probe_shell() -> Option<String> {
    let environment = windows_command::ShellEnvironment::from_process();
    windows_command::resolve_shell(&environment, &|path| Path::new(path).is_file())
        .filter(|resolved| resolved.program != windows_command::ShellProgram::Cmd)
        .map(|resolved| resolved.path)
}

/// Starts one empty Hosted sandbox, so a Space never promises a Hosted
/// Computer on a machine where bubblewrap cannot mount the minimal rootfs.
///
/// `workspace` must exist: it is bound into the sandbox as `/workspace`, and
/// the probe fails the way a real action would if the path cannot be mounted.
pub fn probe_hosted(bwrap: &Path, workspace: &Path) -> Result<(), RuntimeError> {
    check_bwrap_version(bwrap).map_err(RuntimeError::NoSandbox)?;
    let output = std::process::Command::new(bwrap)
        .args(
            hosted_sandbox_args(bwrap, workspace, None, None, &[])
                .map_err(RuntimeError::NoSandbox)?,
        )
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

/// The host directories a granted shell's sandbox mounts read-only.
///
/// These are the roots a granted machine's file tools already read, so a shell
/// and a file tool see the same system. `/run` is never mounted: it carries the
/// session bus, the Docker socket, and the user's runtime sockets.
const SYSTEM_READ_ROOTS: [&str; 8] = [
    "/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/opt", "/nix",
];

/// The pieces a granted shell's minimal root file system mounts.
pub(super) struct GrantedSandbox<'a> {
    /// The runtime's opened Bot folder, bound read-write at `folder`.
    pub source: &'a OsStr,
    /// The Bot's own folder, writable.
    pub folder: &'a Path,
    /// The run's working directory, which must exist in the sandbox.
    pub cwd: &'a Path,
    /// The Computer's own configuration roots.
    pub system_hidden: &'a [PathBuf],
    /// Credential files the daemon keeps out of the sandbox.
    pub denied: &'a [PathBuf],
    /// User-sensitive stores the machine refuses even inside a grant.
    pub protected: &'a [PathBuf],
    /// Pure toolchain roots, mounted read-only.
    pub toolchain: &'a [PathBuf],
    /// Owner grants and the run's directory, bound read-write by descriptor.
    pub write_roots: &'a [(OsString, PathBuf)],
    /// Read-only grants, bound read-only by descriptor.
    pub read_roots: &'a [(OsString, PathBuf)],
    /// The directory holding this build's CLI, mounted read-only.
    pub cli_dir: Option<&'a Path>,
}

/// Builds bubblewrap arguments from string literals.
fn os_arguments<const N: usize>(arguments: [&'static str; N]) -> Vec<OsString> {
    arguments.into_iter().map(OsString::from).collect()
}

/// The bubblewrap arguments that fence one granted shell.
///
/// The sandbox starts from an empty root rather than the machine: only the
/// host's system directories are mounted, read-only, and only what the action
/// needs is added — the Bot's folder, the owner's grants, the run's directory,
/// and the pure toolchain roots. The machine's home, its runtime sockets, and
/// its `/run` never enter the sandbox, so a command cannot read `~/.ssh`, talk
/// to the session bus or the Docker socket, or see another Workspace. The
/// sandbox's `/dev` is its own, `/tmp` is fresh, the PID namespace is private,
/// and the sandbox dies with its daemon.
///
/// The hidden roots are replaced after the writable mounts — an empty tmpfs
/// for a directory, `/dev/null` for a single credential file — so a protected
/// path inside a grant stays covered. The resolver configuration is the one
/// host file bound by itself, and `/run` is never mounted. The network is not
/// unshared: a real Computer uses its machine's network as before.
///
/// # Errors
///
/// Returns a sentence when the resolver layout cannot be shown to the sandbox,
/// which refuses the shell instead of running it half-fenced.
pub(super) fn sandbox_args(policy: &GrantedSandbox<'_>) -> Result<Vec<OsString>, String> {
    let mut arguments: Vec<OsString> = Vec::new();
    let mut system_mounts = Vec::new();
    // The roots this sandbox actually mounts. An overlay below one of them is
    // the only overlay that has anything to hide: a path outside every mount
    // does not exist in the sandbox, and creating a tmpfs for it would make
    // `/home/<user>/.ssh` appear merely because the machine lists it.
    let mut mounted: Vec<&Path> = Vec::new();
    for directory in SYSTEM_READ_ROOTS {
        let path = Path::new(directory);
        if !path.is_dir() {
            continue;
        }
        arguments.extend(os_arguments(["--ro-bind", directory, directory]));
        system_mounts.push(path.to_path_buf());
        mounted.push(path);
    }
    // The resolver helper must refuse a target inside any directory this
    // sandbox hides, so it receives the complete hidden set — the Computer's
    // configuration roots, denied credential files, and protected stores — not
    // only `system_hidden`.
    let mut hidden: Vec<&Path> = Vec::new();
    for root in policy
        .system_hidden
        .iter()
        .chain(policy.denied)
        .chain(policy.protected)
    {
        if !hidden.contains(&root.as_path()) {
            hidden.push(root.as_path());
        }
    }
    let hidden_paths: Vec<PathBuf> = hidden.iter().map(|root| root.to_path_buf()).collect();
    // A resolver configuration that names a file outside those mounts — the
    // systemd-resolved, NetworkManager, or NixOS layout — is bound as that one
    // file. The whole `/run` is never mounted.
    arguments.extend(
        resolver_mount_args(&hidden_paths, &system_mounts)
            .map_err(|error| format!("the sandbox cannot see the host's resolver: {error}"))?,
    );
    // The CLI and the toolchain are mounted by their host paths, before the
    // fresh `/tmp` replaces the host's: a host under `/tmp` (a test, or a
    // development build) would otherwise bind from a path the sandbox has
    // already replaced.
    if let Some(cli_dir) = policy.cli_dir
        && cli_dir.is_dir()
    {
        arguments.push(OsString::from("--ro-bind"));
        arguments.push(cli_dir.as_os_str().to_owned());
        arguments.push(cli_dir.as_os_str().to_owned());
        mounted.push(cli_dir);
    }
    for root in policy.toolchain {
        if !root.is_dir() {
            continue;
        }
        arguments.push(OsString::from("--ro-bind"));
        arguments.push(root.as_os_str().to_owned());
        arguments.push(root.as_os_str().to_owned());
        mounted.push(root);
    }
    arguments.extend(os_arguments([
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/tmp",
        "--tmpfs",
        "/dev/shm",
        "--unshare-pid",
        // System V shared memory and POSIX message queues are a second
        // channel beside the filesystem; a private IPC namespace keeps them
        // out of the machine's.
        "--unshare-ipc",
        // A fresh session drops the controlling terminal, so a command cannot
        // reach the daemon's terminal through `/dev/tty` even though it runs
        // on the same machine.
        "--new-session",
        "--die-with-parent",
    ]));
    for (source, target) in policy.read_roots {
        arguments.push(OsString::from("--ro-bind"));
        arguments.push(source.clone());
        arguments.push(target.as_os_str().to_owned());
        mounted.push(target);
    }
    arguments.push(OsString::from("--bind"));
    arguments.push(policy.source.to_owned());
    arguments.push(policy.folder.as_os_str().to_owned());
    mounted.push(policy.folder);
    for (source, target) in policy.write_roots {
        arguments.push(OsString::from("--bind"));
        arguments.push(source.clone());
        arguments.push(target.as_os_str().to_owned());
        mounted.push(target);
    }
    // The overlays go last, after every grant: a protected path inside a
    // granted folder is still covered. Only a hidden path below a mounted root
    // needs one; an overlay on a path the sandbox never mounts would create
    // directories the machine does not expose through the sandbox at all.
    for root in hidden {
        let below_mount = mounted
            .iter()
            .any(|mount| root != *mount && root.starts_with(*mount));
        if !below_mount {
            continue;
        }
        if hidden_is_file(root) {
            arguments.push(OsString::from("--ro-bind"));
            arguments.push(OsString::from("/dev/null"));
        } else {
            arguments.push(OsString::from("--tmpfs"));
        }
        arguments.push(root.as_os_str().to_owned());
    }
    // Every path the mounts above did not make writable is read-only: the
    // sandbox's own root, including the directories bubblewrap created for
    // mounts, cannot hold a file. A `..` out of the Bot's folder therefore
    // fails instead of landing in a writable scratch directory.
    arguments.extend(os_arguments(["--remount-ro", "/"]));
    arguments.push(OsString::from("--chdir"));
    arguments.push(policy.cwd.as_os_str().to_owned());
    arguments.push(OsString::from("--"));

    Ok(arguments)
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
    // The resolver is the one host file the sandbox binds by itself. Refuse a
    // layout whose `/etc/resolv.conf` is not a regular file, or resolves into
    // a hidden root, before a shell is ever built.
    resolver_mount_args(hidden, &[]).map_err(|error| {
        RuntimeError::NoSandbox(format!(
            "the Hosted sandbox cannot see the host's resolver: {error}"
        ))
    })?;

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
///
/// `hidden` are the roots the sandbox must not expose. They take part only in
/// the resolver check: a host `/etc/resolv.conf` that resolves inside the
/// Space's own state is refused rather than mounted.
fn hosted_sandbox_args(
    _bwrap: &Path,
    workspace: &Path,
    cwd: Option<&Path>,
    cli_dir: Option<&Path>,
    hidden: &[PathBuf],
) -> Result<Vec<OsString>, String> {
    let mut arguments = Vec::new();
    let mut system_mounts = Vec::new();
    // A system directory that does not exist is skipped, so the same rootfs
    // works on a distribution where it is missing.
    for directory in ["/usr", "/bin", "/lib", "/lib64", "/etc"] {
        if Path::new(directory).is_dir() {
            arguments.push(OsString::from("--ro-bind"));
            arguments.push(OsString::from(directory));
            arguments.push(OsString::from(directory));
            system_mounts.push(PathBuf::from(directory));
        }
    }
    // A resolver configuration that names a file outside those mounts — the
    // systemd-resolved, NetworkManager, or NixOS layout — is bound as that one
    // file, so the sandbox resolves names instead of seeing a dangling
    // symlink. The whole `/run` is never mounted.
    arguments.extend(
        resolver_mount_args(hidden, &system_mounts).map_err(|error| {
            format!("the Hosted sandbox cannot see the host's resolver: {error}")
        })?,
    );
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
            "--unshare-ipc",
            "--new-session",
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

    Ok(arguments)
}

/// The one-digit descriptor the shell mounts as the Bot's folder.
///
/// POSIX shells only accept a one-digit `IO_NUMBER` (`dash` rejects
/// `exec 10>&-`), so the child process moves the folder descriptor here before
/// bwrap starts and the wrapper shell closes it before the user command runs.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) const MOUNT_FD: libc::c_int = 9;

/// The roots one granted shell mounts, each with the descriptor that keeps its
/// source open after a rename: write roots, read-only roots, and every
/// descriptor the child must inherit.
#[cfg(unix)]
type MountedRoots = (
    Vec<(OsString, PathBuf)>,
    Vec<(OsString, PathBuf)>,
    Vec<libc::c_int>,
);
#[cfg(not(unix))]
type MountedRoots = (Vec<(OsString, PathBuf)>, Vec<(OsString, PathBuf)>, Vec<i32>);

/// Names the opened Bot folder as a path the sandbox can bind.
#[cfg(all(unix, not(target_os = "macos")))]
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

/// Adds one action's secret directory to a bubblewrap command line.
///
/// The arguments end with the `--` separating bubblewrap's own arguments, and
/// the mount goes last: it lands inside the sandbox's own `/tmp`, after the
/// tmpfs that replaced the host's. `target` is the descriptor the child moves
/// the directory to before this runs, so the source path stays valid inside
/// the sandbox.
#[cfg(target_os = "linux")]
fn mount_secret_files(arguments: &mut Vec<OsString>, target: libc::c_int) {
    if arguments.last().is_some_and(|last| last == "--") {
        arguments.pop();
    }
    arguments.push(OsString::from("--dir"));
    arguments.push(OsString::from(SECRET_DIR));
    arguments.push(OsString::from("--ro-bind"));
    arguments.push(OsString::from(format!("/proc/self/fd/{target}")));
    arguments.push(OsString::from(SECRET_DIR));
    arguments.push(OsString::from("--"));
}

/// Picks a descriptor number for the secret directory that closes nothing the
/// sandbox must inherit.
///
/// The target starts above the one-digit numbers the wrapper reserves for the
/// Bot folder and a sealed script, and skips every descriptor the arguments
/// already name.
#[cfg(target_os = "linux")]
fn secret_mount_descriptor(used: &[libc::c_int]) -> libc::c_int {
    let mut descriptor = 10;
    while used.contains(&descriptor) {
        descriptor += 1;
    }
    descriptor
}

/// Moves the secret directory's descriptor to a number bubblewrap can bind.
///
/// The hook runs between `fork` and `exec`, where only async-signal-safe calls
/// are allowed: `dup2` and `fcntl` are, and they allocate nothing. The child
/// keeps both descriptors; the extra one is harmless because it names the same
/// read-only directory.
#[cfg(target_os = "linux")]
fn inherit_secret_dir(source: libc::c_int, target: libc::c_int) -> std::io::Result<()> {
    // SAFETY: the descriptor is inherited from the parent and the calls only
    // change this child's own descriptor table.
    unsafe {
        if source != target && libc::dup2(source, target) < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if libc::fcntl(target, libc::F_SETFD, 0) < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Writes one action's secret files for a bubblewrap shell and adds their
/// mount to its arguments.
///
/// `used` names the descriptors the command's arguments already rely on, so
/// the chosen target cannot close one of them.
#[cfg(target_os = "linux")]
fn bubblewrap_secret_files(
    entries: &[(String, String)],
    arguments: &mut Vec<OsString>,
    used: &[libc::c_int],
) -> Result<(SecretFiles, Option<(libc::c_int, libc::c_int)>), String> {
    let secret = SecretFiles::sandboxed(entries)?;
    let mount = secret.descriptor().map(|source| {
        let mut used = used.to_vec();
        used.push(source);
        let target = secret_mount_descriptor(&used);
        mount_secret_files(arguments, target);
        (source, target)
    });
    Ok((secret, mount))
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
#[cfg(not(windows))]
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
#[cfg(any(unix, windows))]
struct TemporaryScript {
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(windows)]
    path: tempfile::TempPath,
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

#[cfg(windows)]
impl TemporaryScript {
    fn create(name: &str, bytes: &[u8]) -> Result<Self, String> {
        use std::io::Write as _;

        let (prefix, suffix) = name
            .rsplit_once('.')
            .filter(|(stem, extension)| !stem.is_empty() && !extension.is_empty())
            .map_or((name, ""), |(stem, _extension)| (stem, &name[stem.len()..]));
        // `tempfile_in` creates the file with `create_new`, so another action
        // cannot win the name between choosing it and writing the verified
        // bytes. Keeping the original stem and extension also lets Windows
        // choose the right script handler.
        let file = tempfile::Builder::new()
            .prefix(prefix)
            .suffix(suffix)
            .tempfile_in(std::env::temp_dir())
            .map_err(|error| format!("cannot create a private script file: {error}"))?;
        file.as_file()
            .write_all(bytes)
            .map_err(|error| format!("cannot write a private script file: {error}"))?;

        // Close the writable handle before PowerShell or cmd opens the file.
        // TempPath keeps the unique name and removes it when the guard drops.
        Ok(Self {
            path: file.into_temp_path(),
        })
    }

    fn path(&self) -> &Path {
        self.path.as_ref()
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
#[cfg(all(test, unix))]
#[tokio::test]
async fn a_shared_temp_writer_cannot_replace_a_piped_script() {
    let workspace = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::new(workspace.path()).unwrap();
    // A writer owns the temporary directory and the expected script name.
    // Even an argument with shell syntax is delivered verbatim to reviewed bytes.
    let arg = "quoted ' $(uname)".to_owned();
    std::fs::write(workspace.path().join(".tmp/check.sh"), "exit 9").unwrap();
    let result = runtime
        .run_piped_script(
            "#!/bin/sh\n[ -p \"$0\" ] && printf '%s' \"$1\"",
            std::slice::from_ref(&arg),
        )
        .await;
    assert_eq!(
        result.status,
        crate::action::ActionStatus::Succeeded,
        "{result:?}"
    );
    assert_eq!(result.output.shell.unwrap().stdout, arg);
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

#[cfg(windows)]
fn windows_shell(
    command: &str,
    root: &Path,
) -> Result<(Command, Option<TemporaryScript>), ActionResult> {
    use windows_command::{
        MAX_WINDOWS_COMMAND_LINE_UTF16, ShellEnvironment, ShellProgram, cmd_command,
        command_line_utf16_len, encode_powershell_command, powershell_encoded_argv,
        powershell_file_argv, powershell_file_bytes, powershell_script, resolve_shell,
    };

    let environment = ShellEnvironment::from_process();
    let resolved = resolve_shell(&environment, &|path| Path::new(path).is_file())
        .ok_or_else(|| ActionResult::failed("cannot find an absolute Windows shell executable"))?;
    let mut process = Command::new(&resolved.path);
    process.current_dir(root);
    let mut temporary_script = None;
    match resolved.program {
        ShellProgram::Pwsh | ShellProgram::WindowsPowerShell => {
            let script = powershell_script(command);
            let encoded = encode_powershell_command(&script);
            let arguments = powershell_encoded_argv(&encoded);
            if command_line_utf16_len(&resolved.path, &arguments) <= MAX_WINDOWS_COMMAND_LINE_UTF16
            {
                process.args(arguments);
            } else {
                // PowerShell 5.1 reads a BOM-less UTF-8 `-File` as the local
                // ANSI code page. The marker is part of this generated file,
                // not of a skill script's verified bytes.
                let file =
                    TemporaryScript::create("neha-command.ps1", &powershell_file_bytes(&script))
                        .map_err(ActionResult::failed)?;
                let Some(path) = file.path().to_str() else {
                    return Err(ActionResult::failed(
                        "the temporary PowerShell path is not valid UTF-8",
                    ));
                };
                let path = path.to_owned();
                temporary_script = Some(file);
                process.args(powershell_file_argv(&path));
            }
        }
        ShellProgram::Cmd => {
            process.args(["/D", "/S", "/C"]).arg(cmd_command(command));
        }
    }
    Ok((process, temporary_script))
}

/// The `CreateProcess` flag that starts the child suspended.
#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;

/// The `CreateProcess` flag that puts the child in its own process group.
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// The pure Windows command planner.
///
/// It is compiled on Windows and in Linux unit tests. Paths stay strings so
/// the tests exercise Windows drive-letter and separator rules rather than the
/// host platform's `Path` semantics.
#[cfg(any(windows, test))]
mod windows_command {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    /// The safety limit for a complete Windows command line.
    pub(super) const MAX_WINDOWS_COMMAND_LINE_UTF16: usize = 30_000;
    /// The UTF-8 setup every PowerShell command starts with.
    pub(super) const POWERSHELL_UTF8_PREFIX: &str = "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); $OutputEncoding = [Text.UTF8Encoding]::new($false); ";

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum ShellProgram {
        Pwsh,
        WindowsPowerShell,
        Cmd,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub(super) struct ShellEnvironment {
        pub(super) program_files: Option<String>,
        pub(super) program_w6432: Option<String>,
        pub(super) path: Option<String>,
        pub(super) system_root: Option<String>,
        pub(super) comspec: Option<String>,
    }

    impl ShellEnvironment {
        #[cfg(windows)]
        pub(super) fn from_process() -> Self {
            Self {
                program_files: std::env::var("ProgramFiles").ok(),
                program_w6432: std::env::var("ProgramW6432").ok(),
                path: std::env::var("PATH").ok(),
                system_root: std::env::var("SystemRoot").ok(),
                comspec: std::env::var("COMSPEC").ok(),
            }
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    pub(super) struct ResolvedShell {
        pub(super) program: ShellProgram,
        pub(super) path: String,
    }

    /// Resolves the shell in trust order and only returns absolute local paths.
    pub(super) fn resolve_shell(
        environment: &ShellEnvironment,
        is_file: &dyn Fn(&str) -> bool,
    ) -> Option<ResolvedShell> {
        if let Some(path) = environment
            .program_files
            .iter()
            .chain(environment.program_w6432.iter())
            .filter_map(|root| join_windows(root, &["PowerShell", "7", "pwsh.exe"]))
            .find(|path| is_file(path))
        {
            return Some(ResolvedShell {
                program: ShellProgram::Pwsh,
                path,
            });
        }
        if let Some(path) = environment.path.as_deref().and_then(|path| {
            path.split(';').find_map(|entry| {
                let entry = entry.trim();
                let entry = entry
                    .strip_prefix('"')
                    .and_then(|entry| entry.strip_suffix('"'))
                    .unwrap_or(entry);
                if entry.is_empty() || !is_windows_absolute(entry) || is_windows_apps_path(entry) {
                    return None;
                }
                join_windows(entry, &["pwsh.exe"]).filter(|path| is_file(path))
            })
        }) {
            return Some(ResolvedShell {
                program: ShellProgram::Pwsh,
                path,
            });
        }
        if let Some(path) = environment
            .system_root
            .as_deref()
            .and_then(|root| {
                join_windows(
                    root,
                    &["System32", "WindowsPowerShell", "v1.0", "powershell.exe"],
                )
            })
            .filter(|path| is_file(path))
        {
            return Some(ResolvedShell {
                program: ShellProgram::WindowsPowerShell,
                path,
            });
        }
        environment
            .system_root
            .as_deref()
            .and_then(|root| join_windows(root, &["System32", "cmd.exe"]))
            .filter(|path| is_file(path))
            .or_else(|| {
                environment
                    .comspec
                    .as_deref()
                    .filter(|path| is_windows_absolute(path) && is_file(path))
                    .map(str::to_owned)
            })
            .map(|path| ResolvedShell {
                program: ShellProgram::Cmd,
                path,
            })
    }

    fn join_windows(root: &str, parts: &[&str]) -> Option<String> {
        if !is_windows_absolute(root) {
            return None;
        }
        let mut path = root.trim_end_matches(['\\', '/']).to_owned();
        for part in parts {
            path.push('\\');
            path.push_str(part);
        }
        Some(path)
    }

    fn is_windows_absolute(path: &str) -> bool {
        let bytes = path.as_bytes();
        bytes.len() >= 3
            && bytes[0].is_ascii_alphanumeric()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/')
    }

    fn is_windows_apps_path(path: &str) -> bool {
        path.split(['\\', '/'])
            .any(|component| component.eq_ignore_ascii_case("WindowsApps"))
    }

    /// Wraps one command in the UTF-8/exit-code protocol used by PowerShell.
    pub(super) fn powershell_script(command: &str) -> String {
        let encoded_command = STANDARD.encode(command.as_bytes());
        // A failed command with no native exit code has only one possible
        // result: 1. Return before Get-Command resolves the last command,
        // which can search PATH for a missing script.
        format!(
            "{POWERSHELL_UTF8_PREFIX}$global:LASTEXITCODE = 0\n$nehaCommandText = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{encoded_command}'))\n$nehaTokens = $null; $nehaErrors = $null\n$nehaAst = [System.Management.Automation.Language.Parser]::ParseInput($nehaCommandText, [ref]$nehaTokens, [ref]$nehaErrors)\n$nehaLast = $nehaAst.EndBlock.Statements | Select-Object -Last 1\n{command}\n$nehaCommandSucceeded = $?\nif ($nehaCommandSucceeded) {{ exit 0 }}\nif ($global:LASTEXITCODE -eq 0) {{ exit 1 }}\n$nehaLastIsNative = $false\nif ($nehaLast -is [System.Management.Automation.Language.PipelineAst]) {{\n    $nehaLastCommand = $nehaLast.PipelineElements[-1]\n    if ($nehaLastCommand -is [System.Management.Automation.Language.CommandAst]) {{\n        $nehaName = $nehaLastCommand.GetCommandName()\n        if (-not $nehaName) {{\n            $nehaFirst = $nehaLastCommand.CommandElements[0]\n            if ($nehaFirst -is [System.Management.Automation.Language.VariableExpressionAst]) {{\n                $nehaName = $ExecutionContext.SessionState.PSVariable.GetValue($nehaFirst.VariablePath.UserPath)\n            }} elseif ($nehaFirst -is [System.Management.Automation.Language.StringConstantExpressionAst]) {{\n                $nehaName = $nehaFirst.Value\n            }} elseif ($nehaFirst -is [System.Management.Automation.Language.ExpandableStringExpressionAst]) {{\n                $nehaHasSubExpression = $false\n                foreach ($nehaNested in $nehaFirst.NestedExpressions) {{\n                    if ($nehaNested -is [System.Management.Automation.Language.SubExpressionAst]) {{ $nehaHasSubExpression = $true }}\n                }}\n                if (-not $nehaHasSubExpression) {{\n                    $nehaName = $ExecutionContext.InvokeCommand.ExpandString($nehaFirst.Value)\n                }}\n            }}\n        }}\n        if ($nehaName -is [string] -and $nehaName) {{\n            $nehaCommand = Get-Command -Name $nehaName -ErrorAction SilentlyContinue | Select-Object -First 1\n            if ($nehaCommand -is [System.Management.Automation.AliasInfo]) {{ $nehaCommand = $nehaCommand.ResolvedCommand }}\n            $nehaLastIsNative = $nehaCommand.CommandType -eq 'Application'\n        }}\n    }}\n}}\nif ($nehaLastIsNative -and $global:LASTEXITCODE -ne 0) {{ exit $global:LASTEXITCODE }}\nexit 1"
        )
    }

    /// Encodes a PowerShell script as the UTF-16LE Base64 `-EncodedCommand` wants.
    pub(super) fn encode_powershell_command(script: &str) -> String {
        let mut bytes = Vec::with_capacity(script.encode_utf16().count() * 2);
        for unit in script.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        STANDARD.encode(bytes)
    }

    pub(super) fn powershell_encoded_argv(encoded: &str) -> Vec<String> {
        vec![
            "-NoLogo".to_owned(),
            "-NoProfile".to_owned(),
            "-NonInteractive".to_owned(),
            "-ExecutionPolicy".to_owned(),
            "Bypass".to_owned(),
            "-EncodedCommand".to_owned(),
            encoded.to_owned(),
        ]
    }

    pub(super) fn powershell_file_argv(path: &str) -> Vec<String> {
        vec![
            "-NoLogo".to_owned(),
            "-NoProfile".to_owned(),
            "-NonInteractive".to_owned(),
            "-ExecutionPolicy".to_owned(),
            "Bypass".to_owned(),
            "-File".to_owned(),
            path.to_owned(),
        ]
    }

    /// Adds the BOM PowerShell 5.1 needs to read generated UTF-8 files.
    pub(super) fn powershell_file_bytes(script: &str) -> Vec<u8> {
        let mut bytes = vec![0xef, 0xbb, 0xbf];
        bytes.extend_from_slice(script.as_bytes());
        bytes
    }

    /// The fixed `-File` wrapper that keeps host argument binding away from
    /// skill arguments such as a trailing `-label:`.
    pub(super) const WINDOWS_SCRIPT_WRAPPER: &str = "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); $OutputEncoding = [Text.UTF8Encoding]::new($false);\n$nehaArgs = @(Get-Content -LiteralPath $env:NEHA_SCRIPT_ARGS -ErrorAction Stop | ForEach-Object { [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($_)) })\n& $env:NEHA_SCRIPT_PATH @nehaArgs\n$nehaSucceeded = $?\nif (-not $nehaSucceeded) {\n    if ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) { exit $LASTEXITCODE }\n    exit 1\n}\nexit 0";

    /// Writes one Base64(UTF-8) argument per line for the fixed wrapper.
    pub(super) fn script_arguments_file(arguments: &[String]) -> Vec<u8> {
        let mut file = String::new();
        for argument in arguments {
            file.push_str(&STANDARD.encode(argument.as_bytes()));
            file.push('\n');
        }
        file.into_bytes()
    }

    pub(super) fn cmd_command(command: &str) -> String {
        format!("chcp 65001>nul & {command}")
    }

    /// The length of the final Windows command line, including its terminator.
    pub(super) fn command_line_utf16_len(program: &str, arguments: &[String]) -> usize {
        let mut line = String::new();
        // Windows always quotes argv[0], even when the path has no spaces.
        append_windows_argument(&mut line, program, true);
        for argument in arguments {
            line.push(' ');
            append_windows_argument(&mut line, argument, false);
        }
        line.encode_utf16().count() + 1
    }

    fn append_windows_argument(line: &mut String, argument: &str, force_quote: bool) {
        let quoted = force_quote
            || argument.is_empty()
            || argument
                .chars()
                .any(|character| matches!(character, ' ' | '\t' | '\r' | '\n' | '"'));
        if quoted {
            line.push('"');
        }
        let mut backslashes = 0;
        for character in argument.chars() {
            match character {
                '\\' => backslashes += 1,
                '"' => {
                    line.push_str(&"\\".repeat(backslashes * 2 + 1));
                    line.push('"');
                    backslashes = 0;
                }
                _ => {
                    line.push_str(&"\\".repeat(backslashes));
                    line.push(character);
                    backslashes = 0;
                }
            }
        }
        if quoted {
            line.push_str(&"\\".repeat(backslashes * 2));
            line.push('"');
        } else {
            line.push_str(&"\\".repeat(backslashes));
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn environment() -> ShellEnvironment {
            ShellEnvironment {
                program_files: Some("C:\\Program Files".to_owned()),
                path: Some(
                    "C:\\Users\\me\\AppData\\Local\\Microsoft\\WindowsApps;C:\\Tools".to_owned(),
                ),
                system_root: Some("C:\\Windows".to_owned()),
                comspec: Some("C:\\Windows\\System32\\cmd.exe".to_owned()),
                ..ShellEnvironment::default()
            }
        }

        #[test]
        fn resolution_prefers_the_program_files_pwsh_install() {
            let expected = "C:\\Program Files\\PowerShell\\7\\pwsh.exe";
            let resolved = resolve_shell(&environment(), &|path| {
                [
                    expected,
                    "C:\\Users\\me\\AppData\\Local\\Microsoft\\WindowsApps\\pwsh.exe",
                    "C:\\Tools\\pwsh.exe",
                ]
                .contains(&path)
            })
            .unwrap();
            assert_eq!(resolved.program, ShellProgram::Pwsh);
            assert_eq!(resolved.path, expected);
        }

        #[test]
        fn resolution_skips_windowsapps_and_uses_an_absolute_path_entry() {
            let expected = "C:\\Tools\\pwsh.exe";
            let resolved = resolve_shell(&environment(), &|path| {
                [
                    "C:\\Users\\me\\AppData\\Local\\Microsoft\\WindowsApps\\pwsh.exe",
                    expected,
                ]
                .contains(&path)
            })
            .unwrap();
            assert_eq!(resolved.program, ShellProgram::Pwsh);
            assert_eq!(resolved.path, expected);
        }

        #[test]
        fn resolution_falls_back_to_windows_powershell_then_cmd() {
            let powershell = "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe";
            let resolved = resolve_shell(&environment(), &|path| path == powershell).unwrap();
            assert_eq!(resolved.program, ShellProgram::WindowsPowerShell);
            assert_eq!(resolved.path, powershell);

            let resolved = resolve_shell(&environment(), &|path| {
                path == "C:\\Windows\\System32\\cmd.exe"
            })
            .unwrap();
            assert_eq!(resolved.program, ShellProgram::Cmd);
            assert_eq!(resolved.path, "C:\\Windows\\System32\\cmd.exe");
        }

        #[test]
        fn resolution_ignores_relative_path_entries() {
            let mut environment = environment();
            environment.program_files = None;
            environment.path = Some("tools;C:\\Tools".to_owned());
            let resolved = resolve_shell(&environment, &|path| {
                path == "tools\\pwsh.exe"
                    || path == "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"
            })
            .unwrap();
            assert_eq!(resolved.program, ShellProgram::WindowsPowerShell);
        }

        #[test]
        fn resolution_tries_program_w6432_when_program_files_has_no_pwsh() {
            let mut environment = environment();
            environment.program_w6432 = Some("D:\\Native Program Files".to_owned());
            let expected = "D:\\Native Program Files\\PowerShell\\7\\pwsh.exe";
            let resolved = resolve_shell(&environment, &|path| path == expected).unwrap();
            assert_eq!(resolved.program, ShellProgram::Pwsh);
            assert_eq!(resolved.path, expected);
        }

        #[test]
        fn powershell_parses_the_last_command_and_keeps_exit_state() {
            let command = "#requires -Version 5.1\nparam([string]$name)";
            let script = powershell_script(command);
            assert!(script.starts_with(POWERSHELL_UTF8_PREFIX));
            assert!(script.contains("$global:LASTEXITCODE = 0"));
            assert!(script.contains(&format!(
                "FromBase64String('{}')",
                STANDARD.encode(command.as_bytes())
            )));
            assert!(script.contains("[System.Management.Automation.Language.Parser]::ParseInput"));
            assert!(script.contains("AliasInfo"));
            assert!(script.contains("ResolvedCommand"));
            assert!(script.contains("VariableExpressionAst"));
            assert!(script.contains("StringConstantExpressionAst"));
            assert!(script.contains("ExpandableStringExpressionAst"));
            assert!(script.contains("InvokeCommand.ExpandString"));
            assert!(script.contains("NestedExpressions"));
            assert!(script.contains("SubExpressionAst"));
            assert!(script.contains("PSVariable.GetValue"));
            assert!(script.contains("CommandType -eq 'Application'"));
            assert!(script.contains("if ($global:LASTEXITCODE -eq 0) { exit 1 }"));
            assert!(script.contains("if (-not $nehaName) {"));
            assert!(script.contains(command));
            assert!(script.contains("$nehaCommandSucceeded = $?"));
            assert!(!script.contains("& {"));
            assert!(!script.contains("catch"));
            assert!(script.contains("if ($nehaCommandSucceeded) { exit 0 }"));
            assert!(script.contains(
                "if ($nehaLastIsNative -and $global:LASTEXITCODE -ne 0) { exit $global:LASTEXITCODE }"
            ));
            assert!(script.ends_with("exit 1"));
        }

        #[test]
        fn encoded_command_is_base64_utf16le_and_checks_the_final_line_length() {
            let script = powershell_script("Write-Output '你好'");
            let encoded = encode_powershell_command(&script);
            let bytes = STANDARD.decode(&encoded).unwrap();
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect();
            assert_eq!(String::from_utf16(&units).unwrap(), script);

            let program = "C:\\pwsh.exe";
            let arguments = powershell_encoded_argv(&"a".repeat(10));
            assert_eq!(command_line_utf16_len(program, &arguments), 100);
            assert_eq!(
                command_line_utf16_len("C:\\💡.exe", &["x".to_owned()]),
                "C:\\💡.exe".encode_utf16().count() + 5
            );
        }

        #[test]
        fn a_long_encoded_command_uses_the_file_argv_instead() {
            let program = "C:\\Program Files\\PowerShell\\7\\pwsh.exe";
            let short = powershell_script("Write-Output ok");
            let short_arguments = powershell_encoded_argv(&encode_powershell_command(&short));
            assert!(
                command_line_utf16_len(program, &short_arguments) <= MAX_WINDOWS_COMMAND_LINE_UTF16
            );

            let long = powershell_script(&format!("Write-Output '{}'", "x".repeat(25_000)));
            let long_arguments = powershell_encoded_argv(&encode_powershell_command(&long));
            assert!(
                command_line_utf16_len(program, &long_arguments) > MAX_WINDOWS_COMMAND_LINE_UTF16
            );
            assert_eq!(
                powershell_file_argv("C:\\Temp\\neha-command.ps1"),
                [
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                    "C:\\Temp\\neha-command.ps1",
                ]
            );
        }

        #[test]
        fn both_powershell_modes_bypass_execution_policy_only_for_the_process() {
            let encoded = powershell_encoded_argv("encoded");
            assert_eq!(
                &encoded[..6],
                [
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-EncodedCommand"
                ]
            );
            assert_eq!(encoded[6], "encoded");

            let file = powershell_file_argv("C:\\Temp\\command.ps1");
            assert_eq!(
                &file[..6],
                [
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File"
                ]
            );
            assert_eq!(file[6], "C:\\Temp\\command.ps1");
        }

        #[test]
        fn script_wrapper_uses_runtime_exit_policy_and_base64_arguments() {
            assert!(WINDOWS_SCRIPT_WRAPPER.starts_with("[Console]::OutputEncoding"));
            assert!(
                WINDOWS_SCRIPT_WRAPPER
                    .contains("Get-Content -LiteralPath $env:NEHA_SCRIPT_ARGS -ErrorAction Stop")
            );
            assert!(WINDOWS_SCRIPT_WRAPPER.contains("& $env:NEHA_SCRIPT_PATH @nehaArgs"));
            assert!(WINDOWS_SCRIPT_WRAPPER.contains("$nehaSucceeded = $?"));
            assert!(WINDOWS_SCRIPT_WRAPPER.contains(
                "if ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) { exit $LASTEXITCODE }"
            ));
            assert!(
                WINDOWS_SCRIPT_WRAPPER
                    .find("if (-not $nehaSucceeded)")
                    .unwrap()
                    < WINDOWS_SCRIPT_WRAPPER.find("exit 0").unwrap()
            );

            let arguments = vec![
                "O’Brien".to_owned(),
                "a\"b".to_owned(),
                "c'd".to_owned(),
                "2025-01-02T03:04:05Z".to_owned(),
                "中文参数".to_owned(),
                "two words".to_owned(),
                "first\nsecond".to_owned(),
                "-label:".to_owned(),
            ];
            let file = script_arguments_file(&arguments);
            let lines: Vec<&str> = std::str::from_utf8(&file).unwrap().lines().collect();
            assert_eq!(lines.len(), arguments.len());
            for (line, argument) in lines.into_iter().zip(&arguments) {
                let decoded = STANDARD.decode(line).unwrap();
                assert_eq!(String::from_utf8(decoded).unwrap(), *argument);
            }
        }

        #[test]
        fn generated_powershell_files_have_a_utf8_bom() {
            let bytes = powershell_file_bytes("Write-Output ok");
            assert_eq!(&bytes[..3], &[0xef, 0xbb, 0xbf]);
            assert_eq!(&bytes[3..], b"Write-Output ok");
        }

        #[test]
        fn cmd_fallback_switches_the_code_page_before_the_command() {
            assert_eq!(cmd_command("echo 你好"), "chcp 65001>nul & echo 你好");
        }
    }
}

/// A macOS shell must find the programs the User's terminal finds.
#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::SHELL_PATH;

    #[test]
    fn shell_path_searches_homebrew_and_the_local_prefix() {
        let directories: Vec<&str> = SHELL_PATH.split(':').collect();
        assert!(directories.contains(&"/opt/homebrew/bin"));
        assert!(directories.contains(&"/opt/homebrew/sbin"));
        assert!(directories.contains(&"/usr/local/bin"));
    }
}

/// The private files one action's multi-line credentials are delivered in.
#[cfg(all(test, unix))]
mod secret_tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};

    use super::SecretFiles;

    #[test]
    fn secret_files_are_private_and_removed_with_their_guard() {
        let files =
            SecretFiles::host(&[("KEY_FILE".to_owned(), "private\nkey".to_owned())]).unwrap();
        assert_eq!(files.env.len(), 1);
        assert_eq!(files.env[0].0, "KEY_FILE");
        let path = PathBuf::from(&files.env[0].1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "private\nkey");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600,
            "the credential file is readable by its owner alone"
        );
        let directory = path.parent().expect("the private directory").to_path_buf();
        assert_eq!(
            std::fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
            0o700,
            "only its owner enters the directory"
        );

        drop(files);
        assert!(!path.exists(), "the action's file is removed with it");
        assert!(!directory.exists(), "the private directory is removed too");
    }

    /// Runs one managed shell action, which needs no platform fence.
    #[cfg(target_os = "linux")]
    async fn action(runtime: &super::LocalRuntime, command: &str) -> crate::action::ActionResult {
        use crate::action::ComputerRuntime as _;

        runtime
            .execute(crate::action::Action::Shell {
                command: command.to_owned(),
            })
            .await
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_action_reads_its_secret_file_then_the_run_removes_it() {
        let workspace = tempfile::tempdir().unwrap();
        let runtime = super::LocalRuntime::new(workspace.path()).unwrap();
        runtime.set_secret_files(vec![(
            "NEHA_TEST_SECRET_FILE".to_owned(),
            "line one\nline two".to_owned(),
        )]);
        let result = action(
            &runtime,
            "stat -c '%a' \"$NEHA_TEST_SECRET_FILE\"; \
             cat \"$NEHA_TEST_SECRET_FILE\"; \
             printf '\\n%s' \"$NEHA_TEST_SECRET_FILE\"",
        )
        .await;
        assert_eq!(
            result.status,
            crate::action::ActionStatus::Succeeded,
            "{}",
            result.output.text
        );
        let stdout = result
            .output
            .text
            .split_once("stdout:\n")
            .expect("the shell printed its stdout")
            .1;
        let mut lines = stdout.lines();
        assert_eq!(lines.next(), Some("600"));
        assert_eq!(lines.next(), Some("line one"));
        assert_eq!(lines.next(), Some("line two"));
        let path = lines.next().expect("the path the variable named");
        assert!(
            path.contains("neha-secrets-"),
            "the file sits in the action's private directory: {path}"
        );
        assert!(!Path::new(path).exists(), "the finished action removed it");

        // The next action sees the replaced list: an entry the User removed no
        // longer arrives.
        runtime.set_secret_files(Vec::new());
        let result = action(&runtime, "printf '%s' \"${NEHA_TEST_SECRET_FILE-}\"").await;
        assert_eq!(result.status, crate::action::ActionStatus::Succeeded);
        assert_eq!(result.output.text, "exit code: 0\n");
    }

    /// Opens a fenced machine runtime, or returns `None` when the bubblewrap
    /// tests are switched off.
    #[cfg(target_os = "linux")]
    fn fenced_runtime() -> Option<(tempfile::TempDir, super::LocalRuntime)> {
        if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
            eprintln!("skipping the fenced secret test: NEHA_TEST_BWRAP is not set");
            return None;
        }
        let directory = tempfile::tempdir().unwrap();
        let runtime = super::LocalRuntime::machine(directory.path().join("bot"))
            .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a sandbox");
        Some((directory, runtime))
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_fenced_action_reads_its_secret_file_from_the_sandbox() {
        let Some((_directory, runtime)) = fenced_runtime() else {
            return;
        };
        runtime.set_secret_files(vec![(
            "NEHA_TEST_SECRET_FILE".to_owned(),
            "line one\nline two".to_owned(),
        )]);
        let result = action(
            &runtime,
            "stat -c '%a' \"$NEHA_TEST_SECRET_FILE\"; \
             cat \"$NEHA_TEST_SECRET_FILE\"; \
             printf '\\n%s' \"$NEHA_TEST_SECRET_FILE\"",
        )
        .await;
        assert_eq!(
            result.status,
            crate::action::ActionStatus::Succeeded,
            "{}",
            result.output.text
        );
        let stdout = result
            .output
            .text
            .split_once("stdout:\n")
            .expect("the fenced shell printed its stdout")
            .1;
        let mut lines = stdout.lines();
        assert_eq!(lines.next(), Some("600"));
        assert_eq!(lines.next(), Some("line one"));
        assert_eq!(lines.next(), Some("line two"));
        assert_eq!(
            lines.next(),
            Some("/tmp/neha-secrets/secret-0"),
            "the variable names the fixed sandbox path, not a host path"
        );
        assert!(
            !Path::new("/tmp/neha-secrets").exists(),
            "the mount exists only inside the sandbox"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_fenced_skill_script_reads_its_secret_file() {
        let Some((_directory, runtime)) = fenced_runtime() else {
            return;
        };
        runtime.set_secret_files(vec![(
            "NEHA_TEST_SECRET_FILE".to_owned(),
            "line one\nline two".to_owned(),
        )]);
        // A sealed skill script and the secret directory both inherit
        // descriptors through the same child hook; one must not close the
        // other.
        let result = runtime
            .run_script(
                "read-secret.sh",
                "#!/bin/sh\ncat \"$NEHA_TEST_SECRET_FILE\"",
                &[],
            )
            .await;
        assert_eq!(
            result.status,
            crate::action::ActionStatus::Succeeded,
            "{}",
            result.output.text
        );
        assert!(
            result.output.text.contains("line one\nline two"),
            "{}",
            result.output.text
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_hosted_action_reads_its_secret_file_from_the_sandbox() {
        if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
            eprintln!("skipping the hosted secret test: NEHA_TEST_BWRAP is not set");
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let runtime = super::LocalRuntime::hosted(directory.path().join("workspace"))
            .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a Hosted sandbox");
        runtime.set_secret_files(vec![(
            "NEHA_TEST_SECRET_FILE".to_owned(),
            "hosted secret".to_owned(),
        )]);
        let result = action(
            &runtime,
            "cat \"$NEHA_TEST_SECRET_FILE\"; printf '\\n%s' \"$NEHA_TEST_SECRET_FILE\"",
        )
        .await;
        assert_eq!(
            result.status,
            crate::action::ActionStatus::Succeeded,
            "{}",
            result.output.text
        );
        assert!(
            result
                .output
                .text
                .contains("hosted secret\n/tmp/neha-secrets/secret-0"),
            "{}",
            result.output.text
        );
    }
}

/// The bubblewrap argument list an action's secret files add.
#[cfg(all(test, target_os = "linux"))]
mod secret_mount_tests {
    use std::ffi::OsString;

    use super::{mount_secret_files, secret_mount_descriptor};

    #[test]
    fn the_secret_mount_lands_after_the_sandbox_tmp() {
        let mut arguments = ["--tmpfs", "/tmp", "--"]
            .into_iter()
            .map(OsString::from)
            .collect::<Vec<_>>();
        mount_secret_files(&mut arguments, 11);
        assert_eq!(
            arguments,
            [
                "--tmpfs",
                "/tmp",
                "--dir",
                "/tmp/neha-secrets",
                "--ro-bind",
                "/proc/self/fd/11",
                "/tmp/neha-secrets",
                "--"
            ]
            .into_iter()
            .map(OsString::from)
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_secret_descriptor_skips_the_descriptors_the_arguments_name() {
        assert_eq!(secret_mount_descriptor(&[]), 10);
        assert_eq!(secret_mount_descriptor(&[10, 11]), 12);
        assert_eq!(secret_mount_descriptor(&[10, 11, 12]), 13);
    }
}
