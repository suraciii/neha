use super::super::*;
use super::test_support::*;
use crate::store::Projection as _;

#[tokio::test]
async fn a_bot_page_save_writes_versions_and_one_card() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    {
        let mut state = space.plane.state.write().unwrap();
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(owner),
                None,
                json!({"display_name": "Ada", "is_admin": true}),
                1,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                None,
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                2,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(owner),
                None,
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                3,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::ChatCreated,
                Author::User(owner),
                None,
                json!({"chat": chat, "owner": owner, "bot": bot}),
                4,
            ))
            .unwrap();
    }
    let run = space.queue_run_for_test(bot, chat, owner);
    let token = crate::state::BotToken {
        subagent: None,
        bot,
        chat,
        run,
        acting: owner,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
    };
    space.issue_bot_token_for_test(token.clone());
    let command = Id::new();
    let first = super::super::bot_page_save(
        space.plane.store.as_ref(),
        &space.plane.state,
        &space.plane.bot_runtime,
        &space.plane.blobs,
        &token,
        super::super::PageSave {
            page: None,
            title: Some("Q3 report".to_owned()),
            bytes: b"<h1>Q3</h1>".to_vec(),
            command,
        },
    )
    .await
    .unwrap();
    let page: Id = first.result["page"].as_str().unwrap().parse().unwrap();
    let view = space
        .plane
        .store
        .reader()
        .page_by_id(page)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(view.current_version, 1);
    let messages = space
        .plane
        .store
        .reader()
        .messages_after(chat, None, neha::seq::Seq::ZERO, None)
        .await
        .unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].card.as_ref().unwrap().kind, "page");
    let digest = view.sha256.clone();
    assert!(!space.plane.blobs.get(&digest).await.unwrap().is_empty());

    let retried = super::super::bot_page_save(
        space.plane.store.as_ref(),
        &space.plane.state,
        &space.plane.bot_runtime,
        &space.plane.blobs,
        &token,
        super::super::PageSave {
            page: None,
            title: Some("Q3 report".to_owned()),
            bytes: b"<h1>Q3</h1>".to_vec(),
            command,
        },
    )
    .await
    .unwrap();
    assert_eq!(retried.result["version"], 1);
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .messages_after(chat, None, neha::seq::Seq::ZERO, None)
            .await
            .unwrap()
            .len(),
        1
    );

    let updated = super::super::bot_page_save(
        space.plane.store.as_ref(),
        &space.plane.state,
        &space.plane.bot_runtime,
        &space.plane.blobs,
        &token,
        super::super::PageSave {
            page: Some(page),
            title: None,
            bytes: b"<h1>Q3 revised</h1>".to_vec(),
            command: Id::new(),
        },
    )
    .await
    .unwrap();
    assert_eq!(updated.result["version"], 2);
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .page_by_id(page)
            .await
            .unwrap()
            .unwrap()
            .current_version,
        2
    );
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .messages_after(chat, None, neha::seq::Seq::ZERO, None)
            .await
            .unwrap()
            .len(),
        1,
        "an update posts no new Card"
    );

    let prepared = super::super::prepare_file(
        &space.plane.state,
        &space.plane.blobs,
        token.acting,
        chat,
        super::super::FileUpload {
            name: "q3.png".to_owned(),
            media_type: "image/png".to_owned(),
            bytes: bytes::Bytes::from_static(b"png"),
        },
    )
    .await
    .unwrap();
    super::super::record_prepared_file(
        space.plane.store.as_ref(),
        &space.plane.state,
        token.acting,
        Author::Bot(token.bot),
        chat,
        prepared,
    )
    .await
    .unwrap();
    let owner_account = crate::identity::Account {
        id: owner,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    let session = crate::identity::Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
    };
    let listed = super::super::execute(
        &space.context(),
        &owner_account,
        &session,
        Id::new(),
        neha::surface::CommandCall::PageLibrary { bot },
    )
    .await
    .unwrap();
    assert_eq!(listed.result["pages"][0]["id"], page.to_string());
    assert_eq!(listed.result["pages"][0]["title"], "Q3 report");
    assert_eq!(listed.result["files"][0]["name"], "q3.png");

    // Departure preview and Page reads use SQL proj_pages, not Hot Page bodies or ACLs.
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.pages.is_empty());
        assert!(state.page_acls.is_empty());
    }
    let impact = space.plane.departure_impact(owner).await.unwrap();
    assert_eq!(impact.private_pages_deleted, 1);
    assert_eq!(impact.shared_pages_to_archive, 0);
    assert!(
        space
            .plane
            .store
            .reader()
            .page_by_id(page)
            .await
            .unwrap()
            .is_some()
    );

    super::super::execute(
        &space.context(),
        &owner_account,
        &session,
        Id::new(),
        neha::surface::CommandCall::PageDelete { page },
    )
    .await
    .unwrap();
    let error = match super::super::execute(
        &space.context(),
        &owner_account,
        &session,
        Id::new(),
        neha::surface::CommandCall::PageShow { page },
    )
    .await
    {
        Ok(_) => panic!("a deleted Page must not be readable from SQL"),
        Err(error) => error,
    };
    assert_eq!(error.code(), neha::error::ErrorCode::NotFound);
    let listed = super::super::execute(
        &space.context(),
        &owner_account,
        &session,
        Id::new(),
        neha::surface::CommandCall::PageLibrary { bot },
    )
    .await
    .unwrap();
    assert!(listed.result["pages"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn a_read_only_page_rejects_bot_saves_and_replay() {
    let space = TestSpace::open().await;
    let bot_owner = Id::new();
    let page_owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let page = Id::new();
    {
        let mut state = space.plane.state.write().unwrap();
        for (seq, user, admin) in [(1, bot_owner, true), (2, page_owner, false)] {
            state
                .apply(&event(
                    EventKind::UserJoined,
                    Author::User(user),
                    None,
                    json!({"display_name": user.to_string(), "is_admin": admin}),
                    seq,
                ))
                .unwrap();
        }
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(bot_owner),
                None,
                json!({
                    "computer": computer,
                    "owner": bot_owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                3,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(bot_owner),
                None,
                json!({
                    "bot": bot,
                    "owner": bot_owner,
                    "name": "Shared",
                    "computer": computer,
                    "chat": Id::new(),
                }),
                4,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BotAccessChanged,
                Author::User(bot_owner),
                None,
                json!({"bot": bot, "access": {"kind": "everyone"}}),
                5,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::ChatCreated,
                Author::User(page_owner),
                None,
                json!({"chat": chat, "owner": page_owner, "bot": bot}),
                6,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::PageCreated,
                Author::Bot(bot),
                Some(page_owner),
                json!({
                    "page": page,
                    "owner": page_owner,
                    "bot": bot,
                    "source_chat": chat,
                    "title": "Shared Bot Page",
                }),
                7,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::PageSaved,
                Author::Bot(bot),
                Some(page_owner),
                json!({
                    "page": page,
                    "version": 1,
                    "media_type": neha::record::PAGE_MEDIA_TYPE,
                    "size": 3,
                    "sha256": "a".repeat(64),
                }),
                8,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::PageArchived,
                Author::User(bot_owner),
                None,
                json!({"page": page, "bot": bot, "archived_by": bot_owner}),
                9,
            ))
            .unwrap();
    }
    let run = space.queue_run_for_test(bot, chat, page_owner);
    let token = crate::state::BotToken {
        subagent: None,
        bot,
        chat,
        run,
        acting: page_owner,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
    };
    space.issue_bot_token_for_test(token.clone());
    let error = match super::super::bot_page_save(
        space.plane.store.as_ref(),
        &space.plane.state,
        &space.plane.bot_runtime,
        &space.plane.blobs,
        &token,
        super::super::PageSave {
            page: Some(page),
            title: None,
            bytes: b"<h1>changed</h1>".to_vec(),
            command: Id::new(),
        },
    )
    .await
    {
        Ok(_) => panic!("a read-only Page save must be refused"),
        Err(error) => error,
    };
    assert_eq!(error.code(), neha::error::ErrorCode::Forbidden);
    assert!(
        space
            .plane
            .state
            .write()
            .unwrap()
            .apply(&event(
                EventKind::PageSaved,
                Author::Bot(bot),
                Some(page_owner),
                json!({
                    "page": page,
                    "version": 2,
                    "media_type": neha::record::PAGE_MEDIA_TYPE,
                    "size": 3,
                    "sha256": "b".repeat(64),
                }),
                10,
            ))
            .is_err()
    );
}
