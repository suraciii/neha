//! The Space's home directory.
//!
//! `NEHA_HOME` names one Space. The home holds the record, secrets, File
//! bytes, Computer workspaces, logs, and the scratch directories a running
//! Space needs.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use neha::id::Id;
use thiserror::Error;

/// The schema version this build writes.
pub use crate::schema::SCHEMA_VERSION;

/// The file name of the Space's database inside `db`.
pub const DATABASE_FILE: &str = "neha.sqlite3";

/// How long a start ignores a busy home lock that may belong to a fork.
///
/// `flock` locks live on the open file description, which `fork` copies into
/// the child: if another thread forks while this process holds the lock, the
/// child keeps it until exec closes its copy (the descriptor is close-on-exec).
/// That is a moment, not another Space, so a start retries within this grace
/// before it reports the home busy.
const HOME_LOCK_FORK_GRACE: Duration = Duration::from_millis(250);

/// How long one retry of a busy home lock waits before trying again.
const HOME_LOCK_RETRY: Duration = Duration::from_millis(5);

/// The lock file that marks a home as served by one Space.
///
/// It is a persistent marker: the file stays after the Space exits, and the
/// OS lock is what says whether a Space serves this home. Leaving it in place
/// avoids a cleanup race between the start that drops the lock and the next
/// start that creates it again.
const LOCK_FILE: &str = "space.lock";

/// The database file an older build wrote, renamed when the home opens.
pub(crate) const LEGACY_DATABASE_FILE: &str = "neha-1.sqlite3";

const DIRECTORIES: [&str; 9] = [
    "db",
    "secrets",
    "state",
    "tmp",
    "cache",
    "logs",
    "workspaces",
    "blobs",
    "plugin-data",
];

/// One Space's home directory.
#[derive(Clone, Debug)]
pub struct Home {
    root: PathBuf,
    /// Where the local ticket lives, when a caller names it.
    ///
    /// The Space resolves the ticket's configuration directory from the
    /// environment; a test names one so its Spaces never share the User's
    /// real `~/.config/neha`.
    ticket_directory: Option<PathBuf>,
    /// Whether the destructive preparation (directories, scratch clearing,
    /// legacy database rename) already ran for this value.
    prepared: bool,
}

impl Home {
    /// Reads `NEHA_HOME` and opens the Space it names.
    pub fn from_env() -> Result<Self, HomeError> {
        let root = std::env::var_os("NEHA_HOME").ok_or(HomeError::MissingEnv)?;

        Self::open(root)
    }

    /// Reads `NEHA_HOME` and locates the Space it names without preparing it.
    ///
    /// The startup path resolves first, takes the home lock, and only then
    /// calls `prepare_after_lock`: a refused second start must not
    /// create directories, clear the running Space's scratch, or rename its
    /// database.
    pub fn resolve_from_env() -> Result<Self, HomeError> {
        let root = std::env::var_os("NEHA_HOME").ok_or(HomeError::MissingEnv)?;

        Self::resolve(root)
    }

    /// Locates a home without creating its directories or touching its files.
    ///
    /// The root itself is created when it does not exist, because the home
    /// lock lives inside it; nothing else under it changes.
    pub fn resolve(root: impl Into<PathBuf>) -> Result<Self, HomeError> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        let root = fs::canonicalize(&root).unwrap_or(root);

        Ok(Self {
            root,
            ticket_directory: None,
            prepared: false,
        })
    }

    /// Opens a home, creating the directories it needs.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, HomeError> {
        let mut home = Self::resolve(root)?;
        home.prepare(true, true)?;

        Ok(home)
    }

    /// Prepares a resolved home once the caller holds its lock.
    ///
    /// This is the only preparation a startup may do: directory creation,
    /// scratch clearing, and the legacy database rename happen after the home
    /// lock, so they cannot disturb a Space that already serves the home.
    ///
    /// `local_hosted` says whether this Space owns a process-local Hosted
    /// Computer sandbox and therefore its `workspaces` root; `local_plugins`
    /// says whether it may run `stdio` MCP servers and therefore needs its
    /// `plugin-data` root. A deployment that has neither creates neither.
    pub(crate) fn prepare_after_lock(
        &mut self,
        local_hosted: bool,
        local_plugins: bool,
    ) -> Result<(), HomeError> {
        if self.prepared {
            return Ok(());
        }
        self.prepare(local_hosted, local_plugins)
    }

    /// Opens a home whose local ticket lives at `ticket_directory`.
    ///
    /// Tests use this to keep the configuration directory inside their own
    /// temporary home; production resolves it from `XDG_CONFIG_HOME`/`HOME`.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn open_with_ticket_directory(
        root: impl Into<PathBuf>,
        ticket_directory: impl Into<PathBuf>,
    ) -> Result<Self, HomeError> {
        let mut home = Self::open(root)?;
        home.ticket_directory = Some(ticket_directory.into());

        Ok(home)
    }

    /// Returns the ticket directory a caller named, if any.
    #[must_use]
    pub(crate) fn ticket_directory(&self) -> Option<&Path> {
        self.ticket_directory.as_deref()
    }

    /// Creates the directories the home needs, renames a legacy database, and
    /// clears the scratch directory.
    ///
    /// Startup calls this only after taking the home lock; `Home::open` does it
    /// for callers that own the home outright.
    fn prepare(
        &mut self,
        include_workspaces: bool,
        include_plugin_data: bool,
    ) -> Result<(), HomeError> {
        self.validate_layout()?;
        fs::create_dir_all(&self.root)?;
        for name in DIRECTORIES {
            if name == "workspaces" && !include_workspaces {
                continue;
            }
            if name == "plugin-data" && !include_plugin_data {
                continue;
            }
            fs::create_dir_all(self.root.join(name))?;
        }
        rename_legacy_database(&self.root)?;
        for path in [
            &self.root,
            &self.root.join("db"),
            &self.root.join("secrets"),
        ] {
            restrict(path)?;
        }
        clear_dir(&self.root.join("tmp"))?;
        self.prepared = true;

        Ok(())
    }

    /// Rejects symlinked or non-directory layout paths before Home preparation
    /// reads, writes, or changes permissions below the root.
    pub(crate) fn validate_layout(&self) -> Result<(), HomeError> {
        for name in ["db", "state", "secrets"] {
            let path = self.root.join(name);
            match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
                Ok(_) => {
                    return Err(HomeError::Layout(format!("{name} is not a real directory")));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(HomeError::Io(error)),
            }
        }
        let master_key = self.root.join("secrets").join("master.key");
        match fs::symlink_metadata(&master_key) {
            Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {}
            Ok(_) => {
                return Err(HomeError::Layout(
                    "secrets/master.key is not a regular file".to_owned(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(HomeError::Io(error)),
        }

        Ok(())
    }

    /// Returns the root of the home.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the record's database file.
    #[must_use]
    pub fn db_path(&self) -> PathBuf {
        self.root.join("db").join(DATABASE_FILE)
    }

    /// Returns the directory that holds the bytes of Files.
    #[must_use]
    pub fn blobs_dir(&self) -> PathBuf {
        self.root.join("blobs")
    }

    /// Returns the legacy directory that held installed packages.
    #[must_use]
    pub fn plugins_dir(&self) -> PathBuf {
        self.root.join("plugins")
    }

    /// Returns the directory that holds a package's data.
    #[must_use]
    pub fn plugin_data_dir(&self, name: &str) -> PathBuf {
        self.root.join("plugin-data").join(name)
    }

    /// Returns the root of a Computer's Workspace.
    #[must_use]
    pub fn workspace_dir(&self, computer: Id) -> PathBuf {
        self.root.join("workspaces").join(computer.to_string())
    }

    /// Returns the directory one Bot works in inside its Computer's Workspace.
    #[must_use]
    pub fn bot_workspace_dir(&self, computer: Id, bot: Id) -> PathBuf {
        self.workspace_dir(computer).join(bot.to_string())
    }
}

pub(crate) fn rename_legacy_database(root: &Path) -> Result<(), HomeError> {
    let db = root.join("db");
    let current = db.join(DATABASE_FILE);
    let legacy = db.join(LEGACY_DATABASE_FILE);
    if current.exists() || !legacy.exists() {
        return Ok(());
    }

    // SQLite finds a write-ahead log and its shared memory by the database
    // file's name. Move them first so a crash between the renames leaves both
    // halves under the new name.
    for suffix in ["-wal", "-shm"] {
        let from = db.join(format!("{LEGACY_DATABASE_FILE}{suffix}"));
        if from.exists() {
            fs::rename(&from, db.join(format!("{DATABASE_FILE}{suffix}")))?;
        }
    }
    fs::rename(&legacy, &current)?;

    Ok(())
}

fn restrict(path: &Path) -> Result<(), HomeError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }

    Ok(())
}

fn clear_dir(path: &Path) -> Result<(), HomeError> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let target = entry.path();
        if target.is_dir() {
            fs::remove_dir_all(target)?;
        } else {
            fs::remove_file(target)?;
        }
    }

    Ok(())
}

/// The exclusive lock on one home, held while a Space serves it.
///
/// One Space per home: a second server on the same home would replay the
/// record once and then act on a stale projection while the first appends, so
/// it is refused before it reads the configuration, the record, or the
/// identity data. The lock is an OS file lock on `<home>/space.lock`; the OS
/// releases it when this value drops, including when the process exits.
pub struct HomeLock {
    /// The locked file. The lock lives exactly as long as this handle.
    _file: fs::File,
}

/// Reports whether a live Space holds the lock file in `root`.
pub fn home_lock_held(root: &Path) -> Result<bool, HomeLockError> {
    let path = root.join(LOCK_FILE);
    if !path.is_file() {
        return Ok(false);
    }
    let file = fs::OpenOptions::new().read(true).write(true).open(&path)?;
    match lock_exclusive(&file) {
        Ok(()) => Ok(false),
        Err(HomeLockError::Busy) => Ok(true),
        Err(error) => Err(error),
    }
}

impl HomeLock {
    /// Takes the exclusive lock on a home, or reports that another Space holds it.
    ///
    /// The lock file is created when it does not exist and left in place after
    /// the Space exits; only the lock itself is transient.
    #[doc(hidden)]
    pub fn acquire(home: &Home) -> Result<Self, HomeLockError> {
        let path = home.root().join(LOCK_FILE);
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        // A fork copies the lock file's descriptor, and the OS keeps the
        // flock busy until the child's exec closes the copy: the lock outlives
        // this process's own close for that moment, so an immediate restart
        // would see a false Busy. The window is not another Space, so wait it
        // out briefly; a lock another Space really holds stays busy.
        let deadline = std::time::Instant::now() + HOME_LOCK_FORK_GRACE;
        loop {
            match lock_exclusive(&file) {
                Ok(()) => break,
                Err(HomeLockError::Busy) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(HOME_LOCK_RETRY);
                }
                Err(error) => return Err(error),
            }
        }

        Ok(Self { _file: file })
    }
}

/// A home another Space already serves.
#[derive(Debug, Error)]
pub enum HomeLockError {
    /// Another Space holds the home's lock.
    #[error("another Space is already running in this home")]
    Busy,
    /// The lock file cannot be opened or locked.
    #[error("cannot lock the home directory: {0}")]
    Io(#[from] std::io::Error),
}

#[cfg(unix)]
fn lock_exclusive(file: &fs::File) -> Result<(), HomeLockError> {
    use std::os::unix::io::AsRawFd;

    // SAFETY: `file` owns this descriptor for the call and the lock attaches
    // to the open file description it names, not to memory. `flock` neither
    // reads nor writes anything else.
    let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if result == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(code) if code == libc::EWOULDBLOCK || code == libc::EAGAIN => Err(HomeLockError::Busy),
        _ => Err(HomeLockError::Io(error)),
    }
}

#[cfg(windows)]
fn lock_exclusive(file: &fs::File) -> Result<(), HomeLockError> {
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    // A zeroed `OVERLAPPED` locks the whole file from offset zero; the call
    // only writes to it while running.
    // SAFETY: `OVERLAPPED` is a plain Win32 struct that is valid when zeroed,
    // and the pointer below is valid for the duration of the call.
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    // SAFETY: the handle belongs to `file`, which outlives the call. The flags
    // ask for one exclusive, non-blocking whole-file lock on that handle.
    let locked = unsafe {
        LockFileEx(
            file.as_raw_handle() as HANDLE,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            u32::MAX,
            u32::MAX,
            &mut overlapped,
        )
    };
    if locked != 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(code) if code == ERROR_LOCK_VIOLATION as i32 => Err(HomeLockError::Busy),
        _ => Err(HomeLockError::Io(error)),
    }
}

/// A home that cannot be opened.
#[derive(Debug, Error)]
pub enum HomeError {
    /// `NEHA_HOME` is not set.
    #[error("NEHA_HOME is not set")]
    MissingEnv,
    /// The directory cannot be read or written.
    #[error("cannot use the home directory: {0}")]
    Io(#[from] std::io::Error),
    /// A required layout path is a symlink or has the wrong file type.
    #[error("the home layout is unsafe: {0}")]
    Layout(String),
}

#[cfg(test)]
mod tests {
    use super::Home;

    #[test]
    fn resolving_a_home_touches_nothing_until_preparation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("tmp")).unwrap();
        std::fs::write(dir.path().join("tmp").join("marker"), b"keep").unwrap();
        std::fs::create_dir_all(dir.path().join("db")).unwrap();
        std::fs::write(dir.path().join("db").join("neha-1.sqlite3"), b"record").unwrap();

        let mut home = Home::resolve(dir.path()).unwrap();

        assert!(
            dir.path().join("tmp").join("marker").exists(),
            "resolution does not clear scratch"
        );
        assert!(
            dir.path().join("db").join("neha-1.sqlite3").exists(),
            "resolution does not rename the record"
        );

        home.prepare_after_lock(false, false).unwrap();

        assert!(
            !dir.path().join("tmp").join("marker").exists(),
            "preparation clears scratch"
        );
        assert!(
            dir.path().join("db").join("neha.sqlite3").exists(),
            "preparation renames the legacy record"
        );
        assert!(!dir.path().join("db").join("neha-1.sqlite3").exists());
    }

    #[test]
    fn a_hosted_sandbox_creates_only_the_workspace_root() {
        let dir = tempfile::tempdir().unwrap();
        let mut home = Home::resolve(dir.path()).unwrap();

        home.prepare_after_lock(true, false).unwrap();

        assert!(dir.path().join("workspaces").is_dir());
        assert!(
            !dir.path().join("plugin-data").exists(),
            "a Space that may not run a stdio server has no package data root"
        );
        assert!(dir.path().join("db").is_dir());
        assert!(dir.path().join("state").is_dir());
    }

    #[test]
    fn a_stdio_host_creates_only_the_package_data_root() {
        let dir = tempfile::tempdir().unwrap();
        let mut home = Home::resolve(dir.path()).unwrap();

        home.prepare_after_lock(false, true).unwrap();

        assert!(dir.path().join("plugin-data").is_dir());
        assert!(
            !dir.path().join("workspaces").exists(),
            "a Worker-backed Space keeps no local Workspace root"
        );
    }

    #[test]
    fn a_deployment_with_no_local_roots_creates_neither() {
        let dir = tempfile::tempdir().unwrap();
        let mut home = Home::resolve(dir.path()).unwrap();

        home.prepare_after_lock(false, false).unwrap();

        assert!(!dir.path().join("workspaces").exists());
        assert!(!dir.path().join("plugin-data").exists());
        assert!(dir.path().join("db").is_dir());
    }

    #[test]
    fn an_inherited_lock_descriptor_is_waited_out() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let first = super::HomeLock::acquire(&home).unwrap();
        // `dup(2)` shares the open file description, exactly as a forked child
        // does: the OS lock outlives the first handle's close until the copy is
        // closed too. A start must wait that moment out, not report Busy.
        let inherited = first._file.try_clone().unwrap();
        drop(first);
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            drop(inherited);
        });

        let second = super::HomeLock::acquire(&home).expect("the transient lock is waited out");
        release.join().unwrap();
        drop(second);
    }

    #[test]
    fn a_lock_another_owner_holds_is_still_busy() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let held = super::HomeLock::acquire(&home).unwrap();
        let started = std::time::Instant::now();

        let refused = super::HomeLock::acquire(&home);

        assert!(
            matches!(refused, Err(super::HomeLockError::Busy)),
            "a held lock is refused"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "the refusal is bounded"
        );
        drop(held);
    }

    #[test]
    fn opens_the_directories_and_clears_scratch() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        std::fs::write(home.root().join("tmp").join("leftover"), b"x").unwrap();

        let home = Home::open(dir.path()).unwrap();

        assert!(home.root().join("db").is_dir());
        assert!(home.root().join("secrets").is_dir());
        assert!(home.root().join("workspaces").is_dir());
        assert!(home.blobs_dir().is_dir());
        assert!(!home.root().join("tmp").join("leftover").exists());
        assert_eq!(home.db_path(), home.root().join("db").join("neha.sqlite3"));
    }

    #[test]
    fn renames_the_version_one_database_and_its_logs() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db");
        std::fs::create_dir_all(&db).unwrap();
        std::fs::write(db.join("neha-1.sqlite3"), b"record").unwrap();
        std::fs::write(db.join("neha-1.sqlite3-wal"), b"log").unwrap();
        std::fs::write(db.join("neha-1.sqlite3-shm"), b"shared").unwrap();

        let home = Home::open(dir.path()).unwrap();

        assert_eq!(
            std::fs::read(home.db_path()).unwrap(),
            b"record",
            "the record moved under the fixed name"
        );
        assert_eq!(
            std::fs::read(home.root().join("db").join("neha.sqlite3-wal")).unwrap(),
            b"log"
        );
        assert!(home.root().join("db").join("neha.sqlite3-shm").exists());
        assert!(!db.join("neha-1.sqlite3").exists());
        assert!(!db.join("neha-1.sqlite3-wal").exists());
    }

    #[test]
    fn keeps_both_files_when_the_fixed_name_already_exists() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db");
        std::fs::create_dir_all(&db).unwrap();
        std::fs::write(db.join("neha.sqlite3"), b"current").unwrap();
        std::fs::write(db.join("neha-1.sqlite3"), b"legacy").unwrap();

        let home = Home::open(dir.path()).unwrap();

        assert_eq!(std::fs::read(home.db_path()).unwrap(), b"current");
        assert_eq!(std::fs::read(db.join("neha-1.sqlite3")).unwrap(), b"legacy");
    }

    #[test]
    fn a_computer_has_its_own_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let computer = neha::id::Id::new();

        let workspace = home.workspace_dir(computer);

        assert!(workspace.starts_with(home.root().join("workspaces")));
        assert!(workspace.ends_with(computer.to_string()));

        let bot = neha::id::Id::new();
        let folder = home.bot_workspace_dir(computer, bot);
        assert_eq!(folder, workspace.join(bot.to_string()));
    }
}

#[cfg(test)]
mod canonical_tests {
    use super::Home;

    #[test]
    fn a_relative_home_becomes_an_absolute_canonical_path() {
        let relative = format!("target/neha-relative-home-{}", std::process::id());
        let home = Home::open(&relative).unwrap();
        assert!(home.root().is_absolute());
        assert_eq!(home.root(), std::fs::canonicalize(&relative).unwrap());
        std::fs::remove_dir_all(home.root()).ok();
    }
}
