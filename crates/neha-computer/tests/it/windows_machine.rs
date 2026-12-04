//! Windows machine-mode file and shell access through the public runtime.

use neha_computer::local::test_support::LocalRuntime;
use neha_computer::{Action, ActionStatus, ComputerRuntime};

fn ps_quote(path: &std::path::Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "''"))
}

fn create_junction(link: &std::path::Path, target: &std::path::Path) {
    let status = std::process::Command::new("cmd.exe")
        .args([
            std::ffi::OsStr::new("/d"),
            std::ffi::OsStr::new("/c"),
            std::ffi::OsStr::new("mklink"),
            std::ffi::OsStr::new("/J"),
            link.as_os_str(),
            target.as_os_str(),
        ])
        .status()
        .unwrap();
    assert!(status.success(), "the test junction was not created");
    assert!(link.exists(), "the test junction does not exist");
}

#[tokio::test]
async fn a_windows_machine_reads_and_lists_the_whole_machine() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join("outside.txt");
    std::fs::write(&file, "outside-read").unwrap();
    let runtime = LocalRuntime::machine_with_hidden(workspace.path(), Vec::new()).unwrap();

    let read = runtime.execute(Action::ReadFile {
        path: file.to_string_lossy().into_owned(),
    });
    let read = read.await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert!(read.output.text.contains("outside-read"), "{read:?}");

    let list = runtime
        .execute(Action::ListFiles {
            path: outside.path().to_string_lossy().into_owned(),
        })
        .await;
    assert_eq!(list.status, ActionStatus::Succeeded, "{list:?}");
    assert!(list.output.text.contains("outside.txt"), "{list:?}");
}

#[tokio::test]
async fn windows_grants_and_cwd_are_writable_but_the_outside_is_not() {
    let workspace = tempfile::tempdir().unwrap();
    let grant = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let grant_file = grant.path().join("grant.txt");
    let cwd_file = cwd.path().join("cwd.txt");
    let outside_file = outside.path().join("outside.txt");
    let base = LocalRuntime::machine_with_hidden(workspace.path(), Vec::new()).unwrap();
    let runtime = base
        .with_machine_access(
            false,
            &[grant.path().to_string_lossy().into_owned()],
            Some(&cwd.path().to_string_lossy()),
        )
        .unwrap();

    for path in [&grant_file, &cwd_file] {
        let write = runtime.execute(Action::WriteFile {
            path: path.to_string_lossy().into_owned(),
            content: "file-tool".to_owned(),
        });
        assert_eq!(write.await.status, ActionStatus::Succeeded, "{path:?}");
    }
    let shell = runtime
        .execute(Action::Shell {
            command: format!(
                "[IO.File]::WriteAllText({}, 'shell-grant'); [IO.File]::WriteAllText({}, 'shell-cwd')",
                ps_quote(&grant_file),
                ps_quote(&cwd_file),
            ),
        })
        .await;
    assert_eq!(shell.status, ActionStatus::Succeeded, "{shell:?}");
    assert_eq!(std::fs::read_to_string(&grant_file).unwrap(), "shell-grant");
    assert_eq!(std::fs::read_to_string(&cwd_file).unwrap(), "shell-cwd");

    let write = runtime.execute(Action::WriteFile {
        path: outside_file.to_string_lossy().into_owned(),
        content: "outside".to_owned(),
    });
    assert_eq!(write.await.status, ActionStatus::Failed);
    let shell = runtime
        .execute(Action::Shell {
            command: format!(
                "try {{ [IO.File]::WriteAllText({}, 'outside') }} catch {{ Write-Output 'denied' }}",
                ps_quote(&outside_file),
            ),
        })
        .await;
    assert!(!outside_file.exists(), "{shell:?}");
}

#[tokio::test]
async fn windows_hidden_and_denied_paths_use_case_insensitive_component_boundaries() {
    let workspace = tempfile::tempdir().unwrap();
    let parent = tempfile::tempdir().unwrap();
    let hidden = parent.path().join("Config");
    let sibling = parent.path().join("ConfigOther");
    std::fs::create_dir(&hidden).unwrap();
    std::fs::create_dir(&sibling).unwrap();
    let marker = hidden.join("credential.txt");
    let sibling_file = sibling.join("public.txt");
    std::fs::write(&marker, "secret-value").unwrap();
    std::fs::write(&sibling_file, "public-value").unwrap();
    let runtime = LocalRuntime::machine_with_hidden(workspace.path(), vec![hidden.clone()])
        .unwrap()
        .with_denied(vec![marker.clone()]);

    let lower = marker.to_string_lossy().to_lowercase();
    let read = runtime.execute(Action::ReadFile { path: lower });
    assert_eq!(read.await.status, ActionStatus::Failed);
    let write = runtime.execute(Action::WriteFile {
        path: marker.to_string_lossy().into_owned(),
        content: "changed".to_owned(),
    });
    assert_eq!(write.await.status, ActionStatus::Failed);
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "secret-value");

    let read = runtime.execute(Action::ReadFile {
        path: sibling_file.to_string_lossy().into_owned(),
    });
    let read = read.await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert!(read.output.text.contains("public-value"), "{read:?}");
}

#[tokio::test]
async fn windows_full_access_reads_writes_and_shells_outside_the_bot_folder() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("outside.txt");
    std::fs::write(&outside_file, "before").unwrap();
    let root = LocalRuntime::open_workspace(workspace.path()).unwrap();
    let runtime = LocalRuntime::full_access(&root, "bot").unwrap();

    let read = runtime.execute(Action::ReadFile {
        path: outside_file.to_string_lossy().into_owned(),
    });
    let read = read.await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert!(read.output.text.contains("before"), "{read:?}");
    let write = runtime.execute(Action::WriteFile {
        path: outside_file.to_string_lossy().into_owned(),
        content: "after".to_owned(),
    });
    assert_eq!(write.await.status, ActionStatus::Succeeded);
    let shell = runtime
        .execute(Action::Shell {
            command: format!(
                "[IO.File]::WriteAllText({}, 'shell')",
                ps_quote(&outside_file),
            ),
        })
        .await;
    assert_eq!(shell.status, ActionStatus::Succeeded, "{shell:?}");
    assert_eq!(std::fs::read_to_string(outside_file).unwrap(), "shell");
}

#[tokio::test]
async fn removing_a_windows_grant_revokes_its_shell_write_access() {
    let workspace = tempfile::tempdir().unwrap();
    let grant = tempfile::tempdir().unwrap();
    let first_file = grant.path().join("first.txt");
    let second_file = grant.path().join("second.txt");
    let base = LocalRuntime::machine_with_hidden(workspace.path(), Vec::new()).unwrap();
    let granted = base
        .with_machine_access(false, &[grant.path().to_string_lossy().into_owned()], None)
        .unwrap();
    let first = granted
        .execute(Action::Shell {
            command: format!(
                "[IO.File]::WriteAllText({}, 'first')",
                ps_quote(&first_file)
            ),
        })
        .await;
    assert_eq!(first.status, ActionStatus::Succeeded, "{first:?}");
    drop(granted);

    let revoked = base.with_machine_access(false, &[], None).unwrap();
    let second = revoked
        .execute(Action::Shell {
            command: format!(
                "try {{ [IO.File]::WriteAllText({}, 'second') }} catch {{ Write-Output 'denied' }}",
                ps_quote(&second_file),
            ),
        })
        .await;
    assert!(!second_file.exists(), "{second:?}");
}

#[tokio::test]
async fn a_windows_grant_hard_link_is_not_written_through() {
    let workspace = tempfile::tempdir().unwrap();
    let grant = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("outside.txt");
    let link = grant.path().join("linked.txt");
    std::fs::write(&outside_file, "outside").unwrap();
    std::fs::hard_link(&outside_file, &link).unwrap();
    let base = LocalRuntime::machine_with_hidden(workspace.path(), Vec::new()).unwrap();
    let runtime = base
        .with_machine_access(false, &[grant.path().to_string_lossy().into_owned()], None)
        .unwrap();
    let write = runtime.execute(Action::WriteFile {
        path: link.to_string_lossy().into_owned(),
        content: "changed".to_owned(),
    });
    assert_eq!(write.await.status, ActionStatus::Failed);
    assert_eq!(std::fs::read_to_string(outside_file).unwrap(), "outside");
}

#[tokio::test]
async fn a_windows_machine_path_does_not_cross_an_ancestor_junction() {
    let workspace = tempfile::tempdir().unwrap();
    let real = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::machine_with_hidden(workspace.path(), Vec::new()).unwrap();
    let junction = workspace.path().join("linked");
    create_junction(&junction, real.path());
    let real_file = real.path().join("outside.txt");
    std::fs::write(&real_file, "outside").unwrap();

    let read = runtime.execute(Action::ReadFile {
        path: junction.join("outside.txt").to_string_lossy().into_owned(),
    });
    assert_eq!(read.await.status, ActionStatus::Failed);
    let write = runtime.execute(Action::WriteFile {
        path: junction.join("new.txt").to_string_lossy().into_owned(),
        content: "new".to_owned(),
    });
    assert_eq!(write.await.status, ActionStatus::Failed);
    assert!(!real.path().join("new.txt").exists());
    assert_eq!(std::fs::read_to_string(real_file).unwrap(), "outside");
}
