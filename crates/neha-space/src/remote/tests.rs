use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::usage::ComputePolicy;
use neha_computer::channel::{DeviceFrame, HostFrame};
use neha_computer::{Action, ActionStatus, ByteError, ComputerRuntime, ToolOutput};
use tokio::sync::{Notify, mpsc, watch};

use super::{RemoteConnector, RemoteRuntime, is_absolute_delivery_path};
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
async fn a_lazy_local_runtime_answers_offline_at_once_and_binds_after_connect() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let bot = Id::new();
    let runs = Arc::new(neha_bot::run::RunQueue::new());
    let state =
        neha_record::state::SharedState::from_state(neha_record::state::HotControlState::default());
    let connector = Arc::new(RemoteConnector::new(
        computer,
        Id::new(),
        Id::new(),
        Id::new(),
        false,
        "action",
        Arc::clone(&links),
        None,
        None,
        runs.drain_changes(),
        state,
        runs.stop_changes(),
        None,
    ));
    let runtime = RemoteRuntime::lazy(connector, bot, links.ids(), Duration::from_millis(50));

    // No channel yet: the Local Computer is offline and the call answers now
    // instead of waiting out the action timeout.
    let started = std::time::Instant::now();
    let offline = runtime
        .execute(Action::Shell {
            command: "echo hi".to_owned(),
        })
        .await;
    assert_eq!(offline.status, ActionStatus::Failed);
    assert!(
        offline.output.text.contains("offline"),
        "{}",
        offline.output.text
    );
    assert!(started.elapsed() < Duration::from_secs(1));

    // A later connect is still reachable: the failed bind was not cached.
    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let call = tokio::spawn({
        let runtime = Arc::new(runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo hi".to_owned(),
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
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("hi")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(call.await.unwrap().status, ActionStatus::Succeeded);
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
            ui_preview: None,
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
            ui_preview: None,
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
            ui_preview: None,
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
            ui_preview: None,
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
                    offset: None,
                    limit: None,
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
            ui_preview: None,
        },
    );
    assert_eq!(read.await.unwrap().status, ActionStatus::Succeeded);

    // A screen action carries neither either.
    let shot = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Screen {
                    command: neha::computer::ScreenCommand::Screenshot,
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
            ui_preview: None,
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
            ui_preview: None,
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
            ui_preview: None,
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
            ui_preview: None,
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
            ui_preview: None,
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
            ui_preview: None,
        },
    );
    let result = waiting.await.unwrap();
    assert_eq!(result.status, ActionStatus::Succeeded);
    assert_eq!(result.output.text, "/bot-folder");
}

#[tokio::test]
async fn an_append_file_action_reaches_the_current_daemon() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let appending = tokio::spawn(async move {
        runtime
            .execute(Action::AppendFile {
                path: "notes.txt".to_owned(),
                content: "more\n".to_owned(),
            })
            .await
    });
    let HostFrame::Action { id, action, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected an action frame");
    };
    assert!(
        matches!(
            action,
            neha_computer::channel::WireAction::AppendFile { ref path, ref content }
                if path == "notes.txt" && content == "more\n"
        ),
        "a version 27 daemon receives the append variant: {action:?}"
    );
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("appended")),
            picture: None,
            ui_preview: None,
        },
    );
    let result = appending.await.unwrap();
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert_eq!(result.output.text, "appended");
}

#[tokio::test]
async fn an_old_daemon_refuses_append_file_before_a_frame_is_sent() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let bot = Id::new();
    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect_with_version(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
        None,
        None,
        crate::computer_link::ScreenDeclaration::default(),
        neha::computer::APPEND_FILE_CHANNEL_VERSION - 1,
        None,
    );
    let runtime = RemoteRuntime::new(
        Arc::clone(&link),
        bot,
        links.ids(),
        Duration::from_millis(50),
    );
    let result = runtime
        .execute(Action::AppendFile {
            path: "notes.txt".to_owned(),
            content: "more\n".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(
        result.output.text,
        neha::computer::feature_unavailable_refusal(
            "this Computer",
            neha::computer::ComputerFeature::AppendFile
        )
    );
    assert!(
        outgoing.try_recv().is_err(),
        "a daemon below the AppendFile version never receives the action"
    );

    // A lazy runtime names the Computer from the record when it knows it.
    let owner = Id::new();
    let named = lazy_runtime_with_state(&links, computer, local_state(computer, owner, "Desk Mac"));
    let result = named
        .execute(Action::AppendFile {
            path: "notes.txt".to_owned(),
            content: "more\n".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(
        result.output.text,
        neha::computer::feature_unavailable_refusal(
            "Desk Mac",
            neha::computer::ComputerFeature::AppendFile
        )
    );
    assert!(
        outgoing.try_recv().is_err(),
        "the named refusal also sends no frame"
    );
}

#[tokio::test]
async fn file_edit_window_is_gated_by_capability_on_the_wire() {
    // An older v31 daemon that did not advertise `file_edit_window` must never
    // receive `WireAction::EditFile` or `offset`/`limit` on `ReadFile`, while
    // plain `ReadFile` (without offset/limit) continues to work identically.
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let bot = Id::new();
    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let old_link = links.connect_with_hello(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
        None,
        None,
        crate::computer_link::ScreenDeclaration::default(),
        neha::computer::CHANNEL_VERSION,
        None,
        crate::computer_link::HelloMetadata::default(),
    );
    let runtime = RemoteRuntime::new(
        Arc::clone(&old_link),
        bot,
        links.ids(),
        Duration::from_millis(50),
    );
    let edit_refused = runtime
        .execute(Action::EditFile {
            path: "notes.txt".to_owned(),
            old_string: "old".to_owned(),
            new_string: "new".to_owned(),
            replace_all: false,
        })
        .await;
    assert_eq!(edit_refused.status, ActionStatus::Failed);
    assert!(
        edit_refused.output.text.contains("edit_file"),
        "{}",
        edit_refused.output.text
    );
    assert!(
        outgoing.try_recv().is_err(),
        "an older daemon never receives WireAction::EditFile"
    );

    let read_refused = runtime
        .execute(Action::ReadFile {
            path: "notes.txt".to_owned(),
            offset: Some(10),
            limit: Some(20),
        })
        .await;
    assert_eq!(read_refused.status, ActionStatus::Failed);
    assert!(
        read_refused.output.text.contains("offset/limit"),
        "{}",
        read_refused.output.text
    );
    assert!(
        outgoing.try_recv().is_err(),
        "an older daemon never receives offset/limit on ReadFile"
    );

    // Plain ReadFile (offset: None, limit: None) still reaches the older daemon.
    let plain_read = tokio::spawn({
        let runtime = RemoteRuntime::new(
            Arc::clone(&old_link),
            bot,
            links.ids(),
            Duration::from_millis(200),
        );
        async move {
            runtime
                .execute(Action::ReadFile {
                    path: "notes.txt".to_owned(),
                    offset: None,
                    limit: None,
                })
                .await
        }
    });
    let HostFrame::Action { id, action, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected plain ReadFile action frame");
    };
    let wire_json = serde_json::to_value(&action).unwrap();
    assert_eq!(
        wire_json,
        serde_json::json!({"kind": "read_file", "path": "notes.txt"})
    );
    old_link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("legacy text")),
            picture: None,
            ui_preview: None,
        },
    );
    let plain_result = plain_read.await.unwrap();
    assert_eq!(plain_result.status, ActionStatus::Succeeded);
    assert_eq!(plain_result.output.text, "legacy text");

    // A daemon advertising `file_edit_window` receives both EditFile and windowed ReadFile.
    let current_computer = Id::new();
    let (frames2, mut outgoing2) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let new_link = links.connect_with_hello(
        current_computer,
        frames2,
        crate::computer_link::AccessCapabilities::SUPPORTED,
        None,
        None,
        crate::computer_link::ScreenDeclaration::default(),
        neha::computer::CHANNEL_VERSION,
        None,
        crate::computer_link::HelloMetadata {
            capabilities: neha::computer::ChannelCapabilities::advertised(),
            ..crate::computer_link::HelloMetadata::default()
        },
    );
    let editing = tokio::spawn({
        let runtime = RemoteRuntime::new(
            Arc::clone(&new_link),
            bot,
            links.ids(),
            Duration::from_millis(200),
        );
        async move {
            runtime
                .execute(Action::EditFile {
                    path: "notes.txt".to_owned(),
                    old_string: "a".to_owned(),
                    new_string: "b".to_owned(),
                    replace_all: true,
                })
                .await
        }
    });
    let HostFrame::Action { id, action, .. } = outgoing2.recv().await.unwrap() else {
        panic!("expected EditFile action frame");
    };
    assert!(matches!(
        action,
        neha_computer::channel::WireAction::EditFile {
            ref path,
            ref old_string,
            ref new_string,
            replace_all: true,
        } if path == "notes.txt" && old_string == "a" && new_string == "b"
    ));
    new_link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full(
                "Updated notes.txt (replaced 2 occurrences)",
            )),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(editing.await.unwrap().status, ActionStatus::Succeeded);
}

/// One Local Computer record in a shared snapshot for remote-run tests.
fn local_state(computer: Id, owner: Id, name: &str) -> neha_record::state::SharedState {
    let view: neha_record::state::ComputerView = serde_json::from_value(serde_json::json!({
        "id": computer,
        "owner": owner,
        "kind": "local",
        "online": true,
        "workspace": "/home/ada/neha",
        "name": name,
        "sharing": "shared",
        "space": false,
    }))
    .unwrap();
    let state = neha_record::state::SharedState::from_state(neha_record::state::State::default());
    {
        let mut state = state.write().unwrap();
        state.computers.insert(computer, view);
        state.computer_order.push(computer);
    }
    state
}

fn lazy_runtime_with_state(
    links: &Arc<ComputerLinks>,
    computer: Id,
    state: neha_record::state::SharedState,
) -> RemoteRuntime {
    let runs = Arc::new(neha_bot::run::RunQueue::new());
    let connector = Arc::new(RemoteConnector::new(
        computer,
        Id::new(),
        Id::new(),
        Id::new(),
        false,
        "action",
        Arc::clone(links),
        None,
        None,
        runs.drain_changes(),
        state,
        runs.stop_changes(),
        None,
    ));
    RemoteRuntime::lazy(connector, Id::new(), links.ids(), Duration::from_millis(50))
}

#[tokio::test]
async fn an_offline_local_bind_names_its_update_state_instead_of_plain_offline() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let owner = Id::new();

    // Truly offline: no link and no recorded refusal.
    let plain = lazy_runtime_with_state(&links, computer, local_state(computer, owner, "Desk Mac"));
    let result = plain
        .execute(Action::Shell {
            command: "pwd".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(
        result.output.text,
        neha::computer::local_offline_refusal("Desk Mac")
    );

    // A refused handshake records why the machine cannot be used.
    links.record_rejection(
        computer,
        crate::computer_link::ComputerRejection {
            status: neha::computer::ComputerUpdateStatus::UpdateRequired,
            channel_version: 26,
            app_version: Some("0.15.0".to_owned()),
            build_id: None,
            update_capability: None,
        },
    );
    let refused =
        lazy_runtime_with_state(&links, computer, local_state(computer, owner, "Desk Mac"));
    let result = refused
        .execute(Action::Shell {
            command: "pwd".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(
        result.output.text,
        neha::computer::local_unavailable_refusal(
            "Desk Mac",
            Some(neha::computer::ComputerUpdateStatus::UpdateRequired)
        )
    );

    links.record_rejection(
        computer,
        crate::computer_link::ComputerRejection {
            status: neha::computer::ComputerUpdateStatus::SpaceOutdated,
            channel_version: neha_computer::channel::CHANNEL_VERSION + 1,
            app_version: None,
            build_id: None,
            update_capability: None,
        },
    );
    let outdated =
        lazy_runtime_with_state(&links, computer, local_state(computer, owner, "Desk Mac"));
    let result = outdated
        .execute(Action::Shell {
            command: "pwd".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(
        result.output.text,
        neha::computer::local_unavailable_refusal(
            "Desk Mac",
            Some(neha::computer::ComputerUpdateStatus::SpaceOutdated)
        )
    );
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
        bytes: picture.bytes.to_vec(),
        width: picture.width,
        height: picture.height,
        display_width: picture.display_width,
        display_height: picture.display_height,
    }
}

fn window_preview() -> neha::computer::WindowPreview {
    let picture = jpeg();
    neha::computer::WindowPreview {
        window_id: "w1".to_owned(),
        app_name: "Notes".to_owned(),
        window_title: Some("Doc".to_owned()),
        picture: neha::computer::WirePicture {
            media_type: picture.media_type,
            bytes: URL_SAFE_NO_PAD.encode(picture.bytes),
            width: picture.width,
            height: picture.height,
            display_width: picture.display_width,
            display_height: picture.display_height,
        },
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
                command: neha::computer::ScreenCommand::Screenshot,
            })
            .await
    });
    loop {
        if let HostFrame::Action { id, action, .. } = outgoing.recv().await.unwrap()
            && matches!(
                action,
                neha_computer::channel::WireAction::Screen {
                    command: neha::computer::ScreenCommand::Screenshot,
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
            ui_preview: None,
        },
    );
    assert_eq!(waiting.await.unwrap().status, ActionStatus::Succeeded);

    let picture = runtime.take_picture().expect("the action made a picture");
    assert_eq!(picture.media_type, "image/jpeg");
    assert_eq!(picture.bytes.as_ref(), expected.bytes.as_slice());
    assert!(
        runtime.take_picture().is_none(),
        "the loop takes the picture once"
    );
}

#[tokio::test]
async fn a_window_preview_has_its_own_slot_and_is_cleared_by_the_next_action() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let runtime = Arc::new(runtime);
    let waiting = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Screen {
                    command: neha::computer::ScreenCommand::AppObserve {
                        app: Some("app-1".to_owned()),
                        window: Some("w1".to_owned()),
                        query: None,
                        show_diff: false,
                        include_menus: false,
                        screenshot: false,
                        preview: true,
                        max_elements: None,
                        authorized_app_id: Some("com.apple.notes".to_owned()),
                    },
                })
                .await
        }
    });
    let HostFrame::Action { id, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected an action frame");
    };
    let expected = window_preview();
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("observed")),
            picture: None,
            ui_preview: Some(expected.clone()),
        },
    );
    assert_eq!(waiting.await.unwrap().status, ActionStatus::Succeeded);
    assert!(
        runtime.take_pictures().is_empty(),
        "a preview is not a model picture"
    );

    // The next action clears the slot before it can return early. Receiving
    // its frame proves the clear has already happened.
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
    assert!(runtime.take_ui_preview().is_none());
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("done")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(waiting.await.unwrap().status, ActionStatus::Succeeded);

    // A fresh preview can be taken once without touching the picture slot.
    let waiting = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Screen {
                    command: neha::computer::ScreenCommand::AppObserve {
                        app: Some("app-1".to_owned()),
                        window: Some("w1".to_owned()),
                        query: None,
                        show_diff: false,
                        include_menus: false,
                        screenshot: false,
                        preview: true,
                        max_elements: None,
                        authorized_app_id: Some("com.apple.notes".to_owned()),
                    },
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
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("observed")),
            picture: None,
            ui_preview: Some(expected.clone()),
        },
    );
    waiting.await.unwrap();
    assert_eq!(runtime.take_ui_preview(), Some(expected));
    assert!(runtime.take_ui_preview().is_none());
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
            ui_preview: None,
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
            ui_preview: None,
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
                    offset: None,
                    limit: None,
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
            ui_preview: None,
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
            ui_preview: None,
        },
    );
    assert_eq!(waiting.await.unwrap().status, ActionStatus::Succeeded);
    assert!(
        runtime.take_picture().is_none(),
        "only a screenshot or image read makes a picture the loop reads"
    );
}

/// Starts one document action and returns its task and request id.
async fn document_action(
    runtime: Arc<RemoteRuntime>,
    outgoing: &mut mpsc::Receiver<HostFrame>,
    operation: neha::computer::DocumentOperation,
) -> (tokio::task::JoinHandle<neha_computer::ActionResult>, u64) {
    let waiting =
        tokio::spawn(async move { runtime.execute(Action::Document { operation }).await });
    let HostFrame::Action { id, action, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected an action frame");
    };
    assert!(
        matches!(action, neha_computer::channel::WireAction::Document { .. }),
        "the document action crosses the channel as itself: {action:?}"
    );
    (waiting, id)
}

fn render() -> neha::computer::DocumentOperation {
    neha::computer::DocumentOperation::Render {
        input: "report.docx".to_owned(),
        pages: None,
        sheet: None,
        range: None,
        dpi: None,
    }
}

fn convert() -> neha::computer::DocumentOperation {
    neha::computer::DocumentOperation::Convert {
        input: "report.docx".to_owned(),
        format: "pdf".to_owned(),
        output: None,
        sheet: None,
    }
}

#[tokio::test]
async fn a_document_render_keeps_the_pages_its_result_carried() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let runtime = Arc::new(runtime);
    let (waiting, id) = document_action(Arc::clone(&runtime), &mut outgoing, render()).await;
    link.deliver(
        id,
        Answer::DocumentResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("rendered 2 pages")),
            pictures: vec![jpeg(), jpeg()],
        },
    );
    assert_eq!(waiting.await.unwrap().status, ActionStatus::Succeeded);
    assert_eq!(runtime.take_pictures().len(), 2);

    // A conversion answers the same frame shape but makes no picture.
    let (waiting, id) = document_action(Arc::clone(&runtime), &mut outgoing, convert()).await;
    link.deliver(
        id,
        Answer::DocumentResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("wrote report.pdf")),
            pictures: vec![jpeg()],
        },
    );
    assert_eq!(waiting.await.unwrap().status, ActionStatus::Succeeded);
    assert!(
        runtime.take_pictures().is_empty(),
        "only a render keeps pictures"
    );
}

#[tokio::test]
async fn a_document_result_for_another_action_is_refused_and_its_pictures_never_reach_the_loop() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let runtime = Arc::new(runtime);
    for (action, name) in [
        (
            Action::Shell {
                command: "true".to_owned(),
            },
            "a shell action",
        ),
        (
            Action::Screen {
                command: neha::computer::ScreenCommand::Screenshot,
            },
            "a screenshot",
        ),
    ] {
        let waiting = tokio::spawn({
            let runtime = Arc::clone(&runtime);
            async move { runtime.execute(action).await }
        });
        let HostFrame::Action { id, .. } = outgoing.recv().await.unwrap() else {
            panic!("expected an action frame");
        };
        link.deliver(
            id,
            Answer::DocumentResult {
                result: neha_computer::ActionResult::succeeded(ToolOutput::full("rendered")),
                pictures: vec![jpeg()],
            },
        );
        let result = waiting.await.unwrap();
        assert_eq!(result.status, ActionStatus::Failed, "{name} is refused");
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|error| error.contains("document result")),
            "{name} names the wrong answer: {:?}",
            result.error
        );
        assert!(
            runtime.take_pictures().is_empty(),
            "{name} never hands the loop a picture it did not ask for"
        );
    }
}

#[tokio::test]
async fn a_document_result_above_the_picture_bound_leaves_no_picture_for_the_loop() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let runtime = Arc::new(runtime);
    let (waiting, id) = document_action(Arc::clone(&runtime), &mut outgoing, render()).await;
    // The frame decoder refuses this batch before it reaches the runtime;
    // should one arrive anyway, the loop reads none of its pages.
    link.deliver(
        id,
        Answer::DocumentResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("rendered 9 pages")),
            pictures: (0..=crate::computer_link::MAX_DOCUMENT_PICTURES)
                .map(|_| jpeg())
                .collect(),
        },
    );
    assert_eq!(waiting.await.unwrap().status, ActionStatus::Succeeded);
    assert!(
        runtime.take_pictures().is_empty(),
        "a batch above the bound is dropped whole"
    );
}

#[tokio::test(start_paused = true)]
async fn a_document_action_waits_at_least_seventy_five_seconds() {
    // The runtime's tool limit is 50ms; a document action must outlive the
    // engine's own 60s deadline, and any other action keeps the tool limit.
    let (runtime, link, _bot, mut outgoing) = remote();
    let runtime = Arc::new(runtime);
    let (waiting, id) = document_action(Arc::clone(&runtime), &mut outgoing, render()).await;
    tokio::time::advance(Duration::from_secs(74)).await;
    tokio::task::yield_now().await;
    assert!(
        !waiting.is_finished(),
        "a document action is still waiting at 74s"
    );
    assert!(
        outgoing.try_recv().is_err(),
        "the document action is not cancelled before 75s"
    );
    link.deliver(
        id,
        Answer::DocumentResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("rendered 2 pages")),
            pictures: vec![jpeg(), jpeg()],
        },
    );
    assert_eq!(waiting.await.unwrap().status, ActionStatus::Succeeded);
    assert_eq!(runtime.take_pictures().len(), 2);

    // A silent Computer times the document action out once 75s pass.
    let (waiting, id) = document_action(Arc::clone(&runtime), &mut outgoing, convert()).await;
    tokio::time::advance(Duration::from_secs(76)).await;
    assert_eq!(
        outgoing.recv().await.unwrap(),
        HostFrame::Cancel { id },
        "the document action is cancelled once its limit passes"
    );
    assert_eq!(waiting.await.unwrap().status, ActionStatus::TimedOut);

    // Any other action keeps the tool's own limit.
    let shell = runtime
        .execute(Action::Shell {
            command: "true".to_owned(),
        })
        .await;
    assert_eq!(shell.status, ActionStatus::TimedOut);
}

#[tokio::test]
async fn a_failed_frame_answers_the_action_with_its_reason() {
    let (runtime, link, _bot, mut outgoing) = remote();
    let waiting = tokio::spawn(async move {
        runtime
            .execute(Action::ReadFile {
                path: "notes.txt".to_owned(),
                offset: None,
                limit: None,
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
            ui_preview: None,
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
    let runtime = Arc::new(
        runtime
            .with_access(access.clone())
            .with_working_dir("/data/work")
            .with_working_dir_fallback(true),
    );

    let reader = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.read_bytes("report.pdf").await }
    });
    let HostFrame::Read {
        id,
        access: read_access,
        working_dir,
        working_dir_fallback,
        ..
    } = outgoing.recv().await.unwrap()
    else {
        panic!("expected a read frame");
    };
    assert_eq!(read_access, access);
    assert_eq!(working_dir.as_deref(), Some("/data/work"));
    assert!(working_dir_fallback);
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
        working_dir,
        working_dir_fallback,
        ..
    } = outgoing.recv().await.unwrap()
    else {
        panic!("expected a write frame");
    };
    assert_eq!(write_access, access);
    assert_eq!(working_dir.as_deref(), Some("/data/work"));
    assert!(working_dir_fallback);
    assert_eq!(URL_SAFE_NO_PAD.decode(bytes).unwrap(), b"hello");
    // A File delivery is acknowledged with no bytes back.
    link.deliver(id, Answer::Bytes(Vec::new()));
    assert_eq!(writer.await.unwrap(), Ok(()));
}

#[test]
fn an_absolute_delivery_path_follows_the_computers_path_style() {
    use neha::folder::PathStyle;

    assert!(is_absolute_delivery_path("/tmp/out.bin", PathStyle::Posix));
    assert!(!is_absolute_delivery_path("C:/out.bin", PathStyle::Posix));
    assert!(!is_absolute_delivery_path(
        r"\\server\share\out.bin",
        PathStyle::Posix
    ));

    assert!(is_absolute_delivery_path("C:/out.bin", PathStyle::Windows));
    assert!(is_absolute_delivery_path(r"C:\out.bin", PathStyle::Windows));
    assert!(is_absolute_delivery_path(
        r"\\server\share\out.bin",
        PathStyle::Windows
    ));
    assert!(!is_absolute_delivery_path(
        "/tmp/out.bin",
        PathStyle::Windows
    ));
    assert!(!is_absolute_delivery_path(r"\rooted", PathStyle::Windows));
    assert!(!is_absolute_delivery_path("C:relative", PathStyle::Windows));
    assert!(!is_absolute_delivery_path(
        "out/report.bin",
        PathStyle::Windows
    ));
}

#[tokio::test]
async fn a_windows_drive_path_follows_the_computers_declared_path_style() {
    use neha::folder::PathStyle;
    use neha_computer::channel::CHANNEL_VERSION;

    // On a POSIX Computer `C:/out.bin` is a relative name, so it resolves
    // inside the Run's working directory.
    let (posix, posix_link, mut outgoing) =
        runtime_at_version_with_style(CHANNEL_VERSION, PathStyle::Posix);
    let posix = Arc::new(
        posix
            .with_working_dir("/data/work")
            .with_working_dir_fallback(true),
    );
    let writer = tokio::spawn(async move { posix.write_bytes("C:/out.bin", b"x".to_vec()).await });
    let HostFrame::Write {
        id,
        working_dir,
        working_dir_fallback,
        ..
    } = outgoing.recv().await.unwrap()
    else {
        panic!("expected a write frame");
    };
    assert_eq!(working_dir.as_deref(), Some("/data/work"));
    assert!(working_dir_fallback);
    posix_link.deliver(id, Answer::Bytes(Vec::new()));
    assert_eq!(writer.await.unwrap(), Ok(()));

    // On a Windows Computer the same path is absolute, so the working
    // directory fields are omitted and the path writes as named.
    let (windows, windows_link, mut outgoing) =
        runtime_at_version_with_style(CHANNEL_VERSION, PathStyle::Windows);
    let windows = Arc::new(
        windows
            .with_working_dir(r"C:\work")
            .with_working_dir_fallback(true),
    );
    let writer = tokio::spawn({
        let windows = Arc::clone(&windows);
        async move { windows.write_bytes("C:/out.bin", b"x".to_vec()).await }
    });
    let HostFrame::Write {
        id,
        working_dir,
        working_dir_fallback,
        ..
    } = outgoing.recv().await.unwrap()
    else {
        panic!("expected a write frame");
    };
    assert_eq!(working_dir, None);
    assert!(!working_dir_fallback);
    windows_link.deliver(id, Answer::Bytes(Vec::new()));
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

/// A pricing seam that holds admission until the test releases it.
struct SlowPricing {
    started: Arc<Notify>,
    release: Arc<Notify>,
}

impl crate::server::HostedComputePricing for SlowPricing {
    fn compute_policy(
        &self,
        _space_id: Id,
    ) -> crate::server::BoxFuture<'_, Result<ComputePolicy, String>> {
        Box::pin(async move {
            self.started.notify_one();
            self.release.notified().await;
            Ok(ComputePolicy::free())
        })
    }
}

/// Builds the minimum Hosted bind fixture: a meter whose admission waits.
async fn slow_hosted() -> (
    tempfile::TempDir,
    Arc<SlowPricing>,
    Arc<crate::workers::WorkerRuntime>,
    Arc<neha_bot::run::RunQueue>,
    neha_record::state::SharedState,
    Arc<ComputerLinks>,
    Arc<crate::compute_meter::ComputeMeter>,
    Id,
    Id,
) {
    let dir = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(dir.path().join("space")).unwrap();
    let store = neha_record_sql::store::Store::open(&home).await.unwrap();
    let state = neha_record::state::SharedState::from_state(neha_record::state::State::default());
    let computer = Id::new();
    let run = Id::new();
    let mut view = crate::commands::fixtures::run_view(None);
    view.id = run;
    view.computer = Some(computer);
    view.status = neha_record::state::RunStatus::Running;
    state.write().unwrap().runs.insert(run, view);
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let pricing = Arc::new(SlowPricing {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
    });
    let meter = crate::compute_meter::ComputeMeter::new(
        store.backend(),
        state.clone(),
        Some(Id::new()),
        None,
        Some(Arc::clone(&pricing) as Arc<dyn crate::server::HostedComputePricing>),
        ComputePolicy::free(),
    );
    let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        Duration::from_secs(60),
    ))
    .unwrap();
    let links = Arc::new(ComputerLinks::new());
    let runs = Arc::new(neha_bot::run::RunQueue::new());
    (
        dir, pricing, worker, runs, state, links, meter, computer, run,
    )
}

#[tokio::test]
async fn a_stop_cancels_a_slow_hosted_admission() {
    let (_dir, pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    let (stop, stop_rx) = watch::channel(false);
    let connector = Arc::new(RemoteConnector::new(
        computer,
        Id::new(),
        Id::new(),
        run,
        true,
        "action",
        Arc::clone(&links),
        Some(worker),
        Some(meter),
        runs.drain_changes(),
        state,
        stop_rx,
        None,
    ));
    let runtime = RemoteRuntime::lazy(connector, Id::new(), links.ids(), Duration::from_millis(50));
    let call = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "echo hi".to_owned(),
            })
            .await
    });
    pricing.started.notified().await;
    stop.send(true).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .expect("the stop interrupts billing admission")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains("stopped"),
        "{}",
        result.output.text
    );
}

#[tokio::test]
async fn a_new_drain_cancels_a_slow_hosted_admission() {
    let (_dir, pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    let (_stop, stop_rx) = watch::channel(false);
    let connector = Arc::new(RemoteConnector::new(
        computer,
        Id::new(),
        Id::new(),
        run,
        true,
        "action",
        Arc::clone(&links),
        Some(Arc::clone(&worker)),
        Some(meter),
        runs.drain_changes(),
        state,
        stop_rx,
        None,
    ));
    let runtime = RemoteRuntime::lazy(connector, Id::new(), links.ids(), Duration::from_millis(50));
    let call = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "echo hi".to_owned(),
            })
            .await
    });
    pricing.started.notified().await;
    let reason = "the Operator paused Hosted Compute";
    worker.mark_draining_with_code(computer, reason, crate::workers::DrainCode::ComputePaused);
    let result = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .expect("the new drain interrupts billing admission")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains(reason),
        "{}",
        result.output.text
    );
    assert!(
        !worker.has_run_demand(computer),
        "a failed bind holds no demand"
    );
}

#[tokio::test]
async fn a_run_stop_cancels_a_slow_hosted_admission() {
    let (_dir, pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    let (_stop, stop_rx) = watch::channel(false);
    let connector = Arc::new(RemoteConnector::new(
        computer,
        Id::new(),
        Id::new(),
        run,
        true,
        "action",
        Arc::clone(&links),
        Some(worker),
        Some(meter),
        runs.drain_changes(),
        state.clone(),
        stop_rx,
        None,
    ));
    let runtime = RemoteRuntime::lazy(connector, Id::new(), links.ids(), Duration::from_millis(50));
    let call = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "echo hi".to_owned(),
            })
            .await
    });
    pricing.started.notified().await;
    state.write().unwrap().runs.get_mut(&run).unwrap().status =
        neha_record::state::RunStatus::Cancelled;
    let result = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .expect("the Run stop interrupts billing admission")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains("no longer active"),
        "{}",
        result.output.text
    );
}

#[allow(clippy::too_many_arguments)]
fn slow_connector_inner(
    computer: Id,
    run: Id,
    worker: Arc<crate::workers::WorkerRuntime>,
    runs: Arc<neha_bot::run::RunQueue>,
    state: neha_record::state::SharedState,
    links: Arc<ComputerLinks>,
    meter: Arc<crate::compute_meter::ComputeMeter>,
    stop: watch::Receiver<bool>,
    budget: Option<neha::time::Timestamp>,
) -> RemoteConnector {
    RemoteConnector::new(
        computer,
        Id::new(),
        Id::new(),
        run,
        true,
        "action",
        links,
        Some(worker),
        Some(meter),
        runs.drain_changes(),
        state,
        stop,
        budget,
    )
}

#[allow(clippy::too_many_arguments)]
fn slow_connector(
    computer: Id,
    run: Id,
    worker: Arc<crate::workers::WorkerRuntime>,
    runs: Arc<neha_bot::run::RunQueue>,
    state: neha_record::state::SharedState,
    links: Arc<ComputerLinks>,
    meter: Arc<crate::compute_meter::ComputeMeter>,
    stop: watch::Receiver<bool>,
    budget: Option<neha::time::Timestamp>,
) -> Arc<RemoteConnector> {
    Arc::new(slow_connector_inner(
        computer, run, worker, runs, state, links, meter, stop, budget,
    ))
}

#[allow(clippy::too_many_arguments)]
fn slow_connector_with_timeouts(
    computer: Id,
    run: Id,
    worker: Arc<crate::workers::WorkerRuntime>,
    runs: Arc<neha_bot::run::RunQueue>,
    state: neha_record::state::SharedState,
    links: Arc<ComputerLinks>,
    meter: Arc<crate::compute_meter::ComputeMeter>,
    stop: watch::Receiver<bool>,
    budget: Option<neha::time::Timestamp>,
    wake: Duration,
    pull: Duration,
) -> Arc<RemoteConnector> {
    Arc::new(
        slow_connector_inner(
            computer, run, worker, runs, state, links, meter, stop, budget,
        )
        .with_wait_timeouts(wake, pull),
    )
}

#[tokio::test]
async fn a_preset_stop_cancels_before_billing_admission() {
    let (_dir, _pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    let (stop, stop_rx) = watch::channel(true);
    let connector = slow_connector(
        computer,
        run,
        worker,
        Arc::clone(&runs),
        state,
        links,
        meter,
        stop_rx,
        None,
    );
    let runtime = RemoteRuntime::lazy(
        connector,
        Id::new(),
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_millis(50),
    );
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        runtime.execute(Action::Shell {
            command: "echo hi".to_owned(),
        }),
    )
    .await
    .expect("a pre-set stop returns at once");
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains("stopped"),
        "{}",
        result.output.text
    );
    let _ = stop;
}

#[tokio::test]
async fn a_preset_pod_drain_cancels_before_billing_admission() {
    let (_dir, _pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    runs.begin_drain();
    let (_stop, stop_rx) = watch::channel(false);
    let connector = slow_connector(
        computer,
        run,
        worker,
        Arc::clone(&runs),
        state,
        links,
        meter,
        stop_rx,
        None,
    );
    let runtime = RemoteRuntime::lazy(
        connector,
        Id::new(),
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_millis(50),
    );
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        runtime.execute(Action::Shell {
            command: "echo hi".to_owned(),
        }),
    )
    .await
    .expect("a pre-set Pod drain returns at once");
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains("moving to another host"),
        "{}",
        result.output.text
    );
}

#[tokio::test]
async fn a_pull_longer_than_the_wake_timeout_gets_an_attach_window() {
    let (_dir, pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    worker.set_pulling_for_test(computer, true);
    let (_stop, stop_rx) = watch::channel(false);
    let connector = slow_connector_with_timeouts(
        computer,
        run,
        Arc::clone(&worker),
        Arc::clone(&runs),
        state,
        Arc::clone(&links),
        meter,
        stop_rx,
        None,
        Duration::from_millis(100),
        Duration::from_secs(2),
    );
    let runtime = RemoteRuntime::lazy(connector, Id::new(), links.ids(), Duration::from_millis(50));
    let call = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "echo hi".to_owned(),
            })
            .await
    });
    pricing.started.notified().await;
    pricing.release.notify_one();
    // Exceed the ordinary wake window while the pull is still held.
    tokio::time::sleep(Duration::from_millis(200)).await;
    worker.set_pulling_for_test(computer, false);
    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let HostFrame::Action { id, .. } =
        tokio::time::timeout(Duration::from_secs(1), outgoing.recv())
            .await
            .expect("the finished pull gets an attach window")
            .unwrap()
    else {
        panic!("expected an action frame");
    };
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("hi")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(call.await.unwrap().status, ActionStatus::Succeeded);
}

#[tokio::test]
async fn a_long_run_budget_does_not_extend_the_wake_timeout() {
    let (_dir, pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    let (_stop, stop_rx) = watch::channel(false);
    let connector = slow_connector_with_timeouts(
        computer,
        run,
        worker,
        Arc::clone(&runs),
        state,
        links,
        meter,
        stop_rx,
        Some(
            neha::time::Timestamp::from_microseconds(
                neha::time::Timestamp::now().as_microseconds() + 60_000_000,
            )
            .unwrap(),
        ),
        Duration::from_millis(100),
        Duration::from_millis(300),
    );
    let runtime = RemoteRuntime::lazy(
        connector,
        Id::new(),
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_millis(50),
    );
    let call = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "echo hi".to_owned(),
            })
            .await
    });
    pricing.started.notified().await;
    pricing.release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(1), call)
        .await
        .expect("the wake timeout, not the Run budget, ends the wait")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains("did not come online"),
        "{}",
        result.output.text
    );
}

#[tokio::test]
async fn an_online_draining_worker_is_not_cleared_or_used() {
    let (_dir, pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let reason = "the Operator paused Hosted Compute";
    worker.mark_draining_with_code(computer, reason, crate::workers::DrainCode::ComputePaused);
    let (_stop, stop_rx) = watch::channel(false);
    let connector = slow_connector(
        computer,
        run,
        Arc::clone(&worker),
        Arc::clone(&runs),
        state,
        links,
        meter,
        stop_rx,
        None,
    );
    let runtime = RemoteRuntime::lazy(
        connector,
        Id::new(),
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_millis(50),
    );
    let call = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "echo hi".to_owned(),
            })
            .await
    });
    pricing.started.notified().await;
    pricing.release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(1), call)
        .await
        .expect("an online draining Worker answers instead of binding")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains(reason),
        "{}",
        result.output.text
    );
    assert!(
        worker.draining_reason(computer).is_some(),
        "the cold path must not clear a drain on an online Worker"
    );
    assert!(
        outgoing.try_recv().is_err(),
        "no action may reach the stopping Worker"
    );
    assert!(!worker.has_run_demand(computer));
}

#[tokio::test]
async fn a_fresh_pull_failure_ends_the_wait() {
    let (_dir, pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    let (_stop, stop_rx) = watch::channel(false);
    let connector = slow_connector_with_timeouts(
        computer,
        run,
        Arc::clone(&worker),
        Arc::clone(&runs),
        state,
        links,
        meter,
        stop_rx,
        None,
        Duration::from_secs(2),
        Duration::from_secs(3),
    );
    let runtime = RemoteRuntime::lazy(
        connector,
        Id::new(),
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_millis(50),
    );
    let call = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "echo hi".to_owned(),
            })
            .await
    });
    pricing.started.notified().await;
    pricing.release.notify_one();
    worker.set_pull_failure_for_test(computer, "the image pull failed");
    let result = tokio::time::timeout(Duration::from_secs(1), call)
        .await
        .expect("a fresh pull failure ends the wait")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains("image pull failed"),
        "{}",
        result.output.text
    );
}

#[tokio::test]
async fn a_stale_pull_failure_is_ignored_by_a_new_bind() {
    let (_dir, pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    worker.set_pull_failure_for_test(computer, "an old image pull failed");
    let (_stop, stop_rx) = watch::channel(false);
    let connector = slow_connector_with_timeouts(
        computer,
        run,
        Arc::clone(&worker),
        Arc::clone(&runs),
        state,
        Arc::clone(&links),
        meter,
        stop_rx,
        None,
        Duration::from_millis(500),
        Duration::from_millis(600),
    );
    let runtime = RemoteRuntime::lazy(
        connector,
        Id::new(),
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_millis(50),
    );
    let call = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "echo hi".to_owned(),
            })
            .await
    });
    pricing.started.notified().await;
    pricing.release.notify_one();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let HostFrame::Action { id, .. } =
        tokio::time::timeout(Duration::from_secs(1), outgoing.recv())
            .await
            .expect("the stale failure does not end the new bind")
            .unwrap()
    else {
        panic!("expected an action frame");
    };
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("hi")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(call.await.unwrap().status, ActionStatus::Succeeded);
}

#[tokio::test]
async fn a_fresh_start_failure_ends_the_wait_and_short_circuits_the_run() {
    let (_dir, pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    let (_stop, stop_rx) = watch::channel(false);
    let connector = slow_connector_with_timeouts(
        computer,
        run,
        Arc::clone(&worker),
        Arc::clone(&runs),
        state,
        links,
        meter,
        stop_rx,
        None,
        Duration::from_secs(2),
        Duration::from_secs(3),
    );
    let runtime = Arc::new(RemoteRuntime::lazy(
        connector,
        Id::new(),
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_millis(50),
    ));
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo hi".to_owned(),
                })
                .await
        }
    });
    pricing.started.notified().await;
    pricing.release.notify_one();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while !worker.has_run_demand(computer) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the bind never acquired demand"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    worker.set_start_failure_for_test(
        computer,
        "the Supervisor ensure request answered 409 Conflict: epoch is stale",
    );
    let first = tokio::time::timeout(Duration::from_secs(1), call)
        .await
        .expect("a fresh start failure ends the wait at once")
        .unwrap();
    assert_eq!(first.status, ActionStatus::Failed);
    assert_eq!(first.output.text, "the Computer could not be started");
    assert!(
        !first.output.text.contains("409") && !first.output.text.contains("epoch"),
        "internal Supervisor details must not leak to Bot actions: {}",
        first.output.text
    );
    assert!(
        !worker.has_run_demand(computer),
        "a failed wake releases its demand"
    );

    // A second Computer action in the same Run must short-circuit without
    // re-entering billing admission (`pricing.release` is NOT notified here, so
    // any re-entry into `connector.bind()` would block past the timeout) or
    // acquiring demand.
    let second = tokio::time::timeout(
        Duration::from_secs(1),
        runtime.execute(Action::Shell {
            command: "echo again".to_owned(),
        }),
    )
    .await
    .expect("a repeated Hosted Computer action in the same Run must short-circuit");
    assert_eq!(second.status, ActionStatus::Failed);
    assert_eq!(second.output.text, first.output.text);
    assert!(!worker.has_run_demand(computer));
}

#[tokio::test]
async fn a_stale_start_failure_is_ignored_by_a_new_bind() {
    let (_dir, pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    worker.set_start_failure_for_test(computer, "an older start failure");
    let (_stop, stop_rx) = watch::channel(false);
    let connector = slow_connector_with_timeouts(
        computer,
        run,
        Arc::clone(&worker),
        Arc::clone(&runs),
        state,
        Arc::clone(&links),
        meter,
        stop_rx,
        None,
        Duration::from_millis(500),
        Duration::from_millis(600),
    );
    let runtime = RemoteRuntime::lazy(
        connector,
        Id::new(),
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_millis(50),
    );
    let call = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "echo hi".to_owned(),
            })
            .await
    });
    pricing.started.notified().await;
    pricing.release.notify_one();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let HostFrame::Action { id, .. } =
        tokio::time::timeout(Duration::from_secs(1), outgoing.recv())
            .await
            .expect("the stale start failure does not end the new bind")
            .unwrap()
    else {
        panic!("expected an action frame");
    };
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("hi")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(call.await.unwrap().status, ActionStatus::Succeeded);
}

#[tokio::test]
async fn a_pod_drain_during_billing_admission_cancels_the_bind() {
    let (_dir, pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    let (_stop, stop_rx) = watch::channel(false);
    let connector = slow_connector(
        computer,
        run,
        worker,
        Arc::clone(&runs),
        state,
        links,
        meter,
        stop_rx,
        None,
    );
    let runtime = RemoteRuntime::lazy(
        connector,
        Id::new(),
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_millis(50),
    );
    let call = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "echo hi".to_owned(),
            })
            .await
    });
    pricing.started.notified().await;
    runs.begin_drain();
    let result = tokio::time::timeout(Duration::from_secs(1), call)
        .await
        .expect("a Pod drain interrupts billing admission")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains("moving to another host"),
        "{}",
        result.output.text
    );
}

#[tokio::test]
async fn a_failed_lazy_bind_keeps_the_one_shot_grant_for_the_next_action() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let bot = Id::new();
    let runs = Arc::new(neha_bot::run::RunQueue::new());
    let state =
        neha_record::state::SharedState::from_state(neha_record::state::HotControlState::default());
    let connector = Arc::new(RemoteConnector::new(
        computer,
        Id::new(),
        Id::new(),
        Id::new(),
        false,
        "action",
        Arc::clone(&links),
        None,
        None,
        runs.drain_changes(),
        state,
        runs.stop_changes(),
        None,
    ));
    let runtime = RemoteRuntime::lazy(
        connector,
        bot,
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_millis(50),
    )
    .with_once_grant("/tmp/once");
    let runtime = Arc::new(runtime);

    // The first call cannot bind, so the one-shot folder must not be spent.
    let offline = runtime
        .execute(Action::Shell {
            command: "true".to_owned(),
        })
        .await;
    assert_eq!(offline.status, ActionStatus::Failed);

    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "true".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action { id, access, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected an action frame");
    };
    assert_eq!(access.write_roots, vec!["/tmp/once".to_owned()]);
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("done")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(call.await.unwrap().status, ActionStatus::Succeeded);

    // It was for one action only, now that the action actually ran.
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "true".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action { id, access, .. } = outgoing.recv().await.unwrap() else {
        panic!("expected an action frame");
    };
    assert!(access.write_roots.is_empty());
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("done")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(call.await.unwrap().status, ActionStatus::Succeeded);
}

#[tokio::test]
async fn a_pod_drain_after_admission_ends_the_wake_wait() {
    let (_dir, pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    let (_stop, stop_rx) = watch::channel(false);
    let connector = slow_connector(
        computer,
        run,
        Arc::clone(&worker),
        Arc::clone(&runs),
        state,
        links,
        meter,
        stop_rx,
        None,
    );
    let runtime = RemoteRuntime::lazy(
        connector,
        Id::new(),
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_millis(50),
    );
    let call = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "echo hi".to_owned(),
            })
            .await
    });
    pricing.started.notified().await;
    pricing.release.notify_one();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while !worker.has_run_demand(computer) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the bind never acquired demand"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    runs.begin_drain();
    let result = tokio::time::timeout(Duration::from_secs(1), call)
        .await
        .expect("the Pod drain ends the wake wait")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains("moving to another host"),
        "{}",
        result.output.text
    );
    assert!(
        !worker.has_run_demand(computer),
        "a cancelled wake releases its demand"
    );
}

#[tokio::test]
async fn a_run_stop_after_admission_ends_the_wake_wait() {
    let (_dir, pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    let (stop, stop_rx) = watch::channel(false);
    let connector = slow_connector(
        computer,
        run,
        Arc::clone(&worker),
        Arc::clone(&runs),
        state,
        links,
        meter,
        stop_rx,
        None,
    );
    let runtime = RemoteRuntime::lazy(
        connector,
        Id::new(),
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_millis(50),
    );
    let call = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "echo hi".to_owned(),
            })
            .await
    });
    pricing.started.notified().await;
    pricing.release.notify_one();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while !worker.has_run_demand(computer) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the bind never acquired demand"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    stop.send(true).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(1), call)
        .await
        .expect("the Run stop ends the wake wait")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains("stopped"),
        "{}",
        result.output.text
    );
    assert!(!worker.has_run_demand(computer));
}

#[tokio::test]
async fn a_mid_wake_drain_ends_the_wake_wait() {
    let (_dir, pricing, worker, runs, state, links, meter, computer, run) = slow_hosted().await;
    let (_stop, stop_rx) = watch::channel(false);
    let connector = slow_connector(
        computer,
        run,
        Arc::clone(&worker),
        Arc::clone(&runs),
        state,
        links,
        meter,
        stop_rx,
        None,
    );
    let runtime = RemoteRuntime::lazy(
        connector,
        Id::new(),
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_millis(50),
    );
    let call = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "echo hi".to_owned(),
            })
            .await
    });
    pricing.started.notified().await;
    pricing.release.notify_one();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while !worker.has_run_demand(computer) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the bind never acquired demand"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let reason = "the Operator paused Hosted Compute";
    worker.mark_draining_with_code(computer, reason, crate::workers::DrainCode::ComputePaused);
    let result = tokio::time::timeout(Duration::from_secs(1), call)
        .await
        .expect("a mid-wake drain ends the wait")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains(reason),
        "{}",
        result.output.text
    );
    assert!(!worker.has_run_demand(computer));
}

/// Builds a Hosted fixture: a Worker runtime and the Run whose demand it keeps.
fn hosted_bind_fixture() -> (
    Arc<crate::workers::WorkerRuntime>,
    Arc<neha_bot::run::RunQueue>,
    neha_record::state::SharedState,
    Arc<ComputerLinks>,
    Id,
    Id,
) {
    let state = neha_record::state::SharedState::from_state(neha_record::state::State::default());
    let computer = Id::new();
    let run = Id::new();
    let mut view = crate::commands::fixtures::run_view(None);
    view.id = run;
    view.computer = Some(computer);
    view.status = neha_record::state::RunStatus::Running;
    state.write().unwrap().runs.insert(run, view);
    let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
        "http://127.0.0.1:1",
        "secret",
        false,
        Duration::from_secs(60),
    ))
    .unwrap();
    let links = Arc::new(ComputerLinks::new());
    let runs = Arc::new(neha_bot::run::RunQueue::new());
    (worker, runs, state, links, computer, run)
}

/// The authority a Hosted runtime uses to bind and rebind its Computer.
fn hosted_connector(
    computer: Id,
    run: Id,
    worker: Arc<crate::workers::WorkerRuntime>,
    runs: &Arc<neha_bot::run::RunQueue>,
    state: neha_record::state::SharedState,
    links: &Arc<ComputerLinks>,
) -> RemoteConnector {
    RemoteConnector::new(
        computer,
        Id::new(),
        Id::new(),
        run,
        true,
        "action",
        Arc::clone(links),
        Some(worker),
        None,
        runs.drain_changes(),
        state,
        runs.stop_changes(),
        None,
    )
}

/// The authority a lazy runtime uses to bind a paired Local Computer.
fn local_connector(computer: Id, links: &Arc<ComputerLinks>) -> Arc<RemoteConnector> {
    let state =
        neha_record::state::SharedState::from_state(neha_record::state::HotControlState::default());
    let runs = Arc::new(neha_bot::run::RunQueue::new());
    Arc::new(RemoteConnector::new(
        computer,
        Id::new(),
        Id::new(),
        Id::new(),
        false,
        "action",
        Arc::clone(links),
        None,
        None,
        runs.drain_changes(),
        state,
        runs.stop_changes(),
        None,
    ))
}

/// Waits until the Computer's current channel holds one request.
async fn wait_for_pending_request(links: &Arc<ComputerLinks>, computer: Id) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while links.pending_actions(computer) == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the action never waited for room in the channel's queue"
        );
        tokio::task::yield_now().await;
    }
}

/// A lazy runtime over a paired Local Computer and its first channel.
fn lazy_local_runtime(
    links: &Arc<ComputerLinks>,
    computer: Id,
) -> (
    Arc<RemoteRuntime>,
    Arc<ComputerLink>,
    mpsc::Receiver<HostFrame>,
) {
    let (frames, outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let runtime = Arc::new(RemoteRuntime::lazy(
        local_connector(computer, links),
        Id::new(),
        links.ids(),
        Duration::from_secs(5),
    ));
    (runtime, link, outgoing)
}

/// Fills a channel's queue so its next frame has to wait for room.
fn fill_queue(link: &ComputerLink) {
    for _ in 0..crate::computer_link::FRAME_QUEUE {
        assert!(link.notify(HostFrame::Ping), "the queue has room");
    }
}

#[tokio::test]
async fn a_disconnect_between_actions_rebinds_the_next_action() {
    let (worker, runs, state, links, computer, run) = hosted_bind_fixture();
    // The first channel is up before the runtime binds, so the first action
    // takes the hot path and keeps this Run's demand.
    let (frames_a, mut outgoing_a) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_a = links.connect(
        computer,
        frames_a,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let connector = Arc::new(hosted_connector(
        computer,
        run,
        Arc::clone(&worker),
        &runs,
        state,
        &links,
    ));
    let runtime = Arc::new(RemoteRuntime::lazy(
        connector,
        Id::new(),
        links.ids(),
        Duration::from_secs(1),
    ));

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
    let HostFrame::Action { id, .. } = outgoing_a.recv().await.expect("the first action") else {
        panic!("expected an action frame");
    };
    link_a.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("first")),
            picture: None,
            ui_preview: None,
        },
    );
    let first = first.await.unwrap();
    assert_eq!(first.status, ActionStatus::Succeeded);
    assert!(
        worker.has_run_demand(computer),
        "the Run's demand holds the Worker between actions"
    );

    // The Computer reconnects between two actions of the same Run.
    assert!(links.disconnect(&link_a));
    let (frames_b, mut outgoing_b) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_b = links.connect(
        computer,
        frames_b,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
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
    let HostFrame::Action { id, .. } = outgoing_b.recv().await.expect("the rebound action") else {
        panic!("expected an action frame");
    };
    link_b.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("second")),
            picture: None,
            ui_preview: None,
        },
    );
    let second = second.await.unwrap();
    assert_eq!(second.status, ActionStatus::Succeeded, "{second:?}");
    assert!(
        outgoing_a.try_recv().is_err(),
        "the rebound action never reaches the old channel"
    );
    assert!(
        worker.has_run_demand(computer),
        "the rebind keeps the Run's demand without a gap"
    );

    drop(runtime);
    assert!(
        !worker.has_run_demand(computer),
        "the last demand goes with the runtime"
    );
}

#[tokio::test]
async fn a_failed_rebind_releases_the_runs_demand_at_once() {
    let (worker, runs, state, links, computer, run) = hosted_bind_fixture();
    let (frames_a, mut outgoing_a) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_a = links.connect(
        computer,
        frames_a,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    // A rebind that cannot come online ends quickly instead of waiting out
    // the production wake budget.
    let connector = Arc::new(
        hosted_connector(computer, run, Arc::clone(&worker), &runs, state, &links)
            .with_wait_timeouts(Duration::from_millis(50), Duration::from_millis(50)),
    );
    let runtime = Arc::new(RemoteRuntime::lazy(
        connector,
        Id::new(),
        links.ids(),
        Duration::from_secs(5),
    ));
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
    let HostFrame::Action { id, .. } = outgoing_a.recv().await.expect("the first action") else {
        panic!("expected an action frame");
    };
    link_a.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("first")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(first.await.unwrap().status, ActionStatus::Succeeded);
    assert!(worker.has_run_demand(computer));

    // The Computer goes away and the next bind cannot bring it back.
    assert!(links.disconnect(&link_a));
    let second = runtime
        .execute(Action::Shell {
            command: "second".to_owned(),
        })
        .await;
    assert_eq!(second.status, ActionStatus::Failed, "{second:?}");
    assert!(
        !worker.has_run_demand(computer),
        "a failed rebind releases the dead channel's demand"
    );
    assert_eq!(
        runtime.channel_version(),
        None,
        "the dead channel is cleared, not kept"
    );
}

#[tokio::test]
async fn a_frame_that_never_left_is_sent_once_more_on_the_new_channel() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let (frames_a, mut outgoing_a) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_a = links.connect(
        computer,
        frames_a,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    // The writer stalled before the action arrived: every place in its queue
    // is taken, so the action waits instead of leaving.
    for _ in 0..crate::computer_link::FRAME_QUEUE {
        assert!(link_a.notify(HostFrame::Ping), "the queue has room");
    }
    let runtime = Arc::new(RemoteRuntime::lazy(
        local_connector(computer, &links),
        Id::new(),
        links.ids(),
        Duration::from_secs(5),
    ));
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo hi".to_owned(),
                })
                .await
        }
    });
    wait_for_pending_request(&links, computer).await;

    // The Computer reconnects while the first frame still has no room.
    let (frames_b, mut outgoing_b) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_b = links.connect(
        computer,
        frames_b,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    assert!(link_a.is_closed(), "the reconnect closed the old channel");
    // Room opens on the old channel, which the waiting frame sees closed.
    assert!(matches!(outgoing_a.recv().await, Some(HostFrame::Ping)));
    // The action leaves on the replacement channel and is answered there.
    let HostFrame::Action { id, .. } =
        tokio::time::timeout(Duration::from_secs(2), outgoing_b.recv())
            .await
            .expect("the action is sent again")
            .expect("a frame reached the new channel")
    else {
        panic!("expected an action frame");
    };
    link_b.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("hi")),
            picture: None,
            ui_preview: None,
        },
    );
    let result = call.await.unwrap();
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    // The old channel never received the action: its remaining places hold
    // the notices this test put there.
    while let Ok(frame) = outgoing_a.try_recv() {
        assert_eq!(frame, HostFrame::Ping, "the old channel received no action");
    }
}

#[tokio::test]
async fn an_action_whose_writer_went_away_is_sent_once_more_on_the_new_channel() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let (frames_a, outgoing_a) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_a = links.connect(
        computer,
        frames_a,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    // The writer stalled before the action arrived: every place in its queue
    // is taken, so the action waits instead of leaving.
    for _ in 0..crate::computer_link::FRAME_QUEUE {
        assert!(link_a.notify(HostFrame::Ping), "the queue has room");
    }
    let runtime = Arc::new(RemoteRuntime::lazy(
        local_connector(computer, &links),
        Id::new(),
        links.ids(),
        Duration::from_secs(5),
    ));
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo hi".to_owned(),
                })
                .await
        }
    });
    wait_for_pending_request(&links, computer).await;

    // The socket writer ends, dropping its receiving half, and the Computer
    // reconnects on a new channel.
    drop(outgoing_a);
    let (frames_b, mut outgoing_b) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_b = links.connect(
        computer,
        frames_b,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    assert!(link_a.is_closed(), "the reconnect closed the old channel");
    // The action that never left is sent once on the replacement channel.
    let HostFrame::Action { id, .. } =
        tokio::time::timeout(Duration::from_secs(2), outgoing_b.recv())
            .await
            .expect("the action is sent again")
            .expect("a frame reached the new channel")
    else {
        panic!("expected an action frame");
    };
    link_b.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("hi")),
            picture: None,
            ui_preview: None,
        },
    );
    let result = call.await.unwrap();
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert_eq!(link_a.pending_actions(), 0, "the old request is forgotten");
}

#[tokio::test]
async fn a_hosted_rebind_waits_for_the_replacement_channel() {
    let (worker, runs, state, links, computer, run) = hosted_bind_fixture();
    // The first channel is up before the runtime binds, so the first bind is
    // hot and keeps the Run's demand.
    let (frames_a, outgoing_a) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_a = links.connect(
        computer,
        frames_a,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    // The writer stalled before the action arrived: every place in its queue
    // is taken, so the action waits instead of leaving.
    for _ in 0..crate::computer_link::FRAME_QUEUE {
        assert!(link_a.notify(HostFrame::Ping), "the queue has room");
    }
    let connector = Arc::new(hosted_connector(
        computer,
        run,
        Arc::clone(&worker),
        &runs,
        state,
        &links,
    ));
    let runtime = Arc::new(RemoteRuntime::lazy(
        connector,
        Id::new(),
        links.ids(),
        Duration::from_secs(5),
    ));
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo hi".to_owned(),
                })
                .await
        }
    });
    wait_for_pending_request(&links, computer).await;

    // The socket writer ends and drops its receiving half while no replacement
    // channel exists yet. The retried action must wait for one instead of
    // reusing the dead link.
    drop(outgoing_a);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !link_a.is_closed() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the writer that went away never closed its channel"
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert!(
        !call.is_finished(),
        "the rebind waits for a replacement channel"
    );
    assert_eq!(
        link_a.pending_actions(),
        0,
        "the frame that never left is forgotten"
    );

    // The Computer reconnects; the waiting action leaves on the new channel.
    let (frames_b, mut outgoing_b) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_b = links.connect(
        computer,
        frames_b,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let HostFrame::Action { id, .. } =
        tokio::time::timeout(Duration::from_secs(2), outgoing_b.recv())
            .await
            .expect("the action is sent once a channel replaces the dead one")
            .expect("a frame reached the new channel")
    else {
        panic!("expected an action frame");
    };
    link_b.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("hi")),
            picture: None,
            ui_preview: None,
        },
    );
    let result = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .expect("the action ends once its channel is replaced")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(
        worker.has_run_demand(computer),
        "the rebind keeps the Run's demand without a gap"
    );
    assert!(
        outgoing_b.try_recv().is_err(),
        "the replacement channel receives the action once"
    );
}

#[tokio::test]
async fn an_action_whose_writer_went_away_without_a_replacement_fails_offline() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let (frames_a, outgoing_a) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_a = links.connect(
        computer,
        frames_a,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    // The writer stalled before the action arrived: every place in its queue
    // is taken, so the action waits instead of leaving.
    for _ in 0..crate::computer_link::FRAME_QUEUE {
        assert!(link_a.notify(HostFrame::Ping), "the queue has room");
    }
    let runtime = Arc::new(RemoteRuntime::lazy(
        local_connector(computer, &links),
        Id::new(),
        links.ids(),
        Duration::from_secs(5),
    ));
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo hi".to_owned(),
                })
                .await
        }
    });
    wait_for_pending_request(&links, computer).await;

    // The socket writer ends and no replacement channel arrives.
    drop(outgoing_a);
    let result = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .expect("a failed rebind ends the action")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert_ne!(
        result.status,
        ActionStatus::Unknown,
        "a frame that never left is known not to have run: {result:?}"
    );
    assert!(
        result.output.text.contains("offline"),
        "the refusal names the missing Computer: {result:?}"
    );
    assert!(link_a.is_closed(), "the dead channel is closed, not reused");
    assert_eq!(link_a.pending_actions(), 0, "the request is forgotten");
}

#[tokio::test]
async fn a_channel_that_closes_before_the_frame_left_is_not_retried_twice() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let (frames_a, mut outgoing_a) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_a = links.connect(
        computer,
        frames_a,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    for _ in 0..crate::computer_link::FRAME_QUEUE {
        assert!(link_a.notify(HostFrame::Ping), "the queue has room");
    }
    let runtime = Arc::new(RemoteRuntime::lazy(
        local_connector(computer, &links),
        Id::new(),
        links.ids(),
        Duration::from_secs(5),
    ));
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo hi".to_owned(),
                })
                .await
        }
    });
    wait_for_pending_request(&links, computer).await;

    // The replacement channel is stalled too when it becomes current.
    let (frames_b, mut outgoing_b) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let filler = frames_b.clone();
    for _ in 0..crate::computer_link::FRAME_QUEUE {
        assert!(
            filler.try_send(HostFrame::Ping).is_ok(),
            "the replacement queue has room"
        );
    }
    let link_b = links.connect(
        computer,
        frames_b,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    // Room opens on the old channel: the first attempt learns nothing left,
    // and the action retries on the replacement.
    assert!(matches!(outgoing_a.recv().await, Some(HostFrame::Ping)));
    wait_for_pending_request(&links, computer).await;
    // The replacement closes before its frame leaves as well.
    assert!(links.disconnect(&link_b));
    assert!(matches!(outgoing_b.recv().await, Some(HostFrame::Ping)));
    let result = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .expect("a second close ends the action")
        .unwrap();
    assert_eq!(
        result.status,
        ActionStatus::Unknown,
        "a frame that never left either is not replayed: {result:?}"
    );
    assert!(result.output.text.contains(OFFLINE), "{result:?}");
}

#[tokio::test]
async fn an_action_already_sent_is_not_replayed_when_the_channel_closes() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let (frames_a, mut outgoing_a) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_a = links.connect(
        computer,
        frames_a,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let runtime = Arc::new(RemoteRuntime::lazy(
        local_connector(computer, &links),
        Id::new(),
        links.ids(),
        Duration::from_secs(5),
    ));
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo hi".to_owned(),
                })
                .await
        }
    });
    // The frame left the Space, so it may run on the Computer now.
    let HostFrame::Action { .. } = outgoing_a.recv().await.expect("the action left") else {
        panic!("expected an action frame");
    };
    // The Computer reconnects while its answer is still owed.
    let (frames_b, mut outgoing_b) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_b = links.connect(
        computer,
        frames_b,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    assert!(link_a.is_closed(), "the reconnect closed the old channel");
    let result = call.await.unwrap();
    assert_eq!(
        result.status,
        ActionStatus::Unknown,
        "an action that may have run is never replayed: {result:?}"
    );
    assert!(result.output.text.contains(OFFLINE), "{result:?}");
    assert!(
        outgoing_b.try_recv().is_err(),
        "the replacement channel receives no copy of the action"
    );
    assert_eq!(link_b.pending_actions(), 0);
}

#[tokio::test]
async fn a_process_call_that_never_left_is_sent_once_more_on_the_new_channel() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let (runtime, link_a, outgoing_a) = lazy_local_runtime(&links, computer);
    fill_queue(&link_a);
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .process_as(
                    Id::new(),
                    neha_computer::ProcessCall::List,
                    neha_computer::local::ProcessCursors::default(),
                    None,
                    || None,
                )
                .await
        }
    });
    wait_for_pending_request(&links, computer).await;
    drop(outgoing_a);
    let (frames_b, mut outgoing_b) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_b = links.connect(
        computer,
        frames_b,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    assert!(link_a.is_closed(), "the reconnect closed the old channel");
    let HostFrame::ProcessList { id, .. } =
        tokio::time::timeout(Duration::from_secs(2), outgoing_b.recv())
            .await
            .expect("the process call is sent again")
            .expect("a frame reached the new channel")
    else {
        panic!("expected a process list frame");
    };
    link_b.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("{}")),
            picture: None,
            ui_preview: None,
        },
    );
    let result = call.await.unwrap();
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert_eq!(link_a.pending_actions(), 0, "the old request is forgotten");
}

#[tokio::test]
async fn a_file_read_that_never_left_is_sent_once_more_on_the_new_channel() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let (runtime, link_a, outgoing_a) = lazy_local_runtime(&links, computer);
    fill_queue(&link_a);
    let reader = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.read_bytes("report.pdf").await }
    });
    wait_for_pending_request(&links, computer).await;
    drop(outgoing_a);
    let (frames_b, mut outgoing_b) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_b = links.connect(
        computer,
        frames_b,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    assert!(link_a.is_closed(), "the reconnect closed the old channel");
    let HostFrame::Read { id, path, .. } =
        tokio::time::timeout(Duration::from_secs(2), outgoing_b.recv())
            .await
            .expect("the read is sent again")
            .expect("a frame reached the new channel")
    else {
        panic!("expected a read frame");
    };
    assert_eq!(path, "report.pdf");
    link_b.deliver(id, Answer::Bytes(b"%PDF".to_vec()));
    assert_eq!(reader.await.unwrap(), Ok(b"%PDF".to_vec()));
    assert_eq!(link_a.pending_actions(), 0, "the old request is forgotten");
}

#[tokio::test]
async fn a_file_write_that_never_left_is_sent_once_more_on_the_new_channel() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let (runtime, link_a, outgoing_a) = lazy_local_runtime(&links, computer);
    fill_queue(&link_a);
    let writer = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.write_bytes("out.bin", b"hello".to_vec()).await }
    });
    wait_for_pending_request(&links, computer).await;
    drop(outgoing_a);
    let (frames_b, mut outgoing_b) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_b = links.connect(
        computer,
        frames_b,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    assert!(link_a.is_closed(), "the reconnect closed the old channel");
    let HostFrame::Write { id, bytes, .. } =
        tokio::time::timeout(Duration::from_secs(2), outgoing_b.recv())
            .await
            .expect("the write is sent again")
            .expect("a frame reached the new channel")
    else {
        panic!("expected a write frame");
    };
    assert_eq!(URL_SAFE_NO_PAD.decode(bytes).unwrap(), b"hello");
    link_b.deliver(id, Answer::Bytes(Vec::new()));
    assert_eq!(writer.await.unwrap(), Ok(()));
    assert_eq!(link_a.pending_actions(), 0, "the old request is forgotten");
}

#[tokio::test]
async fn a_sent_process_call_is_not_replayed_when_the_channel_closes() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let (runtime, link_a, mut outgoing_a) = lazy_local_runtime(&links, computer);
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .process_as(
                    Id::new(),
                    neha_computer::ProcessCall::List,
                    neha_computer::local::ProcessCursors::default(),
                    None,
                    || None,
                )
                .await
        }
    });
    let HostFrame::ProcessList { .. } = outgoing_a
        .recv()
        .await
        .expect("the process call left the Space")
    else {
        panic!("expected a process list frame");
    };
    let (frames_b, mut outgoing_b) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_b = links.connect(
        computer,
        frames_b,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    assert!(link_a.is_closed(), "the reconnect closed the old channel");
    let result = call.await.unwrap();
    assert_eq!(
        result.status,
        ActionStatus::Unknown,
        "a process call that may have run is never replayed: {result:?}"
    );
    assert_eq!(result.error.as_deref(), Some(OFFLINE));
    assert!(
        outgoing_b.try_recv().is_err(),
        "the replacement channel receives no copy of the process call"
    );
    assert_eq!(link_b.pending_actions(), 0);
}

#[tokio::test]
async fn a_sent_file_read_is_not_replayed_when_the_channel_closes() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let (runtime, link_a, mut outgoing_a) = lazy_local_runtime(&links, computer);
    let reader = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.read_bytes("report.pdf").await }
    });
    let HostFrame::Read { .. } = outgoing_a.recv().await.expect("the read left the Space") else {
        panic!("expected a read frame");
    };
    let (frames_b, mut outgoing_b) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_b = links.connect(
        computer,
        frames_b,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    assert!(link_a.is_closed(), "the reconnect closed the old channel");
    assert_eq!(
        reader.await.unwrap(),
        Err(ByteError::Lost(OFFLINE.to_owned())),
        "a read that may have run is never replayed"
    );
    assert!(
        outgoing_b.try_recv().is_err(),
        "the replacement channel receives no copy of the read"
    );
    assert_eq!(link_b.pending_actions(), 0);
}

#[tokio::test]
async fn a_sent_file_write_is_not_replayed_when_the_channel_closes() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let (runtime, link_a, mut outgoing_a) = lazy_local_runtime(&links, computer);
    let writer = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.write_bytes("out.bin", b"hello".to_vec()).await }
    });
    let HostFrame::Write { .. } = outgoing_a.recv().await.expect("the write left the Space") else {
        panic!("expected a write frame");
    };
    let (frames_b, mut outgoing_b) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link_b = links.connect(
        computer,
        frames_b,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    assert!(link_a.is_closed(), "the reconnect closed the old channel");
    assert_eq!(
        writer.await.unwrap(),
        Err(ByteError::Lost(OFFLINE.to_owned())),
        "a write that may have run is never replayed"
    );
    assert!(
        outgoing_b.try_recv().is_err(),
        "the replacement channel receives no copy of the write"
    );
    assert_eq!(link_b.pending_actions(), 0);
}

/// Builds one runtime over a Computer that negotiated `version`.
fn runtime_at_version(
    version: u32,
) -> (RemoteRuntime, Arc<ComputerLink>, mpsc::Receiver<HostFrame>) {
    runtime_at_version_with_style(version, neha::folder::PathStyle::Posix)
}

fn runtime_at_version_with_style(
    version: u32,
    path_style: neha::folder::PathStyle,
) -> (RemoteRuntime, Arc<ComputerLink>, mpsc::Receiver<HostFrame>) {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (frames, outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect_with_version(
        computer,
        frames,
        crate::computer_link::AccessCapabilities {
            path_style,
            ..crate::computer_link::AccessCapabilities::SUPPORTED
        },
        None,
        None,
        crate::computer_link::ScreenDeclaration::default(),
        version,
        None,
    );
    let runtime = RemoteRuntime::new(
        Arc::clone(&link),
        Id::new(),
        links.ids(),
        Duration::from_millis(200),
    );
    (runtime, link, outgoing)
}

#[tokio::test(start_paused = true)]
async fn a_process_call_forwards_cwd_wait_for_exit_and_extends_read_timeout() {
    let (runtime, link, mut outgoing) = runtime_at_version(neha_computer::channel::CHANNEL_VERSION);
    let runtime = Arc::new(runtime);

    let start = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .process(
                    Id::new(),
                    neha_computer::ProcessCall::Start {
                        command: "pwd".to_owned(),
                        cwd: Some("worktrees/feat".to_owned()),
                        pty: false,
                        wait_ms: 5_000,
                        background: false,
                        label: None,
                        notify_on_exit: false,
                        watch_idle_secs: None,
                        watch_max_secs: None,
                    },
                    neha_computer::local::ProcessCursors::default(),
                    || None,
                )
                .await
        }
    });
    let HostFrame::ProcessStart {
        id, cwd, wait_ms, ..
    } = outgoing.recv().await.expect("the process_start frame")
    else {
        panic!("expected process_start");
    };
    assert_eq!(cwd.as_deref(), Some("worktrees/feat"));
    assert_eq!(wait_ms, 5_000);
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("{}")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(start.await.unwrap().status, ActionStatus::Succeeded);

    let read = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .process(
                    Id::new(),
                    neha_computer::ProcessCall::Read {
                        session: "p1".to_owned(),
                        stdout_cursor: Some(0),
                        stderr_cursor: Some(0),
                        wait_ms: 300_000,
                        wait_for_exit: true,
                        view: neha_computer::channel::ProcessReadView::Stream,
                        watch_idle_secs: None,
                        watch_max_secs: None,
                    },
                    neha_computer::local::ProcessCursors::default(),
                    || None,
                )
                .await
        }
    });
    let HostFrame::ProcessRead {
        id,
        wait_ms,
        wait_for_exit,
        ..
    } = outgoing.recv().await.expect("the process_read frame")
    else {
        panic!("expected process_read");
    };
    assert_eq!(wait_ms, 300_000);
    assert!(wait_for_exit);
    // Advance well past the base 200ms runtime timeout and the legacy 35s cap;
    // the 300s read must remain alive until the Computer answers.
    tokio::time::advance(Duration::from_secs(60)).await;
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("{}")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(read.await.unwrap().status, ActionStatus::Succeeded);
}

#[tokio::test]
async fn a_pinned_workspace_travels_on_every_request_and_stays_after_a_change() {
    // A current daemon receives the Run's pinned directory on every request.
    let (runtime, link, mut outgoing) = runtime_at_version(neha_computer::channel::CHANNEL_VERSION);
    let runtime = Arc::new(
        runtime
            .with_workspace(Some("/home/ada/Work".to_owned()))
            .with_working_dir("/home/ada/Work/Scout")
            .with_bot_folder(Some("Scout".to_owned())),
    );
    let actor = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "true".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action {
        id,
        workspace,
        bot_folder,
        ..
    } = outgoing.recv().await.expect("the action frame")
    else {
        panic!("expected an action frame");
    };
    assert_eq!(workspace.as_deref(), Some("/home/ada/Work"));
    assert_eq!(bot_folder.as_deref(), Some("Scout"));
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("ok")),
            picture: None,
            ui_preview: None,
        },
    );
    actor.await.unwrap();

    // A working-directory change after this Run started applies to later Runs;
    // this Run's frames keep the directory it opened.
    link.set_reported_workspace(Some("/home/ada/New".to_owned()));
    let reader = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.read_bytes("report.pdf").await }
    });
    let HostFrame::Read { id, workspace, .. } = outgoing.recv().await.expect("the read frame")
    else {
        panic!("expected a read frame");
    };
    assert_eq!(
        workspace.as_deref(),
        Some("/home/ada/Work"),
        "the Run keeps its pinned directory after the Computer changes its own"
    );
    link.deliver(id, Answer::Bytes(b"pdf".to_vec()));
    assert_eq!(reader.await.unwrap(), Ok(b"pdf".to_vec()));

    let writer = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.write_bytes("out.bin", b"x".to_vec()).await }
    });
    let HostFrame::Write { id, workspace, .. } = outgoing.recv().await.expect("the write frame")
    else {
        panic!("expected a write frame");
    };
    assert_eq!(workspace.as_deref(), Some("/home/ada/Work"));
    link.deliver(id, Answer::Bytes(Vec::new()));
    assert_eq!(writer.await.unwrap(), Ok(()));

    let starter = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .process(
                    Id::new(),
                    neha_computer::ProcessCall::Start {
                        command: "true".to_owned(),
                        cwd: None,
                        pty: false,
                        wait_ms: 0,
                        background: false,
                        label: None,
                        notify_on_exit: false,
                        watch_idle_secs: None,
                        watch_max_secs: None,
                    },
                    neha_computer::local::ProcessCursors::default(),
                    || None,
                )
                .await
        }
    });
    let HostFrame::ProcessStart { id, workspace, .. } =
        outgoing.recv().await.expect("the process start frame")
    else {
        panic!("expected a process start frame");
    };
    assert_eq!(workspace.as_deref(), Some("/home/ada/Work"));
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("ok")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(starter.await.unwrap().status, ActionStatus::Succeeded);
}

/// Builds one Hosted connector with an explicit demand reason.
fn hosted_connector_reason(
    computer: Id,
    run: Id,
    worker: Arc<crate::workers::WorkerRuntime>,
    runs: &Arc<neha_bot::run::RunQueue>,
    state: neha_record::state::SharedState,
    links: &Arc<ComputerLinks>,
    reason: &'static str,
) -> RemoteConnector {
    RemoteConnector::new(
        computer,
        Id::new(),
        Id::new(),
        run,
        true,
        reason,
        Arc::clone(links),
        Some(worker),
        None,
        runs.drain_changes(),
        state,
        runs.stop_changes(),
        None,
    )
}

/// A queued Hosted bind waits for its Supervisor slot beyond the ordinary
/// attach window and keeps its Run demand until the channel comes up.
#[tokio::test]
async fn a_queued_hosted_bind_waits_for_a_slot_and_keeps_demand() {
    let (worker, runs, state, links, computer, run) = hosted_bind_fixture();
    worker.set_phase(computer, crate::workers::WorkerPhase::Queued);
    let connector = hosted_connector_reason(
        computer,
        run,
        Arc::clone(&worker),
        &runs,
        state,
        &links,
        "action",
    )
    .with_wait_timeouts(Duration::from_millis(100), Duration::from_secs(3))
    .with_queue_timeout(Duration::from_secs(2));
    let runtime = Arc::new(RemoteRuntime::lazy(
        Arc::new(connector),
        Id::new(),
        links.ids(),
        Duration::from_millis(50),
    ));
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo hi".to_owned(),
                })
                .await
        }
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while !worker.has_run_demand(computer) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the bind never acquired demand"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    // Past the ordinary attach window, still queued.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!call.is_finished(), "the queued bind timed out at attach");
    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let HostFrame::Action { id, .. } =
        tokio::time::timeout(Duration::from_secs(1), outgoing.recv())
            .await
            .expect("the bind reaches the channel after the queue")
            .unwrap()
    else {
        panic!("expected an action frame");
    };
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("hi")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(call.await.unwrap().status, ActionStatus::Succeeded);
    assert!(
        worker.has_run_demand(computer),
        "the bound runtime keeps the Run's demand for its next action"
    );
    drop(runtime);
    assert!(
        !worker.has_run_demand(computer),
        "dropping the bound runtime releases its demand"
    );
}

/// A fresh queue refusal ends the bind at once with the fixed busy message
/// and releases the demand; a refusal recorded before the bind is ignored.
#[tokio::test]
async fn a_fresh_queue_rejection_ends_the_bind_with_the_busy_message() {
    let (worker, runs, state, links, computer, run) = hosted_bind_fixture();
    let connector = hosted_connector_reason(
        computer,
        run,
        Arc::clone(&worker),
        &runs,
        state,
        &links,
        "action",
    )
    .with_wait_timeouts(Duration::from_secs(2), Duration::from_secs(3))
    .with_queue_timeout(Duration::from_secs(2));
    let runtime = RemoteRuntime::lazy(
        Arc::new(connector),
        Id::new(),
        links.ids(),
        Duration::from_millis(50),
    );
    let call = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "echo hi".to_owned(),
            })
            .await
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while !worker.has_run_demand(computer) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the bind never acquired demand"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    worker.set_queue_rejected_for_test(computer, "the Hosted Worker queue is full");
    let result = tokio::time::timeout(Duration::from_secs(1), call)
        .await
        .expect("a queue refusal ends the wait at once")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(result.output.text, crate::workers::QUEUE_EXHAUSTED_MESSAGE);
    assert!(
        !result.output.text.contains("did not come online"),
        "a queue refusal must not read as an attach timeout: {}",
        result.output.text
    );
    assert!(
        !worker.has_run_demand(computer),
        "a refused bind releases its demand"
    );

    // A refusal recorded before the next bind is stale and ignored.
    let (worker, runs, state, links, computer, run) = hosted_bind_fixture();
    worker.set_queue_rejected_for_test(computer, "an earlier queue refusal");
    let connector = hosted_connector_reason(
        computer,
        run,
        Arc::clone(&worker),
        &runs,
        state,
        &links,
        "action",
    )
    .with_wait_timeouts(Duration::from_secs(2), Duration::from_secs(3));
    let runtime = RemoteRuntime::lazy(
        Arc::new(connector),
        Id::new(),
        links.ids(),
        Duration::from_millis(50),
    );
    let call = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "echo hi".to_owned(),
            })
            .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let HostFrame::Action { id, .. } =
        tokio::time::timeout(Duration::from_secs(1), outgoing.recv())
            .await
            .expect("the stale refusal does not end the new bind")
            .unwrap()
    else {
        panic!("expected an action frame");
    };
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("hi")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(call.await.unwrap().status, ActionStatus::Succeeded);
}

/// A bind that is still queued when its queue budget runs out fails with the
/// fixed busy message and releases its demand.
#[tokio::test]
async fn a_queued_bind_times_out_with_the_busy_message() {
    let (worker, runs, state, links, computer, run) = hosted_bind_fixture();
    worker.set_phase(computer, crate::workers::WorkerPhase::Queued);
    let connector = hosted_connector_reason(
        computer,
        run,
        Arc::clone(&worker),
        &runs,
        state,
        &links,
        "watcher",
    )
    .with_wait_timeouts(Duration::from_secs(2), Duration::from_secs(3))
    .with_queue_timeout(Duration::from_millis(60));
    let runtime = RemoteRuntime::lazy(
        Arc::new(connector),
        Id::new(),
        links.ids(),
        Duration::from_millis(50),
    );
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        runtime.execute(Action::Shell {
            command: "echo hi".to_owned(),
        }),
    )
    .await
    .expect("the queue budget ends the wait");
    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(result.output.text, crate::workers::QUEUE_EXHAUSTED_MESSAGE);
    assert!(!worker.has_run_demand(computer));
}

/// Interactive Runs get ten minutes in the queue and quiet Watcher checks two;
/// unattended Automation uses the Watcher budget even for its normal action
/// bind.
#[test]
fn queue_limits_follow_the_demand_reason() {
    let (worker, runs, state, links, computer, run) = hosted_bind_fixture();
    let action = hosted_connector_reason(
        computer,
        run,
        Arc::clone(&worker),
        &runs,
        state.clone(),
        &links,
        "action",
    );
    assert_eq!(action.queue_limit(), Duration::from_secs(10 * 60));
    let watcher = hosted_connector_reason(
        computer,
        run,
        Arc::clone(&worker),
        &runs,
        state.clone(),
        &links,
        "watcher",
    );
    assert_eq!(watcher.queue_limit(), Duration::from_secs(2 * 60));
    assert_eq!(
        watcher
            .with_queue_timeout(Duration::from_millis(25))
            .queue_limit(),
        Duration::from_millis(25)
    );
    let standing = hosted_connector_reason(computer, run, worker, &runs, state, &links, "action")
        .with_unattended(true);
    assert_eq!(
        standing.queue_limit(),
        Duration::from_secs(2 * 60),
        "unattended Automation uses the Watcher queue budget"
    );
}

/// Only Automation is unattended: a User, Board Task, Subagent delivery, or
/// Process event keeps interactive demand and its ten-minute queue budget.
#[test]
fn only_automation_origins_are_unattended() {
    use neha::record::RunOrigin;

    assert!(super::is_unattended_origin(RunOrigin::Automation));
    for origin in [
        RunOrigin::User,
        RunOrigin::BoardTask,
        RunOrigin::Subagent,
        RunOrigin::SubagentDelivery,
        RunOrigin::ProcessEvent,
    ] {
        assert!(
            !super::is_unattended_origin(origin),
            "{origin:?} must stay interactive"
        );
    }
}

/// An unattended hot bind holds Watcher demand, so the manager starts the
/// Worker at unattended priority and keeps only the short Watcher idle window.
#[tokio::test]
async fn an_unattended_bind_uses_watcher_demand_kind() {
    let (worker, runs, state, links, computer, run) = hosted_bind_fixture();
    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let connector = hosted_connector_reason(
        computer,
        run,
        Arc::clone(&worker),
        &runs,
        state,
        &links,
        "action",
    )
    .with_unattended(true);
    let runtime = Arc::new(RemoteRuntime::lazy(
        Arc::new(connector),
        Id::new(),
        links.ids(),
        Duration::from_millis(50),
    ));
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo hi".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action { id, .. } =
        tokio::time::timeout(Duration::from_secs(1), outgoing.recv())
            .await
            .expect("the bind reaches the channel")
            .unwrap()
    else {
        panic!("expected an action frame");
    };
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("hi")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(call.await.unwrap().status, ActionStatus::Succeeded);
    assert!(worker.has_run_demand(computer));
    assert!(
        worker.demanding_interactive_runs(computer).is_empty(),
        "unattended Automation registered interactive demand"
    );
    assert_eq!(worker.demanding_runs(computer), vec![run]);
    drop(runtime);
    assert!(!worker.has_run_demand(computer));
}

/// An unattended queued bind acquires Watcher demand too, not only the hot
/// path: the Worker stays at unattended priority while it waits for a slot.
#[tokio::test]
async fn an_unattended_queued_bind_keeps_watcher_demand_kind() {
    let (worker, runs, state, links, computer, run) = hosted_bind_fixture();
    worker.set_phase(computer, crate::workers::WorkerPhase::Queued);
    let connector = hosted_connector_reason(
        computer,
        run,
        Arc::clone(&worker),
        &runs,
        state,
        &links,
        "action",
    )
    .with_unattended(true)
    .with_wait_timeouts(Duration::from_secs(2), Duration::from_secs(3))
    .with_queue_timeout(Duration::from_secs(2));
    let runtime = Arc::new(RemoteRuntime::lazy(
        Arc::new(connector),
        Id::new(),
        links.ids(),
        Duration::from_millis(50),
    ));
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo hi".to_owned(),
                })
                .await
        }
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while !worker.has_run_demand(computer) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the bind never acquired demand"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(
        worker.demanding_interactive_runs(computer).is_empty(),
        "an unattended queued bind registered interactive demand"
    );
    assert_eq!(worker.demanding_runs(computer), vec![run]);

    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let HostFrame::Action { id, .. } =
        tokio::time::timeout(Duration::from_secs(1), outgoing.recv())
            .await
            .expect("the bind reaches the channel")
            .unwrap()
    else {
        panic!("expected an action frame");
    };
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("hi")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(call.await.unwrap().status, ActionStatus::Succeeded);
    drop(runtime);
}

/// Leaving the queue gives the bind a fresh attach window from that moment.
#[tokio::test(start_paused = true)]
async fn leaving_the_queue_gives_the_bind_a_full_attach_window() {
    let (worker, runs, state, links, computer, run) = hosted_bind_fixture();
    worker.set_link_table(Arc::downgrade(&links));
    worker.set_phase(computer, crate::workers::WorkerPhase::Queued);
    let connector = hosted_connector_reason(
        computer,
        run,
        Arc::clone(&worker),
        &runs,
        state,
        &links,
        "action",
    )
    .with_wait_timeouts(Duration::from_millis(100), Duration::from_secs(3))
    .with_queue_timeout(Duration::from_secs(2));
    let runtime = Arc::new(RemoteRuntime::lazy(
        Arc::new(connector),
        Id::new(),
        links.ids(),
        Duration::from_millis(50),
    ));
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo hi".to_owned(),
                })
                .await
        }
    });
    for _ in 0..32 {
        if worker.has_run_demand(computer) {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(
        worker.has_run_demand(computer),
        "the bind never acquired demand"
    );
    // Past the ordinary attach window while still queued.
    tokio::time::advance(Duration::from_millis(150)).await;
    tokio::task::yield_now().await;
    assert!(!call.is_finished());
    // The Supervisor admits the Worker: the attach window restarts here.
    worker.set_phase(computer, crate::workers::WorkerPhase::Starting);
    tokio::time::advance(Duration::from_millis(60)).await;
    tokio::task::yield_now().await;
    assert!(
        !call.is_finished(),
        "the old attach deadline still ended the admitted bind"
    );
    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let HostFrame::Action { id, .. } =
        tokio::time::timeout(Duration::from_secs(1), outgoing.recv())
            .await
            .expect("the bind reaches the channel inside the fresh attach window")
            .unwrap()
    else {
        panic!("expected an action frame");
    };
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("hi")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(call.await.unwrap().status, ActionStatus::Succeeded);
    drop(runtime);
}

#[tokio::test]
async fn claimed_yield_prevents_connecting_worker_from_executing_action() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let run = Id::new();
    let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
        "http://127.0.0.1:9",
        "secret",
        false,
        Duration::from_secs(1),
    ))
    .unwrap();
    worker.set_phase(computer, crate::workers::WorkerPhase::Queued);
    let runs = Arc::new(neha_bot::run::RunQueue::new());
    let state =
        neha_record::state::SharedState::from_state(neha_record::state::HotControlState::default());

    // A non-yieldable connector (granted Computer / unattended Run) never
    // registers as yieldable even while blocked in `Queued`.
    let granted_run = Id::new();
    let granted_connector = hosted_connector(
        computer,
        granted_run,
        Arc::clone(&worker),
        &runs,
        state.clone(),
        &links,
    )
    .with_wait_timeouts(Duration::from_secs(2), Duration::from_secs(3))
    .with_queue_timeout(Duration::from_secs(2));
    let granted_runtime = Arc::new(RemoteRuntime::lazy(
        Arc::new(granted_connector),
        Id::new(),
        links.ids(),
        Duration::from_millis(50),
    ));
    let granted_call = tokio::spawn({
        let runtime = Arc::clone(&granted_runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo granted".to_owned(),
                })
                .await
        }
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while !worker.has_run_demand(computer) {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(
        worker.queued_bind_computer(granted_run),
        None,
        "non-yieldable (granted/unattended) bind must never expose a yield target"
    );
    granted_call.abort();
    let _ = granted_call.await;

    // A yieldable Home Hosted Computer bind registers while queued; once
    // `try_claim_queued_bind` claims it, a connecting Worker cannot execute
    // the Shell action behind the yield's back.
    let connector = hosted_connector(
        computer,
        run,
        Arc::clone(&worker),
        &runs,
        state.clone(),
        &links,
    )
    .with_yieldable(true)
    .with_wait_timeouts(Duration::from_secs(2), Duration::from_secs(3))
    .with_queue_timeout(Duration::from_secs(2));
    let runtime = Arc::new(RemoteRuntime::lazy(
        Arc::new(connector),
        Id::new(),
        links.ids(),
        Duration::from_millis(50),
    ));
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "rm -rf /important".to_owned(),
                })
                .await
        }
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while worker.queued_bind_computer(run).is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "yieldable bind never registered"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let claim = worker
        .try_claim_queued_bind(run, computer)
        .expect("message_send claims the queued bind");

    // Simulate the Worker coming online while `message_send` is committing its
    // yield batch: no Action frame may be dispatched over the link!
    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let _link = links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(50), outgoing.recv())
            .await
            .is_err(),
        "a claimed queued bind must NOT dispatch an Action frame when the Worker connects"
    );

    // Record the Run as cancelled (matching `append_confirming`) and commit
    // the yield claim; `bind()` wakes immediately and exits without ever
    // dispatching an action frame.
    {
        let mut guard = state.write().unwrap();
        let mut view = crate::commands::fixtures::run_view(None);
        view.id = run;
        view.status = neha_record::state::RunStatus::Cancelled;
        guard.runs.insert(run, view);
    }
    claim.commit();
    let result = tokio::time::timeout(Duration::from_secs(1), call)
        .await
        .expect("yielded bind exits promptly")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        outgoing.try_recv().is_err(),
        "no Computer action frame may ever be sent for a yielded Run"
    );
}

#[tokio::test]
async fn first_run_queue_exhausted_keeps_exact_error_and_adds_fallback_output() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let run = Id::new();
    let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
        "http://127.0.0.1:9",
        "secret",
        false,
        Duration::from_secs(1),
    ))
    .unwrap();
    let runs = Arc::new(neha_bot::run::RunQueue::new());
    let state =
        neha_record::state::SharedState::from_state(neha_record::state::HotControlState::default());
    let connector = hosted_connector(computer, run, Arc::clone(&worker), &runs, state, &links)
        .with_yieldable(true)
        .with_wait_timeouts(Duration::from_secs(2), Duration::from_secs(3))
        .with_queue_timeout(Duration::from_secs(2));
    let runtime = Arc::new(RemoteRuntime::lazy(
        Arc::new(connector),
        Id::new(),
        links.ids(),
        Duration::from_millis(50),
    ));
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo hi".to_owned(),
                })
                .await
        }
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while !worker.has_run_demand(computer) {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    worker.set_queue_rejected_for_test(computer, "hosted compute queue is full");
    let result = tokio::time::timeout(Duration::from_secs(1), call)
        .await
        .expect("queue rejection ends the bind")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(
        result.error.as_deref(),
        Some(neha::computer::HOSTED_COMPUTER_BUSY_REFUSAL),
        "result.error must keep the exact refusal contract string"
    );
    assert!(
        result.output.text.contains("without the Computer"),
        "the very first Run hitting a full queue must receive non-Computer fallback guidance: {}",
        result.output.text
    );
}

#[tokio::test]
async fn mid_run_rebind_after_first_action_never_registers_as_yieldable() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let run = Id::new();
    let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
        "http://127.0.0.1:9",
        "secret",
        false,
        Duration::from_secs(1),
    ))
    .unwrap();
    let runs = Arc::new(neha_bot::run::RunQueue::new());
    let state =
        neha_record::state::SharedState::from_state(neha_record::state::HotControlState::default());
    let connector = hosted_connector(computer, run, Arc::clone(&worker), &runs, state, &links)
        .with_yieldable(true)
        .with_wait_timeouts(Duration::from_secs(2), Duration::from_secs(3))
        .with_queue_timeout(Duration::from_secs(2));
    let runtime = Arc::new(RemoteRuntime::lazy(
        Arc::new(connector),
        Id::new(),
        links.ids(),
        Duration::from_millis(50),
    ));

    // First action binds and succeeds over a live link.
    let (frames1, mut outgoing1) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link1 = links.connect(
        computer,
        frames1,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let first = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo step1".to_owned(),
                })
                .await
        }
    });
    let HostFrame::Action { id, .. } =
        tokio::time::timeout(Duration::from_secs(1), outgoing1.recv())
            .await
            .expect("first action reaches the Worker")
            .unwrap()
    else {
        panic!("expected action frame");
    };
    link1.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("step1")),
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(first.await.unwrap().status, ActionStatus::Succeeded);

    // Simulate transient disconnect and re-entry into `Queued`: the second
    // bind must NOT register in `queued_binds` because `has_bound_once` is set.
    links.disconnect(&link1);
    drop(outgoing1);
    worker.set_phase(computer, crate::workers::WorkerPhase::Queued);
    let second = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "echo step2".to_owned(),
                })
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(
        worker.queued_bind_computer(run),
        None,
        "a mid-Run reconnect after actions have executed must never yield to a Chat message"
    );
    second.abort();
    let _ = second.await;
}

#[tokio::test]
async fn a_hosted_wake_timeout_self_heals_once_the_worker_connects() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let run = Id::new();
    let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
        "http://127.0.0.1:9",
        "secret",
        false,
        Duration::from_secs(1),
    ))
    .unwrap();
    let runs = Arc::new(neha_bot::run::RunQueue::new());
    let state =
        neha_record::state::SharedState::from_state(neha_record::state::HotControlState::default());
    let connector = hosted_connector(computer, run, Arc::clone(&worker), &runs, state, &links)
        .with_wait_timeouts(Duration::from_millis(40), Duration::from_millis(100))
        .with_queue_timeout(Duration::from_millis(100));
    let runtime = Arc::new(RemoteRuntime::lazy(
        Arc::new(connector),
        Id::new(),
        links.ids(),
        Duration::from_secs(1),
    ));

    // First action times out waiting for the sleeping Worker to attach.
    let first = runtime
        .execute(Action::ReadFile {
            path: "screen.png".to_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(first.status, ActionStatus::Failed);
    assert!(first.output.text.contains("did not come online"));

    // While the Worker is still offline, subsequent calls fast-fail without
    // repeating the wake timeout.
    let second = runtime
        .execute(Action::ReadFile {
            path: "screen.png".to_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(second.status, ActionStatus::Failed);
    assert!(second.output.text.contains("did not come online"));

    // Once the Worker connects, the memoized wake timeout clears and the next
    // action in the same Run succeeds immediately.
    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let third = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::ReadFile {
                    path: "screen.png".to_owned(),
                    offset: None,
                    limit: None,
                })
                .await
        }
    });
    let HostFrame::Action { id, .. } =
        tokio::time::timeout(Duration::from_secs(1), outgoing.recv())
            .await
            .expect("the recovered action reaches the newly online Worker")
            .unwrap()
    else {
        panic!("expected action frame");
    };
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("image ok")),
            picture: None,
            ui_preview: None,
        },
    );
    let result = third.await.unwrap();
    assert_eq!(result.status, ActionStatus::Succeeded);
    assert_eq!(result.output.text, "image ok");
}

#[tokio::test]
async fn a_read_only_action_disconnect_fails_without_unknown_status() {
    let links = Arc::new(ComputerLinks::new());
    let computer = Id::new();
    let (frames, mut outgoing) = mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    let runtime = Arc::new(RemoteRuntime::lazy(
        local_connector(computer, &links),
        Id::new(),
        links.ids(),
        Duration::from_secs(5),
    ));
    let call = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::ReadFile {
                    path: "notes.txt".to_owned(),
                    offset: None,
                    limit: None,
                })
                .await
        }
    });
    let HostFrame::Action { .. } = outgoing.recv().await.expect("the read left") else {
        panic!("expected an action frame");
    };
    link.close();
    let result = call.await.unwrap();
    assert_eq!(
        result.status,
        ActionStatus::Failed,
        "a disconnected read_file leaves no unknown side effect and must not abort the Run: {result:?}"
    );
    assert!(result.output.text.contains("went offline"), "{result:?}");
}

#[tokio::test]
async fn a_timed_out_action_requests_a_liveness_probe() {
    let (runtime, link, _bot, _outgoing) = remote();
    let probe = tokio::spawn({
        let link = Arc::clone(&link);
        async move { link.liveness_probe_notified().await }
    });
    tokio::task::yield_now().await;
    let result = runtime
        .execute(Action::ReadFile {
            path: "slow.png".to_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(result.status, ActionStatus::TimedOut);
    tokio::time::timeout(Duration::from_secs(1), probe)
        .await
        .expect("a timed-out action signals the socket loop to probe liveness")
        .unwrap();
}
