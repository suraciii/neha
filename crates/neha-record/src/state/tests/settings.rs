//! Space settings and Desktop quota tests.

use super::*;

#[test]
fn a_space_setting_takes_an_admins_word() {
    let owner = Id::new();
    let member = Id::new();
    let mut state = State::default();
    for (id, name, is_admin, seq) in [(owner, "Ada", true, 0), (member, "Eve", false, 1)] {
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(id),
                serde_json::json!({"display_name": name, "is_admin": is_admin}),
                seq,
            ))
            .unwrap();
    }

    // A record that never wrote the setting reads as on.
    assert!(state.welcome_bot());

    // A historical First Bot switch-off still replays: the stored setting is
    // kept for projection parity, while joining always receives a Primary Bot.
    state
        .apply(&event(
            EventKind::SpaceUpdated,
            Author::User(owner),
            serde_json::json!({"welcome_bot": false}),
            2,
        ))
        .unwrap();
    assert_eq!(state.welcome_bot_setting, Some(false));
    assert!(state.welcome_bot());

    // A Member's event cannot change it, and the projection keeps the
    // value the Admin's event wrote.
    assert!(
        state
            .apply(&event(
                EventKind::SpaceUpdated,
                Author::User(member),
                serde_json::json!({"welcome_bot": true}),
                3,
            ))
            .is_err()
    );
    assert_eq!(state.welcome_bot_setting, Some(false));
    assert!(state.welcome_bot());
}

#[test]
fn a_space_updated_record_missing_welcome_bot_still_replays() {
    let owner = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();

    // A record written before the field existed replays with it on.
    state
        .apply(&event(
            EventKind::SpaceUpdated,
            Author::User(owner),
            serde_json::json!({"automations_paused": true}),
            1,
        ))
        .unwrap();
    assert!(state.welcome_bot());
    assert!(state.automations_paused);

    // An old payload that names every boolean still replays.
    state
        .apply(&event(
            EventKind::SpaceUpdated,
            Author::User(owner),
            serde_json::json!({
                "welcome_bot": false,
                "automations_paused": false,
                "allow_personal_providers": false,
            }),
            2,
        ))
        .unwrap();
    assert_eq!(state.welcome_bot_setting, Some(false));
    assert!(state.welcome_bot());
    assert!(!state.automations_paused);
    assert!(!state.allow_personal_providers());
}

#[test]
fn desktop_quotas_are_a_space_setting() {
    let owner = Id::new();
    let member = Id::new();
    let mut state = State::default();
    for (id, name, is_admin, seq) in [(owner, "Ada", true, 0), (member, "Eve", false, 1)] {
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(id),
                serde_json::json!({"display_name": name, "is_admin": is_admin}),
                seq,
            ))
            .unwrap();
    }

    // A record that never wrote the quotas reads the deployment defaults.
    assert_eq!(state.desktop_limits((3, 10)), (3, 10));
    state
        .apply(&event(
            EventKind::SpaceQuotasUpdated,
            Author::User(owner),
            serde_json::json!({"hosted_computers_per_user": 1, "hosted_computers_per_space": 2}),
            2,
        ))
        .unwrap();
    assert_eq!(state.desktop_limits((3, 10)), (1, 2));

    // A Member's event cannot change them, and the projection keeps the
    // values the Admin's event wrote.
    assert!(
        state
            .apply(&event(
                EventKind::SpaceQuotasUpdated,
                Author::User(member),
                serde_json::json!({"hosted_computers_per_user": 2, "hosted_computers_per_space": 4}),
                3,
            ))
            .is_err()
    );
    assert_eq!(state.desktop_limits((3, 10)), (1, 2));
}

#[test]
fn a_space_review_model_takes_an_admin_and_replays_a_dangling_id() {
    let owner = Id::new();
    let admin = Id::new();
    let member = Id::new();
    let mut state = State::default();
    for (id, name, is_admin, seq) in [
        (owner, "Ada", true, 0),
        (admin, "Grace", false, 1),
        (member, "Eve", false, 2),
    ] {
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(id),
                serde_json::json!({"display_name": name, "is_admin": is_admin}),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::UserUpdated,
            Author::User(owner),
            serde_json::json!({"user": admin, "role": "admin"}),
            3,
        ))
        .unwrap();

    // A record that never wrote the choice follows the default resolution.
    assert_eq!(state.review_model, None);
    let chosen = Id::new();
    state
        .apply(&event(
            EventKind::SpaceReviewModel,
            Author::User(admin),
            serde_json::json!({"model": chosen}),
            4,
        ))
        .unwrap();
    assert_eq!(state.review_model, Some(chosen));

    // A Member cannot change it.
    assert!(
        state
            .apply(&event(
                EventKind::SpaceReviewModel,
                Author::User(member),
                serde_json::json!({"model": Id::new()}),
                5,
            ))
            .is_err()
    );
    assert_eq!(state.review_model, Some(chosen));

    // The Owner may clear it or choose an id the record no longer resolves.
    state
        .apply(&event(
            EventKind::SpaceReviewModel,
            Author::User(owner),
            serde_json::json!({"model": null}),
            6,
        ))
        .unwrap();
    assert_eq!(state.review_model, None);
    let dangling = Id::new();
    state
        .apply(&event(
            EventKind::SpaceReviewModel,
            Author::User(owner),
            serde_json::json!({"model": dangling}),
            7,
        ))
        .unwrap();
    assert_eq!(state.review_model, Some(dangling));
}

#[test]
fn space_limits_take_an_admin_and_clear_to_none() {
    let owner = Id::new();
    let admin = Id::new();
    let member = Id::new();
    let mut state = State::default();
    for (id, name, is_admin, seq) in [
        (owner, "Ada", true, 0),
        (admin, "Grace", false, 1),
        (member, "Eve", false, 2),
    ] {
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(id),
                serde_json::json!({"display_name": name, "is_admin": is_admin}),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::UserUpdated,
            Author::User(owner),
            serde_json::json!({"user": admin, "role": "admin"}),
            3,
        ))
        .unwrap();

    assert_eq!(state.space_limits, None);
    state
        .apply(&event(
            EventKind::SpaceLimitsUpdated,
            Author::User(admin),
            serde_json::json!({
                "max_concurrent_runs_per_bot": 5,
                "automations_concurrent": 4,
            }),
            4,
        ))
        .unwrap();
    assert_eq!(
        state.space_limits,
        Some(neha::config::SpaceLimitsOverride {
            max_concurrent_runs_per_bot: Some(5),
            max_concurrent_subagents: None,
            automations_concurrent: Some(4),
        })
    );

    // A Member cannot change the limits.
    assert!(
        state
            .apply(&event(
                EventKind::SpaceLimitsUpdated,
                Author::User(member),
                serde_json::json!({"max_concurrent_runs_per_bot": 9}),
                5,
            ))
            .is_err()
    );
    assert_eq!(
        state
            .space_limits
            .and_then(|limits| limits.max_concurrent_runs_per_bot),
        Some(5)
    );

    // An empty update clears every Space-level override.
    state
        .apply(&event(
            EventKind::SpaceLimitsUpdated,
            Author::User(owner),
            serde_json::json!({}),
            6,
        ))
        .unwrap();
    assert_eq!(state.space_limits, None);
}
