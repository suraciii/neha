//! Windows native file and shell access through the public runtime.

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

#[allow(unsafe_code)]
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
        offset: None,
        limit: None,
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
    let read = runtime.execute(Action::ReadFile {
        path: lower,
        offset: None,
        limit: None,
    });
    assert_eq!(read.await.status, ActionStatus::Failed);
    let write = runtime.execute(Action::WriteFile {
        path: marker.to_string_lossy().into_owned(),
        content: "changed".to_owned(),
    });
    assert_eq!(write.await.status, ActionStatus::Failed);
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "secret-value");

    let read = runtime.execute(Action::ReadFile {
        path: sibling_file.to_string_lossy().into_owned(),
        offset: None,
        limit: None,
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
        offset: None,
        limit: None,
    });
    assert_eq!(read.await.status, ActionStatus::Failed);
}

#[tokio::test]
async fn a_windows_denied_short_name_is_refused_before_a_write() {
    let workspace = tempfile::tempdir().unwrap();
    let bot = workspace.path().join("bot");
    std::fs::create_dir(&bot).unwrap();
    let hidden = workspace.path().join("hidden-configuration");
    std::fs::create_dir(&hidden).unwrap();
    let file = hidden.join("secret.txt");
    std::fs::write(&file, "secret").unwrap();
    let Some(short) = short_path(&hidden) else {
        return;
    };
    let alias = short.join("secret.txt");
    let runtime = LocalRuntime::machine_with_hidden(&bot, Vec::new())
        .unwrap()
        .with_denied(vec![hidden]);
    let write = runtime.execute(Action::WriteFile {
        path: alias.to_string_lossy().into_owned(),
        content: "changed".to_owned(),
    });
    assert_eq!(write.await.status, ActionStatus::Failed);
    assert_eq!(std::fs::read_to_string(file).unwrap(), "secret");
}

#[tokio::test]
async fn a_windows_hidden_short_name_refuses_a_read_with_a_missing_tail() {
    let workspace = tempfile::tempdir().unwrap();
    let bot = workspace.path().join("bot");
    std::fs::create_dir(&bot).unwrap();
    let hidden = workspace.path().join("hidden-configuration");
    std::fs::create_dir(&hidden).unwrap();
    let secret = hidden.join("secret.txt");
    std::fs::write(&secret, "hidden-secret").unwrap();
    let Some(alias) = short_path(&hidden) else {
        return;
    };
    let runtime = LocalRuntime::machine_with_hidden(&bot, vec![hidden.clone()]).unwrap();

    // Both an existing file and a missing final component spell the hidden
    // root through its short name. The deepest existing ancestor must be
    // resolved before the open, so neither turns into NotFound and the
    // secret never reaches the refusal.
    for path in [alias.join("secret.txt"), alias.join("missing.db")] {
        let read = runtime
            .execute(Action::ReadFile {
                path: path.to_string_lossy().into_owned(),
                offset: None,
                limit: None,
            })
            .await;
        assert_eq!(read.status, ActionStatus::Failed, "{read:?}");
        assert!(
            read.output
                .text
                .contains("the path is hidden from this Computer"),
            "{}",
            read.output.text
        );
        assert!(!read.output.text.contains("hidden-secret"));
    }
    let error = runtime
        .read_bytes(&alias.join("missing.db").to_string_lossy())
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("the path is hidden from this Computer"),
        "{error}"
    );
}

#[tokio::test]
async fn a_windows_denied_short_name_creates_nothing_below_it() {
    let workspace = tempfile::tempdir().unwrap();
    let bot = workspace.path().join("bot");
    std::fs::create_dir(&bot).unwrap();
    let denied = workspace.path().join("denied-configuration");
    std::fs::create_dir(&denied).unwrap();
    let Some(alias) = short_path(&denied) else {
        return;
    };
    let target = alias.join("missing").join("file.txt");
    let runtime = LocalRuntime::machine_with_hidden(&bot, Vec::new())
        .unwrap()
        .with_denied(vec![denied.clone()]);
    let write = runtime.execute(Action::WriteFile {
        path: target.to_string_lossy().into_owned(),
        content: "changed".to_owned(),
    });
    assert_eq!(write.await.status, ActionStatus::Failed);
    assert!(!denied.join("missing").exists());
    assert_eq!(std::fs::read_dir(denied).unwrap().count(), 0);
}

#[tokio::test]
async fn windows_local_reads_writes_and_shells_outside_the_bot_folder() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("outside.txt");
    std::fs::write(&outside_file, "before").unwrap();
    let runtime = LocalRuntime::machine(workspace.path().join("bot")).unwrap();

    let read = runtime.execute(Action::ReadFile {
        path: outside_file.to_string_lossy().into_owned(),
        offset: None,
        limit: None,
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
async fn a_windows_machine_path_follows_an_ancestor_junction() {
    let workspace = tempfile::tempdir().unwrap();
    let real = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::machine(workspace.path().join("bot")).unwrap();
    let junction = workspace.path().join("linked");
    create_junction(&junction, real.path());
    let real_file = real.path().join("outside.txt");
    std::fs::write(&real_file, "outside").unwrap();

    let read = runtime.execute(Action::ReadFile {
        path: junction.join("outside.txt").to_string_lossy().into_owned(),
        offset: None,
        limit: None,
    });
    let read = read.await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert!(read.output.text.contains("outside"), "{read:?}");
    let write = runtime.execute(Action::WriteFile {
        path: junction.join("new.txt").to_string_lossy().into_owned(),
        content: "new".to_owned(),
    });
    assert_eq!(write.await.status, ActionStatus::Succeeded);
    assert_eq!(
        std::fs::read_to_string(real.path().join("new.txt")).unwrap(),
        "new"
    );
}

/// OneDrive and Dev Drive users can put a Workspace below a junction or other
/// reparse-point ancestor. The final Workspace directory itself must still be
/// an ordinary directory.
#[test]
fn a_workspace_below_a_junction_ancestor_opens() {
    let directory = tempfile::tempdir().unwrap();
    let real = directory.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let junction = directory.path().join("junction");
    create_junction(&junction, &real);

    let workspace = junction.join("workspace");
    let root = LocalRuntime::open_workspace(&workspace)
        .expect("a Workspace below a junction ancestor opens");
    assert!(workspace.is_dir());
    drop(root);

    let final_junction = directory.path().join("workspace-link");
    create_junction(&final_junction, &workspace);
    assert!(
        LocalRuntime::open_workspace(&final_junction).is_err(),
        "a Workspace root that is itself a junction is not followed"
    );
}

#[tokio::test]
async fn a_dangling_junction_refuses_a_machine_write() {
    let workspace = tempfile::tempdir().unwrap();
    let parent = tempfile::tempdir().unwrap();
    let real = parent.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let junction = parent.path().join("linked");
    create_junction(&junction, &real);
    std::fs::remove_dir(&real).unwrap();
    assert!(
        !junction.exists(),
        "the junction must point at a missing target"
    );

    let runtime = LocalRuntime::machine(workspace.path().join("bot")).unwrap();
    let target = junction.join("created.txt");
    let write = runtime
        .execute(Action::WriteFile {
            path: target.to_string_lossy().into_owned(),
            content: "no".to_owned(),
        })
        .await;
    assert_eq!(write.status, ActionStatus::Failed, "{write:?}");
    assert!(
        write.output.text.contains("points nowhere"),
        "a dangling junction is refused as a link: {}",
        write.output.text
    );
    assert!(
        !real.join("created.txt").exists(),
        "no target is created through the dangling junction"
    );
    assert!(
        !target.exists(),
        "the link path must not become an ordinary file"
    );
}

#[tokio::test]
async fn a_windows_machine_creates_a_nested_file() {
    let workspace = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::machine(workspace.path().join("bot")).unwrap();
    let target = workspace
        .path()
        .join("one")
        .join("two")
        .join("three")
        .join("file.txt");
    let write = runtime.execute(Action::WriteFile {
        path: target.to_string_lossy().into_owned(),
        content: "created".to_owned(),
    });
    let write = write.await;
    assert_eq!(write.status, ActionStatus::Succeeded, "{write:?}");
    assert_eq!(std::fs::read_to_string(target).unwrap(), "created");
}
