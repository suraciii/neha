//! Page projection and Group page access tests.

use super::*;

#[test]
fn a_page_projects_versions_and_its_own_access() {
    let owner = Id::new();
    let member = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let computer = Id::new();
    let page = Id::new();
    let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let mut state = ReplayState::default();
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
    bot_chat(&mut state, owner, bot, chat, computer);
    state
        .apply(&acted_event(
            EventKind::PageCreated,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "page": page,
                "owner": owner,
                "bot": bot,
                "source_chat": chat,
                "title": "Q3 report",
            }),
            10,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::PageSaved,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "page": page,
                "version": 1,
                "media_type": "text/html",
                "size": 5,
                "sha256": digest,
            }),
            11,
        ))
        .unwrap();

    let view = state.reads_page(page, owner).expect("the owner reads");
    assert_eq!(view.title, "Q3 report");
    assert_eq!(view.current_version, 1);
    assert_eq!(view.access, PageAccess::OwnerOnly);
    assert!(state.reads_page(page, member).is_none());

    state
        .apply(&event(
            EventKind::PageAccessChanged,
            Author::User(owner),
            serde_json::json!({
                "page": page,
                "previous": {"kind": "owner_only"},
                "access": {"kind": "people", "users": [member]},
            }),
            12,
        ))
        .unwrap();
    assert!(state.reads_page(page, member).is_some());

    state
        .apply(&acted_event(
            EventKind::PageSaved,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "page": page,
                "version": 2,
                "media_type": "text/html",
                "size": 6,
                "sha256": digest,
            }),
            13,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::PageRenamed,
            Author::User(owner),
            serde_json::json!({"page": page, "title": "Q3 results"}),
            14,
        ))
        .unwrap();
    let view = state.reads_page(page, member).expect("the member reads");
    assert_eq!(view.current_version, 2);
    assert_eq!(view.title, "Q3 results");

    state
        .apply(&event(
            EventKind::PageDeleted,
            Author::User(owner),
            serde_json::json!({
                "page": page,
                "access": {"kind": "people", "users": [member]},
            }),
            15,
        ))
        .unwrap();
    assert!(state.page(page).is_none());
}

#[test]
fn a_group_page_reads_to_its_group_members() {
    let owner = Id::new();
    let member = Id::new();
    let outsider = Id::new();
    let mut state = ReplayState::default();
    for (id, seq) in [(owner, 1), (member, 2), (outsider, 3)] {
        a_user(&mut state, id, seq);
    }
    let bot = a_bot(&mut state, owner, 4);
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            6,
        ))
        .unwrap();
    for (seq, principal, role) in [
        (7, serde_json::json!({"kind": "user", "id": member}), "read"),
        (8, serde_json::json!({"kind": "bot", "id": bot}), "post"),
    ] {
        state
            .apply(&event(
                EventKind::GroupGrantSet,
                Author::User(owner),
                serde_json::json!({"group": group, "principal": principal, "role": role}),
                seq,
            ))
            .unwrap();
    }
    let page = Id::new();
    state
        .apply(&acted_event(
            EventKind::PageCreated,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "page": page,
                "owner": owner,
                "bot": bot,
                "source_chat": group,
                "title": "Group report",
            }),
            9,
        ))
        .unwrap();
    assert_eq!(state.page(page).unwrap().access, PageAccess::Group);
    assert!(state.reads_page(page, member).is_some());
    assert!(state.reads_page(page, outsider).is_none());

    // The owner may narrow a Group Page to themselves and restore it to its
    // source Group, but never retarget it to another Group.
    let other_group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": other_group, "owner": owner, "name": "Other"}),
            10,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::PageAccessChanged,
            Author::User(owner),
            serde_json::json!({
                "page": page,
                "previous": {"kind": "group"},
                "access": {"kind": "owner_only"},
            }),
            11,
        ))
        .unwrap();
    assert_eq!(state.page(page).unwrap().access, PageAccess::OwnerOnly);
    assert!(state.reads_page(page, member).is_none());
    state
        .apply(&event(
            EventKind::PageAccessChanged,
            Author::User(owner),
            serde_json::json!({
                "page": page,
                "previous": {"kind": "owner_only"},
                "access": {"kind": "group"},
            }),
            12,
        ))
        .unwrap();
    assert_eq!(state.page(page).unwrap().access, PageAccess::Group);
    assert!(state.reads_page(page, member).is_some());

    // A Page from a Board cannot become a Group Page: only the source Group
    // shares a Group Page.
    let board = Id::new();
    state
        .apply(&event(
            EventKind::BoardCreated,
            Author::User(owner),
            serde_json::json!({
                "board": board,
                "owner": owner,
                "name": "Launch",
                "standalone": true,
                "claimants": [],
                "tags": [],
            }),
            13,
        ))
        .unwrap();
    let board_page = Id::new();
    state
        .apply(&acted_event(
            EventKind::PageCreated,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "page": board_page,
                "owner": owner,
                "bot": bot,
                "source_chat": board,
                "title": "Board report",
            }),
            14,
        ))
        .unwrap();
    assert!(
        state
            .apply(&event(
                EventKind::PageAccessChanged,
                Author::User(owner),
                serde_json::json!({
                    "page": board_page,
                    "previous": {"kind": "board"},
                    "access": {"kind": "group"},
                }),
                15,
            ))
            .is_err(),
        "only a Group Page can be shared with its source Group"
    );
}
