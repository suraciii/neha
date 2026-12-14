//! Background-process commands: listing, reading the screen or stream, and
//! stopping.

use super::*;

use neha::id::Id;
use neha::surface::{
    CommandCall, ProcessSessionListResult, ProcessSessionSnapshot, ProcessSessionStatus,
    ProcessSessionView,
};

/// One process row the caller may inspect.
fn full_item(computer: Id, bot: Id, chat: Id, thread: Option<Id>) -> serde_json::Value {
    serde_json::json!({
        "session_id": "session-1",
        "computer": computer,
        "bot": bot,
        "status": "running",
        "can_inspect": true,
        "can_stop": true,
        "chat": chat,
        "thread": thread,
        "label": "dev server",
        "command": "npm run dev",
        "cwd": "/home/ada/app",
        "pty": true,
        "watch_armed": false,
    })
}

/// The resource line a Computer's owner sees for another User's process.
///
/// The Space never sends the label, command, or working directory of a
/// redacted row; a buggy answer must not make the CLI print them either.
fn redacted_item(computer: Id, bot: Id) -> serde_json::Value {
    serde_json::json!({
        "session_id": "session-2",
        "computer": computer,
        "bot": bot,
        "status": "exited",
        "exit_code": 7,
        "can_inspect": false,
        "can_stop": true,
        "label": "secret label",
        "command": "secret-command --token abc",
        "cwd": "/home/other/secret",
    })
}

/// The list answer that names the one process `show` may read.
fn listed(computer: Id, bot: Id, pty: bool) -> serde_json::Value {
    let mut item = full_item(computer, bot, Id::new(), None);
    item["pty"] = serde_json::json!(pty);

    serde_json::json!({ "sessions": [item] })
}

/// The snapshot one inspect answer reports for a pipe process's stream.
fn stream_snapshot(computer: Id, bot: Id, text: &str) -> serde_json::Value {
    let mut snapshot = snapshot(computer, bot, ProcessSessionView::Stream);
    snapshot["pty"] = serde_json::json!(false);
    snapshot["stream"]["text"] = serde_json::json!(text);

    snapshot
}

/// The snapshot one inspect answer reports for a screen or a stream read.
fn snapshot(computer: Id, bot: Id, view: ProcessSessionView) -> serde_json::Value {
    let mut snapshot = serde_json::json!({
        "session_id": "session-1",
        "computer": computer,
        "bot": bot,
        "status": "running",
        "pty": true,
        "can_stop": true,
        "label": "dev server",
        "command": "npm run dev",
        "cwd": "/home/ada/app",
    });
    match view {
        ProcessSessionView::Screen => {
            snapshot["screen"] = serde_json::json!({
                "columns": 80,
                "rows": 24,
                "cursor_row": 1,
                "cursor_col": 4,
                "content": "hello\nworld",
            });
        }
        ProcessSessionView::Stream => {
            snapshot["stream"] = serde_json::json!({
                "text": "line one\nline two",
                "stdout_cursor": 0,
                "next_stdout_cursor": 17,
                "lost_bytes": 12,
                "at_end": true,
            });
        }
    }

    snapshot
}

#[tokio::test(flavor = "multi_thread")]
async fn process_list_prints_the_full_result_as_json() {
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let thread = Id::new();
    let answer = serde_json::json!({
        "sessions": [
            full_item(computer, bot, chat, Some(thread)),
            redacted_item(computer, bot),
        ],
    });
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::ProcessSessionList(_) => Ok(answer.clone()),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let computer_text = computer.to_string();
    let chat_text = chat.to_string();
    let thread_text = thread.to_string();

    let output = cli(
        &home,
        &credential,
        &[
            "computer",
            "process",
            "list",
            "--computer",
            &computer_text,
            "--chat",
            &chat_text,
            "--thread",
            &thread_text,
            "--json",
        ],
    );
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let decoded: ProcessSessionListResult = serde_json::from_slice(&output.stdout)
        .expect("process list --json decodes into its declared result type");
    assert_eq!(decoded.sessions.len(), 2);
    let shown = &decoded.sessions[0];
    assert_eq!(shown.session_id, "session-1");
    assert_eq!(shown.computer, computer);
    assert_eq!(shown.bot, bot);
    assert_eq!(shown.status, ProcessSessionStatus::Running);
    assert_eq!(shown.chat, Some(chat));
    assert_eq!(shown.thread, Some(thread));
    assert_eq!(shown.label.as_deref(), Some("dev server"));
    assert_eq!(shown.command.as_deref(), Some("npm run dev"));
    assert_eq!(shown.cwd.as_deref(), Some("/home/ada/app"));
    assert!(shown.can_inspect && shown.can_stop);
    let redacted = &decoded.sessions[1];
    assert_eq!(redacted.status, ProcessSessionStatus::Exited);
    assert_eq!(redacted.exit_code, Some(7));
    assert!(!redacted.can_inspect && redacted.can_stop);
    assert!(redacted.chat.is_none(), "no Conversation leaks into JSON");
    assert!(redacted.thread.is_none());
    assert!(redacted.label.is_none(), "no label leaks into JSON");
    assert!(redacted.command.is_none(), "no command leaks into JSON");
    assert!(
        redacted.cwd.is_none(),
        "no working directory leaks into JSON"
    );
    assert!(redacted.pty.is_none() && redacted.watch_armed.is_none());

    // The filters reach the Space as one typed command.
    let commands = commands.lock().unwrap();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            CommandCall::ProcessSessionList(filter)
                if filter.computer == Some(computer)
                    && filter.chat == Some(chat)
                    && filter.thread == Some(thread)
        )),
        "{commands:?}"
    );
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn process_list_rows_show_the_label_and_hide_redacted_details() {
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let answer = serde_json::json!({
        "sessions": [
            full_item(computer, bot, chat, None),
            redacted_item(computer, bot),
        ],
    });
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::ProcessSessionList(_) => Ok(answer.clone()),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let output = cli(&home, &credential, &["computer", "process", "list"]);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let computer_text = computer.to_string();
    let bot_text = bot.to_string();
    assert!(stdout.contains("session-1"), "{stdout}");
    assert!(stdout.contains(&computer_text[28..]), "{stdout}");
    assert!(stdout.contains(&bot_text[28..]), "{stdout}");
    assert!(
        stdout.contains("  running  [dev server]  exit -  inspect, stop"),
        "{stdout}"
    );
    assert!(
        stdout.contains("  exited  [redacted]  exit 7  stop"),
        "{stdout}"
    );
    // The label stands in for the command, and a redacted row names neither
    // its label, command, nor working directory.
    assert!(!stdout.contains("npm run dev"), "{stdout}");
    assert!(!stdout.contains("secret label"), "{stdout}");
    assert!(!stdout.contains("secret-command"), "{stdout}");
    assert!(!stdout.contains("/home/other/secret"), "{stdout}");
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn process_show_reads_the_screen_of_a_process_that_runs_a_terminal() {
    let computer = Id::new();
    let bot = Id::new();
    let screen = snapshot(computer, bot, ProcessSessionView::Screen);
    let stream = snapshot(computer, bot, ProcessSessionView::Stream);
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::ProcessSessionList(_) => Ok(listed(computer, bot, true)),
        CommandCall::ProcessSessionInspect(request) => Ok(match request.view {
            ProcessSessionView::Screen => screen.clone(),
            ProcessSessionView::Stream => stream.clone(),
        }),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let computer_text = computer.to_string();

    let output = cli(
        &home,
        &credential,
        &["computer", "process", "show", &computer_text, "session-1"],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "hello\nworld",
        "the screen prints its content exactly"
    );
    assert!(
        output.stderr.is_empty(),
        "a screen read has no stream notes: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // The JSON form keeps the whole snapshot of the same auto-selected view.
    let output = cli(
        &home,
        &credential,
        &[
            "computer",
            "process",
            "show",
            &computer_text,
            "session-1",
            "--json",
        ],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let decoded: ProcessSessionSnapshot = serde_json::from_slice(&output.stdout)
        .expect("process show --json decodes into its declared result type");
    assert_eq!(decoded.session_id, "session-1");
    assert_eq!(decoded.computer, computer);
    assert!(decoded.can_stop);
    assert_eq!(
        decoded
            .screen
            .as_ref()
            .map(|screen| screen.content.as_str()),
        Some("hello\nworld")
    );
    assert!(decoded.stream.is_none(), "JSON keeps the view it read");

    let commands = commands.lock().unwrap();
    let filters: Vec<_> = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::ProcessSessionList(filter) => Some(filter),
            _ => None,
        })
        .collect();
    assert_eq!(filters.len(), 2, "{commands:?}");
    assert!(
        filters
            .iter()
            .all(|filter| filter.computer == Some(computer)
                && filter.chat.is_none()
                && filter.thread.is_none()),
        "the lookup names only the Computer: {commands:?}"
    );
    let views: Vec<ProcessSessionView> = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::ProcessSessionInspect(request) => Some(request.view),
            _ => None,
        })
        .collect();
    assert_eq!(
        views,
        [ProcessSessionView::Screen, ProcessSessionView::Screen],
        "{commands:?}"
    );
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn process_show_reads_the_stream_of_a_process_that_runs_over_pipes() {
    let computer = Id::new();
    let bot = Id::new();
    // The Computer keeps the newest tail only; the Space hands it over as is.
    let tail = "日志已滚动，先前的输出不再保留\n构建完成 ✅\n";
    let stream = stream_snapshot(computer, bot, tail);
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::ProcessSessionList(_) => Ok(listed(computer, bot, false)),
        CommandCall::ProcessSessionInspect(_) => Ok(stream.clone()),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let computer_text = computer.to_string();

    let output = cli(
        &home,
        &credential,
        &["computer", "process", "show", &computer_text, "session-1"],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout, tail, "the newest tail prints exactly");
    assert!(
        !stdout.contains('\u{fffd}'),
        "a Chinese tail must not be lossy-decoded: {stdout}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("12 bytes"), "{stderr}");
    assert!(stderr.contains("end of the retained output"), "{stderr}");

    let commands = commands.lock().unwrap();
    let views: Vec<ProcessSessionView> = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::ProcessSessionInspect(request) => Some(request.view),
            _ => None,
        })
        .collect();
    assert_eq!(views, [ProcessSessionView::Stream], "{commands:?}");
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn process_show_reads_the_view_the_caller_names() {
    let computer = Id::new();
    let bot = Id::new();
    let screen = snapshot(computer, bot, ProcessSessionView::Screen);
    let stream = snapshot(computer, bot, ProcessSessionView::Stream);
    // An explicit view never asks the list what shape the process has.
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::ProcessSessionInspect(request) => Ok(match request.view {
            ProcessSessionView::Screen => screen.clone(),
            ProcessSessionView::Stream => stream.clone(),
        }),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let computer_text = computer.to_string();

    let output = cli(
        &home,
        &credential,
        &[
            "computer",
            "process",
            "show",
            &computer_text,
            "session-1",
            "--screen",
        ],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "hello\nworld");

    let output = cli(
        &home,
        &credential,
        &[
            "computer",
            "process",
            "show",
            &computer_text,
            "session-1",
            "--stream",
        ],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "line one\nline two"
    );

    let commands = commands.lock().unwrap();
    let views: Vec<ProcessSessionView> = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::ProcessSessionInspect(request) => Some(request.view),
            _ => None,
        })
        .collect();
    assert_eq!(
        views,
        [ProcessSessionView::Screen, ProcessSessionView::Stream],
        "{commands:?}"
    );
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn process_show_reports_the_spaces_refusal_of_a_missing_screen() {
    let computer = Id::new();
    let refusal = "this background process runs over pipes; read it with --stream";
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::ProcessSessionInspect(request)
            if request.view == ProcessSessionView::Screen =>
        {
            Err((neha::error::ErrorCode::InvalidArgument, refusal.to_owned()))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let computer_text = computer.to_string();

    let output = cli(
        &home,
        &credential,
        &[
            "computer",
            "process",
            "show",
            &computer_text,
            "session-1",
            "--screen",
        ],
    );

    assert_eq!(output.status.code(), Some(2), "a Space refusal exits 2");
    assert!(
        output.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("invalid_argument"), "{stderr}");
    assert!(stderr.contains(refusal), "{stderr}");
    assert!(stderr.contains("--stream"), "{stderr}");
    space.abort();
}

#[test]
fn process_show_refuses_the_screen_and_stream_views_together() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("credential.json");
    let computer = Id::new().to_string();

    let output = cli(
        &home,
        &credential,
        &[
            "computer",
            "process",
            "show",
            &computer,
            "session-1",
            "--screen",
            "--stream",
        ],
    );

    assert!(!output.status.success(), "the two views must not combine");
    assert!(
        output.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--screen"), "{stderr}");
    assert!(stderr.contains("--stream"), "{stderr}");
}

#[tokio::test(flavor = "multi_thread")]
async fn process_stop_calls_the_command_and_reports_the_answer() {
    let computer = Id::new();
    let stopped = serde_json::json!({"session_id": "session-1", "stopped": true});
    let refused = (
        neha::error::ErrorCode::Forbidden,
        "you may not stop this background process".to_owned(),
    );
    let refused_answer = refused.clone();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::ProcessSessionStop(request) if request.session_id == "session-1" => {
            Ok(stopped.clone())
        }
        CommandCall::ProcessSessionStop(_) => Err(refused_answer.clone()),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let computer_text = computer.to_string();

    let output = cli(
        &home,
        &credential,
        &["computer", "process", "stop", &computer_text, "session-1"],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "Stop requested for session-1.\n"
    );

    // A refusal keeps the Space's own sentence and exit status.
    let output = cli(
        &home,
        &credential,
        &["computer", "process", "stop", &computer_text, "session-2"],
    );
    assert_eq!(output.status.code(), Some(2), "a Space refusal exits 2");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("forbidden"), "{stderr}");
    assert!(
        stderr.contains("you may not stop this background process"),
        "{stderr}"
    );

    let commands = commands.lock().unwrap();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            CommandCall::ProcessSessionStop(request)
                if request.computer == computer && request.session_id == "session-1"
        )),
        "{commands:?}"
    );
    drop(commands);
    space.abort();
}
