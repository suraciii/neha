//! The environment one shell or managed process session starts with:
//! the `PATH` it searches, the daemon variables it never inherits, and
//! the Windows environment policy pipe and ConPTY spawns share.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::Command;

use super::super::{LocalRuntime, Mode};
#[cfg(windows)]
use super::secrets::host_secret_files;
#[cfg(windows)]
use super::windows_command::windows_shell_spec;
#[cfg(not(windows))]
use super::{HOSTED_CLI_DIR, HOSTED_WORKSPACE, SANDBOX_TMPDIR};
#[cfg(windows)]
use super::{TERM_DEFAULT, WindowsSpawnSpec};
#[cfg(windows)]
use crate::action::ActionResult;

#[cfg(not(windows))]
use neha::computer::{
    WORKER_HAS_BROWSER_CAPABILITY, WORKER_HAS_LIBREOFFICE_CAPABILITY,
    WORKER_HAS_OFFICE_PYTHON_CAPABILITY, WORKER_HAS_SCREEN_CAPABILITY,
};

impl LocalRuntime {
    /// Applies the common configuration and the request's environment.
    ///
    /// The environment arrives with the request: an action passes the runtime
    /// slot the Space filled for it, and a managed session passes its own
    /// frame's entries, because sessions do not share the shell lock and must
    /// never see another Run's credential.
    pub(super) fn configure_shell_command(
        &self,
        process: Command,
        environment: &[(String, String)],
    ) -> Command {
        #[cfg(windows)]
        {
            let mut process = process;
            process
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let (env_clear, env_remove, env_entries) =
                self.build_windows_env_spec(environment, &[], false);
            if env_clear {
                process.env_clear();
            }
            for key in env_remove {
                process.env_remove(key);
            }
            process.envs(env_entries).kill_on_drop(true);
            return process;
        }
        #[cfg(not(windows))]
        {
            self.configure_shell_command_with_env(
                process,
                environment,
                |key| std::env::var_os(key),
                std::env::vars_os().map(|(key, _)| key),
            )
        }
    }

    #[cfg(not(windows))]
    pub(super) fn configure_shell_command_with_env(
        &self,
        mut process: Command,
        environment: &[(String, String)],
        get_env: impl Fn(&str) -> Option<OsString>,
        host_keys: impl IntoIterator<Item = OsString>,
    ) -> Command {
        let machine_home = super::super::toolchain_path::machine_home_from(&get_env);
        let office_runtime = super::super::office_runtime::office_runtime_enabled_for(
            get_env("NEHA_OFFICE_RUNTIME").as_deref(),
        );
        let path = self.unix_shell_path_with_office_runtime(
            &get_env("PATH").unwrap_or_default(),
            machine_home.as_deref(),
            office_runtime,
        );
        process
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if matches!(self.mode, Mode::Machine) {
            // A Local command runs in the machine user's real terminal
            // environment: keep host variables (HOME/USERPROFILE, proxy,
            // toolchains, SSH agent, locale, etc.), strip daemon-owned
            // `NEHA_*` variables, and expose the Bot's folder in
            // `NEHA_WORKING_DIR` so Bot CLI downloads land there instead of
            // polluting real `$HOME`.
            for key in host_keys {
                if is_neha_env_key(&key) {
                    process.env_remove(key);
                }
            }
            process.env("PATH", path);
            if get_env("HOME").is_none_or(|value| value.is_empty()) {
                process.env("HOME", &self.root);
            }
            if get_env("TMPDIR").is_none_or(|value| value.is_empty()) {
                process.env("TMPDIR", SANDBOX_TMPDIR);
            }
            // Apply `NEHA_WORKING_DIR` after `environment` so no caller or Vault
            // entry can shadow the Bot's workspace destination.
            process
                .envs(environment.iter().cloned())
                .env("NEHA_WORKING_DIR", &self.root);
            // `NEHA_OFFICE_PYTHON` is the one daemon-computed machine fact
            // a Local shell receives. Set it after `environment` so a
            // host, caller, or Vault entry never supplies a different
            // path, and drop any such entry when no verified runtime is
            // available.
            match super::super::office_runtime::managed_office_python_from(&get_env) {
                Some(python) => {
                    process.env("NEHA_OFFICE_PYTHON", python);
                }
                None => {
                    process.env_remove("NEHA_OFFICE_PYTHON");
                }
            }
            process.kill_on_drop(true);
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
            let temporary = match self.mode {
                Mode::Managed => self.root.join(".tmp"),
                Mode::Machine => PathBuf::from(SANDBOX_TMPDIR),
            };
            (self.root.clone(), temporary)
        };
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
            for (key, default) in CONTAINER_SHELL_ENV {
                if let Some(value) = get_env(key)
                    .filter(|value| !value.is_empty())
                    .or_else(|| default.map(OsString::from))
                {
                    process.env(key, value);
                }
            }
        }
        process.envs(environment.iter().cloned()).kill_on_drop(true);
        // `NEHA_OFFICE_PYTHON` never comes from a caller or Vault entry in
        // a non-Local shell. Only a Worker container gets the image's
        // office interpreter; every other Managed or Hosted shell removes
        // the name.
        let fixed_python = if self.container && matches!(self.mode, Mode::Managed) {
            container_office_python_from(&get_env)
        } else {
            None
        };
        match fixed_python {
            Some(python) => {
                process.env("NEHA_OFFICE_PYTHON", python);
            }
            None => {
                process.env_remove("NEHA_OFFICE_PYTHON");
            }
        }
        process
    }

    /// Computes the authoritative Windows environment policy shared by pipe
    /// commands, skill scripts, and ConPTY spawns.
    #[cfg(windows)]
    fn build_windows_env_spec(
        &self,
        environment: &[(String, String)],
        secret_env: &[(String, String)],
        pty: bool,
    ) -> (bool, Vec<OsString>, Vec<(OsString, OsString)>) {
        let path = self.windows_shell_path(&std::env::var_os("PATH").unwrap_or_default());
        let mut entries: Vec<(OsString, OsString)> = Vec::new();
        let (env_clear, env_remove) = if matches!(self.mode, Mode::Machine) {
            let mut removed = Vec::new();
            for (key, _) in std::env::vars_os() {
                if is_neha_env_key(&key) {
                    removed.push(key);
                }
            }
            entries.push((OsString::from("PATH"), OsString::from(path)));
            let fallback_home = super::super::toolchain_path::machine_home()
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or_else(|| self.root.clone());
            if std::env::var_os("USERPROFILE").is_none_or(|value| value.is_empty()) {
                entries.push((
                    OsString::from("USERPROFILE"),
                    fallback_home.as_os_str().to_os_string(),
                ));
            }
            if std::env::var_os("HOME").is_none_or(|value| value.is_empty()) {
                entries.push((
                    OsString::from("HOME"),
                    fallback_home.as_os_str().to_os_string(),
                ));
            }
            if std::env::var_os("TMP").is_none_or(|value| value.is_empty()) {
                entries.push((OsString::from("TMP"), std::env::temp_dir().into_os_string()));
            }
            if std::env::var_os("TEMP").is_none_or(|value| value.is_empty()) {
                entries.push((
                    OsString::from("TEMP"),
                    std::env::temp_dir().into_os_string(),
                ));
            }
            for (key, value) in environment {
                if key.eq_ignore_ascii_case("NEHA_OFFICE_PYTHON") {
                    continue;
                }
                entries.push((OsString::from(key), OsString::from(value)));
            }
            // Apply `NEHA_WORKING_DIR` after `environment` so no caller or Vault
            // entry can shadow the Bot's workspace destination.
            entries.push((
                OsString::from("NEHA_WORKING_DIR"),
                self.root.as_os_str().to_os_string(),
            ));
            // A Windows Local shell receives only the verified managed
            // interpreter, after the request environment so no caller or
            // Vault entry can supply a different path.
            if let Some(python) = super::super::office_runtime::managed_office_python() {
                entries.push((
                    OsString::from("NEHA_OFFICE_PYTHON"),
                    python.into_os_string(),
                ));
            }
            (false, removed)
        } else {
            let temporary = self.root.join(".tmp");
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
                    entries.push((OsString::from(key), value));
                }
            }
            entries.push((OsString::from("HOME"), self.root.as_os_str().to_os_string()));
            entries.push((
                OsString::from("USERPROFILE"),
                self.root.as_os_str().to_os_string(),
            ));
            entries.push((OsString::from("TMP"), temporary.as_os_str().to_os_string()));
            entries.push((OsString::from("TEMP"), temporary.into_os_string()));
            entries.push((OsString::from("PATH"), OsString::from(path)));
            for (key, value) in environment {
                if key.eq_ignore_ascii_case("NEHA_OFFICE_PYTHON") {
                    continue;
                }
                entries.push((OsString::from(key), OsString::from(value)));
            }
            (true, Vec::new())
        };
        for (key, value) in secret_env {
            if key.eq_ignore_ascii_case("NEHA_OFFICE_PYTHON") {
                continue;
            }
            entries.push((OsString::from(key), OsString::from(value)));
        }
        if pty {
            let has_term = match environment
                .iter()
                .rev()
                .find(|(key, _)| key.eq_ignore_ascii_case("TERM"))
            {
                Some((_, value)) => !value.is_empty(),
                None => {
                    matches!(self.mode, Mode::Machine)
                        && std::env::vars_os().any(|(key, value)| {
                            !value.is_empty()
                                && key
                                    .to_str()
                                    .is_some_and(|key| key.eq_ignore_ascii_case("TERM"))
                        })
                }
            };
            if !has_term {
                entries.push((OsString::from("TERM"), OsString::from(TERM_DEFAULT)));
            }
        }
        (env_clear, env_remove, entries)
    }

    /// Builds a pure Windows spawn specification shared between pipe commands
    /// and ConPTY `CreateProcessW` sessions.
    #[cfg(windows)]
    pub(super) fn build_windows_spawn_spec(
        &self,
        command: &str,
        io_cwd: Option<&str>,
        io_env: &[(String, String)],
        io_secret_files: &[(String, String)],
        pty: bool,
    ) -> Result<WindowsSpawnSpec, ActionResult> {
        let session_cwd = self.resolve_session_cwd(io_cwd)?;
        let effective_cwd = session_cwd
            .as_deref()
            .unwrap_or_else(|| self.base())
            .to_path_buf();
        let (program, args, temporary_script) = windows_shell_spec(command, pty)?;
        let secrets = host_secret_files(io_secret_files).map_err(ActionResult::failed)?;
        let (env_clear, env_remove, env) = self.build_windows_env_spec(io_env, &secrets.env, pty);
        Ok(WindowsSpawnSpec {
            program,
            args,
            cwd: effective_cwd,
            env_clear,
            env_remove,
            env,
            _secret_files: secrets,
            _temporary_files: temporary_script.into_iter().collect(),
        })
    }

    /// The `PATH` a Windows shell or managed process session searches.
    ///
    /// A Local shell preserves inherited `PATH` directories in order and
    /// appends the toolchain `bin` directories discovered under the machine
    /// user's home, so coding-agent CLIs remain reachable even when the daemon
    /// started with a minimal service `PATH`. `cli_dir` stays first and
    /// deduplicated.
    #[cfg(windows)]
    pub(in super::super) fn windows_shell_path(&self, inherited: &OsStr) -> String {
        self.windows_shell_path_for(
            inherited,
            super::super::toolchain_path::machine_home().as_deref(),
        )
    }

    #[cfg(windows)]
    pub(super) fn windows_shell_path_for(
        &self,
        inherited: &OsStr,
        machine_home: Option<&Path>,
    ) -> String {
        let mut directories = Vec::new();
        for directory in std::env::split_paths(inherited) {
            Self::push_unique_windows(&mut directories, directory);
        }
        if matches!(self.mode, Mode::Machine)
            && let Some(home) = machine_home
        {
            for directory in super::super::toolchain_path::toolchain_bin_dirs(home) {
                Self::push_unique_windows(&mut directories, directory);
            }
        }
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
    /// A Local shell keeps the host's `PATH` directories first (after
    /// `cli_dir`, if set), appends any missing system defaults from
    /// [`SHELL_PATH`], and appends the toolchain `bin` directories discovered
    /// under the machine user's home so coding-agent CLIs remain reachable even
    /// when the daemon started under systemd, launchd, or a desktop bundle with
    /// a minimal `PATH`.
    #[cfg(not(windows))]
    pub(in super::super) fn unix_shell_path(&self, inherited: &OsStr) -> String {
        self.unix_shell_path_for(
            inherited,
            super::super::toolchain_path::machine_home().as_deref(),
        )
    }

    #[cfg(not(windows))]
    pub(super) fn unix_shell_path_for(
        &self,
        inherited: &OsStr,
        machine_home: Option<&Path>,
    ) -> String {
        self.unix_shell_path_with_office_runtime(
            inherited,
            machine_home,
            super::super::office_runtime::office_runtime_enabled(),
        )
    }

    #[cfg(not(windows))]
    fn unix_shell_path_with_office_runtime(
        &self,
        inherited: &OsStr,
        machine_home: Option<&Path>,
        office_runtime: bool,
    ) -> String {
        if self.hosted.is_some() {
            return match &self.cli_dir {
                // The CLI is mounted at a fixed sandbox path, not where it
                // sits on the host.
                Some(_) => format!("{HOSTED_CLI_DIR}:{SHELL_PATH}"),
                None => SHELL_PATH.to_owned(),
            };
        }
        let toolchain = if matches!(self.mode, Mode::Machine) {
            machine_home
                .map(|home| {
                    super::super::toolchain_path::toolchain_bin_dirs_with(home, office_runtime)
                })
                .unwrap_or_default()
        } else if self.container {
            let bot_home = self.cwd.as_deref().unwrap_or(self.root.as_path());
            super::super::toolchain_path::toolchain_bin_dirs_with(bot_home, false)
        } else {
            Vec::new()
        };
        let mut directories = Self::unrestricted_shell_path(inherited, &toolchain);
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

    /// The directories a managed or Local Unix shell searches.
    ///
    /// Preserves non-empty host `PATH` directories in order, appends missing
    /// system defaults from [`SHELL_PATH`], and appends the discovered
    /// toolchain `bin` directories, deduplicated.
    #[cfg(not(windows))]
    fn unrestricted_shell_path(inherited: &OsStr, toolchain: &[PathBuf]) -> Vec<PathBuf> {
        let mut directories = Vec::new();
        for directory in std::env::split_paths(inherited) {
            Self::push_unique(&mut directories, directory);
        }
        for directory in std::env::split_paths(SHELL_PATH) {
            Self::push_unique(&mut directories, directory);
        }
        for directory in toolchain {
            Self::push_unique(&mut directories, directory.clone());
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
}

/// The system directories a macOS shell searches for its commands.
///
/// A macOS app starts with a minimal `PATH`, and Homebrew installs its
/// programs under `/opt/homebrew` on Apple silicon and `/usr/local` on Intel.
/// Both prefixes and the system directories are searched, so a command finds
/// the same tools the User's own terminal does.
#[cfg(target_os = "macos")]
pub(super) const SHELL_PATH: &str =
    "/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// The system directories a shell searches on the other Unix platforms.
#[cfg(all(not(windows), not(target_os = "macos")))]
pub(super) const SHELL_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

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
/// The Worker image sets the image variables (`deploy/space.Dockerfile`), and
/// the Supervisor injects the standard proxy variables when
/// `NEHA_WORKER_EGRESS_PROXY` configures the Worker's egress proxy. Each one
/// changes where a language tool writes or connects: without the image
/// variables `uv`, `npm`, and `pnpm` would target the read-only root
/// filesystem instead of the mounted Workspace, and without the proxy
/// variables a sandboxed Worker cannot reach the internet through
/// `saas-egress-proxy`. The list is exact, so a shell inherits no other Worker
/// process variable, in particular no `NEHA_*` daemon configuration or
/// credential. `npm_config_store_dir` and `pnpm_config_store_dir` name pnpm's
/// cache under the two environment conventions the image records.
///
/// The one `NEHA_*` variable a Worker container shell receives is
/// `NEHA_OFFICE_PYTHON`: the image's own absolute executable interpreter when
/// it names one, otherwise [`CONTAINER_OFFICE_PYTHON`]. A caller or Vault
/// entry never supplies it.
#[cfg(not(windows))]
const CONTAINER_SHELL_ENV: [(&str, Option<&str>); 19] = [
    ("LANG", Some("C.UTF-8")),
    ("LC_ALL", None),
    ("UV_CACHE_DIR", Some("/workspace/.cache/uv")),
    ("UV_TOOL_DIR", Some("/workspace/.local/share/uv/tools")),
    ("UV_PYTHON_INSTALL_DIR", None),
    ("UV_TOOL_BIN_DIR", None),
    ("npm_config_cache", None),
    ("NPM_CONFIG_PREFIX", Some("/workspace/.local")),
    ("PNPM_HOME", Some("/workspace/.local")),
    ("npm_config_store_dir", None),
    ("pnpm_config_store_dir", None),
    ("HTTP_PROXY", None),
    ("HTTPS_PROXY", None),
    ("http_proxy", None),
    ("https_proxy", None),
    ("NO_PROXY", None),
    ("no_proxy", None),
    ("MPLBACKEND", None),
    ("MPLCONFIGDIR", Some("/workspace/.cache/matplotlib")),
];
/// The fixed interpreter path a Worker image preinstalls for Office work.
///
/// A Worker container shell exports `NEHA_OFFICE_PYTHON` at this path when the
/// image does not name another executable interpreter and this file exists, so
/// Local and Hosted Bots use the same environment variable. No Hosted bwrap or
/// Local managed shell receives it, and no caller or Vault entry can stand in
/// for it.
#[cfg(not(windows))]
const CONTAINER_OFFICE_PYTHON: &str = "/usr/bin/python3";

/// Returns whether an environment variable name starts with `NEHA_`
/// (ASCII case-insensitive), identifying daemon-owned configuration and
/// secrets that must be stripped from a native Local child shell.
///
/// `NEHA_OFFICE_PYTHON` is the only daemon-computed machine fact a Machine
/// shell receives, and it is not a secret: the inherited host value is still
/// stripped with every other `NEHA_*` entry, then the verified interpreter is
/// set from [`super::super::office_runtime::managed_office_python`] after the
/// request environment.
pub(in super::super) fn is_neha_env_key(key: &OsStr) -> bool {
    key.as_encoded_bytes()
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"NEHA_"))
}

/// Resolve the interpreter from the image, never a caller or Vault entry.
#[cfg(not(windows))]
fn container_office_python() -> Option<OsString> {
    container_office_python_from(|key| std::env::var_os(key))
}

#[cfg(not(windows))]
fn container_office_python_from(get_env: impl Fn(&str) -> Option<OsString>) -> Option<OsString> {
    get_env("NEHA_OFFICE_PYTHON")
        .into_iter()
        .chain(std::iter::once(OsString::from(CONTAINER_OFFICE_PYTHON)))
        .find(|value| is_executable_file(Path::new(value)))
}

#[cfg(not(windows))]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    path.is_absolute()
        && path.canonicalize().is_ok_and(|file| {
            !file.starts_with("/workspace")
                && file
                    .metadata()
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

/// Report tools, not protocol features. An old image can omit every name.
#[cfg(not(windows))]
pub fn worker_tool_capabilities() -> Vec<&'static str> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let directories = worker_tool_search_path_for(&path);
    worker_tool_capabilities_in(&directories, container_office_python().is_some())
}

/// Filters a Worker's search path to absolute image directories.
///
/// The writable `/workspace` mount and relative entries are excluded so a Bot
/// cannot make an image tool look present by planting a file there.
#[cfg(not(windows))]
pub(super) fn worker_tool_search_path_for(inherited: &OsStr) -> Vec<PathBuf> {
    LocalRuntime::unrestricted_shell_path(inherited, &[])
        .into_iter()
        .filter(|directory| directory.is_absolute() && !directory.starts_with("/workspace"))
        .collect()
}

/// Reports the tools found in `directories`, with the office Python result
/// supplied separately by the image's interpreter resolution.
#[cfg(not(windows))]
pub(super) fn worker_tool_capabilities_in(
    directories: &[PathBuf],
    office_python: bool,
) -> Vec<&'static str> {
    let mut capabilities = Vec::new();
    for (command, fact) in [
        ("Xvnc", WORKER_HAS_SCREEN_CAPABILITY),
        ("chromium", WORKER_HAS_BROWSER_CAPABILITY),
        ("soffice", WORKER_HAS_LIBREOFFICE_CAPABILITY),
    ] {
        if directories
            .iter()
            .any(|dir| is_executable_file(&dir.join(command)))
        {
            capabilities.push(fact);
        }
    }
    if office_python {
        capabilities.push(WORKER_HAS_OFFICE_PYTHON_CAPABILITY);
    }
    capabilities
}

/// Hosted Workers run Linux images; a Windows daemon has no image tools.
#[cfg(windows)]
pub fn worker_tool_capabilities() -> Vec<&'static str> {
    Vec::new()
}

#[cfg(windows)]
fn windows_path_eq(left: &Path, right: &Path) -> bool {
    left == right
        || left
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
}
