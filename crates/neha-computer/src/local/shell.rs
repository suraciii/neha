//! Shell and skill-script execution for the in-process Computer runtime.
//!
//! This module owns command and skill-script construction, sandbox process
//! setup, spawning, and the cancellation entry point. The process module owns
//! process lifetime, tree cleanup, and bounded output draining. The parent
//! module owns runtime assembly, access decisions, action dispatch, and file I/O.
//!
//! A Local Computer's shell runs natively as the machine user: Windows starts
//! the resolved PowerShell or `cmd` under a suspended-process Job Object, and
//! Unix starts `sh -c` (Linux adds the subreaper wrapper that reaps the whole
//! tree). A Hosted Computer's shell keeps its minimal bubblewrap rootfs.
//! A Worker container mounts its `/tmp` with `noexec`, so a skill script
//! there runs through the interpreter its `#!` line names instead of being
//! executed as a file.

#[cfg(windows)]
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::process::Command;

use crate::action::ActionResult;
#[cfg(windows)]
use neha_sandbox::win32::JobObject;

use super::fs::{is_reparse_point, normalize_path, path_within, relative_to};
use super::output_spill::{SpillGuard, SpillTarget, spill_guard};
#[cfg(windows)]
use super::process::ActiveShell;
use super::process::{InFlight, kill_tree};
use super::{LocalRuntime, Mode};
// `env_tests::path_tests` reaches `local`'s process-session types through
// `super::super::`, which from the gathered env tests names this module.
#[cfg(all(test, unix))]
use super::{ProcessCursors, ProcessManager, ProcessOwner, ProcessStartRequest};

mod env;
pub(super) use env::is_neha_env_key;
pub use env::worker_tool_capabilities;
#[cfg(all(test, unix))]
mod env_tests;
mod sandbox;
mod script;
#[cfg(all(test, unix))]
mod secret_tests;
mod secrets;
#[cfg(any(windows, test))]
mod windows_command;

/// The largest shell command a tool accepts.
pub use neha::computer::MAX_COMMAND_BYTES;
pub use sandbox::probe_hosted;
pub(super) use sandbox::{find_bwrap, validate_hosted_mounts};
#[cfg(target_os = "linux")]
pub(crate) use script::SCRIPT_FD;

/// The longest file name a skill script may be written under.
pub(super) const MAX_SCRIPT_NAME_BYTES: usize = 255;
/// How many arguments one skill script may take.
pub(super) const MAX_SCRIPT_ARGUMENTS: usize = 64;
/// How large one skill script argument may be.
///
/// A script that sends a message takes its whole body as one argument, and
/// an outgoing draft's body may be 16 KiB, so a smaller limit would refuse
/// the very text the User approved.
pub(super) const MAX_SCRIPT_ARGUMENT_BYTES: usize = 16 * 1024;

#[cfg(target_os = "linux")]
use self::sandbox::{
    bubblewrap_secret_files, install_script_fd, install_secret_fds,
    mark_inherited_fds_close_on_exec,
};
use self::sandbox::{hosted_sandbox_args, mount_script};
#[cfg(not(target_os = "linux"))]
use self::secrets::sandbox_secret_files;
// `secret_tests` reaches the sandbox's sealed-file helpers through `super::`.
#[cfg(all(test, target_os = "linux"))]
use self::sandbox::{close_range_cloexec, off_reserved_fds, private_memfd, sealed_secret};
use self::script::SealedScript;
#[cfg(windows)]
use self::script::TemporaryScript;
use self::secrets::{SecretFiles, host_secret_files};
#[cfg(windows)]
use self::windows_command::{CREATE_NEW_PROCESS_GROUP, CREATE_SUSPENDED, windows_shell};

/// The sandbox's own `/tmp`, which a Hosted shell gets instead of the host's.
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

    /// Builds the shell process for this mode, without starting it.
    ///
    /// A Hosted shell runs in a minimal rootfs: bubblewrap mounts the workspace
    /// at `/workspace` and changes into it, so the host process's own working
    /// directory is never involved. A managed or Local shell starts natively
    /// from the run's directory.
    fn shell_command(&self, command: &str) -> Result<PreparedShell, ActionResult> {
        let env = self.env.lock().map(|env| env.clone()).unwrap_or_default();
        let secret_files = self
            .secret_files
            .lock()
            .map(|files| files.clone())
            .unwrap_or_default();
        self.shell_command_with(command, None, ShellIo::action(&env, &secret_files))
    }

    /// Resolves an optional per-session `cwd` override.
    ///
    /// Returns `Ok(None)` when no override was requested (so the session uses
    /// `self.base()`). A Local session accepts any existing directory the
    /// machine user may use, exactly like the native shell it starts; a
    /// Hosted or managed session keeps its workspace fence.
    pub(super) fn resolve_session_cwd(
        &self,
        cwd: Option<&str>,
    ) -> Result<Option<PathBuf>, ActionResult> {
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
        if matches!(self.mode, Mode::Machine) && self.hosted.is_none() {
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
            let resolved = std::fs::canonicalize(&candidate).map_err(|error| {
                ActionResult::failed(format!("cannot open working directory {raw}: {error}"))
            })?;
            if self.is_hidden(&resolved) || self.is_denied(&resolved) {
                return Err(ActionResult::failed(format!(
                    "the working directory is hidden or protected on this Computer: {raw}"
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
        Ok(Some(resolved))
    }

    /// Builds one shell process, mounting `script` when it is a sealed script.
    ///
    /// A Hosted shell mounts the sealed descriptor read-only inside its
    /// sandbox and runs that path; a managed or Local shell starts natively
    /// from the run's directory.
    #[allow(unsafe_code)]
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
        // them: sealed anonymous files bound into a bubblewrap sandbox, or a
        // private host directory. They arrive with the request instead of a
        // runtime slot, because a managed session runs without the shell lock
        // and two Runs' credentials must not meet.
        let secret_entries = io.secret_files;
        let mut secrets: Option<SecretFiles> = None;
        let (process, uses_subreaper_wrapper) = if let Some(bwrap) = &self.hosted {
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
            (process, false)
        } else {
            match self.mode {
                Mode::Managed => {
                    #[cfg(windows)]
                    {
                        let (process, script) = windows_shell(command, effective_cwd)?;
                        temporary_script = script;
                        (process, false)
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
                            (native_shell_command(command, effective_cwd), true)
                        } else {
                            let mut process = Command::new("sh");
                            process.arg("-c").arg(command).current_dir(effective_cwd);
                            (process, false)
                        }
                    }
                    #[cfg(all(unix, not(target_os = "linux")))]
                    {
                        let mut process = Command::new("sh");
                        process.arg("-c").arg(command).current_dir(effective_cwd);
                        (process, false)
                    }
                }
                // A Local command runs natively as the machine user. The
                // Linux wrapper reaps every descendant the command leaves
                // behind; Windows starts the child suspended under its Job.
                Mode::Machine => {
                    #[cfg(windows)]
                    {
                        let (process, script) = windows_shell(command, effective_cwd)?;
                        temporary_script = script;
                        (process, false)
                    }
                    #[cfg(not(windows))]
                    {
                        (
                            native_shell_command(command, effective_cwd),
                            cfg!(target_os = "linux"),
                        )
                    }
                }
            }
        };
        let secrets = match secrets {
            Some(secrets) => secrets,
            None => host_secret_files(secret_entries).map_err(ActionResult::failed)?,
        };
        let mut process = self.configure_shell_command(process, io.env);
        process.envs(secrets.env.iter().cloned());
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
            spill_guard: spill_guard(io.env, io.secret_files),
            uses_subreaper_wrapper,
            _secret_files: secrets,
            #[cfg(windows)]
            _temporary_files: temporary_script.into_iter().collect(),
        })
    }

    /// Makes one command a terminal session's command.
    ///
    /// The terminal's slave is its every standard stream, so an interactive
    /// CLI sees a terminal instead of a pipe, and the child claims the slave
    /// as its controlling terminal between `fork` and `exec`. The TERM default
    /// arrives only when neither the request nor (for a native Local shell)
    /// the host environment provides a non-empty `TERM`.
    #[cfg(unix)]
    #[allow(unsafe_code)]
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
                matches!(self.mode, Mode::Machine)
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
        // `SCRIPT_FD`.
        unsafe {
            process.pre_exec(|| super::pty::claim_controlling_terminal(libc::STDIN_FILENO));
        }
        Ok(())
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
        let mut process = shell.command;
        let uses_subreaper_wrapper = shell.uses_subreaper_wrapper;
        let spill = shell
            .spill_guard
            .map(|guard| SpillTarget::for_runtime(self, guard));
        let _secret_files = shell._secret_files;
        #[cfg(windows)]
        let _temporary_files = shell._temporary_files;
        #[cfg(unix)]
        process.process_group(0);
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
            #[allow(unsafe_code)]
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
            super::process::run(
                child,
                in_flight,
                self.timeout,
                spill,
                uses_subreaper_wrapper,
            )
            .await
        }
        #[cfg(not(windows))]
        {
            let in_flight = InFlight::start(&self.in_flight, child.id());
            super::process::run(
                child,
                in_flight,
                self.timeout,
                spill,
                uses_subreaper_wrapper,
            )
            .await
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
    pub(super) async fn spawn_session(
        &self,
        command: &str,
        cwd: Option<&str>,
        pty: bool,
        env: &[(String, String)],
        secret_files: &[(String, String)],
    ) -> Result<SessionChild, ActionResult> {
        check_shell_command(command)?;
        #[cfg(windows)]
        let mut fallback_note: Option<String> = None;
        #[cfg(windows)]
        if pty {
            let spec = self.build_windows_spawn_spec(command, cwd, env, secret_files, true)?;
            let job = match JobObject::create() {
                Some(job) => job,
                None => {
                    return Err(ActionResult::failed(
                        "cannot start a session: Windows could not create its process job",
                    ));
                }
            };
            match super::pty_windows::spawn(&spec, &job) {
                Ok(spawned_pty) => {
                    let guards = SessionGuards {
                        _secret_files: spec._secret_files,
                        _temporary_files: spec._temporary_files,
                    };
                    return Ok(SessionChild {
                        pty: true,
                        note: None,
                        wait: SessionWait::WindowsHandle(spawned_pty.process),
                        stdout: None,
                        stderr: None,
                        stdin: None,
                        job: Some(job),
                        windows_pty: Some(spawned_pty.pseudo_console),
                        windows_terminal_in: Some(spawned_pty.input),
                        windows_terminal_out: Some(spawned_pty.output),
                        guards,
                    });
                }
                Err(super::pty_windows::WindowsPtyOpenError::Unsupported) => {
                    // Legacy Windows builds without ConPTY fall back gracefully
                    // to pipe mode and tell the caller.
                    fallback_note = Some(
                        "this Computer does not support ConPTY, so the session fell back to pipes"
                            .to_owned(),
                    );
                }
                Err(super::pty_windows::WindowsPtyOpenError::Failed(message)) => {
                    return Err(ActionResult::failed(message));
                }
            }
        }
        #[cfg(unix)]
        let terminal = if pty {
            Some(super::pty::Pty::open().map_err(ActionResult::failed)?)
        } else {
            None
        };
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
            spill_guard: _,
            uses_subreaper_wrapper: _,
            _secret_files,
            #[cfg(windows)]
            _temporary_files,
        } = shell;
        let guards = SessionGuards {
            _secret_files,
            #[cfg(windows)]
            _temporary_files,
        };
        #[cfg(unix)]
        if terminal.is_none() {
            // A pipe session keeps one process group, so an interrupt reaches
            // the session's foreground work and the group kill is complete.
            process.process_group(0);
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
            #[allow(unsafe_code)]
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
        #[cfg(unix)]
        let is_pty = terminal.is_some();
        #[cfg(not(unix))]
        let is_pty = false;
        #[cfg(not(windows))]
        let fallback_note: Option<String> = None;
        Ok(SessionChild {
            pty: is_pty,
            note: fallback_note,
            #[cfg(unix)]
            pid,
            wait: SessionWait::Child(child),
            #[cfg(unix)]
            terminal,
            stdin,
            #[cfg(windows)]
            job: Some(job),
            #[cfg(windows)]
            windows_pty: None,
            #[cfg(windows)]
            windows_terminal_in: None,
            #[cfg(windows)]
            windows_terminal_out: None,
            stdout,
            stderr,
            guards,
            #[cfg(target_os = "macos")]
            tree: Some(neha_sandbox::darwin_process::Tree::new(pid)),
        })
    }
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

/// The terminal description a managed terminal session gets when neither the
/// request nor (for a native Local shell) the host environment provides a
/// non-empty one.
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

/// Pure spawn specification for a Windows shell process, shared between pipe
/// `tokio::process::Command` launches and ConPTY `CreateProcessW` sessions.
#[cfg(windows)]
pub(super) struct WindowsSpawnSpec {
    pub(super) program: String,
    pub(super) args: Vec<String>,
    pub(super) cwd: PathBuf,
    pub(super) env_clear: bool,
    pub(super) env_remove: Vec<OsString>,
    pub(super) env: Vec<(OsString, OsString)>,
    _secret_files: SecretFiles,
    _temporary_files: Vec<TemporaryScript>,
}

/// One spawned managed session: its child, streams, and the guards its command
/// needs for as long as it runs.
///
/// The guards remove this session's private files when the session ends, the
/// same way an action's result drops them; a session that outlives the action
/// that started it must therefore hold them itself.
pub(super) struct SessionChild {
    /// Whether this session is attached to a real terminal / ConPTY.
    pub(super) pty: bool,
    /// Optional informational note (for example, legacy Windows pipe fallback).
    pub(super) note: Option<String>,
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
    /// The Windows job that owns the session's whole process tree.
    #[cfg(windows)]
    pub(super) job: Option<neha_sandbox::win32::JobObject>,
    /// The Windows ConPTY pseudo-console handle, for terminal sessions.
    #[cfg(windows)]
    pub(super) windows_pty: Option<super::pty_windows::WindowsPseudoConsole>,
    /// The write end of the Windows ConPTY input pipe.
    #[cfg(windows)]
    pub(super) windows_terminal_in: Option<std::fs::File>,
    /// The read end of the Windows ConPTY output pipe.
    #[cfg(windows)]
    pub(super) windows_terminal_out: Option<std::fs::File>,
    /// The private files this session's command needs while it runs.
    pub(super) guards: SessionGuards,
    /// The processes observed below the session's leader while it runs.
    ///
    /// Darwin has no subreaper: a descendant that leaves the process group is
    /// reparented to launchd and would escape the group kill unless the tree
    /// was tracked while the session lived.
    #[cfg(target_os = "macos")]
    pub(super) tree: Option<neha_sandbox::darwin_process::Tree>,
}

/// What reports one session's exit.
pub(super) enum SessionWait {
    /// A tokio child the session owns.
    Child(tokio::process::Child),
    /// A Win32 process handle spawned directly via `CreateProcessW` (ConPTY).
    #[cfg(windows)]
    WindowsHandle(std::os::windows::io::OwnedHandle),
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
    #[cfg(windows)]
    _temporary_files: Vec<TemporaryScript>,
}

/// A built shell command and the private file, if any, that must outlive it.
struct PreparedShell {
    command: Command,
    /// Spill guard for oversized output into `.neha-outputs/`, or `None` when
    /// Vault credentials are present and spilling is disabled.
    spill_guard: Option<SpillGuard>,
    /// Whether `command` runs under `NATIVE_WRAPPER`, which reports any
    /// leftover background processes it terminates on normal exit.
    uses_subreaper_wrapper: bool,
    /// The private files this command's `secret_files` entries name.
    ///
    /// Dropping the guard removes the files, so a shell that finished, failed
    /// to start, or was cancelled all clean up the same way.
    _secret_files: SecretFiles,
    #[cfg(windows)]
    _temporary_files: Vec<TemporaryScript>,
}

/// The shell script a native Local command runs under on Linux.
///
/// A native Local shell has no sandbox, so a descendant that moves to its own
/// process group (a `setsid` daemon) or double-forks out of it would outlive
/// the command. This wrapper is a child subreaper: every orphaned descendant is
/// reparented to it instead of to init, and its exit trap kills those children
/// before it exits. The command arrives as its own argv element (`$1`) and is
/// never interpolated into this script.
#[cfg(target_os = "linux")]
const NATIVE_WRAPPER: &str = r#"
neha_signaled=0
cleanup() {
    neha_round=0
    neha_killed=0
    neha_seen=" "
    neha_zombies=" "
    neha_confirm=0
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
                if [ "$1" = Z ]; then
                    case "$neha_zombies" in
                        *" $neha_pid "*) ;;
                        *) neha_zombies="$neha_zombies$neha_pid "; neha_found=1 ;;
                    esac
                    continue
                fi
                if kill -KILL "$neha_pid" 2>/dev/null; then
                    case "$neha_seen" in
                        *" $neha_pid "*) ;;
                        *) neha_seen="$neha_seen$neha_pid "; neha_killed=$((neha_killed + 1)) ;;
                    esac
                    neha_found=1
                fi
            fi
        done 2>/dev/null
        if [ "$neha_found" = 1 ]; then
            neha_confirm=1
        elif [ "$neha_confirm" = 1 ]; then
            neha_confirm=0
        else
            break
        fi
        neha_round=$((neha_round + 1))
    done
    if [ "$neha_signaled" = 0 ] && [ "$neha_killed" -gt 0 ]; then
        printf '[neha] terminated %d background process(es) left behind on exit; '\''&'\''/'\''nohup'\''/'\''setsid'\'' do not survive command exit. Run the command in the foreground via process_start(background: true).\n' "$neha_killed" >&2
    fi
}
trap 'neha_status=$?; cleanup; exit $neha_status' EXIT
trap 'neha_signaled=1; exit 130' INT
trap 'neha_signaled=1; exit 143' TERM
/bin/sh -c "$1"
"#;

/// Builds a native Local shell process: no sandbox, and a wrapper that ends
/// the command's whole process tree when the command ends.
///
/// The wrapper needs `/proc` to find descendants that left the process group,
/// and only Linux has the tracking that a timeout or a closed channel uses; on
/// another Unix the command keeps the plain process-group rule.
#[cfg(not(windows))]
#[allow(unsafe_code)]
fn native_shell_command(command: &str, base: &Path) -> Command {
    let mut process = Command::new("sh");
    #[cfg(target_os = "linux")]
    {
        process
            .arg("-c")
            .arg(NATIVE_WRAPPER)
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

#[cfg(windows)]
pub(super) use windows_command::{build_windows_command_line, build_windows_environment_block};
