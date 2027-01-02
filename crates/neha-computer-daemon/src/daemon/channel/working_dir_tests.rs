#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Mutex;

use neha::id::Id;

use crate::daemon::test_support::{config, empty_runtimes, execute_frame};
use crate::{ActionStatus, DeviceFrame, HostFrame};
use neha_computer::channel::{AccessFrame, WireAction};

#[cfg(unix)]
struct RestorePermissions(PathBuf);

#[cfg(unix)]
impl Drop for RestorePermissions {
    fn drop(&mut self) {
        let _ =
            std::fs::set_permissions(&self.0, std::os::unix::fs::PermissionsExt::from_mode(0o755));
    }
}

/// Creates a configured directory under an unreadable parent. Returns the
/// directory's path, a guard that restores the parent, and whether the
/// running user can actually observe the permission denial.
#[cfg(unix)]
fn locked_folder(temp: &tempfile::TempDir) -> (String, RestorePermissions, bool) {
    use std::os::unix::fs::PermissionsExt;

    let parent = temp.path().join("locked");
    let child = parent.join("project");
    std::fs::create_dir_all(&child).unwrap();
    let restore = RestorePermissions(parent.clone());
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000)).unwrap();
    let inaccessible = std::fs::metadata(&child).is_err();
    (child.to_string_lossy().into_owned(), restore, inaccessible)
}

fn read_marker(bot: &str, working_dir: Option<String>, fallback: bool) -> HostFrame {
    HostFrame::Action {
        id: 1,
        bot: bot.to_owned(),
        bot_folder: None,
        ensure_shared: false,
        action: WireAction::ReadFile {
            path: "marker.txt".to_owned(),
            offset: None,
            limit: None,
        },
        working_dir,
        working_dir_fallback: fallback,
        access: AccessFrame::default(),
        env: Vec::new(),
        secret_files: Vec::new(),
        traceparent: None,
        screen_generation: None,

        workspace: None,
    }
}

fn workspace(temp: &tempfile::TempDir, bot: &str) -> std::path::PathBuf {
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(workspace.join(bot)).unwrap();
    workspace
}

fn read_frame(bot: &str, working_dir: Option<String>, fallback: bool) -> HostFrame {
    HostFrame::Read {
        id: 1,
        bot: bot.to_owned(),
        bot_folder: None,
        path: "marker.txt".to_owned(),
        working_dir,
        working_dir_fallback: fallback,
        access: AccessFrame::default(),

        workspace: None,
    }
}

fn write_frame(
    bot: &str,
    working_dir: Option<String>,
    fallback: bool,
    path: &str,
    content: &str,
) -> HostFrame {
    use base64::Engine as _;
    HostFrame::Write {
        id: 1,
        bot: bot.to_owned(),
        bot_folder: None,
        path: path.to_owned(),
        bytes: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(content),
        working_dir,
        working_dir_fallback: fallback,
        access: AccessFrame::default(),

        workspace: None,
    }
}

#[tokio::test]
async fn a_missing_configured_folder_falls_back_to_the_bot_folder_with_a_note() {
    let temp = tempfile::tempdir().unwrap();
    let bot = Id::new().to_string();
    let workspace = workspace(&temp, &bot);
    std::fs::write(workspace.join(&bot).join("marker.txt"), "bot-marker").unwrap();
    let missing = temp.path().join("missing");
    let missing_text = missing.to_string_lossy().into_owned();
    let config = config(workspace);
    let runtimes = empty_runtimes();
    let current = Mutex::new(None);

    let answer = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        read_marker(&bot, Some(missing_text.clone()), true),
    )
    .await;
    let DeviceFrame::Result { status, output, .. } = answer else {
        panic!("the configured folder fell back: {answer:?}");
    };
    assert_eq!(status, ActionStatus::Succeeded);
    let expected = format!(
        "note: configured working folder \"{missing_text}\" was not found; using Bot workspace\n"
    );
    assert!(
        output.text.starts_with(&expected),
        "the note leads the output: {:?}",
        output.text
    );
    assert!(
        output.text.contains("bot-marker"),
        "the action ran in the Bot's folder: {:?}",
        output.text
    );
}

#[tokio::test]
async fn an_explicit_missing_folder_still_fails() {
    let temp = tempfile::tempdir().unwrap();
    let bot = Id::new().to_string();
    let workspace = workspace(&temp, &bot);
    let missing = temp.path().join("missing");
    let config = config(workspace);
    let runtimes = empty_runtimes();
    let current = Mutex::new(None);

    let answer = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        read_marker(&bot, Some(missing.to_string_lossy().into_owned()), false),
    )
    .await;
    assert!(
        matches!(answer, DeviceFrame::Failed { .. }),
        "an explicit missing folder is not silently replaced: {answer:?}"
    );
}

#[tokio::test]
async fn a_present_configured_folder_runs_there_without_a_note() {
    let temp = tempfile::tempdir().unwrap();
    let bot = Id::new().to_string();
    let workspace = workspace(&temp, &bot);
    let project = temp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("marker.txt"), "configured-marker").unwrap();
    let config = config(workspace);
    let runtimes = empty_runtimes();
    let current = Mutex::new(None);

    let answer = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        read_marker(&bot, Some(project.to_string_lossy().into_owned()), true),
    )
    .await;
    let DeviceFrame::Result { status, output, .. } = answer else {
        panic!("the configured folder is served: {answer:?}");
    };
    assert_eq!(status, ActionStatus::Succeeded);
    assert!(
        !output.text.starts_with("note:"),
        "no fallback note when the folder exists: {:?}",
        output.text
    );
    assert!(
        output.text.contains("configured-marker"),
        "{:?}",
        output.text
    );
}

#[tokio::test]
async fn a_file_configured_folder_falls_back_for_an_action() {
    let temp = tempfile::tempdir().unwrap();
    let bot = Id::new().to_string();
    let workspace = workspace(&temp, &bot);
    std::fs::write(workspace.join(&bot).join("marker.txt"), "bot-marker").unwrap();
    let file = temp.path().join("blocked");
    std::fs::write(&file, "not a folder").unwrap();
    let file_text = file.to_string_lossy().into_owned();
    let config = config(workspace);
    let runtimes = empty_runtimes();
    let current = Mutex::new(None);

    let answer = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        read_marker(&bot, Some(file_text.clone()), true),
    )
    .await;
    let DeviceFrame::Result { status, output, .. } = answer else {
        panic!("a non-folder configured path falls back: {answer:?}");
    };
    assert_eq!(status, ActionStatus::Succeeded);
    let expected = format!(
        "note: configured working folder \"{file_text}\" was not found; using Bot workspace\n"
    );
    assert!(output.text.starts_with(&expected), "{:?}", output.text);
    assert!(output.text.contains("bot-marker"), "{:?}", output.text);
}

#[cfg(unix)]
#[tokio::test]
async fn a_permission_denied_configured_folder_fails_an_action() {
    let temp = tempfile::tempdir().unwrap();
    let bot = Id::new().to_string();
    let workspace = workspace(&temp, &bot);
    std::fs::write(workspace.join(&bot).join("marker.txt"), "bot-marker").unwrap();
    let (configured, restore, inaccessible) = locked_folder(&temp);
    if !inaccessible {
        return;
    }
    let config = config(workspace);
    let runtimes = empty_runtimes();
    let current = Mutex::new(None);

    let answer = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        read_marker(&bot, Some(configured), true),
    )
    .await;
    drop(restore);
    assert!(
        matches!(answer, DeviceFrame::Failed { ref message, .. } if message.contains("Permission denied")),
        "the real permission error is reported instead of falling back: {answer:?}"
    );
}

#[tokio::test]
async fn a_read_falls_back_only_for_a_configured_missing_folder() {
    use base64::Engine as _;

    let temp = tempfile::tempdir().unwrap();
    let bot = Id::new().to_string();
    let workspace = workspace(&temp, &bot);
    std::fs::write(workspace.join(&bot).join("marker.txt"), "bot-marker").unwrap();
    let missing = temp.path().join("missing").to_string_lossy().into_owned();
    let config = config(workspace);
    let runtimes = empty_runtimes();
    let current = Mutex::new(None);

    let answer = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        read_frame(&bot, Some(missing.clone()), true),
    )
    .await;
    let DeviceFrame::Bytes { bytes, .. } = answer else {
        panic!("a configured missing folder falls back to the Bot's folder: {answer:?}");
    };
    assert_eq!(
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(bytes)
            .unwrap(),
        b"bot-marker"
    );

    let answer = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        read_frame(&bot, Some(missing), false),
    )
    .await;
    assert!(
        matches!(answer, DeviceFrame::Failed { .. }),
        "an explicit missing folder stays refused: {answer:?}"
    );
}

#[tokio::test]
async fn a_read_falls_back_for_a_non_folder_but_keeps_permission_errors() {
    use base64::Engine as _;

    let temp = tempfile::tempdir().unwrap();
    let bot = Id::new().to_string();
    let workspace = workspace(&temp, &bot);
    std::fs::write(workspace.join(&bot).join("marker.txt"), "bot-marker").unwrap();
    let file = temp.path().join("blocked");
    std::fs::write(&file, "not a folder").unwrap();
    let file_text = file.to_string_lossy().into_owned();
    let config = config(workspace);
    let runtimes = empty_runtimes();
    let current = Mutex::new(None);

    let answer = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        read_frame(&bot, Some(file_text.clone()), true),
    )
    .await;
    let DeviceFrame::Bytes { bytes, .. } = answer else {
        panic!("a non-folder configured path falls back: {answer:?}");
    };
    assert_eq!(
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(bytes)
            .unwrap(),
        b"bot-marker"
    );

    // An explicit file path is not replaced.
    let answer = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        read_frame(&bot, Some(file_text), false),
    )
    .await;
    assert!(
        matches!(answer, DeviceFrame::Failed { .. }),
        "an explicit non-folder stays refused: {answer:?}"
    );

    #[cfg(unix)]
    {
        let (configured, restore, inaccessible) = locked_folder(&temp);
        if inaccessible {
            let answer = execute_frame(
                &config,
                &[],
                &[],
                &runtimes,
                &current,
                read_frame(&bot, Some(configured), true),
            )
            .await;
            drop(restore);
            assert!(
                matches!(answer, DeviceFrame::Failed { ref message, .. } if message.contains("Permission denied")),
                "the permission error is preserved: {answer:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_write_falls_back_only_for_a_configured_missing_folder() {
    let temp = tempfile::tempdir().unwrap();
    let bot = Id::new().to_string();
    let workspace = workspace(&temp, &bot);
    let missing = temp.path().join("missing").to_string_lossy().into_owned();
    let config = config(workspace.clone());
    let runtimes = empty_runtimes();
    let current = Mutex::new(None);

    let answer = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        write_frame(&bot, Some(missing.clone()), true, "written.txt", "hello"),
    )
    .await;
    let DeviceFrame::Result { status, output, .. } = &answer else {
        panic!("a configured missing folder falls back to the Bot's folder: {answer:?}");
    };
    assert_eq!(*status, ActionStatus::Succeeded);
    let expected_note = format!(
        "note: configured working folder \"{missing}\" was not found; using Bot workspace\n"
    );
    assert!(
        output.text.starts_with(&expected_note),
        "the receipt carries the fallback note: {:?}",
        output.text
    );
    assert!(
        output.text.contains("wrote 5 bytes to written.txt"),
        "the receipt keeps the written path: {:?}",
        output.text
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join(&bot).join("written.txt")).unwrap(),
        "hello"
    );

    let answer = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        write_frame(&bot, Some(missing), false, "refused.txt", "no"),
    )
    .await;
    assert!(
        matches!(answer, DeviceFrame::Failed { .. }),
        "an explicit missing folder stays refused: {answer:?}"
    );
    assert!(!workspace.join(&bot).join("refused.txt").exists());
}

#[tokio::test]
async fn a_write_falls_back_for_a_non_folder_but_keeps_permission_errors() {
    let temp = tempfile::tempdir().unwrap();
    let bot = Id::new().to_string();
    let workspace = workspace(&temp, &bot);
    let file = temp.path().join("blocked");
    std::fs::write(&file, "not a folder").unwrap();
    let file_text = file.to_string_lossy().into_owned();
    let config = config(workspace.clone());
    let runtimes = empty_runtimes();
    let current = Mutex::new(None);

    let answer = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        write_frame(&bot, Some(file_text.clone()), true, "written.txt", "hello"),
    )
    .await;
    assert!(
        matches!(
            answer,
            DeviceFrame::Result {
                status: ActionStatus::Succeeded,
                ..
            }
        ),
        "a non-folder configured path falls back: {answer:?}"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join(&bot).join("written.txt")).unwrap(),
        "hello"
    );

    let answer = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        write_frame(&bot, Some(file_text), false, "refused.txt", "no"),
    )
    .await;
    assert!(
        matches!(answer, DeviceFrame::Failed { .. }),
        "an explicit non-folder stays refused: {answer:?}"
    );
    assert!(!workspace.join(&bot).join("refused.txt").exists());

    #[cfg(unix)]
    {
        let (configured, restore, inaccessible) = locked_folder(&temp);
        if inaccessible {
            let answer = execute_frame(
                &config,
                &[],
                &[],
                &runtimes,
                &current,
                write_frame(&bot, Some(configured), true, "permission-refused.txt", "no"),
            )
            .await;
            drop(restore);
            assert!(
                matches!(answer, DeviceFrame::Failed { ref message, .. } if message.contains("Permission denied")),
                "the permission error is preserved: {answer:?}"
            );
            assert!(
                !workspace.join(&bot).join("permission-refused.txt").exists(),
                "a denied folder must not write into the Bot's folder"
            );
        }
    }
}

#[tokio::test]
async fn a_configured_folder_that_disappears_before_open_falls_back_for_action_read_and_write() {
    use base64::Engine as _;

    let temp = tempfile::tempdir().unwrap();
    let bot = Id::new().to_string();
    let workspace = workspace(&temp, &bot);
    std::fs::write(workspace.join(&bot).join("marker.txt"), "bot-marker").unwrap();
    let config = config(workspace.clone());
    let runtimes = empty_runtimes();
    let current = Mutex::new(None);

    let vanished = |name: &str| {
        let project = temp.path().join(name);
        std::fs::create_dir_all(&project).unwrap();
        std::fs::remove_dir(&project).unwrap();
        project.to_string_lossy().into_owned()
    };

    let action = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        read_marker(&bot, Some(vanished("action-project")), true),
    )
    .await;
    let DeviceFrame::Result { status, output, .. } = action else {
        panic!("a disappeared configured folder falls back: {action:?}");
    };
    assert_eq!(status, ActionStatus::Succeeded);
    assert!(
        output.text.starts_with("note: configured working folder"),
        "{}",
        output.text
    );
    assert!(output.text.contains("bot-marker"), "{}", output.text);

    let read = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        read_frame(&bot, Some(vanished("read-project")), true),
    )
    .await;
    let DeviceFrame::Bytes { bytes, .. } = read else {
        panic!("a disappeared configured folder falls back for a read: {read:?}");
    };
    assert_eq!(
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(bytes)
            .unwrap(),
        b"bot-marker"
    );

    let write_project = vanished("write-project");
    let write = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        write_frame(
            &bot,
            Some(write_project.clone()),
            true,
            "written.txt",
            "hello",
        ),
    )
    .await;
    let DeviceFrame::Result { status, output, .. } = &write else {
        panic!("a disappeared configured folder falls back for a write: {write:?}");
    };
    assert_eq!(*status, ActionStatus::Succeeded);
    assert!(
            output.text.starts_with(&format!(
                "note: configured working folder \"{write_project}\" was not found; using Bot workspace\n"
            )),
            "the receipt carries the fallback note: {:?}",
            output.text
        );
    assert_eq!(
        std::fs::read_to_string(workspace.join(&bot).join("written.txt")).unwrap(),
        "hello"
    );
}

#[tokio::test]
async fn a_write_uses_a_present_configured_folder() {
    let temp = tempfile::tempdir().unwrap();
    let bot = Id::new().to_string();
    let workspace = workspace(&temp, &bot);
    let project = temp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let config = config(workspace.clone());
    let runtimes = empty_runtimes();
    let current = Mutex::new(None);

    let answer = execute_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        write_frame(
            &bot,
            Some(project.to_string_lossy().into_owned()),
            true,
            "written.txt",
            "hello",
        ),
    )
    .await;
    assert!(
        matches!(
            answer,
            DeviceFrame::Result {
                status: ActionStatus::Succeeded,
                ..
            }
        ),
        "a present configured folder is served: {answer:?}"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("written.txt")).unwrap(),
        "hello"
    );
    assert!(!workspace.join(&bot).join("written.txt").exists());
}

#[test]
fn a_browser_secret_command_clears_in_place_after_execution() {
    let mut command = crate::screen_driver::ScreenCommand::BrowserAct {
        action: neha::computer::BrowserAction::FillSecret {
            target: "@e1".to_owned(),
            text: "vault-secret".into(),
            allow_http: false,
            expected_origin: None,
        },
    };
    super::zeroize_screen_secret(&mut command);
    let crate::screen_driver::ScreenCommand::BrowserAct {
        action: neha::computer::BrowserAction::FillSecret { text, .. },
    } = &command
    else {
        panic!("the command stayed a browser secret fill");
    };
    assert!(text.is_empty());
}
