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
#[cfg(any(not(any(windows, target_os = "macos")), feature = "test-support"))]
use super::fs::hidden_is_file;
#[cfg(all(unix, not(target_os = "macos")))]
use super::fs::scan_bot_folder;
use super::fs::{is_reparse_point, normalize_path, path_within, relative_to};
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
/// The name the anonymous file holding one secret's bytes carries.
#[cfg(target_os = "linux")]
const SECRET_MEMFD_NAME: &std::ffi::CStr = c"neha-secret";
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
/// The directory the Worker image installs `uv tool` and global npm CLIs in.
///
/// `UV_TOOL_BIN_DIR` and `NPM_CONFIG_PREFIX=/workspace/.local` both point at
/// this directory (`deploy/space.Dockerfile`), and pnpm's `$PNPM_HOME/bin` is
/// the same directory. A Bot's shell searches it, so a CLI installed during an
/// earlier run stays reachable after the container restarts.
#[cfg(not(windows))]
const CONTAINER_TOOL_BIN_DIR: &str = "/workspace/.local/bin";
/// The container-level runtime variables a Worker's shell inherits.
///
/// The Worker image sets each one (`deploy/space.Dockerfile`), and each
/// changes where a language tool writes: without them `uv`, `npm`, and `pnpm`
/// would target the read-only root filesystem instead of the mounted
/// Workspace. The list is exact, so a shell inherits no other Worker process
/// variable, in particular no `NEHA_*` daemon configuration or credential.
/// `npm_config_store_dir` and `pnpm_config_store_dir` name pnpm's cache under
/// the two environment conventions the image records.
#[cfg(not(windows))]
const CONTAINER_SHELL_ENV: [&str; 10] = [
    "LC_ALL",
    "UV_CACHE_DIR",
    "UV_TOOL_DIR",
    "UV_PYTHON_INSTALL_DIR",
    "UV_TOOL_BIN_DIR",
    "npm_config_cache",
    "NPM_CONFIG_PREFIX",
    "PNPM_HOME",
    "npm_config_store_dir",
    "pnpm_config_store_dir",
];
/// The locale a Worker's shell gets when the image sets none.
#[cfg(not(windows))]
const CONTAINER_LANG: &str = "C.UTF-8";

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
            let mut environment = self.env.lock().map(|env| env.clone()).unwrap_or_default();
            environment.push(("NEHA_SCRIPT_PATH".to_owned(), path.to_owned()));
            environment.push(("NEHA_SCRIPT_ARGS".to_owned(), arguments_path.to_owned()));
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
            let mut command = self.configure_shell_command(command, &environment);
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
        let env = self.env.lock().map(|env| env.clone()).unwrap_or_default();
        let secret_files = self
            .secret_files
            .lock()
            .map(|files| files.clone())
            .unwrap_or_default();
        let process = match self.shell_command_with(
            &command,
            Some(&script),
            ShellIo::action(&env, &secret_files),
        ) {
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
        let env = self.env.lock().map(|env| env.clone()).unwrap_or_default();
        let secret_files = self
            .secret_files
            .lock()
            .map(|files| files.clone())
            .unwrap_or_default();
        self.shell_command_with(command, None, ShellIo::action(&env, &secret_files))
    }

    /// Resolves an optional per-session `cwd` override within this runtime's
    /// existing security boundaries.
    ///
    /// Returns `Ok(None)` when no override was requested (so the session uses
    /// `self.base()`). Never widens `write_roots` or alters `HOME`.
    ///
    /// In every non-full-access mode, lexical normalization and boundary checks
    /// run before any filesystem call so out-of-bounds, hidden, protected, or
    /// Windows UNC/extended/device/unanchored paths never touch disk or leak
    /// host paths in error messages.
    fn resolve_session_cwd(&self, cwd: Option<&str>) -> Result<Option<PathBuf>, ActionResult> {
        let Some(raw) = cwd else {
            return Ok(None);
        };
        if raw.trim().is_empty() {
            return Err(ActionResult::failed("the working directory is empty"));
        }
        if raw.contains('\0') {
            return Err(ActionResult::failed(
                "the working directory contains a NUL byte",
            ));
        }
        let requested = Path::new(raw);
        if matches!(self.mode, Mode::Machine { .. }) && self.full_access {
            let candidate = if requested.is_absolute() {
                requested.to_path_buf()
            } else {
                self.base().join(requested)
            };
            let metadata = std::fs::metadata(&candidate).map_err(|error| {
                ActionResult::failed(format!("cannot open working directory {raw}: {error}"))
            })?;
            if !metadata.is_dir() {
                return Err(ActionResult::failed(format!(
                    "the working directory is not a folder: {raw}"
                )));
            }
            return Ok(Some(candidate));
        }
        #[cfg(windows)]
        if is_disallowed_windows_cwd(raw, requested) {
            return Err(ActionResult::failed(format!(
                "the working directory is outside this Computer's authorized folders: {raw}"
            )));
        }
        if self.hosted.is_some() {
            let normalized = if requested.is_absolute() {
                let normalized_req = normalize_path(requested);
                let Ok(relative) = normalized_req.strip_prefix(HOSTED_WORKSPACE) else {
                    return Err(ActionResult::failed(format!(
                        "the working directory must stay inside this Hosted Computer's workspace: {raw}"
                    )));
                };
                normalize_path(&self.root.join(relative))
            } else {
                normalize_path(&self.base().join(requested))
            };
            if !path_within(&normalized, &self.root) {
                return Err(ActionResult::failed(format!(
                    "the working directory must stay inside this Hosted Computer's workspace: {raw}"
                )));
            }
            if self.is_hidden(&normalized) || self.is_denied(&normalized) {
                return Err(ActionResult::failed(format!(
                    "the working directory is hidden or protected on this Computer: {raw}"
                )));
            }
            reject_symlinks_below(&self.root, &normalized, raw)?;
            let resolved = canonical_existing_dir(&normalized, raw)?;
            if !path_within(&resolved, &self.root) {
                return Err(ActionResult::failed(format!(
                    "the working directory must stay inside this Hosted Computer's workspace: {raw}"
                )));
            }
            if self.is_hidden(&resolved) || self.is_denied(&resolved) {
                return Err(ActionResult::failed(format!(
                    "the working directory is hidden or protected on this Computer: {raw}"
                )));
            }
            return Ok(Some(resolved));
        }
        if self.container || matches!(self.mode, Mode::Managed) {
            let candidate = if requested.is_absolute() {
                requested.to_path_buf()
            } else {
                self.base().join(requested)
            };
            let normalized = normalize_path(&candidate);
            if !path_within(&normalized, &self.root) {
                return Err(ActionResult::failed(format!(
                    "the working directory must stay inside this Computer's workspace: {raw}"
                )));
            }
            if self.is_hidden(&normalized) || self.is_denied(&normalized) {
                return Err(ActionResult::failed(format!(
                    "the working directory is hidden or protected on this Computer: {raw}"
                )));
            }
            reject_symlinks_below(&self.root, &normalized, raw)?;
            let resolved = canonical_existing_dir(&normalized, raw)?;
            if !path_within(&resolved, &self.root) {
                return Err(ActionResult::failed(format!(
                    "the working directory must stay inside this Computer's workspace: {raw}"
                )));
            }
            if self.is_hidden(&resolved) || self.is_denied(&resolved) {
                return Err(ActionResult::failed(format!(
                    "the working directory is hidden or protected on this Computer: {raw}"
                )));
            }
            return Ok(Some(resolved));
        }
        // Fenced `Mode::Machine` (`!self.full_access`): authorize lexically
        // BEFORE touching disk, then canonicalize and re-verify the canonical
        // target so symlinks can never escape authorized roots or reach hidden,
        // denied, or protected directories.
        let candidate = if requested.is_absolute() {
            requested.to_path_buf()
        } else {
            self.base().join(requested)
        };
        let normalized = normalize_path(&candidate);
        if self.is_hidden(&normalized)
            || self.is_denied(&normalized)
            || self.isolation.refuses(&normalized)
        {
            return Err(ActionResult::failed(format!(
                "the working directory is hidden or protected on this Computer: {raw}"
            )));
        }
        if !self.is_authorized_session_cwd(&normalized) {
            return Err(ActionResult::failed(format!(
                "the working directory is outside this Computer's authorized folders: {raw}"
            )));
        }
        let resolved = canonical_existing_dir(&normalized, raw)?;
        if self.is_hidden(&resolved)
            || self.is_denied(&resolved)
            || self.isolation.refuses(&resolved)
        {
            return Err(ActionResult::failed(format!(
                "the working directory is hidden or protected on this Computer: {raw}"
            )));
        }
        if !self.is_authorized_session_cwd(&resolved) {
            return Err(ActionResult::failed(format!(
                "the working directory is outside this Computer's authorized folders: {raw}"
            )));
        }
        Ok(Some(resolved))
    }

    /// Whether `path` lies inside one of the roots a fenced machine shell is
    /// already authorized to mount.
    fn is_authorized_session_cwd(&self, path: &Path) -> bool {
        path_within(path, &self.root)
            || self
                .cwd
                .as_deref()
                .is_some_and(|cwd| path_within(path, cwd))
            || self
                .standing_write_roots
                .iter()
                .any(|root| path_within(path, root))
            || self
                .standing_read_roots
                .iter()
                .any(|root| path_within(path, root))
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
        io: ShellIo<'_>,
    ) -> Result<PreparedShell, ActionResult> {
        let session_cwd = self.resolve_session_cwd(io.cwd)?;
        let effective_cwd = session_cwd.as_deref().unwrap_or_else(|| self.base());
        #[cfg(windows)]
        let mut temporary_script = None;
        // The action's file credentials, written once where its shell can read
        // them: sealed anonymous files bound into a bubblewrap sandbox, the
        // fence's own scratch directory, or a host directory. They arrive with
        // the request instead of a runtime slot, because a managed session runs
        // without the shell lock and two Runs' credentials must not meet.
        let secret_entries = io.secret_files;
        let mut secrets: Option<SecretFiles> = None;
        // Copies of granted roots that happened to own a fixed child number;
        // they must stay open until the child that starts bubblewrap exists.
        #[cfg(target_os = "linux")]
        let mut grant_handles: Vec<std::fs::File> = Vec::new();
        // The macOS fence one fenced shell keeps alive while it runs. It is
        // built in the match below and attached after the common stream setup,
        // so a fenced pipe session gets the same standards as every other one.
        #[cfg(target_os = "macos")]
        let mut seatbelt: Option<super::seatbelt::Fence> = None;
        let process = if let Some(bwrap) = &self.hosted {
            let mut arguments = hosted_sandbox_args(
                bwrap,
                &self.root,
                session_cwd.as_deref().or(self.cwd.as_deref()),
                self.cli_dir.as_deref(),
                &self.system_hidden,
                io.pty.is_some(),
            )
            .map_err(ActionResult::failed)?;
            mount_script(&mut arguments, script);
            #[cfg(target_os = "linux")]
            let (secret, secret_fds) = bubblewrap_secret_files(secret_entries, &mut arguments)
                .map_err(ActionResult::failed)?;
            #[cfg(not(target_os = "linux"))]
            let secret = sandbox_secret_files(secret_entries).map_err(ActionResult::failed)?;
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
                // Every spawn gets the hook, not only one that delivers a
                // file: an inherited descriptor must never reach a command.
                // SAFETY: the closure runs in the child between `fork` and
                // `exec`, where only async-signal-safe calls are allowed;
                // `mark_inherited_fds_close_on_exec`, `install_script_fd`, and
                // `install_secret_fds` only change this child's descriptors and
                // allocate nothing. The sealed files are still open in the
                // parent, so the descriptors are valid when the child forks.
                unsafe {
                    process.pre_exec(move || {
                        mark_inherited_fds_close_on_exec()?;
                        if let Some(script_fd) = script_fd {
                            install_script_fd(script_fd)?;
                        }
                        install_secret_fds(&secret_fds)?;
                        Ok(())
                    });
                }
            }
            process.arg("/usr/bin/sh").arg("-c").arg(command);
            process
        } else {
            match &self.mode {
                Mode::Managed => {
                    #[cfg(windows)]
                    {
                        let (process, script) = windows_shell(command, effective_cwd)?;
                        temporary_script = script;
                        process
                    }
                    #[cfg(all(unix, target_os = "linux"))]
                    {
                        if io.session {
                            // A managed session runs without a namespace to
                            // end its tree: the subreaper wrapper kills every
                            // orphaned descendant when the session's leader
                            // exits, and it stays the session's leader, so a
                            // terminal session's controlling terminal belongs
                            // to it.
                            full_access_shell_command(command, effective_cwd)
                        } else {
                            let mut process = Command::new("sh");
                            process.arg("-c").arg(command).current_dir(effective_cwd);
                            process
                        }
                    }
                    #[cfg(all(unix, not(target_os = "linux")))]
                    {
                        let mut process = Command::new("sh");
                        process.arg("-c").arg(command).current_dir(effective_cwd);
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
                        let (process, script) = windows_shell(command, effective_cwd)?;
                        temporary_script = script;
                        process
                    }
                    #[cfg(not(windows))]
                    full_access_shell_command(command, effective_cwd)
                }
                #[cfg(windows)]
                Mode::Machine { .. } => {
                    let (process, script) = windows_shell(command, effective_cwd)?;
                    temporary_script = script;
                    process
                }
                #[cfg(target_os = "macos")]
                Mode::Machine { folder, .. } => {
                    let (process, fence) = super::seatbelt::shell(
                        self,
                        folder,
                        command,
                        effective_cwd,
                        io.pty.and_then(super::pty::Pty::slave_path),
                    )
                    .map_err(|error| {
                        ActionResult::failed(format!("cannot start a fenced macOS shell: {error}"))
                    })?;
                    // The fence allows reads in its scratch directory alone,
                    // so the secret files live there and the fence removes
                    // them with the shell.
                    let secret = SecretFiles::in_directory(fence.temporary.path(), secret_entries)
                        .map_err(ActionResult::failed)?;
                    secrets = Some(secret);
                    seatbelt = Some(fence);
                    process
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
                            #[cfg(target_os = "linux")]
                            let fd = safe_grant_descriptor(file, &mut grant_handles)
                                .map_err(ActionResult::failed)?;
                            #[cfg(not(target_os = "linux"))]
                            let fd = {
                                use std::os::fd::AsRawFd as _;

                                file.as_raw_fd()
                            };
                            grant_fds.push(fd);
                            write_roots.push((fd, root.clone()));
                        }
                        // A standing read-only grant is mounted read-only: the
                        // shell can list and read the folder, and cannot change
                        // it. A one-off read root serves the file tools alone.
                        for (root, file) in self.read_roots.iter().filter(|(root, _)| {
                            self.standing_read_roots
                                .iter()
                                .any(|standing| standing == root)
                        }) {
                            #[cfg(target_os = "linux")]
                            let fd = safe_grant_descriptor(file, &mut grant_handles)
                                .map_err(ActionResult::failed)?;
                            #[cfg(not(target_os = "linux"))]
                            let fd = {
                                use std::os::fd::AsRawFd as _;

                                file.as_raw_fd()
                            };
                            grant_fds.push(fd);
                            read_roots.push((fd, root.clone()));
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
                        cwd: effective_cwd,
                        system_hidden: &self.system_hidden,
                        denied: &self.denied,
                        protected: self.isolation.protected(),
                        toolchain: self.isolation.toolchain(),
                        write_roots: &write_roots,
                        read_roots: &read_roots,
                        cli_dir: self.cli_dir.as_deref(),
                        pty: io.pty.is_some(),
                    })
                    .map_err(ActionResult::failed)?;
                    mount_script(&mut arguments, script);
                    #[cfg(target_os = "linux")]
                    let (secret, secret_fds) =
                        bubblewrap_secret_files(secret_entries, &mut arguments)
                            .map_err(ActionResult::failed)?;
                    #[cfg(not(target_os = "linux"))]
                    let secret =
                        sandbox_secret_files(secret_entries).map_err(ActionResult::failed)?;
                    secrets = Some(secret);
                    let mut process = Command::new(bwrap);
                    process.args(arguments);
                    // The parent keeps these descriptors close-on-exec, so other
                    // runtimes' folders are never inherited. In the child, after
                    // fork and before exec, move this runtime's folder descriptor
                    // to a one-digit number, move the sealed script to its own
                    // number, and let each secret keep the parent's number: bwrap
                    // reads them through `--bind-fd`, `--ro-bind-fd`, or
                    // `--ro-bind-data` and then closes each one, so no directory
                    // descriptor outlives the sandbox's setup.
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
                                // Every descriptor above standard error is
                                // close-on-exec unless this spawn whitelists
                                // it below; a failure refuses the spawn
                                // instead of letting an inherited descriptor
                                // reach the sandbox.
                                #[cfg(target_os = "linux")]
                                mark_inherited_fds_close_on_exec()?;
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
                                install_secret_fds(&secret_fds)?;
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
                    process.current_dir(effective_cwd);
                    process
                }
            }
        };
        let secrets = match secrets {
            Some(secrets) => secrets,
            None => host_secret_files(secret_entries).map_err(ActionResult::failed)?,
        };
        let mut process = self.configure_shell_command(process, io.env);
        process.envs(secrets.env.iter().cloned());
        #[cfg(target_os = "macos")]
        if let Some(fence) = &seatbelt {
            // The fence allows writes in its own scratch directory only, so a
            // shell that writes a temporary file keeps writing there.
            process.env("TMPDIR", fence.temporary.path());
        }
        if io.session && io.pty.is_none() {
            // A pipe session receives input, so its standard input stays open.
            process.stdin(Stdio::piped());
        }
        #[cfg(unix)]
        self.configure_terminal_session(&mut process, io.pty, io.env)?;
        #[cfg(windows)]
        let _ = io.pty;
        Ok(PreparedShell {
            command: process,
            _secret_files: secrets,
            #[cfg(target_os = "linux")]
            _grant_handles: grant_handles,
            #[cfg(target_os = "macos")]
            _seatbelt: seatbelt,
            #[cfg(windows)]
            _temporary_files: temporary_script.into_iter().collect(),
            #[cfg(windows)]
            sandboxed: !self.full_access,
        })
    }

    /// Makes one command a terminal session's command.
    ///
    /// The terminal's slave is its every standard stream, so an interactive
    /// CLI sees a terminal instead of a pipe, and the child claims the slave
    /// as its controlling terminal between `fork` and `exec`. The TERM default
    /// arrives only when neither the request nor (in full access) the host
    /// environment provides a non-empty `TERM`.
    #[cfg(unix)]
    fn configure_terminal_session(
        &self,
        process: &mut Command,
        pty: Option<&super::pty::Pty>,
        environment: &[(String, String)],
    ) -> Result<(), ActionResult> {
        let Some(pty) = pty else {
            return Ok(());
        };
        process
            .stdin(pty.stdio().map_err(ActionResult::failed)?)
            .stdout(pty.stdio().map_err(ActionResult::failed)?)
            .stderr(pty.stdio().map_err(ActionResult::failed)?);
        let has_term = match environment.iter().rev().find(|(key, _)| key == "TERM") {
            Some((_, value)) => !value.is_empty(),
            None => {
                matches!(self.mode, Mode::Machine { .. })
                    && self.full_access
                    && std::env::var_os("TERM").is_some_and(|value| !value.is_empty())
            }
        };
        if !has_term {
            process.env("TERM", TERM_DEFAULT);
        }
        // SAFETY: the closure runs in the child between `fork` and `exec`,
        // after `Command` has already dup2'd the PTY slave onto standard
        // descriptors 0..=2. Calling `claim_controlling_terminal(0)` only
        // invokes `setsid` and `ioctl(0, TIOCSCTTY, 0)` on fd 0, allocating
        // nothing and never touching higher fds such as bubblewrap's
        // `MOUNT_FD` or `SCRIPT_FD`.
        unsafe {
            process.pre_exec(|| super::pty::claim_controlling_terminal(libc::STDIN_FILENO));
        }
        Ok(())
    }

    /// Applies the common configuration and the request's environment.
    ///
    /// The environment arrives with the request: an action passes the runtime
    /// slot the Space filled for it, and a managed session passes its own
    /// frame's entries, because sessions do not share the shell lock and must
    /// never see another Run's credential.
    fn configure_shell_command(
        &self,
        mut process: Command,
        environment: &[(String, String)],
    ) -> Command {
        #[cfg(windows)]
        let path = self.windows_shell_path(&std::env::var_os("PATH").unwrap_or_default());
        #[cfg(not(windows))]
        let path = self.unix_shell_path(&std::env::var_os("PATH").unwrap_or_default());
        process
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if matches!(self.mode, Mode::Machine { .. }) && self.full_access {
            // Full access runs in the machine user's real terminal environment:
            // keep host variables (HOME/USERPROFILE, proxy, toolchains, SSH
            // agent, locale, etc.), strip daemon-owned `NEHA_*` variables, and
            // expose the Bot's Workspace in `NEHA_WORKSPACE` so Bot CLI
            // downloads land there instead of polluting real `$HOME`.
            for (key, _) in std::env::vars_os() {
                if is_neha_env_key(&key) {
                    process.env_remove(key);
                }
            }
            process.env("PATH", path);
            #[cfg(windows)]
            {
                let fallback_home = super::read_isolation::machine_home()
                    .filter(|path| !path.as_os_str().is_empty())
                    .unwrap_or_else(|| self.root.clone());
                if std::env::var_os("USERPROFILE").is_none_or(|value| value.is_empty()) {
                    process.env("USERPROFILE", &fallback_home);
                }
                if std::env::var_os("HOME").is_none_or(|value| value.is_empty()) {
                    process.env("HOME", &fallback_home);
                }
                if std::env::var_os("TMP").is_none_or(|value| value.is_empty()) {
                    process.env("TMP", std::env::temp_dir());
                }
                if std::env::var_os("TEMP").is_none_or(|value| value.is_empty()) {
                    process.env("TEMP", std::env::temp_dir());
                }
            }
            #[cfg(not(windows))]
            {
                if std::env::var_os("HOME").is_none_or(|value| value.is_empty()) {
                    process.env("HOME", &self.root);
                }
                if std::env::var_os("TMPDIR").is_none_or(|value| value.is_empty()) {
                    process.env("TMPDIR", SANDBOX_TMPDIR);
                }
            }
            // Apply `NEHA_WORKSPACE` after `environment` so no caller or Vault
            // entry can shadow the Bot's workspace destination.
            process
                .envs(environment.iter().cloned())
                .env("NEHA_WORKSPACE", &self.root)
                .kill_on_drop(true);
            return process;
        }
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
            if self.container {
                // The container is the fence, so its shell still needs the
                // image's locale and package-manager layout: `uv`, `npm`,
                // and `pnpm` write their caches and global CLIs under the
                // mounted Workspace, and a restart keeps them. Copy only the
                // exact list below; no daemon variable and no `NEHA_*`
                // secret follows the Worker process into a Bot's shell.
                let lang = std::env::var_os("LANG")
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| OsString::from(CONTAINER_LANG));
                process.env("LANG", lang);
                for key in CONTAINER_SHELL_ENV {
                    if let Some(value) = std::env::var_os(key).filter(|value| !value.is_empty()) {
                        process.env(key, value);
                    }
                }
            }
        }
        process.envs(environment.iter().cloned()).kill_on_drop(true);
        process
    }

    /// The `PATH` a Windows shell or managed process session searches.
    ///
    /// A granted shell keeps only the host `PATH` directories inside its read
    /// allowlist plus discovered toolchain `bin` directories. A full-access
    /// machine shell preserves inherited `PATH` directories in order and
    /// appends discovered toolchain `bin` directories (matching Unix
    /// [`unix_shell_path_for`]) so coding-agent CLIs remain reachable even when
    /// the daemon started with a minimal service `PATH`, always keeping
    /// `cli_dir` first and deduplicated.
    #[cfg(windows)]
    fn windows_shell_path(&self, inherited: &OsStr) -> String {
        self.windows_shell_path_for(inherited, super::read_isolation::machine_home().as_deref())
    }

    #[cfg(windows)]
    fn windows_shell_path_for(&self, inherited: &OsStr, machine_home: Option<&Path>) -> String {
        let mut directories = if self.isolation.is_enabled() && !self.full_access {
            Self::ambient_shell_path(&self.isolation, inherited)
        } else {
            let mut dirs = Vec::new();
            for directory in std::env::split_paths(inherited) {
                Self::push_unique_windows(&mut dirs, directory);
            }
            if matches!(self.mode, Mode::Machine { .. }) && self.full_access {
                let toolchain_roots: Vec<PathBuf> = if self.isolation.is_enabled() {
                    self.isolation.toolchain().to_vec()
                } else {
                    machine_home
                        .map(|home| {
                            super::read_isolation::ReadIsolation::for_home(home)
                                .toolchain()
                                .to_vec()
                        })
                        .unwrap_or_default()
                };
                for root in &toolchain_roots {
                    for directory in Self::toolchain_bin_directories(root) {
                        Self::push_unique_windows(&mut dirs, directory);
                    }
                }
            }
            dirs
        };
        if let Some(directory) = &self.cli_dir {
            directories.retain(|existing| !windows_path_eq(existing, directory));
            directories.insert(0, directory.clone());
        }
        std::env::join_paths(&directories)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| match &self.cli_dir {
                Some(directory) => {
                    format!("{};{}", directory.display(), inherited.to_string_lossy())
                }
                None => inherited.to_string_lossy().into_owned(),
            })
    }

    #[cfg(windows)]
    fn push_unique_windows(directories: &mut Vec<PathBuf>, directory: PathBuf) {
        if directory.as_os_str().is_empty()
            || directories
                .iter()
                .any(|existing| windows_path_eq(existing, &directory))
        {
            return;
        }
        directories.push(directory);
    }

    /// The `PATH` a Unix shell or managed process session searches.
    ///
    /// A Hosted sandbox sees only its fixed CLI directory and system defaults.
    /// A Worker container also searches [`CONTAINER_TOOL_BIN_DIR`], where
    /// `uv tool install` and `npm install -g` put the CLIs they add under the
    /// mounted Workspace.
    /// A granted shell keeps the host's `PATH` entries inside its read
    /// allowlist, plus the system defaults and discovered toolchain `bin`
    /// directories. A full-access or non-isolated shell keeps the host's `PATH`
    /// directories first (after `cli_dir`, if set), appends any missing system
    /// defaults from [`SHELL_PATH`], and appends existing toolchain `bin`
    /// directories so coding-agent CLIs remain reachable even when the daemon
    /// started under systemd, launchd, or a desktop bundle with a minimal
    /// `PATH`.
    #[cfg(not(windows))]
    fn unix_shell_path(&self, inherited: &OsStr) -> String {
        self.unix_shell_path_for(inherited, super::read_isolation::machine_home().as_deref())
    }

    #[cfg(not(windows))]
    fn unix_shell_path_for(&self, inherited: &OsStr, machine_home: Option<&Path>) -> String {
        if self.hosted.is_some() {
            return match &self.cli_dir {
                // The CLI is mounted at a fixed sandbox path, not where it
                // sits on the host.
                Some(_) => format!("{HOSTED_CLI_DIR}:{SHELL_PATH}"),
                None => SHELL_PATH.to_owned(),
            };
        }
        let mut directories = if self.isolation.is_enabled() && !self.full_access {
            // A granted shell searches the machine's PATH only where the Bot
            // may read, plus the version managers' own `bin` directories. It
            // discovers an installed `codex`, `pi`, `claude`, `node`, `cargo`,
            // or `bun` without widening a single read.
            Self::ambient_shell_path(&self.isolation, inherited)
        } else {
            let toolchain_roots: Vec<PathBuf> = if self.isolation.is_enabled() {
                self.isolation.toolchain().to_vec()
            } else if matches!(self.mode, Mode::Machine { .. }) {
                machine_home
                    .map(|home| {
                        super::read_isolation::ReadIsolation::for_home(home)
                            .toolchain()
                            .to_vec()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            Self::unrestricted_shell_path(inherited, &toolchain_roots)
        };
        if self.container {
            // A Worker's shell runs inside its container, where the mounted
            // Workspace is `/workspace`: searching the shared tool directory
            // keeps a CLI `uv tool install` or `npm install -g` added during
            // an earlier run reachable after the container restarts. The
            // shell's own CLI directory still wins below.
            let tool_bin = PathBuf::from(CONTAINER_TOOL_BIN_DIR);
            directories.retain(|existing| existing != &tool_bin);
            directories.insert(0, tool_bin);
        }
        if let Some(directory) = &self.cli_dir {
            directories.retain(|existing| existing != directory);
            directories.insert(0, directory.clone());
        }
        std::env::join_paths(&directories)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| match &self.cli_dir {
                Some(directory) => format!("{}:{SHELL_PATH}", directory.display()),
                None => SHELL_PATH.to_owned(),
            })
    }

    /// The directories a full-access or non-isolated Unix shell searches.
    ///
    /// Preserves non-empty host `PATH` directories in order, appends missing
    /// system defaults from [`SHELL_PATH`], and appends discovered `bin`
    /// directories under `toolchain_roots`, deduplicated.
    #[cfg(not(windows))]
    fn unrestricted_shell_path(inherited: &OsStr, toolchain_roots: &[PathBuf]) -> Vec<PathBuf> {
        let mut directories = Vec::new();
        for directory in std::env::split_paths(inherited) {
            Self::push_unique(&mut directories, directory);
        }
        for directory in std::env::split_paths(SHELL_PATH) {
            Self::push_unique(&mut directories, directory);
        }
        for root in toolchain_roots {
            for directory in Self::toolchain_bin_directories(root) {
                Self::push_unique(&mut directories, directory);
            }
        }
        directories
    }

    /// Appends one non-empty directory to a search path, once.
    #[cfg(not(windows))]
    fn push_unique(directories: &mut Vec<PathBuf>, directory: PathBuf) {
        if directory.as_os_str().is_empty() || directories.contains(&directory) {
            return;
        }
        directories.push(directory);
    }

    /// The directories a granted shell searches for its commands.
    ///
    /// The daemon's own `PATH` is filtered through the same read allowlist the
    /// file tools use, so a directory the Bot may not read never appears. The
    /// fixed system directories every shell needs are kept, and the `bin`
    /// directories below the pure toolchain roots are appended: `nvm`, `mise`,
    /// `asdf`, `pyenv`, `rustup`, `cargo`, `uv`, `pnpm`, `bun`, and `deno` all
    /// install the programs a coding-agent CLI needs under one of them.
    fn ambient_shell_path(isolation: &super::ReadIsolation, inherited: &OsStr) -> Vec<PathBuf> {
        let mut directories = Vec::new();
        for directory in std::env::split_paths(inherited) {
            Self::push_ambient(&mut directories, directory, isolation);
        }
        #[cfg(not(windows))]
        for directory in std::env::split_paths(SHELL_PATH) {
            Self::push_ambient(&mut directories, directory, isolation);
        }
        for root in isolation.toolchain() {
            for directory in Self::toolchain_bin_directories(root) {
                Self::push_ambient(&mut directories, directory, isolation);
            }
        }
        directories
    }

    /// Appends one directory a granted shell may search, once.
    fn push_ambient(
        directories: &mut Vec<PathBuf>,
        directory: PathBuf,
        isolation: &super::ReadIsolation,
    ) {
        if directory.as_os_str().is_empty()
            || directories.contains(&directory)
            || !isolation.allows_ambient_read(&directory)
            || isolation.refuses(&directory)
        {
            return;
        }
        directories.push(directory);
    }

    /// The `bin` directories inside one pure toolchain root.
    fn toolchain_bin_directories(root: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        Self::collect_bin_directories(root, 0, 3, &mut found);
        found
    }

    /// Walks a toolchain root for `bin` directories, three levels deep.
    ///
    /// `rustup` and `pyenv` keep a `bin` two levels down; `nvm`, `mise`, and
    /// `asdf` keep the runtime version below a channel or tool directory, so
    /// its `bin` is three. A depth bound keeps a large install tree from
    /// turning a shell build into a walk of the home directory.
    fn collect_bin_directories(
        directory: &Path,
        depth: usize,
        max: usize,
        found: &mut Vec<PathBuf>,
    ) {
        if depth > max {
            return;
        }
        if directory
            .file_name()
            .is_some_and(|name| name == std::ffi::OsStr::new("bin"))
        {
            found.push(directory.to_path_buf());
            return;
        }
        if directory.file_name().is_some_and(|name| {
            name == std::ffi::OsStr::new("lib") || name == std::ffi::OsStr::new("node_modules")
        }) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(directory) else {
            return;
        };
        let mut children: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        children.sort();
        for child in children {
            Self::collect_bin_directories(&child, depth + 1, max, found);
        }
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
        #[cfg(target_os = "linux")]
        let _grant_handles = shell._grant_handles;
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
            Err(error) => return ActionResult::failed(spawn_failure_message(&error)),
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

    /// Starts one managed process or terminal session.
    ///
    /// Unlike [`run_shell`](LocalRuntime::run_shell) this returns as soon as
    /// the child exists: the streams, the child handle, and the private-file
    /// guards belong to the session that reads and writes them afterwards. A
    /// terminal session does not call `process_group(0)`: the child claims a
    /// session of its own in `pre_exec`, and `setsid` refuses to start one for
    /// a process that is already a process-group leader.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn spawn_session(
        &self,
        command: &str,
        cwd: Option<&str>,
        pty: bool,
        env: &[(String, String)],
        secret_files: &[(String, String)],
    ) -> Result<SessionChild, ActionResult> {
        check_shell_command(command)?;
        #[cfg(unix)]
        let terminal = if pty {
            Some(super::pty::Pty::open().map_err(ActionResult::failed)?)
        } else {
            None
        };
        #[cfg(not(unix))]
        let _ = pty;
        let shell = self.shell_command_with(
            command,
            None,
            ShellIo {
                #[cfg(unix)]
                pty: terminal.as_ref(),
                #[cfg(not(unix))]
                pty: None,
                session: true,
                cwd,
                env,
                secret_files,
            },
        )?;
        let PreparedShell {
            command: mut process,
            _secret_files,
            #[cfg(target_os = "linux")]
            _grant_handles,
            #[cfg(target_os = "macos")]
            _seatbelt,
            #[cfg(windows)]
            _temporary_files,
            #[cfg(windows)]
            sandboxed,
        } = shell;
        let guards = SessionGuards {
            _secret_files,
            #[cfg(target_os = "linux")]
            _grant_handles,
            #[cfg(target_os = "macos")]
            _seatbelt,
            #[cfg(windows)]
            _temporary_files,
            #[cfg(windows)]
            _sandbox: None,
            #[cfg(windows)]
            _temporary: None,
            #[cfg(windows)]
            _lease: None,
        };
        #[cfg(unix)]
        if terminal.is_none() {
            // A pipe session keeps one process group, so an interrupt reaches
            // the session's foreground work and the group kill is complete.
            process.process_group(0);
        }
        #[cfg(windows)]
        if sandboxed {
            return self.spawn_windows_sandbox_session(process, guards).await;
        }
        #[cfg(windows)]
        process.creation_flags(CREATE_SUSPENDED | CREATE_NEW_PROCESS_GROUP);
        #[cfg(windows)]
        let job = match JobObject::create() {
            Some(job) => job,
            None => {
                return Err(ActionResult::failed(
                    "cannot start a session: Windows could not create its process job",
                ));
            }
        };
        let spawned = process.spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => return Err(ActionResult::failed(spawn_failure_message(&error))),
        };
        let pid = match child.id() {
            Some(pid) => pid,
            None => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return Err(ActionResult::failed(
                    "cannot start a session: the Computer returned no process id",
                ));
            }
        };
        #[cfg(windows)]
        {
            let assigned = child.raw_handle().is_some_and(|handle| {
                // SAFETY: `raw_handle` is the live child process handle and the
                // child has not been reaped.
                unsafe { job.assign(handle) }
            });
            if !assigned {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return Err(ActionResult::failed(
                    "cannot start a session: Windows could not put it under its process job",
                ));
            }
            if !JobObject::resume_suspended_child(pid) {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return Err(ActionResult::failed(
                    "cannot start a session: Windows could not resume its process job child",
                ));
            }
        }
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .map(|stream| Box::pin(stream) as super::process::BoxedRead);
        let stderr = child
            .stderr
            .take()
            .map(|stream| Box::pin(stream) as super::process::BoxedRead);
        #[cfg(unix)]
        let terminal = terminal.map(super::pty::Pty::into_master);
        Ok(SessionChild {
            #[cfg(unix)]
            pid,
            wait: SessionWait::Child(child),
            #[cfg(unix)]
            terminal,
            stdin,
            #[cfg(windows)]
            stdin_pipe: None,
            #[cfg(windows)]
            job: Some(job),
            stdout,
            stderr,
            guards,
            #[cfg(target_os = "macos")]
            tree: Some(crate::local::darwin_process::Tree::new(pid)),
        })
    }

    /// Starts one Managed Windows command under the restricted-token fence.
    #[cfg(windows)]
    async fn run_windows_sandbox_shell(&self, process: Command) -> ActionResult {
        let mut process = process;
        let fence = match self.windows_fence(&mut process, "shell").await {
            Ok(fence) => fence,
            Err(result) => return result,
        };
        let mut prepared = match fence.sandbox.spawn(&process) {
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

    /// Starts one Managed Windows pipe session under the restricted-token
    /// fence.
    ///
    /// The fence outlives the spawn because the session keeps running: its
    /// sandbox, temporary directory, and one-off grant lease move into the
    /// session's guards.
    #[cfg(windows)]
    async fn spawn_windows_sandbox_session(
        &self,
        mut process: Command,
        mut guards: SessionGuards,
    ) -> Result<SessionChild, ActionResult> {
        for file in guards._secret_files.files() {
            if let Err(error) = super::windows_sandbox::grant_read_file(&self.root, file.path()) {
                return Err(ActionResult::failed(format!(
                    "cannot let the fenced session read its secret file: {error}"
                )));
            }
        }
        let fence = self.windows_fence(&mut process, "session").await?;
        let mut prepared = match fence.sandbox.spawn(&process) {
            Ok(prepared) => prepared,
            Err(error) => {
                return Err(ActionResult::failed(format!(
                    "cannot start a fenced session: {error}"
                )));
            }
        };
        if let Err(error) = prepared.resume() {
            return Err(ActionResult::failed(format!(
                "cannot start a fenced session: {error}"
            )));
        }
        guards._sandbox = Some(fence.sandbox);
        guards._temporary = Some(fence.temporary);
        guards._lease = fence.lease;
        let running = prepared.into_session_running();
        Ok(SessionChild {
            wait: SessionWait::Boxed(running.wait),
            stdout: running.stdout,
            stderr: running.stderr,
            stdin: None,
            stdin_pipe: running.stdin,
            job: Some(running.job),
            guards,
            #[cfg(target_os = "macos")]
            tree: None,
        })
    }

    /// Builds the restricted-token fence one Windows shell or session runs
    /// under, with its private temporary directory and one-off grant lease.
    #[cfg(windows)]
    async fn windows_fence(
        &self,
        process: &mut Command,
        noun: &str,
    ) -> Result<WindowsFence, ActionResult> {
        let temporary = match tempfile::Builder::new().prefix("neha-shell-").tempdir() {
            Ok(temporary) => temporary,
            Err(error) => {
                return Err(ActionResult::failed(format!(
                    "cannot start a fenced {noun}: {error}"
                )));
            }
        };
        let temporary_path = temporary.path().to_path_buf();
        process
            .env("TMP", &temporary_path)
            .env("TEMP", &temporary_path);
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
                return Err(ActionResult::failed(format!(
                    "the {noun} write root contains a denied path: {}",
                    path.display()
                )));
            }
            let file = match file.try_clone() {
                Ok(file) => file,
                Err(error) => {
                    return Err(ActionResult::failed(format!(
                        "cannot open a fenced write root: {error}"
                    )));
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
                &temporary_path,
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
                return Err(ActionResult::failed(format!(
                    "cannot start a fenced {noun}: {error}"
                )));
            }
            Err(error) => {
                return Err(ActionResult::failed(format!(
                    "cannot start a fenced {noun}: {error}"
                )));
            }
        };
        Ok(WindowsFence {
            sandbox: fenced.0,
            temporary,
            lease: fenced.1,
        })
    }
}

/// The Windows restricted-token fence one shell or session runs under.
#[cfg(windows)]
struct WindowsFence {
    sandbox: super::windows_sandbox::WindowsSandbox,
    /// The private directory the sandbox's temporary files live in.
    temporary: tempfile::TempDir,
    /// The one-off grant label lease the fence holds while the command runs.
    lease: Option<tokio::sync::MutexGuard<'static, ()>>,
}

/// Refuses any symlink or reparse point component between `root` and
/// `normalized`, reporting only the caller-supplied `raw` path on failure.
fn reject_symlinks_below(root: &Path, normalized: &Path, raw: &str) -> Result<(), ActionResult> {
    let Some(relative) = relative_to(normalized, root) else {
        return Err(ActionResult::failed(format!(
            "the working directory must stay inside this Computer's workspace: {raw}"
        )));
    };
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(part) = component else {
            continue;
        };
        current.push(part);
        let metadata = std::fs::symlink_metadata(&current).map_err(|error| {
            ActionResult::failed(format!("cannot open working directory {raw}: {error}"))
        })?;
        if metadata.file_type().is_symlink() || is_reparse_point(&metadata) {
            return Err(ActionResult::failed(format!(
                "the working directory uses a symlink, which is not followed: {raw}"
            )));
        }
    }
    Ok(())
}

/// Canonicalizes `path` and verifies it exists and is a directory, naming only
/// the caller-supplied `raw` path in errors.
fn canonical_existing_dir(path: &Path, raw: &str) -> Result<PathBuf, ActionResult> {
    let resolved = std::fs::canonicalize(path).map_err(|error| {
        ActionResult::failed(format!("cannot open working directory {raw}: {error}"))
    })?;
    #[cfg(windows)]
    let resolved = super::windows_fs::normalize_dos_path(&resolved);
    let metadata = std::fs::metadata(&resolved).map_err(|error| {
        ActionResult::failed(format!("cannot open working directory {raw}: {error}"))
    })?;
    if !metadata.is_dir() {
        return Err(ActionResult::failed(format!(
            "the working directory is not a folder: {raw}"
        )));
    }
    Ok(resolved)
}

/// Rejects Windows UNC (`\\server\share`, `//server/share`, `\/...`, `/\...`),
/// extended (`\\?\...`), device (`\\.\...`), unanchored (`\foo`, `/foo`), and
/// drive-relative (`C:foo`) paths before touching disk so a fenced session can
/// never trigger outbound SMB/NTLMv2 traffic or bypass lexical root checks.
#[cfg(windows)]
fn is_disallowed_windows_cwd(raw: &str, path: &Path) -> bool {
    if matches!(raw.as_bytes(), [b'\\' | b'/', b'\\' | b'/', ..]) {
        return true;
    }
    let mut components = path.components();
    match components.next() {
        Some(std::path::Component::Prefix(prefix)) => {
            if !matches!(prefix.kind(), std::path::Prefix::Disk(_)) {
                return true;
            }
            !matches!(components.next(), Some(std::path::Component::RootDir))
        }
        Some(std::path::Component::RootDir) => true,
        _ => false,
    }
}

/// Returns whether an environment variable name starts with `NEHA_`
/// (ASCII case-insensitive), identifying daemon-owned configuration and
/// secrets that must be stripped from a full-access child shell.
fn is_neha_env_key(key: &OsStr) -> bool {
    key.as_encoded_bytes()
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"NEHA_"))
}

#[cfg(windows)]
fn windows_path_eq(left: &Path, right: &Path) -> bool {
    left == right
        || left
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
}

/// The terminal description a managed terminal session gets when neither the
/// request nor (in full access) the host environment provides a non-empty one.
#[cfg(unix)]
pub(super) const TERM_DEFAULT: &str = "xterm-256color";

/// What one built shell command receives from the request that asked for it.
pub(super) struct ShellIo<'a> {
    /// The terminal the command's standard streams use, for a managed terminal
    /// session; `None` for a pipe action or a pipe session.
    #[cfg(unix)]
    pub(super) pty: Option<&'a super::pty::Pty>,
    #[cfg(not(unix))]
    pub(super) pty: Option<&'a ()>,
    /// Whether this command is a managed session, whose standard input stays
    /// open because the session receives input.
    pub(super) session: bool,
    /// Optional working directory override for a managed session.
    pub(super) cwd: Option<&'a str>,
    /// The environment entries this request adds to the fixed base.
    pub(super) env: &'a [(String, String)],
    /// The file credentials this request adds to the command.
    pub(super) secret_files: &'a [(String, String)],
}

impl<'a> ShellIo<'a> {
    /// The input one ordinary action has: pipes, no terminal, its own
    /// credentials.
    pub(super) fn action(
        env: &'a [(String, String)],
        secret_files: &'a [(String, String)],
    ) -> Self {
        Self {
            pty: None,
            session: false,
            cwd: None,
            env,
            secret_files,
        }
    }
}

/// One spawned managed session: its child, streams, and the guards its command
/// needs for as long as it runs.
///
/// The guards remove this session's private files when the session ends, the
/// same way an action's result drops them; a session that outlives the action
/// that started it must therefore hold them itself.
pub(super) struct SessionChild {
    /// The child's process id, for a Unix process group.
    #[cfg(unix)]
    pub(super) pid: u32,
    /// What reports the session's exit.
    pub(super) wait: SessionWait,
    /// The command's standard output, when it has one.
    pub(super) stdout: Option<super::process::BoxedRead>,
    /// The command's standard error, when it has one.
    pub(super) stderr: Option<super::process::BoxedRead>,
    /// The terminal master this session reads and writes, when it is a
    /// terminal session.
    #[cfg(unix)]
    pub(super) terminal: Option<std::os::fd::OwnedFd>,
    /// The command's standard input, when it is a pipe session.
    pub(super) stdin: Option<tokio::process::ChildStdin>,
    /// The Windows sandbox's standard-input pipe, which is not a tokio child
    /// stream because the sandbox creates it itself.
    #[cfg(windows)]
    pub(super) stdin_pipe: Option<std::fs::File>,
    /// The Windows job that owns the session's whole process tree.
    #[cfg(windows)]
    pub(super) job: Option<crate::win32::JobObject>,
    /// The private files, seatbelt fence, and descriptors this session's
    /// command needs while it runs.
    pub(super) guards: SessionGuards,
    /// The processes observed below the session's leader while it runs.
    ///
    /// Darwin has no subreaper: a descendant that leaves the process group is
    /// reparented to launchd and would escape the group kill unless the tree
    /// was tracked while the session lived.
    #[cfg(target_os = "macos")]
    pub(super) tree: Option<crate::local::darwin_process::Tree>,
}

/// What reports one session's exit.
pub(super) enum SessionWait {
    /// A tokio child the session owns.
    Child(tokio::process::Child),
    /// A wait future the Windows sandbox already built.
    #[cfg(windows)]
    Boxed(super::process::BoxedWait),
}

impl SessionWait {
    /// Ends a leader whose start was refused, while its child handle is held.
    ///
    /// The handle is this process's own unreaped child, so no process id can
    /// be mistaken for it here and its whole tree can still be ended. A child
    /// the leader forked as it died joined the process group after the first
    /// signal went out, so the group is signalled again while the leader is
    /// still unreaped: its process id stays reserved for as long, so the group
    /// it names cannot be another process's.
    #[cfg(unix)]
    pub(super) async fn refuse(self) {
        let Self::Child(mut child) = self;
        if let Some(pid) = child.id() {
            super::process::kill_tree(Some(pid));
            let _ = child.start_kill();
            // The leader is unreaped here, so its process id is reserved and
            // the group it names cannot be another process's: sweep before the
            // wait frees the id.
            super::process::kill_group(Some(pid));
            let _ = child.wait().await;
        }
    }
}

/// The guards one managed session keeps only while its command runs.
pub(super) struct SessionGuards {
    _secret_files: SecretFiles,
    #[cfg(target_os = "linux")]
    _grant_handles: Vec<std::fs::File>,
    /// The Seatbelt fence and writable scratch the command uses while it runs.
    #[cfg(target_os = "macos")]
    _seatbelt: Option<super::seatbelt::Fence>,
    #[cfg(windows)]
    _temporary_files: Vec<TemporaryScript>,
    /// The restricted-token fence the session's command runs under.
    #[cfg(windows)]
    _sandbox: Option<super::windows_sandbox::WindowsSandbox>,
    /// The private directory the sandbox's temporary files live in.
    #[cfg(windows)]
    _temporary: Option<tempfile::TempDir>,
    /// The one-off grant label lease the sandbox holds while the session runs.
    #[cfg(windows)]
    _lease: Option<tokio::sync::MutexGuard<'static, ()>>,
}

/// A built shell command and the private file, if any, that must outlive it.
struct PreparedShell {
    command: Command,
    /// The private files this command's `secret_files` entries name.
    ///
    /// Dropping the guard removes the files, so a shell that finished, failed
    /// to start, or was cancelled all clean up the same way.
    _secret_files: SecretFiles,
    /// Duplicates of granted roots that owned a fixed child number.
    ///
    /// They keep the safe numbers valid until the child that starts bubblewrap
    /// exists; dropping them releases the copies.
    #[cfg(target_os = "linux")]
    _grant_handles: Vec<std::fs::File>,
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
/// ([`FILE_MODE`]), and the shell sees `VAR=<path>`. A bubblewrap shell gets
/// anonymous in-memory files that exist only inside its sandbox; every other
/// shell gets files on disk under a guard this type owns, so the command's
/// exit always removes them: a private directory (its own when the shell has
/// no fence scratch, or a child of a Seatbelt scratch), or the Windows files
/// that unlink themselves.
#[derive(Default)]
struct SecretFiles {
    /// Environment entries naming the files, as the shell must see them.
    env: Vec<(String, String)>,
    /// The private directory this guard created, when it created one.
    ///
    /// A Seatbelt shell's files live in a child directory this guard owns
    /// inside the fence's scratch, so the command's exit removes them.
    #[cfg(unix)]
    #[allow(dead_code)] // Held only so its `Drop` removes the files.
    directory: Option<tempfile::TempDir>,
    /// The anonymous files a bubblewrap shell's secret bytes live in.
    ///
    /// Their descriptors are passed to `--ro-bind-data` as they are: the
    /// parent's numbers are what bubblewrap reads, so the child never renumbers
    /// a descriptor and cannot collide with one the spawn itself opened. The
    /// files stay open until the child that starts bubblewrap exists.
    #[cfg(target_os = "linux")]
    sealed: Vec<std::fs::File>,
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

    /// Writes each entry into a private child directory of the shell's fence
    /// scratch.
    ///
    /// The macOS fence allows reads only under its scratch directory, so a
    /// child directory needs no further mount. This guard still owns that
    /// child, so the command's exit removes the secret files.
    #[cfg(any(test, target_os = "macos"))]
    fn in_directory(directory: &Path, entries: &[(String, String)]) -> Result<Self, String> {
        use std::os::unix::fs::PermissionsExt as _;

        if entries.is_empty() {
            return Ok(Self::default());
        }
        let directory = tempfile::Builder::new()
            .prefix("neha-secrets-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(directory)
            .map_err(|error| format!("cannot create the secret file directory: {error}"))?;
        let env = write_secret_files(directory.path(), entries)?;
        Ok(Self {
            env,
            directory: Some(directory),
            ..Self::default()
        })
    }

    /// Creates one anonymous read-only file per entry and names the sandbox
    /// path each is mounted at.
    ///
    /// No host directory holds the bytes: bubblewrap copies each anonymous file
    /// into the sandbox's own `/tmp` and closes the descriptor during setup, so
    /// a descriptor that a bubblewrap bug did leak would name a sealed file, not
    /// a directory the command could walk out of.
    #[cfg(target_os = "linux")]
    fn sandboxed(entries: &[(String, String)]) -> Result<Self, String> {
        let mut sealed = Vec::with_capacity(entries.len());
        for (_, contents) in entries {
            sealed.push(sealed_secret(contents.as_bytes())?);
        }
        let env = entries
            .iter()
            .enumerate()
            .map(|(index, (variable, _))| {
                (
                    variable.clone(),
                    format!("{SECRET_DIR}/{}", secret_file_name(index)),
                )
            })
            .collect();
        Ok(Self {
            env,
            sealed,
            ..Self::default()
        })
    }

    /// The descriptors bubblewrap reads, in the order the environment names
    /// them.
    #[cfg(target_os = "linux")]
    fn fds(&self) -> Vec<libc::c_int> {
        self.sealed.iter().map(|file| file.as_raw_fd()).collect()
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

/// Checks that this bubblewrap can bind a folder by descriptor.
///
/// `--bind-fd` and `--ro-bind-fd` are what keep a granted folder's descriptor
/// out of the sandbox's command. A bubblewrap without them cannot run a granted
/// shell safely, so the machine is refused here with a message naming the
/// missing options instead of failing at the owner's first granted action.
#[cfg(not(any(windows, target_os = "macos")))]
fn probe_grant_mounts(bwrap: &Path) -> Result<(), String> {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::process::CommandExt as _;

    let directory = tempfile::tempdir()
        .map_err(|error| format!("cannot create a grant probe directory: {error}"))?;
    let writable = std::fs::File::open(directory.path())
        .map_err(|error| format!("cannot open a grant probe directory: {error}"))?;
    let readable = writable
        .try_clone()
        .map_err(|error| format!("cannot duplicate a grant probe descriptor: {error}"))?;
    let writable_fd = writable.as_raw_fd();
    let readable_fd = readable.as_raw_fd();
    let mut process = std::process::Command::new(bwrap);
    process
        .arg("--ro-bind")
        .arg("/")
        .arg("/")
        .arg("--dev")
        .arg("/dev")
        .arg("--proc")
        .arg("/proc")
        .arg("--tmpfs")
        .arg(SANDBOX_TMPDIR)
        .arg("--bind-fd")
        .arg(writable_fd.to_string())
        .arg(format!("{SANDBOX_TMPDIR}/neha-probe-writable"))
        .arg("--ro-bind-fd")
        .arg(readable_fd.to_string())
        .arg(format!("{SANDBOX_TMPDIR}/neha-probe-readable"))
        .arg("--")
        .arg("/bin/sh")
        .arg("-c")
        .arg("true");
    // SAFETY: the closure runs in the child between `fork` and `exec`, where
    // only async-signal-safe calls are allowed; it clears the close-on-exec
    // flag on this probe's own descriptors and allocates nothing. The files
    // stay open in the parent until the child exists.
    unsafe {
        process.pre_exec(move || {
            for fd in [writable_fd, readable_fd] {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let output = process
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("cannot check bubblewrap's grant mounts: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let first = stderr.lines().next().unwrap_or("no error output");
    if stderr.contains("Unknown option") || stderr.contains("--bind-fd") {
        return Err(format!(
            "this bubblewrap cannot mount a folder by descriptor (it needs --bind-fd and --ro-bind-fd; upgrade to bubblewrap 0.10 or newer): {first}"
        ));
    }
    Err(format!("bwrap cannot mount a granted folder: {first}"))
}

/// Starts one empty sandbox, so a Computer never serves a machine where
/// bubblewrap is installed but cannot run.
#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn probe_bwrap(bwrap: &Path, folder: &Path, hidden: &[PathBuf]) -> Result<(), String> {
    check_bwrap_version(bwrap)?;
    probe_grant_mounts(bwrap)?;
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
        pty: false,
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
            hosted_sandbox_args(bwrap, workspace, None, None, &[], false)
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
#[cfg(any(not(any(windows, target_os = "macos")), feature = "test-support"))]
const SYSTEM_READ_ROOTS: [&str; 8] = [
    "/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/opt", "/nix",
];

/// A granted root as the child that starts bubblewrap hands it over: the
/// number of the open directory descriptor, and the sandbox path it appears
/// at.
///
/// The descriptor is inherited by bubblewrap alone: `--bind-fd` and
/// `--ro-bind-fd` read the directory through it and close it during setup, so
/// the command never inherits a host directory descriptor. Binding
/// `/proc/self/fd/<number>` instead would leave that number open in the
/// command, and a shell cannot close a two-digit descriptor.
#[cfg(any(not(any(windows, target_os = "macos")), feature = "test-support"))]
type GrantMount = (i32, PathBuf);

/// The pieces a granted shell's minimal root file system mounts.
#[cfg(any(not(any(windows, target_os = "macos")), feature = "test-support"))]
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
    pub write_roots: &'a [GrantMount],
    /// Read-only grants, bound read-only by descriptor.
    pub read_roots: &'a [GrantMount],
    /// The directory holding this build's CLI, mounted read-only.
    pub cli_dir: Option<&'a Path>,
    /// Whether the command is a terminal session.
    ///
    /// A terminal session's controlling terminal is the daemon's own pseudo-
    /// terminal, so bubblewrap must not start a fresh session: that would drop
    /// the terminal the session exists to serve.
    pub pty: bool,
}

/// Builds bubblewrap arguments from string literals.
#[cfg(any(not(any(windows, target_os = "macos")), feature = "test-support"))]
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
#[cfg(any(not(any(windows, target_os = "macos")), feature = "test-support"))]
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
        if hidden
            .iter()
            .any(|hidden| path_within(root, hidden) || path_within(hidden, root))
        {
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
    ]));
    // A fresh session drops the controlling terminal, so a command cannot
    // reach the daemon's terminal through `/dev/tty` even though it runs on
    // the same machine. A terminal session keeps the controlling terminal it
    // was given: it is the daemon's own pseudo-terminal, not the machine's,
    // and the sandbox would otherwise lose the interface the session exists to
    // serve.
    if !policy.pty {
        arguments.push(OsString::from("--new-session"));
    }
    arguments.push(OsString::from("--die-with-parent"));
    for (descriptor, target) in policy.read_roots {
        arguments.push(OsString::from("--ro-bind-fd"));
        arguments.push(OsString::from(descriptor.to_string()));
        arguments.push(target.as_os_str().to_owned());
        mounted.push(target);
    }
    arguments.push(OsString::from("--bind"));
    arguments.push(policy.source.to_owned());
    arguments.push(policy.folder.as_os_str().to_owned());
    mounted.push(policy.folder);
    for (descriptor, target) in policy.write_roots {
        arguments.push(OsString::from("--bind-fd"));
        arguments.push(OsString::from(descriptor.to_string()));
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
    pty: bool,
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
        ]
        .into_iter()
        .map(OsString::from),
    );
    // A terminal session keeps the controlling terminal the daemon gave it:
    // its own pseudo-terminal, never the machine's. Every other shell starts
    // a fresh session so it cannot reach the daemon's terminal at all.
    if !pty {
        arguments.push(OsString::from("--new-session"));
    }
    arguments.push(OsString::from("--die-with-parent"));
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

/// The roots one granted shell mounts, each named by the open descriptor that
/// keeps its source stable after a rename: write roots, read-only roots, and
/// every descriptor the child must hand to bubblewrap.
#[cfg(not(any(windows, target_os = "macos")))]
type MountedRoots = (Vec<GrantMount>, Vec<GrantMount>, Vec<i32>);

/// Returns a number for a granted root that the child's fixed mounts cannot
/// overwrite.
///
/// The child moves the Bot's folder to `MOUNT_FD` and a script to `SCRIPT_FD`
/// before bubblewrap reads the other descriptors. A granted root that happened
/// to own one of those numbers would be replaced by the folder or the script,
/// so this spawn keeps a duplicate above the one-digit range. `kept` owns every
/// duplicate until the child exists.
#[cfg(target_os = "linux")]
fn safe_grant_descriptor(
    file: &std::fs::File,
    kept: &mut Vec<std::fs::File>,
) -> Result<libc::c_int, String> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _};

    let descriptor = file.as_raw_fd();
    if !matches!(descriptor, MOUNT_FD | SCRIPT_FD) {
        return Ok(descriptor);
    }
    // SAFETY: `F_DUPFD_CLOEXEC` duplicates the live descriptor to a fresh
    // number at or above `MOUNT_FD + 1`; a successful return is owned here.
    let duplicate = unsafe { libc::fcntl(descriptor, libc::F_DUPFD_CLOEXEC, MOUNT_FD + 1) };
    if duplicate < 0 {
        return Err(format!(
            "cannot keep a granted folder's descriptor: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `duplicate` is a fresh descriptor owned by `kept`.
    kept.push(unsafe { std::fs::File::from_raw_fd(duplicate) });
    Ok(duplicate)
}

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

/// Marks every inherited descriptor above standard error close-on-exec in the
/// child that is about to start bubblewrap.
///
/// The sandbox must inherit only the descriptors this spawn whitelists; the
/// daemon's sockets, locks, and other requests' files must never reach a
/// command. `close_range(3, ~0, CLOSE_RANGE_CLOEXEC)` does that in one system
/// call and is async-signal-safe, as `fork` requires. Any failure refuses the
/// spawn: a fallback scan over `RLIMIT_NOFILE` cannot see a descriptor above a
/// limit lowered after that descriptor was opened, so it could leave the very
/// descriptor it was meant to close and still report success.
#[cfg(target_os = "linux")]
fn mark_inherited_fds_close_on_exec() -> std::io::Result<()> {
    close_range_cloexec(libc::SYS_close_range)
}

/// Runs `close_range(3, ~0, CLOSE_RANGE_CLOEXEC)` through `syscall_number`.
///
/// The number is a parameter only so a test can prove the error path without a
/// kernel that lacks `close_range`: a failure must refuse the spawn rather
/// than fall back to an incomplete scan.
#[cfg(target_os = "linux")]
fn close_range_cloexec(syscall_number: libc::c_long) -> std::io::Result<()> {
    // SAFETY: the raw system call only changes this child's descriptor flags
    // and allocates nothing; the parent's flags are untouched.
    let marked = unsafe {
        libc::syscall(
            syscall_number,
            libc::c_long::from(3_i32),
            libc::c_long::from(u32::MAX),
            libc::c_long::from(libc::CLOSE_RANGE_CLOEXEC as libc::c_int),
        )
    };
    if marked < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Adds one action's secret files to a bubblewrap command line as anonymous
/// read-only data mounts.
///
/// The arguments end with the `--` separating bubblewrap's own arguments, and
/// the mounts go last: they land inside the sandbox's own `/tmp`, after the
/// tmpfs that replaced the host's. Each descriptor is the parent's anonymous
/// file, inherited as it is; bubblewrap reads the file and closes the
/// descriptor during setup, so the command inherits none of them.
#[cfg(target_os = "linux")]
fn mount_secret_files(arguments: &mut Vec<OsString>, fds: &[libc::c_int]) {
    if fds.is_empty() {
        return;
    }
    if arguments.last().is_some_and(|last| last == "--") {
        arguments.pop();
    }
    arguments.push(OsString::from("--dir"));
    arguments.push(OsString::from(SECRET_DIR));
    for (index, fd) in fds.iter().enumerate() {
        arguments.push(OsString::from("--perms"));
        arguments.push(OsString::from(format!("0{FILE_MODE:o}")));
        arguments.push(OsString::from("--ro-bind-data"));
        arguments.push(OsString::from(fd.to_string()));
        arguments.push(OsString::from(format!(
            "{SECRET_DIR}/{}",
            secret_file_name(index)
        )));
    }
    arguments.push(OsString::from("--"));
}

/// Lets bubblewrap inherit each secret's anonymous file.
///
/// The hook runs between `fork` and `exec`, where only async-signal-safe calls
/// are allowed: `fcntl` is, and it allocates nothing. The descriptors are the
/// parent's own numbers, opened before the spawn, so clearing their
/// close-on-exec flag cannot collide with a descriptor the spawn itself opened
/// (or with the number the wrapper closes). bubblewrap consumes and closes each
/// `--ro-bind-data` descriptor while it sets the sandbox up; even a bubblewrap
/// that leaked one would leak an anonymous sealed file, never a directory.
#[cfg(target_os = "linux")]
fn install_secret_fds(fds: &[libc::c_int]) -> std::io::Result<()> {
    for fd in fds {
        // SAFETY: every descriptor is inherited from the parent; the call only
        // changes this child's own descriptor table and allocates nothing.
        if unsafe { libc::fcntl(*fd, libc::F_SETFD, 0) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Creates one action's secret files for a bubblewrap shell and adds their
/// mounts to its arguments.
#[cfg(target_os = "linux")]
fn bubblewrap_secret_files(
    entries: &[(String, String)],
    arguments: &mut Vec<OsString>,
) -> Result<(SecretFiles, Vec<libc::c_int>), String> {
    let secret = SecretFiles::sandboxed(entries)?;
    let fds = secret.fds();
    mount_secret_files(arguments, &fds);
    Ok((secret, fds))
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
        done 2>/dev/null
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

/// Creates one anonymous in-memory file holding `bytes` with `mode`, and
/// rewinds it.
///
/// `MFD_CLOEXEC` keeps the descriptor out of every child that is not handed it
/// explicitly; `MFD_ALLOW_SEALING` lets the caller seal the contents against
/// later writes. Nothing on disk ever names the bytes.
#[cfg(target_os = "linux")]
fn private_memfd(name: &std::ffi::CStr, bytes: &[u8], mode: u32) -> Result<std::fs::File, String> {
    use std::io::Write as _;
    use std::os::fd::FromRawFd as _;
    use std::os::unix::fs::PermissionsExt as _;

    // SAFETY: `name` is NUL-terminated and the flags keep the descriptor out
    // of every other child; a successful return is a fresh descriptor owned
    // here.
    let fd =
        unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING) };
    if fd < 0 {
        return Err(format!(
            "cannot create a private file: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `fd` is a fresh descriptor from `memfd_create`, owned here.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    file.write_all(bytes)
        .map_err(|error| format!("cannot write a private file: {error}"))?;
    file.set_permissions(std::fs::Permissions::from_mode(mode))
        .map_err(|error| format!("cannot set a private file's mode: {error}"))?;
    // Bubblewrap reads the descriptor from its start.
    file.seek(SeekFrom::Start(0))
        .map_err(|error| format!("cannot rewind a private file: {error}"))?;
    Ok(file)
}

/// Creates one secret's anonymous file, mode 0600 and sealed against writes.
///
/// A descriptor that did survive into a sandbox would read the same bytes and
/// could not change them, and it names no directory.
#[cfg(target_os = "linux")]
fn sealed_secret(bytes: &[u8]) -> Result<std::fs::File, String> {
    // The child moves the Bot's folder to `MOUNT_FD` and the script to
    // `SCRIPT_FD` before it hands the secrets over, so a secret that already
    // held one of those numbers would be overwritten.
    let file = off_reserved_fds(
        private_memfd(SECRET_MEMFD_NAME, bytes, FILE_MODE)?,
        &[SCRIPT_FD, MOUNT_FD],
    )?;
    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW;
    // SAFETY: `file` is a live memfd created with `MFD_ALLOW_SEALING`; the call
    // only changes that file's seals.
    let sealed = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) };
    if sealed < 0 {
        return Err(format!(
            "cannot seal a private secret file: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(file)
}

/// Moves `file` to a fresh descriptor when it holds one of `reserved`.
///
/// The child that starts the sandbox overwrites a few fixed numbers before
/// bubblewrap reads the files it was handed; a file that already sat on one of
/// them would be replaced by the folder or the script. The copy starts at
/// `MOUNT_FD + 1`, so it never lands on a one-digit number either.
#[cfg(target_os = "linux")]
fn off_reserved_fds(
    file: std::fs::File,
    reserved: &[libc::c_int],
) -> Result<std::fs::File, String> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _};

    if !reserved.contains(&file.as_raw_fd()) {
        return Ok(file);
    }
    // SAFETY: `F_DUPFD_CLOEXEC` duplicates the live descriptor to a fresh
    // number; a successful return is owned by this scope.
    let moved = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, MOUNT_FD + 1) };
    if moved < 0 {
        return Err(format!(
            "cannot keep a private file's descriptor: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `moved` is a fresh descriptor owned here; the original number is
    // closed when the old file is dropped.
    let moved_file = unsafe { std::fs::File::from_raw_fd(moved) };
    drop(file);
    Ok(moved_file)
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
        let file = off_reserved_fds(
            private_memfd(SCRIPT_MEMFD_NAME, bytes, SCRIPT_MODE)?,
            &[SCRIPT_FD, MOUNT_FD],
        )?;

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

/// Explains a shell that failed to start.
///
/// The Linux sandbox hook refuses a spawn whose inherited descriptors it cannot
/// mark; name the missing kernel capability instead of leaving a bare `ENOSYS`.
fn spawn_failure_message(error: &std::io::Error) -> String {
    #[cfg(target_os = "linux")]
    if error.raw_os_error() == Some(libc::ENOSYS) {
        return format!(
            "cannot start the shell: the kernel does not provide close_range(2) with CLOSE_RANGE_CLOEXEC, which the sandbox needs to keep inherited descriptors out ({error})"
        );
    }
    super::process::spawn_error(error)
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

    /// A fence-scratch secret file lives in a child directory this guard owns,
    /// so the command's exit removes it without disturbing the parent scratch.
    #[test]
    fn secret_files_in_a_fence_scratch_release_with_the_command() {
        let scratch = tempfile::tempdir().expect("a fence scratch");

        let files = SecretFiles::in_directory(
            scratch.path(),
            &[("KEY_FILE".to_owned(), "private\\nkey".to_owned())],
        )
        .expect("the secret files are written");
        let secret = PathBuf::from(&files.env[0].1);
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "private\\nkey");
        assert!(secret.starts_with(scratch.path()));
        drop(files);
        assert!(
            !secret.exists(),
            "the command's exit removes its secret file"
        );
        assert!(
            !secret.parent().unwrap().exists(),
            "the command's private directory is removed too"
        );
        assert!(scratch.path().is_dir(), "the fence scratch itself remains");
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
        // A sealed skill script and the sealed secret files both inherit
        // descriptors through the same child hook; one must not overwrite the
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

    /// Whether a host temporary directory the old shape would have created
    /// holds `token` in one of its files.
    ///
    /// The old shape wrote a sandboxed action's secrets under a host
    /// `/tmp/neha-secrets-*` directory until the action ended. The anonymous
    /// file must never appear there, not even while the guard is alive.
    #[cfg(target_os = "linux")]
    fn host_temp_directory_holds(token: &str) -> bool {
        let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
            return false;
        };
        entries.flatten().any(|entry| {
            let path = entry.path();
            let is_secret_directory = path.is_dir()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("neha-secrets-"));
            is_secret_directory
                && std::fs::read_dir(&path).is_ok_and(|files| {
                    files.flatten().any(|file| {
                        std::fs::read_to_string(file.path())
                            .is_ok_and(|contents| contents.contains(token))
                    })
                })
        })
    }

    /// An action's secret bytes, at the time its guard is alive.
    #[cfg(target_os = "linux")]
    const HOST_DIRECTORY_TOKEN: &str = "neha-secret-regression-token";

    #[cfg(target_os = "linux")]
    #[test]
    fn a_sandboxed_secret_is_an_anonymous_sealed_file() {
        use std::io::{Read as _, Write as _};
        use std::os::fd::AsRawFd as _;

        let entries = [(
            "KEY_FILE".to_owned(),
            format!("line one\n{HOST_DIRECTORY_TOKEN}"),
        )];
        let mut arguments = ["--"]
            .into_iter()
            .map(std::ffi::OsString::from)
            .collect::<Vec<_>>();
        let (files, fds) = super::bubblewrap_secret_files(&entries, &mut arguments).unwrap();

        assert_eq!(
            files.env,
            [(
                "KEY_FILE".to_owned(),
                "/tmp/neha-secrets/secret-0".to_owned()
            )]
        );
        assert_eq!(fds.len(), 1, "one descriptor per secret");
        assert!(
            fds[0] != super::SCRIPT_FD && fds[0] != super::MOUNT_FD,
            "the child overwrites the folder and script numbers before it reads a secret"
        );
        assert!(
            !host_temp_directory_holds(HOST_DIRECTORY_TOKEN),
            "the secret must never be written to the host's temporary directory"
        );

        let secret = &files.sealed[0];
        let metadata = secret.metadata().unwrap();
        assert_eq!(
            metadata.permissions().mode() & 0o777,
            0o600,
            "only the sandbox user reads the secret"
        );
        let expected_seals = libc::F_SEAL_WRITE | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW;
        // SAFETY: `secret` is a live memfd created with MFD_ALLOW_SEALING.
        let seals = unsafe { libc::fcntl(secret.as_raw_fd(), libc::F_GET_SEALS) };
        assert_eq!(
            seals & expected_seals,
            expected_seals,
            "the delivered bytes cannot change"
        );
        let mut content = String::new();
        let mut reader = secret;
        reader.read_to_string(&mut content).unwrap();
        assert_eq!(content, "line one\nneha-secret-regression-token");
        assert!(
            secret.try_clone().unwrap().write_all(b"x").is_err(),
            "a sealed secret refuses writes"
        );

        drop(files);
        assert!(
            !host_temp_directory_holds(HOST_DIRECTORY_TOKEN),
            "the guard leaves no host directory behind"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_private_file_moves_off_a_reserved_descriptor() {
        use std::io::Read as _;
        use std::os::fd::AsRawFd as _;

        let file = super::sealed_secret(b"line one").unwrap();
        let original = file.as_raw_fd();
        let moved = super::off_reserved_fds(file, &[original]).unwrap();
        assert_ne!(moved.as_raw_fd(), original, "the reserved number is freed");
        assert!(
            moved.as_raw_fd() > super::MOUNT_FD,
            "the copy is above the one-digit range"
        );
        let mut content = String::new();
        let mut reader = &moved;
        reader.read_to_string(&mut content).unwrap();
        assert_eq!(
            content, "line one",
            "the bytes and the seal survive the move"
        );
    }

    /// Spawns one shell whose parent plants inheritable sentinels on a
    /// one-digit and a two-digit descriptor, then runs `mark` in the child.
    #[cfg(target_os = "linux")]
    fn spawn_with_inherited_sentinels(mark: fn() -> std::io::Result<()>) -> std::process::Output {
        use std::os::fd::AsRawFd as _;
        use std::os::unix::process::CommandExt as _;

        let sentinel = super::private_memfd(c"neha-inherited-sentinel", b"", 0o600).unwrap();
        let source = sentinel.as_raw_fd();
        let mut command = std::process::Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(
                "for fd in /proc/self/fd/*; do \
                 printf '%s -> %s\\n' \"$fd\" \"$(readlink \"$fd\" 2>/dev/null)\"; \
                 done",
            )
            .stdin(std::process::Stdio::null());
        // SAFETY: the closure runs in the child between `fork` and `exec`,
        // where only async-signal-safe calls are allowed; `dup2` and `fcntl`
        // only change this child's own descriptor table and allocate nothing.
        // The sentinel stays open in the parent until the child exists.
        unsafe {
            command.pre_exec(move || {
                // The daemon would inherit these as plain open files; the hook
                // must mark them close-on-exec before the exec closes them.
                for target in [super::SCRIPT_FD, 10] {
                    if source != target && libc::dup2(source, target) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::fcntl(target, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                mark()
            });
        }
        command.output().unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_sandbox_hook_closes_every_inherited_descriptor() {
        // Control: without the hook the planted sentinels really are visible
        // to the command, so the assertion below cannot pass vacuously.
        let unhidden = spawn_with_inherited_sentinels(|| Ok(()));
        assert!(
            unhidden.status.success(),
            "the control child failed: {}",
            String::from_utf8_lossy(&unhidden.stderr)
        );
        let unhidden_listing = String::from_utf8_lossy(&unhidden.stdout);
        assert!(
            unhidden_listing.contains("neha-inherited-sentinel"),
            "the sentinel setup does not leak without the hook: {unhidden_listing}"
        );

        let output = spawn_with_inherited_sentinels(super::mark_inherited_fds_close_on_exec);
        assert!(
            output.status.success(),
            "the child failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let listing = String::from_utf8_lossy(&output.stdout);
        assert!(
            !listing.contains("neha-inherited-sentinel"),
            "an inherited descriptor reached the command: {listing}"
        );
        assert!(
            listing.contains("/proc/self/fd/0"),
            "the command kept its standard descriptors: {listing}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_descriptor_mark_refuses_the_spawn() {
        use std::os::unix::process::CommandExt as _;

        let mut command = std::process::Command::new("/bin/sh");
        command.arg("-c").arg("exit 0");
        // The kernel's `close_range` cannot be made to fail safely, so the test
        // drives the same mark through a system-call number the kernel does not
        // know: the spawn must be refused instead of exec'ing with inherited
        // descriptors.
        // SAFETY: the closure runs between `fork` and `exec` and only makes a
        // failing system call; it allocates nothing.
        let error = unsafe {
            command.pre_exec(|| super::close_range_cloexec(-1));
            command.output()
        }
        .expect_err("a failed descriptor mark must refuse the spawn");
        assert_eq!(
            error.raw_os_error(),
            Some(libc::ENOSYS),
            "the spawn failure keeps the kernel's reason: {error}"
        );
        let message = super::spawn_failure_message(&error);
        assert!(
            message.contains("close_range") && message.contains("CLOSE_RANGE_CLOEXEC"),
            "the failure names the missing capability: {message}"
        );
    }

    /// The test that runs in a dedicated process with inherited sentinels.
    #[cfg(target_os = "linux")]
    const INHERITED_SENTINEL_CHILD: &str = "local::shell::secret_tests::an_inherited_daemon_descriptor_never_reaches_a_sandboxed_command_child";

    /// The environment marker that switches the sentinel child test on.
    #[cfg(target_os = "linux")]
    const INHERITED_SENTINEL_MARKER: &str = "NEHA_INHERITED_FD_CHILD";

    /// Lists every descriptor the command inherited.
    #[cfg(target_os = "linux")]
    const LIST_DESCRIPTORS: &str = r#"
for fd in /proc/self/fd/*; do
    printf '%s -> %s\n' "$fd" "$(readlink "$fd" 2>/dev/null)"
done
printf 'AUDIT-DONE\n'
"#;

    /// Plants one inheritable anonymous file at `descriptor`.
    ///
    /// The dedicated child process owns this descriptor table, so it can place
    /// a sentinel on the one-digit and two-digit numbers a real daemon could
    /// happen to use. The finding is that a spawn must close it at exec, not
    /// which number it chose.
    #[cfg(target_os = "linux")]
    fn plant_inherited_sentinel(descriptor: libc::c_int) -> libc::c_int {
        use std::os::fd::AsRawFd as _;

        let sentinel = super::private_memfd(c"neha-inherited-sentinel", b"", 0o600).unwrap();
        let source = sentinel.as_raw_fd();
        // SAFETY: `descriptor` belongs to this dedicated test process's own
        // descriptor table.
        assert!(
            unsafe { libc::dup2(source, descriptor) } >= 0,
            "cannot plant the inherited sentinel"
        );
        // The daemon's descriptor would not be close-on-exec: the sandbox hook
        // is what keeps it from being inherited.
        assert_eq!(
            unsafe { libc::fcntl(descriptor, libc::F_SETFD, 0) },
            0,
            "cannot make the inherited sentinel inheritable"
        );
        if source == descriptor {
            std::mem::forget(sentinel);
        }
        descriptor
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_inherited_daemon_descriptor_never_reaches_a_sandboxed_command_child() {
        if std::env::var_os(INHERITED_SENTINEL_MARKER).is_none() {
            eprintln!("skipping the inherited-descriptor child; its parent starts it");
            return;
        }
        let low = plant_inherited_sentinel(super::SCRIPT_FD);
        let high = plant_inherited_sentinel(10);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let hosted = super::LocalRuntime::hosted(directory.path().join("workspace"))
                .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a Hosted sandbox");
            let plain = action(&hosted, LIST_DESCRIPTORS).await;
            assert_eq!(
                plain.status,
                crate::action::ActionStatus::Succeeded,
                "{}",
                plain.output.text
            );
            assert!(
                plain.output.text.contains("AUDIT-DONE"),
                "{}",
                plain.output.text
            );
            assert!(
                !plain.output.text.contains("neha-inherited-sentinel"),
                "a plain Hosted command inherited a daemon descriptor: {}",
                plain.output.text
            );

            hosted.set_secret_files(vec![(
                "NEHA_TEST_SECRET_FILE".to_owned(),
                "line one\nline two".to_owned(),
            )]);
            let with_secret = action(
                &hosted,
                &format!("{LIST_DESCRIPTORS}\ncat \"$NEHA_TEST_SECRET_FILE\""),
            )
            .await;
            assert_eq!(
                with_secret.status,
                crate::action::ActionStatus::Succeeded,
                "{}",
                with_secret.output.text
            );
            assert!(
                !with_secret.output.text.contains("neha-inherited-sentinel"),
                "a Hosted secret command inherited a daemon descriptor: {}",
                with_secret.output.text
            );
            assert!(
                with_secret.output.text.contains("line one\nline two"),
                "the secret command still reads its secret: {}",
                with_secret.output.text
            );

            let fenced = super::LocalRuntime::machine(directory.path().join("bot"))
                .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a sandbox");
            let fenced_result = action(&fenced, LIST_DESCRIPTORS).await;
            assert_eq!(
                fenced_result.status,
                crate::action::ActionStatus::Succeeded,
                "{}",
                fenced_result.output.text
            );
            assert!(
                !fenced_result
                    .output
                    .text
                    .contains("neha-inherited-sentinel"),
                "a Fenced command inherited a daemon descriptor: {}",
                fenced_result.output.text
            );
        });
        // SAFETY: the descriptors belong to this dedicated process.
        for descriptor in [low, high] {
            assert_eq!(unsafe { libc::close(descriptor) }, 0);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_inherited_daemon_descriptor_never_reaches_a_sandboxed_command() {
        if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
            eprintln!("skipping the inherited-descriptor test: NEHA_TEST_BWRAP is not set");
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", INHERITED_SENTINEL_CHILD, "--nocapture"])
            .env(INHERITED_SENTINEL_MARKER, "1")
            .env("NEHA_TEST_BWRAP", "1")
            .output()
            .expect("the test binary can start its sentinel child");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "the sentinel child failed:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            stdout.contains("1 passed"),
            "the sentinel child did not run its check:\n{stdout}"
        );
    }

    /// A shell snippet that reports every descriptor outside the standard
    /// three and tries to write a host file through each of them.
    ///
    /// A descriptor that names a host directory shows up as `OPEN`; a write
    /// through one that succeeded shows up as `ESCAPED`. The directory handle
    /// the glob itself opens is under `/proc` and is not a host descriptor.
    #[cfg(target_os = "linux")]
    const DESCRIPTOR_AUDIT: &str = r#"
for fd in /proc/self/fd/[0-9]*; do
    number=${fd##*/}
    [ "$number" -le 3 ] && continue
    target=$(readlink "$fd" 2>/dev/null || true)
    case "$target" in
        /proc/*) ;;
        *) printf 'OPEN %s %s\n' "$number" "$target" ;;
    esac
    if printf pwned > "$fd/neha-escape-$number" 2>/dev/null; then
        printf 'ESCAPED %s\n' "$number"
    fi
    if printf pwned > "$fd/../neha-escape-parent-$number" 2>/dev/null; then
        printf 'ESCAPED-PARENT %s\n' "$number"
    fi
done
printf 'AUDIT-DONE\n'
"#;

    /// Runs one secret-bearing command while watching the host's temporary
    /// directory for the secret's bytes.
    ///
    /// The old shape kept a sandboxed action's secrets in a host directory
    /// while the action's guard lived, and the guard removes that directory
    /// when the action ends. Checking only afterwards would miss it, so the
    /// command sleeps first and the watcher reports whether it ever saw the
    /// token on the host.
    #[cfg(target_os = "linux")]
    async fn run_watching_host_temp(
        runtime: &super::LocalRuntime,
        command: &str,
        token: &str,
    ) -> (crate::action::ActionResult, bool) {
        let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
        let watched = token.to_owned();
        let watcher = tokio::spawn(async move {
            loop {
                if host_temp_directory_holds(&watched) {
                    return true;
                }
                tokio::select! {
                    _ = &mut stopped => return false,
                    _ = tokio::time::sleep(std::time::Duration::from_millis(10)) => {}
                }
            }
        });
        let result = action(runtime, command).await;
        let _ = stop.send(());
        let seen = watcher.await.unwrap();
        (result, seen)
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_fenced_action_keeps_no_secret_descriptor() {
        let Some((_directory, runtime)) = fenced_runtime() else {
            return;
        };
        let token = "neha-fenced-secret-token";
        runtime.set_secret_files(vec![(
            "NEHA_TEST_SECRET_FILE".to_owned(),
            format!("line one\n{token}"),
        )]);
        // The sleep leaves the action running while the host's temporary
        // directory is watched.
        let command = format!("sleep 1\n{DESCRIPTOR_AUDIT}\ncat \"$NEHA_TEST_SECRET_FILE\"");
        let (result, seen_on_host) = run_watching_host_temp(&runtime, &command, token).await;
        assert_eq!(
            result.status,
            crate::action::ActionStatus::Succeeded,
            "{}",
            result.output.text
        );
        assert!(
            !result.output.text.contains("OPEN "),
            "a host directory descriptor stayed in the sandbox: {}",
            result.output.text
        );
        assert!(
            !result.output.text.contains("ESCAPED"),
            "a leftover descriptor wrote a host file: {}",
            result.output.text
        );
        assert!(
            result.output.text.contains(token),
            "the action still reads its secret: {}",
            result.output.text
        );
        assert!(
            !seen_on_host,
            "the secret reached a host directory while the action ran"
        );
        assert!(
            !host_temp_directory_holds(token),
            "the secret never reaches a host directory"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_hosted_action_keeps_no_secret_descriptor() {
        if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
            eprintln!("skipping the hosted descriptor test: NEHA_TEST_BWRAP is not set");
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let runtime = super::LocalRuntime::hosted(directory.path().join("workspace"))
            .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a Hosted sandbox");
        let token = "neha-hosted-secret-token";
        runtime.set_secret_files(vec![(
            "NEHA_TEST_SECRET_FILE".to_owned(),
            format!("line one\n{token}"),
        )]);
        let command = format!("sleep 1\n{DESCRIPTOR_AUDIT}\ncat \"$NEHA_TEST_SECRET_FILE\"");
        let (result, seen_on_host) = run_watching_host_temp(&runtime, &command, token).await;
        assert_eq!(
            result.status,
            crate::action::ActionStatus::Succeeded,
            "{}",
            result.output.text
        );
        assert!(
            !result.output.text.contains("OPEN "),
            "a host directory descriptor stayed in the sandbox: {}",
            result.output.text
        );
        assert!(
            !result.output.text.contains("ESCAPED"),
            "a leftover descriptor wrote a host file: {}",
            result.output.text
        );
        assert!(
            result.output.text.contains(token),
            "the action still reads its secret: {}",
            result.output.text
        );
        assert!(
            !seen_on_host,
            "the secret reached a host directory while the action ran"
        );
        assert!(
            !host_temp_directory_holds(token),
            "the secret never reaches a host directory"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_hosted_skill_script_reads_its_secret_file() {
        if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
            eprintln!("skipping the hosted script test: NEHA_TEST_BWRAP is not set");
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let runtime = super::LocalRuntime::hosted(directory.path().join("workspace"))
            .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a Hosted sandbox");
        runtime.set_secret_files(vec![(
            "NEHA_TEST_SECRET_FILE".to_owned(),
            "line one\nline two".to_owned(),
        )]);
        // A sealed skill script and a sealed secret both inherit descriptors
        // through the same child hook; one must not overwrite the other.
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
    async fn a_fenced_action_keeps_no_grant_descriptor() {
        let Some((directory, runtime)) = fenced_runtime() else {
            return;
        };
        let writable = directory.path().join("writable");
        let readable = directory.path().join("readable");
        std::fs::create_dir(&writable).unwrap();
        std::fs::create_dir(&readable).unwrap();
        std::fs::write(readable.join("marker.txt"), "readable").unwrap();
        let write_grant = writable.to_string_lossy().into_owned();
        let read_grant = readable.to_string_lossy().into_owned();
        let runtime = runtime
            .with_request_access(
                false,
                std::slice::from_ref(&write_grant),
                std::slice::from_ref(&read_grant),
                None,
                Some(std::slice::from_ref(&write_grant)),
                Some(std::slice::from_ref(&read_grant)),
            )
            .unwrap();
        let command = format!(
            "{DESCRIPTOR_AUDIT}\nprintf through-mount > {writable}/mounted.txt\ncat {readable}/marker.txt",
            writable = writable.display(),
            readable = readable.display()
        );
        let result = action(&runtime, &command).await;
        assert_eq!(
            result.status,
            crate::action::ActionStatus::Succeeded,
            "{}",
            result.output.text
        );
        assert!(
            !result.output.text.contains("OPEN "),
            "a grant directory descriptor stayed in the sandbox: {}",
            result.output.text
        );
        assert!(
            !result.output.text.contains("ESCAPED"),
            "a leftover grant descriptor wrote a host file: {}",
            result.output.text
        );
        assert_eq!(
            std::fs::read_to_string(readable.join("marker.txt")).unwrap(),
            "readable",
            "the read-only grant is still mounted"
        );
        assert_eq!(
            std::fs::read_to_string(writable.join("mounted.txt")).unwrap(),
            "through-mount",
            "the writable grant is still mounted"
        );
        let mut names: Vec<String> = std::fs::read_dir(directory.path())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["bot", "readable", "writable"],
            "a leftover grant descriptor wrote outside its grant"
        );
        let mut writable_names: Vec<String> = std::fs::read_dir(&writable)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        writable_names.sort();
        assert_eq!(
            writable_names,
            ["mounted.txt"],
            "nothing was written through a descriptor"
        );
        let mut readable_names: Vec<String> = std::fs::read_dir(&readable)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        readable_names.sort();
        assert_eq!(
            readable_names,
            ["marker.txt"],
            "a read-only grant stayed read-only"
        );
    }
}

/// The bubblewrap argument list an action's secret files add.
#[cfg(all(test, target_os = "linux"))]
mod secret_mount_tests {
    use std::ffi::OsString;

    use super::mount_secret_files;

    #[test]
    fn every_secret_is_an_anonymous_read_only_mount() {
        let mut arguments = ["--tmpfs", "/tmp", "--"]
            .into_iter()
            .map(OsString::from)
            .collect::<Vec<_>>();
        mount_secret_files(&mut arguments, &[12, 13]);
        assert_eq!(
            arguments,
            [
                "--tmpfs",
                "/tmp",
                "--dir",
                "/tmp/neha-secrets",
                "--perms",
                "0600",
                "--ro-bind-data",
                "12",
                "/tmp/neha-secrets/secret-0",
                "--perms",
                "0600",
                "--ro-bind-data",
                "13",
                "/tmp/neha-secrets/secret-1",
                "--"
            ]
            .into_iter()
            .map(OsString::from)
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn no_secret_adds_no_mount() {
        let mut arguments = ["--"].into_iter().map(OsString::from).collect::<Vec<_>>();
        mount_secret_files(&mut arguments, &[]);
        assert_eq!(arguments, [OsString::from("--")]);
    }
}

#[cfg(all(test, not(any(windows, target_os = "macos"))))]
mod session_sandbox_tests {
    use std::path::Path;

    use super::{GrantedSandbox, sandbox_args};

    /// Builds one sandbox's arguments with, or without, a terminal session.
    fn arguments(pty: bool) -> Vec<std::ffi::OsString> {
        sandbox_args(&GrantedSandbox {
            source: Path::new("/tmp").as_os_str(),
            folder: Path::new("/tmp"),
            cwd: Path::new("/tmp"),
            system_hidden: &[],
            denied: &[],
            protected: &[],
            toolchain: &[],
            write_roots: &[],
            read_roots: &[],
            cli_dir: None,
            pty,
        })
        .expect("the test's resolver layout is mountable")
    }

    #[test]
    fn a_terminal_session_keeps_its_controlling_terminal() {
        let terminal = arguments(true);
        assert!(
            !terminal.iter().any(|argument| argument == "--new-session"),
            "a terminal session keeps the daemon's pseudo-terminal"
        );
        let pipe = arguments(false);
        assert!(
            pipe.iter().any(|argument| argument == "--new-session"),
            "a pipe session still drops the daemon's terminal"
        );
    }

    #[test]
    fn sandbox_skips_toolchain_roots_overlapping_hidden_paths() {
        let fixture = tempfile::tempdir().unwrap();
        let safe = fixture.path().join("safe-bin");
        let hidden_exact = fixture.path().join("hidden-exact");
        let hidden_parent = fixture.path().join("hidden-parent");
        let hidden_child = hidden_parent.join("bin");
        let toolchain_with_secret = fixture.path().join("pkg");
        let secret_inside = toolchain_with_secret.join("secret");
        for dir in [&safe, &hidden_exact, &hidden_child, &secret_inside] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let toolchain = [
            safe.clone(),
            hidden_exact.clone(),
            hidden_child.clone(),
            toolchain_with_secret.clone(),
        ];
        let arguments = sandbox_args(&GrantedSandbox {
            source: Path::new("/tmp").as_os_str(),
            folder: Path::new("/tmp"),
            cwd: Path::new("/tmp"),
            system_hidden: std::slice::from_ref(&hidden_exact),
            denied: std::slice::from_ref(&hidden_parent),
            protected: std::slice::from_ref(&secret_inside),
            toolchain: &toolchain,
            write_roots: &[],
            read_roots: &[],
            cli_dir: None,
            pty: false,
        })
        .expect("the test's resolver layout is mountable");

        let is_bound = |path: &Path| {
            arguments
                .windows(3)
                .any(|triple| triple[0] == "--ro-bind" && triple[1] == path.as_os_str())
        };
        assert!(is_bound(&safe), "non-overlapping toolchain stays mounted");
        assert!(!is_bound(&hidden_exact), "exact hidden root is skipped");
        assert!(!is_bound(&hidden_child), "child of hidden root is skipped");
        assert!(
            !is_bound(&toolchain_with_secret),
            "ancestor of hidden root is skipped"
        );
    }
}

/// The PATH a granted or full-access shell searches.
#[cfg(all(test, unix))]
mod path_tests {
    use std::ffi::OsStr;
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::path::{Path, PathBuf};

    use tokio::io::AsyncReadExt as _;

    use super::super::ReadIsolation;
    use super::{LocalRuntime, SHELL_PATH, SessionWait};

    #[test]
    fn version_manager_bins_join_the_path_without_widening_reads() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("home");
        for relative in [
            ".nvm/versions/node/v20.1.0/bin",
            ".mise/installs/node/20/bin",
            ".cargo/bin",
            ".local/bin",
            ".local/lib/node_modules/codex/bin",
            ".pi/agent/bin",
            ".hermes/node/bin",
            ".hermes/node/lib/node_modules/npm/bin",
            ".ssh",
        ] {
            std::fs::create_dir_all(home.join(relative)).unwrap();
        }
        std::fs::write(home.join(".hermes/node/bin/node"), "#!/bin/sh\n").unwrap();
        symlink(
            home.join(".hermes/node/bin/node"),
            home.join(".local/bin/node"),
        )
        .unwrap();
        let home = std::fs::canonicalize(&home).unwrap();
        let isolation = ReadIsolation::for_home(&home);
        let inherited = format!(
            "/usr/bin:{}:{}:{}",
            home.join(".nvm/versions/node/v20.1.0/bin").display(),
            home.join(".ssh").display(),
            home.display()
        );
        let directories = LocalRuntime::ambient_shell_path(&isolation, OsStr::new(&inherited));
        let shown: Vec<String> = directories
            .iter()
            .map(|path| path.display().to_string())
            .collect();

        assert!(
            directories.iter().any(|path| path == Path::new("/usr/bin")),
            "{shown:?}"
        );
        // The version managers' and symlinked runtimes' `bin` directories are
        // appended even though the daemon's PATH does not name every one.
        for expected in [
            ".nvm/versions/node/v20.1.0/bin",
            ".mise/installs/node/20/bin",
            ".cargo/bin",
            ".local/bin",
            ".pi/agent/bin",
            ".hermes/node/bin",
        ] {
            assert!(
                directories.iter().any(|path| path == &home.join(expected)),
                "{expected} missing: {shown:?}"
            );
        }
        // Library roots, protected stores, and the home itself never enter PATH.
        assert!(!directories.iter().any(|path| path == &home.join(".ssh")));
        assert!(!directories.iter().any(|path| path == &home));
        assert!(
            !directories
                .iter()
                .any(|path| path == &home.join(".local/lib/node_modules/codex/bin")),
            "internal package bin under .local/lib leaked into PATH: {shown:?}"
        );
        assert!(
            !directories
                .iter()
                .any(|path| path == &home.join(".hermes/node/lib/node_modules/npm/bin")),
            "internal package bin under lib/ leaked into PATH: {shown:?}"
        );
    }

    #[test]
    fn full_access_unix_path_preserves_host_dirs_discovers_clis_and_keeps_cli_dir_first() {
        let fixture = tempfile::tempdir().unwrap();
        let workspace_dir = fixture.path().join("workspace");
        let home = fixture.path().join("home");
        let cli_dir = fixture.path().join("neha-cli");
        let custom_host_bin = fixture.path().join("custom-host-bin");
        for dir in [
            &workspace_dir,
            &cli_dir,
            &custom_host_bin,
            &home.join(".local/bin"),
            &home.join(".local/lib/node_modules/codex/bin"),
            &home.join(".pi/agent/bin"),
            &home.join(".nvm/versions/node/v22.0.0/bin"),
            &home.join(".hermes/node/bin"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(home.join(".hermes/node/bin/node"), "#!/bin/sh\n").unwrap();
        symlink(
            home.join(".hermes/node/bin/node"),
            home.join(".local/bin/node"),
        )
        .unwrap();
        let home = std::fs::canonicalize(&home).unwrap();
        let cli_dir = std::fs::canonicalize(&cli_dir).unwrap();
        let custom_host_bin = std::fs::canonicalize(&custom_host_bin).unwrap();

        let workspace = LocalRuntime::open_workspace(&workspace_dir).unwrap();
        let mut runtime = LocalRuntime::full_access(&workspace, "bot-1")
            .unwrap()
            .with_read_isolation(ReadIsolation::for_home(&home));
        runtime.cli_dir = Some(cli_dir.clone());

        // Host PATH includes a custom directory outside toolchain roots, a
        // duplicate of `cli_dir`, and an empty component (which must not become
        // an implicit `.` in PATH).
        let inherited = format!(
            "{}::/usr/bin:{}",
            custom_host_bin.display(),
            cli_dir.display()
        );
        let built = runtime.unix_shell_path(OsStr::new(&inherited));
        let directories: Vec<PathBuf> = std::env::split_paths(&built).collect();

        assert_eq!(
            directories.first(),
            Some(&cli_dir),
            "cli_dir must be first: {directories:?}"
        );
        assert_eq!(
            directories.iter().filter(|dir| *dir == &cli_dir).count(),
            1,
            "cli_dir must not be duplicated: {directories:?}"
        );
        assert!(
            !directories.iter().any(|dir| dir.as_os_str().is_empty()),
            "empty PATH segments must be skipped: {directories:?}"
        );
        assert_eq!(
            directories.get(1),
            Some(&custom_host_bin),
            "host PATH directories must follow cli_dir in order: {directories:?}"
        );
        for fallback in std::env::split_paths(SHELL_PATH) {
            assert!(
                directories.contains(&fallback),
                "SHELL_PATH fallback {} missing: {directories:?}",
                fallback.display()
            );
        }
        for expected in [
            ".local/bin",
            ".pi/agent/bin",
            ".nvm/versions/node/v22.0.0/bin",
            ".hermes/node/bin",
        ] {
            assert!(
                directories.contains(&home.join(expected)),
                "{expected} missing from full-access PATH: {directories:?}"
            );
        }
        assert!(
            !directories.contains(&home.join(".local/lib/node_modules/codex/bin")),
            ".local/lib internals must not join PATH: {directories:?}"
        );
    }

    #[test]
    fn full_access_without_read_isolation_discovers_symlinked_runtimes_in_path() {
        let fixture = tempfile::tempdir().unwrap();
        let workspace_dir = fixture.path().join("workspace");
        let home = fixture.path().join("home");
        for dir in [
            &workspace_dir,
            &home.join(".local/bin"),
            &home.join(".pi/agent/bin"),
            &home.join(".hermes/node/bin"),
            &home.join(".hermes/node/lib/node_modules/npm/bin"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(home.join(".hermes/node/bin/node"), "#!/bin/sh\n").unwrap();
        symlink(
            home.join(".hermes/node/bin/node"),
            home.join(".local/bin/node"),
        )
        .unwrap();
        let home = std::fs::canonicalize(&home).unwrap();

        let workspace = LocalRuntime::open_workspace(&workspace_dir).unwrap();
        // Production `resident.rs` constructs full-access runtimes without
        // attaching `ReadIsolation`; PATH discovery must still resolve
        // symlinked runtimes under `$HOME`.
        let runtime = LocalRuntime::full_access(&workspace, "bot-1").unwrap();
        assert!(!runtime.isolation.is_enabled());

        let built = runtime.unix_shell_path_for(OsStr::new("/usr/bin"), Some(&home));
        let directories: Vec<PathBuf> = std::env::split_paths(&built).collect();
        for expected in [".local/bin", ".pi/agent/bin", ".hermes/node/bin"] {
            assert!(
                directories.contains(&home.join(expected)),
                "{expected} missing from full-access PATH without isolation: {directories:?}"
            );
        }
        assert!(
            !directories.contains(&home.join(".hermes/node/lib/node_modules/npm/bin")),
            "internal lib/node_modules bin must not join PATH: {directories:?}"
        );
    }

    #[tokio::test]
    async fn full_access_shell_and_process_start_discover_installed_clis_and_prefer_cli_dir() {
        let fixture = tempfile::tempdir().unwrap();
        let workspace_dir = fixture.path().join("workspace");
        let home = fixture.path().join("home");
        let cli_dir = fixture.path().join("neha-cli");
        for dir in [
            &workspace_dir,
            &cli_dir,
            &home.join(".local/bin"),
            &home.join(".pi/agent/bin"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let write_executable = |path: PathBuf, body: &str| {
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        write_executable(
            cli_dir.join("neha-test-cli"),
            "#!/bin/sh\necho from-cli-dir\n",
        );
        write_executable(
            home.join(".local/bin/neha-test-cli"),
            "#!/bin/sh\necho from-local-bin\n",
        );
        write_executable(
            home.join(".local/bin/neha-test-codex"),
            "#!/bin/sh\necho codex-ok\n",
        );
        write_executable(
            home.join(".pi/agent/bin/neha-test-pi"),
            "#!/bin/sh\necho pi-ok\n",
        );

        let home = std::fs::canonicalize(&home).unwrap();
        let cli_dir = std::fs::canonicalize(&cli_dir).unwrap();
        let workspace = LocalRuntime::open_workspace(&workspace_dir).unwrap();
        let mut runtime = LocalRuntime::full_access(&workspace, "bot-1")
            .unwrap()
            .with_read_isolation(ReadIsolation::for_home(&home));
        runtime.cli_dir = Some(cli_dir);

        let command = "neha-test-cli && neha-test-codex && neha-test-pi";
        let shell_result = runtime.shell(command).await;
        assert_eq!(
            shell_result.status,
            crate::action::ActionStatus::Succeeded,
            "{shell_result:?}"
        );
        for marker in ["from-cli-dir", "codex-ok", "pi-ok"] {
            assert!(
                shell_result.output.text.contains(marker),
                "shell output missing {marker}: {}",
                shell_result.output.text
            );
        }

        // `process_start` uses `spawn_session` -> `shell_command_with` ->
        // `configure_shell_command`, so it must see the exact same PATH.
        let mut session = runtime
            .spawn_session(command, None, false, &[], &[])
            .await
            .expect("full-access process session spawns");
        let mut stdout = String::new();
        if let Some(mut reader) = session.stdout.take() {
            reader.read_to_string(&mut stdout).await.unwrap();
        }
        let SessionWait::Child(mut child) = session.wait;
        let status = child.wait().await.unwrap();
        assert!(status.success(), "session failed ({status}): {stdout}");
        for marker in ["from-cli-dir", "codex-ok", "pi-ok"] {
            assert!(
                stdout.contains(marker),
                "process session output missing {marker}: {stdout}"
            );
        }
    }

    #[tokio::test]
    async fn full_access_preserves_host_terminal_env_strips_neha_vars_and_sets_workspace() {
        // Unique variable names: non-NEHA dev/proxy vars must survive, while
        // every `NEHA_*` (any ASCII case) from the daemon's environment must be
        // stripped and replaced only by `NEHA_WORKSPACE` + `io.env`.
        const HOST_PROXY_VAR: &str = "HTTPS_PROXY_NEHA_FULL_ACCESS_TEST";
        const HOST_DEV_VAR: &str = "CARGO_REGISTRIES_NEHA_FULL_ACCESS_TEST";
        const STRIP_UPPER: &str = "NEHA_MASTER_KEY_FULL_ACCESS_TEST";
        const STRIP_LOWER: &str = "neha_provider_key_full_access_test";
        // SAFETY: uniquely named test env vars restored before returning.
        unsafe {
            std::env::set_var(HOST_PROXY_VAR, "http://127.0.0.1:7890");
            std::env::set_var(HOST_DEV_VAR, "custom-registry");
            std::env::set_var(STRIP_UPPER, "daemon-master-secret");
            std::env::set_var(STRIP_LOWER, "daemon-lower-secret");
        }
        let host_home = std::env::var("HOME").ok().filter(|value| !value.is_empty());

        let fixture = tempfile::tempdir().unwrap();
        let workspace_dir = fixture.path().join("workspace");
        let workspace = LocalRuntime::open_workspace(&workspace_dir).unwrap();
        let runtime = LocalRuntime::full_access(&workspace, "bot-1")
            .unwrap()
            .with_env(vec![
                ("NEHA_BOT_TOKEN".to_owned(), "run-bot-token".to_owned()),
                ("CUSTOM_IO_VAR".to_owned(), "from-io-env".to_owned()),
                (
                    "NEHA_WORKSPACE".to_owned(),
                    "/shadowed-caller-workspace".to_owned(),
                ),
            ]);

        let command = format!(
            "printf 'HOME=%s\\nWS=%s\\nPROXY=%s\\nDEV=%s\\nUPPER=%s\\nLOWER=%s\\nTOKEN=%s\\nIO=%s\\n' \
             \"$HOME\" \"$NEHA_WORKSPACE\" \"${HOST_PROXY_VAR}\" \"${HOST_DEV_VAR}\" \
             \"${STRIP_UPPER}\" \"${STRIP_LOWER}\" \"$NEHA_BOT_TOKEN\" \"$CUSTOM_IO_VAR\""
        );
        let shell_result = runtime.shell(&command).await;
        // Also verify a Managed (non-full-access) runtime still clears env and
        // isolates HOME to its workspace.
        let managed_dir = fixture.path().join("managed");
        let managed = LocalRuntime::new(&managed_dir).unwrap();
        let managed_result = managed.shell(&command).await;

        // SAFETY: remove the uniquely named test env vars.
        unsafe {
            std::env::remove_var(HOST_PROXY_VAR);
            std::env::remove_var(HOST_DEV_VAR);
            std::env::remove_var(STRIP_UPPER);
            std::env::remove_var(STRIP_LOWER);
        }

        assert_eq!(
            shell_result.status,
            crate::action::ActionStatus::Succeeded,
            "{shell_result:?}"
        );
        let out = &shell_result.output.shell.as_ref().unwrap().stdout;
        if let Some(expected_home) = &host_home {
            assert!(
                out.contains(&format!("HOME={expected_home}\n")),
                "full access must preserve host HOME ({expected_home}): {out}"
            );
            assert_ne!(
                Path::new(expected_home),
                runtime.workspace(),
                "test fixture workspace must differ from host HOME"
            );
        }
        assert!(
            out.contains(&format!("WS={}\n", runtime.workspace().display())),
            "full access must set NEHA_WORKSPACE to bot root: {out}"
        );
        assert!(
            out.contains("PROXY=http://127.0.0.1:7890\n"),
            "full access must preserve host proxy var: {out}"
        );
        assert!(
            out.contains("DEV=custom-registry\n"),
            "full access must preserve host dev var: {out}"
        );
        assert!(
            out.contains("UPPER=\n"),
            "full access must strip NEHA_* host var: {out}"
        );
        assert!(
            out.contains("LOWER=\n"),
            "full access must strip lowercase neha_* host var: {out}"
        );
        assert!(
            out.contains("TOKEN=run-bot-token\n"),
            "full access must inject io.env NEHA_BOT_TOKEN: {out}"
        );
        assert!(
            out.contains("IO=from-io-env\n"),
            "full access must inject io.env entries: {out}"
        );

        assert_eq!(
            managed_result.status,
            crate::action::ActionStatus::Succeeded,
            "{managed_result:?}"
        );
        let managed_out = &managed_result.output.shell.as_ref().unwrap().stdout;
        assert!(
            managed_out.contains(&format!("HOME={}\n", managed.workspace().display())),
            "managed runtime keeps HOME pinned to workspace: {managed_out}"
        );
        assert!(
            managed_out.contains("WS=\n") && managed_out.contains("PROXY=\n"),
            "managed runtime keeps cleared environment: {managed_out}"
        );

        // Full-access terminal session preserves a non-empty inherited TERM, or
        // falls back to TERM_DEFAULT when absent/empty, while explicit io.env
        // TERM still wins.
        let expected_term = std::env::var("TERM")
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| super::TERM_DEFAULT.to_owned());
        let manager = super::super::ProcessManager::new();
        let owner = super::super::ProcessOwner {
            bot: "bot-1",
            run: "run-term",
        };
        let started = manager
            .start_now(
                &runtime,
                super::super::ProcessStartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "printf 'TERM=%s\\n' \"$TERM\"",
                    cwd: None,
                    pty: true,
                    wait: std::time::Duration::ZERO,
                    env: &[],
                    secret_files: &[],
                    background: false,
                    owner_key: None,
                    label: None,
                    notify_on_exit: false,
                    watch: None,
                    max_ttl: None,
                    unwatched_idle_ttl: None,
                },
            )
            .await
            .expect("full-access PTY session spawns");
        let finished = manager
            .read(
                owner,
                &started.session,
                super::super::ProcessCursors {
                    stdout: started.stdout.next_cursor,
                    stderr: started.stderr.next_cursor,
                },
                std::time::Duration::from_secs(5),
                true,
                crate::channel::ProcessReadView::Stream,
                None,
            )
            .await
            .expect("full-access PTY session finishes");
        let pty_out = format!("{}{}", started.stdout.text, finished.stdout.text);
        assert!(finished.exited, "PTY session exited: {finished:?}");
        assert_eq!(finished.exit_code, Some(0), "{pty_out:?}");
        assert!(
            pty_out.contains(&format!("TERM={expected_term}")),
            "expected TERM={expected_term}, got: {pty_out:?}"
        );
    }

    #[tokio::test]
    async fn session_cwd_enforces_boundaries_across_full_access_managed_and_fenced_modes() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let workspace_dir = base.join("workspace");
        let bot_dir = workspace_dir.join("bot-1");
        let sub_in_bot = bot_dir.join("sub");
        let outside = base.join("outside");
        let outside_sub = outside.join("nested");
        let write_grant = base.join("write-grant");
        let write_grant_sub = write_grant.join("sub");
        let read_grant = base.join("read-grant");
        let read_grant_sub = read_grant.join("sub");
        let one_off_write = base.join("one-off");
        let hidden = base.join("hidden");
        let home = base.join("home");
        let ssh = home.join(".ssh");
        for dir in [
            &sub_in_bot,
            &outside_sub,
            &write_grant_sub,
            &read_grant_sub,
            &one_off_write,
            &hidden,
            &ssh,
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let regular_file = bot_dir.join("file.txt");
        std::fs::write(&regular_file, "x").unwrap();
        let symlink_to_outside = read_grant.join("link-out");
        symlink(&outside, &symlink_to_outside).unwrap();

        // 1. Full access accepts relative, absolute outside, and symlink cwd;
        // refuses empty, NUL, non-dir, and missing paths.
        let ws_fd = LocalRuntime::open_workspace(&workspace_dir).unwrap();
        let full = LocalRuntime::full_access(&ws_fd, "bot-1").unwrap();
        assert_eq!(full.resolve_session_cwd(None).unwrap(), None);
        assert_eq!(
            full.resolve_session_cwd(Some("sub")).unwrap(),
            Some(bot_dir.join("sub"))
        );
        assert_eq!(
            full.resolve_session_cwd(Some(outside_sub.to_str().unwrap()))
                .unwrap(),
            Some(outside_sub.clone())
        );
        assert_eq!(
            full.resolve_session_cwd(Some(symlink_to_outside.to_str().unwrap()))
                .unwrap(),
            Some(symlink_to_outside.clone())
        );
        for bad in [
            "",
            "   ",
            "sub\0bad",
            regular_file.to_str().unwrap(),
            base.join("does-not-exist").to_str().unwrap(),
        ] {
            assert!(
                full.resolve_session_cwd(Some(bad)).is_err(),
                "full access should refuse {bad:?}"
            );
        }
        // Real spawn in full access lands in requested outside cwd.
        let mut session = full
            .spawn_session("pwd", Some(outside_sub.to_str().unwrap()), false, &[], &[])
            .await
            .expect("full-access session spawns in requested cwd");
        let mut pwd = String::new();
        if let Some(mut reader) = session.stdout.take() {
            reader.read_to_string(&mut pwd).await.unwrap();
        }
        let SessionWait::Child(mut child) = session.wait;
        assert!(child.wait().await.unwrap().success());
        assert_eq!(
            std::fs::canonicalize(pwd.trim()).unwrap(),
            outside_sub,
            "full-access process ran in requested cwd"
        );

        // 2. Managed mode accepts subdirectories inside root (keeping HOME
        // unchanged) and refuses paths outside root.
        let managed = LocalRuntime::new(&bot_dir).unwrap();
        assert_eq!(
            managed.resolve_session_cwd(Some("sub")).unwrap(),
            Some(sub_in_bot.clone())
        );
        assert!(
            managed
                .resolve_session_cwd(Some(outside.to_str().unwrap()))
                .is_err()
        );
        assert!(managed.resolve_session_cwd(Some("../..")).is_err());
        let mut managed_session = managed
            .spawn_session(
                "printf '%s|%s' \"$(pwd)\" \"$HOME\"",
                Some("sub"),
                false,
                &[],
                &[],
            )
            .await
            .expect("managed session spawns in workspace subdir");
        let mut managed_out = String::new();
        if let Some(mut reader) = managed_session.stdout.take() {
            reader.read_to_string(&mut managed_out).await.unwrap();
        }
        let SessionWait::Child(mut child) = managed_session.wait;
        assert!(child.wait().await.unwrap().success());
        assert_eq!(
            managed_out,
            format!("{}|{}", sub_in_bot.display(), bot_dir.display()),
            "managed cwd changes pwd without changing HOME"
        );

        // 3. Fenced mode accepts workspace, standing write/read grants, and run
        // cwd; refuses outside grants, symlinks escaping grants, one-off roots,
        // hidden/protected paths, and NEVER elevates write_roots.
        let mut fenced_base = LocalRuntime::full_access(&ws_fd, "bot-1")
            .unwrap()
            .with_read_isolation(ReadIsolation::for_home(&home));
        fenced_base.full_access = false;
        fenced_base.system_hidden = vec![hidden.clone()];
        let write_grants = vec![
            write_grant.to_string_lossy().into_owned(),
            one_off_write.to_string_lossy().into_owned(),
        ];
        let standing_writes = vec![write_grant.to_string_lossy().into_owned()];
        let standing_reads = vec![read_grant.to_string_lossy().into_owned()];
        let fenced = fenced_base
            .with_request_access(
                false,
                &write_grants,
                &standing_reads,
                None,
                Some(&standing_writes),
                Some(&standing_reads),
            )
            .unwrap();
        let write_roots_before: Vec<PathBuf> = fenced
            .write_roots
            .iter()
            .map(|(path, _)| path.clone())
            .collect();
        assert_eq!(
            fenced.resolve_session_cwd(Some("sub")).unwrap(),
            Some(sub_in_bot.clone())
        );
        assert_eq!(
            fenced
                .resolve_session_cwd(Some(write_grant_sub.to_str().unwrap()))
                .unwrap(),
            Some(write_grant_sub.clone())
        );
        assert_eq!(
            fenced
                .resolve_session_cwd(Some(read_grant_sub.to_str().unwrap()))
                .unwrap(),
            Some(read_grant_sub.clone())
        );
        for refused in [
            outside.to_str().unwrap(),
            one_off_write.to_str().unwrap(),
            symlink_to_outside.to_str().unwrap(),
            hidden.to_str().unwrap(),
            ssh.to_str().unwrap(),
        ] {
            assert!(
                fenced.resolve_session_cwd(Some(refused)).is_err(),
                "fenced mode must refuse cwd {refused:?}"
            );
        }
        let write_roots_after: Vec<PathBuf> = fenced
            .write_roots
            .iter()
            .map(|(path, _)| path.clone())
            .collect();
        assert_eq!(
            write_roots_after, write_roots_before,
            "resolve_session_cwd must never widen write_roots"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn fenced_bwrap_process_start_cwd_never_elevates_read_only_grant_to_writable() {
        if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
            eprintln!("skipping bwrap cwd test: NEHA_TEST_BWRAP is not set");
            return;
        }
        // Place fixture outside /tmp because bwrap replaces /tmp with a fresh tmpfs.
        let base_parent = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_dir())
            .unwrap_or_else(|| PathBuf::from("/var/tmp"));
        let fixture = tempfile::tempdir_in(base_parent).unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let bot = base.join("bot");
        let bot_sub = bot.join("work");
        let ro_grant = base.join("ro-grant");
        let ro_sub = ro_grant.join("sub");
        let outside = base.join("outside");
        for dir in [&bot_sub, &ro_sub, &outside] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let ro_str = ro_grant.to_string_lossy().into_owned();
        let runtime = LocalRuntime::machine_with_hidden(&bot, Vec::new())
            .expect("bwrap starts")
            .with_request_access(
                false,
                &[],
                std::slice::from_ref(&ro_str),
                None,
                Some(&[]),
                Some(std::slice::from_ref(&ro_str)),
            )
            .unwrap();

        // 1. Subdirectory inside workspace is writable and keeps HOME = bot.
        let mut ok_session = runtime
            .spawn_session(
                "printf '%s|%s' \"$(pwd)\" \"$HOME\" && printf ok > note.txt",
                Some("work"),
                false,
                &[],
                &[],
            )
            .await
            .expect("fenced session spawns in workspace subdir");
        let mut out = String::new();
        if let Some(mut reader) = ok_session.stdout.take() {
            reader.read_to_string(&mut out).await.unwrap();
        }
        let SessionWait::Child(mut child) = ok_session.wait;
        assert!(child.wait().await.unwrap().success(), "{out}");
        assert_eq!(out, format!("{}|{}", bot_sub.display(), bot.display()));
        assert_eq!(
            std::fs::read_to_string(bot_sub.join("note.txt")).unwrap(),
            "ok"
        );

        // 2. Subdirectory inside read-only grant runs with pwd there, but writes fail.
        let mut ro_session = runtime
            .spawn_session(
                "printf '%s|' \"$(pwd)\"; if (printf bad > forbidden.txt) 2>/dev/null; then printf WROTE; else printf READONLY; fi",
                Some(ro_sub.to_str().unwrap()),
                false,
                &[],
                &[],
            )
            .await
            .expect("fenced session spawns in read-only grant subdir");
        let mut ro_out = String::new();
        if let Some(mut reader) = ro_session.stdout.take() {
            reader.read_to_string(&mut ro_out).await.unwrap();
        }
        let SessionWait::Child(mut child) = ro_session.wait;
        assert!(child.wait().await.unwrap().success(), "{ro_out}");
        assert_eq!(ro_out, format!("{}|READONLY", ro_sub.display()));
        assert!(!ro_sub.join("forbidden.txt").exists());

        // 3. Path outside grants is refused before spawning.
        let refused = runtime
            .spawn_session("pwd", Some(outside.to_str().unwrap()), false, &[], &[])
            .await;
        assert!(refused.is_err(), "cwd outside grants must be refused");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn hosted_bwrap_process_start_cwd_maps_into_workspace_and_keeps_home() {
        if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
            eprintln!("skipping hosted bwrap cwd test: NEHA_TEST_BWRAP is not set");
            return;
        }
        let fixture = tempfile::tempdir().unwrap();
        let ws = fixture.path().join("workspace");
        let sub = ws.join("repo/worktree");
        std::fs::create_dir_all(&sub).unwrap();
        let runtime = LocalRuntime::hosted(&ws).expect("hosted bwrap starts");

        for requested in ["repo/worktree", "/workspace/repo/worktree"] {
            let mut session = runtime
                .spawn_session(
                    "printf '%s|%s' \"$(pwd)\" \"$HOME\"",
                    Some(requested),
                    false,
                    &[],
                    &[],
                )
                .await
                .expect("hosted session spawns in workspace subdir");
            let mut out = String::new();
            if let Some(mut reader) = session.stdout.take() {
                reader.read_to_string(&mut out).await.unwrap();
            }
            let SessionWait::Child(mut child) = session.wait;
            assert!(child.wait().await.unwrap().success(), "{out}");
            assert_eq!(out, "/workspace/repo/worktree|/workspace");
        }
        let host_prefix = fixture.path().to_string_lossy().into_owned();
        for bad in [
            "/etc",
            "/workspace/../etc",
            "../outside",
            "/workspace/nonexistent",
        ] {
            let err = runtime
                .spawn_session("pwd", Some(bad), false, &[], &[])
                .await
                .err()
                .unwrap_or_else(|| panic!("hosted mode must refuse cwd {bad:?}"));
            let message = err.error.unwrap_or(err.output.text);
            assert!(
                !message.contains(&host_prefix),
                "hosted cwd error for {bad:?} leaked host path ({host_prefix}): {message}"
            );
        }
    }

    #[test]
    fn session_cwd_refusals_do_not_touch_unauthorized_paths_or_leak_host_paths() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let host_prefix = base.to_string_lossy().into_owned();
        let workspace_dir = base.join("workspace");
        let bot_dir = workspace_dir.join("bot-1");
        let read_grant = base.join("read-grant");
        let secret_outside = base.join("secret-canonical-target");
        let hidden = base.join("hidden-config");
        let home = base.join("home");
        let ssh = home.join(".ssh");
        for dir in [&bot_dir, &read_grant, &secret_outside, &hidden, &ssh] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let symlink_escape = read_grant.join("link-out");
        symlink(&secret_outside, &symlink_escape).unwrap();

        let ws_fd = LocalRuntime::open_workspace(&workspace_dir).unwrap();
        let mut fenced_base = LocalRuntime::full_access(&ws_fd, "bot-1")
            .unwrap()
            .with_read_isolation(ReadIsolation::for_home(&home));
        fenced_base.full_access = false;
        fenced_base.system_hidden = vec![hidden.clone()];
        let ro_grant = read_grant.to_string_lossy().into_owned();
        let fenced = fenced_base
            .with_request_access(
                false,
                &[],
                std::slice::from_ref(&ro_grant),
                None,
                Some(&[]),
                Some(std::slice::from_ref(&ro_grant)),
            )
            .unwrap();

        let err_msg = |res: Result<Option<PathBuf>, crate::action::ActionResult>| -> String {
            let err = res.expect_err("cwd must be refused");
            err.error.unwrap_or(err.output.text)
        };

        // 1. Out-of-bounds nonexistent path is rejected lexically (not ENOENT)
        // and never reveals host workspace path.
        let oob = err_msg(fenced.resolve_session_cwd(Some("/nonexistent-neha-probe-xyz")));
        assert!(
            oob.contains("outside this Computer's authorized folders"),
            "must reject lexically before disk: {oob}"
        );
        assert!(!oob.contains(&host_prefix), "leaked host path: {oob}");

        // 2. Relative escape to protected ~/.ssh (existing or missing child)
        // is rejected lexically without leaking host path.
        for rel in ["../../home/.ssh", "../../home/.ssh/nonexistent"] {
            let msg = err_msg(fenced.resolve_session_cwd(Some(rel)));
            assert!(
                msg.contains("hidden or protected"),
                "protected path {rel:?} must fail lexically: {msg}"
            );
            assert!(!msg.contains(&host_prefix), "leaked host path: {msg}");
        }

        // 3. UNC-like paths never reveal host path; forward-slash UNC fails
        // lexically before touching disk.
        let unc_fwd = err_msg(fenced.resolve_session_cwd(Some("//evil.invalid/share")));
        assert!(
            unc_fwd.contains("outside this Computer's authorized folders"),
            "{unc_fwd}"
        );
        assert!(
            !unc_fwd.contains(&host_prefix),
            "leaked host path: {unc_fwd}"
        );
        let unc_back = err_msg(fenced.resolve_session_cwd(Some(r"\\evil.invalid\share")));
        assert!(
            !unc_back.contains(&host_prefix),
            "leaked host path: {unc_back}"
        );

        // 4. Symlink escape inside an authorized grant fails without revealing
        // the canonical target path.
        let escaped = err_msg(fenced.resolve_session_cwd(Some(symlink_escape.to_str().unwrap())));
        assert!(
            escaped.contains("outside this Computer's authorized folders"),
            "{escaped}"
        );
        assert!(
            !escaped.contains("secret-canonical-target"),
            "leaked canonical symlink target: {escaped}"
        );

        // 5. Managed and Container modes refuse denied directories (existing
        // and non-existing) and symlinks, without leaking host paths.
        let managed_root = base.join("managed-ws");
        let denied_dir = managed_root.join("denied-dir");
        std::fs::create_dir_all(&denied_dir).unwrap();
        let managed_symlink = managed_root.join("sym-escape");
        symlink(&secret_outside, &managed_symlink).unwrap();
        for runtime in [
            LocalRuntime::new(&managed_root)
                .unwrap()
                .with_denied(vec![denied_dir.clone()]),
            LocalRuntime::worker(&managed_root)
                .unwrap()
                .with_denied(vec![denied_dir.clone()]),
        ] {
            for rel in ["denied-dir", "denied-dir/missing"] {
                let msg = err_msg(runtime.resolve_session_cwd(Some(rel)));
                assert!(
                    msg.contains("hidden or protected"),
                    "denied path {rel:?} must be refused: {msg}"
                );
                assert!(!msg.contains(&host_prefix), "leaked host path: {msg}");
            }
            let sym_msg = err_msg(runtime.resolve_session_cwd(Some("sym-escape")));
            assert!(
                sym_msg.contains("symlink"),
                "symlink in workspace must be refused: {sym_msg}"
            );
            assert!(
                !sym_msg.contains("secret-canonical-target") && !sym_msg.contains(&host_prefix),
                "leaked target or host path: {sym_msg}"
            );
            let miss_msg = err_msg(runtime.resolve_session_cwd(Some("does-not-exist")));
            assert!(
                !miss_msg.contains(&host_prefix),
                "missing relative path leaked host path: {miss_msg}"
            );
        }

        // 6. Hosted mode (without needing bwrap) maps /workspace/nonexistent,
        // refuses host self.root paths directly, and never leaks host paths.
        let mut hosted_like = LocalRuntime::new(&managed_root).unwrap();
        hosted_like.hosted = Some(PathBuf::from("/nonexistent/bwrap"));
        let host_root_str = managed_root.to_string_lossy().into_owned();
        for bad in [
            "/workspace/nonexistent",
            "/workspace/../etc",
            "/etc",
            "../outside",
            "/workspace/sym-escape",
        ] {
            let msg = err_msg(hosted_like.resolve_session_cwd(Some(bad)));
            assert!(
                !msg.contains(&host_prefix) && !msg.contains("secret-canonical-target"),
                "hosted error for {bad:?} leaked host/target path: {msg}"
            );
        }
        let host_root_msg = err_msg(hosted_like.resolve_session_cwd(Some(&host_root_str)));
        assert!(
            host_root_msg.contains("must stay inside this Hosted Computer's workspace"),
            "hosted mode must refuse raw host self.root path: {host_root_msg}"
        );
    }
}

/// A Worker container's shell inherits the image's runtime variables, and
/// nothing else, from the Worker process.
#[cfg(all(test, unix))]
mod container_shell_tests {
    use std::ffi::{OsStr, OsString};
    use std::path::PathBuf;

    use tokio::process::Command;

    use super::LocalRuntime;

    /// Every variable the Worker image sets for its tools
    /// (`deploy/space.Dockerfile`).
    const INHERITED: [(&str, &str); 11] = [
        ("LANG", "en_US.UTF-8"),
        ("LC_ALL", "de_DE.UTF-8"),
        ("UV_CACHE_DIR", "/workspace/.cache/uv"),
        ("UV_TOOL_DIR", "/workspace/.local/share/uv/tools"),
        ("UV_PYTHON_INSTALL_DIR", "/workspace/.local/share/uv/python"),
        ("UV_TOOL_BIN_DIR", "/workspace/.local/bin"),
        ("npm_config_cache", "/workspace/.cache/npm"),
        ("NPM_CONFIG_PREFIX", "/workspace/.local"),
        ("PNPM_HOME", "/workspace/.local"),
        ("npm_config_store_dir", "/workspace/.cache/pnpm"),
        ("pnpm_config_store_dir", "/workspace/.cache/pnpm"),
    ];
    /// A daemon configuration or credential that must never reach a shell.
    const SECRET: &str = "NEHA_MASTER_KEY_CONTAINER_SHELL_TEST";
    /// The same, spelled the way a lower-case environment would carry it.
    const LOWER_SECRET: &str = "neha_provider_key_container_shell_test";
    /// A process variable outside the allowlist.
    const HOST_ONLY: &str = "HTTPS_PROXY_CONTAINER_SHELL_TEST";

    fn environment(runtime: &LocalRuntime) -> Vec<(OsString, Option<OsString>)> {
        runtime
            .configure_shell_command(Command::new("/bin/sh"), &[])
            .as_std()
            .get_envs()
            .map(|(name, value)| (name.to_os_string(), value.map(OsStr::to_os_string)))
            .collect()
    }

    fn value_of<'a>(
        environment: &'a [(OsString, Option<OsString>)],
        name: &str,
    ) -> Option<&'a OsStr> {
        environment
            .iter()
            .find(|(key, _)| key.as_os_str() == OsStr::new(name))
            .and_then(|(_, value)| value.as_deref())
    }

    #[test]
    fn container_shell_inherits_the_worker_environment_and_no_neha_variables() {
        let mut touched: Vec<&str> = INHERITED.iter().map(|(key, _)| *key).collect();
        touched.push(SECRET);
        touched.push(LOWER_SECRET);
        touched.push(HOST_ONLY);
        let restore: Vec<(&str, Option<OsString>)> = touched
            .iter()
            .map(|key| (*key, std::env::var_os(key)))
            .collect();

        // SAFETY: nextest runs each test in its own process, and every
        // variable set here is restored before the test returns.
        unsafe {
            for (key, value) in INHERITED {
                std::env::set_var(key, value);
            }
            std::env::set_var(SECRET, "daemon-master-secret");
            std::env::set_var(LOWER_SECRET, "daemon-lower-secret");
            std::env::set_var(HOST_ONLY, "http://127.0.0.1:7890");
        }
        let fixture = tempfile::tempdir().expect("a temporary workspace");
        let runtime = LocalRuntime::worker(fixture.path()).expect("a worker runtime");
        let shell = environment(&runtime);

        for (key, value) in INHERITED {
            assert_eq!(
                value_of(&shell, key),
                Some(OsStr::new(value)),
                "{key} must reach the container shell"
            );
        }
        let path = value_of(&shell, "PATH").expect("the shell has a PATH");
        let directories: Vec<PathBuf> = std::env::split_paths(path).collect();
        assert!(
            directories.contains(&PathBuf::from("/workspace/.local/bin")),
            "installed CLIs must stay discoverable: {directories:?}"
        );
        for (key, _) in &shell {
            assert!(
                !super::is_neha_env_key(key),
                "{key:?} leaked a daemon variable into the shell environment"
            );
        }
        assert_eq!(
            value_of(&shell, HOST_ONLY),
            None,
            "only the allowlist reaches the shell"
        );

        // The image always sets LANG, but a Worker started without it still
        // gets a UTF-8 locale instead of the daemon's C locale.
        for missing in [None, Some("")] {
            // SAFETY: as above; the value is restored with the rest.
            unsafe {
                match missing {
                    Some(value) => std::env::set_var("LANG", value),
                    None => std::env::remove_var("LANG"),
                }
            }
            let shell = environment(&runtime);
            assert_eq!(
                value_of(&shell, "LANG"),
                Some(OsStr::new("C.UTF-8")),
                "a missing or empty LANG must fall back to C.UTF-8"
            );
        }

        // SAFETY: restores the process variables this test changed.
        unsafe {
            for (key, value) in restore {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}
