//! Space settings and Hosted Computer quota tests.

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
    state
        .apply(&event(
            EventKind::SpaceUpdated,
            Author::User(owner),
            serde_json::json!({"welcome_bot": false}),
            2,
        ))
        .unwrap();
    assert!(!state.welcome_bot());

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
    assert!(!state.welcome_bot());
}

#[test]
fn hosted_computer_quotas_are_a_space_setting() {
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
    assert_eq!(state.hosted_computer_limits((3, 10)), (3, 10));
    state
        .apply(&event(
            EventKind::SpaceQuotasUpdated,
            Author::User(owner),
            serde_json::json!({"hosted_computers_per_user": 1, "hosted_computers_per_space": 2}),
            2,
        ))
        .unwrap();
    assert_eq!(state.hosted_computer_limits((3, 10)), (1, 2));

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
    assert_eq!(state.hosted_computer_limits((3, 10)), (1, 2));
}
