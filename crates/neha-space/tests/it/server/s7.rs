//! The end-to-end path: a User asks for a small app, the Bot drives an
//! installed coding-agent CLI as a managed process in an isolated worktree,
//! verifies the build, and reports the result.
//!
//! The Model is a scripted Provider and the coding agent is the paired Local
//! Computer's socket answered with a fake daemon, so the test needs no real
//! `codex` or `pi` binary. The daemon double still executes the worktree
//! command and verification commands for real in a temporary git
//! repository, with a fake `codex` and `npm` on its PATH. Everything else is
//! the real entry point: the Space server, the command surface, the Record,
//! the Run pump, and the Computer channel's process frames. No coding agent is
//! installed as a plugin: the Bot uses the CLI the machine already has.

use neha::surface::CommandCall;
use neha_computer::channel::ProcessReadView;
use serde_json::json;

use super::*;

/// Builds the JSON one fake Computer answers for one session.
fn process_reply(session: &str, cursor: u64, next_cursor: u64, text: &str, exited: bool) -> Value {
    json!({
        "session": session,
        "stdout": {
            "cursor": cursor,
            "next_cursor": next_cursor,
            "text": text,
            "lost_bytes": 0
        },
        "stderr": {"cursor": 0, "next_cursor": 0, "text": "", "lost_bytes": 0},
        "exited": exited,
        "exit_code": null,
        "signal": null,
        "pty": false,
        "written": 0,
        "note": null
    })
}

/// Answers one process list as a daemon holding the background session would.
async fn answer_background_list(device: &mut Socket, id: u64, session: &str, owner_key: &str) {
    let listed = neha_computer::ProcessListReply {
        sessions: vec![neha_computer::local::ProcessInfo {
            label: Some("Codex build".to_owned()),
            background: true,
            owner_key: Some(owner_key.to_owned()),
            watch_armed: true,
            notify_on_exit: true,
            session: session.to_owned(),
            command: "codex exec".to_owned(),
            pty: true,
            exited: false,
            stdout_cursor: 15,
            stderr_cursor: 0,
        }],
    };
    send_device(
        device,
        DeviceFrame::Result {
            id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full(serde_json::to_string(&listed).unwrap()),
            picture: None,
        },
    )
    .await;
}

async fn reply_process(device: &mut Socket, id: u64, reply: &Value) {
    send_device(
        device,
        DeviceFrame::Result {
            id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full(serde_json::to_string(reply).unwrap()),
            picture: None,
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_drives_an_installed_coding_cli_to_build_verify_and_deliver_a_small_app() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;

    // The User asks Neha for a small app. Neha creates the Board the work is
    // delivered to; the Board's Canvas and Outputs tools arrive with the
    // Board milestone, so this path reaches the Board through the command
    // surface and delivers through the Chat reply.
    let board = command(
        &mut socket,
        Id::new(),
        CommandCall::BoardCreate {
            description: None,
            name: "Tiny app".to_owned(),
            users: Vec::new(),
            bots: Vec::new(),
            claimants: Vec::new(),
            tags: Vec::new(),
            public: false,
        },
    )
    .await;
    let board_id: Id = id_of(&board["board"]);

    // The Model starts the installed coding agent in a fresh worktree, reads
    // its progress, then runs the build and test commands.
    let (mut local, recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool(
                "process_start",
                json!({
                    "command": "git worktree add worktrees/tiny-app -b task/tiny-app && cd worktrees/tiny-app && codex exec 'build the tiny app'",
                    "wait_ms": 0,
                    "background": true,
                    "pty": true,
                    "label": "Codex build",
                    "notify_on_exit": true,
                    "watch_idle_secs": 20,
                }),
            ),
            tool(
                "process_read",
                json!({"session_id": "process-1", "view": "screen", "wait_ms": 0}),
            ),
            tool(
                "process_read",
                json!({"session_id": "process-1", "stdout_cursor": 15, "wait_ms": 0}),
            ),
            tool("shell", json!({"command": "npm test && npm run build"})),
            text("Built the tiny app. It adds two numbers, the tests pass, and the build output is in dist/."),
            text("The coding agent's background session ended; the build output is still in dist/."),
            text("The change landed on the same Board."),
        ],
    )
    .await;

    // The daemon double really runs the commands. The repository is
    // temporary, and a fake `codex` and `npm` stand in for the installed CLIs.
    let repo = tempfile::tempdir().expect("a temporary repository");
    let repo_path = repo.path().to_path_buf();
    let git = |arguments: &[&str]| {
        let status = std::process::Command::new("git")
            .args(arguments)
            .current_dir(&repo_path)
            .status()
            .expect("git runs");
        assert!(status.success(), "git {arguments:?} failed");
    };
    git(&["init", "-q"]);
    // The temporary repository commits with its own identity: a CI runner has
    // no configured one, and the guard only covers this checkout.
    git(&["config", "user.name", "Neha Test"]);
    git(&["config", "user.email", "neha-test@example.invalid"]);
    std::fs::write(repo_path.join("README.md"), "tiny app\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-qm", "initial"]);
    let bin = tempfile::tempdir().expect("a temporary bin directory");
    for (name, script) in [
        (
            "codex",
            "#!/bin/sh\ntouch .codex-ran\nprintf 'worktree ready\\n'\nprintf 'changes written, build passed\\n'\n",
        ),
        (
            "npm",
            "#!/bin/sh\ncase \"$1\" in\ntest) printf '2 tests passed\\n';;\nrun) mkdir -p dist; printf 'build output written to dist/\\n';;\nesac\n",
        ),
    ] {
        let path = bin.path().join(name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(
            &path,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
        )
        .unwrap();
    }
    let path_env = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let run = run_of(
        &submit(
            &mut local.socket,
            local.chat,
            "Make me a tiny app that adds two numbers.",
            None,
        )
        .await,
    );
    // The Local Computer's first use asks once for this Bot and Chat.
    allow_first_use(&mut local.socket, local.chat).await;

    let (id, bot, named_run, start_command, owner_key) =
        match next_host_frame(&mut local.device).await {
            HostFrame::ProcessStart {
                id,
                bot,
                run,
                command,
                background,
                owner_key,
                pty,
                notify_on_exit,
                watch_idle_secs,
                watch_max_secs,
                ..
            } => {
                assert!(background, "the coding agent survives the Run");
                assert!(pty, "a screen needs a terminal");
                assert!(notify_on_exit, "the wake was asked for");
                assert!(watch_idle_secs.is_some() && watch_max_secs.is_some());
                let owner_key = owner_key.expect("a background start names its owner");
                (id, bot, run, command, owner_key)
            }
            other => panic!("expected a process start, got {other:?}"),
        };
    assert_eq!(bot, local.bot.to_string());
    assert_eq!(named_run, run.to_string());
    assert!(
        start_command.contains("git worktree add worktrees/tiny-app"),
        "the Skill's worktree isolation stays inside the writable folder: {start_command}"
    );
    assert!(
        start_command.contains("codex exec"),
        "the coding agent runs in its non-interactive mode: {start_command}"
    );
    // The daemon double runs the recorded command, so a worktree path
    // outside the Bot's writable folder would fail here instead of in a mock.
    let started = std::process::Command::new("sh")
        .arg("-c")
        .arg(&start_command)
        .current_dir(&repo_path)
        .env("PATH", &path_env)
        .output()
        .expect("the worktree command runs");
    assert!(
        started.status.success(),
        "the worktree command failed: {}",
        String::from_utf8_lossy(&started.stderr)
    );
    let worktree = repo_path.join("worktrees/tiny-app");
    assert!(worktree.is_dir(), "the worktree exists at {worktree:?}");
    assert!(
        worktree.join(".codex-ran").is_file(),
        "the coding agent ran inside the worktree"
    );
    let branches = std::process::Command::new("git")
        .args(["branch", "--list", "task/tiny-app"])
        .current_dir(&repo_path)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&branches.stdout).contains("task/tiny-app"),
        "the Task branch exists"
    );
    let stdout = String::from_utf8_lossy(&started.stdout).into_owned();
    let stdout_len = stdout.len() as u64;
    assert!(
        stdout_len >= 15,
        "the coding agent's first output must fill the start's cursor: {stdout:?}"
    );
    let (head, tail) = stdout.split_at(15);
    let tail = tail.to_owned();
    reply_process(
        &mut local.device,
        id,
        &json!({
            "session": "process-1",
            "stdout": {
                "cursor": 0,
                "next_cursor": 15,
                "text": head,
                "lost_bytes": 0
            },
            "stderr": {"cursor": 0, "next_cursor": 0, "text": "", "lost_bytes": 0},
            "exited": false,
            "exit_code": null,
            "signal": null,
            "pty": true,
            "written": 0,
            "note": null
        }),
    )
    .await;

    // The screen view answers the rendered terminal, not the raw stream.
    let (id, session) = loop {
        match next_host_frame(&mut local.device).await {
            HostFrame::ProcessList { id, .. } => {
                answer_background_list(&mut local.device, id, "process-1", &owner_key).await;
            }
            HostFrame::ProcessRead {
                id,
                session,
                view: ProcessReadView::Screen,
                ..
            } => break (id, session),
            other => panic!("expected a screen read, got {other:?}"),
        }
    };
    assert_eq!(session, "process-1");
    reply_process(
        &mut local.device,
        id,
        &json!({
            "session": "process-1",
            "stdout": {"cursor": 0, "next_cursor": 0, "text": "", "lost_bytes": 0},
            "stderr": {"cursor": 0, "next_cursor": 0, "text": "", "lost_bytes": 0},
            "exited": false,
            "exit_code": null,
            "signal": null,
            "pty": true,
            "screen": {
                "columns": 80,
                "rows": 24,
                "cursor_row": 1,
                "cursor_col": 0,
                "content": "worktree ready",
                "hash": 7
            },
            "written": 0,
            "note": null
        }),
    )
    .await;

    // The read continues from the Computer cursor the start answered at. A
    // calibration sweep may ask for the session list first; answer as the
    // daemon would.
    let (id, session, stdout_cursor) = loop {
        match next_host_frame(&mut local.device).await {
            HostFrame::ProcessList { id, .. } => {
                let listed = neha_computer::ProcessListReply {
                    sessions: vec![neha_computer::local::ProcessInfo {
                        label: Some("Codex build".to_owned()),
                        background: true,
                        owner_key: Some(owner_key.clone()),
                        watch_armed: true,
                        notify_on_exit: true,
                        session: "process-1".to_owned(),
                        command: "codex exec".to_owned(),
                        pty: true,
                        exited: false,
                        stdout_cursor: 15,
                        stderr_cursor: 0,
                    }],
                };
                send_device(
                    &mut local.device,
                    DeviceFrame::Result {
                        id,
                        status: ActionStatus::Succeeded,
                        output: ToolOutput::full(serde_json::to_string(&listed).unwrap()),
                        picture: None,
                    },
                )
                .await;
            }
            HostFrame::ProcessRead {
                id,
                session,
                stdout_cursor,
                ..
            } => break (id, session, stdout_cursor),
            other => panic!("expected a process read, got {other:?}"),
        }
    };
    assert_eq!(session, "process-1");
    assert_eq!(stdout_cursor, 15);
    // Still running: the session must survive the Run and end only when its
    // own `ProcessEnded` arrives below.
    reply_process(
        &mut local.device,
        id,
        &process_reply("process-1", 15, stdout_len, &tail, false),
    )
    .await;

    // The verification commands run through the ordinary shell fence. The
    // background session is still live, so a calibration sweep may list it
    // first; answer as the daemon would.
    let (id, action) = loop {
        match next_host_frame(&mut local.device).await {
            HostFrame::Action { id, action, .. } => break (id, action),
            HostFrame::ProcessList { id, .. } => {
                answer_background_list(&mut local.device, id, "process-1", &owner_key).await;
            }
            other => panic!("expected a verification action, got {other:?}"),
        }
    };
    let WireAction::Shell {
        command: verify_command,
    } = action
    else {
        panic!("the verification step must be a shell");
    };
    assert_eq!(verify_command, "npm test && npm run build");
    let verified = std::process::Command::new("sh")
        .arg("-c")
        .arg(&verify_command)
        .current_dir(&worktree)
        .env("PATH", &path_env)
        .output()
        .expect("the verification commands run");
    assert!(
        verified.status.success(),
        "the verification commands failed: {}",
        String::from_utf8_lossy(&verified.stderr)
    );
    let verified_stdout = String::from_utf8_lossy(&verified.stdout).into_owned();
    assert!(worktree.join("dist").is_dir(), "the build wrote dist/");
    reply_action(
        &mut local.device,
        id,
        ActionStatus::Succeeded,
        &verified_stdout,
    )
    .await;

    let shown = wait_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], "succeeded", "{shown:#}");
    // The Model read its tool schemas and the User's request before it started
    // the coding agent.
    {
        let requests = recorded.lock().unwrap();
        assert!(
            requests.iter().any(|request| {
                request.to_string().contains("tiny app")
                    && request.to_string().contains("process_start")
            }),
            "the request and the process tool entered the Model's context"
        );
    }
    // Every step of the chain is in the Record's actions.
    let tools: Vec<&str> = shown["actions"]
        .as_array()
        .expect("run show lists actions")
        .iter()
        .filter_map(|action| action["tool"].as_str())
        .collect();
    for expected in ["process_start", "process_read", "shell"] {
        assert!(tools.contains(&expected), "{expected} missing: {tools:?}");
    }
    let reply = last_message(&mut local.socket, local.chat).await;
    assert!(
        reply["text"]
            .as_str()
            .is_some_and(|text| text.contains("tests pass")),
        "the delivery is stated in the User's words: {reply}"
    );

    // The background session survives its Run: no stop scope arrives, and the
    // exit frame wakes a second Run that answers in the same Chat.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(400);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, next_host_frame(&mut local.device)).await {
            Err(_) => break,
            Ok(HostFrame::ProcessList { id, .. }) => {
                answer_background_list(&mut local.device, id, "process-1", &owner_key).await;
            }
            Ok(HostFrame::ProcessStopRun { .. }) => {
                panic!("a background session must outlive the Run that started it")
            }
            Ok(other) => panic!("unexpected frame before the exit: {other:?}"),
        }
    }
    send_device(
        &mut local.device,
        DeviceFrame::ProcessEnded {
            bot: local.bot.to_string(),
            run: run.to_string(),
            session: "process-1".to_owned(),
            owner_key: Some(owner_key.clone()),
            exit_code: Some(0),
            signal: None,
            stop_reason: None,
            snapshot: Some("worktree ready\nbuild passed".to_owned()),
        },
    )
    .await;
    let wake_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let wake = loop {
        let listed = command(
            &mut local.socket,
            Id::new(),
            CommandCall::RunList(neha::surface::RunList {
                chat: Some(local.chat),
                ..Default::default()
            }),
        )
        .await;
        if let Some(found) = listed["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|item| {
                // A client without the `process_events` capability sees the
                // wake as the `subagent_delivery` origin it projects to; the
                // reply text below proves this really was the process wake.
                matches!(
                    item["origin"].as_str(),
                    Some("process_event" | "subagent_delivery")
                ) && item["status"] == json!("succeeded")
            })
        {
            break found.clone();
        }
        assert!(
            tokio::time::Instant::now() < wake_deadline,
            "the exit never woke a ProcessEvent Run: {listed}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    assert_eq!(wake["chat"], json!(local.chat));
    let wake_reply = last_message(&mut local.socket, local.chat).await;
    assert_eq!(
        wake_reply["text"],
        json!("The coding agent's background session ended; the build output is still in dist/.")
    );

    // The Board the work was delivered to still exists and names its owner.
    let board = command(
        &mut local.socket,
        Id::new(),
        CommandCall::BoardShow { board: board_id },
    )
    .await;
    assert_eq!(board["name"], json!("Tiny app"));

    // A follow-up message is routed to the same Bot Chat and the same Board's
    // work, not to a new conversation.
    let follow_up = run_of(
        &submit(
            &mut local.socket,
            local.chat,
            "Also add a test for the subtract path.",
            None,
        )
        .await,
    );
    let followed = wait_run(&mut local.socket, follow_up).await;
    assert_eq!(followed["status"], "succeeded", "{followed:#}");
    assert_eq!(followed["chat"], json!(local.chat));
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        json!("The change landed on the same Board.")
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}
