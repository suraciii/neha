//! The single authority for private-conversation trust.

use super::*;
use crate::state::StateAccess as _;

fn group(state: &mut ReplayState, owner: Id, seq: i64) -> Id {
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Solo"}),
            seq,
        ))
        .unwrap();
    group
}

fn add_group_user(state: &mut ReplayState, group: Id, owner: Id, member: Id, seq: i64) {
    state
        .apply(&event(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "user", "id": member},
                "added_by": owner,
            }),
            seq,
        ))
        .unwrap();
}

fn add_group_bot(state: &mut ReplayState, group: Id, owner: Id, bot: Id, seq: i64) {
    state
        .apply(&event(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "bot", "id": bot},
                "added_by": owner,
            }),
            seq,
        ))
        .unwrap();
}

fn make_group_public(state: &mut ReplayState, group: Id, owner: Id, seq: i64) {
    state
        .apply(&event(
            EventKind::GroupGrantSet,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "everyone"},
                "role": "read",
            }),
            seq,
        ))
        .unwrap();
}

fn board(state: &mut ReplayState, owner: Id, standalone: bool, seq: i64) -> Id {
    let board = Id::new();
    state
        .apply(&event(
            EventKind::BoardCreated,
            Author::User(owner),
            serde_json::json!({
                "board": board,
                "owner": owner,
                "name": "Solo",
                "standalone": standalone,
                "claimants": [],
                "tags": [],
            }),
            seq,
        ))
        .unwrap();
    board
}

fn set_board_grant(
    state: &mut ReplayState,
    board: Id,
    owner: Id,
    principal: serde_json::Value,
    seq: i64,
) {
    state
        .apply(&event(
            EventKind::BoardGrantSet,
            Author::User(owner),
            serde_json::json!({"board": board, "principal": principal, "role": "post"}),
            seq,
        ))
        .unwrap();
}

fn archive_board(state: &mut ReplayState, board: Id, owner: Id, seq: i64) {
    state
        .apply(&event(
            EventKind::BoardArchived,
            Author::User(owner),
            serde_json::json!({"board": board, "archived": true}),
            seq,
        ))
        .unwrap();
}

#[test]
fn a_private_chat_is_solo_only_for_its_owner() {
    let owner = Id::new();
    let other = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, owner, 1);
    a_user(&mut state, other, 2);
    let bot = a_bot(&mut state, owner, 3);
    let chat = Id::new();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            4,
        ))
        .unwrap();

    assert!(state.is_solo_owner_container(chat, owner));
    assert!(!state.is_solo_owner_container(chat, other));
}

#[test]
fn a_group_stays_solo_until_a_second_human_or_a_public_role_arrives() {
    let owner = Id::new();
    let other = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, owner, 1);
    a_user(&mut state, other, 2);
    let bot = a_bot(&mut state, owner, 3);
    let group = group(&mut state, owner, 4);
    // A Bot member does not share the container with another human.
    add_group_bot(&mut state, group, owner, bot, 5);
    assert!(state.is_solo_owner_container(group, owner));

    // The second human takes the trust away immediately.
    add_group_user(&mut state, group, owner, other, 6);
    assert!(
        !state.is_solo_owner_container(group, owner),
        "a second human member makes the Group shared at once"
    );
}

#[test]
fn a_public_group_loses_solo_trust_without_a_second_member() {
    let owner = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, owner, 1);
    let group = group(&mut state, owner, 2);
    assert!(state.is_solo_owner_container(group, owner));

    make_group_public(&mut state, group, owner, 3);
    assert!(
        !state.is_solo_owner_container(group, owner),
        "an everyone role makes the Group public at once"
    );
}

#[test]
fn a_standalone_private_board_behaves_like_a_solo_group() {
    let owner = Id::new();
    let other = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, owner, 1);
    a_user(&mut state, other, 2);
    let bot = a_bot(&mut state, owner, 3);
    let solo = board(&mut state, owner, true, 4);
    set_board_grant(
        &mut state,
        solo,
        owner,
        serde_json::json!({"kind": "bot", "id": bot}),
        5,
    );
    assert!(state.is_solo_owner_container(solo, owner));

    set_board_grant(
        &mut state,
        solo,
        owner,
        serde_json::json!({"kind": "user", "id": other}),
        6,
    );
    assert!(
        !state.is_solo_owner_container(solo, owner),
        "a second human on the Board makes it shared at once"
    );

    // Archiving and a public role each clear the trust of their own Board.
    let archived = board(&mut state, owner, true, 7);
    archive_board(&mut state, archived, owner, 8);
    assert!(!state.is_solo_owner_container(archived, owner));

    let public = board(&mut state, owner, true, 9);
    set_board_grant(
        &mut state,
        public,
        owner,
        serde_json::json!({"kind": "everyone"}),
        10,
    );
    assert!(!state.is_solo_owner_container(public, owner));
}

#[test]
fn a_legacy_attached_board_is_never_a_container() {
    let owner = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, owner, 1);
    let attached = board(&mut state, owner, false, 2);

    assert!(!state.is_solo_owner_container(attached, owner));
}

#[test]
fn a_personal_model_bot_stays_private_in_solo_containers_until_shared() {
    let owner = Id::new();
    let other = Id::new();
    let provider = Id::new();
    let model = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let board_bot = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, owner, 1);
    a_user(&mut state, other, 2);
    state
        .apply(&event(
            EventKind::ProviderAdded,
            Author::User(owner),
            serde_json::json!({
                "provider": provider,
                "protocol": "chat_completions",
                "base_url": "http://127.0.0.1:9/v1",
                "owner": owner,
                "models": [{
                    "id": model,
                    "name": "mine",
                    "context_limit": 1000,
                    "max_output": 100,
                    "reads_images": false,
                    "thinks": false,
                    "thinking_levels": [],
                }],
                "default_model": null,
            }),
            3,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/workspace",
                "sharing": "shared",
            }),
            4,
        ))
        .unwrap();
    for (bot_id, seq) in [(bot, 5), (board_bot, 6)] {
        state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot_id,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": Id::new(),
                    "model": model,
                }),
                seq,
            ))
            .unwrap();
        assert!(state.bot_uses_personal_model(&state.bots[&bot_id]));
    }

    let group = group(&mut state, owner, 7);
    add_group_bot(&mut state, group, owner, bot, 8);
    assert!(!state.is_shared_container(group));
    assert!(state.bot_is_private(&state.bots[&bot]));
    assert!(state.is_solo_owner_container(group, owner));

    let solo_board = board(&mut state, owner, true, 9);
    set_board_grant(
        &mut state,
        solo_board,
        owner,
        serde_json::json!({"kind": "bot", "id": board_bot}),
        10,
    );
    assert!(!state.is_shared_container(solo_board));
    assert!(state.bot_is_private(&state.bots[&board_bot]));

    // A second human makes each container shared at once.
    add_group_user(&mut state, group, owner, other, 11);
    assert!(state.is_shared_container(group));
    assert!(!state.bot_is_private(&state.bots[&bot]));
    assert!(state.bot_is_private(&state.bots[&board_bot]));
    set_board_grant(
        &mut state,
        solo_board,
        owner,
        serde_json::json!({"kind": "user", "id": other}),
        12,
    );
    assert!(state.is_shared_container(solo_board));
    assert!(!state.bot_is_private(&state.bots[&board_bot]));
}

#[test]
fn is_solo_owner_container_is_distinct_from_negated_is_shared_container() {
    let owner = Id::new();
    let other = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, owner, 1);
    a_user(&mut state, other, 2);
    let bot = a_bot(&mut state, owner, 3);

    // Private 1:1 Chat: never shared, yet solo only for its owner.
    let chat = Id::new();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            4,
        ))
        .unwrap();
    assert!(!state.is_shared_container(chat));
    assert!(state.is_solo_owner_container(chat, owner));
    assert!(!state.is_solo_owner_container(chat, other));

    // Solo Group: not shared, solo for owner, not solo for another User.
    let solo_group = group(&mut state, owner, 5);
    assert!(!state.is_shared_container(solo_group));
    assert!(state.is_solo_owner_container(solo_group, owner));
    assert!(!state.is_solo_owner_container(solo_group, other));

    // Archived standalone solo Board: still not shared, yet no longer solo-trusted.
    let archived = board(&mut state, owner, true, 6);
    archive_board(&mut state, archived, owner, 7);
    assert!(!state.is_shared_container(archived));
    assert!(!state.is_solo_owner_container(archived, owner));

    // Legacy attached Board: not a standalone container, so not shared and never solo.
    let attached = board(&mut state, owner, false, 8);
    assert!(!state.is_shared_container(attached));
    assert!(!state.is_solo_owner_container(attached, owner));

    // Unknown container ID: not shared and never solo.
    let missing = Id::new();
    assert!(!state.is_shared_container(missing));
    assert!(!state.is_solo_owner_container(missing, owner));

    // Public Group: shared and therefore never solo-trusted even for its owner.
    let public_group = group(&mut state, owner, 9);
    make_group_public(&mut state, public_group, owner, 10);
    assert!(state.is_shared_container(public_group));
    assert!(!state.is_solo_owner_container(public_group, owner));
}
