//! Group grants and response-mode replay tests.

use super::*;

#[test]
fn a_group_grants_users_and_bots_independently() {
    let owner = Id::new();
    let member = Id::new();
    let outsider = Id::new();
    let mut state = State::default();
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
    let mut state = State::default();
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
    let mut state = State::default();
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
