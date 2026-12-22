//! The Hosted bubblewrap sandbox: the minimal rootfs a Hosted shell
//! gets, the sealed anonymous descriptors a script and its secrets ride
//! on, and the child hooks that keep every other inherited descriptor
//! out of the command.

use std::ffi::OsString;
#[cfg(target_os = "linux")]
use std::io::{Seek as _, SeekFrom};
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use neha_sandbox::sandbox::resolver_mount_args;

#[cfg(target_os = "linux")]
use super::super::FILE_MODE;
use super::super::RuntimeError;
#[cfg(target_os = "linux")]
use super::SANDBOX_TMPDIR;
use super::script::SealedScript;
#[cfg(target_os = "linux")]
use super::script::{SCRIPT_DIR, SCRIPT_FD, SCRIPT_MODE};
#[cfg(target_os = "linux")]
use super::secrets::{SECRET_DIR, SECRET_MEMFD_NAME, SecretFiles, secret_file_name};
use super::{HOSTED_CLI_DIR, HOSTED_WORKSPACE};

/// Finds `bwrap` on the machine user's `PATH`.
pub(in super::super) fn find_bwrap() -> Option<PathBuf> {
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

/// Refuses a Hosted layout whose read-only mounts would expose a protected
/// root.
///
/// The sandbox mounts the system directories and the CLI's directory. The
/// Space home must not sit inside either mount, and the CLI directory must not
/// sit inside the Space home: in both cases the read-only mount would still
/// reveal the record, a secret, or another Workspace.
pub(in super::super) fn validate_hosted_mounts(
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
pub(super) fn hosted_sandbox_args(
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

/// Adds one sealed script to a sandbox's arguments as a read-only data mount.
///
/// The arguments end with the `--` separating bubblewrap's own arguments, and
/// the mount goes last: a later bind (a grant, the run's directory) must not
/// hide the private directory it lands in.
#[cfg(target_os = "linux")]
pub(super) fn mount_script(arguments: &mut Vec<OsString>, script: Option<&SealedScript>) {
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
pub(super) fn mount_script(_arguments: &mut Vec<OsString>, _script: Option<&SealedScript>) {}

/// Moves one sealed script's descriptor to `SCRIPT_FD` in the child that is
/// about to start bubblewrap.
///
/// The hook runs between `fork` and `exec`, where only async-signal-safe calls
/// are allowed: `dup2`, `fcntl`, and `close` are, and they allocate nothing.
/// `dup2` also clears the close-on-exec flag on the destination, so bubblewrap
/// inherits the descriptor; a separate descriptor number is closed so only the
/// one copy remains.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub(super) fn install_script_fd(script_fd: libc::c_int) -> std::io::Result<()> {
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
pub(super) fn mark_inherited_fds_close_on_exec() -> std::io::Result<()> {
    close_range_cloexec(libc::SYS_close_range)
}

/// Runs `close_range(3, ~0, CLOSE_RANGE_CLOEXEC)` through `syscall_number`.
///
/// The number is a parameter only so a test can prove the error path without a
/// kernel that lacks `close_range`: a failure must refuse the spawn rather
/// than fall back to an incomplete scan.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub(super) fn close_range_cloexec(syscall_number: libc::c_long) -> std::io::Result<()> {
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
#[allow(unsafe_code)]
pub(super) fn install_secret_fds(fds: &[libc::c_int]) -> std::io::Result<()> {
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
pub(super) fn bubblewrap_secret_files(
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
#[allow(unsafe_code)]
pub(super) fn probe_script_binding(bwrap: &Path) -> Result<(), String> {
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

/// Creates one anonymous in-memory file holding `bytes` with `mode`, and
/// rewinds it.
///
/// `MFD_CLOEXEC` keeps the descriptor out of every child that is not handed it
/// explicitly; `MFD_ALLOW_SEALING` lets the caller seal the contents against
/// later writes. Nothing on disk ever names the bytes.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub(super) fn private_memfd(
    name: &std::ffi::CStr,
    bytes: &[u8],
    mode: u32,
) -> Result<std::fs::File, String> {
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
#[allow(unsafe_code)]
pub(super) fn sealed_secret(bytes: &[u8]) -> Result<std::fs::File, String> {
    // The child moves the script to `SCRIPT_FD` before it hands the secrets
    // over, so a secret that already held that number would be overwritten.
    let file = off_reserved_fds(
        private_memfd(SECRET_MEMFD_NAME, bytes, FILE_MODE)?,
        &[SCRIPT_FD],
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
/// them would be replaced by the script. The copy starts above `SCRIPT_FD`, so
/// it never lands on a one-digit number.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub(super) fn off_reserved_fds(
    file: std::fs::File,
    reserved: &[libc::c_int],
) -> Result<std::fs::File, String> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _};

    if !reserved.contains(&file.as_raw_fd()) {
        return Ok(file);
    }
    // SAFETY: `F_DUPFD_CLOEXEC` duplicates the live descriptor to a fresh
    // number; a successful return is owned by this scope.
    let moved = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, SCRIPT_FD + 1) };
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
