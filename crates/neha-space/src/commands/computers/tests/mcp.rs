use super::*;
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
    let mut context = space.context();
    context.links = &links;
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
    let mut context = space.context();
    context.links = &links;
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
    let mut context = space.context();
    context.links = &links;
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
    let mut context = space.context();
    context.links = &links;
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
    assert!(
        error.message().contains("no such Computer"),
        "the refusal does not confirm the Computer exists: {}",
        error.message()
    );
    let error = computer_mcp_config_set(&context, &admin, computer, vec![wire_server("local")])
        .await
        .err()
        .expect("a non-owner cannot change the owner's local MCP table");
    assert!(
        error.message().contains("no such Computer"),
        "{}",
        error.message()
    );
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
    let mut context = space.context();
    context.links = &links;
    let error = computer_mcp_config_get(&context, &account, computer)
        .await
        .err()
        .expect("an SSH Computer has no daemon channel");
    assert!(
        error.message().contains("SSH Computer"),
        "{}",
        error.message()
    );

    // A process-local Hosted Computer runs inside the Space and has no link.
    let (space, account, computer) = computer_of_kind("hosted", "/workspace").await;
    let links = ComputerLinks::new();
    let mut context = space.context();
    context.links = &links;
    let error = computer_mcp_config_get(&context, &account, computer)
        .await
        .err()
        .expect("a process-local Hosted Computer has no daemon channel");
    assert!(
        error.message().contains("no daemon channel"),
        "{}",
        error.message()
    );

    // A disconnected Local Computer is offline.
    let (space, account, computer) = computer_of_kind("local", "/home/ada/Neha").await;
    let links = ComputerLinks::new();
    let mut context = space.context();
    context.links = &links;
    let error = computer_mcp_config_get(&context, &account, computer)
        .await
        .err()
        .expect("an offline Computer cannot answer");
    assert!(error.message().contains("offline"), "{}", error.message());
    let error = computer_mcp_config_set(&context, &account, computer, vec![])
        .await
        .err()
        .expect("an offline Computer cannot answer");
    assert!(error.message().contains("offline"), "{}", error.message());
}

#[tokio::test]
async fn a_worker_backed_hosted_computer_serves_its_mcp_configuration() {
    let (space, account, computer) = computer_of_kind("hosted", "/workspace").await;
    let links = ComputerLinks::with_hosted_workers();
    let (link, mut outgoing) = connect_test_link(&links, computer, CHANNEL_VERSION);
    let mut context = space.context();
    context.links = &links;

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
    let mut context = space.context();
    context.links = &links;

    let too_many: Vec<_> = (0..=neha::computer::COMPUTER_MCP_MAX_SERVERS)
        .map(|index| wire_server(&format!("server-{index}")))
        .collect();
    let error = computer_mcp_config_set(&context, &account, computer, too_many)
        .await
        .err()
        .expect("more servers than the limit is refused");
    assert!(
        error.message().contains("more than 32"),
        "{}",
        error.message()
    );

    let mut broken = wire_server("local");
    broken.command = "   ".to_owned();
    broken
        .env
        .insert("SECRET_KEY".to_owned(), "never-echo-this-value".to_owned());
    let error = computer_mcp_config_set(&context, &account, computer, vec![broken])
        .await
        .err()
        .expect("a blank command is refused");
    assert!(
        error.message().contains("needs a command"),
        "{}",
        error.message()
    );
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
    assert!(
        error.message().contains("more than once"),
        "{}",
        error.message()
    );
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
    let mut context = space.context();
    context.links = &links;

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
    assert!(
        error.message().contains("went offline"),
        "{}",
        error.message()
    );
}
