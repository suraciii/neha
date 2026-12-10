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

pub(super) fn short_path(path: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

    let mut wide = path.as_os_str().encode_wide().collect::<Vec<_>>();
    wide.push(0);
    let mut buffer = vec![0_u16; 32_768];
    // SAFETY: the input is terminated and the output buffer has the recorded capacity.
    let length =
        unsafe { GetShortPathNameW(wide.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) };
    assert!(length > 0 && length as usize <= buffer.len());
    let short = std::path::PathBuf::from(String::from_utf16(&buffer[..length as usize]).unwrap());
    if short
        .to_string_lossy()
        .eq_ignore_ascii_case(&path.to_string_lossy())
    {
        None
    } else {
        Some(short)
    }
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
async fn windows_file_tools_write_in_grants_and_cwd() {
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
    assert_eq!(std::fs::read_to_string(&grant_file).unwrap(), "file-tool");
    assert_eq!(std::fs::read_to_string(&cwd_file).unwrap(), "file-tool");

    let write = runtime.execute(Action::WriteFile {
        path: outside_file.to_string_lossy().into_owned(),
        content: "outside".to_owned(),
    });
    assert_eq!(write.await.status, ActionStatus::Failed);
    assert!(!outside_file.exists());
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
async fn a_windows_denied_verbatim_path_is_compared_in_dos_form() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join("denied.txt");
    std::fs::write(&file, "denied").unwrap();
    let verbatim = std::fs::canonicalize(&file).unwrap();
    assert!(verbatim.to_string_lossy().starts_with("\\\\?\\"));
    let runtime = LocalRuntime::machine_with_hidden(workspace.path(), Vec::new())
        .unwrap()
        .with_denied(vec![verbatim]);
    let read = runtime.execute(Action::ReadFile {
        path: file.to_string_lossy().into_owned(),
    });
    assert_eq!(read.await.status, ActionStatus::Failed);
}

#[tokio::test]
async fn a_windows_denied_short_name_is_refused_before_a_write() {
    let workspace = tempfile::tempdir().unwrap();
    let grant = tempfile::tempdir().unwrap();
    let hidden = grant.path().join("hidden-configuration");
    std::fs::create_dir(&hidden).unwrap();
    let file = hidden.join("secret.txt");
    std::fs::write(&file, "secret").unwrap();
    let Some(short) = short_path(&hidden) else {
        return;
    };
    let alias = short.join("secret.txt");
    let runtime = LocalRuntime::machine_with_hidden(workspace.path(), Vec::new())
        .unwrap()
        .with_denied(vec![hidden])
        .with_machine_access(false, &[grant.path().to_string_lossy().into_owned()], None)
        .unwrap();
    let write = runtime.execute(Action::WriteFile {
        path: alias.to_string_lossy().into_owned(),
        content: "changed".to_owned(),
    });
    assert_eq!(write.await.status, ActionStatus::Failed);
    assert_eq!(std::fs::read_to_string(file).unwrap(), "secret");
}

#[tokio::test]
async fn a_windows_denied_short_name_creates_nothing_below_it() {
    let workspace = tempfile::tempdir().unwrap();
    let grant = tempfile::tempdir().unwrap();
    let denied = grant.path().join("denied-configuration");
    std::fs::create_dir(&denied).unwrap();
    let Some(alias) = short_path(&denied) else {
        return;
    };
    let target = alias.join("missing").join("file.txt");
    let runtime = LocalRuntime::machine_with_hidden(workspace.path(), Vec::new())
        .unwrap()
        .with_denied(vec![denied.clone()])
        .with_machine_access(false, &[grant.path().to_string_lossy().into_owned()], None)
        .unwrap();
    let write = runtime.execute(Action::WriteFile {
        path: target.to_string_lossy().into_owned(),
        content: "changed".to_owned(),
    });
    assert_eq!(write.await.status, ActionStatus::Failed);
    assert!(!denied.join("missing").exists());
    assert_eq!(std::fs::read_dir(denied).unwrap().count(), 0);
}

#[tokio::test]
async fn a_windows_machine_creates_nested_files_under_a_grant() {
    let workspace = tempfile::tempdir().unwrap();
    let grant = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::machine_with_hidden(workspace.path(), Vec::new())
        .unwrap()
        .with_machine_access(false, &[grant.path().to_string_lossy().into_owned()], None)
        .unwrap();
    let target = grant
        .path()
        .join("allowed-one")
        .join("allowed-two")
        .join("file.txt");
    let write = runtime.execute(Action::WriteFile {
        path: target.to_string_lossy().into_owned(),
        content: "created".to_owned(),
    });
    let write = write.await;
    assert_eq!(write.status, ActionStatus::Succeeded, "{write:?}");
    assert_eq!(std::fs::read_to_string(target).unwrap(), "created");
}

#[tokio::test]
async fn a_windows_failed_target_rolls_back_every_created_ancestor() {
    let workspace = tempfile::tempdir().unwrap();
    let grant = tempfile::tempdir().unwrap();
    let allowed = grant.path().join("allowed-one").join("allowed-two");
    let target = allowed.join("file<name.txt");
    let runtime = LocalRuntime::machine_with_hidden(workspace.path(), Vec::new())
        .unwrap()
        .with_machine_access(false, &[grant.path().to_string_lossy().into_owned()], None)
        .unwrap();
    let write = runtime.execute(Action::WriteFile {
        path: target.to_string_lossy().into_owned(),
        content: "changed".to_owned(),
    });
    assert_eq!(write.await.status, ActionStatus::Failed);
    assert!(!grant.path().join("allowed-one").exists());
    assert_eq!(std::fs::read_dir(grant.path()).unwrap().count(), 0);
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

#[tokio::test]
async fn a_windows_granted_bot_reads_its_folder_but_not_the_user_profile() {
    let directory = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(directory.path()).unwrap();
    // `canonicalize` returns the verbatim `\\?\` form; the file tools and the
    // Space speak DOS paths.
    let base_text = base.to_string_lossy();
    let base = std::path::PathBuf::from(
        base_text
            .strip_prefix(r"\\?\")
            .unwrap_or(base_text.as_ref()),
    );
    let home = base.join("home");
    let bot = home.join("Neha").join("bot");
    let config = base.join("config");
    std::fs::create_dir_all(&bot).unwrap();
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(bot.join("own.txt"), "own file").unwrap();
    std::fs::write(home.join("notes.txt"), "home notes").unwrap();
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".ssh").join("id_ed25519"), "private key").unwrap();

    let runtime = LocalRuntime::machine_with_hidden(&bot, vec![config])
        .unwrap()
        .with_read_isolation(neha_computer::ReadIsolation::for_home(&home));

    let own = runtime
        .execute(Action::ReadFile {
            path: bot.join("own.txt").to_string_lossy().into_owned(),
        })
        .await;
    assert_eq!(own.status, ActionStatus::Succeeded, "{own:?}");
    assert!(own.output.text.contains("own file"), "{own:?}");

    let home_file = runtime
        .execute(Action::ReadFile {
            path: home.join("notes.txt").to_string_lossy().into_owned(),
        })
        .await;
    assert_eq!(home_file.status, ActionStatus::Failed, "{home_file:?}");
    assert!(
        home_file
            .output
            .text
            .contains("outside the Bot's workspace"),
        "{home_file:?}"
    );

    let secret = runtime
        .execute(Action::ReadFile {
            path: home
                .join(".ssh")
                .join("id_ed25519")
                .to_string_lossy()
                .into_owned(),
        })
        .await;
    assert_eq!(secret.status, ActionStatus::Failed, "{secret:?}");
    assert!(!secret.output.text.contains("private key"), "{secret:?}");
}
