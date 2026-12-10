//! Linux stdio sandbox, launch, probe, and process lifetime.
//!
//! This module owns the bubblewrap policy. The parent owns the protocol,
//! session, descriptor-anchored working directory walk, and shared launch
//! validation.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::{Child, Command};

use neha_computer::sandbox::{RESOLVER_CONF, resolver_mount_args_for};

use super::{
    StdioError, StdioSpec, bwrap_environment, canonical_or_original, is_executable, prepare_launch,
    sandbox_unavailable_error, sandboxed_environment, unreachable_error,
};

/// The sanitized `PATH` a sandboxed server starts from.
#[cfg(target_os = "linux")]
pub(super) const BASE_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// The directories a sandboxed server needs to run, mounted read-only when
/// this machine has them.
#[cfg(target_os = "linux")]
const SYSTEM_DIRECTORIES: [&str; 8] = [
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/etc",
    "/usr/local",
    "/opt",
];

/// The fixed reason a Linux machine without bubblewrap reports.
#[cfg(target_os = "linux")]
const NO_BUBBLEWRAP: &str =
    "this machine has no bubblewrap, which a sandboxed stdio MCP server needs";

/// The fixed reason a Linux machine whose sandbox cannot start one reports.
#[cfg(target_os = "linux")]
const SANDBOX_SMOKE_FAILED: &str =
    "this machine's bubblewrap sandbox cannot start a stdio MCP server";

/// The fixed reason a system mount would expose the Space's home.
#[cfg(target_os = "linux")]
const HOME_EXPOSED: &str =
    "a system directory the sandbox mounts contains the Space's home, so it would expose it";

/// The fixed reason the host's resolver configuration cannot be shown.
#[cfg(target_os = "linux")]
const RESOLVER_UNUSABLE: &str = "the host's resolver configuration cannot be shown to the sandbox";

/// One Linux server process and the sandbox that owns its lifetime.
pub(super) struct Process {
    /// The bubblewrap process; `--die-with-parent` fences the server it starts.
    pub(super) child: Child,
}

impl Process {
    /// Builds and starts one server under the Linux sandbox.
    pub(super) async fn start(spec: &StdioSpec) -> Result<Self, StdioError> {
        let mut command = sandbox_command(spec)?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // A client that goes away without a shutdown never leaves its
            // server running: the child is killed with this struct.
            .kill_on_drop(true);
        let child = command
            .spawn()
            .map_err(|_| unreachable_error("the MCP server could not be started"))?;
        Ok(Self { child })
    }

    /// Kills the sandbox process; `--die-with-parent` ends the server too.
    pub(super) async fn kill(&mut self) {
        let _ = self.child.kill().await;
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // `kill_on_drop` makes the same promise for a clean drop; stating the
        // kill next to the process also covers a client that never opened.
        let _ = self.child.start_kill();
    }
}

/// Builds the command that starts one server under this platform's sandbox.
///
/// The command is bubblewrap's. Its own environment is cleared and then built
/// from trusted values only: bubblewrap is dynamically linked, and its loader
/// reads variables such as `LD_PRELOAD` before any namespace exists. The
/// package's values enter the sandbox with `--setenv` arguments instead, and
/// the credential — the one value that must never be an argument — is inherited
/// from this process's environment.
///
/// # Errors
///
/// Returns [`StdioError::Unusable`] when the specification cannot run and
/// [`StdioError::SandboxUnavailable`] when this machine has no sandbox for it
/// or a system mount would expose the Space's home.
#[cfg(target_os = "linux")]
pub fn sandbox_command(spec: &StdioSpec) -> Result<Command, StdioError> {
    let arguments = sandbox_arguments(spec)?;
    let bwrap = find_executable("bwrap").ok_or_else(|| sandbox_unavailable_error(NO_BUBBLEWRAP))?;
    let mut command = Command::new(bwrap);
    command
        .args(&arguments)
        .env_clear()
        .envs(bwrap_environment(spec));
    Ok(command)
}

/// The bubblewrap arguments that fence one stdio server.
///
/// The list is one policy: the machine is read-only, `/dev` is a minimal
/// device set of the sandbox's own, `/tmp` is fresh, the sandbox dies with the
/// Space, the network is shared (a server reaches its own endpoint), the
/// package is read-only, and the package's data directory is the only writable
/// mount. No argument mounts the Space's home, the host's `/tmp`, or any other
/// directory of this machine beyond the system directories; a home that one of
/// those system directories would expose is refused before an argument is
/// built.
///
/// The server's environment is completed here too: the package's variables and
/// the Space's two roots enter as `--setenv` pairs, so they are data for the
/// sandbox rather than variables of the dynamically linked bubblewrap process.
/// `PLUGIN_ROOT` and `PLUGIN_DATA` come last, so a package cannot override
/// them.
#[cfg(target_os = "linux")]
fn sandbox_arguments(spec: &StdioSpec) -> Result<Vec<OsString>, StdioError> {
    sandbox_arguments_with(spec, Path::new(RESOLVER_CONF))
}

/// [`sandbox_arguments`] for one resolver configuration path.
///
/// Production launches pass the host's [`RESOLVER_CONF`]; a test passes a
/// temporary layout so the symlink rule is exercised on every machine.
#[cfg(target_os = "linux")]
fn sandbox_arguments_with(spec: &StdioSpec, resolver: &Path) -> Result<Vec<OsString>, StdioError> {
    // The Space's home is compared with the system mounts before anything the
    // launch writes: a launch that would expose it creates nothing.
    let system_mounts = mounted_system_directories();
    check_space_home(&spec.space_home, &system_mounts)?;
    prepare_launch(spec)?;
    let mut arguments = Vec::new();
    for flag in [
        "--die-with-parent",
        "--unshare-all",
        "--share-net",
        "--new-session",
    ] {
        arguments.push(OsString::from(flag));
    }
    // A directory this machine does not have (a distribution without
    // `/usr/local`, a merged `/bin`) is skipped rather than mounted empty.
    for directory in &system_mounts {
        arguments.push(OsString::from("--ro-bind"));
        arguments.push(directory.as_os_str().to_owned());
        arguments.push(directory.as_os_str().to_owned());
    }
    // A resolver that names a file outside those mounts — systemd-resolved,
    // NetworkManager, NixOS — is bound as the one resolved file, so the
    // server resolves names. The whole `/run` is never mounted.
    arguments.extend(
        resolver_mount_args_for(resolver, &spec.private_roots, &system_mounts)
            .map_err(|_| sandbox_unavailable_error(RESOLVER_UNUSABLE))?,
    );
    arguments.push(OsString::from("--proc"));
    arguments.push(OsString::from("/proc"));
    arguments.push(OsString::from("--dev"));
    arguments.push(OsString::from("/dev"));
    arguments.push(OsString::from("--tmpfs"));
    arguments.push(OsString::from("/tmp"));
    arguments.push(OsString::from("--ro-bind"));
    arguments.push(spec.plugin_root.as_os_str().to_owned());
    arguments.push(spec.plugin_root.as_os_str().to_owned());
    arguments.push(OsString::from("--bind"));
    arguments.push(spec.plugin_data.as_os_str().to_owned());
    arguments.push(spec.plugin_data.as_os_str().to_owned());
    for (name, value) in sandboxed_environment(spec) {
        arguments.push(OsString::from("--setenv"));
        arguments.push(name);
        arguments.push(value);
    }
    arguments.push(OsString::from("--chdir"));
    arguments.push(spec.cwd.as_os_str().to_owned());
    arguments.push(OsString::from("--"));
    arguments.push(spec.command.as_os_str().to_owned());
    arguments.extend(spec.args.iter().map(OsString::from));
    Ok(arguments)
}

/// The system directories this machine has, as they will be mounted.
#[cfg(target_os = "linux")]
fn mounted_system_directories() -> Vec<PathBuf> {
    SYSTEM_DIRECTORIES
        .iter()
        .map(PathBuf::from)
        .filter(|directory| directory.exists())
        .collect()
}

/// Refuses a Space home that one of the system mounts would expose.
///
/// Both sides of every comparison are resolved first, so a symlinked system
/// directory (`/bin` on a merged-`/usr` machine) cannot hide the home. A home
/// the mount equals, sits inside, or holds is refused: each of the three puts
/// at least the home's subtree in front of the sandbox.
#[cfg(target_os = "linux")]
fn check_space_home(space_home: &Path, system_mounts: &[PathBuf]) -> Result<(), StdioError> {
    let space_home = canonical_or_original(space_home);
    for mount in system_mounts {
        let mount = canonical_or_original(mount);
        if space_home.starts_with(&mount) || mount.starts_with(&space_home) {
            return Err(sandbox_unavailable_error(HOME_EXPOSED));
        }
    }
    Ok(())
}

/// The `PATH` a sandboxed server starts from.
#[cfg(target_os = "linux")]
pub(super) fn sandbox_path() -> OsString {
    OsString::from(BASE_PATH)
}

/// The directory a sandboxed server may treat as its temporary directory.
#[cfg(target_os = "linux")]
pub(super) fn sandbox_temp_directory(_spec: &StdioSpec) -> OsString {
    OsString::from("/tmp")
}

/// Resolves one program name on this machine's `PATH`.
#[cfg(target_os = "linux")]
fn find_executable(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(name))
        .find(|candidate| is_executable(candidate))
}

/// Whether this Space can run a stdio server in the sandbox the contract
/// requires: bubblewrap on Linux, or the administrator's explicit opt-in on
/// Windows. Every other machine cannot launch one at all.
///
/// This is the cheap check: it finds the sandbox program but starts nothing.
/// [`sandbox_smoke`] is the answer a launch or a list row uses, because a
/// sandbox that is installed can still refuse to start a process.
pub(crate) fn sandbox_available() -> bool {
    linux_sandbox_available()
}

#[cfg(target_os = "linux")]
fn linux_sandbox_available() -> bool {
    find_executable("bwrap").is_some()
}

/// Whether this Space's sandbox can actually start a program.
///
/// The install, a list row, and a launch all ask this instead of
/// [`sandbox_available`]: bubblewrap can be installed and still fail to start
/// anything, most often when the kernel leaves user namespaces disabled. The
/// probe runs bubblewrap with a trusted program this machine provides and the
/// sandbox flags a launch uses; no package code runs. The answer is asked once
/// and cached, so a listing that checks many servers starts one probe, and the
/// first check is the only one that may wait on it.
pub(crate) fn sandbox_smoke() -> bool {
    static SMOKE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

    *SMOKE.get_or_init(|| {
        if !sandbox_available() {
            return false;
        }
        sandbox_probe()
    })
}

/// Checks one Linux launch without creating its working directory.
pub(crate) fn check_launch(spec: &StdioSpec) -> Result<(), StdioError> {
    let system_mounts = mounted_system_directories();
    check_space_home(&spec.space_home, &system_mounts)?;
    resolver_mount_args_for(
        Path::new(RESOLVER_CONF),
        &spec.private_roots,
        &system_mounts,
    )
    .map_err(|_| sandbox_unavailable_error(RESOLVER_UNUSABLE))?;
    super::check_launch_spec(spec)
}

/// The fixed reason this machine cannot run a sandboxed stdio server.
///
/// It names no package, path, or credential: a list row and a failed launch may
/// both carry it.
pub(crate) fn sandbox_unavailable_reason() -> &'static str {
    if linux_sandbox_available() {
        SANDBOX_SMOKE_FAILED
    } else {
        NO_BUBBLEWRAP
    }
}

/// Runs the sandbox probe on the platform that has one.
///
/// Only Linux needs a probe: [`sandbox_available`] already answers without one
/// on Windows, and no other platform has a sandbox at all.
#[cfg(target_os = "linux")]
fn sandbox_probe() -> bool {
    let Some(bwrap) = find_executable("bwrap") else {
        return false;
    };
    let Some(program) = ["/bin/true", "/usr/bin/true"]
        .into_iter()
        .map(PathBuf::from)
        .find(|program| program.is_file())
    else {
        return false;
    };
    // The flags are the policy a launch uses, with the machine mounted at the
    // root in place of the package roots: a sandbox that cannot unshare a user
    // namespace, mount proc, or start a program fails here.
    std::process::Command::new(bwrap)
        .args([
            "--die-with-parent",
            "--unshare-all",
            "--share-net",
            "--new-session",
            "--ro-bind",
            "/",
            "/",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
            "--",
        ])
        .arg(program)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests;
