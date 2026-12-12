//! Computer update replay tests.

use super::*;
use neha::record::{SshAuthKind, SshComputerConfig};

#[test]
fn an_exclusive_update_with_two_bots_is_refused_on_replay() {
    let owner = Id::new();
    let (computer, first, second) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, first, Id::new(), computer);
    // The old Hosted Computer starts exclusive; make it shared before a
    // second Bot can join, then try to take sharing back.
    state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": computer, "sharing": "shared"}),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": second,
                "owner": owner,
                "name": "Other",
                "computer": computer,
                "chat": Id::new(),
            }),
            5,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": computer, "sharing": "exclusive"}),
            6,
        ))
        .unwrap_err();
    assert_eq!(error, "an exclusive Computer cannot hold more than one Bot");
}

/// The connection settings one replayed SSH Computer records.
fn ssh_settings(read_only: bool) -> SshComputerConfig {
    SshComputerConfig {
        host: "build.example.com".to_owned(),
        port: 2222,
        username: "ada".to_owned(),
        host_key_fingerprint: "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned(),
        auth_kind: SshAuthKind::PrivateKey,
        read_only,
    }
}

#[test]
fn an_exclusive_ssh_computer_counts_home_and_granted_bots() {
    let owner = Id::new();
    let ssh = Id::new();
    let local = Id::new();
    let home_bot = Id::new();
    let granted_bot = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": ssh,
                "owner": owner,
                "kind": "ssh",
                "workspace": "/srv/build",
                "name": "Build Box",
                "sharing": "shared",
                "ssh": ssh_settings(false),
            }),
            1,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/local",
                "name": "Laptop",
                "sharing": "shared",
            }),
            2,
        ))
        .unwrap();
    for (bot, computer, seq) in [(home_bot, ssh, 3), (granted_bot, local, 4)] {
        state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Worker",
                    "computer": computer,
                    "chat": Id::new(),
                }),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::ComputerGrantAdded,
            Author::User(owner),
            serde_json::json!({"computer": ssh, "bot": granted_bot}),
            5,
        ))
        .unwrap();

    let error = state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": ssh, "sharing": "exclusive"}),
            6,
        ))
        .unwrap_err();
    assert_eq!(error, "an exclusive Computer cannot hold more than one Bot");
}

#[test]
fn an_ssh_computer_replays_its_settings_and_accepts_an_update() {
    let owner = Id::new();
    let computer = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "ssh",
                "workspace": "/srv",
                "name": "Build",
                "sharing": "shared",
                "ssh": ssh_settings(false),
            }),
            1,
        ))
        .unwrap();
    {
        let view = &state.computers[&computer];
        assert_eq!(view.kind, "ssh");
        assert_eq!(view.workspace, "/srv");
        assert_eq!(view.ssh.as_ref(), Some(&ssh_settings(false)));
        // An SSH Computer runs on a host with no fence, from a Posix path, and
        // serves no granted folders or full access.
        assert_eq!(view.sandboxed, Some(false));
        assert_eq!(view.path_style, neha::folder::PathStyle::Posix);
        assert!(!view.supports_grants);
        assert!(!view.supports_full_access);
        assert!(view.supports_cwd);
    }

    // An update applies the optional settings and the default directory.
    state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "sharing": "shared",
                "ssh": ssh_settings(true),
                "workspace": "/work",
            }),
            2,
        ))
        .unwrap();
    assert_eq!(
        state.computers[&computer].ssh.as_ref(),
        Some(&ssh_settings(true))
    );
    assert_eq!(state.computers[&computer].workspace, "/work");

    state
        .apply(&event(
            EventKind::ComputerRenamed,
            Author::User(owner),
            serde_json::json!({"computer": computer, "name": "Build Fence"}),
            3,
        ))
        .unwrap();
    assert_eq!(state.computers[&computer].name, "Build Fence");

    // An SSH creation without its settings fails closed.
    let error = state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": Id::new(),
                "owner": owner,
                "kind": "ssh",
                "workspace": "/srv",
            }),
            4,
        ))
        .unwrap_err();
    assert_eq!(error, "an SSH Computer records its connection settings");

    // A Local Computer still refuses both events.
    let local = Id::new();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/workspace",
            }),
            5,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": local, "sharing": "exclusive"}),
            6,
        ))
        .unwrap_err();
    assert_eq!(error, "only a Hosted or SSH Computer changes its settings");
    let error = state
        .apply(&event(
            EventKind::ComputerRenamed,
            Author::User(owner),
            serde_json::json!({"computer": local, "name": "Renamed"}),
            7,
        ))
        .unwrap_err();
    assert_eq!(error, "only a Hosted or SSH Computer is renamed");
}
