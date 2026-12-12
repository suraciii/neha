//! Runs whose Home is an SSH Computer, through the real service.
//!
//! Every test dials an in-process SSH server on loopback, so the Run engine,
//! the approval gate, and the Space's own SSH client are exercised against a
//! real SSH and SFTP peer without a network.

use super::*;
use neha::record::{ApprovalMode, ComputerSharing};
use neha::surface::{ComputerSshCreate, ComputerSshUpdate, SshAuthInput};
use neha_space::test_support::ssh::MockSshServer;

/// The default remote directory a new SSH Computer records.
enum Workspace {
    /// The login directory.
    Empty,
    /// The mock server's SFTP root, which exists on this machine.
    ServerRoot,
}

/// An SSH Computer's create call pointing at one mock server.
fn ssh_create(
    server: &MockSshServer,
    name: &str,
    read_only: bool,
    workspace: Option<String>,
) -> CommandCall {
    CommandCall::ComputerSshCreate(ComputerSshCreate {
        name: name.to_owned(),
        host: "127.0.0.1".to_owned(),
        port: server.port(),
        username: "tester".to_owned(),
        auth: SshAuthInput::Password {
            password: server.password().to_owned(),
        },
        host_key_fingerprint: server.fingerprint().to_owned(),
        workspace,
        sharing: ComputerSharing::Shared,
        read_only,
    })
}

/// Creates one SSH Computer and returns its identifier.
async fn add_ssh_computer(
    socket: &mut Socket,
    server: &MockSshServer,
    name: &str,
    read_only: bool,
    workspace: Workspace,
) -> Id {
    let workspace = match workspace {
        Workspace::Empty => None,
        Workspace::ServerRoot => Some(server.root().to_string_lossy().into_owned()),
    };
    let created = command(
        socket,
        Id::new(),
        ssh_create(server, name, read_only, workspace),
    )
    .await;
    serde_json::from_value(created["id"].clone()).expect("a Computer identifier")
}

/// A running Space, one SSH Computer, and a Bot whose Home is that Computer.
struct SshBot {
    socket: Socket,
    server: MockSshServer,
    computer: Id,
    bot: Id,
    chat: Id,
    provider_task: tokio::task::JoinHandle<()>,
}

impl SshBot {
    /// Opens a Space with one SSH Computer as the Bot's Home.
    async fn open(
        running: &Running,
        invite: &str,
        read_only: bool,
        workspace: Workspace,
        script: Vec<ScriptedReply>,
    ) -> Self {
        let (mut socket, _token) = admin(running, invite).await;
        let (base, provider_task) = scripted_provider(script).await;
        command(&mut socket, Id::new(), provider_add(base)).await;
        let server = MockSshServer::start().await;
        let computer =
            add_ssh_computer(&mut socket, &server, "Build Box", read_only, workspace).await;
        let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
        let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
        let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
        // Test-only sanity check: a fixture mix-up would otherwise surface as a
        // confusing action error far from its cause.
        let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
        assert_eq!(
            shown["bot"]["computer"],
            json!(computer),
            "the Bot lives on the fixture's SSH Computer"
        );
        Self {
            socket,
            server,
            computer,
            bot,
            chat,
            provider_task,
        }
    }

    async fn teardown(mut self, running: Running) {
        self.socket.close(None).await.unwrap();
        self.provider_task.abort();
        running.shutdown().await;
    }
}

/// The default remote directory one mock server serves.
fn remote_root(server: &MockSshServer) -> String {
    server.root().to_string_lossy().into_owned()
}

/// Waits for the one card of a Run, answers it, and returns the card.
async fn answer_card(socket: &mut Socket, run: Id, reason: &str, lasting: bool) -> Value {
    let card = approval_for_run(socket, run).await;
    assert_eq!(card["reason"], reason, "{card}");
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(socket, approval, true, lasting).await;
    card
}

/// The finished actions of one Run, in record order.
async fn finished_actions(running: &Running, run: Id) -> Vec<neha::record::Event> {
    run_events(running, run, EventKind::ActionFinished).await
}

fn action_text(event: &neha::record::Event) -> String {
    format!(
        "{}\n{}",
        event.data["output"].as_str().unwrap_or_default(),
        event.data["error"].as_str().unwrap_or_default()
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ssh_run_asks_ssh_action_and_a_lasting_answer_covers_the_next_command() {
    let (_dir, running, invite) = running().await;
    let mut bot = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![
            tool("shell", json!({"command": "printf hello"})),
            text("done"),
            tool("shell", json!({"command": "printf again"})),
            text("done"),
        ],
    )
    .await;

    let run = run_of(&submit(&mut bot.socket, bot.chat, "say hello", None).await);
    let card = approval_for_run(&mut bot.socket, run).await;
    assert_eq!(card["reason"], "ssh_action", "{card}");
    assert_eq!(card["tool"], "shell");
    assert_eq!(card["computer"], json!(bot.computer));
    assert!(
        started_actions(&running, run).await.is_empty(),
        "no command reaches the host before the answer"
    );
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut bot.socket, approval, true, true).await;

    assert_eq!(wait_run(&mut bot.socket, run).await["status"], "succeeded");
    let finished = finished_actions(&running, run).await;
    assert_eq!(finished.len(), 1);
    assert_eq!(finished[0].data["status"], "succeeded");
    let output = finished[0].data["output"].as_str().unwrap();
    assert!(
        output.starts_with("exit code: 0"),
        "the host output reads like a Local shell: {output}"
    );
    assert!(output.contains("hello"), "{output}");
    assert!(
        finished[0].data["shell"].is_object(),
        "a regular shell result carries its structured output"
    );

    // The lasting answer wrote one rule bound to this Bot, acting User, and
    // Computer.
    let rules: Vec<_> = live_record(&running)
        .await
        .into_iter()
        .filter(|event| event.kind == EventKind::RuleAdded)
        .collect();
    assert_eq!(rules.len(), 1, "{rules:?}");
    assert_eq!(rules[0].data["computer"], json!(bot.computer));
    assert_eq!(rules[0].data["tool"], "shell");
    assert_eq!(rules[0].data["command_prefix"], "printf");

    // The next Run's command under the same prefix runs unasked.
    let second = run_of(&submit(&mut bot.socket, bot.chat, "again", None).await);
    let shown = wait_run(&mut bot.socket, second).await;
    assert_eq!(shown["status"], "succeeded", "{shown}");
    assert!(
        requested_approvals(&running, second).await.is_empty(),
        "the machine-bound lasting rule covers the next command"
    );
    assert_eq!(started_actions(&running, second).await.len(), 1);

    bot.teardown(running).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_ssh_run_refuses_the_shell_without_a_card_and_reads_a_file() {
    let (_dir, running, invite) = running().await;
    let mut bot = SshBot::open(
        &running,
        &invite,
        true,
        Workspace::ServerRoot,
        vec![
            tool("shell", json!({"command": "echo hi"})),
            tool("read_file", json!({"path": "note.txt"})),
            text("done"),
        ],
    )
    .await;
    std::fs::write(bot.server.root().join("note.txt"), "hello from ssh").unwrap();

    let run = run_of(&submit(&mut bot.socket, bot.chat, "read it", None).await);
    let shown = wait_run(&mut bot.socket, run).await;
    assert_eq!(shown["status"], "succeeded", "{shown}");
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "a read-only host refuses the shell before any card"
    );

    let finished = finished_actions(&running, run).await;
    assert_eq!(finished.len(), 2, "{finished:?}");
    assert_eq!(finished[0].data["tool"], "shell");
    assert_eq!(finished[0].data["status"], "failed");
    assert!(
        action_text(&finished[0]).contains("read-only SSH Computer"),
        "{}",
        action_text(&finished[0])
    );
    assert_eq!(finished[1].data["tool"], "read_file");
    assert_eq!(finished[1].data["status"], "succeeded");
    assert!(
        action_text(&finished[1]).contains("hello from ssh"),
        "{}",
        action_text(&finished[1])
    );
    assert_eq!(
        started_actions(&running, run).await.len(),
        2,
        "a refused action still records its attempt; the read ran"
    );

    bot.teardown(running).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn minimal_prompts_keeps_the_ssh_action_card() {
    let (_dir, running, invite) = running().await;
    let mut bot = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![tool("shell", json!({"command": "pwd"})), text("done")],
    )
    .await;
    command(
        &mut bot.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;

    let run = run_of(&submit(&mut bot.socket, bot.chat, "run pwd", None).await);
    let card = answer_card(&mut bot.socket, run, "ssh_action", false).await;
    assert!(
        card["lasting_scope"].is_object(),
        "the card offers a lasting answer: {card}"
    );
    assert_eq!(wait_run(&mut bot.socket, run).await["status"], "succeeded");

    bot.teardown(running).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_granted_ssh_command_asks_by_default_and_a_foreign_read_makes_it_a_pivot() {
    let (_dir, running, invite) = running().await;
    let mut home = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![
            tool(
                "shell",
                json!({"command": "echo one", "computer": "Remote Box"}),
            ),
            text("done"),
            tool("read_file", json!({"path": "note.txt"})),
            tool(
                "shell",
                json!({"command": "echo two", "computer": "Remote Box"}),
            ),
            text("done"),
        ],
    )
    .await;
    std::fs::write(home.server.root().join("note.txt"), "home content").unwrap();
    let remote = MockSshServer::start().await;
    let granted = add_ssh_computer(
        &mut home.socket,
        &remote,
        "Remote Box",
        false,
        Workspace::ServerRoot,
    )
    .await;
    command(
        &mut home.socket,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: granted,
            bot: home.bot,
        },
    )
    .await;

    // An untainted command on the granted host still asks every time.
    let run = run_of(&submit(&mut home.socket, home.chat, "one", None).await);
    answer_card(&mut home.socket, run, "ssh_action", false).await;
    assert_eq!(wait_run(&mut home.socket, run).await["status"], "succeeded");
    let finished = finished_actions(&running, run).await;
    assert_eq!(finished.len(), 1);
    assert_eq!(finished[0].data["status"], "succeeded");
    assert!(
        action_text(&finished[0]).contains("one"),
        "{}",
        action_text(&finished[0])
    );

    // A Run that read on its Home Computer and then executes on the granted
    // one asks the one-time pivot card instead.
    let second = run_of(&submit(&mut home.socket, home.chat, "two", None).await);
    let card = answer_card(&mut home.socket, second, "cross_computer_pivot", false).await;
    assert_eq!(card["lasting_scope"], Value::Null, "{card}");
    assert_eq!(
        wait_run(&mut home.socket, second).await["status"],
        "succeeded"
    );
    let finished = finished_actions(&running, second).await;
    assert_eq!(finished.len(), 2, "{finished:?}");
    assert_eq!(finished[0].data["tool"], "read_file");
    assert_eq!(finished[1].data["tool"], "shell");
    assert!(
        action_text(&finished[1]).contains("two"),
        "{}",
        action_text(&finished[1])
    );

    home.teardown(running).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_between_ssh_computers_runs_and_a_read_only_target_is_refused() {
    let (_dir, running, invite) = running().await;
    let transfer = json!({
        "from_path": "note.txt",
        "to_path": "copied.txt",
        "to_computer": "Remote Box",
    });
    let mut home = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![
            tool("transfer_file", transfer.clone()),
            text("done"),
            tool("transfer_file", transfer),
            text("done"),
        ],
    )
    .await;
    std::fs::write(home.server.root().join("note.txt"), "copy me").unwrap();
    let remote = MockSshServer::start().await;
    let granted = add_ssh_computer(
        &mut home.socket,
        &remote,
        "Remote Box",
        false,
        Workspace::ServerRoot,
    )
    .await;
    command(
        &mut home.socket,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: granted,
            bot: home.bot,
        },
    )
    .await;

    {
        let state = running.test_fields().state.read().unwrap();
        assert!(
            state.has_computer_grant(granted, home.bot),
            "the fixture recorded the grant"
        );
        assert_eq!(state.computers.get(&granted).unwrap().kind, "ssh");
    }

    // Both ends are real: the bytes leave the Home host and land on the
    // granted one.
    let run = run_of(&submit(&mut home.socket, home.chat, "copy", None).await);
    answer_card(&mut home.socket, run, "cross_computer_pivot", false).await;
    assert_eq!(wait_run(&mut home.socket, run).await["status"], "succeeded");
    let finished = finished_actions(&running, run).await;
    assert_eq!(finished.len(), 1, "{finished:?}");
    assert_eq!(
        finished[0].data["status"],
        "succeeded",
        "the copy ran: {}",
        action_text(&finished[0])
    );
    assert_eq!(
        std::fs::read_to_string(remote.root().join("copied.txt")).unwrap(),
        "copy me"
    );

    // A read-only host cannot receive a file, and no card is written for an
    // answer that could not make it write.
    command(
        &mut home.socket,
        Id::new(),
        CommandCall::ComputerSshUpdate(ComputerSshUpdate {
            computer: granted,
            name: None,
            host: None,
            port: None,
            username: None,
            auth: None,
            host_key_fingerprint: None,
            workspace: None,
            sharing: None,
            read_only: Some(true),
        }),
    )
    .await;
    let second = run_of(&submit(&mut home.socket, home.chat, "copy again", None).await);
    let shown = wait_run(&mut home.socket, second).await;
    assert_eq!(shown["status"], "succeeded", "{shown}");
    assert!(
        requested_approvals(&running, second).await.is_empty(),
        "a read-only destination is refused before any card"
    );
    let finished = finished_actions(&running, second).await;
    assert_eq!(finished.len(), 1, "{finished:?}");
    assert_eq!(finished[0].data["status"], "failed");
    assert!(
        action_text(&finished[0]).contains("read-only SSH Computer, so it cannot receive a file"),
        "{}",
        action_text(&finished[0])
    );

    home.teardown(running).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_ssh_connection_leaves_the_action_unknown() {
    let (_dir, running, invite) = running().await;
    let mut bot = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::Empty,
        vec![
            tool("shell", json!({"command": "!disconnect"})),
            text("unused"),
        ],
    )
    .await;

    let run = run_of(&submit(&mut bot.socket, bot.chat, "work", None).await);
    answer_card(&mut bot.socket, run, "ssh_action", false).await;
    let shown = wait_run(&mut bot.socket, run).await;
    assert_eq!(shown["status"], "failed", "{shown}");
    let finished = finished_actions(&running, run).await;
    assert_eq!(finished.len(), 1);
    assert_eq!(finished[0].data["status"], "unknown");
    let last = last_message(&mut bot.socket, bot.chat).await;
    assert!(
        last["text"]
            .as_str()
            .is_some_and(|text| text.contains("I lost my Computer before the action returned.")),
        "{last}"
    );

    bot.teardown(running).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn an_ssh_run_receives_no_space_environment() {
    let (_dir, running, invite) = running().await;
    let mut bot = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![tool("shell", json!({"command": "env"})), text("done")],
    )
    .await;

    let run = run_of(&submit(&mut bot.socket, bot.chat, "show env", None).await);
    answer_card(&mut bot.socket, run, "ssh_action", false).await;
    assert_eq!(wait_run(&mut bot.socket, run).await["status"], "succeeded");
    let finished = finished_actions(&running, run).await;
    let output = action_text(&finished[0]);
    assert!(
        output.contains("PATH="),
        "the shell really listed its environment: {output}"
    );
    for absent in ["NEHA_BOT_TOKEN=", "NEHA_SPACE_URL=", "NEHA_CHAT="] {
        assert!(
            !output.contains(absent),
            "an SSH host receives no Space variable {absent}: {output}"
        );
    }

    bot.teardown(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ssh_action_receives_no_vault_entry_and_records_no_use() {
    let (_dir, running, invite) = running().await;
    let mut bot = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![tool("shell", json!({"command": "env"})), text("done")],
    )
    .await;
    // The owner holds a secret every one of their Bots may use, so an
    // ordinary Computer's action would receive it and record its use.
    save_secret(
        &mut bot.socket,
        "deploy-token",
        "Deploy token",
        "the deployment token",
        "ssh-e2e-vault-plaintext",
    )
    .await;

    let run = run_of(&submit(&mut bot.socket, bot.chat, "show env", None).await);
    answer_card(&mut bot.socket, run, "ssh_action", false).await;
    assert_eq!(wait_run(&mut bot.socket, run).await["status"], "succeeded");
    let finished = finished_actions(&running, run).await;
    let output = action_text(&finished[0]);
    assert!(
        output.contains("PATH="),
        "the shell really listed its environment: {output}"
    );
    assert!(
        !output.contains("ssh-e2e-vault-plaintext") && !output.contains("DEPLOY_TOKEN="),
        "no Vault value reaches an SSH host: {output}"
    );
    let used: Vec<neha::record::Event> = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events
        .into_iter()
        .filter(|event| {
            event.kind == EventKind::VaultUsed && event.data["computer"] == json!(bot.computer)
        })
        .collect();
    assert!(
        used.is_empty(),
        "a Computer that received no Vault value records no use: {used:?}"
    );

    bot.teardown(running).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn an_ssh_home_accepts_a_run_working_directory() {
    let (_dir, running, invite) = running().await;
    let mut bot = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![tool("shell", json!({"command": "pwd"})), text("done")],
    )
    .await;
    let directory = remote_root(&bot.server);

    let run = run_of(&submit_in(&mut bot.socket, bot.chat, "work here", &directory).await);
    answer_card(&mut bot.socket, run, "ssh_action", false).await;
    assert_eq!(wait_run(&mut bot.socket, run).await["status"], "succeeded");
    let finished = finished_actions(&running, run).await;
    let output = action_text(&finished[0]);
    assert!(
        output.contains(&directory),
        "the command ran in the named directory: {output}"
    );

    bot.teardown(running).await;
}

/// Runs one SSH test on a worker stack large enough for the debug-build SSH
/// client chain the Run pump dials from.
#[tokio::test(flavor = "multi_thread")]
async fn list_computers_reports_an_ssh_host_and_its_read_only_capability() {
    let (_dir, running, invite) = running().await;
    let mut home = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![tool("list_computers", json!({})), text("done")],
    )
    .await;
    let remote = MockSshServer::start().await;
    let granted = add_ssh_computer(
        &mut home.socket,
        &remote,
        "Remote Box",
        true,
        Workspace::ServerRoot,
    )
    .await;
    command(
        &mut home.socket,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: granted,
            bot: home.bot,
        },
    )
    .await;

    let run = run_of(&submit(&mut home.socket, home.chat, "list", None).await);
    let shown = wait_run(&mut home.socket, run).await;
    assert_eq!(shown["status"], "succeeded", "{shown}");
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "a listing reads the projection and asks nobody"
    );
    let finished = finished_actions(&running, run).await;
    assert_eq!(finished.len(), 1, "{finished:?}");
    let listed: serde_json::Value =
        serde_json::from_str(finished[0].data["output"].as_str().unwrap()).unwrap();
    let computers = listed["computers"].as_array().unwrap();
    let home_entry = computers
        .iter()
        .find(|entry| entry["id"] == json!(home.computer))
        .expect("the Home Computer is listed");
    assert_eq!(home_entry["kind"], "ssh");
    assert_eq!(home_entry["status"], "ready");
    assert_eq!(home_entry["path_style"], "posix");
    assert_eq!(home_entry["capabilities"]["read_only"], false);
    let granted_entry = computers
        .iter()
        .find(|entry| entry["id"] == json!(granted))
        .expect("the granted Computer is listed");
    assert_eq!(granted_entry["status"], "ready");
    assert_eq!(
        granted_entry["capabilities"]["read_only"], true,
        "a read-only host says so: {granted_entry}"
    );
    assert_eq!(granted_entry["capabilities"]["grants"], false);

    home.teardown(running).await;
}
