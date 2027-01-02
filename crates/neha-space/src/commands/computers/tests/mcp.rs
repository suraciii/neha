use super::*;
use crate::computer_link::AccessCapabilities;
use neha::computer::ComputerMcpServerConfig;
use neha_computer::channel::{CHANNEL_VERSION, HostFrame};

fn wire_server(name: &str) -> ComputerMcpServerConfig {
    ComputerMcpServerConfig {
        name: name.to_owned(),
        command: "npx".to_owned(),
        args: vec!["-y".to_owned(), "local-mcp".to_owned()],
        env: std::collections::BTreeMap::from([(
            "API_TOKEN".to_owned(),
            "owner-local-value".to_owned(),
        )]),
        cwd: Some("/home/ada/work".to_owned()),
        idle_timeout_secs: Some(600),
        startup_timeout_secs: Some(30),
        call_timeout_secs: Some(120),
    }
}

fn connect_test_link(
    links: &ComputerLinks,
    computer: Id,
    version: u32,
) -> (Arc<ComputerLink>, tokio::sync::mpsc::Receiver<HostFrame>) {
    let (frames, outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        crate::computer_link::ScreenDeclaration::default(),
        version,
        None,
    );
    (link, outgoing)
}

async fn computer_of_kind(kind: &str, workspace: &str) -> (TestSpace, Account, Id) {
    let (space, account) = computer_space().await;
    let computer = Id::new();
    let mut data = json!({
        "computer": computer,
        "owner": account.id,
        "kind": kind,
        "workspace": workspace,
        "name": "Test Computer",
        "sharing": "shared",
    });
    if kind == "ssh" {
        data["ssh"] = json!({
            "host": "build.example.com",
            "port": 22,
            "username": "ada",
            "host_key_fingerprint": "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "auth_kind": "private_key",
            "read_only": false,
        });
    }
    space
        .record(
            Id::new(),
            "mcp-config-computer-setup",
            vec![EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(account.id),
                data,
            )],
            json!({}),
        )
        .await;
    (space, account, computer)
}

#[tokio::test]
async fn a_local_owners_mcp_config_round_trips_without_record_writes() {
    let (space, account, computer) = computer_of_kind("local", "/home/ada/Neha").await;
    let links = ComputerLinks::new();
    let (link, mut outgoing) = connect_test_link(&links, computer, CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();
    let before = space.plane.store.last_seq().await.unwrap();
    let servers = vec![wire_server("local")];

    let mut set = Box::pin(computer_mcp_config_set(
        &context,
        &account,
        computer,
        servers.clone(),
    ));
    let (id, sent) = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(HostFrame::McpConfigSet { id, servers }) => (id, servers),
            other => panic!("expected the MCP configuration set, got {other:?}"),
        },
        result = &mut set => panic!("the set ended before its request: ok={}", result.is_ok()),
    };
    assert_eq!(sent, servers, "every field of the server table travels");
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        before,
        "the record waits for the Computer's answer"
    );
    link.deliver(
        id,
        Answer::McpConfig {
            servers: servers.clone(),
            error: None,
        },
    );
    let outcome = set.await.expect("the acknowledged replacement answers");
    assert_eq!(outcome.result["servers"], json!(servers));
    assert!(
        outcome.result.get("error").is_none(),
        "a successful save carries no error"
    );
    assert!(
        outcome.events.is_empty(),
        "the local table is never recorded"
    );
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        before,
        "the replacement writes nothing to the record"
    );

    let mut get = Box::pin(computer_mcp_config_get(&context, &account, computer));
    let id = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(HostFrame::McpConfigGet { id }) => id,
            other => panic!("expected the MCP configuration get, got {other:?}"),
        },
        result = &mut get => panic!("the get ended before its request: ok={}", result.is_ok()),
    };
    link.deliver(
        id,
        Answer::McpConfig {
            servers: servers.clone(),
            error: None,
        },
    );
    let outcome = get.await.expect("the configuration read answers");
    assert_eq!(outcome.result["servers"], json!(servers));
    assert!(outcome.events.is_empty());
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before);
}

#[tokio::test]
async fn a_daemon_below_the_computer_mcp_version_refuses_configuration_before_a_frame() {
    let (space, account, computer) = computer_of_kind("local", "/home/ada/Neha").await;
    let links = ComputerLinks::new();
    let (_link, mut outgoing) = connect_test_link(
        &links,
        computer,
        neha::computer::COMPUTER_MCP_CHANNEL_VERSION - 1,
    );
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();
    let expected = neha::computer::feature_unavailable_refusal(
        "Test Computer",
        neha::computer::ComputerFeature::ComputerMcp,
    );
    let get_error = computer_mcp_config_get(&context, &account, computer)
        .await
        .err()
        .expect("an old daemon cannot read Computer MCP configuration");
    assert_eq!(get_error.code(), ErrorCode::InvalidArgument, "{get_error}");
    assert_eq!(get_error.message(), expected);
    let set_error =
        computer_mcp_config_set(&context, &account, computer, vec![wire_server("local")])
            .await
            .err()
            .expect("an old daemon cannot change Computer MCP configuration");
    assert_eq!(set_error.code(), ErrorCode::InvalidArgument, "{set_error}");
    assert_eq!(set_error.message(), expected);
    assert!(
        outgoing.try_recv().is_err(),
        "no MCP configuration frame reaches a daemon below the Computer MCP version"
    );
}

#[tokio::test]
async fn a_daemon_configuration_refusal_travels_in_the_result_error() {
    let (space, account, computer) = computer_of_kind("local", "/home/ada/Neha").await;
    let links = ComputerLinks::new();
    let (link, mut outgoing) = connect_test_link(&links, computer, CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();
    let reason = "the Computer MCP server \"broken\" needs a command";

    let mut get = Box::pin(computer_mcp_config_get(&context, &account, computer));
    let id = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(HostFrame::McpConfigGet { id }) => id,
            other => panic!("expected the MCP configuration get, got {other:?}"),
        },
        result = &mut get => panic!("the get ended before its request: ok={}", result.is_ok()),
    };
    link.deliver(
        id,
        Answer::McpConfig {
            servers: vec![wire_server("local")],
            error: Some(reason.to_owned()),
        },
    );
    let outcome = get.await.expect("a daemon configuration error is data");
    assert_eq!(outcome.result["error"], json!(reason));
    assert_eq!(
        outcome.result["servers"],
        json!(vec![wire_server("local")]),
        "the current table travels beside the reason"
    );
    assert!(outcome.events.is_empty());
}

#[tokio::test]
async fn a_non_owner_including_an_admin_cannot_read_or_change_computer_mcp_config() {
    let (space, _account, computer) = computer_of_kind("local", "/home/ada/Neha").await;
    let links = ComputerLinks::new();
    let (_link, mut outgoing) = connect_test_link(&links, computer, CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();
    let admin = Account {
        id: Id::new(),
        display_name: "Admin Stranger".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };

    let error = computer_mcp_config_get(&context, &admin, computer)
        .await
        .err()
        .expect("a non-owner cannot read the owner's local MCP table");
    assert_eq!(error.code(), ErrorCode::NotFound, "{error}");
    let error = computer_mcp_config_set(&context, &admin, computer, vec![wire_server("local")])
        .await
        .err()
        .expect("a non-owner cannot change the owner's local MCP table");
    assert_eq!(error.code(), ErrorCode::NotFound, "{error}");
    assert!(
        outgoing.try_recv().is_err(),
        "no frame reaches the owner's Computer"
    );
}

#[tokio::test]
async fn mcp_config_refuses_ssh_process_local_hosted_and_offline() {
    // SSH Computers dial no daemon.
    let (space, account, computer) = computer_of_kind("ssh", "/srv").await;
    let links = ComputerLinks::new();
    let (_link, mut outgoing) = connect_test_link(&links, computer, CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let error = computer_mcp_config_get(&context.computers_env(), &account, computer)
        .await
        .err()
        .expect("an SSH Computer has no daemon channel");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert!(
        outgoing.try_recv().is_err(),
        "an SSH Computer receives no MCP configuration frame"
    );

    // A process-local Hosted Computer runs inside the Space and has no link.
    let (space, account, computer) = computer_of_kind("hosted", "/workspace").await;
    let links = ComputerLinks::new();
    let (_link, mut outgoing) = connect_test_link(&links, computer, CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let error = computer_mcp_config_get(&context.computers_env(), &account, computer)
        .await
        .err()
        .expect("a process-local Hosted Computer has no daemon channel");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert!(
        outgoing.try_recv().is_err(),
        "a process-local Hosted Computer receives no MCP configuration frame"
    );

    // A disconnected Local Computer is offline.
    let (space, account, computer) = computer_of_kind("local", "/home/ada/Neha").await;
    let links = ComputerLinks::new();
    let context = space.context_builder().links(&links).build();
    let error = computer_mcp_config_get(&context.computers_env(), &account, computer)
        .await
        .err()
        .expect("an offline Computer cannot answer");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    let error = computer_mcp_config_set(&context.computers_env(), &account, computer, vec![])
        .await
        .err()
        .expect("an offline Computer cannot answer");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
}

#[tokio::test]
async fn a_worker_backed_hosted_computer_serves_its_mcp_configuration() {
    let (space, account, computer) = computer_of_kind("hosted", "/workspace").await;
    let links = ComputerLinks::with_hosted_workers();
    let (link, mut outgoing) = connect_test_link(&links, computer, CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();

    let mut get = Box::pin(computer_mcp_config_get(&context, &account, computer));
    let id = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(HostFrame::McpConfigGet { id }) => id,
            other => panic!("expected the MCP configuration get, got {other:?}"),
        },
        result = &mut get => panic!("the get ended before its request: ok={}", result.is_ok()),
    };
    link.deliver(
        id,
        Answer::McpConfig {
            servers: vec![wire_server("local")],
            error: None,
        },
    );
    let outcome = get.await.expect("a worker-backed Hosted Computer answers");
    assert_eq!(outcome.result["servers"], json!(vec![wire_server("local")]));
}

#[tokio::test]
async fn a_set_with_an_invalid_table_is_refused_before_the_channel() {
    let (space, account, computer) = computer_of_kind("local", "/home/ada/Neha").await;
    let links = ComputerLinks::new();
    let (_link, mut outgoing) = connect_test_link(&links, computer, CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();

    let too_many: Vec<_> = (0..=neha::computer::COMPUTER_MCP_MAX_SERVERS)
        .map(|index| wire_server(&format!("server-{index}")))
        .collect();
    let error = computer_mcp_config_set(&context, &account, computer, too_many)
        .await
        .err()
        .expect("more servers than the limit is refused");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");

    let mut broken = wire_server("local");
    broken.command = "   ".to_owned();
    broken
        .env
        .insert("SECRET_KEY".to_owned(), "never-echo-this-value".to_owned());
    let error = computer_mcp_config_set(&context, &account, computer, vec![broken])
        .await
        .err()
        .expect("a blank command is refused");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert!(
        !error.message().contains("never-echo-this-value"),
        "a validation refusal never echoes an environment value: {}",
        error.message()
    );

    let duplicate = vec![wire_server("local"), wire_server("local")];
    let error = computer_mcp_config_set(&context, &account, computer, duplicate)
        .await
        .err()
        .expect("a duplicate server name is refused");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert!(
        outgoing.try_recv().is_err(),
        "a refused table never enters the Computer's channel"
    );
}

#[tokio::test]
async fn a_config_request_that_loses_its_channel_reports_the_computer_offline() {
    let (space, account, computer) = computer_of_kind("local", "/home/ada/Neha").await;
    let links = ComputerLinks::new();
    let (link, mut outgoing) = connect_test_link(&links, computer, CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();

    let mut set = Box::pin(computer_mcp_config_set(
        &context,
        &account,
        computer,
        vec![wire_server("local")],
    ));
    let id = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(HostFrame::McpConfigSet { id, .. }) => id,
            other => panic!("expected the MCP configuration set, got {other:?}"),
        },
        result = &mut set => panic!("the set ended before its request: ok={}", result.is_ok()),
    };
    link.deliver(id, Answer::Gone("the Computer disconnected".to_owned()));
    let error = set
        .await
        .err()
        .expect("a request lost with its channel is not a saved configuration");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
}

#[tokio::test]
async fn an_owner_tests_a_computer_mcp_server_and_scrubs_vault_secrets_on_failure() {
    let (space, account, computer) = computer_of_kind("local", "/home/ada/Neha").await;
    let links = ComputerLinks::new();
    let (link, mut outgoing) = connect_test_link(&links, computer, CHANNEL_VERSION);
    link.set_mcp_servers(vec![neha::computer::McpServerInfo {
        name: "playwright".to_owned(),
        state: neha::computer::McpServerState::Idle,
        tool_count: None,
    }]);
    let context = space.context_builder().links(&links).build();
    let computers_env = context.computers_env();
    let before = space.plane.store.last_seq().await.unwrap();

    // Successful test lists tools and updates the live snapshot without writing to the Record.
    let mut test_ok = Box::pin(computer_mcp_test(
        &computers_env,
        &account,
        computer,
        "playwright".to_owned(),
    ));
    let (id, server, refresh) = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(HostFrame::McpList { id, server, refresh }) => (id, server, refresh),
            other => panic!("expected HostFrame::McpList, got {other:?}"),
        },
        result = &mut test_ok => panic!("test ended before frame: ok={}", result.is_ok()),
    };
    assert_eq!(server, "playwright");
    assert!(
        refresh,
        "computer_mcp_test must ask the daemon to refresh live"
    );
    link.deliver(
        id,
        Answer::McpTools {
            tools: vec![
                neha::computer::McpToolInfo {
                    name: "navigate".to_owned(),
                    description: "Open a web page.\nWith whitespace.".to_owned(),
                    input_schema: json!({"type": "object"}),
                    read_only_hint: Some(true),
                    destructive_hint: false,
                },
                neha::computer::McpToolInfo {
                    name: "click".to_owned(),
                    description: String::new(),
                    input_schema: json!({"type": "object"}),
                    read_only_hint: None,
                    destructive_hint: false,
                },
            ],
            error: None,
        },
    );
    let outcome = test_ok.await.expect("owner test succeeds");
    assert_eq!(outcome.result["server"], json!("playwright"));
    assert_eq!(outcome.result["connected"], json!(true));
    assert_eq!(outcome.result["tool_count"], json!(2));
    assert_eq!(outcome.result["tools"][0]["name"], json!("navigate"));
    assert_eq!(
        outcome.result["tools"][0]["description"],
        json!("Open a web page. With whitespace.")
    );
    assert!(outcome.result.get("error").is_none());
    assert!(outcome.events.is_empty());
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before);

    // Seed a Vault secret previously exposed to this Computer and verify a failed test scrubs it.
    let secret_value = "ghp_super_secret_vault_token_9876543210";
    let vault_outcome = crate::commands::vault::vault_set(
        &context.vault_env(),
        &account,
        Id::new(),
        "test-vault-set".to_owned(),
        neha::surface::VaultSet {
            kind: neha::vault::VaultKind::Secret,
            name: "gh-token".to_owned(),
            label: "GitHub token".to_owned(),
            hint: "For testing redaction.".to_owned(),
            value: Some(secret_value.to_owned().into()),
            template: None,
            schema: None,
            values: None,
            secrets: None,
            bots: None,
        },
    )
    .await
    .expect("vault entry added");
    let entry_id: Id = serde_json::from_value(vault_outcome.result["entry"].clone()).unwrap();
    let bot_id = Id::new();
    let chat_id = Id::new();
    space
        .record(
            Id::new(),
            "vault-used",
            vec![
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(account.id),
                    json!({
                        "bot": bot_id,
                        "owner": account.id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat_id,
                    }),
                ),
                EventDraft::new(
                    EventKind::VaultUsed,
                    Author::Bot(bot_id),
                    json!({"entry": entry_id, "bot": bot_id, "computer": computer}),
                )
                .acting(account.id),
            ],
            json!({}),
        )
        .await;

    // Re-testing bypasses the cache and scrubs the exposed Vault secret from daemon stderr.
    let mut test_err = Box::pin(computer_mcp_test(
        &computers_env,
        &account,
        computer,
        "playwright".to_owned(),
    ));
    let id = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(HostFrame::McpList { id, .. }) => id,
            other => panic!("expected live HostFrame::McpList on re-test, got {other:?}"),
        },
        result = &mut test_err => panic!("re-test ended before frame: ok={}", result.is_ok()),
    };
    link.deliver(
        id,
        Answer::McpTools {
            tools: Vec::new(),
            error: Some(format!("failed with token {secret_value} in stderr")),
        },
    );
    let outcome = test_err
        .await
        .expect("daemon failure returns structured test result");
    assert_eq!(outcome.result["connected"], json!(false));
    assert_eq!(outcome.result["tool_count"], json!(0));
    let message = outcome.result["error"]
        .as_str()
        .expect("failed test includes an error");
    assert!(
        !message.contains(secret_value),
        "exposed Vault value must be scrubbed from test errors: {message}"
    );
    assert!(
        message.contains("failed with token"),
        "non-secret context stays readable: {message}"
    );
}

#[tokio::test]
async fn computer_mcp_test_enforces_ownership_names_and_daemon_boundaries() {
    // Non-owner (including an Admin) is refused as if the Computer did not exist.
    let (space, account, computer) = computer_of_kind("local", "/home/ada/Neha").await;
    let links = ComputerLinks::new();
    let (_link, mut outgoing) = connect_test_link(&links, computer, CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let computers_env = context.computers_env();
    let admin = Account {
        id: Id::new(),
        display_name: "Admin Stranger".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    let error = computer_mcp_test(&computers_env, &admin, computer, "playwright".to_owned())
        .await
        .err()
        .expect("non-owner cannot test Computer MCP");
    assert_eq!(error.code(), ErrorCode::NotFound, "{error}");

    // Invalid server name is refused before any frame leaves.
    let error = computer_mcp_test(&computers_env, &account, computer, "bad name!".to_owned())
        .await
        .err()
        .expect("invalid server name is refused");
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(outgoing.try_recv().is_err());

    // SSH Computer is refused.
    let (space, account, ssh_computer) = computer_of_kind("ssh", "/srv").await;
    let links = ComputerLinks::new();
    let (_link, mut outgoing) = connect_test_link(&links, ssh_computer, CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let error = computer_mcp_test(
        &context.computers_env(),
        &account,
        ssh_computer,
        "playwright".to_owned(),
    )
    .await
    .err()
    .expect("SSH Computer cannot test Computer MCP");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert!(
        outgoing.try_recv().is_err(),
        "an SSH Computer receives no MCP test frame"
    );

    // Process-local Hosted Computer is refused.
    let (space, account, hosted_computer) = computer_of_kind("hosted", "/workspace").await;
    let links = ComputerLinks::new();
    let (_link, mut outgoing) = connect_test_link(&links, hosted_computer, CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let error = computer_mcp_test(
        &context.computers_env(),
        &account,
        hosted_computer,
        "playwright".to_owned(),
    )
    .await
    .err()
    .expect("process-local Hosted Computer cannot test Computer MCP");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert!(
        outgoing.try_recv().is_err(),
        "a process-local Hosted Computer receives no MCP test frame"
    );

    // Worker-backed Hosted Computer succeeds.
    let links = ComputerLinks::with_hosted_workers();
    let (link, mut outgoing) = connect_test_link(&links, hosted_computer, CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let computers = context.computers_env();
    let mut test_hosted = Box::pin(computer_mcp_test(
        &computers,
        &account,
        hosted_computer,
        "playwright".to_owned(),
    ));
    let id = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(HostFrame::McpList { id, .. }) => id,
            other => panic!("expected HostFrame::McpList, got {other:?}"),
        },
        result = &mut test_hosted => panic!("hosted test ended before frame: ok={}", result.is_ok()),
    };
    link.deliver(
        id,
        Answer::McpTools {
            tools: Vec::new(),
            error: None,
        },
    );
    let outcome = test_hosted
        .await
        .expect("worker-backed hosted test answers");
    assert_eq!(outcome.result["connected"], json!(true));
    assert_eq!(outcome.result["tool_count"], json!(0));
}
