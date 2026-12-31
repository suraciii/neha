//! Where a Local Computer's native shell finds the machine user's tools.
//!
//! A Local shell runs as the machine user, so it inherits the host `PATH`.
//! A daemon started by systemd, launchd, or a desktop bundle can still start
//! with a minimal `PATH`, so the `bin` directories installed under the
//! machine user's home are appended after the inherited ones: `rustup`,
//! `cargo`, `nvm`, `pyenv`, `mise`, `asdf`, `uv`, `pnpm`, `bun`, and `deno`
//! all keep the programs a coding agent needs below one of them. The Desktop's
//! managed `uv` lives in `.neha/runtime/bin`; the isolated office Python under
//! `.neha/runtime/office` is deliberately not searched here so it can never
//! shadow the machine user's own `python`/`uv`. That `uv` joins only while the
//! office runtime is enabled, so `NEHA_OFFICE_RUNTIME=0` keeps the whole
//! runtime out of reach here as well. Discovery is best effort and read-only;
//! it never changes what a file tool may reach.

use std::path::{Path, PathBuf};

use neha::folder::{PathStyle, parent_for, path_is_within};

use super::fs::normalize_dos_path;
use super::office_runtime::office_runtime_enabled;

/// The machine user's home directory, from the environment the daemon runs in.
pub fn machine_home() -> Option<PathBuf> {
    machine_home_from(|key| std::env::var_os(key))
}

/// Resolves the machine user's home directory from an explicit environment lookup.
pub(super) fn machine_home_from(
    mut env: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        env("USERPROFILE")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                let drive = env("HOMEDRIVE")?;
                let path = env("HOMEPATH")?;
                Some(PathBuf::from(drive).join(path))
            })
    }
    #[cfg(not(windows))]
    {
        env("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
    }
}

/// The home-relative roots a developer's tools are installed under.
///
/// Each entry names the directory that holds installed runtimes, not the
/// command that manages them. A root that does not exist contributes nothing.
const TOOLCHAIN_ROOTS: &[&str] = &[
    ".rustup/toolchains",
    ".cargo/bin",
    ".nvm/versions",
    ".pyenv/versions",
    ".local/bin",
    ".volta/bin",
    ".local/share/uv",
    ".local/share/pnpm",
    "go/bin",
    ".asdf/installs",
    ".mise/installs",
    ".deno/bin",
    ".bun/bin",
    ".pi/agent/bin",
    ".pi/agent/install",
    ".opencode/bin",
];

/// The home-relative `bin` directories whose direct file symlinks may point at
/// a tool runtime installed elsewhere under the same home.
const TOOLCHAIN_BIN_ROOTS: &[&str] =
    &[".local/bin", ".cargo/bin", ".pi/agent/bin", ".opencode/bin"];

/// The Desktop-managed `uv`, appended after the inherited PATH so a user's own
/// `uv` still wins. The isolated office environment under
/// `.neha/runtime/office` never joins PATH; the daemon reports its verified
/// interpreter path in `DeviceFrame::Hello` instead.
const MANAGED_RUNTIME_BIN_DIR: &str = ".neha/runtime/bin";

/// The `bin` directories installed under `home`, deduplicated.
///
/// `rustup` and `pyenv` keep a `bin` two levels down; `nvm`, `mise`, and
/// `asdf` keep a runtime version below a channel or tool directory, so its
/// `bin` is three. The depth bound keeps a large install tree from turning a
/// shell build into a walk of the home directory. A tool installed outside a
/// toolchain root and named by a symlink in one of the allowed `bin`
/// directories contributes the directory the link resolves into, so a runtime
/// manager that keeps its versions elsewhere is still found. The Desktop's
/// managed `uv` joins only while the office runtime is enabled.
#[must_use]
pub fn toolchain_bin_dirs(home: &Path) -> Vec<PathBuf> {
    toolchain_bin_dirs_with(home, office_runtime_enabled())
}

/// The same discovery for an explicit office runtime switch.
#[must_use]
pub fn toolchain_bin_dirs_with(home: &Path, office_runtime: bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for root in TOOLCHAIN_ROOTS {
        collect_bin_dirs(&home.join(root), 0, 3, &mut found);
    }
    if office_runtime {
        collect_bin_dirs(&home.join(MANAGED_RUNTIME_BIN_DIR), 0, 3, &mut found);
    }
    for root in TOOLCHAIN_BIN_ROOTS {
        collect_symlinked_bin_dirs(home, &home.join(root), &mut found);
    }
    found.sort();
    found.dedup();
    found
}

/// Walks one toolchain root for `bin` directories, up to `max` levels deeper.
fn collect_bin_dirs(directory: &Path, depth: usize, max: usize, found: &mut Vec<PathBuf>) {
    if depth > max {
        return;
    }
    if directory
        .file_name()
        .is_some_and(|name| name == std::ffi::OsStr::new("bin"))
    {
        if directory.is_dir() {
            found.push(directory.to_path_buf());
        }
        return;
    }
    if directory.file_name().is_some_and(|name| {
        name == std::ffi::OsStr::new("lib") || name == std::ffi::OsStr::new("node_modules")
    }) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    children.sort();
    for child in children {
        collect_bin_dirs(&child, depth + 1, max, found);
    }
}

/// Collects the directories one allowed `bin` directory's file symlinks point
/// into, staying inside `home`.
fn collect_symlinked_bin_dirs(home: &Path, directory: &Path, found: &mut Vec<PathBuf>) {
    let style = if cfg!(windows) {
        PathStyle::Windows
    } else {
        PathStyle::Posix
    };
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let entries = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
        })
        .collect::<Vec<_>>();
    for link in entries {
        let Ok(target) = std::fs::canonicalize(&link) else {
            continue;
        };
        if !std::fs::metadata(&target).is_ok_and(|metadata| metadata.is_file()) {
            continue;
        }
        if let Some(parent) = symlinked_bin_parent(home, &target, style)
            && parent.is_dir()
        {
            found.push(parent);
        }
    }
}

/// Returns the parent directory of a resolved file symlink target that stays
/// inside the machine home, in the spelling `PATH` should carry.
///
/// Windows `canonicalize` returns a verbatim `\\?\C:\...` spelling while the
/// home from `USERPROFILE` is an ordinary `C:\...` path. Both sides fold to the
/// DOS spelling and compare without ASCII case, so a symlinked toolchain under
/// the home is found whatever letter case `USERPROFILE` uses, and the parent
/// written to `PATH` carries no verbatim prefix. POSIX paths keep their exact
/// spelling and case-sensitive comparison.
fn symlinked_bin_parent(home: &Path, target: &Path, style: PathStyle) -> Option<PathBuf> {
    match style {
        PathStyle::Windows => {
            let home = windows_dos_path(home);
            let target = windows_dos_path(target);
            if !path_is_within(&target, &home, PathStyle::Windows) {
                return None;
            }
            Some(PathBuf::from(parent_for(&target, PathStyle::Windows)))
        }
        PathStyle::Posix => {
            let home = normalize_dos_path(home);
            let target = normalize_dos_path(target);
            if !target.starts_with(&home) {
                return None;
            }
            target.parent().map(Path::to_path_buf)
        }
    }
}

/// Returns the lexical DOS spelling of a Windows path after folding a verbatim
/// prefix and its separators.
fn windows_dos_path(path: &Path) -> String {
    let normalized = normalize_dos_path(path);
    neha::folder::lexical_for(&normalized.to_string_lossy(), PathStyle::Windows)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use neha::folder::PathStyle;

    use super::{symlinked_bin_parent, toolchain_bin_dirs, toolchain_bin_dirs_with};

    #[test]
    fn windows_symlink_targets_match_the_home_after_folding_verbatim_prefix_and_case() {
        let parent = symlinked_bin_parent(
            Path::new(r"C:\Users\Ada"),
            Path::new(r"\\?\C:\Users\ADA\.cargo\bin\cargo.exe"),
            PathStyle::Windows,
        )
        .expect("a symlinked toolchain below the home is found");
        assert_eq!(parent, PathBuf::from(r"C:\Users\ADA\.cargo\bin"));
        assert!(
            !parent.to_string_lossy().contains(r"\\?\"),
            "the PATH entry keeps the standard DOS spelling: {parent:?}"
        );

        assert!(
            symlinked_bin_parent(
                Path::new(r"\\?\C:\Users\Ada"),
                Path::new(r"C:\Users\Ada\.local\share\uv\tools\bin\uv"),
                PathStyle::Windows,
            )
            .is_some(),
            "a verbatim home spelling still matches a DOS target"
        );
        assert!(
            symlinked_bin_parent(
                Path::new(r"C:\Users\Ada"),
                Path::new(r"\\?\C:\Users\ADA\.local\bin"),
                PathStyle::Windows,
            )
            .is_some(),
            "case-mixed home and target spellings match on Windows"
        );
        assert!(
            symlinked_bin_parent(
                Path::new(r"C:\Users\Ada"),
                Path::new(r"\\?\C:\Users\Adaline\.cargo\bin\cargo.exe"),
                PathStyle::Windows,
            )
            .is_none(),
            "a sibling sharing the prefix is outside the home"
        );
        assert!(
            symlinked_bin_parent(
                Path::new(r"C:\Users\Ada"),
                Path::new(r"C:\Windows\System32\cargo.exe"),
                PathStyle::Windows,
            )
            .is_none(),
            "a target outside the home is dropped"
        );
    }

    #[test]
    fn posix_symlink_targets_keep_case_sensitive_membership() {
        assert_eq!(
            symlinked_bin_parent(
                Path::new("/home/Ada"),
                Path::new("/home/Ada/.local/bin/tool"),
                PathStyle::Posix,
            ),
            Some(PathBuf::from("/home/Ada/.local/bin"))
        );
        assert!(
            symlinked_bin_parent(
                Path::new("/home/Ada"),
                Path::new("/home/ada/.local/bin/tool"),
                PathStyle::Posix,
            )
            .is_none(),
            "POSIX paths stay case-sensitive"
        );
    }

    #[test]
    fn installed_toolchain_bins_are_discovered_below_the_home() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("home");
        for relative in [
            ".cargo/bin",
            ".nvm/versions/node/v20.1.0/bin",
            ".mise/installs/node/20/bin",
            ".pi/agent/bin",
            ".opencode/bin",
            ".local/bin",
            ".hermes/node/bin",
            ".hermes/node/lib/node_modules/npm/bin",
        ] {
            std::fs::create_dir_all(home.join(relative)).unwrap();
        }
        #[cfg(unix)]
        {
            std::fs::write(home.join(".hermes/node/bin/node"), "#!/bin/sh\n").unwrap();
            std::os::unix::fs::symlink(
                home.join(".hermes/node/bin/node"),
                home.join(".local/bin/node"),
            )
            .unwrap();
        }
        let home = std::fs::canonicalize(&home).unwrap();

        let directories = toolchain_bin_dirs(&home);
        for expected in [
            ".cargo/bin",
            ".nvm/versions/node/v20.1.0/bin",
            ".mise/installs/node/20/bin",
            ".pi/agent/bin",
            ".opencode/bin",
            ".local/bin",
        ] {
            assert!(
                directories.contains(&home.join(expected)),
                "{expected} missing: {directories:?}"
            );
        }
        #[cfg(unix)]
        assert!(
            directories.contains(&home.join(".hermes/node/bin")),
            ".hermes/node/bin missing: {directories:?}"
        );
        assert!(
            !directories
                .iter()
                .any(|path| path == &home.join(".hermes/node/lib/node_modules/npm/bin")),
            "a package-internal bin must not join PATH: {directories:?}"
        );
        assert!(
            !directories.iter().any(|path| path == &home),
            "the home itself never joins PATH: {directories:?}"
        );
    }

    #[test]
    fn the_managed_runtime_bin_is_discovered_without_the_office_environment() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("home");
        for relative in [
            ".cargo/bin",
            ".neha/runtime/bin",
            ".neha/runtime/office/bin",
            ".neha/runtime/office/Scripts",
        ] {
            std::fs::create_dir_all(home.join(relative)).unwrap();
        }
        let home = std::fs::canonicalize(&home).unwrap();

        let directories = toolchain_bin_dirs(&home);
        assert!(
            directories.contains(&home.join(".neha/runtime/bin")),
            "the managed uv bin joins PATH: {directories:?}"
        );
        let office = home.join(".neha/runtime/office");
        for excluded in [office.join("bin"), office.join("Scripts")] {
            assert!(
                !directories.contains(&excluded),
                "the isolated office environment must never join PATH: {directories:?}"
            );
        }
        assert!(
            !directories.iter().any(|path| path.starts_with(&office)),
            "nothing under the office environment may join PATH: {directories:?}"
        );

        // The office runtime switch that stops the Desktop's installation
        // also keeps its `uv` out of PATH; every other tool stays reachable.
        let disabled = toolchain_bin_dirs_with(&home, false);
        assert!(
            !disabled.contains(&home.join(".neha/runtime/bin")),
            "a disabled office runtime must not join PATH: {disabled:?}"
        );
        assert!(
            disabled.contains(&home.join(".cargo/bin")),
            "the user's own toolchains are unaffected: {disabled:?}"
        );
    }
}
