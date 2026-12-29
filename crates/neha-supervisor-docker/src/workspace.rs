//! Safe Workspace filesystem and mount-path operations for Standalone mode.
//!
//! Standalone deployments manage Computer Workspaces through container mounts
//! (`/workspaces` for single-Space, `/spaces` for hosted Spaces) and mount each
//! Computer's verified directory into its Worker via either a host bind mount
//! or a Docker named-volume `Subpath`.
//!
//! Every filesystem walk binds each step to an opened directory descriptor with
//! `O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`, so a symlink planted
//! anywhere in the Workspace tree cannot redirect creation, reset, removal, or
//! bind mounting outside the deployment root.

use std::path::Path;

use neha::cluster::{expected_workspace, valid_identifier};

use crate::config::is_absolute_posix_path;
use crate::error::Error;

/// The non-root UID every Worker process runs as.
pub const WORKER_UID: u32 = 10001;

/// The non-root GID every Worker process runs as.
pub const WORKER_GID: u32 = 10001;

/// Returns the deployment-relative Workspace path for one Computer.
#[must_use]
pub fn workspace_for(computer: &str, space_id: Option<&str>) -> String {
    expected_workspace(computer, space_id)
}

/// Validates a deployment-relative Workspace name and returns the relative
/// path components under either `workspaces_dir` or `spaces_dir`.
pub fn workspace_components(
    workspace: &str,
    space_id: Option<&str>,
    expected_computer: Option<&str>,
) -> Result<Vec<String>, Error> {
    if workspace.is_empty() {
        return Err(Error::BadRequest("workspace is required".to_owned()));
    }
    if let Some(space_id) = space_id {
        if !valid_identifier(space_id) {
            return Err(Error::BadRequest("space is not an identifier".to_owned()));
        }
        let prefix = format!("spaces/{space_id}/workspaces/");
        let Some(computer) = workspace.strip_prefix(&prefix) else {
            return Err(Error::BadRequest(
                "workspace does not belong to the Space".to_owned(),
            ));
        };
        if !valid_identifier(computer) {
            return Err(Error::BadRequest(
                "workspace is not a Computer Workspace".to_owned(),
            ));
        }
        if let Some(expected) = expected_computer
            && computer != expected
        {
            return Err(Error::BadRequest(
                "workspace does not belong to the Computer".to_owned(),
            ));
        }
        Ok(vec![
            space_id.to_owned(),
            "workspaces".to_owned(),
            computer.to_owned(),
        ])
    } else {
        let Some(computer) = workspace.strip_prefix("workspaces/") else {
            return Err(Error::BadRequest(
                "workspace is not a Computer Workspace".to_owned(),
            ));
        };
        if !valid_identifier(computer) {
            return Err(Error::BadRequest(
                "workspace is not a Computer Workspace".to_owned(),
            ));
        }
        if let Some(expected) = expected_computer
            && computer != expected
        {
            return Err(Error::BadRequest(
                "workspace does not belong to the Computer".to_owned(),
            ));
        }
        Ok(vec![computer.to_owned()])
    }
}

/// Maps a verified Computer Workspace lexically onto `host_data_dir`.
///
/// The host path is joined purely lexically without touching the filesystem:
/// inside a Supervisor container the host path does not exist, and Docker
/// interprets the resulting absolute path on the host. Every component below
/// the deployment root is verified inside the container with
/// `O_DIRECTORY | O_NOFOLLOW`.
pub fn host_bind_path(
    host_data_dir: &Path,
    computer: &str,
    space_id: Option<&str>,
) -> Result<String, Error> {
    if !valid_identifier(computer) {
        return Err(Error::BadRequest(
            "computer is not an identifier".to_owned(),
        ));
    }
    if let Some(space_id) = space_id
        && !valid_identifier(space_id)
    {
        return Err(Error::BadRequest("space is not an identifier".to_owned()));
    }
    if !is_absolute_posix_path(host_data_dir) {
        return Err(Error::BadRequest(
            "NEHA_HOST_DATA_DIR is required for a bind-mounted Workspace; configure NEHA_WORKSPACES_VOLUME and NEHA_SPACES_VOLUME instead"
                .to_owned(),
        ));
    }
    let base = host_data_dir
        .to_str()
        .ok_or_else(|| Error::BadRequest("NEHA_HOST_DATA_DIR is not valid UTF-8".to_owned()))?;
    let trimmed = base.trim_end_matches('/');
    let host = match space_id {
        Some(space_id) => format!("{trimmed}/spaces/{space_id}/workspaces/{computer}"),
        None => format!("{trimmed}/workspaces/{computer}"),
    };
    let expected_prefix = match space_id {
        Some(space_id) => format!("{trimmed}/spaces/{space_id}/"),
        None => format!("{trimmed}/"),
    };
    if !host.starts_with(&expected_prefix)
        || host.rsplit('/').next() != Some(computer)
        || !host.starts_with('/')
    {
        return Err(Error::BadRequest(
            "workspace leaves the data directory".to_owned(),
        ));
    }
    Ok(host)
}

/// Validates the one `VolumeOptions.Subpath` a shared named volume may mount
/// for a Computer.
///
/// The empty path (the volume root), any `.` or `..` segment, and any shape
/// other than `<computer>` or `<space>/workspaces/<computer>` are refused so a
/// Worker can never receive the shared volume root.
pub fn volume_subpath(
    relative_parts: &[&str],
    space_id: Option<&str>,
    computer: &str,
) -> Result<String, Error> {
    if !valid_identifier(computer) {
        return Err(Error::BadRequest(
            "workspace is not a mountable volume subpath".to_owned(),
        ));
    }
    if let Some(space_id) = space_id
        && !valid_identifier(space_id)
    {
        return Err(Error::BadRequest(
            "workspace is not a mountable volume subpath".to_owned(),
        ));
    }
    let valid_parts = !relative_parts.is_empty()
        && relative_parts
            .iter()
            .all(|part| !part.is_empty() && *part != "." && *part != ".." && !part.contains('/'))
        && relative_parts.last() == Some(&computer);
    let shape_matches = match space_id {
        Some(space_id) => relative_parts == [space_id, "workspaces", computer],
        None => relative_parts == [computer],
    };
    if !valid_parts || !shape_matches {
        return Err(Error::BadRequest(
            "workspace is not a mountable volume subpath".to_owned(),
        ));
    }
    Ok(relative_parts.join("/"))
}

/// Computes and validates the `VolumeOptions.Subpath` for one Computer.
pub fn volume_subpath_for(computer: &str, space_id: Option<&str>) -> Result<String, Error> {
    match space_id {
        Some(space_id) => volume_subpath(
            &[space_id, "workspaces", computer],
            Some(space_id),
            computer,
        ),
        None => volume_subpath(&[computer], None, computer),
    }
}

/// Ensures the Computer's Workspace root directory exists under the Supervisor's
/// container mount, refusing any symlink along the chain and setting ownership
/// to UID/GID `10001:10001` when running as root.
pub fn prepare_workspace(
    workspaces_dir: &Path,
    spaces_dir: &Path,
    workspace: &str,
    space_id: Option<&str>,
    computer: &str,
) -> Result<(), Error> {
    let parts = workspace_components(workspace, space_id, Some(computer))?;
    let root = if space_id.is_some() {
        spaces_dir
    } else {
        workspaces_dir
    };
    unix::prepare_chain(root, &parts, &unix::system_chown)
}

/// Clears every entry inside a Computer's Workspace while keeping the Workspace
/// root directory itself.
pub fn reset_workspace(
    workspaces_dir: &Path,
    spaces_dir: &Path,
    computer: &str,
    space_id: Option<&str>,
) -> Result<(), Error> {
    let workspace = workspace_for(computer, space_id);
    let parts = workspace_components(&workspace, space_id, Some(computer))?;
    let root = if space_id.is_some() {
        spaces_dir
    } else {
        workspaces_dir
    };
    unix::reset_chain(root, &parts, &unix::system_chown, || {})
}

/// Removes one Computer's Workspace directory and all its contents, if present.
pub fn remove_workspace(
    workspaces_dir: &Path,
    spaces_dir: &Path,
    computer: &str,
    space_id: Option<&str>,
) -> Result<(), Error> {
    let workspace = workspace_for(computer, space_id);
    let parts = workspace_components(&workspace, space_id, Some(computer))?;
    let root = if space_id.is_some() {
        spaces_dir
    } else {
        workspaces_dir
    };
    unix::remove_chain(root, &parts)
}

/// Removes every Workspace under `<spaces_dir>/<space_id>/workspaces`, if present.
pub fn remove_space_workspaces(spaces_dir: &Path, space_id: &str) -> Result<(), Error> {
    if !valid_identifier(space_id) {
        return Err(Error::BadRequest("space is not an identifier".to_owned()));
    }
    let parts = vec![space_id.to_owned(), "workspaces".to_owned()];
    unix::remove_chain(spaces_dir, &parts)
}

/// Reports whether one Computer's Workspace directory exists, without
/// following a symlink in any component below the configured root.
///
/// A permission or I/O error is returned instead of being treated as absence,
/// so a transfer never mistakes an unreadable Workspace for a missing one.
pub fn workspace_exists(
    workspaces_dir: &Path,
    spaces_dir: &Path,
    workspace: &str,
    space_id: Option<&str>,
    computer: &str,
) -> Result<bool, Error> {
    let parts = workspace_components(workspace, space_id, Some(computer))?;
    let root = if space_id.is_some() {
        spaces_dir
    } else {
        workspaces_dir
    };
    unix::exists_chain(root, &parts)
}

#[cfg(unix)]
mod unix {
    use std::ffi::CString;
    use std::path::Path;

    use rustix::fd::{AsFd as _, BorrowedFd, OwnedFd};
    use rustix::fs::{
        AtFlags, CWD, Dir, FileType, Gid, Mode, OFlags, Uid, fchown, mkdirat, openat, statat,
        unlinkat,
    };
    use rustix::io::Errno;

    use super::{WORKER_GID, WORKER_UID};
    use crate::error::Error;

    const DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);

    pub(super) fn system_chown(fd: BorrowedFd<'_>, uid: u32, gid: u32) -> Result<(), Error> {
        if rustix::process::geteuid().is_root() {
            fchown(fd, Some(Uid::from_raw(uid)), Some(Gid::from_raw(gid))).map_err(|error| {
                Error::Internal(format!("cannot chown workspace directory: {error}"))
            })?;
        }
        Ok(())
    }

    pub(super) fn prepare_chain(
        root: &Path,
        parts: &[String],
        chown: &dyn Fn(BorrowedFd<'_>, u32, u32) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let _ = open_directory_chain(root, parts, true, chown)?;
        Ok(())
    }

    pub(super) fn reset_chain(
        root: &Path,
        parts: &[String],
        chown: &dyn Fn(BorrowedFd<'_>, u32, u32) -> Result<(), Error>,
        before_clear: impl FnOnce(),
    ) -> Result<(), Error> {
        let Some((_parent_fd, workspace_fd, _name)) =
            open_directory_chain(root, parts, true, chown)?
        else {
            return Err(Error::BadRequest(
                "the Computer Workspace does not exist yet".to_owned(),
            ));
        };
        before_clear();
        clear_directory_fd(workspace_fd.as_fd())
    }

    pub(super) fn remove_chain(root: &Path, parts: &[String]) -> Result<(), Error> {
        let Some((parent_fd, target_fd, name)) =
            open_directory_chain(root, parts, false, &system_chown)?
        else {
            return Ok(());
        };
        clear_directory_fd(target_fd.as_fd())?;
        drop(target_fd);
        unlinkat(&parent_fd, name.as_str(), AtFlags::REMOVEDIR)
            .map_err(|error| Error::Internal(format!("cannot remove workspace directory: {error}")))
    }

    pub(super) fn exists_chain(root: &Path, parts: &[String]) -> Result<bool, Error> {
        Ok(open_directory_chain(root, parts, false, &system_chown)?.is_some())
    }

    enum OpenAtError {
        NotFound,
        NotDirectory,
        Io(Errno),
    }

    fn open_root_dir(root: &Path) -> Result<OwnedFd, Error> {
        let resolved = std::fs::canonicalize(root).map_err(|error| {
            Error::Internal(format!(
                "workspace root {} is not accessible: {error}",
                root.display()
            ))
        })?;
        openat(CWD, &resolved, DIRECTORY_FLAGS, Mode::empty()).map_err(|error| match error {
            Errno::LOOP | Errno::NOTDIR => {
                Error::BadRequest("workspace root is not a real directory".to_owned())
            }
            other => Error::Internal(format!(
                "cannot open workspace root {}: {other}",
                resolved.display()
            )),
        })
    }

    fn open_directory_at(parent: BorrowedFd<'_>, name: &str) -> Result<OwnedFd, OpenAtError> {
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
            return Err(OpenAtError::NotDirectory);
        }
        openat(parent, name, DIRECTORY_FLAGS, Mode::empty()).map_err(|error| match error {
            Errno::NOENT => OpenAtError::NotFound,
            Errno::LOOP | Errno::NOTDIR => OpenAtError::NotDirectory,
            other => OpenAtError::Io(other),
        })
    }

    fn open_directory_chain(
        root: &Path,
        parts: &[String],
        create: bool,
        chown: &dyn Fn(BorrowedFd<'_>, u32, u32) -> Result<(), Error>,
    ) -> Result<Option<(OwnedFd, OwnedFd, String)>, Error> {
        debug_assert!(!parts.is_empty(), "a directory chain has at least one part");
        let mut parent_fd = open_root_dir(root)?;
        let last = parts.len() - 1;
        for (index, part) in parts.iter().enumerate() {
            let mut created = false;
            let child_fd = match open_directory_at(parent_fd.as_fd(), part) {
                Ok(fd) => fd,
                Err(OpenAtError::NotFound) => {
                    if !create {
                        return Ok(None);
                    }
                    match mkdirat(&parent_fd, part.as_str(), Mode::from_bits_truncate(0o755)) {
                        Ok(()) => created = true,
                        Err(Errno::EXIST) => {}
                        Err(other) => {
                            return Err(Error::Internal(format!(
                                "cannot create workspace directory {part:?}: {other}"
                            )));
                        }
                    }
                    match open_directory_at(parent_fd.as_fd(), part) {
                        Ok(fd) => fd,
                        Err(OpenAtError::NotDirectory) => {
                            return Err(Error::BadRequest(
                                "workspace is not a real directory".to_owned(),
                            ));
                        }
                        Err(OpenAtError::NotFound) => {
                            return Err(Error::Internal(format!(
                                "workspace directory {part:?} disappeared after creation"
                            )));
                        }
                        Err(OpenAtError::Io(other)) => {
                            return Err(Error::Internal(format!(
                                "cannot open workspace directory {part:?}: {other}"
                            )));
                        }
                    }
                }
                Err(OpenAtError::NotDirectory) => {
                    return Err(Error::BadRequest(
                        "workspace is not a real directory".to_owned(),
                    ));
                }
                Err(OpenAtError::Io(other)) => {
                    return Err(Error::Internal(format!(
                        "cannot open workspace directory {part:?}: {other}"
                    )));
                }
            };
            if created {
                chown(child_fd.as_fd(), WORKER_UID, WORKER_GID)?;
            }
            if index == last {
                return Ok(Some((parent_fd, child_fd, part.clone())));
            }
            parent_fd = child_fd;
        }
        Err(Error::Internal(
            "a workspace directory chain has at least one component".to_owned(),
        ))
    }

    /// Recursively removes every entry inside `directory_fd` without ever
    /// following symlinks or re-opening paths from the root.
    fn clear_directory_fd(directory_fd: BorrowedFd<'_>) -> Result<(), Error> {
        let mut entries: Vec<(CString, bool)> = Vec::new();
        {
            let dir = Dir::read_from(directory_fd).map_err(|error| {
                Error::Internal(format!("cannot list workspace directory: {error}"))
            })?;
            for entry in dir {
                let entry = entry.map_err(|error| {
                    Error::Internal(format!("cannot read workspace directory entry: {error}"))
                })?;
                let name = entry.file_name();
                if name.to_bytes() == b"." || name.to_bytes() == b".." {
                    continue;
                }
                let is_dir = match entry.file_type() {
                    FileType::Directory => true,
                    FileType::Unknown => {
                        let stat = statat(directory_fd, name, AtFlags::SYMLINK_NOFOLLOW).map_err(
                            |error| {
                                Error::Internal(format!("cannot stat workspace entry: {error}"))
                            },
                        )?;
                        FileType::from_raw_mode(stat.st_mode) == FileType::Directory
                    }
                    _ => false,
                };
                entries.push((name.to_owned(), is_dir));
            }
        }
        for (name, is_dir) in entries {
            if is_dir {
                let child_fd = openat(directory_fd, &name, DIRECTORY_FLAGS, Mode::empty())
                    .map_err(|error| match error {
                        Errno::LOOP | Errno::NOTDIR => {
                            Error::BadRequest("workspace is not a real directory".to_owned())
                        }
                        other => {
                            Error::Internal(format!("cannot open workspace subdirectory: {other}"))
                        }
                    })?;
                clear_directory_fd(child_fd.as_fd())?;
                drop(child_fd);
                unlinkat(directory_fd, &name, AtFlags::REMOVEDIR).map_err(|error| {
                    Error::Internal(format!("cannot remove workspace subdirectory: {error}"))
                })?;
            } else {
                unlinkat(directory_fd, &name, AtFlags::empty()).map_err(|error| {
                    Error::Internal(format!("cannot unlink workspace entry: {error}"))
                })?;
            }
        }
        Ok(())
    }
}

#[cfg(not(unix))]
mod unix {
    use std::path::Path;

    use crate::error::Error;

    pub(super) fn system_chown(_: (), _: u32, _: u32) -> Result<(), Error> {
        Ok(())
    }

    pub(super) fn prepare_chain(
        _root: &Path,
        _parts: &[String],
        _chown: &dyn Fn((), u32, u32) -> Result<(), Error>,
    ) -> Result<(), Error> {
        Err(Error::Internal(
            "standalone filesystem workspace management requires Unix".to_owned(),
        ))
    }

    pub(super) fn reset_chain(
        _root: &Path,
        _parts: &[String],
        _chown: &dyn Fn((), u32, u32) -> Result<(), Error>,
        _before_clear: impl FnOnce(),
    ) -> Result<(), Error> {
        Err(Error::Internal(
            "standalone filesystem workspace management requires Unix".to_owned(),
        ))
    }

    pub(super) fn remove_chain(_root: &Path, _parts: &[String]) -> Result<(), Error> {
        Err(Error::Internal(
            "standalone filesystem workspace management requires Unix".to_owned(),
        ))
    }

    pub(super) fn exists_chain(_root: &Path, _parts: &[String]) -> Result<bool, Error> {
        Err(Error::Internal(
            "standalone filesystem workspace management requires Unix".to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPUTER: &str = "01a22192-5fb4-705f-b0c8-9cf53048763a";
    const OTHER: &str = "01a22193-0000-7000-8000-000000000000";
    const SPACE: &str = "01a22190-0000-7000-8000-000000000000";

    #[test]
    fn workspace_cannot_leave_the_data_directory() {
        for workspace in [
            "workspaces/../../etc",
            "/etc",
            &format!("other/{COMPUTER}"),
            &format!("workspaces/{COMPUTER}\n"),
            &format!("spaces/{SPACE}\n/workspaces/{COMPUTER}"),
        ] {
            assert!(
                workspace_components(workspace, None, None).is_err(),
                "{workspace:?} must be refused"
            );
        }
        assert!(
            workspace_components(&format!("workspaces/{OTHER}"), None, Some(COMPUTER)).is_err()
        );
        assert!(
            workspace_components(
                &format!("spaces/{SPACE}/workspaces/{COMPUTER}"),
                None,
                Some(COMPUTER)
            )
            .is_err()
        );
        assert!(
            workspace_components(
                &format!("spaces/{SPACE}/workspaces/{COMPUTER}"),
                Some("01a22199-0000-7000-8000-000000000000"),
                Some(COMPUTER)
            )
            .is_err()
        );
        assert_eq!(
            workspace_components(&format!("workspaces/{COMPUTER}"), None, Some(COMPUTER)).unwrap(),
            vec![COMPUTER.to_owned()]
        );
        assert_eq!(
            workspace_components(
                &format!("spaces/{SPACE}/workspaces/{COMPUTER}"),
                Some(SPACE),
                Some(COMPUTER)
            )
            .unwrap(),
            vec![
                SPACE.to_owned(),
                "workspaces".to_owned(),
                COMPUTER.to_owned()
            ]
        );
    }

    #[test]
    fn volume_subpath_refuses_the_root_and_escape_segments() {
        for relative in [
            vec![],
            vec![""],
            vec!["."],
            vec![".."],
            vec!["a", "..", "b"],
            vec!["..", "b"],
            vec!["a", ".", "b"],
            vec![SPACE, "workspaces"],
        ] {
            assert!(
                volume_subpath(&relative, None, COMPUTER).is_err(),
                "{relative:?} must be refused"
            );
            assert!(
                volume_subpath(&relative, Some(SPACE), COMPUTER).is_err(),
                "{relative:?} must be refused for Space"
            );
        }
        assert_eq!(
            volume_subpath(&[COMPUTER], None, COMPUTER).unwrap(),
            COMPUTER
        );
        assert_eq!(
            volume_subpath(&[SPACE, "workspaces", COMPUTER], Some(SPACE), COMPUTER).unwrap(),
            format!("{SPACE}/workspaces/{COMPUTER}")
        );
        assert!(volume_subpath(&[COMPUTER], Some(SPACE), COMPUTER).is_err());
        assert!(volume_subpath(&[SPACE, "workspaces", COMPUTER], None, COMPUTER).is_err());
    }

    #[test]
    fn host_bind_path_joins_lexically_without_resolving() {
        let missing = Path::new("/nonexistent/host/data");
        assert_eq!(
            host_bind_path(missing, COMPUTER, None).unwrap(),
            format!("/nonexistent/host/data/workspaces/{COMPUTER}")
        );
        assert_eq!(
            host_bind_path(missing, COMPUTER, Some(SPACE)).unwrap(),
            format!("/nonexistent/host/data/spaces/{SPACE}/workspaces/{COMPUTER}")
        );
        assert!(host_bind_path(Path::new(""), COMPUTER, None).is_err());
        assert!(host_bind_path(Path::new("relative/data"), COMPUTER, None).is_err());
        assert!(host_bind_path(missing, &format!("{COMPUTER}\n"), None).is_err());
    }

    #[cfg(unix)]
    mod unix_tests {
        use std::os::unix::fs::symlink;
        use std::sync::Mutex;

        use tempfile::TempDir;

        use super::*;

        #[test]
        fn host_path_is_joined_without_resolving_host_symlinks() {
            let root = TempDir::new().unwrap();
            let real = root.path().join("real");
            std::fs::create_dir(&real).unwrap();
            let link = root.path().join("link");
            symlink(&real, &link).unwrap();

            let host = host_bind_path(&link, COMPUTER, None).unwrap();
            assert_eq!(host, format!("{}/workspaces/{COMPUTER}", link.display()));
        }

        #[test]
        fn prepare_workspace_creates_and_chowns_only_new_directories() {
            let workspaces = TempDir::new().unwrap();
            let spaces = TempDir::new().unwrap();
            let chown_calls = Mutex::new(Vec::<(u32, u32)>::new());

            let parts = vec![COMPUTER.to_owned()];
            unix::prepare_chain(workspaces.path(), &parts, &|_fd, uid, gid| {
                chown_calls.lock().unwrap().push((uid, gid));
                Ok(())
            })
            .unwrap();
            assert!(workspaces.path().join(COMPUTER).is_dir());
            assert_eq!(*chown_calls.lock().unwrap(), vec![(10001, 10001)]);

            // Calling prepare again on an existing directory does not re-chown it.
            unix::prepare_chain(workspaces.path(), &parts, &|_fd, uid, gid| {
                chown_calls.lock().unwrap().push((uid, gid));
                Ok(())
            })
            .unwrap();
            assert_eq!(*chown_calls.lock().unwrap(), vec![(10001, 10001)]);

            // Hosted workspace creates the Space directory, `workspaces`, and Computer.
            let hosted_parts = vec![
                SPACE.to_owned(),
                "workspaces".to_owned(),
                COMPUTER.to_owned(),
            ];
            let hosted_chowns = Mutex::new(Vec::<(u32, u32)>::new());
            unix::prepare_chain(spaces.path(), &hosted_parts, &|_fd, uid, gid| {
                hosted_chowns.lock().unwrap().push((uid, gid));
                Ok(())
            })
            .unwrap();
            assert!(
                spaces
                    .path()
                    .join(SPACE)
                    .join("workspaces")
                    .join(COMPUTER)
                    .is_dir()
            );
            assert_eq!(hosted_chowns.lock().unwrap().len(), 3);
        }

        #[test]
        fn workspace_symlinks_outside_or_inside_the_mount_are_refused() {
            let workspaces = TempDir::new().unwrap();
            let spaces = TempDir::new().unwrap();
            let outside = TempDir::new().unwrap();

            // Symlink pointing outside the mount.
            symlink(outside.path(), workspaces.path().join(COMPUTER)).unwrap();
            let error = prepare_workspace(
                workspaces.path(),
                spaces.path(),
                &workspace_for(COMPUTER, None),
                None,
                COMPUTER,
            )
            .unwrap_err();
            assert!(matches!(error, Error::BadRequest(_)), "{error:?}");
            std::fs::remove_file(workspaces.path().join(COMPUTER)).unwrap();

            // Symlink pointing to a nested dir with the exact same basename inside the mount.
            let nested = workspaces.path().join(OTHER).join("bot").join(COMPUTER);
            std::fs::create_dir_all(&nested).unwrap();
            symlink(&nested, workspaces.path().join(COMPUTER)).unwrap();
            let error = prepare_workspace(
                workspaces.path(),
                spaces.path(),
                &workspace_for(COMPUTER, None),
                None,
                COMPUTER,
            )
            .unwrap_err();
            assert!(matches!(error, Error::BadRequest(_)), "{error:?}");
        }

        #[test]
        fn hosted_workspace_parent_symlink_is_refused_before_create() {
            let workspaces = TempDir::new().unwrap();
            let spaces = TempDir::new().unwrap();
            let outside = TempDir::new().unwrap();
            symlink(outside.path(), spaces.path().join(SPACE)).unwrap();

            let error = prepare_workspace(
                workspaces.path(),
                spaces.path(),
                &workspace_for(COMPUTER, Some(SPACE)),
                Some(SPACE),
                COMPUTER,
            )
            .unwrap_err();
            assert!(matches!(error, Error::BadRequest(_)), "{error:?}");
            assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
        }

        #[test]
        fn reset_clears_every_entry_keeps_root_and_does_not_follow_symlinks() {
            let workspaces = TempDir::new().unwrap();
            let spaces = TempDir::new().unwrap();
            let root = workspaces.path().join(COMPUTER);
            std::fs::create_dir(&root).unwrap();
            std::fs::write(root.join(".hidden"), "hidden").unwrap();
            let nested = root.join("bot");
            std::fs::create_dir(&nested).unwrap();
            std::fs::write(nested.join("work.txt"), "work").unwrap();
            let outside = TempDir::new().unwrap();
            let sentinel = outside.path().join("sentinel.txt");
            std::fs::write(&sentinel, "outside").unwrap();
            symlink(&sentinel, root.join("alias")).unwrap();
            symlink(outside.path(), root.join("dir-alias")).unwrap();

            reset_workspace(workspaces.path(), spaces.path(), COMPUTER, None).unwrap();
            assert!(root.is_dir());
            assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
            assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "outside");
        }

        #[test]
        fn reset_refuses_a_symlinked_workspace_without_touching_outside() {
            let workspaces = TempDir::new().unwrap();
            let spaces = TempDir::new().unwrap();
            let outside = TempDir::new().unwrap();
            let sentinel = outside.path().join("sentinel.txt");
            std::fs::write(&sentinel, "outside").unwrap();
            symlink(outside.path(), workspaces.path().join(COMPUTER)).unwrap();

            let error =
                reset_workspace(workspaces.path(), spaces.path(), COMPUTER, None).unwrap_err();
            assert!(matches!(error, Error::BadRequest(_)), "{error:?}");
            assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "outside");
        }

        #[test]
        fn reset_keeps_using_the_opened_parent_directory_descriptor() {
            let container = TempDir::new().unwrap();
            let root = container.path().join("workspaces");
            let moved = container.path().join("workspaces-moved");
            let outside = TempDir::new().unwrap();
            let sentinel = outside.path().join("sentinel.txt");
            std::fs::write(&sentinel, "outside").unwrap();

            let workspace_root = root.join(COMPUTER);
            std::fs::create_dir_all(&workspace_root).unwrap();
            std::fs::write(workspace_root.join("work.txt"), "clear me").unwrap();

            let parts = vec![COMPUTER.to_owned()];
            unix::reset_chain(&root, &parts, &unix::system_chown, || {
                std::fs::rename(&root, &moved).unwrap();
                symlink(outside.path(), &root).unwrap();
            })
            .unwrap();

            assert_eq!(std::fs::read_dir(moved.join(COMPUTER)).unwrap().count(), 0);
            assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "outside");
        }

        #[test]
        fn remove_workspace_and_remove_space_workspaces_are_idempotent() {
            let workspaces = TempDir::new().unwrap();
            let spaces = TempDir::new().unwrap();
            let single = workspaces.path().join(COMPUTER);
            std::fs::create_dir_all(single.join("bot")).unwrap();
            std::fs::write(single.join("bot/file.txt"), "hi").unwrap();

            remove_workspace(workspaces.path(), spaces.path(), COMPUTER, None).unwrap();
            assert!(!single.exists());
            // Second call when missing is a no-op.
            remove_workspace(workspaces.path(), spaces.path(), COMPUTER, None).unwrap();

            let space_ws = spaces.path().join(SPACE).join("workspaces");
            std::fs::create_dir_all(space_ws.join(COMPUTER)).unwrap();
            std::fs::write(space_ws.join(COMPUTER).join("work.txt"), "x").unwrap();

            remove_space_workspaces(spaces.path(), SPACE).unwrap();
            assert!(!space_ws.exists());
            remove_space_workspaces(spaces.path(), SPACE).unwrap();
        }
    }
}
