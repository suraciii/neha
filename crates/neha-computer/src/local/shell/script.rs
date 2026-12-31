//! Skill-script execution: the bounds a script and its arguments
//! must fit, the private or sealed file its verified bytes run from, and
//! the command each platform's shell starts.

use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::process::Stdio;
#[cfg(unix)]
use std::sync::atomic::Ordering;
#[cfg(windows)]
use tokio::process::Command;

use crate::action::ActionResult;

#[cfg(unix)]
use super::super::FILE_MODE;
use super::super::{LocalRuntime, MAX_WRITE_BYTES, Mode};
#[cfg(windows)]
use super::PreparedShell;
#[cfg(target_os = "linux")]
use super::ShellIo;
#[cfg(unix)]
use super::check_shell_command;
#[cfg(target_os = "linux")]
use super::sandbox::{off_reserved_fds, private_memfd, probe_script_binding};
#[cfg(windows)]
use super::secrets::host_secret_files;
#[cfg(windows)]
use super::windows_command;
use super::{MAX_SCRIPT_ARGUMENT_BYTES, MAX_SCRIPT_ARGUMENTS, MAX_SCRIPT_NAME_BYTES};

impl LocalRuntime {
    /// Runs one skill script through this runtime's shell, without writing it
    /// into the Workspace.
    ///
    /// The script is the Space's verified bytes, not the Bot's, and it runs
    /// through the shell a command gets, so the sandbox, the output limits,
    /// and the time limit apply exactly as they do to a command. A Hosted
    /// runtime hands bubblewrap an anonymous descriptor holding the bytes and
    /// runs the sandbox's own read-only copy of it, so no other run can name or
    /// change what executes. A managed or Local runtime runs a private file
    /// outside the Workspace, removed when the action ends; that path has no
    /// immutable object to offer, so a process with the machine user's own
    /// rights could still change the file. A
    /// script that this platform's shell cannot run as written ends as its own
    /// failed command; nothing else is tried instead.
    pub(in super::super) async fn run_script(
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
                WINDOWS_SCRIPT_WRAPPER, WindowsScriptKind, command_line_utf16_len,
                powershell_file_bytes, resolve_shell, resolve_windows_node, resolve_windows_python,
                script_arguments_file, windows_script_kind,
            };

            let Some(kind) = windows_script_kind(name) else {
                return ActionResult::failed(
                    "a Windows skill script must be a .ps1, .py, .js, .mjs, or .cjs",
                );
            };
            let env_info = ShellEnvironment::from_process();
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
            let spill_guard = super::spill_guard(&environment, &secret_entries);

            match kind {
                WindowsScriptKind::PowerShell => {
                    let Some(shell) = resolve_shell(&env_info, &|path| Path::new(path).is_file())
                    else {
                        return ActionResult::failed(
                            "cannot find an absolute Windows shell executable",
                        );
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
                        return ActionResult::failed(
                            "the private script argument path is not valid UTF-8",
                        );
                    };
                    let wrapper = match TemporaryScript::create(
                        "neha-script-wrapper.ps1",
                        &powershell_file_bytes(WINDOWS_SCRIPT_WRAPPER),
                    ) {
                        Ok(wrapper) => wrapper,
                        Err(message) => return ActionResult::failed(message),
                    };
                    let Some(wrapper_path) = wrapper.path().to_str() else {
                        return ActionResult::failed(
                            "the private script wrapper path is not valid UTF-8",
                        );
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
                        spill_guard,
                        uses_subreaper_wrapper: false,
                        _secret_files: secrets,
                        _temporary_files: vec![script, arguments_file, wrapper],
                    };
                    // The guards unlink all staged files when this future ends,
                    // including when a channel drop cancels it.
                    self.run_shell(process, || {}).await
                }
                WindowsScriptKind::Python => {
                    let shell_path =
                        self.windows_shell_path(&std::env::var_os("PATH").unwrap_or_default());
                    let office_py = (matches!(self.mode, Mode::Machine)
                        && super::super::office_runtime::office_runtime_enabled())
                    .then(|| {
                        super::super::toolchain_path::machine_home()
                            .and_then(|home| super::super::office_runtime::office_python(&home))
                    })
                    .flatten()
                    .and_then(|path| path.to_str().map(str::to_owned));
                    let Some(interpreter) =
                        resolve_windows_python(office_py.as_deref(), &shell_path, &|path| {
                            Path::new(path).is_file()
                        })
                    else {
                        return ActionResult::failed(
                            "cannot find an absolute Windows python.exe executable",
                        );
                    };
                    let script = match TemporaryScript::create(name, content.as_bytes()) {
                        Ok(script) => script,
                        Err(message) => return ActionResult::failed(message),
                    };
                    let Some(script_path) = script.path().to_str() else {
                        return ActionResult::failed("the private script path is not valid UTF-8");
                    };
                    let mut argv = Vec::with_capacity(1 + arguments.len());
                    argv.push(script_path.to_owned());
                    argv.extend(arguments.iter().cloned());
                    if command_line_utf16_len(&interpreter, &argv) > MAX_WINDOWS_COMMAND_LINE_UTF16
                    {
                        return ActionResult::failed("the script command line is too long");
                    }
                    let has_env = |env: &[(String, String)], target: &str| {
                        env.iter().any(|(key, _)| key.eq_ignore_ascii_case(target))
                            || (matches!(self.mode, Mode::Machine)
                                && std::env::vars_os().any(|(key, value)| {
                                    !value.is_empty()
                                        && key
                                            .to_str()
                                            .is_some_and(|key| key.eq_ignore_ascii_case(target))
                                }))
                    };
                    if !has_env(&environment, "PYTHONUTF8") {
                        environment.push(("PYTHONUTF8".to_owned(), "1".to_owned()));
                    }
                    if !has_env(&environment, "PYTHONIOENCODING") {
                        environment.push(("PYTHONIOENCODING".to_owned(), "utf-8".to_owned()));
                    }
                    let mut command = Command::new(&interpreter);
                    command
                        .current_dir(self.base())
                        .arg(script.path())
                        .args(arguments);
                    let mut command = self.configure_shell_command(command, &environment);
                    command.envs(secrets.env.iter().cloned());
                    let process = PreparedShell {
                        command,
                        spill_guard,
                        uses_subreaper_wrapper: false,
                        _secret_files: secrets,
                        _temporary_files: vec![script],
                    };
                    self.run_shell(process, || {}).await
                }
                WindowsScriptKind::JavaScript => {
                    let shell_path =
                        self.windows_shell_path(&std::env::var_os("PATH").unwrap_or_default());
                    let Some(interpreter) = resolve_windows_node(&env_info, &shell_path, &|path| {
                        Path::new(path).is_file()
                    }) else {
                        return ActionResult::failed(
                            "cannot find an absolute Windows node.exe executable",
                        );
                    };
                    let script = match TemporaryScript::create(name, content.as_bytes()) {
                        Ok(script) => script,
                        Err(message) => return ActionResult::failed(message),
                    };
                    let Some(script_path) = script.path().to_str() else {
                        return ActionResult::failed("the private script path is not valid UTF-8");
                    };
                    let mut argv = Vec::with_capacity(1 + arguments.len());
                    argv.push(script_path.to_owned());
                    argv.extend(arguments.iter().cloned());
                    if command_line_utf16_len(&interpreter, &argv) > MAX_WINDOWS_COMMAND_LINE_UTF16
                    {
                        return ActionResult::failed("the script command line is too long");
                    }
                    let mut command = Command::new(&interpreter);
                    command
                        .current_dir(self.base())
                        .arg(script.path())
                        .args(arguments);
                    let mut command = self.configure_shell_command(command, &environment);
                    command.envs(secrets.env.iter().cloned());
                    let process = PreparedShell {
                        command,
                        spill_guard,
                        uses_subreaper_wrapper: false,
                        _secret_files: secrets,
                        _temporary_files: vec![script],
                    };
                    self.run_shell(process, || {}).await
                }
            }
        }
        #[cfg(all(not(unix), not(windows)))]
        {
            ActionResult::failed("a skill script cannot run on this platform yet")
        }
        #[cfg(unix)]
        {
            #[cfg(target_os = "linux")]
            if self.hosted.is_some() {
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

    /// Runs one skill script where the shell has no sandbox.
    ///
    /// A managed workspace and a Local Computer have no bubblewrap to seal the
    /// bytes with. The script goes to a private file in the system temporary
    /// directory, mode 0500, which the run removes; it is never written inside
    /// the Workspace, so a Workspace writer cannot name it. This path has no
    /// immutable object to offer: the file lives under the same machine user,
    /// so a process with that user's rights could change it before the shell
    /// opens it. That matches a Local shell's own rights.
    ///
    /// A Worker container mounts its temporary directory with `noexec`, so the
    /// kernel would refuse to execute that file. There the shell starts the
    /// interpreter the script's `#!` line names and hands it the file to read,
    /// which needs no execute permission; everywhere else the file is executed
    /// as it is.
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
        // The command is settled before the file exists, so a script the
        // container cannot run leaves nothing behind.
        let command = if self.container {
            match container_script_command(name, shown, content, arguments) {
                Ok(command) => command,
                Err(message) => return ActionResult::failed(message),
            }
        } else {
            self.private_script_command(name, shown, content, arguments)
        };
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

    /// Builds the shell command for a non-container Unix private skill script.
    ///
    /// On a Local machine (`Mode::Machine`), a `.py` script with no `#!` line
    /// (or with `#!/usr/bin/env python3` when no working non-stub `python3` is
    /// on the shell's `PATH`) falls back to the verified Desktop-managed
    /// `office_python` when enabled, so clean macOS/Linux hosts without system
    /// Python still execute `.py` skill scripts.
    #[cfg(unix)]
    fn private_script_command(
        &self,
        name: &str,
        shown: &str,
        content: &str,
        arguments: &[String],
    ) -> String {
        if matches!(self.mode, Mode::Machine)
            && is_py_script(name)
            && super::super::office_runtime::office_runtime_enabled()
        {
            let needs_fallback = match python_shebang_kind(content) {
                PythonShebang::None => true,
                PythonShebang::EnvPython3 => {
                    let shell_path =
                        self.unix_shell_path(&std::env::var_os("PATH").unwrap_or_default());
                    !has_working_system_python3(&shell_path)
                }
                PythonShebang::Other => false,
            };
            if needs_fallback
                && let Some(python) = super::super::toolchain_path::machine_home()
                    .and_then(|home| super::super::office_runtime::office_python(&home))
                && let Some(interpreter) = python.to_str()
            {
                return script_command_with_interpreter(interpreter, shown, arguments);
            }
        }
        script_command(shown, arguments)
    }

    /// Returns the bubblewrap binary this runtime's scripts start under.
    ///
    /// A Hosted runtime always has one; nothing else needs a sandbox for a
    /// skill script.
    #[cfg(target_os = "linux")]
    fn script_bwrap(&self) -> Result<&Path, String> {
        self.hosted
            .as_deref()
            .ok_or_else(|| "this runtime has no sandbox to start a skill script".to_owned())
    }
}

/// Scripts are readable and executable only by their owner.
#[cfg(unix)]
pub(super) const SCRIPT_MODE: u32 = 0o500;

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
pub(super) const SCRIPT_DIR: &str = "/tmp/neha-script";

/// The name the anonymous file holding a skill script's bytes carries.
#[cfg(target_os = "linux")]
const SCRIPT_MEMFD_NAME: &std::ffi::CStr = c"neha-script";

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
/// name and the extension stays last, where the interpreter looks for it.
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
    unique_script_name_with(name, &suffix, &format!(".{counter}-{pid}"))
}

/// The longest extension a script name may keep, in bytes after the dot.
#[cfg(unix)]
const MAX_SCRIPT_EXTENSION_BYTES: usize = 16;

/// Splits a script name into its stem and the extension that must stay last.
///
/// The extension is the last dot and what follows it, but only when what
/// follows is a short run of ASCII letters and digits (`.mjs`, `.ps1`). A
/// hidden file (`.foo`) and a name that ends in a dot keep their whole name as
/// the stem: an extension is only useful when an interpreter or shell picks a
/// handler by it, and those names have none.
#[cfg(unix)]
fn split_script_name(name: &str) -> (&str, &str) {
    let Some(dot) = name.rfind('.') else {
        return (name, "");
    };
    let extension = &name[dot + 1..];
    let mut characters = extension.chars();
    let starts_with_letter = characters
        .next()
        .is_some_and(|character| character.is_ascii_alphabetic());
    let valid = dot > 0
        && starts_with_letter
        && extension.len() <= MAX_SCRIPT_EXTENSION_BYTES
        && characters.all(|character| character.is_ascii_alphanumeric());
    if valid {
        (&name[..dot], &name[dot..])
    } else {
        (name, "")
    }
}

/// Builds one script's unique file name from its marker and short marker.
///
/// The marker goes between the stem and the extension, so the extension stays
/// the last component: `coding-observe.mjs` becomes
/// `coding-observe.<marker>.mjs`, and Node still loads it as an ES module.
/// Only the stem is shortened, on a UTF-8 boundary, and only when the marker
/// and extension would push the name past the limit. If the fixed parts alone
/// cannot fit, the short marker carries the uniqueness instead; its counter and
/// process id are at most 32 bytes and an extension accepts at most 16, so the
/// fallback stays well inside the limit.
#[cfg(unix)]
fn unique_script_name_with(name: &str, marker: &str, short_marker: &str) -> String {
    let (stem, extension) = split_script_name(name);
    let reserved = marker.len() + extension.len();
    if reserved > MAX_SCRIPT_NAME_BYTES {
        return format!("{short_marker}{extension}");
    }
    let stem = &stem[..stem.floor_char_boundary(MAX_SCRIPT_NAME_BYTES - reserved)];
    format!("{stem}{marker}{extension}")
}

/// The verified bytes of one skill script, held by an anonymous in-memory
/// file.
///
/// The descriptor is the only handle the bytes have before they enter the
/// sandbox: nothing in the Workspace names them, and bubblewrap mounts the
/// descriptor read-only. The file also keeps mode 0500, so the sandbox's user
/// cannot rewrite what it runs.
#[cfg(target_os = "linux")]
pub(super) struct SealedScript {
    file: std::fs::File,
    /// The path the sandbox mounts the bytes at.
    pub(super) destination: PathBuf,
}

#[cfg(target_os = "linux")]
impl SealedScript {
    /// Writes `bytes` to a fresh `memfd`, makes it executable, and rewinds it.
    pub(super) fn create(name: &str, bytes: &[u8]) -> Result<Self, String> {
        let file = off_reserved_fds(
            private_memfd(SCRIPT_MEMFD_NAME, bytes, SCRIPT_MODE)?,
            &[SCRIPT_FD],
        )?;

        Ok(Self {
            file,
            destination: Path::new(SCRIPT_DIR).join(unique_script_name(name)),
        })
    }

    /// Returns the descriptor bubblewrap reads.
    pub(super) fn raw_fd(&self) -> libc::c_int {
        use std::os::fd::AsRawFd as _;

        self.file.as_raw_fd()
    }
}

/// Only Linux has both `memfd_create` and bubblewrap's anonymous data mounts.
#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub(super) struct SealedScript(());

/// A skill script's private file where the shell has no sandbox.
///
/// Dropping the guard unlinks the file: a run that succeeded, failed, or was
/// cancelled all clean up the same way, and no Workspace writer ever sees the
/// path in a directory it controls.
#[cfg(any(unix, windows))]
pub(super) struct TemporaryScript {
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(windows)]
    path: tempfile::TempPath,
}

#[cfg(unix)]
impl TemporaryScript {
    pub(super) fn create(path: PathBuf, bytes: &[u8]) -> Result<Self, String> {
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
    pub(super) fn create(name: &str, bytes: &[u8]) -> Result<Self, String> {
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

    pub(super) fn path(&self) -> &Path {
        self.path.as_ref()
    }
}

#[cfg(unix)]
impl Drop for TemporaryScript {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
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

/// Quotes an explicit interpreter, script path, and arguments for POSIX `sh`.
#[cfg(unix)]
fn script_command_with_interpreter(interpreter: &str, path: &str, arguments: &[String]) -> String {
    let mut command = single_quoted(interpreter);
    command.push(' ');
    command.push_str(&single_quoted(path));
    for argument in arguments {
        command.push(' ');
        command.push_str(&single_quoted(argument));
    }
    command
}

#[cfg(unix)]
fn is_py_script(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case("py"))
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PythonShebang {
    None,
    EnvPython3,
    Other,
}

#[cfg(unix)]
fn python_shebang_kind(content: &str) -> PythonShebang {
    let first = content.lines().next().unwrap_or("");
    let Some(rest) = first.strip_prefix("#!") else {
        return PythonShebang::None;
    };
    let mut words = rest.split([' ', '\t']).filter(|word| !word.is_empty());
    match (words.next(), words.next(), words.next()) {
        (Some("/usr/bin/env"), Some("python3"), None) => PythonShebang::EnvPython3,
        _ => PythonShebang::Other,
    }
}

/// Whether `shell_path` contains a working, non-stub `python3` executable.
///
/// On macOS, `/usr/bin/python3` is a Command Line Tools stub when Xcode CLT is
/// not installed; invoking it directly can pop up an interactive GUI prompt, so
/// we check `xcode-select -p` before treating `/usr/bin/python3` as usable.
#[cfg(unix)]
fn has_working_system_python3(shell_path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    for dir in std::env::split_paths(shell_path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join("python3");
        let Ok(metadata) = std::fs::metadata(&candidate) else {
            continue;
        };
        if !metadata.is_file() || (metadata.permissions().mode() & 0o111 == 0) {
            continue;
        }
        #[cfg(target_os = "macos")]
        if candidate == Path::new("/usr/bin/python3") {
            let clt_installed = std::process::Command::new("/usr/bin/xcode-select")
                .arg("-p")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !clt_installed {
                continue;
            }
        }
        return true;
    }
    false
}

/// The interpreters a Worker container starts a skill script with, each by
/// its exact spelling.
///
/// Each sits in the Worker image's read-only root filesystem, so the `noexec`
/// temporary directory never stops it. The list is closed: a `#!` line is
/// text the script's author wrote, and no other word from it may name a
/// program.
#[cfg(unix)]
const CONTAINER_INTERPRETERS: [(&str, &str); 12] = [
    ("/bin/sh", "/bin/sh"),
    ("/usr/bin/sh", "/usr/bin/sh"),
    ("sh", "/bin/sh"),
    ("/bin/bash", "/bin/bash"),
    ("/usr/bin/bash", "/usr/bin/bash"),
    ("bash", "/bin/bash"),
    ("/usr/bin/python3", "/usr/bin/python3"),
    ("/usr/local/bin/python3", "/usr/local/bin/python3"),
    ("python3", "/usr/bin/python3"),
    ("/usr/bin/node", "/usr/bin/node"),
    ("/usr/local/bin/node", "/usr/local/bin/node"),
    ("node", "/usr/local/bin/node"),
];

/// The programs `#!/usr/bin/env` may look up for a Worker container's script.
#[cfg(unix)]
const CONTAINER_ENV_INTERPRETERS: [(&str, &str); 4] = [
    ("sh", "/bin/sh"),
    ("bash", "/bin/bash"),
    ("python3", "/usr/bin/python3"),
    ("node", "/usr/local/bin/node"),
];

/// The one program that resolves an interpreter by name.
#[cfg(unix)]
const CONTAINER_ENV: &str = "/usr/bin/env";

/// Builds the shell command a Worker container runs one skill script with.
///
/// The Worker mounts `/tmp` with `noexec`, so executing the private script
/// file fails with `EACCES`. The command instead starts the interpreter the
/// script's `#!` line names and hands it the file to read, which needs no
/// execute permission. Only an interpreter the Worker image ships is
/// accepted, by its exact spelling and with no argument of its own: the
/// `#!` line never reaches a shell as written. A script without a `#!` line
/// runs under `sh` when its name ends in `.sh`; any other script is refused,
/// because nothing names the program that should read it. Every word is
/// single-quoted, so a path or an argument can never become shell syntax.
#[cfg(unix)]
fn container_script_command(
    name: &str,
    path: &str,
    content: &str,
    arguments: &[String],
) -> Result<String, String> {
    let mut words: Vec<&str> = Vec::new();
    words.extend(container_script_interpreter(name, content)?);
    words.push(path);
    words.extend(arguments.iter().map(String::as_str));

    Ok(words
        .iter()
        .map(|word| single_quoted(word))
        .collect::<Vec<_>>()
        .join(" "))
}

/// Names the words that start `content` inside a Worker container.
///
/// The result is the interpreter alone, or `env` and the program it looks up.
/// The `#!` line ends at the first newline and drops a trailing `\r`, and it
/// holds no control character other than the separating tab: the kernel would
/// stop at a NUL, and anything else could hide a second word or line.
#[cfg(unix)]
fn container_script_interpreter(name: &str, content: &str) -> Result<Vec<&'static str>, String> {
    let first = content.lines().next().unwrap_or("");
    let Some(program) = first.strip_prefix("#!") else {
        if !name.ends_with(".sh") {
            return Err(format!(
                "{name:?} has no #! line and is not a .sh script, so this Computer cannot tell which interpreter runs it"
            ));
        }
        return Ok(vec!["/bin/sh"]);
    };
    if program
        .chars()
        .any(|character| character != '\t' && character.is_control())
    {
        return Err("the script's #! line holds a control character".to_owned());
    }
    let refused =
        "the script's #! line names an interpreter this Computer cannot run a skill script with";
    let mut words = program.split([' ', '\t']).filter(|word| !word.is_empty());
    match (words.next(), words.next(), words.next()) {
        (Some(interpreter), None, None) => CONTAINER_INTERPRETERS
            .iter()
            .find(|(allowed, _)| *allowed == interpreter)
            .map(|(_, resolved)| vec![*resolved])
            .ok_or_else(|| refused.to_owned()),
        (Some(env), Some(lookup), None) if env == CONTAINER_ENV => CONTAINER_ENV_INTERPRETERS
            .iter()
            .find(|(allowed, _)| *allowed == lookup)
            .map(|(_, resolved)| vec![*resolved])
            .ok_or_else(|| refused.to_owned()),
        _ => Err(refused.to_owned()),
    }
}

/// Quotes one word for the POSIX shell a runtime starts.
#[cfg(not(windows))]
fn single_quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// A Worker container's `/tmp` is `noexec`: a skill script there runs through
/// the interpreter its `#!` line names, and only through a known one.
#[cfg(all(test, unix))]
mod script_tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;
    use std::process::{Command, Stdio};

    use super::{
        LocalRuntime, MAX_SCRIPT_ARGUMENT_BYTES, MAX_SCRIPT_NAME_BYTES, container_script_command,
        split_script_name, unique_script_name, unique_script_name_with,
    };
    use crate::action::ActionStatus;

    /// A private script path, as the temporary directory and the unique
    /// suffix leave it.
    const PATH: &str = "/tmp/mail-read.sh.7-4242-1700000000000000000";
    /// A script that prints each argument in brackets, then its own path.
    const ECHO: &str = "#!/bin/sh\nprintf '[%s]' \"$@\"\nprintf '\\n%s' \"$0\"\n";

    /// The `node` program an ES-module skill script runs, when this machine
    /// has one.
    fn node_program() -> Option<std::path::PathBuf> {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .map(|directory| directory.join("node"))
            .find(|candidate| candidate.is_file())
    }

    #[test]
    fn a_unique_script_name_keeps_a_short_extension_last() {
        for (name, extension) in [
            ("coding-observe.mjs", ".mjs"),
            ("mail-send.sh", ".sh"),
            ("report.py", ".py"),
            ("tool.cjs", ".cjs"),
            ("a.b.c", ".c"),
            (".hidden.mjs", ".mjs"),
            ("中文脚本.mjs", ".mjs"),
            ("no-extension", ""),
            (".hidden", ""),
            ("name.", ""),
            ("name.123", ""),
            ("name.too-long-for-an-extension", ""),
        ] {
            let unique = unique_script_name(name);
            assert!(
                unique.len() <= MAX_SCRIPT_NAME_BYTES,
                "{name:?} stays within the limit: {unique:?}"
            );
            assert_eq!(
                split_script_name(&unique).1,
                extension,
                "{name:?} keeps its extension: {unique:?}"
            );
        }
    }

    #[test]
    fn two_unique_script_names_for_one_script_differ() {
        assert_ne!(
            unique_script_name("coding-observe.mjs"),
            unique_script_name("coding-observe.mjs")
        );
    }

    #[test]
    fn a_unique_script_name_shortens_the_stem_on_a_character_boundary() {
        let marker = ".7-4242-1700000000000000000";
        let name = format!("{}.mjs", "中".repeat(100));
        // 255 - (27 + 4) leaves 224 bytes for the stem, which falls inside a
        // three-byte character, so the stem must stop at 222 bytes.
        let unique = unique_script_name_with(&name, marker, ".7");
        assert_eq!(
            unique,
            format!("{}.7-4242-1700000000000000000.mjs", "中".repeat(74))
        );
    }

    #[test]
    fn a_unique_script_name_uses_the_short_marker_when_the_marker_cannot_fit() {
        let marker = format!(".{}", "0".repeat(MAX_SCRIPT_NAME_BYTES));
        assert_eq!(
            unique_script_name_with("coding-observe.mjs", &marker, ".3"),
            ".3.mjs"
        );
    }

    #[test]
    fn a_unique_script_name_keeps_a_long_utf8_stem_whole() {
        for name in [
            format!("{}.mjs", "超长脚本名".repeat(40)),
            "中文脚本".repeat(50),
        ] {
            let unique = unique_script_name(&name);
            assert!(
                unique.len() <= MAX_SCRIPT_NAME_BYTES,
                "the unique name is bounded: {unique:?}"
            );
            let body = unique.strip_suffix(".mjs").unwrap_or(&unique);
            let (kept, marker) = body.split_once('.').expect("a unique marker");
            assert!(!kept.is_empty(), "the stem keeps a readable prefix");
            assert!(
                name.starts_with(kept),
                "the kept stem is a whole prefix of {name:?}: {kept:?}"
            );
            assert!(
                marker.starts_with(|character: char| character.is_ascii_digit()),
                "the counter follows the dot: {marker:?}"
            );
        }
    }

    /// Runs an ES-module skill script through a real Local runtime.
    ///
    /// Node decides how to load a file from its last extension, so this is the
    /// path the P0 broke: the unique suffix turned `coding-observe.mjs` into
    /// `coding-observe.mjs.<suffix>` and Node refused the unknown extension.
    /// The script starts from the shebang the runtime executes directly, which
    /// is why the failure only shows through `run_script`, not through
    /// `node <path>`.
    #[tokio::test]
    async fn a_local_runtime_runs_an_esm_skill_script_with_its_extension_intact() {
        if node_program().is_none() {
            eprintln!("node is not installed, so the ES-module skill-script test is skipped");
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let runtime =
            LocalRuntime::machine(directory.path().join("bot")).expect("a machine runtime");
        let script = concat!(
            "#!/usr/bin/env node\n",
            "import { createHash } from \"node:crypto\";\n",
            "console.log(createHash(\"sha256\").update(\"neha\").digest(\"hex\"));\n",
        );

        let result = runtime.run_script("coding-observe.mjs", script, &[]).await;

        assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
        let stdout = &result.output.shell.as_ref().expect("a shell result").stdout;
        assert_eq!(
            stdout.trim(),
            "a86d61e4c4516ca829dfb5a3b31186e0b2c11268b2d2a225384df86f71b72944"
        );
    }

    /// The shipped observer is the script every Unix Bot calls, so the real
    /// bytes go through the same private-copy path the Bot uses.
    #[tokio::test]
    async fn the_shipped_observer_runs_through_the_private_script_copy() {
        if node_program().is_none() {
            eprintln!("node is not installed, so the shipped observer test is skipped");
            return;
        }
        let package = neha::builtin_plugins::find("coding").expect("the coding package");
        let files = neha::builtin_plugins::files(package);
        let content = String::from_utf8(files["skills/coding/scripts/coding-observe.mjs"].clone())
            .expect("the observer is UTF-8");
        let directory = tempfile::tempdir().unwrap();
        let runtime =
            LocalRuntime::machine(directory.path().join("bot")).expect("a machine runtime");

        // A missing session id answers `not_found` on every home, so the
        // assertion does not depend on this machine's own agent sessions.
        let result = runtime
            .run_script(
                "coding-observe.mjs",
                &content,
                &[
                    "status".to_owned(),
                    "--agent".to_owned(),
                    "claude".to_owned(),
                    "--id".to_owned(),
                    "missing-session".to_owned(),
                ],
            )
            .await;

        assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
        let stdout = &result.output.shell.as_ref().expect("a shell result").stdout;
        let answer: serde_json::Value =
            serde_json::from_str(stdout.trim()).unwrap_or_else(|error| {
                panic!("the observer answers one JSON object, not {stdout:?}: {error}")
            });
        assert!(
            answer["status"].is_string(),
            "the answer names its status: {answer}"
        );
        assert!(
            !stdout.contains("ERR_UNKNOWN_FILE_EXTENSION"),
            "the private copy kept its extension: {stdout}"
        );
    }

    #[test]
    fn a_container_script_runs_through_the_interpreter_its_shebang_names() {
        for (line, start) in [
            ("#!/bin/sh", "'/bin/sh'"),
            ("#!/usr/bin/sh", "'/usr/bin/sh'"),
            ("#!/bin/bash", "'/bin/bash'"),
            ("#!/usr/bin/bash", "'/usr/bin/bash'"),
            ("#!/usr/bin/python3", "'/usr/bin/python3'"),
            ("#!/usr/local/bin/python3", "'/usr/local/bin/python3'"),
            ("#!/usr/bin/node", "'/usr/bin/node'"),
            ("#!/usr/local/bin/node", "'/usr/local/bin/node'"),
            ("#!sh", "'/bin/sh'"),
            ("#!bash", "'/bin/bash'"),
            ("#!python3", "'/usr/bin/python3'"),
            ("#!node", "'/usr/local/bin/node'"),
            ("#!/usr/bin/env sh", "'/bin/sh'"),
            ("#!/usr/bin/env bash", "'/bin/bash'"),
            ("#!/usr/bin/env python3", "'/usr/bin/python3'"),
            ("#!/usr/bin/env node", "'/usr/local/bin/node'"),
            // What the kernel reads the same way: a blank after the `#!`,
            // a tab between `env` and its lookup, and a Windows line ending.
            ("#! /bin/sh", "'/bin/sh'"),
            ("#!/bin/sh  ", "'/bin/sh'"),
            ("#!/usr/bin/env\tsh", "'/bin/sh'"),
            ("#!/bin/sh\r", "'/bin/sh'"),
        ] {
            let content = format!("{line}\nexit 0\n");
            let command = container_script_command("mail-read.sh", PATH, &content, &[])
                .unwrap_or_else(|error| panic!("{line:?} must be accepted: {error}"));
            assert_eq!(command, format!("{start} '{PATH}'"), "{line:?}");
        }
    }

    #[test]
    fn a_container_script_refuses_every_other_shebang() {
        for line in [
            "#!/bin/sh; rm -rf /",
            "#!/bin/sh $(id)",
            "#!/bin/sh -c",
            "#!/bin/sh -x",
            "#!/bin/rm",
            "#!/usr/bin/perl",
            "#!/bin/busybox sh",
            "#!/usr/local/bin/python3 -I",
            "#!/usr/bin/env",
            "#!/usr/bin/env -S sh -c",
            "#!/usr/bin/env sh -c",
            "#!/usr/bin/env python",
            "#!/usr/bin/env perl",
            "#!/bin/env sh",
            "#! /bin/sh extra",
            "#!",
            "#!   ",
            "#!/bin/sh\u{0}",
            "#!/bin/sh\u{0} rm -rf /",
            "#!/bin/sh\r rm -rf /",
            "#!/bin/sh\u{b}",
            "#!/bin/sh\u{7f}",
        ] {
            let content = format!("{line}\nexit 0\n");
            assert!(
                container_script_command("mail-read.sh", PATH, &content, &[]).is_err(),
                "{line:?} must be refused"
            );
        }
    }

    #[test]
    fn a_container_script_without_a_shebang_needs_a_sh_name() {
        // A `#!` that is not the very first line is no shebang at all.
        for content in ["exit 0\n", "", "\n#!/bin/sh\nexit 0\n"] {
            let command = container_script_command("mail-send.sh", PATH, content, &[]).unwrap();
            assert_eq!(command, format!("'/bin/sh' '{PATH}'"), "{content:?}");
        }
        for name in [
            "mail-send",
            "mail-send.py",
            "mail-send.ps1",
            "mail-send.SH",
            "mail-send.sh.txt",
            "sh",
        ] {
            assert!(
                container_script_command(name, PATH, "exit 0\n", &[]).is_err(),
                "{name:?} has no #! line and is not a .sh script"
            );
        }
    }

    #[test]
    fn container_script_arguments_arrive_unchanged_without_the_execute_bit() {
        let arguments = [
            "two words",
            "it's",
            "a\"b",
            "$HOME",
            "`id`",
            "$(id)",
            "; rm -rf /",
            "--body=first\nsecond",
            "中文 参数",
            "-label:",
        ]
        .map(String::from);
        // The Worker's `/tmp` is `noexec`, so the script is only ever read:
        // a file without its execute bit reproduces that here.
        let fixture = tempfile::tempdir().unwrap();
        let script = fixture.path().join("mail-send.sh");
        let path = script.to_str().unwrap();
        let expected: String = arguments
            .iter()
            .map(|argument| format!("[{argument}]"))
            .collect();
        for content in [
            ECHO,
            "#!/usr/bin/env sh\nprintf '[%s]' \"$@\"\nprintf '\\n%s' \"$0\"\n",
        ] {
            std::fs::write(&script, content).unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o600)).unwrap();
            let command =
                container_script_command("mail-send.sh", path, content, &arguments).unwrap();
            let output = Command::new("sh")
                .arg("-c")
                .arg(&command)
                .current_dir(fixture.path())
                .stdin(Stdio::null())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            assert!(
                output.status.success(),
                "{stdout}{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(stdout, format!("{expected}\n{path}"));
        }

        // An apostrophe is the one character a single-quoted word cannot hold:
        // it leaves the quotes, is escaped, and returns.
        assert!(
            container_script_command("mail-send.sh", PATH, ECHO, &["it's".to_owned()])
                .unwrap()
                .contains("'it'\\''s'")
        );
    }

    #[tokio::test]
    async fn a_worker_container_runs_a_skill_script_through_its_interpreter() {
        let fixture = tempfile::tempdir().unwrap();
        let runtime = LocalRuntime::worker(fixture.path()).expect("a worker runtime");
        let result = runtime
            .run_script(
                "mail-read.sh",
                ECHO,
                &["two words".to_owned(), "it's".to_owned()],
            )
            .await;
        assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
        let stdout = &result.output.shell.as_ref().expect("a shell result").stdout;
        let (arguments, path) = stdout
            .split_once('\n')
            .expect("the script printed its arguments and its path");
        assert_eq!(arguments, "[two words][it's]");
        let path = Path::new(path.trim_end());
        assert!(
            path.starts_with(std::env::temp_dir()),
            "the script stays in the temporary directory: {}",
            path.display()
        );
        assert!(
            !path.exists(),
            "the finished run removes its private script: {}",
            path.display()
        );

        let result = runtime
            .run_script("exit.sh", "#!/bin/sh\nexit 3\n", &[])
            .await;
        assert_eq!(result.status, ActionStatus::Failed, "{result:?}");

        // A `#!` line the container cannot trust refuses the script before
        // any file is written.
        let result = runtime
            .run_script("refused.sh", "#!/bin/sh; rm -rf /\n", &[])
            .await;
        assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
        let left: Vec<_> = std::fs::read_dir(std::env::temp_dir())
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name())
            // Whatever the private copy is called, its stem still names the
            // script: the marker now sits before the extension.
            .filter(|name| name.to_string_lossy().starts_with("refused."))
            .collect();
        assert!(
            left.is_empty(),
            "a refused script leaves no private file: {left:?}"
        );
    }

    #[tokio::test]
    async fn a_script_argument_holds_a_whole_outgoing_draft_body() {
        assert_eq!(MAX_SCRIPT_ARGUMENT_BYTES, 16 * 1024);
        let fixture = tempfile::tempdir().unwrap();
        let runtime = LocalRuntime::new(fixture.path()).unwrap();
        // Multi-byte characters prove the limit counts bytes, not characters.
        let body = format!(
            "{}{}",
            "正".repeat(4_000),
            "x".repeat(MAX_SCRIPT_ARGUMENT_BYTES - 12_000)
        );
        assert_eq!(body.len(), MAX_SCRIPT_ARGUMENT_BYTES);
        let script = "#!/bin/sh\nprintf '%s' \"$1\"\n";

        let result = runtime
            .run_script("mail-send.sh", script, std::slice::from_ref(&body))
            .await;
        assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
        assert_eq!(
            result.output.shell.as_ref().expect("a shell result").stdout,
            body
        );

        let result = runtime
            .run_script("mail-send.sh", script, &[format!("{body}x")])
            .await;
        assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
        let error = result.error.unwrap_or_default();
        assert!(
            error.contains(&format!("larger than {MAX_SCRIPT_ARGUMENT_BYTES} bytes")),
            "the refusal names the limit: {error}"
        );
    }

    #[test]
    fn worker_container_shell_path_includes_home_toolchain_bins() {
        let fixture = tempfile::tempdir().unwrap();
        let workspace = fixture.path().join("workspace");
        let bot_home = workspace.join("coder");
        let local_bin = bot_home.join(".local/bin");
        let opencode_bin = bot_home.join(".opencode/bin");
        let pi_bin = bot_home.join(".pi/agent/bin");
        let managed_office_bin = bot_home.join(".neha/runtime/bin");
        for dir in [&local_bin, &opencode_bin, &pi_bin, &managed_office_bin] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let mut runtime = LocalRuntime::worker(&workspace).expect("worker runtime");
        runtime.cwd = Some(bot_home.clone());
        let path = runtime.unix_shell_path_for(std::ffi::OsStr::new("/usr/bin:/bin"), None);
        let parts: Vec<&str> = path.split(':').collect();
        assert!(
            parts.contains(&local_bin.to_str().unwrap()),
            "$HOME/.local/bin must join Worker PATH: {path}"
        );
        assert!(
            parts.contains(&opencode_bin.to_str().unwrap()),
            "$HOME/.opencode/bin must join Worker PATH: {path}"
        );
        assert!(
            parts.contains(&pi_bin.to_str().unwrap()),
            "$HOME/.pi/agent/bin must join Worker PATH: {path}"
        );
        assert!(
            !parts.contains(&managed_office_bin.to_str().unwrap()),
            "managed office runtime bin must not join Worker PATH: {path}"
        );
        let workspace_bin_pos = parts
            .iter()
            .position(|part| *part == "/workspace/.local/bin")
            .expect("/workspace/.local/bin present");
        let local_bin_pos = parts
            .iter()
            .position(|part| *part == local_bin.to_str().unwrap())
            .expect("bot home .local/bin present");
        assert!(
            workspace_bin_pos < local_bin_pos,
            "/workspace/.local/bin must keep priority ahead of discovered $HOME toolchains: {path}"
        );
    }

    #[test]
    fn unix_python_shebang_classification_and_fallback_helpers() {
        assert!(super::is_py_script("report.py"));
        assert!(super::is_py_script("REPORT.PY"));
        assert!(!super::is_py_script(".py"));
        assert!(!super::is_py_script("report.sh"));

        assert_eq!(
            super::python_shebang_kind("print('hi')\n"),
            super::PythonShebang::None
        );
        assert_eq!(
            super::python_shebang_kind("#!/usr/bin/env python3\nprint('hi')\n"),
            super::PythonShebang::EnvPython3
        );
        assert_eq!(
            super::python_shebang_kind("#!/usr/bin/python3\nprint('hi')\n"),
            super::PythonShebang::Other
        );
        assert_eq!(
            super::python_shebang_kind("#!/usr/bin/env python3 -u\nprint('hi')\n"),
            super::PythonShebang::Other
        );
        assert_eq!(
            super::script_command_with_interpreter(
                "/home/u/.neha/runtime/office/bin/python",
                "/tmp/a.py",
                &["it's".to_owned(), "two words".to_owned()],
            ),
            "'/home/u/.neha/runtime/office/bin/python' '/tmp/a.py' 'it'\\''s' 'two words'"
        );
        assert!(!super::has_working_system_python3(""));
    }
}
