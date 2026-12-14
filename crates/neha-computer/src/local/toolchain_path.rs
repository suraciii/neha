//! Where a Local Computer's native shell finds the machine user's tools.
//!
//! A Local shell runs as the machine user, so it inherits the host `PATH`.
//! A daemon started by systemd, launchd, or a desktop bundle can still start
//! with a minimal `PATH`, so the `bin` directories installed under the
//! machine user's home are appended after the inherited ones: `rustup`,
//! `cargo`, `nvm`, `pyenv`, `mise`, `asdf`, `uv`, `pnpm`, `bun`, and `deno`
//! all keep the programs a coding agent needs below one of them. Discovery is
//! best effort and read-only; it never changes what a file tool may reach.

use std::path::{Path, PathBuf};

/// The machine user's home directory, from the environment the daemon runs in.
pub fn machine_home() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                let drive = std::env::var_os("HOMEDRIVE")?;
                let path = std::env::var_os("HOMEPATH")?;
                Some(PathBuf::from(drive).join(path))
            })
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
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
];

/// The home-relative `bin` directories whose direct file symlinks may point at
/// a tool runtime installed elsewhere under the same home.
const TOOLCHAIN_BIN_ROOTS: &[&str] = &[".local/bin", ".cargo/bin", ".pi/agent/bin"];

/// The `bin` directories installed under `home`, deduplicated.
///
/// `rustup` and `pyenv` keep a `bin` two levels down; `nvm`, `mise`, and
/// `asdf` keep a runtime version below a channel or tool directory, so its
/// `bin` is three. The depth bound keeps a large install tree from turning a
/// shell build into a walk of the home directory. A tool installed outside a
/// toolchain root and named by a symlink in one of the allowed `bin`
/// directories contributes the directory the link resolves into, so a runtime
/// manager that keeps its versions elsewhere is still found.
#[must_use]
pub fn toolchain_bin_dirs(home: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for root in TOOLCHAIN_ROOTS {
        collect_bin_dirs(&home.join(root), 0, 3, &mut found);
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
        if !std::fs::metadata(&target).is_ok_and(|metadata| metadata.is_file())
            || !target.starts_with(home)
        {
            continue;
        }
        if let Some(parent) = target.parent()
            && parent.is_dir()
        {
            found.push(parent.to_path_buf());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::toolchain_bin_dirs;

    #[test]
    fn installed_toolchain_bins_are_discovered_below_the_home() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("home");
        for relative in [
            ".cargo/bin",
            ".nvm/versions/node/v20.1.0/bin",
            ".mise/installs/node/20/bin",
            ".pi/agent/bin",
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
            ".local/bin",
            ".hermes/node/bin",
        ] {
            assert!(
                directories.contains(&home.join(expected)),
                "{expected} missing: {directories:?}"
            );
        }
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
}
