//! The record a staged self-update leaves in the Computer home.
//!
//! The executable that stages an update writes `update-pending.json` before
//! it replaces itself. The executable that starts next reads it and knows
//! which of two it is: the new one, which must complete its greeting inside
//! [`HANDSHAKE_WINDOW`] or be replaced by the previous one again, or the
//! restored previous one, which reports the rollback once it is online. The
//! record is the only state that crosses the restart, so it is written
//! atomically and never holds a secret.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use neha::computer::UpdateStage;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// The name of the record inside the Computer home.
pub const PENDING_FILE: &str = "update-pending.json";

/// How long the new executable has to get its greeting acknowledged before
/// the previous executable is restored.
///
/// A Local daemon reconnects within seconds of starting when its Space is
/// reachable; half a minute covers a slow machine and one retry without
/// leaving a Space that cannot confirm its update waiting for long.
pub const HANDSHAKE_WINDOW: Duration = Duration::from_secs(30);

/// One staged update, as the executable that staged it left it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingUpdate {
    /// The update request the Space assigned; progress frames name it.
    pub request_id: String,
    /// The pairing key of the Space that asked for the update, so only the
    /// daemon serving that Space reports the outcome.
    pub space_key: String,
    /// The version the executable that staged the update ran.
    pub from_version: String,
    /// The version the staged executable runs.
    pub to_version: String,
    /// The build the staged release names, when it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_build_id: Option<String>,
    /// The previous executable, kept until the new one confirms.
    pub backup_path: PathBuf,
    /// The previous sibling `ui/` directory, kept until the new release
    /// confirms when a `ui/` bundle was swapped alongside the executable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_backup_path: Option<PathBuf>,
    /// When the new executable began its handshake, as Unix milliseconds.
    ///
    /// Absent until the staged executable first starts: the installer cannot
    /// know when that will be, and a daemon that is restarted by hand an hour
    /// later still gets its whole window. A start that finds a time records
    /// nothing, so a crash loop uses up one window, not one per crash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    /// The previous executable's digest, when the installer recorded it.
    ///
    /// This lets the next start distinguish an already-restored old binary
    /// from a new binary even when writing `rolled_back` failed after restore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_sha256: Option<String>,
    /// The staged executable's digest, when the installer recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_sha256: Option<String>,
    /// Whether the previous executable was or is being restored.
    #[serde(default)]
    pub rolled_back: bool,
}

/// What a starting daemon concludes from the record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Startup {
    /// No update is pending.
    None,
    /// This is the new executable; it confirms the update with its greeting.
    Awaiting(PendingUpdate),
    /// This is the new executable but its window ran out (it crashed or was
    /// stopped before it could confirm); the previous one is restored now.
    Expired(PendingUpdate),
    /// This is the restored previous executable; it reports the rollback with
    /// its greeting.
    RolledBack(PendingUpdate),
}

impl PendingUpdate {
    /// The record's path inside `computer_home`.
    #[must_use]
    pub fn path(computer_home: &Path) -> PathBuf {
        computer_home.join(PENDING_FILE)
    }

    /// Reads the record, or `None` when no update is pending.
    ///
    /// # Errors
    ///
    /// Returns an error when the record exists but cannot be read or decoded;
    /// a corrupt record is never treated as "no update", because the
    /// executable on disk may be the new one.
    pub fn read(computer_home: &Path) -> Result<Option<Self>> {
        let path = Self::path(computer_home);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        let pending = serde_json::from_slice(&bytes).with_context(|| {
            format!("the pending update record {} is not usable", path.display())
        })?;
        Ok(Some(pending))
    }

    /// Writes the record atomically: a reader sees the whole record or none.
    ///
    /// # Errors
    ///
    /// Returns an error when the Computer home cannot be written.
    pub fn write(&self, computer_home: &Path) -> Result<()> {
        std::fs::create_dir_all(computer_home)
            .with_context(|| format!("cannot create {}", computer_home.display()))?;
        let path = Self::path(computer_home);
        let temporary = computer_home.join(format!(".{PENDING_FILE}.{}", rand::random::<u32>()));
        let bytes = serde_json::to_vec_pretty(self).context("cannot encode the pending update")?;
        let write = || -> std::io::Result<()> {
            use std::io::Write as _;
            let mut options = std::fs::OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600);
            }
            let mut file = options.open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temporary, &path)
        };
        let result = write();
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result.with_context(|| format!("cannot write {}", path.display()))
    }

    /// Records that the handshake began at `now_ms`, unless it already began.
    ///
    /// # Errors
    ///
    /// Returns an error when the record cannot be written back.
    pub fn start_handshake(&mut self, computer_home: &Path, now_ms: u64) -> Result<()> {
        if self.started_at.is_some() {
            return Ok(());
        }
        self.started_at = Some(now_ms);
        self.write(computer_home)
    }

    /// Records that the previous executable is being restored.
    ///
    /// # Errors
    ///
    /// Returns an error when the record cannot be written back.
    pub fn mark_rolled_back(&mut self, computer_home: &Path) -> Result<()> {
        self.rolled_back = true;
        self.write(computer_home)
    }

    /// The terminal stage the executable that serves this record reports once
    /// its greeting is acknowledged.
    #[must_use]
    pub fn outcome(&self) -> UpdateStage {
        if self.rolled_back {
            UpdateStage::RolledBack
        } else {
            UpdateStage::Succeeded
        }
    }

    /// Whether the handshake window that began at `started_at` has run out at
    /// `now_ms`.
    ///
    /// A record whose handshake never began is never expired: the executable
    /// that reads it is the first to start.
    #[must_use]
    pub fn is_expired(&self, now_ms: u64) -> bool {
        self.started_at.is_some_and(|started| {
            now_ms.saturating_sub(started)
                >= u64::try_from(HANDSHAKE_WINDOW.as_millis()).unwrap_or(u64::MAX)
        })
    }
}

/// Removes the record. A missing file is success.
pub fn clear(computer_home: &Path) {
    let _ = std::fs::remove_file(PendingUpdate::path(computer_home));
}

/// Removes the record when it belongs to `space_key`. A missing or unrelated
/// record is left untouched.
pub fn clear_for_space(computer_home: &Path, space_key: &str) {
    if let Ok(Some(pending)) = PendingUpdate::read(computer_home)
        && pending.space_key == space_key
    {
        clear(computer_home);
    }
}

/// Returns what a starting daemon should do about `pending`.
#[must_use]
pub fn classify(pending: Option<PendingUpdate>, now_ms: u64) -> Startup {
    match pending {
        None => Startup::None,
        Some(pending) if pending.rolled_back => Startup::RolledBack(pending),
        Some(pending) if pending.is_expired(now_ms) => Startup::Expired(pending),
        Some(pending) => Startup::Awaiting(pending),
    }
}

/// Classifies a record against the executable that is actually on disk.
///
/// A restore can succeed and the following `rolled_back` write can fail. The
/// old binary then starts with a record that still says "new". Comparing the
/// running file with the recorded previous digest makes that state report
/// RolledBack instead of trying to restore a backup that was already moved.
#[must_use]
pub fn classify_for_executable(
    pending: Option<PendingUpdate>,
    now_ms: u64,
    current_exe: &Path,
) -> Startup {
    let Some(mut pending) = pending else {
        return Startup::None;
    };
    let distinct_builds = match (pending.from_sha256.as_deref(), pending.to_sha256.as_deref()) {
        (Some(from), Some(to)) => from != to,
        (Some(_), None) => true,
        (None, _) => false,
    };
    if !pending.rolled_back
        && distinct_builds
        && pending
            .from_sha256
            .as_deref()
            .is_some_and(|expected| file_matches(current_exe, expected))
    {
        pending.rolled_back = true;
        return Startup::RolledBack(pending);
    }
    classify(Some(pending), now_ms)
}

fn file_matches(path: &Path, expected: &str) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let Ok(read) = std::io::Read::read(&mut file, &mut buffer) else {
            return false;
        };
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
        == expected
}

/// The current time as Unix milliseconds.
#[must_use]
pub fn now_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        HANDSHAKE_WINDOW, PENDING_FILE, PendingUpdate, Startup, classify, classify_for_executable,
        clear, now_ms,
    };
    use neha::computer::UpdateStage;
    use sha2::{Digest as _, Sha256};

    fn pending() -> PendingUpdate {
        PendingUpdate {
            request_id: "update-1".to_owned(),
            space_key: "http://127.0.0.1:7337".to_owned(),
            from_version: "2026.12.1".to_owned(),
            to_version: "2027.1.1".to_owned(),
            target_build_id: Some("def456".to_owned()),
            backup_path: PathBuf::from("/opt/neha/neha.prev"),
            ui_backup_path: None,
            started_at: None,
            rolled_back: false,
            from_sha256: None,
            to_sha256: None,
        }
    }

    const WINDOW_MS: u64 = HANDSHAKE_WINDOW.as_millis() as u64;

    #[test]
    fn a_record_round_trips_without_a_started_handshake_or_build_id() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(PendingUpdate::read(home.path()).unwrap(), None);
        let record = PendingUpdate {
            target_build_id: None,
            ..pending()
        };
        record.write(home.path()).unwrap();
        assert_eq!(
            PendingUpdate::read(home.path()).unwrap(),
            Some(record.clone())
        );
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(home.path().join(PENDING_FILE)).unwrap())
                .unwrap();
        assert_eq!(
            raw,
            serde_json::json!({
                "request_id": "update-1",
                "space_key": "http://127.0.0.1:7337",
                "from_version": "2026.12.1",
                "to_version": "2027.1.1",
                "backup_path": "/opt/neha/neha.prev",
                "rolled_back": false,
            })
        );
        clear(home.path());
        assert_eq!(PendingUpdate::read(home.path()).unwrap(), None);
        clear(home.path());
    }

    #[test]
    fn a_corrupt_record_is_an_error_never_no_update() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(PENDING_FILE), "{not json").unwrap();
        assert!(PendingUpdate::read(home.path()).is_err());
    }

    #[test]
    fn the_handshake_starts_once_and_survives_a_restart_until_it_expires() {
        let home = tempfile::tempdir().unwrap();
        let mut record = pending();
        record.write(home.path()).unwrap();

        // Before the first start the window has not begun, so nothing expires.
        assert_eq!(
            classify(Some(record.clone()), u64::MAX),
            Startup::Awaiting(record.clone())
        );

        record.start_handshake(home.path(), 1_000).unwrap();
        assert_eq!(record.started_at, Some(1_000));
        // A restart inside the window keeps the original start, so a crash
        // loop cannot renew the window forever.
        record.start_handshake(home.path(), 20_000).unwrap();
        assert_eq!(record.started_at, Some(1_000));
        assert_eq!(
            PendingUpdate::read(home.path()).unwrap(),
            Some(record.clone()),
            "the start time is persisted across the restart"
        );

        let inside = 1_000 + WINDOW_MS - 1;
        assert_eq!(
            classify(Some(record.clone()), inside),
            Startup::Awaiting(record.clone())
        );
        let outside = 1_000 + WINDOW_MS;
        assert_eq!(
            classify(Some(record.clone()), outside),
            Startup::Expired(record.clone())
        );
        assert!(record.is_expired(outside));
        assert!(
            !pending().is_expired(u64::MAX),
            "an unstarted window never expires"
        );
    }

    #[test]
    fn a_rollback_is_reported_by_the_restored_executable() {
        let home = tempfile::tempdir().unwrap();
        let mut record = pending();
        record.start_handshake(home.path(), 1_000).unwrap();
        record.mark_rolled_back(home.path()).unwrap();
        let read = PendingUpdate::read(home.path())
            .unwrap()
            .expect("the record stays");
        assert!(read.rolled_back);
        assert_eq!(read.outcome(), UpdateStage::RolledBack);
        assert_eq!(read.started_at, Some(1_000));
        // The rollback outranks an expired window: the restored executable
        // reports it instead of restoring again.
        assert_eq!(
            classify(Some(read.clone()), 1_000 + WINDOW_MS * 10),
            Startup::RolledBack(read)
        );
        assert_eq!(pending().outcome(), UpdateStage::Succeeded);
        assert_eq!(classify(None, now_ms()), Startup::None);
    }

    #[test]
    fn a_restored_binary_is_recognized_even_when_the_rollback_write_failed() {
        let home = tempfile::tempdir().unwrap();
        let old = home.path().join("neha.old");
        let new = home.path().join("neha.new");
        std::fs::write(&old, b"old executable").unwrap();
        std::fs::write(&new, b"new executable").unwrap();
        let digest = |bytes: &[u8]| {
            Sha256::digest(bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        let mut record = pending();
        record.from_sha256 = Some(digest(b"old executable"));
        record.to_sha256 = Some(digest(b"new executable"));
        let mut rolled_back = record.clone();
        rolled_back.rolled_back = true;

        assert_eq!(
            classify_for_executable(Some(record.clone()), now_ms(), &old),
            Startup::RolledBack(rolled_back)
        );
        let awaiting = PendingUpdate {
            from_sha256: None,
            to_sha256: None,
            ..pending()
        };
        assert_eq!(
            classify_for_executable(Some(awaiting.clone()), now_ms(), &new),
            Startup::Awaiting(awaiting)
        );
        // Re-installing an identical binary (from_sha256 == to_sha256) must
        // stay Awaiting rather than misclassifying the new binary as rolled back.
        let mut same = pending();
        same.from_sha256 = Some(digest(b"old executable"));
        same.to_sha256 = Some(digest(b"old executable"));
        assert_eq!(
            classify_for_executable(Some(same.clone()), now_ms(), &old),
            Startup::Awaiting(same)
        );
    }

    #[test]
    fn clear_for_space_removes_only_matching_pending_record() {
        let home = tempfile::tempdir().unwrap();
        let record = pending();
        record.write(home.path()).unwrap();

        super::clear_for_space(home.path(), "https://other.example.com");
        assert_eq!(
            PendingUpdate::read(home.path()).unwrap(),
            Some(record.clone())
        );

        super::clear_for_space(home.path(), &record.space_key);
        assert_eq!(PendingUpdate::read(home.path()).unwrap(), None);
    }
}
