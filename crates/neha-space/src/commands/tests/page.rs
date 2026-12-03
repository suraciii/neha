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
        let mut state = space.state.lock().unwrap();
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
    let token = crate::state::BotToken {
        bot,
        chat,
        run: Id::new(),
        acting: owner,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
    };
    let command = Id::new();
    let first = super::super::bot_page_save(
        &space.store,
        &space.state,
        &space.blobs,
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
    let digest = {
        let state = space.state.lock().unwrap();
        let view = state.reads_page(page, owner).unwrap();
        assert_eq!(view.current_version, 1);
        assert_eq!(state.messages.len(), 1);
        assert_eq!(state.messages[0].card.as_ref().unwrap().kind, "page");
        view.sha256.clone()
    };
    assert!(!space.blobs.get(&digest).await.unwrap().is_empty());

    let retried = super::super::bot_page_save(
        &space.store,
        &space.state,
        &space.blobs,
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
    assert_eq!(space.state.lock().unwrap().messages.len(), 1);

    let updated = super::super::bot_page_save(
        &space.store,
        &space.state,
        &space.blobs,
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
    {
        let state = space.state.lock().unwrap();
        assert_eq!(state.reads_page(page, owner).unwrap().current_version, 2);
        assert_eq!(state.messages.len(), 1, "an update posts no new Card");
    }

    space.state.lock().unwrap().issue_bot_token(token.clone());
    super::super::bot_file_upload(
        &space.store,
        &space.state,
        &space.blobs,
        &token,
        chat,
        super::super::FileUpload {
            name: "q3.png".to_owned(),
            media_type: "image/png".to_owned(),
            bytes: b"png".to_vec(),
        },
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
}
