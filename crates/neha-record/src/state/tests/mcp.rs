//! MCP launch configuration and cleanup replay tests.

use super::*;

use crate::state::McpOAuthClientSource;
use neha::record::OAuthTokenAuthMethod;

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
fn a_removal_drops_the_server_and_replays_idempotently() {
    let owner = Id::new();
    let space_server = Id::new();
    let user_server = Id::new();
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
    let mut state = State::default();
    for event in &record {
        state.apply(event).unwrap();
    }

    assert!(state.mcp(space_server).is_none());
    assert!(state.mcp(user_server).is_none());

    // A removal applied twice changes nothing.
    for event in &record[2..] {
        state.apply(event).unwrap();
    }
    assert!(state.mcps.is_empty());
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
            EventKind::RuleAdded,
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

#[test]
fn an_oauth_client_projects_onto_its_server_and_clears_idempotently() {
    let owner = Id::new();
    let server = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": server,
                "name": "gmail",
                "url": "https://gmail.example.com/mcp",
                "scope": "space",
                "by": owner,
            }),
            1,
        ))
        .unwrap();
    assert_eq!(state.mcp(server).unwrap().oauth_client, None);

    state
        .apply(&event(
            EventKind::McpOAuthClientSet,
            Author::User(owner),
            serde_json::json!({
                "server": server,
                "client_id": "client-1",
                "has_secret": true,
                "auth_method": "client_secret_basic",
                "scopes": "mail.read mail.send",
                "by": owner,
                "scope": "space",
            }),
            2,
        ))
        .unwrap();
    let client = state
        .mcp(server)
        .unwrap()
        .oauth_client
        .clone()
        .expect("the client is projected");
    assert_eq!(client.client_id, "client-1");
    assert!(client.has_secret);
    assert_eq!(client.auth_method, OAuthTokenAuthMethod::ClientSecretBasic);
    assert_eq!(client.scopes.as_deref(), Some("mail.read mail.send"));
    assert_eq!(client.source, McpOAuthClientSource::Space);

    // A clear removes the client; a second clear changes nothing.
    state
        .apply(&event(
            EventKind::McpOAuthClientCleared,
            Author::User(owner),
            serde_json::json!({"server": server, "by": owner, "scope": "space"}),
            3,
        ))
        .unwrap();
    assert_eq!(state.mcp(server).unwrap().oauth_client, None);
    state
        .apply(&event(
            EventKind::McpOAuthClientCleared,
            Author::User(owner),
            serde_json::json!({"server": server, "by": owner, "scope": "space"}),
            4,
        ))
        .unwrap();
    assert_eq!(state.mcp(server).unwrap().oauth_client, None);

    // Clearing a server the projection never held is a no-op, not an error.
    state
        .apply(&event(
            EventKind::McpOAuthClientCleared,
            Author::User(owner),
            serde_json::json!({"server": Id::new(), "by": owner, "scope": "space"}),
            5,
        ))
        .unwrap();
}

#[test]
fn an_oauth_client_for_an_unknown_server_is_refused() {
    let owner = Id::new();
    let mut state = State::default();
    let refused = state.apply(&event(
        EventKind::McpOAuthClientSet,
        Author::User(owner),
        serde_json::json!({
            "server": Id::new(),
            "client_id": "client-1",
            "has_secret": false,
            "auth_method": "none",
            "by": owner,
            "scope": "space",
        }),
        1,
    ));
    assert!(refused.is_err(), "the client needs a server to attach to");
    assert!(state.mcps.is_empty());
}

#[test]
fn an_oauth_client_event_does_not_move_the_servers_scope() {
    let owner = Id::new();
    let server = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": server,
                "name": "mine",
                "url": "https://gmail.example.com/mcp",
                "scope": "user",
                "user": owner,
                "by": owner,
            }),
            1,
        ))
        .unwrap();
    // The event's scope is broadcast metadata; the server keeps its own.
    state
        .apply(&event(
            EventKind::McpOAuthClientSet,
            Author::User(owner),
            serde_json::json!({
                "server": server,
                "client_id": "client-1",
                "has_secret": false,
                "auth_method": "none",
                "by": owner,
                "scope": "space",
            }),
            2,
        ))
        .unwrap();
    let view = state.mcp(server).unwrap();
    assert_eq!(view.scope, McpScope::User);
    assert_eq!(view.user, Some(owner));
}

#[test]
fn a_personal_oauth_client_override_projects_per_member_and_clears_alone() {
    let admin = Id::new();
    let alice = Id::new();
    let bob = Id::new();
    let server = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::McpServerAdded,
            Author::User(admin),
            serde_json::json!({
                "server": server,
                "name": "gmail",
                "url": "https://gmail.example.com/mcp",
                "scope": "space",
                "by": admin,
            }),
            1,
        ))
        .unwrap();
    for (seq, user, client_id) in [(2, alice, "alice-client"), (3, bob, "bob-client")] {
        state
            .apply(&event(
                EventKind::McpOAuthClientSet,
                Author::User(user),
                serde_json::json!({
                    "server": server,
                    "client_id": client_id,
                    "has_secret": false,
                    "auth_method": "none",
                    "by": user,
                    "scope": "user",
                    "user": user,
                }),
                seq,
            ))
            .unwrap();
    }
    let view = state.mcp(server).unwrap();
    assert_eq!(view.oauth_client, None);
    assert_eq!(view.user_oauth_clients.len(), 2);
    let alice_view = view.user_oauth_clients.get(&alice).unwrap();
    assert_eq!(alice_view.client_id, "alice-client");
    assert_eq!(alice_view.source, McpOAuthClientSource::User);
    assert_eq!(
        view.user_oauth_clients.get(&bob).unwrap().client_id,
        "bob-client"
    );

    state
        .apply(&event(
            EventKind::McpOAuthClientCleared,
            Author::User(alice),
            serde_json::json!({
                "server": server,
                "by": alice,
                "scope": "user",
                "user": alice,
            }),
            4,
        ))
        .unwrap();
    let view = state.mcp(server).unwrap();
    assert!(!view.user_oauth_clients.contains_key(&alice));
    assert!(view.user_oauth_clients.contains_key(&bob));
}

#[test]
fn a_personal_oauth_client_override_is_refused_on_a_personal_server_or_for_another_account() {
    let owner = Id::new();
    let other = Id::new();
    let server = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": server,
                "name": "mine",
                "url": "https://gmail.example.com/mcp",
                "scope": "user",
                "user": owner,
                "by": owner,
            }),
            1,
        ))
        .unwrap();
    // The event names another account than its author: decoding refuses it.
    assert!(
        state
            .apply(&event(
                EventKind::McpOAuthClientSet,
                Author::User(owner),
                serde_json::json!({
                    "server": server,
                    "client_id": "client-1",
                    "has_secret": false,
                    "auth_method": "none",
                    "by": owner,
                    "scope": "user",
                    "user": other,
                }),
                2,
            ))
            .is_err()
    );
    // A personal server has no separate per-member override layer.
    assert!(
        state
            .apply(&event(
                EventKind::McpOAuthClientSet,
                Author::User(owner),
                serde_json::json!({
                    "server": server,
                    "client_id": "client-1",
                    "has_secret": false,
                    "auth_method": "none",
                    "by": owner,
                    "scope": "user",
                    "user": owner,
                }),
                3,
            ))
            .is_err()
    );
    assert!(state.mcp(server).unwrap().user_oauth_clients.is_empty());
}

#[test]
fn a_personal_oauth_client_clear_must_be_authored_by_its_account() {
    let admin = Id::new();
    let alice = Id::new();
    let bob = Id::new();
    let server = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::McpServerAdded,
            Author::User(admin),
            serde_json::json!({
                "server": server,
                "name": "gmail",
                "url": "https://gmail.example.com/mcp",
                "scope": "space",
                "by": admin,
            }),
            1,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::McpOAuthClientSet,
            Author::User(alice),
            serde_json::json!({
                "server": server,
                "client_id": "alice-client",
                "has_secret": false,
                "auth_method": "none",
                "by": alice,
                "scope": "user",
                "user": alice,
            }),
            2,
        ))
        .unwrap();
    assert!(
        state
            .apply(&event(
                EventKind::McpOAuthClientCleared,
                Author::User(bob),
                serde_json::json!({
                    "server": server,
                    "by": alice,
                    "scope": "user",
                    "user": alice,
                }),
                3,
            ))
            .is_err()
    );
    assert!(
        state
            .mcp(server)
            .unwrap()
            .user_oauth_clients
            .contains_key(&alice)
    );
}

#[test]
fn a_departing_member_removes_their_personal_oauth_client_override() {
    let owner = Id::new();
    let alice = Id::new();
    let bob = Id::new();
    let server = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Owner", "is_admin": true}),
            1,
        ))
        .unwrap();
    for (seq, user, name) in [(2, alice, "Alice"), (3, bob, "Bob")] {
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(user),
                serde_json::json!({"display_name": name, "is_admin": false}),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": server,
                "name": "gmail",
                "url": "https://gmail.example.com/mcp",
                "scope": "space",
                "by": owner,
            }),
            4,
        ))
        .unwrap();
    for (seq, user, client_id) in [(5, alice, "alice-client"), (6, bob, "bob-client")] {
        state
            .apply(&event(
                EventKind::McpOAuthClientSet,
                Author::User(user),
                serde_json::json!({
                    "server": server,
                    "client_id": client_id,
                    "has_secret": false,
                    "auth_method": "none",
                    "by": user,
                    "scope": "user",
                    "user": user,
                }),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::UserRemoved,
            Author::User(alice),
            serde_json::json!({"user": alice, "owner": owner}),
            7,
        ))
        .unwrap();
    let view = state.mcp(server).unwrap();
    assert!(!view.user_oauth_clients.contains_key(&alice));
    assert!(view.user_oauth_clients.contains_key(&bob));
}
