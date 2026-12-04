//! The stored form of an installed Plugin package.
//!
//! The record pins the digest of the package's file map. The File store names
//! that archive by the same digest under `plugins/<digest>.tar.gz`; the archive
//! bytes have their own SHA-256 and are not the record's identity. Entries are
//! sorted, carry fixed metadata, and share one `package/` root so extraction
//! cannot mistake a package directory for a repository wrapper.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use flate2::Compression;

use super::{PluginError, extract_archive};

/// Encodes one validated package deterministically.
pub(crate) fn encode(
    files: &BTreeMap<String, Vec<u8>>,
    executables: &BTreeSet<String>,
) -> Result<Vec<u8>, PluginError> {
    validate_file_tree(files)?;
    let mut archive = tar::Builder::new(Vec::new());
    for (path, bytes) in files {
        validate_path(path)?;
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(if executables.contains(path) {
            0o700
        } else {
            0o600
        });
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        header.set_username("").map_err(archive_error)?;
        header.set_groupname("").map_err(archive_error)?;
        header.set_entry_type(tar::EntryType::Regular);
        header.set_cksum();
        archive
            .append_data(&mut header, format!("package/{path}"), bytes.as_slice())
            .map_err(archive_error)?;
    }
    let tar = archive.into_inner().map_err(archive_error)?;
    let mut gzip = flate2::GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), Compression::default());
    gzip.write_all(&tar).map_err(archive_error)?;
    gzip.finish().map_err(archive_error)
}

/// Decodes one stored archive into the file map its digest names.
pub(crate) fn decode(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    extract_archive(bytes, &mut Vec::new())
}

/// Returns the package-relative commands a package's stdio servers name.
pub(crate) fn executable_paths(servers: &[super::PackageServer]) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    for server in servers {
        let super::PackageTransport::Stdio(stdio) = &server.transport else {
            continue;
        };
        if let Some(relative) = stdio.command.strip_prefix("./")
            && !relative.is_empty()
        {
            paths.insert(relative.to_owned());
        }
    }
    paths
}

/// Returns the root shape an install uses to validate a symbolic `cwd`.
///
/// A launch extracts under one fresh temporary-directory component and then
/// `package`. The stand-in has the same component count, so `..` after a
/// placeholder makes the same install-time and launch-time decision.
pub(crate) fn planned_root() -> PathBuf {
    std::env::temp_dir()
        .join("neha-plugin-staging")
        .join("package")
}

/// Extracts one verified package into a temporary directory owned by a launch.
pub(crate) fn materialize(
    files: &BTreeMap<String, Vec<u8>>,
    executables: &BTreeSet<String>,
) -> Result<(PathBuf, Arc<PackageExtraction>), PluginError> {
    validate_file_tree(files)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix("neha-plugin-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let directory = builder
        .tempdir()
        .map_err(|error| PluginError::Read(error.to_string()))?;
    let extraction = Arc::new(PackageExtraction {
        directory: Some(directory),
    });
    let root = extraction.root().join("package");
    write_package_files(&root, files, executables)?;

    Ok((root, extraction))
}

/// A temporary package copy that lives exactly as long as its stdio client.
#[derive(Debug)]
pub(crate) struct PackageExtraction {
    directory: Option<tempfile::TempDir>,
}

impl PackageExtraction {
    fn root(&self) -> PathBuf {
        self.directory
            .as_ref()
            .expect("a live package extraction")
            .path()
            .to_path_buf()
    }
}

impl Drop for PackageExtraction {
    fn drop(&mut self) {
        let Some(directory) = self.directory.take() else {
            return;
        };
        let path = directory.path().to_path_buf();
        drop(directory);
        if path.exists() {
            // Windows cannot remove a running executable. The client drops its
            // process first, so the kill has already been requested; finish the
            // removal once the image is released instead of leaking the copy.
            std::thread::spawn(move || {
                for _ in 0..100 {
                    match std::fs::remove_dir_all(&path) {
                        Ok(()) => return,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
                        Err(_) => std::thread::sleep(Duration::from_millis(10)),
                    }
                }
            });
        }
    }
}

/// Writes one verified package under a private temporary root.
fn write_package_files(
    root: &Path,
    files: &BTreeMap<String, Vec<u8>>,
    executables: &BTreeSet<String>,
) -> Result<(), PluginError> {
    if let Err(error) = write_files(root, files, executables) {
        let _ = std::fs::remove_dir_all(root);
        return Err(error);
    }

    Ok(())
}

fn write_files(
    root: &Path,
    files: &BTreeMap<String, Vec<u8>>,
    executables: &BTreeSet<String>,
) -> Result<(), PluginError> {
    std::fs::create_dir(root).map_err(read_error)?;
    restrict(root, 0o700).map_err(read_error)?;
    for (path, bytes) in files {
        validate_path(path)?;
        let mut target = root.to_path_buf();
        for part in path.split('/') {
            target.push(part);
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(read_error)?;
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(read_error)?;
        file.write_all(bytes).map_err(read_error)?;
        if executables.contains(path) {
            make_executable(root, &target).map_err(read_error)?;
        } else {
            restrict(&target, 0o600).map_err(read_error)?;
        }
    }

    Ok(())
}

/// Rejects a file map where one file is also another file's parent.
fn validate_file_tree(files: &BTreeMap<String, Vec<u8>>) -> Result<(), PluginError> {
    for path in files.keys() {
        let mut prefix = String::new();
        let parts: Vec<_> = path.split('/').collect();
        for (index, part) in parts.iter().enumerate() {
            if index > 0 && files.contains_key(prefix.as_str()) {
                return Err(PluginError::Archive(format!(
                    "the package file `{prefix}` is also a directory"
                )));
            }
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
        }
    }

    Ok(())
}

/// Gives one package file the executable bit a stdio launch needs.
#[cfg(unix)]
fn make_executable(root: &Path, target: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let metadata = std::fs::symlink_metadata(target)?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a package executable is not a regular file",
        ));
    }
    let root = std::fs::canonicalize(root)?;
    let resolved = std::fs::canonicalize(target)?;
    if !resolved.starts_with(&root) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a package executable leaves the package's directory",
        ));
    }
    std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn make_executable(_root: &Path, _target: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Whether one slash-separated part of a package path names one file name.
fn validate_path(path: &str) -> Result<(), PluginError> {
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
            return Err(PluginError::Escape(
                "a package path is not a relative file path".to_owned(),
            ));
        }
        let mut components = Path::new(part).components();
        if !matches!(components.next(), Some(std::path::Component::Normal(_)))
            || components.next().is_some()
        {
            return Err(PluginError::Escape(
                "a package path is not a relative file path".to_owned(),
            ));
        }
    }

    Ok(())
}

/// Sets one path's permissions on Unix.
#[cfg(unix)]
fn restrict(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn restrict(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

fn read_error(error: std::io::Error) -> PluginError {
    PluginError::Read(error.to_string())
}

fn archive_error(error: std::io::Error) -> PluginError {
    PluginError::Archive(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{decode, encode, executable_paths, materialize, planned_root};
    use crate::plugins::{PackageTransport, validate};
    use std::collections::BTreeSet;

    fn files() -> std::collections::BTreeMap<String, Vec<u8>> {
        std::collections::BTreeMap::from([
            (
                "plugin.json".to_owned(),
                format!(
                    "{{\"$schema\":\"{}\",\"name\":\"fixture\"}}",
                    crate::plugins::PLUGIN_SCHEMA
                )
                .into_bytes(),
            ),
            ("bin/server".to_owned(), b"#!/bin/sh\n".to_vec()),
        ])
    }

    #[test]
    fn a_stored_archive_is_deterministic_and_round_trips_its_digest() {
        let files = files();
        let executables = BTreeSet::from(["bin/server".to_owned()]);
        let first = encode(&files, &executables).unwrap();
        let second = encode(&files, &executables).unwrap();

        assert_eq!(first, second, "the same package has the same archive bytes");
        assert_eq!(decode(&first).unwrap(), files);
        assert_eq!(
            crate::plugins::digest(&decode(&first).unwrap()),
            crate::plugins::digest(&files)
        );
        let decoder = flate2::read::GzDecoder::new(first.as_slice());
        let mut archive = tar::Archive::new(decoder);
        let mut paths = Vec::new();
        for entry in archive.entries().unwrap() {
            let entry = entry.unwrap();
            let path = entry.path().unwrap().to_string_lossy().into_owned();
            let header = entry.header();
            assert_eq!(header.mtime().unwrap(), 0);
            assert_eq!(header.uid().unwrap(), 0);
            assert_eq!(header.gid().unwrap(), 0);
            assert_eq!(
                header.mode().unwrap(),
                if path == "package/bin/server" {
                    0o700
                } else {
                    0o600
                }
            );
            paths.push(path);
        }
        assert_eq!(paths, ["package/bin/server", "package/plugin.json"]);
    }

    #[test]
    fn a_materialized_package_marks_every_declared_stdio_command_executable() {
        let mut files = files();
        files.insert("bin/other".to_owned(), b"#!/bin/sh\n".to_vec());
        let mut package = files.clone();
        package.insert(
            "mcp.json".to_owned(),
            format!(
                "{{\"$schema\":\"{}\",\"mcpServers\":{{\"local\":{{\"type\":\"stdio\",\"command\":\"./bin/server\"}},\"other\":{{\"type\":\"stdio\",\"command\":\"./bin/other\"}}}}}}",
                crate::plugins::MCP_SCHEMA
            )
            .into_bytes(),
        );
        let validated = validate(&package).unwrap();
        let (root, extraction) =
            materialize(&files, &executable_paths(&validated.servers)).unwrap();

        assert!(matches!(
            &validated.servers[0].transport,
            PackageTransport::Stdio(_)
        ));
        assert_eq!(validated.servers.len(), 2);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(root.join("bin/server"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(root.join("plugin.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(root.join("bin/other"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700,
                "every declared stdio command stays executable in one extraction"
            );
        }
        assert_eq!(
            planned_root().file_name().unwrap().to_string_lossy(),
            "package"
        );
        drop(extraction);
        assert!(!root.exists(), "dropping the launch's copy removes it");
    }

    #[test]
    fn a_file_cannot_also_be_a_directory() {
        let files = std::collections::BTreeMap::from([
            ("a".to_owned(), b"file".to_vec()),
            ("a/b".to_owned(), b"child".to_vec()),
        ]);

        assert!(encode(&files, &BTreeSet::new()).is_err());
        assert!(materialize(&files, &BTreeSet::new()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_temporary_package_root_is_private_even_with_a_shared_umask() {
        const CHILD: &str = "NEHA_TEST_PLUGIN_UMASK_CHILD";
        if std::env::var_os(CHILD).is_some() {
            // SAFETY: this test runs in its own process and changes no other
            // thread's umask.
            unsafe {
                libc::umask(0o002);
            }
            let (root, _extraction) = materialize(&files(), &BTreeSet::new()).unwrap();
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(root.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
            return;
        }

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "plugins::archive::tests::a_temporary_package_root_is_private_even_with_a_shared_umask",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
