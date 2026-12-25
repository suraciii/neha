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
        working_dir: workspace,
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
        let (base, provider_task) = scripted_provider(script).await;
        Self::open_with_provider(running, invite, read_only, workspace, base, provider_task).await
    }

    /// Opens a Space whose Provider holds some replies until the test opens
    /// their gates.
    async fn open_gated(
        running: &Running,
        invite: &str,
        workspace: Workspace,
        script: Vec<ScriptedReply>,
    ) -> (Self, Vec<Gate>) {
        let (base, provider_task, gates, _recorded) = gated_provider(script).await;
        let bot =
            Self::open_with_provider(running, invite, false, workspace, base, provider_task).await;
        (bot, gates)
    }

    async fn open_with_provider(
        running: &Running,
        invite: &str,
        read_only: bool,
        workspace: Workspace,
        provider: String,
        provider_task: tokio::task::JoinHandle<()>,
    ) -> Self {
        let (mut socket, _token) = admin(running, invite).await;
        command(&mut socket, Id::new(), provider_add(provider)).await;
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

/// Waits until one Run has recorded the given number of finished actions.
async fn wait_finished_actions(
    running: &Running,
    run: Id,
    count: usize,
) -> Vec<neha::record::Event> {
    for _ in 0..500 {
        let actions = finished_actions(running, run).await;
        if actions.len() >= count {
            return actions;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("run {run} never recorded {count} finished actions");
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
async fn a_granted_ssh_command_asks_ssh_action_even_after_a_read_on_its_home() {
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
    // one asks the same SSH card: a read on the Bot's own Home is no external
    // taint, so no pivot card replaces the machine-bound SSH card. The card
    // still names the granted host and offers the lasting answer a later
    // command there would otherwise need again.
    let second = run_of(&submit(&mut home.socket, home.chat, "two", None).await);
    let card = answer_card(&mut home.socket, second, "ssh_action", false).await;
    assert_eq!(card["computer"], json!(granted), "{card}");
    assert!(
        card["lasting_scope"].is_object(),
        "the card offers the machine-bound lasting answer: {card}"
    );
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
    // granted one. An SSH destination keeps its ordinary SSH card.
    let run = run_of(&submit(&mut home.socket, home.chat, "copy", None).await);
    answer_card(&mut home.socket, run, "ssh_action", false).await;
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
            working_dir: None,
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

#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_approval_does_not_authorize_a_computer_that_moved() {
    let (_dir, running, invite) = running().await;
    let transfer = json!({
        "from_path": "note.txt",
        "to_path": "copied.txt",
        "from_computer": "Alpha",
        "to_computer": "Beta",
    });
    let mut home = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![tool("transfer_file", transfer), text("done")],
    )
    .await;
    let alpha = MockSshServer::start().await;
    let beta = MockSshServer::start().await;
    std::fs::write(alpha.root().join("note.txt"), "from alpha").unwrap();
    let alpha_computer = add_ssh_computer(
        &mut home.socket,
        &alpha,
        "Alpha",
        false,
        Workspace::ServerRoot,
    )
    .await;
    let beta_computer = add_ssh_computer(
        &mut home.socket,
        &beta,
        "Beta",
        false,
        Workspace::ServerRoot,
    )
    .await;
    for computer in [alpha_computer, beta_computer] {
        command(
            &mut home.socket,
            Id::new(),
            CommandCall::ComputerGrantAdd {
                computer,
                bot: home.bot,
            },
        )
        .await;
    }
    let approved = beta.root().join("approved");
    let moved = beta.root().join("moved");
    std::fs::create_dir_all(&approved).unwrap();
    std::fs::create_dir_all(&moved).unwrap();
    move_ssh_workspace(&mut home.socket, beta_computer, &approved).await;

    // The copy's card records the receiving Computer's settings, so moving
    // that Computer while the card waits must stop the bytes from landing. An
    // SSH destination asks through its ordinary SSH card.
    let run = run_of(&submit(&mut home.socket, home.chat, "copy", None).await);
    let card = approval_for_run(&mut home.socket, run).await;
    assert_eq!(card["reason"], "ssh_action", "{card}");
    let sealed = requested_approvals(&running, run).await;
    assert_eq!(sealed.len(), 1, "{sealed:?}");
    assert!(
        sealed[0].data["ssh_settings"].is_string(),
        "the copy card seals the receiving Computer's settings: {}",
        sealed[0].data
    );
    move_ssh_workspace(&mut home.socket, beta_computer, &moved).await;
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut home.socket, approval, true, false).await;

    assert_eq!(wait_run(&mut home.socket, run).await["status"], "succeeded");
    let finished = finished_actions(&running, run).await;
    assert_eq!(finished.len(), 1, "{finished:?}");
    assert_eq!(finished[0].data["status"], "failed");
    assert!(
        action_text(&finished[0]).contains(APPROVAL_SETTINGS_CHANGED),
        "the copy is refused in the sealed-settings words: {}",
        action_text(&finished[0])
    );
    assert!(!approved.join("copied.txt").exists());
    assert!(
        !moved.join("copied.txt").exists(),
        "the directory the owner moved to receives nothing either"
    );

    home.teardown(running).await;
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

#[tokio::test(flavor = "multi_thread")]
async fn a_granted_ssh_write_card_names_the_targets_workspace() {
    let (_dir, running, invite) = running().await;
    let mut home = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![
            tool(
                "write_file",
                json!({"path": "report.txt", "content": "done", "computer": "Remote Box"}),
            ),
            text("done"),
        ],
    )
    .await;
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

    // The Run works in a directory on its SSH Home; the granted Computer only
    // has its own Workspace, so the card, its recorded directory, and the
    // lasting scope must all name that Workspace.
    let home_directory = remote_root(&home.server);
    let target_directory = remote_root(&remote);
    let run = run_of(&submit_in(&mut home.socket, home.chat, "write", &home_directory).await);
    let card = approval_for_run(&mut home.socket, run).await;
    assert_eq!(card["reason"], "ssh_action", "{card}");
    assert_eq!(
        card["cwd"],
        json!(target_directory),
        "the card names the target's directory, not the Run's: {card}"
    );
    assert_eq!(
        card["lasting_scope"],
        json!({"files": {"path": target_directory}}),
        "the lasting scope is the target's own directory: {card}"
    );
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut home.socket, approval, true, false).await;
    assert_eq!(wait_run(&mut home.socket, run).await["status"], "succeeded");
    assert_eq!(
        std::fs::read_to_string(remote.root().join("report.txt")).unwrap(),
        "done"
    );

    home.teardown(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_card_copies_from_the_computers_it_approved_after_a_rename() {
    let (_dir, running, invite) = running().await;
    let transfer = json!({
        "from_path": "note.txt",
        "to_path": "copied.txt",
        "from_computer": "Alpha",
        "to_computer": "Beta",
    });
    let mut home = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![tool("transfer_file", transfer), text("done")],
    )
    .await;
    let alpha = MockSshServer::start().await;
    let beta = MockSshServer::start().await;
    std::fs::write(alpha.root().join("note.txt"), "from alpha").unwrap();
    std::fs::write(beta.root().join("note.txt"), "from beta").unwrap();
    let alpha_computer = add_ssh_computer(
        &mut home.socket,
        &alpha,
        "Alpha",
        false,
        Workspace::ServerRoot,
    )
    .await;
    let beta_computer = add_ssh_computer(
        &mut home.socket,
        &beta,
        "Beta",
        false,
        Workspace::ServerRoot,
    )
    .await;
    for computer in [alpha_computer, beta_computer] {
        command(
            &mut home.socket,
            Id::new(),
            CommandCall::ComputerGrantAdd {
                computer,
                bot: home.bot,
            },
        )
        .await;
    }

    let run = run_of(&submit(&mut home.socket, home.chat, "copy", None).await);
    let card = approval_for_run(&mut home.socket, run).await;
    assert_eq!(card["reason"], "ssh_action", "{card}");
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();

    // Swap the two names while the card waits. The recorded ends must not
    // follow the names: the copy still leaves Alpha and lands on Beta.
    for (computer, name) in [(alpha_computer, "Beta"), (beta_computer, "Alpha")] {
        command(
            &mut home.socket,
            Id::new(),
            CommandCall::ComputerSshUpdate(ComputerSshUpdate {
                computer,
                name: Some(name.to_owned()),
                host: None,
                port: None,
                username: None,
                auth: None,
                host_key_fingerprint: None,
                working_dir: None,
                sharing: None,
                read_only: None,
            }),
        )
        .await;
    }

    decide_approval(&mut home.socket, approval, true, false).await;
    assert_eq!(wait_run(&mut home.socket, run).await["status"], "succeeded");
    assert_eq!(
        std::fs::read_to_string(beta.root().join("copied.txt")).unwrap(),
        "from alpha",
        "the bytes left the Computer the card was made for"
    );
    assert!(
        !alpha.root().join("copied.txt").exists(),
        "the renamed Computer receives nothing"
    );

    home.teardown(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ssh_home_settings_change_refuses_the_next_action() {
    let (_dir, running, invite) = running().await;
    let (mut bot, gates) = SshBot::open_gated(
        &running,
        &invite,
        Workspace::ServerRoot,
        vec![
            tool("shell", json!({"command": "printf one"})),
            hold_tool("shell", json!({"command": "printf two"})),
            text("done"),
        ],
    )
    .await;

    // A lasting answer binds the first command's prefix, so the next command
    // runs without a card and reaches the Run's own SSH runtime.
    let run = run_of(&submit(&mut bot.socket, bot.chat, "run", None).await);
    answer_card(&mut bot.socket, run, "ssh_action", true).await;
    let finished = wait_finished_actions(&running, run, 1).await;
    assert_eq!(
        finished[0].data["status"],
        "succeeded",
        "{}",
        action_text(&finished[0])
    );

    // The Run is still in flight at its held reply, so its runtime keeps the
    // snapshot the Run began with. The owner moves the Computer now; the
    // action that follows must not run under the old snapshot.
    let connections = bot.server.connections();
    let authentications = bot.server.authentications();
    let moved = bot.server.root().join("moved");
    std::fs::create_dir_all(&moved).unwrap();
    command(
        &mut bot.socket,
        Id::new(),
        CommandCall::ComputerSshUpdate(ComputerSshUpdate {
            computer: bot.computer,
            name: None,
            host: None,
            port: None,
            username: None,
            auth: None,
            host_key_fingerprint: None,
            working_dir: Some(moved.to_string_lossy().into_owned()),
            sharing: None,
            read_only: None,
        }),
    )
    .await;
    gates[0].open();

    assert_eq!(wait_run(&mut bot.socket, run).await["status"], "succeeded");
    let finished = finished_actions(&running, run).await;
    assert_eq!(finished.len(), 2, "{finished:?}");
    assert_eq!(finished[1].data["status"], "failed");
    assert!(
        action_text(&finished[1]).contains("changed after this Run began"),
        "the stale snapshot is refused in the pool's words: {}",
        action_text(&finished[1])
    );
    assert_eq!(
        bot.server.connections(),
        connections,
        "the refused action never dials"
    );
    assert_eq!(
        bot.server.authentications(),
        authentications,
        "the refused action sends no credential"
    );

    bot.teardown(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_granted_ssh_settings_change_rebinds_the_next_action() {
    let (_dir, running, invite) = running().await;
    let (mut home, gates) = SshBot::open_gated(
        &running,
        &invite,
        Workspace::ServerRoot,
        vec![
            tool(
                "write_file",
                json!({"path": "one.txt", "content": "one", "computer": "Remote Box"}),
            ),
            text("done"),
            tool(
                "write_file",
                json!({"path": "first.txt", "content": "first", "computer": "Remote Box"}),
            ),
            hold_tool(
                "write_file",
                json!({"path": "report.txt", "content": "two", "computer": "Remote Box"}),
            ),
            text("done"),
        ],
    )
    .await;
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

    // A lasting answer binds a rule to the granted Computer, so the next Run
    // writes there without a card and keeps one bound runtime across its
    // actions.
    let first = run_of(&submit(&mut home.socket, home.chat, "write", None).await);
    answer_card(&mut home.socket, first, "ssh_action", true).await;
    assert_eq!(
        wait_run(&mut home.socket, first).await["status"],
        "succeeded"
    );
    assert_eq!(
        std::fs::read_to_string(remote.root().join("one.txt")).unwrap(),
        "one"
    );

    // The second Run binds the granted runtime on its first write, then waits
    // at its held reply. The owner moves the granted Computer's workspace to a
    // directory under the approved one, so the lasting rule still covers the
    // write; the runtime, though, is from the generation before the change.
    let second = run_of(&submit(&mut home.socket, home.chat, "write again", None).await);
    let finished = wait_finished_actions(&running, second, 1).await;
    assert_eq!(
        finished[0].data["status"],
        "succeeded",
        "{}",
        action_text(&finished[0])
    );
    assert_eq!(
        std::fs::read_to_string(remote.root().join("first.txt")).unwrap(),
        "first"
    );
    let moved = remote.root().join("moved");
    std::fs::create_dir_all(&moved).unwrap();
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
            working_dir: Some(moved.to_string_lossy().into_owned()),
            sharing: None,
            read_only: None,
        }),
    )
    .await;
    gates[0].open();

    assert_eq!(
        wait_run(&mut home.socket, second).await["status"],
        "succeeded"
    );
    let finished = finished_actions(&running, second).await;
    assert_eq!(finished.len(), 2, "{finished:?}");
    assert_eq!(
        finished[1].data["status"],
        "succeeded",
        "{}",
        action_text(&finished[1])
    );
    assert_eq!(
        std::fs::read_to_string(moved.join("report.txt")).unwrap(),
        "two",
        "the action after the change runs in the new workspace"
    );
    assert!(
        !remote.root().join("report.txt").exists(),
        "the old workspace receives nothing"
    );

    home.teardown(running).await;
}

/// The sentence dispatch returns when an answered approval no longer names the
/// SSH Computer it was given for.
const APPROVAL_SETTINGS_CHANGED: &str = "the SSH Computer changed while its approval waited, so the approved action was not run; ask again";

/// Moves one SSH Computer's default remote directory to another mock subtree.
async fn move_ssh_workspace(socket: &mut Socket, computer: Id, workspace: &std::path::Path) {
    command(
        socket,
        Id::new(),
        CommandCall::ComputerSshUpdate(ComputerSshUpdate {
            computer,
            name: None,
            host: None,
            port: None,
            username: None,
            auth: None,
            host_key_fingerprint: None,
            working_dir: Some(workspace.to_string_lossy().into_owned()),
            sharing: None,
            read_only: None,
        }),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_granted_ssh_approval_does_not_authorize_a_computer_that_moved() {
    let (_dir, running, invite) = running().await;
    let mut home = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![
            tool(
                "write_file",
                json!({"path": "first.txt", "content": "one", "computer": "Remote Box"}),
            ),
            text("done"),
            tool(
                "write_file",
                json!({"path": "second.txt", "content": "two", "computer": "Remote Box"}),
            ),
            text("done"),
        ],
    )
    .await;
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

    let approved = remote.root().join("approved");
    let moved = remote.root().join("moved");
    std::fs::create_dir_all(&approved).unwrap();
    std::fs::create_dir_all(&moved).unwrap();
    move_ssh_workspace(&mut home.socket, granted, &approved).await;

    // The card asks about a relative write in the Computer's current
    // directory, so it records the settings that directory comes from.
    let run = run_of(&submit(&mut home.socket, home.chat, "write", None).await);
    let card = approval_for_run(&mut home.socket, run).await;
    assert_eq!(card["reason"], "ssh_action", "{card}");
    assert_eq!(card["cwd"], json!(approved), "{card}");
    let sealed = requested_approvals(&running, run).await;
    assert_eq!(sealed.len(), 1, "{sealed:?}");
    assert!(
        sealed[0].data["ssh_settings"].is_string(),
        "the card seals the SSH settings it was made for: {}",
        sealed[0].data
    );
    // The owner moves the default remote directory while the User still has to
    // answer.
    move_ssh_workspace(&mut home.socket, granted, &moved).await;
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut home.socket, approval, true, false).await;

    assert_eq!(wait_run(&mut home.socket, run).await["status"], "succeeded");
    let finished = finished_actions(&running, run).await;
    assert_eq!(finished.len(), 1, "{finished:?}");
    assert_eq!(finished[0].data["status"], "failed");
    assert!(
        action_text(&finished[0]).contains(APPROVAL_SETTINGS_CHANGED),
        "the answer is refused in the sealed-settings words: {}",
        action_text(&finished[0])
    );
    assert!(
        !approved.join("first.txt").exists(),
        "the directory the card named receives nothing"
    );
    assert!(
        !moved.join("first.txt").exists(),
        "the directory the owner moved to receives nothing either"
    );

    // A card answered without a change still runs the write it approved.
    let second = run_of(&submit(&mut home.socket, home.chat, "write again", None).await);
    let card = approval_for_run(&mut home.socket, second).await;
    assert_eq!(card["reason"], "ssh_action", "{card}");
    let sealed = requested_approvals(&running, second).await;
    assert_eq!(sealed.len(), 1, "{sealed:?}");
    assert!(
        sealed[0].data["ssh_settings"].is_string(),
        "the second card seals its settings too: {}",
        sealed[0].data
    );
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut home.socket, approval, true, false).await;
    assert_eq!(
        wait_run(&mut home.socket, second).await["status"],
        "succeeded"
    );
    assert_eq!(
        std::fs::read_to_string(moved.join("second.txt")).unwrap(),
        "two",
        "an unchanged answer runs in the directory the card named"
    );
    assert!(!approved.join("second.txt").exists());

    home.teardown(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_home_ssh_approval_does_not_authorize_a_computer_that_moved() {
    let (_dir, running, invite) = running().await;
    let mut bot = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![
            tool(
                "write_file",
                json!({"path": "report.txt", "content": "done"}),
            ),
            text("done"),
        ],
    )
    .await;
    let approved = bot.server.root().join("approved");
    let moved = bot.server.root().join("moved");
    std::fs::create_dir_all(&approved).unwrap();
    std::fs::create_dir_all(&moved).unwrap();
    move_ssh_workspace(&mut bot.socket, bot.computer, &approved).await;

    let run = run_of(&submit(&mut bot.socket, bot.chat, "write", None).await);
    let card = approval_for_run(&mut bot.socket, run).await;
    assert_eq!(card["reason"], "ssh_action", "{card}");
    assert_eq!(card["computer"], json!(bot.computer), "{card}");
    assert_eq!(card["cwd"], json!(approved), "{card}");
    let sealed = requested_approvals(&running, run).await;
    assert_eq!(sealed.len(), 1, "{sealed:?}");
    assert!(
        sealed[0].data["ssh_settings"].is_string(),
        "the Home Computer's card seals its settings: {}",
        sealed[0].data
    );
    // The owner moves the Home Computer's default remote directory while the
    // card waits: the Run's own SSH snapshot is stale, and the answer no
    // longer names the directory it was given for.
    move_ssh_workspace(&mut bot.socket, bot.computer, &moved).await;
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut bot.socket, approval, true, false).await;

    assert_eq!(wait_run(&mut bot.socket, run).await["status"], "succeeded");
    let finished = finished_actions(&running, run).await;
    assert_eq!(finished.len(), 1, "{finished:?}");
    assert_eq!(finished[0].data["status"], "failed");
    assert!(
        action_text(&finished[0]).contains(APPROVAL_SETTINGS_CHANGED),
        "the answer is refused in the sealed-settings words: {}",
        action_text(&finished[0])
    );
    assert!(!approved.join("report.txt").exists());
    assert!(
        !moved.join("report.txt").exists(),
        "the directory the owner moved to receives nothing either"
    );

    bot.teardown(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_whose_destination_loses_the_write_is_unknown() {
    let (_dir, running, invite) = running().await;
    let transfer = json!({
        "from_path": "note.txt",
        "to_path": "copied.txt",
        "from_computer": "Remote Box",
    });
    let (base, provider_task) =
        scripted_provider(vec![tool("transfer_file", transfer), text("done")]).await;
    let (mut socket, _token) = admin(&running, &invite).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    // The destination host receives the write request and then reports the
    // connection lost, so whether the bytes landed there is unknown.
    let home_server = MockSshServer::start_with(neha_space::test_support::ssh::MockHooks {
        sftp_write_loss_after: Some(0),
        ..neha_space::test_support::ssh::MockHooks::default()
    })
    .await;
    let home = add_ssh_computer(
        &mut socket,
        &home_server,
        "Build Box",
        false,
        Workspace::ServerRoot,
    )
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(home))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    // The source is a granted SSH Computer that really holds the file.
    let remote = MockSshServer::start().await;
    std::fs::write(remote.root().join("note.txt"), "copy me").unwrap();
    let source = add_ssh_computer(
        &mut socket,
        &remote,
        "Remote Box",
        false,
        Workspace::ServerRoot,
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: source,
            bot,
        },
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "copy", None).await);
    let card = approval_for_run(&mut socket, run).await;
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;

    let shown = wait_run(&mut socket, run).await;
    assert_eq!(shown["status"], "failed", "{shown}");
    let finished = finished_actions(&running, run).await;
    assert_eq!(finished.len(), 1, "{finished:?}");
    assert_eq!(
        finished[0].data["status"],
        "unknown",
        "a lost write answer leaves the transfer unknown: {}",
        action_text(&finished[0])
    );
    assert!(
        action_text(&finished[0]).contains("whether the bytes arrived is unknown"),
        "{}",
        action_text(&finished[0])
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_approval_does_not_authorize_a_source_computer_that_moved() {
    let (_dir, running, invite) = running().await;
    let transfer = json!({
        "from_path": "note.txt",
        "to_path": "copied.txt",
        "from_computer": "Alpha",
        "to_computer": "Beta",
    });
    let mut home = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![tool("transfer_file", transfer), text("done")],
    )
    .await;
    let alpha = MockSshServer::start().await;
    let beta = MockSshServer::start().await;
    std::fs::write(alpha.root().join("note.txt"), "from alpha").unwrap();
    let alpha_computer = add_ssh_computer(
        &mut home.socket,
        &alpha,
        "Alpha",
        false,
        Workspace::ServerRoot,
    )
    .await;
    let beta_computer = add_ssh_computer(
        &mut home.socket,
        &beta,
        "Beta",
        false,
        Workspace::ServerRoot,
    )
    .await;
    for computer in [alpha_computer, beta_computer] {
        command(
            &mut home.socket,
            Id::new(),
            CommandCall::ComputerGrantAdd {
                computer,
                bot: home.bot,
            },
        )
        .await;
    }

    // The copy's card records the source Computer's settings, so moving that
    // Computer while the card waits must stop the bytes from being read. The
    // SSH destination asks through its ordinary SSH card, which still seals
    // the source.
    let run = run_of(&submit(&mut home.socket, home.chat, "copy", None).await);
    let card = approval_for_run(&mut home.socket, run).await;
    assert_eq!(card["reason"], "ssh_action", "{card}");
    let sealed = requested_approvals(&running, run).await;
    assert_eq!(sealed.len(), 1, "{sealed:?}");
    assert!(
        sealed[0].data["transfer_from_settings"].is_string(),
        "the copy card seals the source Computer's settings: {}",
        sealed[0].data
    );
    let moved = alpha.root().join("moved");
    std::fs::create_dir_all(&moved).unwrap();
    move_ssh_workspace(&mut home.socket, alpha_computer, &moved).await;
    let dials = (alpha.connections(), beta.connections());
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut home.socket, approval, true, false).await;

    assert_eq!(wait_run(&mut home.socket, run).await["status"], "succeeded");
    let finished = finished_actions(&running, run).await;
    assert_eq!(finished.len(), 1, "{finished:?}");
    assert_eq!(finished[0].data["status"], "failed");
    assert!(
        action_text(&finished[0]).contains(APPROVAL_SETTINGS_CHANGED),
        "the copy is refused in the sealed-settings words: {}",
        action_text(&finished[0])
    );
    assert_eq!(
        (alpha.connections(), beta.connections()),
        dials,
        "the refused copy reads no byte from the moved source"
    );
    assert!(
        !beta.root().join("copied.txt").exists(),
        "the destination receives nothing"
    );

    home.teardown(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_refuses_a_destination_changed_while_the_source_is_read() {
    let (_dir, running, invite) = running().await;
    let transfer = json!({
        "from_path": "note.txt",
        "to_path": "copied.txt",
        "from_computer": "Alpha",
        "to_computer": "Beta",
    });
    let mut home = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![tool("transfer_file", transfer), text("done")],
    )
    .await;
    // The source answers two SFTP requests and holds the read that follows, so
    // the test learns the copy is mid-read before it moves the destination.
    let gate = neha_space::test_support::ssh::StallGate::new();
    let alpha = MockSshServer::start_with(neha_space::test_support::ssh::MockHooks {
        sftp_request_gate_after: Some(2),
        sftp_request_gate: Some(gate.clone()),
        ..neha_space::test_support::ssh::MockHooks::default()
    })
    .await;
    let beta = MockSshServer::start().await;
    std::fs::write(alpha.root().join("note.txt"), "from alpha").unwrap();
    let alpha_computer = add_ssh_computer(
        &mut home.socket,
        &alpha,
        "Alpha",
        false,
        Workspace::ServerRoot,
    )
    .await;
    let beta_computer = add_ssh_computer(
        &mut home.socket,
        &beta,
        "Beta",
        false,
        Workspace::ServerRoot,
    )
    .await;
    for computer in [alpha_computer, beta_computer] {
        command(
            &mut home.socket,
            Id::new(),
            CommandCall::ComputerGrantAdd {
                computer,
                bot: home.bot,
            },
        )
        .await;
    }
    let approved = beta.root().join("approved");
    std::fs::create_dir_all(&approved).unwrap();
    move_ssh_workspace(&mut home.socket, beta_computer, &approved).await;

    let run = run_of(&submit(&mut home.socket, home.chat, "copy", None).await);
    let card = approval_for_run(&mut home.socket, run).await;
    assert_eq!(card["reason"], "ssh_action", "{card}");
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut home.socket, approval, true, false).await;
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(10), gate.wait_entered())
            .await
            .is_ok(),
        "the copy reached the source read before any destination write"
    );

    // The owner moves the destination while the source is still being read.
    // The runtime the copy bound must not be rebound to the new directory.
    let moved = beta.root().join("moved");
    std::fs::create_dir_all(&moved).unwrap();
    move_ssh_workspace(&mut home.socket, beta_computer, &moved).await;
    gate.release();

    assert_eq!(wait_run(&mut home.socket, run).await["status"], "succeeded");
    let finished = finished_actions(&running, run).await;
    assert_eq!(finished.len(), 1, "{finished:?}");
    assert_eq!(finished[0].data["status"], "failed");
    assert!(
        action_text(&finished[0]).contains("changed after this Run began"),
        "the changed destination is refused before the write: {}",
        action_text(&finished[0])
    );
    assert!(!approved.join("copied.txt").exists());
    assert!(
        !moved.join("copied.txt").exists(),
        "the directory the destination moved to receives nothing"
    );

    home.teardown(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_to_a_local_computer_seals_the_ssh_source_settings() {
    let (_dir, running, invite) = running().await;
    let transfer = json!({
        "from_path": "note.txt",
        "to_path": "copied.txt",
        "from_computer": "Remote Box",
    });
    let mut local = local_bot(
        &running,
        &invite,
        vec![tool("transfer_file", transfer), text("done")],
    )
    .await;
    let remote = MockSshServer::start().await;
    std::fs::write(remote.root().join("note.txt"), "copy me").unwrap();
    let source = add_ssh_computer(
        &mut local.socket,
        &remote,
        "Remote Box",
        false,
        Workspace::ServerRoot,
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: source,
            bot: local.bot,
        },
    )
    .await;

    // The Local Home destination is used for the first time, so its card is
    // the owner's first-use question. That card records the SSH source it
    // resolved and seals that source's settings, so moving the source while
    // the card waits refuses the copy instead of reading from an unseen
    // machine.
    let run = run_of(&submit(&mut local.socket, local.chat, "copy", None).await);
    let card = approval_for_run(&mut local.socket, run).await;
    assert_eq!(card["reason"], "first_use_local", "{card}");
    let sealed = requested_approvals(&running, run).await;
    assert_eq!(sealed.len(), 1, "{sealed:?}");
    assert_eq!(
        sealed[0].data["transfer_from"],
        json!(source),
        "the Local destination card records the SSH source: {}",
        sealed[0].data
    );
    assert!(
        sealed[0].data["transfer_from_settings"].is_string(),
        "the Local destination card seals the source settings: {}",
        sealed[0].data
    );
    let moved = remote.root().join("moved");
    std::fs::create_dir_all(&moved).unwrap();
    move_ssh_workspace(&mut local.socket, source, &moved).await;
    let dials = remote.connections();
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;

    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );
    let finished = finished_actions(&running, run).await;
    assert_eq!(finished.len(), 1, "{finished:?}");
    assert_eq!(finished[0].data["status"], "failed");
    assert!(
        action_text(&finished[0]).contains(APPROVAL_SETTINGS_CHANGED),
        "the copy is refused in the sealed-settings words: {}",
        action_text(&finished[0])
    );
    assert_eq!(
        remote.connections(),
        dials,
        "the refused copy reads no byte from the moved source"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stale_ssh_card_cannot_become_a_lasting_rule_and_fails_once() {
    let (_dir, running, invite) = running().await;
    let mut bot = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![
            tool("shell", json!({"command": "printf hello"})),
            text("done"),
        ],
    )
    .await;

    let run = run_of(&submit(&mut bot.socket, bot.chat, "say hello", None).await);
    let card = approval_for_run(&mut bot.socket, run).await;
    assert_eq!(card["reason"], "ssh_action", "{card}");
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();

    // The owner re-points the Computer at another mock while the User still
    // has to answer: another host, port, and pinned key.
    let other = MockSshServer::start().await;
    command(
        &mut bot.socket,
        Id::new(),
        CommandCall::ComputerSshUpdate(ComputerSshUpdate {
            computer: bot.computer,
            name: None,
            host: Some("127.0.0.1".to_owned()),
            port: Some(other.port()),
            username: Some("tester".to_owned()),
            auth: Some(SshAuthInput::Password {
                password: other.password().to_owned(),
            }),
            host_key_fingerprint: Some(other.fingerprint().to_owned()),
            working_dir: None,
            sharing: None,
            read_only: None,
        }),
    )
    .await;

    // An Always allow would write a rule for the machine the card named, so it
    // is refused; nothing is recorded and the card stays answerable.
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut bot.socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval,
            allow: true,
            lasting: true,
            outgoing_draft: None,
        },
    )
    .await;
    assert!(
        matches!(
            refused,
            Err((ErrorCode::InvalidArgument, ref message))
                if message.contains(
                    "the SSH Computer changed while its approval waited, so this approval can only allow this action once"
                )
        ),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before,
        "a refused lasting answer writes nothing"
    );
    let rules: Vec<_> = live_record(&running)
        .await
        .into_iter()
        .filter(|event| event.kind == EventKind::RuleAdded)
        .collect();
    assert!(
        rules.is_empty(),
        "the stale card wrote no lasting rule: {rules:?}"
    );

    // Allowing this action once is accepted. Dispatch then refuses it because
    // the machine the card was written for is gone, and the once answer writes
    // no rule either.
    decide_approval(&mut bot.socket, approval, true, false).await;
    assert_eq!(wait_run(&mut bot.socket, run).await["status"], "succeeded");
    let finished = finished_actions(&running, run).await;
    assert_eq!(finished.len(), 1, "{finished:?}");
    assert_eq!(finished[0].data["status"], "failed");
    assert!(
        action_text(&finished[0]).contains(APPROVAL_SETTINGS_CHANGED),
        "the once answer is refused in the sealed-settings words: {}",
        action_text(&finished[0])
    );
    let rules: Vec<_> = live_record(&running)
        .await
        .into_iter()
        .filter(|event| event.kind == EventKind::RuleAdded)
        .collect();
    assert!(rules.is_empty(), "a once answer writes no rule: {rules:?}");

    bot.teardown(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unnameable_ssh_path_asks_an_explicit_prefix_rule_through_a_card() {
    let (_dir, running, invite) = running().await;
    let mut bot = SshBot::open(
        &running,
        &invite,
        false,
        Workspace::ServerRoot,
        vec![
            tool("read_file", json!({"path": "../private/notes"})),
            text("done"),
        ],
    )
    .await;
    // The owner asks to be asked before one folder is read on this Computer.
    command(
        &mut bot.socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot: bot.bot,
            effect: neha::record::RuleEffect::Ask,
            tool: "read_file".to_owned(),
            command_prefix: None,
            path_prefix: Some(format!("{}/private", remote_root(&bot.server))),
            skill: None,
            script: None,
            server: None,
            computer: Some(bot.computer),
        },
    )
    .await;

    // The path leaves the base directory, so the Space cannot judge it
    // against the prefix. The card still reaches the User, names no rule the
    // path could not be judged against, and is marked ambiguous.
    let run = run_of(&submit(&mut bot.socket, bot.chat, "read the notes", None).await);
    let card = approval_for_run(&mut bot.socket, run).await;
    assert_eq!(card["reason"], "rule", "{card}");
    assert_eq!(card["ambiguous"], true, "{card}");
    assert!(card["rule"].is_null(), "the card names no rule: {card}");
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut bot.socket, approval, true, false).await;
    assert_eq!(wait_run(&mut bot.socket, run).await["status"], "succeeded");

    bot.teardown(running).await;
}
