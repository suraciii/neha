//! Wayland capture preferences and the portal's private ScreenCast grant.

use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

const MAX_TOKEN_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CaptureMode {
    PipeWire,
    Screenshot,
}

pub(super) fn capture_mode(value: Option<&str>) -> CaptureMode {
    match value.map(str::trim) {
        Some(value) if value.eq_ignore_ascii_case("screenshot") => CaptureMode::Screenshot,
        _ => CaptureMode::PipeWire,
    }
}

/// Only the resident Computer has a private configuration directory. Never
/// persist a grant relative to a process's working directory.
pub(super) fn restore_token_path() -> Option<PathBuf> {
    #[cfg(feature = "daemon")]
    return crate::daemon::config_directory()
        .ok()
        .filter(|home| home.is_absolute())
        .map(|home| home.join("wayland-screencast-token"));
    #[cfg(not(feature = "daemon"))]
    None
}

fn valid_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= MAX_TOKEN_BYTES && !token.chars().any(char::is_control)
}

pub(super) fn load_restore_token(path: &Path) -> Option<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
        return None;
    }
    let mut token = String::new();
    file.take(MAX_TOKEN_BYTES as u64 + 1)
        .read_to_string(&mut token)
        .ok()?;
    valid_token(&token).then_some(token)
}

pub(super) fn store_restore_token(path: &Path, token: &str) -> io::Result<()> {
    if !valid_token(token) {
        return Err(io::Error::other(
            "the portal returned an unusable restore token",
        ));
    }
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("missing Computer home"))?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    // NamedTempFile creates an owner-only file and replaces the old grant
    // atomically, without following a symlink at the destination.
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(token.as_bytes())?;
    file.persist(path)?;
    Ok(())
}

pub(super) fn remove_restore_token(path: &Path) {
    let _ = fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_defaults_to_pipewire_unless_screenshots_are_requested() {
        assert_eq!(capture_mode(None), CaptureMode::PipeWire);
        assert_eq!(capture_mode(Some("pipewire")), CaptureMode::PipeWire);
        assert_eq!(capture_mode(Some("screenshot")), CaptureMode::Screenshot);
    }

    #[test]
    fn rotating_a_private_grant_never_follows_a_link() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("grant");
        let target = home.path().join("other");
        store_restore_token(&target, "unrelated").unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert_eq!(load_restore_token(&path), None);
        for token in ["original", "rotated"] {
            store_restore_token(&path, token).unwrap();
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(load_restore_token(&path).as_deref(), Some(token));
        }
        assert_eq!(load_restore_token(&target).as_deref(), Some("unrelated"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(load_restore_token(&path), None);
        remove_restore_token(&path);
        assert!(!path.exists());
    }
}
