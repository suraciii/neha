//! The pseudo-terminal one managed session runs on.
//!
//! A managed terminal session needs a serial device: the command's standard
//! streams are the slave side, the daemon reads and writes the master, and the
//! slave becomes the command's controlling terminal so `isatty` and `/dev/tty`
//! work for an interactive CLI. The daemon opens the pair outside every
//! sandbox: only the slave's descriptors enter the child, never the sandbox's
//! own `/dev/pts`.
//!
//! The master and the slave are opened with `O_CLOEXEC` in the opening call
//! itself, so a concurrent spawn in another thread can never inherit either
//! descriptor between an open and a later `fcntl`. The slave is opened with
//! `O_NOCTTY`: the child claims it as its controlling terminal only after
//! `setsid` in the pre-exec closure.
//!
//! Linux and macOS both provide the POSIX pseudo-terminal calls. Nothing here
//! is a public API: one managed session is the only caller.

// FFI: POSIX pseudo-terminal setup (`posix_openpt`, `grantpt`, `unlockpt`,
// `ioctl`, `setsid`, `dup2`, `fcntl`) requires `libc` syscalls.
#![allow(unsafe_code)]

use std::ffi::CStr;
#[cfg(target_os = "macos")]
use std::ffi::OsStr;
use std::io;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd};
#[cfg(target_os = "macos")]
use std::os::unix::ffi::OsStrExt as _;
#[cfg(target_os = "macos")]
use std::path::PathBuf;
use std::process::Stdio;

/// The terminal size a session starts with.
///
/// An interactive CLI draws against a size it can read; zero columns makes
/// several of them misbehave, and a wide, tall default suits the full-screen
/// tools the session exists for.
/// The values live in `process_sessions`, which also sizes the VT100 parser,
/// so a session's terminal and the screen rendered from it cannot disagree.
const COLUMNS: u16 = super::process_sessions::TERMINAL_COLUMNS;
const ROWS: u16 = super::process_sessions::TERMINAL_ROWS;

/// Makes the slave this session's controlling terminal.
///
/// Darwin's `sys/ttycom.h` numbers it `_IO('t', 97)`; not every libc release
/// declares the constant for Apple targets, so the value is written where the
/// kernel ABI fixes it.
#[cfg(target_os = "macos")]
const TIOCSCTTY: libc::c_ulong = 0x2000_7461;
#[cfg(not(target_os = "macos"))]
const TIOCSCTTY: libc::c_ulong = libc::TIOCSCTTY as libc::c_ulong;

/// Sizes the terminal in character cells.
///
/// Darwin's `sys/ttycom.h` numbers it `_IOW('t', 103, struct winsize)`; the
/// constant is written here for the same reason as [`TIOCSCTTY`].
#[cfg(target_os = "macos")]
const TIOCSWINSZ: libc::c_ulong = 0x8008_7467;
#[cfg(not(target_os = "macos"))]
const TIOCSWINSZ: libc::c_ulong = libc::TIOCSWINSZ as libc::c_ulong;

/// The lowest descriptor number a PTY slave may keep.
///
/// On non-macOS Unix (Linux), bubblewrap moves a sealed script's descriptor
/// to `SCRIPT_FD` (3) in a `pre_exec` hook. Keeping the slave strictly above it
/// avoids any collision with that fixed sandbox descriptor as well as standard
/// streams 0..=2.
#[cfg(all(unix, not(target_os = "macos")))]
const MIN_SLAVE_FD: RawFd = super::SCRIPT_FD + 1;
#[cfg(target_os = "macos")]
const MIN_SLAVE_FD: RawFd = 3;

/// The master side of one session's terminal and the slave description.
pub(super) struct Pty {
    master: OwnedFd,
    slave: OwnedFd,
    /// The slave's device path, when the platform names one. A Linux sandbox
    /// never needs it.
    #[cfg(target_os = "macos")]
    slave_path: Option<PathBuf>,
}

impl Pty {
    /// Opens one terminal pair.
    ///
    /// Both descriptors stay close-on-exec in the daemon from the moment the
    /// kernel creates them, so only the child's standard streams cross `exec`.
    /// The slave keeps a number above two, because claiming the controlling
    /// terminal closes it afterwards.
    pub(super) fn open() -> Result<Self, String> {
        // SAFETY: `posix_openpt` returns a fresh descriptor that this function
        // owns; it reads no pointer and touches only the process's descriptor
        // table. `O_CLOEXEC` makes the close-on-exec flag atomic with creation.
        let opened = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_CLOEXEC) };
        if opened < 0 {
            return Err(format!(
                "cannot open a pseudo-terminal: {}",
                io::Error::last_os_error()
            ));
        }
        // SAFETY: the call above returned a descriptor this function owns.
        let master = unsafe { OwnedFd::from_raw_fd(opened) };
        // SAFETY: `grantpt` and `unlockpt` take the master this process owns
        // and change only the slave's permissions and lock state. They are
        // parent-side setup calls, not fork-time code.
        if unsafe { libc::grantpt(master.as_raw_fd()) } != 0 {
            return Err(format!(
                "cannot grant the session's terminal: {}",
                io::Error::last_os_error()
            ));
        }
        // SAFETY: the same live master descriptor.
        if unsafe { libc::unlockpt(master.as_raw_fd()) } != 0 {
            return Err(format!(
                "cannot unlock the session's terminal: {}",
                io::Error::last_os_error()
            ));
        }
        let slave_name = slave_name(&master).map_err(|error| error.to_string())?;
        // SAFETY: `slave_name` is a live NUL-terminated path and the flags make
        // a fresh close-on-exec, non-controlling descriptor this function owns.
        let opened = unsafe {
            libc::open(
                slave_name.as_ptr(),
                libc::O_RDWR | libc::O_CLOEXEC | libc::O_NOCTTY,
            )
        };
        if opened < 0 {
            return Err(format!(
                "cannot open the session's terminal: {}",
                io::Error::last_os_error()
            ));
        }
        // SAFETY: the `open` above returned a descriptor this function owns.
        let mut slave = unsafe { OwnedFd::from_raw_fd(opened) };
        let size = libc::winsize {
            ws_row: ROWS,
            ws_col: COLUMNS,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: the master is live and the size pointer names a local value
        // that outlives the call; the kernel copies the struct.
        if unsafe { libc::ioctl(master.as_raw_fd(), TIOCSWINSZ, &size) } < 0 {
            return Err(format!(
                "cannot size the session's terminal: {}",
                io::Error::last_os_error()
            ));
        }
        // The daemon watches the master through a tokio readiness type, which
        // requires a non-blocking descriptor; the slave stays blocking for the
        // command, whose standard streams are its copies.
        set_nonblocking(&master).map_err(|error| error.to_string())?;
        #[cfg(target_os = "macos")]
        // The device path is a path, not text: it is rebuilt from the bytes
        // the platform named instead of being decoded, so an unusual name
        // cannot silently drop the path.
        let slave_path = Some(PathBuf::from(OsStr::from_bytes(slave_name.as_bytes())));
        // Keep the slave strictly above the standard streams (and above
        // `SCRIPT_FD` on Linux bubblewrap) so no fixed child fd can collide
        // with it.
        if slave.as_raw_fd() < MIN_SLAVE_FD {
            slave = raise_descriptor(&slave).map_err(|error| error.to_string())?;
        }
        Ok(Self {
            master,
            slave,
            #[cfg(target_os = "macos")]
            slave_path,
        })
    }

    /// The slave's device path, when the platform names one.
    ///
    /// Only a macOS fence reads it: it grants this exact path to the sandbox.
    #[cfg(target_os = "macos")]
    pub(super) fn slave_path(&self) -> Option<&std::path::Path> {
        self.slave_path.as_deref()
    }

    /// Returns one standard stream handle for the child.
    pub(super) fn stdio(&self) -> Result<Stdio, String> {
        self.slave
            .try_clone()
            .map(Stdio::from)
            .map_err(|error| format!("cannot hand a terminal to the command: {error}"))
    }

    /// Returns the slave descriptor for tests.
    #[cfg(test)]
    pub(super) fn slave_fd(&self) -> RawFd {
        self.slave.as_raw_fd()
    }

    /// Gives the session the master end and lets the slave close.
    ///
    /// The child holds its own copies of the slave through its standard
    /// streams; the daemon keeps no slave after the spawn, so a terminal that
    /// every child closed reads end-of-file on the master.
    pub(super) fn into_master(self) -> OwnedFd {
        self.master
    }
}

/// Names the slave device behind one open master.
///
/// `ptsname` writes through libc's static buffer, so the copy is taken under a
/// process-wide lock; only the terminal-opening path calls this, once per
/// session. Both platforms provide the call, which `openpty` used to hide.
fn slave_name(master: &OwnedFd) -> io::Result<std::ffi::CString> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // SAFETY: the master is live, and the static buffer is safe to read while
    // the lock keeps another call from replacing it.
    let named = unsafe { libc::ptsname(master.as_raw_fd()) };
    if named.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a non-null return from `ptsname` names a NUL-terminated device
    // path in libc's static buffer, valid until the next call under this lock.
    let bytes = unsafe { CStr::from_ptr(named) }.to_bytes();
    std::ffi::CString::new(bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "the terminal path names no device",
        )
    })
}

/// Claims `descriptor` as this child's controlling terminal.
///
/// Runs between `fork` and `exec`, after the child's standard streams are the
/// slave. The sequence is explicit instead of `login_tty`: `setsid` starts
/// this child as a session leader, `TIOCSCTTY` makes the slave its controlling
/// terminal, `dup2` puts it on descriptors zero through two, and `close`
/// releases the extra descriptor. Every call is one syscall on this forked
/// child's own descriptors and session: none allocates, takes a lock, or
/// touches stdio.
///
/// `setsid`, `dup2`, and `close` are on the async-signal-safe list POSIX
/// guarantees (XSH 2.4.3). `ioctl` is not on that list, and POSIX does not
/// promise it is safe here. Its safety rests on the implementations the Unix
/// targets of this crate build against, each of which copies the third
/// argument and makes one `ioctl` system call, with no lock, allocation, or
/// cancellation handler: Darwin's libsystem_kernel and glibc
/// (`sysdeps/unix/sysv/linux/ioctl.c`). Another libc, such as musl or
/// bionic, needs the same reading of its `ioctl` before this runs on it.
pub(super) fn claim_controlling_terminal(descriptor: RawFd) -> io::Result<()> {
    // SAFETY: `setsid` changes only this forked child's session.
    if unsafe { libc::setsid() } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor is the live slave this child inherited, and
    // `TIOCSCTTY` reads no pointer from this process. Between fork and exec
    // this is safe only because the libcs named above implement `ioctl` as
    // one system call.
    if unsafe { libc::ioctl(descriptor, TIOCSCTTY, 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    for target in 0..=2 {
        if target == descriptor {
            continue;
        }
        // SAFETY: both descriptors belong to this child; `dup2` only replaces
        // the target's entry in its descriptor table.
        if unsafe { libc::dup2(descriptor, target) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    if descriptor > 2 {
        // SAFETY: this child owns the extra slave descriptor and no further
        // call in this closure uses it.
        unsafe { libc::close(descriptor) };
    }
    Ok(())
}

/// Puts one descriptor in non-blocking mode.
///
/// Only the master is watched asynchronously; a non-blocking slave would make
/// every command's own reads fail with `EAGAIN`.
fn set_nonblocking(descriptor: &OwnedFd) -> io::Result<()> {
    // SAFETY: this changes only `descriptor`'s own status flags.
    let current = unsafe { libc::fcntl(descriptor.as_raw_fd(), libc::F_GETFL) };
    if current < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the same descriptor, and `O_NONBLOCK` is a flag, not a pointer.
    if unsafe {
        libc::fcntl(
            descriptor.as_raw_fd(),
            libc::F_SETFL,
            current | libc::O_NONBLOCK,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Duplicates one descriptor to a number at or above [`MIN_SLAVE_FD`].
fn raise_descriptor(descriptor: &OwnedFd) -> io::Result<OwnedFd> {
    // SAFETY: the source descriptor is valid and the request duplicates it at
    // `MIN_SLAVE_FD` or above, which the caller now owns.
    let raised =
        unsafe { libc::fcntl(descriptor.as_raw_fd(), libc::F_DUPFD_CLOEXEC, MIN_SLAVE_FD) };
    if raised < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fcntl` returned a fresh descriptor this function owns.
    Ok(unsafe { OwnedFd::from_raw_fd(raised) })
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsRawFd as _;

    use super::Pty;

    #[test]
    fn a_terminal_pair_names_its_slave_and_keeps_its_descriptors_private() {
        let pty = Pty::open().expect("a pseudo-terminal opens");
        assert!(pty.slave_fd() >= super::MIN_SLAVE_FD);
        #[cfg(target_os = "macos")]
        {
            let path = pty.slave_path().expect("the platform names the slave");
            assert!(
                path.starts_with("/dev/"),
                "a terminal device lives under /dev: {}",
                path.display()
            );
        }
        // The slave is a terminal and the master is the other end of it.
        // SAFETY: both descriptors are live for this test's whole body.
        assert_eq!(unsafe { libc::isatty(pty.slave_fd()) }, 1);
        // Both descriptors are close-on-exec in the end. This only proves the
        // final flags: it cannot tell a flag the opening call requested from
        // one set afterwards, which is why the opening calls request it (see
        // `Pty::open`) and a concurrent spawn inherits neither descriptor.
        for descriptor in [pty.master.as_raw_fd(), pty.slave_fd()] {
            // SAFETY: the descriptor is live for this test's whole body.
            let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFD) };
            assert!(flags >= 0, "the descriptor has readable flags");
            assert!(
                flags & libc::FD_CLOEXEC != 0,
                "descriptor {descriptor} is close-on-exec from creation"
            );
        }
    }

    /// Spawning a PTY child whose earlier `pre_exec` installs a directory onto
    /// `SCRIPT_FD` must claim the controlling terminal cleanly via stdin
    /// (FD 0) and leave that fixed descriptor intact.
    #[cfg(target_os = "linux")]
    #[test]
    fn pty_spawn_succeeds_when_a_sandbox_fd_is_installed_in_earlier_pre_exec() {
        use std::io::Read as _;
        use std::os::unix::process::CommandExt as _;
        use std::process::Command;

        let dir = tempfile::tempdir().expect("a temporary directory");
        let dir_file = std::fs::File::open(dir.path()).expect("open temp dir");
        let dir_fd = dir_file.as_raw_fd();
        let sandbox_fd = super::super::SCRIPT_FD;

        let pty = Pty::open().expect("a pseudo-terminal opens");
        assert!(
            pty.slave_fd() > sandbox_fd,
            "slave fd {} must sit above SCRIPT_FD ({sandbox_fd})",
            pty.slave_fd()
        );

        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(format!(
                "test -t 0 && printf 'tty-ok ' > /dev/tty && test -d /proc/self/fd/{sandbox_fd} && printf 'fd-ok\n'"
            ))
            .stdin(pty.stdio().unwrap())
            .stdout(pty.stdio().unwrap())
            .stderr(pty.stdio().unwrap());
        // SAFETY: pre_exec #1 mirrors bubblewrap's SCRIPT_FD dup2; pre_exec #2
        // mirrors `configure_terminal_session` claiming stdin (fd 0).
        unsafe {
            command.pre_exec(move || {
                if dir_fd != sandbox_fd && libc::dup2(dir_fd, sandbox_fd) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::fcntl(sandbox_fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
            command.pre_exec(|| super::claim_controlling_terminal(libc::STDIN_FILENO));
        }

        let mut child = command.spawn().expect("PTY child spawns");
        // Drop `command` and `pty.slave` in the parent so only the child holds
        // the slave side; otherwise reading `master` waits forever for EOF.
        drop(command);
        let master = pty.into_master();
        // Restore blocking mode on master so `read_to_end` reads until EOF.
        // SAFETY: `master` is a live owned descriptor.
        let flags = unsafe { libc::fcntl(master.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        // SAFETY: clears O_NONBLOCK on the owned master descriptor.
        assert_eq!(
            unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags & !libc::O_NONBLOCK) },
            0
        );
        let status = child.wait().expect("child exits");
        assert!(status.success(), "child failed: {status}");
        let mut reader = std::fs::File::from(master);
        let mut output = Vec::new();
        let _ = reader.read_to_end(&mut output);
        let text = String::from_utf8_lossy(&output);
        assert!(
            text.contains("tty-ok") && text.contains("fd-ok"),
            "unexpected PTY output: {text:?}"
        );
    }
}
