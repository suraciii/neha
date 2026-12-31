//! `neha chat send --json` output through the built CLI.

use super::*;

use neha::id::Id;

/// A Chat Run view in the state a fake Space reports.
fn run_view(
    run: Id,
    chat: Id,
    bot: Id,
    status: &str,
    reply: Option<Id>,
    error: Option<&str>,
) -> serde_json::Value {
    let mut view = finished_run_view(run, reply.unwrap_or_default());
    view["chat"] = json!(chat);
    view["bot"] = json!(bot);
    view["status"] = json!(status);
    if reply.is_none() {
        view["reply"] = serde_json::Value::Null;
    }
    view["error"] = json!(error);
    view
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_send_json_reports_the_message_run_status_and_reply() {
    use neha::surface::CommandCall;

    let bot = Id::new();
    let chat = Id::new();
    let run_id = Id::new();
    let message = Id::new();
    let reply = Id::new();
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::MessageSend(send) => {
            assert_eq!(send.chat, chat, "the send reaches the Chat");
            assert_eq!(send.text, "summarize the commits");
            Ok(json!({
                "message": message,
                "sender": Id::new(),
                "targets": [{"kind": "queued", "bot": bot, "run": run_id, "position": 1}],
            }))
        }
        CommandCall::RunShow { run: asked } if asked == run_id => {
            Ok(run_view(run_id, chat, bot, "succeeded", Some(reply), None))
        }
        CommandCall::ChatRead {
            message: Some(id), ..
        } => {
            assert_eq!(id, reply);
            Ok(json!({
                "messages": [message_view(reply, "Two commits landed today.")],
                "has_more": false,
            }))
        }
        CommandCall::ChatRead { .. } => Ok(json!({"messages": [], "has_more": false})),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let output = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &chat.to_string(),
            "summarize the commits",
            "--json",
        ],
    );
    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(value["message_id"], json!(message));
    assert_eq!(value["run_id"], json!(run_id));
    assert_eq!(value["status"], "succeeded");
    assert_eq!(value["reply_text"], "Two commits landed today.");
    assert_eq!(value["waiting"], false);
    assert!(value.get("error").is_none(), "{value}");
    assert_eq!(value["runs"][0]["run_id"], json!(run_id));
    assert_eq!(value["runs"][0]["bot"], json!(bot));
    assert_eq!(value["runs"][0]["status"], "succeeded");
    assert_eq!(value["runs"][0]["reply_text"], "Two commits landed today.");
    assert_eq!(value["runs"][0]["waiting"], false);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_send_json_no_wait_does_not_follow_the_run() {
    use neha::surface::CommandCall;

    let bot = Id::new();
    let chat = Id::new();
    let run_id = Id::new();
    let message = Id::new();
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::MessageSend(_) => Ok(json!({
            "message": message,
            "sender": Id::new(),
            "targets": [{"kind": "queued", "bot": bot, "run": run_id, "position": 2}],
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("--no-wait must not call {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let output = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &chat.to_string(),
            "hello",
            "--no-wait",
            "--json",
        ],
    );
    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(value["message_id"], json!(message));
    assert_eq!(value["run_id"], json!(run_id));
    assert_eq!(value["status"], "queued");
    assert_eq!(value["reply_text"], serde_json::Value::Null);
    assert_eq!(value["waiting"], false);
    assert_eq!(value["runs"][0]["run_id"], json!(run_id));
    assert_eq!(value["runs"][0]["status"], "queued");
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_send_json_stops_at_a_waiting_run() {
    use neha::surface::CommandCall;

    let bot = Id::new();
    let chat = Id::new();
    let run_id = Id::new();
    let message = Id::new();
    let approval = Id::new();
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::MessageSend(_) => Ok(json!({
            "message": message,
            "sender": Id::new(),
            "targets": [{"kind": "queued", "bot": bot, "run": run_id, "position": 1}],
        })),
        CommandCall::RunShow { run: asked } if asked == run_id => {
            let mut view = run_view(run_id, chat, bot, "waiting", None, None);
            view["approval"] = json!(approval);
            Ok(view)
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let output = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &chat.to_string(),
            "hello",
            "--json",
        ],
    );
    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(value["message_id"], json!(message));
    assert_eq!(value["run_id"], json!(run_id));
    assert_eq!(value["status"], "waiting");
    assert_eq!(value["reply_text"], serde_json::Value::Null);
    assert_eq!(value["waiting"], true);
    assert_eq!(value["runs"][0]["status"], "waiting");
    assert_eq!(value["runs"][0]["waiting"], true);
    assert_eq!(value["runs"][0]["approval"], json!(approval));
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_send_json_reports_a_failed_run_and_exits_nonzero() {
    use neha::surface::CommandCall;

    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let message = Id::new();
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::MessageSend(_) => Ok(json!({
            "message": message,
            "sender": Id::new(),
            "targets": [{"kind": "queued", "bot": bot, "run": run, "position": 1}],
        })),
        CommandCall::RunShow { run: asked } if asked == run => Ok(run_view(
            run,
            chat,
            bot,
            "failed",
            None,
            Some("the fake Provider failed"),
        )),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let output = cli(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &chat.to_string(),
            "hello",
            "--json",
        ],
    );
    assert!(
        !output.status.success(),
        "a failed Run still fails the command"
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["message_id"], json!(message));
    assert_eq!(value["run_id"], json!(run));
    assert_eq!(value["status"], "failed");
    assert_eq!(value["reply_text"], serde_json::Value::Null);
    assert_eq!(value["waiting"], false);
    assert_eq!(value["error"], "the fake Provider failed");
    assert_eq!(value["runs"][0]["status"], "failed");
    assert_eq!(value["runs"][0]["error"], "the fake Provider failed");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("the fake Provider failed"), "{stderr}");
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_send_json_lists_every_resumed_run() {
    use neha::surface::CommandCall;

    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let first = Id::new();
    let second = Id::new();
    let first_reply = Id::new();
    let second_reply = Id::new();
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::MessageSend(_) => Ok(json!({
            "message": message,
            "sender": Id::new(),
            "targets": [
                {"kind": "answered", "bot": bot, "run": first, "question": Id::new()},
                {"kind": "answered", "bot": bot, "run": second, "question": Id::new()},
            ],
        })),
        CommandCall::RunShow { run } if run == first => Ok(run_view(
            first,
            chat,
            bot,
            "succeeded",
            Some(first_reply),
            None,
        )),
        CommandCall::RunShow { run } if run == second => Ok(run_view(
            second,
            chat,
            bot,
            "succeeded",
            Some(second_reply),
            None,
        )),
        CommandCall::ChatRead {
            message: Some(id), ..
        } if id == first_reply => Ok(json!({
            "messages": [message_view(first_reply, "first done")],
            "has_more": false,
        })),
        CommandCall::ChatRead {
            message: Some(id), ..
        } if id == second_reply => Ok(json!({
            "messages": [message_view(second_reply, "second done")],
            "has_more": false,
        })),
        CommandCall::ChatRead { .. } => Ok(json!({"messages": [], "has_more": false})),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let output = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &chat.to_string(),
            "answer",
            "--json",
        ],
    );
    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(value["message_id"], json!(message));
    assert_eq!(value["run_id"], serde_json::Value::Null);
    assert_eq!(value["status"], "completed");
    assert_eq!(value["reply_text"], serde_json::Value::Null);
    assert_eq!(value["waiting"], false);
    let runs = value["runs"].as_array().expect("the runs array");
    assert_eq!(runs.len(), 2, "{value}");
    assert_eq!(runs[0]["run_id"], json!(first));
    assert_eq!(runs[0]["status"], "succeeded");
    assert_eq!(runs[0]["reply_text"], "first done");
    assert_eq!(runs[1]["run_id"], json!(second));
    assert_eq!(runs[1]["status"], "succeeded");
    assert_eq!(runs[1]["reply_text"], "second done");
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_send_json_group_reads_its_reply_from_the_conversation() {
    use neha::surface::CommandCall;

    let bot = Id::new();
    let group = Id::new();
    let run_id = Id::new();
    let message = Id::new();
    let reply = Id::new();
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::MessageSend(send) => {
            assert_eq!(send.chat, group, "a Group send reaches the Group");
            Ok(json!({
                "message": message,
                "sender": Id::new(),
                "targets": [{"kind": "queued", "bot": bot, "run": run_id, "position": 1}],
            }))
        }
        CommandCall::RunShow { run: asked } if asked == run_id => {
            Ok(run_view(run_id, group, bot, "succeeded", Some(reply), None))
        }
        CommandCall::ConversationRead {
            message: Some(id), ..
        } => {
            assert_eq!(id, reply);
            Ok(json!({
                "messages": [message_view(reply, "Group reply.")],
                "has_more": false,
            }))
        }
        CommandCall::ConversationRead { .. } => Ok(json!({"messages": [], "has_more": false})),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let output = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--group",
            &group.to_string(),
            "hello",
            "--json",
        ],
    );
    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(value["message_id"], json!(message));
    assert_eq!(value["run_id"], json!(run_id));
    assert_eq!(value["status"], "succeeded");
    assert_eq!(value["reply_text"], "Group reply.");
    assert_eq!(value["waiting"], false);
    assert_eq!(value["runs"][0]["bot"], json!(bot));
    assert_eq!(value["runs"][0]["reply_text"], "Group reply.");
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn thread_list_without_a_container_asks_for_a_group_or_board() {
    let (url, _commands, space) = fake_space(|_| Ok(json!({})));
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let output = cli(&home, &credential, &["thread", "list"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("choose a Group or --board"),
        "unexpected stderr: {stderr}"
    );
    space.abort();
}

#[test]
fn bot_shell_thread_list_and_read_reject_group_and_board_with_builtin_guidance() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("credential.json");
    let group = Id::new();
    let thread = Id::new();
    let environment = [
        ("NEHA_BOT_TOKEN", "run-token"),
        ("NEHA_SPACE_URL", "http://127.0.0.1:1"),
        ("NEHA_CHAT", "0190a5d0-0000-7000-8000-000000000001"),
    ];
    for arguments in [
        vec!["thread", "list", &group.to_string()],
        vec!["thread", "list", "--group", &group.to_string()],
        vec!["thread", "list", "--board", &group.to_string()],
        vec![
            "thread",
            "read",
            &thread.to_string(),
            "--group",
            &group.to_string(),
        ],
        vec![
            "thread",
            "read",
            &thread.to_string(),
            "--board",
            &group.to_string(),
        ],
    ] {
        let output = cli_with_env(&home, &credential, &arguments, &environment);
        assert!(!output.status.success(), "{arguments:?} must be refused");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("built-in group_read"),
            "{arguments:?}: {stderr}"
        );
    }
}
