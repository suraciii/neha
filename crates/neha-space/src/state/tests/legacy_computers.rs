//! Legacy Computer and sharing replay tests.

use super::*;

#[test]
fn a_full_access_from_an_old_record_replays_as_granted() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    let user = Author::User(owner);

    // A record written before the owner's answer was versioned never
    // widens access on replay: the Bot restores as granted.
    state
        .apply(&event(
            EventKind::BotUpdated,
            user,
            serde_json::json!({"bot": bot, "full_access": true}),
            4,
        ))
        .unwrap();
    assert!(
        !state.bots[&bot].full_access,
        "an unversioned full access restores as granted"
    );

    // Only a versioned answer turns it on.
    state
        .apply(&event(
            EventKind::BotUpdated,
            user,
            serde_json::json!({
                "bot": bot,
                "full_access": true,
                "full_access_version": FULL_ACCESS_CONSENT_VERSION + 1,
            }),
            5,
        ))
        .unwrap();
    assert!(
        !state.bots[&bot].full_access,
        "a consent this build does not know restores as granted"
    );
    state
        .apply(&event(
            EventKind::BotUpdated,
            user,
            serde_json::json!({
                "bot": bot,
                "full_access": true,
                "full_access_version": FULL_ACCESS_CONSENT_VERSION,
            }),
            6,
        ))
        .unwrap();
    assert!(
        state.bots[&bot].full_access,
        "the versioned answer allows it"
    );
    state
        .apply(&event(
            EventKind::BotUpdated,
            user,
            serde_json::json!({"bot": bot, "full_access": false}),
            7,
        ))
        .unwrap();
    assert!(
        !state.bots[&bot].full_access,
        "turning it off needs no consent"
    );
}

#[test]
fn an_old_hosted_computer_replays_as_exclusive_and_a_local_one_shared() {
    let owner = Id::new();
    let mut state = State::default();
    let hosted = Id::new();
    let local = Id::new();
    for (computer, kind) in [(hosted, "managed"), (local, "real")] {
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": kind,
                    "workspace": "/tmp/workspace",
                }),
                1,
            ))
            .unwrap();
    }
    assert_eq!(state.computers[&hosted].sharing, ComputerSharing::Exclusive);
    assert_eq!(state.computers[&local].sharing, ComputerSharing::Shared);
    assert_eq!(state.computers[&hosted].name, "Computer");
    assert!(!state.computers[&hosted].default_computer);
}

#[test]
fn a_computer_update_changes_sharing() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
                "name": "Build Box",
                "sharing": "exclusive",
                "space": false,
            }),
            4,
        ))
        .unwrap();
    assert_eq!(
        state.computers[&computer].sharing,
        ComputerSharing::Exclusive
    );
    state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": computer, "sharing": "shared"}),
            5,
        ))
        .unwrap();
    assert_eq!(state.computers[&computer].sharing, ComputerSharing::Shared);
}

#[test]
fn a_second_bot_on_an_exclusive_computer_is_refused_on_replay() {
    let owner = Id::new();
    let (computer, first, second) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, first, Id::new(), computer);
    let error = state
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
            4,
        ))
        .unwrap_err();
    assert_eq!(error, "an exclusive Computer cannot hold more than one Bot");
}

#[test]
fn a_default_computer_cannot_become_exclusive_on_replay() {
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
                "kind": "hosted",
                "workspace": "/tmp/workspace",
                "name": "Default Computer",
                "sharing": "shared",
                "space": true,
            }),
            1,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": computer, "sharing": "exclusive"}),
            2,
        ))
        .unwrap_err();
    assert_eq!(error, "the Default Computer stays shared");
}

#[test]
fn a_legacy_space_computer_name_replays_as_the_default_computer() {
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
                "kind": "hosted",
                "workspace": "/tmp/workspace",
                "name": "Space Computer",
                "sharing": "shared",
                "space": true,
            }),
            1,
        ))
        .unwrap();
    assert_eq!(state.computers[&computer].name, "Default Computer");
}

#[test]
fn a_computer_update_comes_from_its_owner_on_replay() {
    let owner = Id::new();
    let stranger = Id::new();
    let computer = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
                "name": "Box",
                "sharing": "exclusive",
            }),
            1,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(stranger),
            serde_json::json!({"computer": computer, "sharing": "shared"}),
            2,
        ))
        .unwrap_err();
    assert_eq!(error, "a Computer update comes from its owner");
}

#[test]
fn a_local_computer_cannot_change_sharing_on_replay() {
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
                "kind": "local",
                "workspace": "/tmp/workspace",
            }),
            1,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": computer, "sharing": "exclusive"}),
            2,
        ))
        .unwrap_err();
    assert_eq!(error, "only a Hosted Computer changes sharing");
}

#[test]
fn an_old_computer_kind_replays_as_the_current_name() {
    let owner = Id::new();
    let mut state = State::default();
    for (seq, recorded, expected) in [(1, "real", "local"), (2, "managed", "hosted")] {
        let computer = Id::new();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": recorded,
                    "workspace": "/tmp/workspace",
                }),
                seq,
            ))
            .unwrap();
        assert_eq!(state.computers[&computer].kind, expected, "{recorded}");
    }
}
