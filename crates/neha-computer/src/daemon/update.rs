//! What this daemon can do to update itself.
//!
//! The answer travels in `DeviceFrame::Hello` so the Space can tell the owner
//! how a Local Computer can be updated: by the Desktop shell managing it, by
//! a one-click self-update, or only by hand with a stated reason. The check
//! is deliberately conservative: a daemon never claims it can replace a
//! binary installed by a package manager, a read-only directory, or a
//! development build.

use std::path::Path;

use neha::computer::{ComputerUpdateCapability, UpdateUnavailableReason};

/// Unix package-manager path fragments (matched case-insensitively on macOS
/// and Windows).
///
/// Homebrew keeps its cellar under `/opt/homebrew` or `/usr/local/Cellar`,
/// MacPorts under `/opt/local/`, Snap under `/snap/`, Nix under `/nix/store`,
/// and system packages under `/usr/bin`; taking over any of those would fight
/// the manager that installed Neha.
const UNIX_PACKAGE_MANAGER_FRAGMENTS: [&str; 7] = [
    "/Cellar/",
    "/opt/homebrew/",
    "/usr/local/Cellar/",
    "/nix/store/",
    "/usr/bin/",
    "/opt/local/",
    "/snap/",
];

/// Windows package-manager path fragments, always matched case-insensitively.
const WINDOWS_PACKAGE_MANAGER_FRAGMENTS: [&str; 3] = [
    "/scoop/",
    "/programdata/chocolatey/",
    "/appdata/local/microsoft/winget/",
];

/// Returns whether `exe` lives under a package manager's directory.
fn is_package_manager_path(exe: &Path) -> bool {
    is_package_manager_path_with_case(exe, cfg!(any(target_os = "macos", windows)))
}

fn is_package_manager_path_with_case(exe: &Path, case_insensitive: bool) -> bool {
    let path = exe.to_string_lossy().replace('\\', "/");
    let path = if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    };
    let lower = path.to_ascii_lowercase();
    if WINDOWS_PACKAGE_MANAGER_FRAGMENTS
        .iter()
        .any(|fragment| lower.contains(fragment))
    {
        return true;
    }
    if case_insensitive {
        UNIX_PACKAGE_MANAGER_FRAGMENTS
            .iter()
            .any(|fragment| lower.contains(&fragment.to_ascii_lowercase()))
    } else {
        UNIX_PACKAGE_MANAGER_FRAGMENTS
            .iter()
            .any(|fragment| path.contains(fragment))
    }
}

/// Returns whether the daemon may write into the directory holding its
/// executable.
///
/// This performs the same create/delete operation an update needs. Permission
/// bits alone miss ACLs, read-only mounts, and the effective user's rights.
fn directory_writable(directory: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(directory) else {
        return false;
    };
    if !metadata.is_dir() {
        return false;
    }
    let probe = directory.join(format!(
        ".neha-update-probe-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    let result = options.open(&probe).and_then(|file| {
        drop(file);
        std::fs::remove_file(&probe)
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&probe);
    }
    result.is_ok()
}

/// Returns how this daemon can be updated, given all inputs explicitly.
///
/// The order is the product policy: a Desktop-managed machine is updated by
/// the Desktop shell even if it also looks writable; a package manager's
/// binary is never taken over; a read-only directory cannot replace itself; a
/// development build is replaced by its owner unless the owner explicitly
/// opted in to trusting Space-distributed builds; everything else can update
/// itself in one click.
#[must_use]
pub fn detect_update_capability_for_trust(
    exe: &Path,
    desktop_managed: bool,
    channel: &str,
    dir_writable: bool,
    trust_space_builds: bool,
) -> ComputerUpdateCapability {
    if desktop_managed {
        return ComputerUpdateCapability::DesktopApp;
    }
    if is_package_manager_path(exe) {
        return ComputerUpdateCapability::ManualOnly {
            reason: UpdateUnavailableReason::PackageManager,
        };
    }
    if !dir_writable {
        return ComputerUpdateCapability::ManualOnly {
            reason: UpdateUnavailableReason::ReadOnlyBinary,
        };
    }
    if channel == "dev" && !trust_space_builds {
        return ComputerUpdateCapability::ManualOnly {
            reason: UpdateUnavailableReason::DevBuild,
        };
    }
    ComputerUpdateCapability::OneClick
}

/// Returns how this daemon can be updated without trusting unsigned Space
/// builds.
#[must_use]
pub fn detect_update_capability_for(
    exe: &Path,
    desktop_managed: bool,
    channel: &str,
    dir_writable: bool,
) -> ComputerUpdateCapability {
    detect_update_capability_for_trust(exe, desktop_managed, channel, dir_writable, false)
}

/// Returns how this daemon can be updated, checking both the invoked path
/// (`raw_exe`) and its symlink-resolved target (`canonical_exe`).
#[must_use]
fn detect_update_capability_for_paths(
    raw_exe: &Path,
    canonical_exe: &Path,
    desktop_managed: bool,
    channel: &str,
    dir_writable: bool,
    trust_space_builds: bool,
) -> ComputerUpdateCapability {
    if desktop_managed {
        return ComputerUpdateCapability::DesktopApp;
    }
    if is_package_manager_path(raw_exe) || is_package_manager_path(canonical_exe) {
        return ComputerUpdateCapability::ManualOnly {
            reason: UpdateUnavailableReason::PackageManager,
        };
    }
    detect_update_capability_for_trust(
        canonical_exe,
        desktop_managed,
        channel,
        dir_writable,
        trust_space_builds,
    )
}

/// Returns how this daemon can be updated on this machine, honoring an
/// explicit `trust_space_builds` opt-in for writable development builds.
#[must_use]
pub fn detect_update_capability_with_trust(trust_space_builds: bool) -> ComputerUpdateCapability {
    let raw = std::env::current_exe().ok();
    let canonical = raw
        .as_deref()
        .map(|path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()));
    let desktop_managed = std::env::var("NEHA_DESKTOP_MANAGED").is_ok_and(|value| value == "1");
    let channel = neha::build_info::release_channel();
    let dir_writable = canonical
        .as_deref()
        .and_then(Path::parent)
        .is_some_and(directory_writable);
    detect_update_capability_for_paths(
        raw.as_deref().unwrap_or_else(|| Path::new("")),
        canonical.as_deref().unwrap_or_else(|| Path::new("")),
        desktop_managed,
        channel,
        dir_writable,
        trust_space_builds,
    )
}

/// Returns how this daemon can be updated on this machine.
#[must_use]
pub fn detect_update_capability() -> ComputerUpdateCapability {
    detect_update_capability_with_trust(false)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use neha::computer::{ComputerUpdateCapability, UpdateUnavailableReason};

    use super::{detect_update_capability_for, is_package_manager_path};

    fn manual(reason: UpdateUnavailableReason) -> ComputerUpdateCapability {
        ComputerUpdateCapability::ManualOnly { reason }
    }

    #[test]
    fn a_desktop_managed_machine_is_updated_by_its_desktop_shell() {
        for exe in [
            "/usr/bin/neha",
            "/usr/local/Cellar/neha/1.0/bin/neha",
            "/home/ada/.local/bin/neha",
        ] {
            assert_eq!(
                detect_update_capability_for(Path::new(exe), true, "dev", false,),
                ComputerUpdateCapability::DesktopApp,
                "Desktop management wins for {exe}"
            );
        }
    }

    #[test]
    fn package_manager_paths_are_never_taken_over() {
        for exe in [
            "/usr/bin/neha",
            "/usr/local/Cellar/neha/1.0.0/bin/neha",
            "/opt/homebrew/Cellar/neha/1.0.0/bin/neha",
            "/opt/homebrew/bin/neha",
            "/nix/store/abc123-neha/bin/neha",
            "/opt/local/bin/neha",
            "/snap/neha/current/bin/neha",
            r"C:\Users\Ada\scoop\apps\neha\current\neha.exe",
            r"C:\ProgramData\Chocolatey\bin\neha.exe",
            r"C:\Users\Ada\AppData\Local\Microsoft\WinGet\Packages\Neha\neha.exe",
        ] {
            assert!(is_package_manager_path(Path::new(exe)), "{exe}");
            assert_eq!(
                detect_update_capability_for(Path::new(exe), false, "stable", true),
                manual(UpdateUnavailableReason::PackageManager),
                "{exe}"
            );
        }
        // Case-insensitive matching catches mixed-case macOS/Windows paths.
        for exe in [
            "/OPT/HOMEBREW/bin/neha",
            "/usr/local/cellar/neha/1.0.0/bin/neha",
            "/OPT/LOCAL/bin/neha",
        ] {
            assert!(
                super::is_package_manager_path_with_case(Path::new(exe), true),
                "{exe}"
            );
        }
        // A symlink in `/usr/local/bin/neha` pointing into Homebrew's Cellar
        // is detected via its canonical path, and vice versa.
        assert_eq!(
            super::detect_update_capability_for_paths(
                Path::new("/usr/local/bin/neha"),
                Path::new("/usr/local/Cellar/neha/1.0.0/bin/neha"),
                false,
                "stable",
                true,
                false,
            ),
            manual(UpdateUnavailableReason::PackageManager)
        );
        assert_eq!(
            super::detect_update_capability_for_paths(
                Path::new("/opt/homebrew/bin/neha"),
                Path::new("/home/ada/custom/neha"),
                false,
                "stable",
                true,
                false,
            ),
            manual(UpdateUnavailableReason::PackageManager)
        );
        for exe in [
            "/home/ada/.local/bin/neha",
            "/Applications/Neha.app/Contents/MacOS/neha",
            r"C:\Users\Ada\AppData\Local\Programs\Neha\neha.exe",
        ] {
            assert!(!is_package_manager_path(Path::new(exe)), "{exe}");
        }
    }

    #[test]
    fn a_read_only_binary_directory_needs_a_manual_update() {
        assert_eq!(
            detect_update_capability_for(
                Path::new("/home/ada/.local/bin/neha"),
                false,
                "stable",
                false,
            ),
            manual(UpdateUnavailableReason::ReadOnlyBinary)
        );
        // A read-only directory outranks the dev-channel reason.
        assert_eq!(
            detect_update_capability_for(
                Path::new("/home/ada/.local/bin/neha"),
                false,
                "dev",
                false,
            ),
            manual(UpdateUnavailableReason::ReadOnlyBinary)
        );
    }

    #[test]
    fn a_writable_release_build_can_update_itself_in_one_click() {
        for channel in ["stable", "beta"] {
            assert_eq!(
                detect_update_capability_for(
                    Path::new("/home/ada/.local/bin/neha"),
                    false,
                    channel,
                    true,
                ),
                ComputerUpdateCapability::OneClick,
                "a writable {channel} build"
            );
        }
        assert_eq!(
            detect_update_capability_for(
                Path::new("/home/ada/.local/bin/neha"),
                false,
                "dev",
                true,
            ),
            manual(UpdateUnavailableReason::DevBuild)
        );
        assert_eq!(
            super::detect_update_capability_for_trust(
                Path::new("/home/ada/.local/bin/neha"),
                false,
                "dev",
                true,
                true,
            ),
            ComputerUpdateCapability::OneClick,
            "an explicit trust_space_builds opt-in lets a writable dev build update in one click"
        );
        assert_eq!(
            super::detect_update_capability_for_trust(
                Path::new("/usr/bin/neha"),
                false,
                "dev",
                true,
                true,
            ),
            manual(UpdateUnavailableReason::PackageManager),
            "trust_space_builds never takes over a package manager binary"
        );
    }

    #[cfg(unix)]
    #[test]
    fn writability_probe_matches_real_file_creation_and_leaves_nothing() {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = tempfile::tempdir().unwrap();
        assert!(super::directory_writable(directory.path()));
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
        let probe = directory
            .path()
            .join(format!("probe-{}", rand::random::<u64>()));
        let direct = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .is_ok();
        if direct {
            std::fs::remove_file(&probe).unwrap();
        }
        assert_eq!(super::directory_writable(directory.path()), direct);
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    }
}
