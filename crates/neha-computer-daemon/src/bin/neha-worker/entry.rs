//! Shell-free installation, reset, and init for the injected Linux Worker.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::Command;

use anyhow::{Context as _, Result, anyhow};
use neha_computer_daemon::archive::{WORKER_GID, WORKER_UID};
use neha_computer_daemon::daemon::egress;

use neha::worker_bin;

pub fn install(source: &str) -> Result<()> {
    install_into(Path::new(worker_bin::MOUNT), Path::new(source))
}

/// Copies, makes executable, and atomically renames the bundle.
fn install_into(target: &Path, source: &Path) -> Result<()> {
    let staging = tempfile::Builder::new()
        .prefix(".neha-install-")
        .tempdir_in(target)
        .with_context(|| format!("cannot stage the Worker bundle in {}", target.display()))?;
    for name in ["neha-worker", "tini", "nft"] {
        let staged = staging.path().join(name);
        fs::copy(source.join(name), &staged)
            .with_context(|| format!("cannot copy {} from {}", name, source.display()))?;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
            .with_context(|| format!("cannot make {name} executable"))?;
    }
    std::os::unix::fs::symlink("neha-worker", staging.path().join("neha"))
        .context("cannot create the neha link")?;
    for name in ["neha-worker", "tini", "nft", "neha"] {
        fs::rename(staging.path().join(name), target.join(name))
            .with_context(|| format!("cannot install {name} into {}", target.display()))?;
    }
    Ok(())
}

/// Empties every direct child of `/workspace` for the Cleanup Job.
pub fn cleanup_workspace() -> Result<()> {
    let workspace = Path::new("/workspace");
    cleanup(workspace)?;
    restore_workspace_owner(workspace, rustix::process::geteuid().is_root())
}

/// The Docker reset helper runs as root; Kubernetes already runs it as the
/// Worker's user and must not attempt a privileged ownership change.
fn restore_workspace_owner(workspace: &Path, root: bool) -> Result<()> {
    if root {
        std::os::unix::fs::chown(workspace, Some(WORKER_UID), Some(WORKER_GID)).with_context(
            || {
                format!(
                    "cannot give the Workspace to the Worker: {}",
                    workspace.display()
                )
            },
        )?;
    }
    Ok(())
}

/// Removes every direct child of `workspace`, recursively, without following
/// symbolic links.
fn cleanup(workspace: &Path) -> Result<()> {
    neha_computer_daemon::archive::clear_directory(workspace)
        .with_context(|| format!("cannot clear {}", workspace.display()))
}

/// The guard has already dropped privileges on this thread. Only PID 1
/// needs a reaper; the child must not try to install the policy again.
pub fn start_init() -> Result<()> {
    if std::process::id() != 1 || std::env::current_exe()? != Path::new(worker_bin::INJECTED) {
        return Ok(());
    }
    let tini = Path::new(worker_bin::MOUNT).join("tini");
    egress::bundled_tool(&tini)?;
    let error = Command::new(tini)
        .args(["--", worker_bin::INJECTED, "worker"])
        .env_remove(egress::GUARD_ENV)
        .exec();
    Err(anyhow!(error).context("cannot exec the bundled tini"))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Read as _;
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::path::Path;

    use super::{cleanup, install_into, restore_workspace_owner};

    fn write_source(directory: &Path) {
        for (name, body) in [
            ("neha-worker", &b"worker"[..]),
            ("tini", &b"tini"[..]),
            ("nft", &b"nft"[..]),
        ] {
            let path = directory.join(name);
            fs::write(&path, body).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn install_renames_the_bundle_into_place_with_a_relative_link() {
        let fixture = tempfile::tempdir().unwrap();
        let source = fixture.path().join("source");
        let target = fixture.path().join("target");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        write_source(&source);
        // A source `neha` never replaces the installer's relative link.
        fs::write(source.join("neha"), b"ignored").unwrap();
        fs::write(target.join("unrelated"), b"keep").unwrap();
        // An existing target symlink is replaced, never followed.
        let victim = fixture.path().join("victim");
        fs::write(&victim, b"untouched").unwrap();
        symlink(&victim, target.join("neha-worker")).unwrap();

        install_into(&target, &source).unwrap();

        assert_eq!(fs::read(&victim).unwrap(), b"untouched");
        for (name, body) in [
            ("neha-worker", &b"worker"[..]),
            ("tini", &b"tini"[..]),
            ("nft", &b"nft"[..]),
        ] {
            let metadata = fs::symlink_metadata(target.join(name)).unwrap();
            assert!(metadata.is_file(), "{name}");
            assert_eq!(metadata.permissions().mode() & 0o7777, 0o755, "{name}");
            assert_eq!(fs::read(target.join(name)).unwrap(), body, "{name}");
        }
        assert_eq!(
            fs::read_link(target.join("neha")).unwrap(),
            Path::new("neha-worker")
        );
        assert_eq!(fs::read(target.join("unrelated")).unwrap(), b"keep");

        // A process already running the old inode keeps its bytes while the
        // new install takes over the name.
        let mut running = fs::File::open(target.join("neha-worker")).unwrap();
        fs::write(source.join("neha-worker"), b"worker v2").unwrap();
        install_into(&target, &source).unwrap();
        assert_eq!(fs::read(target.join("neha-worker")).unwrap(), b"worker v2");
        let mut old = Vec::new();
        running.read_to_end(&mut old).unwrap();
        assert_eq!(old, b"worker");
    }

    #[test]
    fn cleanup_empties_the_workspace_without_following_links() {
        let fixture = tempfile::tempdir().unwrap();
        let workspace = fixture.path().join("workspace");
        let outside = fixture.path().join("outside");
        fs::create_dir_all(workspace.join("nested")).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(workspace.join("file"), b"file").unwrap();
        fs::write(workspace.join(".hidden"), b"hidden").unwrap();
        fs::write(workspace.join("nested/inside"), b"nested").unwrap();
        fs::write(outside.join("keep"), b"outside").unwrap();
        symlink(&outside, workspace.join("linked-directory")).unwrap();
        symlink(outside.join("keep"), workspace.join("linked-file")).unwrap();
        // A link back to the Workspace must not make the walk recurse.
        symlink(&workspace, workspace.join("nested/back")).unwrap();

        cleanup(&workspace).unwrap();

        assert!(workspace.is_dir());
        assert_eq!(fs::read_dir(&workspace).unwrap().count(), 0);
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"outside");
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_removes_read_only_directories_without_chmodding_symlink_targets() {
        let fixture = tempfile::tempdir().unwrap();
        let workspace = fixture.path().join("workspace");
        let locked_parent = workspace.join("locked");
        let locked_child = locked_parent.join("nested");
        let outside = fixture.path().join("outside-locked");
        fs::create_dir_all(&locked_child).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(locked_child.join("file"), b"stuck").unwrap();
        fs::write(outside.join("keep"), b"outside").unwrap();
        symlink(&outside, workspace.join("linked-outside")).unwrap();

        fs::set_permissions(&locked_child, fs::Permissions::from_mode(0o500)).unwrap();
        fs::set_permissions(&locked_parent, fs::Permissions::from_mode(0o500)).unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o500)).unwrap();

        let result = cleanup(&workspace);
        let outside_mode = fs::metadata(&outside).unwrap().permissions().mode() & 0o777;
        // Restore write permission before `fixture` drops so the temp directory cleans up.
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o700)).unwrap();

        result.unwrap();
        assert!(workspace.is_dir());
        assert_eq!(fs::read_dir(&workspace).unwrap().count(), 0);
        assert_eq!(outside_mode, 0o500);
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"outside");
    }

    #[test]
    fn a_worker_cleanup_does_not_try_to_reown_the_volume() {
        let fixture = tempfile::tempdir().unwrap();
        restore_workspace_owner(fixture.path(), false).unwrap();
        assert_eq!(
            std::os::unix::fs::MetadataExt::uid(&fs::metadata(fixture.path()).unwrap()),
            std::os::unix::fs::MetadataExt::uid(
                &fs::metadata(std::env::current_exe().unwrap()).unwrap()
            )
        );
    }
}
