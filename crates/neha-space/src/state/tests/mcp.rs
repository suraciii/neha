//! MCP launch configuration and cleanup replay tests.

use super::*;

#[test]
fn a_stdio_server_projects_its_launch_configuration() {
    let owner = Id::new();
    let http = Id::new();
    let stdio = Id::new();
    let mut state = State::default();
    for event in [
        event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": http,
                "name": "docs",
                "url": "https://example.com/mcp",
                "headers": {"X-Tenant": "public"},
                "scope": "space",
                "by": owner,
            }),
            1,
        ),
        event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": stdio,
                "name": "local",
                "command": "./bin/server",
                "args": ["--data", "${PLUGIN_DATA}/docs"],
                "env": {"CONFIG": "${PLUGIN_ROOT}/config.json"},
                "cwd": "work",
                "data_cwd": true,
                "scope": "space",
                "by": owner,
            }),
            2,
        ),
    ] {
        state.apply(&event).unwrap();
    }

    let view = state.mcp(http).expect("the HTTP server is connected");
    assert_eq!(view.transport(), McpTransport::StreamableHttp);
    assert_eq!(view.url.as_deref(), Some("https://example.com/mcp"));
    assert_eq!(view.command, None);
    assert_eq!(view.stdio(), None);

    let view = state.mcp(stdio).expect("the stdio server is connected");
    assert_eq!(view.transport(), McpTransport::Stdio);
    assert_eq!(view.url, None);
    assert_eq!(view.command.as_deref(), Some("./bin/server"));
    assert_eq!(view.args, ["--data", "${PLUGIN_DATA}/docs"]);
    assert_eq!(
        view.env.get("CONFIG").map(String::as_str),
        Some("${PLUGIN_ROOT}/config.json")
    );
    assert_eq!(view.cwd.as_deref(), Some("work"));
    assert!(view.data_cwd);
    let stdio = view.stdio().expect("the launch configuration is kept");
    assert_eq!(stdio.command, "./bin/server");
    assert_eq!(stdio.cwd.as_deref(), Some("work"));
    assert!(stdio.data_cwd);
}

#[test]
fn a_removal_keeps_what_finishing_its_cleanup_needs() {
    let owner = Id::new();
    let space_server = Id::new();
    let user_server = Id::new();
    // The events the record holds: two servers connect, then both leave.
    let record = [
        event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": space_server,
                "name": "docs",
                "url": "https://example.com/mcp",
                "scope": "space",
                "by": owner,
            }),
            1,
        ),
        event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": user_server,
                "name": "mine",
                "url": "https://example.com/mine",
                "scope": "user",
                "user": owner,
                "by": owner,
            }),
            2,
        ),
        event(
            EventKind::McpServerRemoved,
            Author::User(owner),
            serde_json::json!({"server": space_server}),
            3,
        ),
        event(
            EventKind::McpServerRemoved,
            Author::User(owner),
            serde_json::json!({"server": user_server}),
            4,
        ),
    ];
    // A Space start rebuilds the projection by replaying the record.
    let mut state = State::default();
    for event in &record {
        state.apply(event).unwrap();
    }

    assert!(state.mcp(space_server).is_none());
    let space_removed = state
        .removed_mcp(space_server)
        .expect("a replay keeps the Space's server that left");
    assert_eq!(space_removed.name, "docs");
    assert_eq!(space_removed.scope, McpScope::Space);
    assert_eq!(space_removed.user, None);

    let user_removed = state
        .removed_mcp(user_server)
        .expect("a replay keeps the User's server that left");
    assert_eq!(user_removed.name, "mine");
    assert_eq!(user_removed.scope, McpScope::User);
    assert_eq!(user_removed.user, Some(owner));

    // A removal applied twice changes nothing: the second finds no server
    // to remove and leaves the index as it was.
    for event in &record[2..] {
        state.apply(event).unwrap();
    }
    assert_eq!(
        state
            .removed_mcp(space_server)
            .map(|view| view.name.as_str()),
        Some("docs")
    );
}
