use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha_computer::channel::{DeviceFrame, HostFrame};
use neha_computer::{Action, ActionStatus, ByteError, ComputerRuntime, ToolOutput};
use tokio::sync::mpsc;

use super::{RemoteRuntime, TIMEOUT_GRACE};
use crate::computer_link::{Answer, ComputerLink, ComputerLinks, OFFLINE, PictureBytes, answer};

/// A runtime over a fresh channel, with a 50ms answer limit.
fn remote() -> (
    RemoteRuntime,
    Arc<ComputerLink>,
    Id,
    mpsc::Receiver<HostFrame>,
) {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let bot = Id::new();
    let (frames, outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let runtime = RemoteRuntime::new(
        Arc::clone(&link),
        bot,
        links.ids(),
        Duration::from_millis(50),
    );

    (runtime, link, bot, outgoing)
}

#[tokio::test]
async fn a_run_replaces_the_environment_before_each_action() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let runtime = Arc::new(runtime.with_env(vec![("OLD".to_owned(), "1".to_owned())]));
    let first = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "first".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action { id, env, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected an action frame");
    };
    assert_eq!(env, vec![("OLD".to_owned(), "1".to_owned())]);
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("first")),
            picture: None,
        },
    );
    assert_eq!(first.await.unwrap().status, ActionStatus::Succeeded);

    // The run replaces the entries for the next action: this is how a
    // Vault entry the User removed stops arriving mid-run.
    runtime.set_env(vec![("NEW".to_owned(), "2".to_owned())]);
    let second = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "second".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action { id, env, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected an action frame");
    };
    assert_eq!(env, vec![("NEW".to_owned(), "2".to_owned())]);
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("second")),
            picture: None,
        },
    );
    assert_eq!(second.await.unwrap().status, ActionStatus::Succeeded);
}

#[tokio::test]
async fn a_run_replaces_the_secret_files_before_each_action() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let runtime =
        Arc::new(runtime.with_secret_files(vec![("OLD_FILE".to_owned(), "old\n".to_owned())]));
    let first = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "first".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action {
        id, secret_files, ..
    } = outgoing.recv().await.unwrap()
    else {
        panic!("expected an action frame");
    };
    assert_eq!(
        secret_files,
        vec![("OLD_FILE".to_owned(), "old\n".to_owned())]
    );
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("first")),
            picture: None,
        },
    );
    assert_eq!(first.await.unwrap().status, ActionStatus::Succeeded);

    // The whole list is replaced for the next action: a multi-line Vault entry
    // the User removes stops arriving, exactly like the single-line variables.
    runtime.set_secret_files(vec![("NEW_FILE".to_owned(), "new\n".to_owned())]);
    let second = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "second".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action {
        id, secret_files, ..
    } = outgoing.recv().await.unwrap()
    else {
        panic!("expected an action frame");
    };
    assert_eq!(
        secret_files,
        vec![("NEW_FILE".to_owned(), "new\n".to_owned())]
    );
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("second")),
            picture: None,
        },
    );
    assert_eq!(second.await.unwrap().status, ActionStatus::Succeeded);
}

/// The Vault's environment and file credentials reach the two actions that can
/// read them, and no other.
#[tokio::test]
async fn only_a_shell_or_skill_script_carries_vault_delivery() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let files = vec![("KEY_FILE".to_owned(), "key contents\n".to_owned())];
    let env = vec![("SITE_API_KEY".to_owned(), "sk-live".to_owned())];
    let runtime = Arc::new(
        runtime
            .with_env(env.clone())
            .with_secret_files(files.clone()),
    );

    // A File read has no shell to name the values in, so its frame carries
    // neither.
    let read = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::ReadFile {
                    path: "notes.txt".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action {
        id,
        env: frame_env,
        secret_files,
        ..
    } = outgoing.recv().await.unwrap()
    else {
        panic!("expected an action frame");
    };
    assert!(
        frame_env.is_empty(),
        "a File read receives no Vault environment"
    );
    assert!(
        secret_files.is_empty(),
        "a File read receives no file credential"
    );
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("notes")),
            picture: None,
        },
    );
    assert_eq!(read.await.unwrap().status, ActionStatus::Succeeded);

    // A screen action carries neither either.
    let shot = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Screen {
                    command: neha_computer::screen_driver::ScreenCommand::Screenshot,
                })
                .await
        }
    });
    let HostFrame::Action {
        id,
        env: frame_env,
        secret_files,
        ..
    } = outgoing.recv().await.unwrap()
    else {
        panic!("expected an action frame");
    };
    assert!(
        frame_env.is_empty(),
        "a screen action receives no Vault environment"
    );
    assert!(
        secret_files.is_empty(),
        "a screen action receives no file credential"
    );
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::failed("this Computer has no screen"),
            picture: None,
        },
    );
    assert_eq!(shot.await.unwrap().status, ActionStatus::Failed);

    // A shell reads the credential through the variable that names its file.
    let shell = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "cat \"$KEY_FILE\"".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action {
        id,
        env: frame_env,
        secret_files,
        ..
    } = outgoing.recv().await.unwrap()
    else {
        panic!("expected an action frame");
    };
    assert_eq!(frame_env, env, "a shell receives the Vault environment");
    assert_eq!(secret_files, files);
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("key contents")),
            picture: None,
        },
    );
    assert_eq!(shell.await.unwrap().status, ActionStatus::Succeeded);

    // A skill script is a Shell-class action: it receives the same delivery as
    // the shell it runs through.
    let script = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::RunScript {
                    name: "deploy.sh".to_owned(),
                    content: "#!/bin/sh\n".to_owned(),
                    arguments: Vec::new(),
                })
                .await
        }
    });
    let HostFrame::Action {
        id,
        env: frame_env,
        secret_files,
        ..
    } = outgoing.recv().await.unwrap()
    else {
        panic!("expected an action frame");
    };
    assert_eq!(frame_env, env, "a skill script keeps its environment");
    assert_eq!(secret_files, files, "a skill script keeps its credentials");
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("deployed")),
            picture: None,
        },
    );
    assert_eq!(script.await.unwrap().status, ActionStatus::Succeeded);
}

#[tokio::test]
async fn a_runs_write_roots_cross_the_channel_with_its_once_grant() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let runtime = Arc::new(
        runtime
            .with_working_dir("/data/work")
            .with_access(neha_computer::channel::AccessFrame {
                current_grants: None,
                current_read_grants: None,
                full_access: false,
                write_roots: vec!["/data/shared".to_owned(), "/data/work".to_owned()],
                read_roots: Vec::new(),
            })
            .with_once_grant("/data/once"),
    );

    // The run's directory, its grants, and the one-time grant travel with
    // the action.
    let first = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "pwd".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action {
        id,
        working_dir,
        access,
        ..
    } = outgoing.recv().await.unwrap()
    else {
        panic!("expected an action frame");
    };
    assert_eq!(working_dir.as_deref(), Some("/data/work"));
    assert_eq!(
        access,
        neha_computer::channel::AccessFrame {
            current_grants: None,
            current_read_grants: None,
            full_access: false,
            write_roots: vec![
                "/data/shared".to_owned(),
                "/data/work".to_owned(),
                "/data/once".to_owned(),
            ],
            read_roots: Vec::new(),
        }
    );
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("/data/work")),
            picture: None,
        },
    );
    assert_eq!(first.await.unwrap().status, ActionStatus::Succeeded);

    // The one-time grant opened one folder for one action only.
    let second = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "pwd".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action { id, access, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected an action frame");
    };
    assert_eq!(
        access,
        neha_computer::channel::AccessFrame {
            current_grants: None,
            current_read_grants: None,
            full_access: false,
            write_roots: vec!["/data/shared".to_owned(), "/data/work".to_owned()],
            read_roots: Vec::new(),
        },
        "the spent one-time grant opens nothing more"
    );
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("/data/work")),
            picture: None,
        },
    );
    assert_eq!(second.await.unwrap().status, ActionStatus::Succeeded);
}

#[tokio::test]
async fn an_action_crosses_the_channel_and_returns_its_result() {
    let (runtime, link, bot, mut outgoing) = remote();
    let waiting = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "pwd".to_owned(),
            })
            .await
    });
    let HostFrame::Action { id, bot: named, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected an action frame");
    };
    assert_eq!(named, bot.to_string());
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("/bot-folder")),
            picture: None,
        },
    );
    let result = waiting.await.unwrap();
    assert_eq!(result.status, ActionStatus::Succeeded);
    assert_eq!(result.output.text, "/bot-folder");
}

/// One small real JPEG as a Computer would send it.
///
/// The bytes of the picture must decode: the Space checks a picture with a
/// bounded decode before the Model reads it, so a JPEG prefix alone is no
/// picture.
fn jpeg() -> PictureBytes {
    let picture = neha_computer::encode_picture(&[0u8; 12], 2, 2).expect("a JPEG");
    PictureBytes {
        media_type: picture.media_type.to_owned(),
        bytes: picture.bytes,
        width: picture.width,
        height: picture.height,
        display_width: picture.display_width,
        display_height: picture.display_height,
    }
}

/// Runs one screenshot and returns its request id.
async fn screenshot(
    runtime: Arc<RemoteRuntime>,
    outgoing: &mut mpsc::Receiver<HostFrame>,
) -> (tokio::task::JoinHandle<neha_computer::ActionResult>, u64) {
    let waiting = tokio::spawn(async move {
        runtime
            .execute(Action::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Screenshot,
            })
            .await
    });
    loop {
        if let HostFrame::Action { id, action, .. } = outgoing.recv().await.unwrap()
            && matches!(
                action,
                neha_computer::channel::WireAction::Screen {
                    command: neha_computer::screen_driver::ScreenCommand::Screenshot,
                }
            )
        {
            return (waiting, id);
        }
    }
}

#[tokio::test]
async fn the_picture_a_succeeded_result_carried_is_taken_once() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let runtime = Arc::new(runtime);
    let (waiting, id) = screenshot(Arc::clone(&runtime), &mut outgoing).await;
    // A picture travels with the result of the action that made it.
    let expected = jpeg();
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full(
                "screenshot 2x2 (a JPEG)",
            )),
            picture: Some(expected.clone()),
        },
    );
    assert_eq!(waiting.await.unwrap().status, ActionStatus::Succeeded);

    let picture = runtime.take_picture().expect("the action made a picture");
    assert_eq!(picture.media_type, "image/jpeg");
    assert_eq!(picture.bytes, expected.bytes);
    assert!(
        runtime.take_picture().is_none(),
        "the loop takes the picture once"
    );
}

#[tokio::test]
async fn a_failed_result_or_a_broken_picture_leaves_no_picture() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let runtime = Arc::new(runtime);

    // A failed action's picture is not the loop's to read.
    let (waiting, id) = screenshot(Arc::clone(&runtime), &mut outgoing).await;
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::failed("the screen did not open"),
            picture: Some(jpeg()),
        },
    );
    assert_eq!(waiting.await.unwrap().status, ActionStatus::Failed);
    assert!(runtime.take_picture().is_none());

    // A succeeded action whose picture is not a JPEG still succeeded; the
    // picture is dropped instead of failing the action.
    let (waiting, id) = screenshot(Arc::clone(&runtime), &mut outgoing).await;
    let mut broken = jpeg();
    broken.bytes = b"not a JPEG".to_vec();
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full(
                "screenshot 2x2 (9 bytes)",
            )),
            picture: Some(broken),
        },
    );
    assert_eq!(waiting.await.unwrap().status, ActionStatus::Succeeded);
    assert!(runtime.take_picture().is_none());
}

#[tokio::test]
async fn a_read_file_action_can_carry_a_picture() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let runtime = Arc::new(runtime);

    // An image read answers with its metadata and a valid JPEG.
    let waiting = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::ReadFile {
                    path: "notes.txt".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action { id, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected an action frame");
    };
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full(
                "image: photo.png (PNG, 2x2, 80 bytes)",
            )),
            picture: Some(jpeg()),
        },
    );
    assert_eq!(waiting.await.unwrap().status, ActionStatus::Succeeded);
    assert!(runtime.take_picture().is_some());
}

#[tokio::test]
async fn a_shell_action_cannot_carry_a_picture() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let runtime = Arc::new(runtime);
    let waiting = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "true".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action { id, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected an action frame");
    };
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("done")),
            picture: Some(jpeg()),
        },
    );
    assert_eq!(waiting.await.unwrap().status, ActionStatus::Succeeded);
    assert!(
        runtime.take_picture().is_none(),
        "only a screenshot or image read makes a picture the loop reads"
    );
}

#[tokio::test]
async fn a_failed_frame_answers_the_action_with_its_reason() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let waiting = tokio::spawn(async move {
        runtime
            .execute(Action::ReadFile {
                path: "notes.txt".to_owned(),
            })
            .await
    });
    let HostFrame::Action { id, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected an action frame");
    };
    let (_, refusal) = answer(DeviceFrame::Failed {
        id,
        message: "the path is outside the writable folder".to_owned(),
    })
    .unwrap();
    link.deliver(id, refusal);
    let result = waiting.await.unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(
        result.error.as_deref(),
        Some("the path is outside the writable folder")
    );
}

#[tokio::test]
async fn a_silent_computer_times_out_and_forgets_the_request() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let result = runtime
        .execute(Action::Shell {
            command: "sleep 60".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::TimedOut);
    assert_eq!(result.error.as_deref(), Some("timed out"));
    let HostFrame::Action { id, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected an action frame");
    };
    assert_eq!(
        outgoing.recv().await.unwrap(),
        HostFrame::Cancel { id },
        "timing out an action must tell the Computer to cancel it"
    );
    // The caller stopped waiting, so the late answer resolves nothing.
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("late")),
            picture: None,
        },
    );
}

#[tokio::test]
async fn dropping_an_in_flight_action_cancels_it_on_the_computer() {
    let (runtime, _link, _bot, mut outgoing) = remote();
    let runtime = Arc::new(runtime);
    let waiting = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "sleep 30".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action { id, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected an action frame");
    };
    waiting.abort();
    let _ = waiting.await;
    assert_eq!(
        outgoing.recv().await.unwrap(),
        HostFrame::Cancel { id },
        "stopping a run mid-action must propagate Cancel to the Computer"
    );
}

#[tokio::test]
async fn read_bytes_and_write_bytes_cross_the_channel() {
    let (runtime, link, _bot, mut outgoing) = remote();
    // The run's pinned access crosses with every File request, so a read
    // that verifies an interrupted write sees what that write could reach.
    let access = neha_computer::channel::AccessFrame {
        current_grants: None,
        current_read_grants: None,
        full_access: true,
        write_roots: vec!["/data/shared".to_owned()],
        read_roots: Vec::new(),
    };
    let runtime = Arc::new(runtime.with_access(access.clone()));

    let reader = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.read_bytes("report.pdf").await }
    });
    let HostFrame::Read {
        id,
        access: read_access,
        ..
    } = outgoing.recv().await.unwrap()
    else {
        panic!("expected a read frame");
    };
    assert_eq!(read_access, access);
    link.deliver(id, Answer::Bytes(b"%PDF".to_vec()));
    assert_eq!(reader.await.unwrap(), Ok(b"%PDF".to_vec()));

    let writer = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.write_bytes("out.bin", b"hello".to_vec()).await }
    });
    let HostFrame::Write {
        id,
        bytes,
        access: write_access,
        ..
    } = outgoing.recv().await.unwrap()
    else {
        panic!("expected a write frame");
    };
    assert_eq!(write_access, access);
    assert_eq!(URL_SAFE_NO_PAD.decode(bytes).unwrap(), b"hello");
    // A File delivery is acknowledged with no bytes back.
    link.deliver(id, Answer::Bytes(Vec::new()));
    assert_eq!(writer.await.unwrap(), Ok(()));
}

#[tokio::test]
async fn a_channel_that_goes_away_fails_work_and_file_requests() {
    let (runtime, link, _bot, _outgoing) = remote();
    let runtime = Arc::new(runtime);
    let link = Arc::clone(&link);
    let action = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "pwd".to_owned(),
                })
                .await
        }
    });
    let read = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.read_bytes("notes.txt").await }
    });
    let write = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.write_bytes("out.bin", b"hello".to_vec()).await }
    });
    tokio::task::yield_now().await;
    link.close();

    let result = action.await.unwrap();
    assert_eq!(
        result.status,
        ActionStatus::Unknown,
        "an action whose answer never returned is unknown"
    );
    assert_eq!(result.error.as_deref(), Some(OFFLINE));
    assert_eq!(
        read.await.unwrap(),
        Err(ByteError::Lost(OFFLINE.to_owned())),
        "a File take whose channel went away is lost, not refused"
    );
    assert_eq!(
        write.await.unwrap(),
        Err(ByteError::Lost(OFFLINE.to_owned())),
        "a File delivery whose channel went away is lost, not refused"
    );
}

#[tokio::test]
async fn a_refused_file_request_is_failed_not_lost() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let runtime = Arc::new(runtime);

    let reader = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.read_bytes("missing.txt").await }
    });
    let HostFrame::Read { id, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected a read frame");
    };
    link.deliver(id, Answer::Failed("cannot read missing.txt".to_owned()));
    assert_eq!(
        reader.await.unwrap(),
        Err(ByteError::Failed("cannot read missing.txt".to_owned()))
    );

    let writer = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.write_bytes("out.bin", b"hello".to_vec()).await }
    });
    let HostFrame::Write { id, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected a write frame");
    };
    link.deliver(id, Answer::Failed("the folder is full".to_owned()));
    assert_eq!(
        writer.await.unwrap(),
        Err(ByteError::Failed("the folder is full".to_owned()))
    );
}

#[tokio::test]
async fn a_file_request_that_never_answers_times_out() {
    let (runtime, _link, _bot, _outgoing) = remote();
    let runtime = Arc::new(runtime);

    let reader = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.read_bytes("notes.txt").await }
    });
    let writer = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.write_bytes("out.bin", b"hello".to_vec()).await }
    });

    let read = reader.await.unwrap().map(|_bytes| ());
    let write = writer.await.unwrap();
    for answer in [read, write] {
        assert_eq!(
            answer,
            Err(ByteError::TimedOut(
                "the Computer did not answer in time".to_owned()
            ))
        );
    }
}

#[test]
fn the_remote_limit_adds_five_seconds_to_the_tool_timeout() {
    assert_eq!(TIMEOUT_GRACE, Duration::from_secs(5));
}
