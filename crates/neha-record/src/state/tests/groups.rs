//! Group grants and response-mode replay tests.

use super::*;

#[test]
fn a_group_grants_users_and_bots_independently() {
    let owner = Id::new();
    let member = Id::new();
    let outsider = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, owner, 1);
    a_user(&mut state, member, 2);
    a_user(&mut state, outsider, 3);
    let bot = a_bot(&mut state, owner, 4);
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            7,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "user", "id": member},
                "added_by": owner,
            }),
            8,
        ))
        .unwrap();
    assert!(state.reads_group(group, member).is_some());
    assert!(state.reads_group(group, outsider).is_none());
    assert_eq!(
        state.group_role(group, member),
        Some(GroupRole::Post),
        "a legacy member event grants Read and Post"
    );
    state
        .apply(&event(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "bot", "id": bot},
                "added_by": owner,
            }),
            9,
        ))
        .unwrap();
    assert_eq!(state.bot_role(group, bot), Some(GroupRole::Post));
    assert!(
        state.can_act_in_conversation(group, bot, member),
        "a Group writer may address a Group Bot without global Bot Access"
    );
    state
        .apply(&event(
            EventKind::GroupMemberRemoved,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "user", "id": member},
                "removed_by": owner,
            }),
            10,
        ))
        .unwrap();
    assert!(state.reads_group(group, member).is_none());
    assert!(!state.group_public(group));
    state
        .apply(&event(
            EventKind::GroupGrantSet,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "everyone"},
                "role": "read",
            }),
            11,
        ))
        .unwrap();
    assert!(state.group_public(group));
    assert!(state.reads_group(group, outsider).is_some());
    assert_eq!(state.group_role(group, outsider), Some(GroupRole::Read));
    assert!(
        !state
            .group_role(group, outsider)
            .unwrap()
            .includes(GroupRole::Post)
    );
}

#[test]
fn an_old_all_response_mode_replays_as_mentions() {
    let owner = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, owner, 1);
    let bot = a_bot(&mut state, owner, 2);
    state
        .apply(&event(
            EventKind::BotUpdated,
            Author::User(owner),
            serde_json::json!({"bot": bot, "response_mode": "all"}),
            4,
        ))
        .unwrap();
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            5,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "bot", "id": bot},
                "added_by": owner,
            }),
            6,
        ))
        .unwrap();
    assert_eq!(
        state.bot_subscription(group, bot),
        Some(GroupBotSubscription::Mentions),
        "an old global all mode does not become a new_threads subscription"
    );
}

#[test]
fn revoking_a_user_grant_keeps_work_when_everyone_still_posts() {
    let owner = Id::new();
    let member = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, owner, 1);
    a_user(&mut state, member, 2);
    let bot = a_bot(&mut state, owner, 3);
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            5,
        ))
        .unwrap();
    for (seq, principal) in [
        (6, serde_json::json!({"kind": "user", "id": member})),
        (7, serde_json::json!({"kind": "bot", "id": bot})),
        (8, serde_json::json!({"kind": "everyone"})),
    ] {
        state
            .apply(&event(
                EventKind::GroupGrantSet,
                Author::User(owner),
                serde_json::json!({"group": group, "principal": principal, "role": "post"}),
                seq,
            ))
            .unwrap();
    }
    let work = Id::new();
    state
        .apply(&acted_event(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            member,
            serde_json::json!({
                "work": work,
                "bot": bot,
                "conversation": group,
                "creator": member,
                "name": "daily",
                "trigger": {"kind": "schedule", "daily": {"time": "09:30"}},
                "prompt": "write the daily note",
                "time_zone": "UTC",
            }),
            9,
        ))
        .unwrap();
    assert!(state.standing_work[&work].next_due.is_some());
    state
        .apply(&event(
            EventKind::GroupGrantRevoked,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "user", "id": member},
            }),
            10,
        ))
        .unwrap();
    assert!(
        !state.standing_work[&work].paused,
        "Everyone Post keeps the creator's effective Post"
    );
    assert!(state.standing_work[&work].next_due.is_some());
}

#[test]
fn a_group_canvas_saves_in_order_and_old_groups_read_it_as_absent() {
    let mut state = ReplayState::default();
    let owner = Id::new();
    a_user(&mut state, owner, 1);
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            2,
        ))
        .unwrap();
    assert_eq!(state.groups[&group].canvas, None);
    // A Group written before the Canvas existed carries no field, and a
    // reader of this version reads the same absence back.
    let stored = serde_json::to_value(&state.groups[&group]).unwrap();
    assert!(stored.get("canvas").is_none(), "{stored}");
    let old: crate::state::GroupView = serde_json::from_value(stored).unwrap();
    assert_eq!(old.canvas, None);

    let save = |revision: u64, content: &str, seq: i64| {
        event(
            EventKind::GroupCanvasSaved,
            Author::User(owner),
            serde_json::json!({"group": group, "revision": revision, "content": content}),
            seq,
        )
    };
    state.apply(&save(1, "## Goals", 3)).unwrap();
    let canvas = state.groups[&group].canvas.as_ref().unwrap();
    assert_eq!(canvas.revision, 1);
    assert_eq!(canvas.content, "## Goals");
    assert_eq!(canvas.updated_by, Author::User(owner));
    assert_eq!(canvas.updated_at, neha::time::Timestamp::UNIX_EPOCH);
    let stored = serde_json::to_value(&state.groups[&group]).unwrap();
    assert_eq!(stored["canvas"]["revision"], 1);
    assert_eq!(stored["canvas"]["content"], "## Goals");

    state.apply(&save(2, "## Goals\n\n- ship", 4)).unwrap();
    assert_eq!(state.groups[&group].canvas.as_ref().unwrap().revision, 2);

    // A save that is not the next revision would overwrite a concurrent
    // writer, so the projection refuses it and keeps what it holds.
    assert!(state.apply(&save(2, "stale", 5)).is_err());
    assert!(state.apply(&save(4, "ahead", 6)).is_err());
    let canvas = state.groups[&group].canvas.as_ref().unwrap();
    assert_eq!(canvas.revision, 2);
    assert_eq!(canvas.content, "## Goals\n\n- ship");

    // Clearing is a save like any other: the empty Canvas keeps its revision.
    state.apply(&save(3, "", 7)).unwrap();
    let canvas = state.groups[&group].canvas.as_ref().unwrap();
    assert_eq!((canvas.revision, canvas.content.as_str()), (3, ""));
}

#[test]
fn a_group_update_replays_its_name_and_description() {
    let mut state = ReplayState::default();
    let owner = Id::new();
    a_user(&mut state, owner, 1);
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "owner": owner,
                "name": "Research",
                "description": "Sources and notes.",
            }),
            2,
        ))
        .unwrap();
    assert_eq!(
        state.groups[&group].description.as_deref(),
        Some("Sources and notes.")
    );

    state
        .apply(&event(
            EventKind::GroupUpdated,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "name": "Deep research",
                "description": "Long-running source gathering.",
            }),
            3,
        ))
        .unwrap();
    let view = &state.groups[&group];
    assert_eq!(view.name, "Deep research");
    assert_eq!(
        view.description.as_deref(),
        Some("Long-running source gathering.")
    );

    state
        .apply(&event(
            EventKind::GroupUpdated,
            Author::User(owner),
            serde_json::json!({"group": group, "clear_description": true}),
            4,
        ))
        .unwrap();
    assert_eq!(state.groups[&group].description, None);
    assert_eq!(state.groups[&group].name, "Deep research");

    // A Group written before the field replays with no description, and the
    // view omits it so an old reader's bytes stay the same.
    let legacy = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": legacy, "owner": owner, "name": "Legacy"}),
            5,
        ))
        .unwrap();
    assert_eq!(state.groups[&legacy].description, None);
    let stored = serde_json::to_value(&state.groups[&legacy]).unwrap();
    assert!(stored.get("description").is_none(), "{stored}");
}
