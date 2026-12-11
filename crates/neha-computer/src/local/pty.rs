//! The pseudo-terminal one managed session runs on.
//!
//! A managed terminal session needs a serial device: the command's standard
//! streams are the slave side, the daemon reads and writes the master, and the
//! slave becomes the command's controlling terminal so `isatty` and `/dev/tty`
//! work for an interactive CLI. The daemon opens the pair outside every
//! sandbox: only the slave's descriptors enter the child, never the sandbox's
//! own `/dev/pts`.
//!
//! Linux and macOS both provide `openpty`, and the controlling terminal is
//! claimed with `login_tty` in the child between fork and exec. Nothing here
//! is a public API: one managed session is the only caller.

use std::io;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd};
#[cfg(target_os = "macos")]
use std::path::PathBuf;
use std::process::Stdio;

use libc::c_int;

/// The terminal size a session starts with.
///
/// An interactive CLI draws against a size it can read; zero columns makes
/// several of them misbehave, and a wide, tall default suits the full-screen
/// tools the session exists for.
const COLUMNS: u16 = 120;
const ROWS: u16 = 40;

/// The master side of one session's terminal and the slave description.
pub(super) struct Pty {
    master: OwnedFd,
    slave: OwnedFd,
    /// The slave's device path, when the platform names one. macOS grants this
    /// exact path to the seatbelt profile; a Linux sandbox never needs it.
    #[cfg(target_os = "macos")]
    slave_path: Option<PathBuf>,
}

impl Pty {
    /// Opens one terminal pair.
    ///
    /// Both descriptors stay close-on-exec in the daemon, so only the child's
    /// duplicated standard streams cross `exec`. The slave keeps a number above
    /// two, because claiming the controlling terminal closes it afterwards.
    pub(super) fn open() -> Result<Self, String> {
        let mut master: c_int = -1;
        let mut slave: c_int = -1;
        let mut size = libc::winsize {
            ws_row: ROWS,
            ws_col: COLUMNS,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: both pointers name writable locals, and the optional name and
        // terminal settings are null, so the call touches only its own output.
        let opened = unsafe {
            libc::openpty(
                &raw mut master,
                &raw mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &raw mut size,
            )
        };
        if opened < 0 {
            return Err(format!(
                "cannot open a pseudo-terminal: {}",
                io::Error::last_os_error()
            ));
        }
        // SAFETY: `openpty` returned two fresh descriptors this function owns.
        let master = unsafe { OwnedFd::from_raw_fd(master) };
        // SAFETY: the same call owns the slave descriptor.
        let mut slave = unsafe { OwnedFd::from_raw_fd(slave) };
        set_close_on_exec(&master).map_err(|error| error.to_string())?;
        set_close_on_exec(&slave).map_err(|error| error.to_string())?;
        // The daemon watches the master through a tokio readiness type, which
        // requires a non-blocking descriptor; the slave stays blocking for the
        // command, whose standard streams are its copies.
        set_nonblocking(&master).map_err(|error| error.to_string())?;
        #[cfg(target_os = "macos")]
        let slave_path = tty_path(&slave);
        // A slave numbered below three would make the controlling-terminal
        // claim abandon a standard stream. The daemon keeps its own standard
        // streams, so this only guards a process started with them closed.
        if slave.as_raw_fd() <= 2 {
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

    /// Returns the slave descriptor the child claims as its controlling
    /// terminal.
    ///
    /// The descriptor is valid in the child because this `Pty` outlives the
    /// spawn that clones it.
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

/// Claims `descriptor` as this child's controlling terminal.
///
/// Runs between `fork` and `exec`, after the child's standard streams are the
/// slave. `login_tty` starts a new session, makes the terminal the controlling
/// one, moves it onto descriptors zero through two, and closes it afterwards.
/// It calls only `setsid`, `ioctl`, `dup2`, and `close`, which are safe there
/// and allocate nothing.
pub(super) fn claim_controlling_terminal(descriptor: RawFd) -> io::Result<()> {
    // SAFETY: the descriptor belongs to the spawning session and the calls
    // inside `login_tty` only change this forked child.
    if unsafe { libc::login_tty(descriptor) } < 0 {
        return Err(io::Error::last_os_error());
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

/// Marks one descriptor close-on-exec.
fn set_close_on_exec(descriptor: &OwnedFd) -> io::Result<()> {
    // SAFETY: this changes only `descriptor`'s own flags.
    let current = unsafe { libc::fcntl(descriptor.as_raw_fd(), libc::F_GETFD) };
    if current < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the same descriptor, and `FD_CLOEXEC` is a flag, not a pointer.
    if unsafe {
        libc::fcntl(
            descriptor.as_raw_fd(),
            libc::F_SETFD,
            current | libc::FD_CLOEXEC,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Duplicates one descriptor to a number above the standard streams.
fn raise_descriptor(descriptor: &OwnedFd) -> io::Result<OwnedFd> {
    // SAFETY: the source descriptor is valid and the request duplicates it at
    // three or above, which the caller now owns.
    let raised = unsafe { libc::fcntl(descriptor.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if raised < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fcntl` returned a fresh descriptor this function owns.
    Ok(unsafe { OwnedFd::from_raw_fd(raised) })
}

/// Names the terminal device behind one descriptor.
///
/// A platform that cannot name it returns `None`: the name serves the macOS
/// fence's exact path grant, and a terminal session still works without it.
#[cfg(target_os = "macos")]
fn tty_path(descriptor: &OwnedFd) -> Option<PathBuf> {
    let mut buffer = [0i8; 128];
    // SAFETY: the buffer is writable and its length is exact; the call fills it
    // with a NUL-terminated device path or fails.
    let named =
        unsafe { libc::ttyname_r(descriptor.as_raw_fd(), buffer.as_mut_ptr(), buffer.len()) };
    if named != 0 {
        return None;
    }
    let bytes: Vec<u8> = buffer
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| *byte as u8)
        .collect();
    let path = String::from_utf8(bytes).ok()?;
    (!path.is_empty()).then(|| PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::Pty;

    #[test]
    fn a_terminal_pair_names_its_slave_and_keeps_its_descriptors_private() {
        let pty = Pty::open().expect("a pseudo-terminal opens");
        assert!(pty.slave_fd() > 2);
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
    }
}
