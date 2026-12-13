//! The M5 end-to-end path: a User asks for a small app, the Bot loads the
//! official coding-agent Skill, drives the CLI as a managed process in an
//! isolated worktree, verifies the build, and reports the result.
//!
//! The Model is a scripted Provider and the coding agent is the paired Local
//! Computer's socket answered with a fake daemon, so the test needs no real
//! `codex` or `pi` binary. The daemon double still executes the Skill's
//! worktree command and verification commands for real in a temporary git
//! repository, with a fake `codex` and `npm` on its PATH. Everything else is
//! the real entry point: the Space server, the command surface, the Record,
//! the Run pump, the official Skill-only package, and the Computer channel's
//! process frames.
//!
//! The Bot's Canvas and Board Output tools belong to the Board milestone, so
//! this branch creates the Board through the command surface and asserts the
//! Chat reply is the delivery; the same test names the remaining UI surface
//! when that milestone lands.

use neha::surface::CommandCall;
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
async fn a_chat_uses_the_codex_skill_to_build_verify_and_deliver_a_small_app() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let official = neha_space::builtin_plugins::OFFICIAL;

    // An Admin installs the Skill-only package from the built-in index. It
    // brings one Skill and no MCP server, so nothing here needs a network.
    let preview = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginPreviewIndex {
            index: official.to_owned(),
            name: "codex".to_owned(),
        },
    )
    .await;
    assert_eq!(preview["skills"][0]["name"], json!("codex"));
    assert!(
        preview["servers"].as_array().unwrap().is_empty(),
        "a coding-agent partner needs no MCP server: {preview}"
    );
    let installed = command(
        &mut socket,
        Id::new(),
        CommandCall::PluginInstallIndex {
            index: official.to_owned(),
            name: "codex".to_owned(),
            expected_digest: preview["digest"].as_str().unwrap().to_owned(),
            expected_source: preview["source"].as_str().unwrap().to_owned(),
            expected_installed_digest: None,
        },
    )
    .await;
    let plugin: Id = id_of(&installed["plugin"]);
    let detail = command(&mut socket, Id::new(), CommandCall::PluginDetail { plugin }).await;
    let skill: Id = id_of(&detail["skills"][0]["skill"]);

    // The User asks Neha for a small app. Neha creates the Board the work is
    // delivered to; the Board's Canvas and Outputs tools arrive with the
    // Board milestone, so this path reaches the Board through the command
    // surface and delivers through the Chat reply.
    let board = command(
        &mut socket,
        Id::new(),
        CommandCall::BoardCreate {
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

    // The Model works as the Skill prescribes: load the Skill, start the
    // coding agent in a fresh worktree, read its progress, then run the build
    // and test command the Verification Checklist names.
    let (mut local, recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool("skill", json!({"name": "codex"})),
            tool(
                "process_start",
                json!({
                    "command": "git worktree add worktrees/tiny-app -b task/tiny-app && cd worktrees/tiny-app && codex exec 'build the tiny app'",
                    "wait_ms": 0,
                }),
            ),
            tool(
                "process_read",
                json!({"session_id": "process-1", "stdout_cursor": 15, "wait_ms": 0}),
            ),
            tool("shell", json!({"command": "npm test && npm run build"})),
            text("Built the tiny app. It adds two numbers, the tests pass, and the build output is in dist/."),
            text("The change landed on the same Board."),
        ],
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotSkillEnable {
            bot: local.bot,
            skill,
        },
    )
    .await;
    // The owner enables the Codex login bridge, so the Computer can stage the
    // machine user's existing login for the managed process.
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            bot: local.bot,
            cli_bridges: Some(vec![neha::surface::CliBridge::Codex]),
            picture: None,
            name: None,
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: None,
            thinking: None,
            response_mode: None,
            manage_bots: None,
            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;

    // The daemon double really runs the Skill's commands. The repository is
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

    let (id, bot, named_run, start_command, access) = match next_host_frame(&mut local.device).await
    {
        HostFrame::ProcessStart {
            id,
            bot,
            run,
            command,
            access,
            ..
        } => (id, bot, run, command, access),
        other => panic!("expected a process start, got {other:?}"),
    };
    assert_eq!(
        access.cli_bridges,
        std::collections::BTreeSet::from([neha::surface::CliBridge::Codex]),
        "the managed process carries the owner's bridge"
    );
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
    // The daemon double runs the command the Skill records, so a worktree path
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
        "the Skill's worktree command failed: {}",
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
        &process_reply("process-1", 0, 15, head, false),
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
                        session: "process-1".to_owned(),
                        command: "codex exec".to_owned(),
                        pty: false,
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
    reply_process(
        &mut local.device,
        id,
        &process_reply("process-1", 15, stdout_len, &tail, true),
    )
    .await;

    // The verification commands run through the ordinary shell fence.
    let (id, action) = match next_host_frame(&mut local.device).await {
        HostFrame::Action { id, action, .. } => (id, action),
        other => panic!("expected a verification action, got {other:?}"),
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
    // The Model read the Skill body before it started the coding agent.
    {
        let requests = recorded.lock().unwrap();
        assert!(
            requests.iter().any(|request| {
                request.to_string().contains("git worktree add worktrees/")
                    && request.to_string().contains("process_start")
            }),
            "the Skill's instructions entered the Model's context"
        );
    }
    // Every step of the chain is in the Record's actions.
    let tools: Vec<&str> = shown["actions"]
        .as_array()
        .expect("run show lists actions")
        .iter()
        .filter_map(|action| action["tool"].as_str())
        .collect();
    for expected in ["skill", "process_start", "process_read", "shell"] {
        assert!(tools.contains(&expected), "{expected} missing: {tools:?}");
    }
    let reply = last_message(&mut local.socket, local.chat).await;
    assert!(
        reply["text"]
            .as_str()
            .is_some_and(|text| text.contains("tests pass")),
        "the delivery is stated in the User's words: {reply}"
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
