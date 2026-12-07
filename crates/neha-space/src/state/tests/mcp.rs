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

#[test]
fn an_update_replaces_configuration_but_keeps_identity_and_authority() {
    let owner = Id::new();
    let mut state = State::default();
    let bot = a_bot(&mut state, owner, 1);
    let computer = state.bots[&bot].computer;
    let chat = state.bots[&bot].chat;
    let server = Id::new();
    let plugin = Id::new();
    let rule = Id::new();
    let record = [
        event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": server,
                "name": "docs",
                "url": "https://example.com/old",
                "headers": {"X-Old": "yes"},
                "scope": "space",
                "by": owner,
                "plugin": plugin,
            }),
            3,
        ),
        event(
            EventKind::BotMcpEnabled,
            Author::User(owner),
            serde_json::json!({"bot": bot, "server": server}),
            4,
        ),
        acted_event(
            EventKind::ApprovalRuleAdded,
            Author::User(owner),
            owner,
            serde_json::json!({
                "rule": rule,
                "bot": bot,
                "user": owner,
                "effect": "allow",
                "tool": "search",
                "server": server,
            }),
            5,
        ),
        event(
            EventKind::McpServerUpdated,
            Author::User(owner),
            serde_json::json!({
                "server": server,
                "url": "https://example.com/new",
                "headers": {"X-New": "yes"},
                "credential": false,
                "by": owner,
                "scope": "space",
            }),
            6,
        ),
    ];
    for event in &record {
        state.apply(event).unwrap();
    }

    let view = state.mcp(server).unwrap();
    assert_eq!(view.server, server);
    assert_eq!(view.plugin, Some(plugin));
    assert_eq!(view.by, owner);
    assert_eq!(view.scope, McpScope::Space);
    assert_eq!(view.user, None);
    assert_eq!(view.url.as_deref(), Some("https://example.com/new"));
    assert_eq!(view.headers.get("X-New").map(String::as_str), Some("yes"));
    assert!(!view.headers.contains_key("X-Old"));
    assert_eq!(state.bots[&bot].mcps, [server]);
    assert_eq!(state.rules[0].server, Some(server));

    let mut replayed = State::default();
    replayed
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            1,
        ))
        .unwrap();
    replayed
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
            2,
        ))
        .unwrap();
    for event in &record {
        replayed.apply(event).unwrap();
    }
    assert_eq!(replayed.mcps, state.mcps);
    assert_eq!(replayed.bots[&bot].mcps, state.bots[&bot].mcps);
    assert_eq!(replayed.rules, state.rules);

    // A credential-only update from before configuration fields existed still
    // applies without changing the address or headers.
    state
        .apply(&event(
            EventKind::McpServerUpdated,
            Author::User(owner),
            serde_json::json!({
                "server": server,
                "url": null,
                "credential": true,
                "by": owner,
            }),
            7,
        ))
        .unwrap();
    assert_eq!(
        state.mcp(server).unwrap().url.as_deref(),
        Some("https://example.com/new")
    );
    assert_eq!(
        state
            .mcp(server)
            .unwrap()
            .headers
            .get("X-New")
            .map(String::as_str),
        Some("yes")
    );

    // A package update may be written by a later Admin, but a standalone
    // server still keeps the connector-only configuration rule.
    let other = Id::new();
    let standalone = Id::new();
    state
        .apply(&event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": standalone,
                "name": "standalone",
                "url": "https://example.com/standalone",
                "scope": "space",
                "by": owner,
            }),
            8,
        ))
        .unwrap();
    assert!(
        state
            .apply(&event(
                EventKind::McpServerUpdated,
                Author::User(other),
                serde_json::json!({
                    "server": standalone,
                    "url": "https://example.com/changed",
                    "credential": false,
                    "by": other,
                    "scope": "space",
                }),
                9,
            ))
            .is_err()
    );
}

#[test]
fn a_stdio_update_replaces_the_complete_launch_configuration() {
    let owner = Id::new();
    let server = Id::new();
    let plugin = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": server,
                "name": "local",
                "command": "./bin/old",
                "args": ["--old"],
                "env": {"OLD": "yes"},
                "cwd": "old",
                "data_cwd": false,
                "scope": "space",
                "by": owner,
                "plugin": plugin,
            }),
            1,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::McpServerUpdated,
            Author::User(owner),
            serde_json::json!({
                "server": server,
                "command": "./bin/new",
                "args": ["--data", "${PLUGIN_DATA}/docs"],
                "env": {"CONFIG": "${PLUGIN_ROOT}/config.json"},
                "cwd": "work",
                "data_cwd": true,
                "credential": false,
                "by": owner,
                "scope": "space",
            }),
            2,
        ))
        .unwrap();
    let view = state.mcp(server).unwrap();
    assert_eq!(view.plugin, Some(plugin));
    assert_eq!(view.command.as_deref(), Some("./bin/new"));
    assert_eq!(view.args, ["--data", "${PLUGIN_DATA}/docs"]);
    assert_eq!(
        view.env.get("CONFIG").map(String::as_str),
        Some("${PLUGIN_ROOT}/config.json")
    );
    assert!(!view.env.contains_key("OLD"));
    assert_eq!(view.cwd.as_deref(), Some("work"));
    assert!(view.data_cwd);

    let mut wrong_transport = serde_json::json!({
        "server": server,
        "url": "https://example.com/mcp",
        "credential": false,
        "by": owner,
        "scope": "space",
    });
    assert!(
        state
            .apply(&event(
                EventKind::McpServerUpdated,
                Author::User(owner),
                wrong_transport.clone(),
                3,
            ))
            .is_err()
    );
    wrong_transport.as_object_mut().unwrap().remove("url");
    wrong_transport["headers"] = serde_json::json!({"X-Test": "no"});
    assert!(
        state
            .apply(&event(
                EventKind::McpServerUpdated,
                Author::User(owner),
                wrong_transport,
                3,
            ))
            .is_err()
    );
}
