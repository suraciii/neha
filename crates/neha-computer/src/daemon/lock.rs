//! The lock a running Local Computer daemon holds for one Space.
//!
//! `neha update` cannot see whether a daemon is serving a Space or whether a
//! Run is active on it, and replacing the executable under a running daemon
//! would leave it serving an image that no longer matches the disk. The daemon
//! takes an exclusive lock on a small file in the Computer home for as long as
//! it serves one Space; the update command tries the same lock before it
//! replaces anything. The operating system releases the lock when the process
//! ends, so a crash leaves nothing stale behind.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

/// The lock file's name for one Space inside the Computer home.
fn lock_path(computer_home: &Path, space_key: &str) -> PathBuf {
    let digest = digest_prefix(space_key);
    computer_home.join(format!("daemon-{digest}.lock"))
}

/// The first sixteen hex digits of a value's SHA-256, as a file-name-safe id.
fn digest_prefix(value: &str) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(value.as_bytes());
    digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A lock this process holds until the value is dropped.
#[derive(Debug)]
pub struct DaemonLock {
    _file: File,
}

impl DaemonLock {
    /// Takes the lock for one Space, or `None` when another daemon already
    /// serves it.
    ///
    /// The daemon keeps serving in that case exactly as it did before this
    /// lock existed: the lock informs `neha update`, it does not arbitrate
    /// between daemons.
    #[must_use]
    pub fn acquire(computer_home: &Path, space_key: &str) -> Option<Self> {
        let path = lock_path(computer_home, space_key);
        std::fs::create_dir_all(computer_home).ok()?;
        let file = open(&path)?;
        match file.try_lock() {
            Ok(()) => Some(Self { _file: file }),
            Err(TryLockError::WouldBlock) => None,
            Err(TryLockError::Error(_)) => None,
        }
    }
}

/// Whether a daemon holds the lock for one Space now.
///
/// An error opening the file is read as "held": the caller must not replace
/// an executable when it cannot tell.
#[must_use]
pub fn daemon_is_serving(computer_home: &Path, space_key: &str) -> bool {
    let Some(file) = open(&lock_path(computer_home, space_key)) else {
        return true;
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(_)) => true,
    }
}

/// Whether any daemon lock in this Computer home is currently held.
///
/// The executable is machine-wide, so one live daemon for any Space is enough
/// to make a standalone update unsafe. An unreadable directory or lock file is
/// treated as busy rather than risking replacement underneath a live process.
#[must_use]
pub fn any_daemon_is_serving(computer_home: &Path) -> bool {
    let entries = match std::fs::read_dir(computer_home) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
        Err(_) => return true,
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => return true,
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("daemon-") || !name.ends_with(".lock") {
            continue;
        }
        let Some(file) = open(&entry.path()) else {
            return true;
        };
        match file.try_lock() {
            Ok(()) => {
                let _ = file.unlock();
            }
            Err(TryLockError::WouldBlock | TryLockError::Error(_)) => return true,
        }
    }
    false
}

/// Opens the lock file without truncating another owner's contents.
fn open(path: &Path) -> Option<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path).ok()
}

#[cfg(test)]
mod tests {
    use super::{DaemonLock, any_daemon_is_serving, daemon_is_serving, lock_path};

    #[test]
    fn a_held_lock_is_visible_to_another_reader_until_it_is_dropped() {
        let home = tempfile::tempdir().unwrap();
        let key = "http://127.0.0.1:7337";
        assert!(!daemon_is_serving(home.path(), key), "nothing serves yet");
        assert!(lock_path(home.path(), key).starts_with(home.path()));
        let lock = DaemonLock::acquire(home.path(), key).expect("the first daemon takes the lock");
        assert!(daemon_is_serving(home.path(), key));
        assert!(
            DaemonLock::acquire(home.path(), key).is_none(),
            "a second daemon of one Space cannot take it"
        );
        assert!(
            !daemon_is_serving(home.path(), "http://127.0.0.1:7338"),
            "another Space is independent"
        );
        drop(lock);
        assert!(
            !daemon_is_serving(home.path(), key),
            "the lock leaves with its process"
        );
        assert!(DaemonLock::acquire(home.path(), key).is_some());
    }

    #[test]
    fn any_space_daemon_lock_blocks_a_machine_wide_update() {
        let home = tempfile::tempdir().unwrap();
        assert!(!any_daemon_is_serving(home.path()));
        let lock = DaemonLock::acquire(home.path(), "https://b.example.com").unwrap();
        assert!(any_daemon_is_serving(home.path()));
        drop(lock);
        assert!(!any_daemon_is_serving(home.path()));
    }
}
