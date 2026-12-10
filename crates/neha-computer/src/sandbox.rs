//! The mount rules every Linux bubblewrap sandbox shares.
//!
//! Two sandboxes mount a minimal, read-only root filesystem: a Hosted
//! Computer's shell ([`crate::local`]) and a stdio MCP server
//! (`neha-space`). Both need the host's resolver configuration, and on a
//! machine whose `/etc/resolv.conf` is a symlink — systemd-resolved,
//! NetworkManager, resolvconf, NixOS — the file the symlink names is outside
//! every system directory they mount. This module is the one authority for
//! turning that layout into bubblewrap arguments: it resolves the symlink,
//! refuses anything that is not a regular file or that resolves inside a
//! directory the sandbox hides, and binds exactly one file. It never mounts
//! `/run`, which would expose the Docker socket, the session bus, and every
//! other runtime socket of the machine.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// The host file that configures the resolver.
pub const RESOLVER_CONF: &str = "/etc/resolv.conf";

/// Why a resolver configuration cannot be shown to a sandbox.
#[derive(Debug, thiserror::Error)]
pub enum ResolverError {
    /// The host's resolver configuration could not be inspected.
    #[error("cannot read the resolver configuration {}: {source}", path.display())]
    Read {
        /// The path that could not be read.
        path: PathBuf,
        /// The operating system's error.
        #[source]
        source: io::Error,
    },
    /// The configuration does not resolve to a regular file.
    #[error(
        "the resolver configuration {} does not resolve to a regular file: {}",
        path.display(),
        target.display()
    )]
    NotAFile {
        /// The configuration path.
        path: PathBuf,
        /// What it resolved to.
        target: PathBuf,
    },
    /// The configuration resolves inside a directory the sandbox hides.
    #[error(
        "the resolver configuration {} resolves inside {}, a directory the sandbox hides",
        target.display(),
        root.display()
    )]
    Hidden {
        /// What the configuration resolved to.
        target: PathBuf,
        /// The hidden root that holds it.
        root: PathBuf,
    },
}

/// The bubblewrap arguments that make the host's resolver configuration
/// visible in a sandbox.
///
/// A sandbox that mounts the host's system directories sees a regular
/// `/etc/resolv.conf` already; a symlinked one names a file outside those
/// mounts, so the arguments create its parent directories and bind that single
/// file at its canonical path. `hidden` are the roots the sandbox must not
/// expose; `system_mounts` are the directories the caller already mounts
/// read-only. The result is empty when nothing needs mounting.
///
/// # Errors
///
/// Returns [`ResolverError`] when the configuration cannot be inspected, is
/// not a regular file (for example a symlink to a directory), or resolves
/// inside one of `hidden`. A missing configuration mounts nothing: there is
/// nothing to show.
pub fn resolver_mount_args(
    hidden: &[PathBuf],
    system_mounts: &[PathBuf],
) -> Result<Vec<OsString>, ResolverError> {
    resolver_mount_args_for(Path::new(RESOLVER_CONF), hidden, system_mounts)
}

/// [`resolver_mount_args`] for one configuration path.
///
/// Production callers pass [`RESOLVER_CONF`]; a test passes a temporary
/// layout, so the symlink rules are exercised on every machine instead of
/// only on one whose `/etc/resolv.conf` happens to be a symlink.
///
/// # Errors
///
/// Same as [`resolver_mount_args`].
pub fn resolver_mount_args_for(
    resolver: &Path,
    hidden: &[PathBuf],
    system_mounts: &[PathBuf],
) -> Result<Vec<OsString>, ResolverError> {
    let metadata = match std::fs::symlink_metadata(resolver) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(ResolverError::Read {
                path: resolver.to_path_buf(),
                source,
            });
        }
    };
    let target = if metadata.file_type().is_symlink() {
        std::fs::canonicalize(resolver).map_err(|source| ResolverError::Read {
            path: resolver.to_path_buf(),
            source,
        })?
    } else {
        resolver.to_path_buf()
    };
    // `canonicalize` already proved the target exists; this second check
    // refuses a directory, a device, or a socket the symlink names.
    if !target.is_file() {
        return Err(ResolverError::NotAFile {
            path: resolver.to_path_buf(),
            target,
        });
    }
    for root in hidden {
        let root = resolved(root);
        if target == root || target.starts_with(&root) {
            return Err(ResolverError::Hidden { target, root });
        }
    }
    // A target inside a directory the sandbox already mounts is visible
    // without another mount: bind nothing.
    if system_mounts
        .iter()
        .any(|mount| target.starts_with(resolved(mount)))
    {
        return Ok(Vec::new());
    }
    // Only this one file is bound, so every parent directory from the root
    // down has to exist first. `/` always exists.
    let mut directories: Vec<PathBuf> = target
        .ancestors()
        .skip(1)
        .filter(|directory| *directory != Path::new("/"))
        .map(Path::to_path_buf)
        .collect();
    directories.reverse();
    let mut arguments = Vec::with_capacity(directories.len() * 2 + 3);
    for directory in directories {
        arguments.push(OsString::from("--dir"));
        arguments.push(directory.into_os_string());
    }
    arguments.push(OsString::from("--ro-bind"));
    arguments.push(target.as_os_str().to_owned());
    arguments.push(target.into_os_string());
    Ok(arguments)
}

/// Resolves one path for comparison, keeping it unchanged when it does not
/// exist.
fn resolved(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(all(test, unix))]
mod tests {
    use super::{ResolverError, resolver_mount_args_for};
    use std::path::PathBuf;

    /// The argument list as text; every path a test makes is UTF-8.
    fn strings(arguments: &[std::ffi::OsString]) -> Vec<String> {
        arguments
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect()
    }

    /// Whether one flag and its one value are adjacent.
    fn has_pair(arguments: &[String], flag: &str, value: &str) -> bool {
        arguments
            .windows(2)
            .any(|window| window[0].as_str() == flag && window[1].as_str() == value)
    }

    /// Whether one flag and its two values are adjacent.
    fn has_triple(arguments: &[String], flag: &str, first: &str, second: &str) -> bool {
        arguments.windows(3).any(|window| {
            window[0].as_str() == flag
                && window[1].as_str() == first
                && window[2].as_str() == second
        })
    }

    /// A machine layout: `etc`, `run`, and a resolver symlink at the root.
    fn layout() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let etc = root.path().join("etc");
        let run = root.path().join("run");
        std::fs::create_dir_all(&etc).unwrap();
        std::fs::create_dir_all(&run).unwrap();
        let target = run.join("resolv.conf");
        std::fs::write(&target, "nameserver 127.0.0.53\n").unwrap();
        let resolver = etc.join("resolv.conf");
        std::os::unix::fs::symlink(&target, &resolver).unwrap();
        (root, resolver, target)
    }

    #[test]
    fn a_regular_resolver_inside_a_system_mount_needs_no_mount() {
        let root = tempfile::tempdir().unwrap();
        let etc = root.path().join("etc");
        std::fs::create_dir_all(&etc).unwrap();
        let resolver = etc.join("resolv.conf");
        std::fs::write(&resolver, "nameserver 127.0.0.53\n").unwrap();

        let arguments = strings(
            &resolver_mount_args_for(&resolver, &[], std::slice::from_ref(&etc))
                .expect("a regular resolver inside the system mounts is usable"),
        );

        assert!(arguments.is_empty());
    }

    #[test]
    fn a_symlinked_resolver_binds_the_resolved_file_and_its_parents_only() {
        let (_root, resolver, target) = layout();
        let target = std::fs::canonicalize(&target).unwrap();
        let arguments = strings(
            &resolver_mount_args_for(&resolver, &[], &[resolver.parent().unwrap().to_path_buf()])
                .expect("a symlinked resolver is usable"),
        );

        // The parent directories are created shallowest first, then exactly
        // the one resolved file is bound read-only.
        let expected_parent = target.parent().unwrap();
        let parent = expected_parent.to_string_lossy().into_owned();
        let parent_of_parent = expected_parent
            .parent()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(
            has_pair(&arguments, "--dir", &parent_of_parent),
            "{arguments:?}"
        );
        assert!(has_pair(&arguments, "--dir", &parent), "{arguments:?}");
        let target_text = target.to_string_lossy().into_owned();
        assert!(
            has_triple(&arguments, "--ro-bind", &target_text, &target_text),
            "the resolved file is not bound: {arguments:?}"
        );
        assert!(
            !has_triple(&arguments, "--ro-bind", "/run", "/run"),
            "the whole /run must never be mounted: {arguments:?}"
        );
        assert_eq!(
            arguments
                .iter()
                .filter(|argument| argument.as_str() == "--ro-bind")
                .count(),
            1,
            "exactly one file is bound: {arguments:?}"
        );
    }

    #[test]
    fn a_symlinked_resolver_inside_a_system_mount_needs_no_mount() {
        let (root, resolver, _target) = layout();
        let run = root.path().join("run");
        let arguments = strings(
            &resolver_mount_args_for(&resolver, &[], &[run])
                .expect("a target inside the mounted directories is visible"),
        );

        assert!(arguments.is_empty());
    }

    #[test]
    fn a_symlink_to_a_directory_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("directory");
        std::fs::create_dir(&directory).unwrap();
        let resolver = root.path().join("resolv.conf");
        std::os::unix::fs::symlink(&directory, &resolver).unwrap();

        let error = resolver_mount_args_for(&resolver, &[], &[])
            .expect_err("a resolver that resolves to a directory is unusable");

        assert!(matches!(error, ResolverError::NotAFile { .. }), "{error:?}");
    }

    #[test]
    fn a_resolver_inside_a_hidden_root_is_refused() {
        let (_root, resolver, target) = layout();
        let hidden = vec![PathBuf::from(target.parent().unwrap())];

        let error = resolver_mount_args_for(&resolver, &hidden, &[])
            .expect_err("a resolver inside a hidden root is unusable");

        assert!(matches!(error, ResolverError::Hidden { .. }), "{error:?}");
    }

    #[test]
    fn a_missing_resolver_mounts_nothing() {
        let root = tempfile::tempdir().unwrap();
        let resolver = root.path().join("missing.conf");

        let arguments = strings(
            &resolver_mount_args_for(&resolver, &[], &[]).expect("a missing resolver is not fatal"),
        );

        assert!(arguments.is_empty());
    }
}
