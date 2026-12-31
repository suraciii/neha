use super::super::*;
use super::test_support::*;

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
    let token = neha_record::state::BotToken {
        subagent: None,
        bot,
        chat,
        run,
        acting: owner,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        space_id: space.plane.space_id.clone(),
        hard_expires: None,
    };
    space.issue_bot_token_for_test(token.clone());
    let command = Id::new();
    let first = super::super::bot_page_save(
        space.plane.store.as_ref(),
        &space.plane.state,
        &space.plane.bot_runtime,
        &space.plane.blobs,
        &space.plane.file_quota,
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
        &space.plane.file_quota,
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
        &space.plane.file_quota,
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
        &space.context().chats_env(),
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
        channel_kind: None,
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

    // Departure preview and Page reads use SQL pages, not Hot Page bodies or ACLs.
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
async fn an_inline_page_save_uses_the_shared_file_quota() {
    let space = TestSpace::open().await;
    let fixture = public_page_fixture(&space).await;
    space.plane.file_quota.set_limit_for_test(Some(10));
    let prepared = super::super::prepare_file(
        &space.context().chats_env(),
        fixture.owner,
        fixture.token.chat,
        super::super::FileUpload {
            name: "fills-quota.txt".to_owned(),
            media_type: "text/plain".to_owned(),
            bytes: bytes::Bytes::from_static(b"0123456789"),
        },
    )
    .await
    .unwrap();
    super::super::record_prepared_file(
        space.plane.store.as_ref(),
        &space.plane.state,
        fixture.owner,
        Author::User(fixture.owner),
        fixture.token.chat,
        prepared,
    )
    .await
    .unwrap();

    let html = b"<p>replacement</p>";
    let error = super::super::bot_page_save(
        space.plane.store.as_ref(),
        &space.plane.state,
        &space.plane.bot_runtime,
        &space.plane.blobs,
        &space.plane.file_quota,
        &fixture.token,
        super::super::PageSave {
            page: Some(fixture.page),
            title: None,
            bytes: html.to_vec(),
            command: Id::new(),
        },
    )
    .await
    .err()
    .expect("a full File quota refuses the inline Page save");
    assert_eq!(error.code(), ErrorCode::Quota);
    assert_eq!(space.plane.file_quota.reserved_bytes(), 0);
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .page_by_id(fixture.page)
            .await
            .unwrap()
            .unwrap()
            .current_version,
        1,
        "a refused inline save records no Page version"
    );
    assert!(
        space
            .plane
            .blobs
            .get(&neha::blob::digest(html))
            .await
            .is_err(),
        "a refused inline save stores no HTML blob"
    );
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
    space
        .record(
            Id::new(),
            "read-only-page-setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(bot_owner),
                    json!({"display_name": bot_owner.to_string(), "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(page_owner),
                    json!({"display_name": page_owner.to_string(), "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(bot_owner),
                    json!({
                        "computer": computer,
                        "owner": bot_owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(bot_owner),
                    json!({
                        "bot": bot,
                        "owner": bot_owner,
                        "name": "Shared",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
                EventDraft::new(
                    EventKind::BotAccessChanged,
                    Author::User(bot_owner),
                    json!({"bot": bot, "access": {"kind": "everyone"}}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(page_owner),
                    json!({"chat": chat, "owner": page_owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": page,
                        "owner": page_owner,
                        "bot": bot,
                        "source_chat": chat,
                        "title": "Shared Bot Page",
                    }),
                )
                .acting(page_owner),
                EventDraft::new(
                    EventKind::PageSaved,
                    Author::Bot(bot),
                    json!({
                        "page": page,
                        "version": 1,
                        "media_type": neha::record::PAGE_MEDIA_TYPE,
                        "size": 3,
                        "sha256": "a".repeat(64),
                    }),
                )
                .acting(page_owner),
                EventDraft::new(
                    EventKind::PageArchived,
                    Author::User(bot_owner),
                    json!({"page": page, "bot": bot, "archived_by": bot_owner}),
                ),
            ],
            json!({}),
        )
        .await;
    let run = space.queue_run_for_test(bot, chat, page_owner);
    let token = neha_record::state::BotToken {
        subagent: None,
        bot,
        chat,
        run,
        acting: page_owner,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        space_id: space.plane.space_id.clone(),
        hard_expires: None,
    };
    space.issue_bot_token_for_test(token.clone());
    let error = match super::super::bot_page_save(
        space.plane.store.as_ref(),
        &space.plane.state,
        &space.plane.bot_runtime,
        &space.plane.blobs,
        &space.plane.file_quota,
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
    let mut replay = neha_record::state::ReplayState::default();
    for committed in space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 1_000)
        .await
        .unwrap()
        .events
    {
        replay.apply(&committed).unwrap();
    }
    let error = replay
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
        .expect_err("a read-only Page refuses a replay save");
    assert!(
        error.contains("read-only Page cannot be saved"),
        "unexpected error: {error}"
    );
}

struct PublicPageFixture {
    owner: Id,
    member: Id,
    page: Id,
    token: neha_record::state::BotToken,
}

async fn public_page_fixture(space: &TestSpace) -> PublicPageFixture {
    let owner = Id::new();
    let member = Id::new();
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
                EventKind::UserJoined,
                Author::User(member),
                None,
                json!({"display_name": "Bo", "is_admin": false}),
                2,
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
                3,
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
                4,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::ChatCreated,
                Author::User(owner),
                None,
                json!({"chat": chat, "owner": owner, "bot": bot}),
                5,
            ))
            .unwrap();
    }
    let run = space.queue_run_for_test(bot, chat, owner);
    let token = neha_record::state::BotToken {
        subagent: None,
        bot,
        chat,
        run,
        acting: owner,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(600),
        space_id: space.plane.space_id.clone(),
        hard_expires: None,
    };
    space.issue_bot_token_for_test(token.clone());
    let saved = super::super::bot_page_save(
        space.plane.store.as_ref(),
        &space.plane.state,
        &space.plane.bot_runtime,
        &space.plane.blobs,
        &space.plane.file_quota,
        &token,
        super::super::PageSave {
            page: None,
            title: Some("Q3 report".to_owned()),
            bytes: b"<h1>Q3</h1>".to_vec(),
            command: Id::new(),
        },
    )
    .await
    .unwrap();
    let page = saved.result["page"].as_str().unwrap().parse().unwrap();
    PublicPageFixture {
        owner,
        member,
        page,
        token,
    }
}

fn token_digest(token: &str) -> String {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let raw = URL_SAFE_NO_PAD.decode(token).unwrap();
    super::super::public_link_token_hash(&raw)
}

fn account(id: Id, role: neha::role::Role) -> crate::identity::Account {
    crate::identity::Account {
        id,
        display_name: "Test".to_owned(),
        is_admin: role == neha::role::Role::Owner || role == neha::role::Role::Admin,
        role,
    }
}

fn session() -> crate::identity::Session {
    crate::identity::Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    }
}

#[tokio::test]
async fn a_public_link_publishes_refreshes_and_revokes_its_snapshot() {
    use neha::surface::CommandCall;

    let mut space = TestSpace::open().await;
    let fixture = public_page_fixture(&space).await;
    let owner = account(fixture.owner, neha::role::Role::Owner);
    let member = account(fixture.member, neha::role::Role::Member);
    let owner_session = session();
    let member_session = session();
    let secret_name = format!("page-public-link:{}", fixture.page);
    space.update_config(|config| {
        config.public_pages = crate::config::PublicPagesConfig {
            origin: Some("https://pages.example.com".to_owned()),
            allow_public_page_links: true,
        };
    });

    // A Local deployment never enables the feature even if configured.
    let local = space.context_in_deployment(crate::config::DeploymentMode::Local);
    let error = match super::super::execute(
        &local,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::PagePublicLinkEnable { page: fixture.page },
    )
    .await
    {
        Ok(_) => panic!("a Local deployment must not enable a public link"),
        Err(error) => error,
    };
    assert_eq!(error.code(), neha::error::ErrorCode::Forbidden);

    // A Subdomain deployment enables it with a Space-scoped link. A context
    // owns its lock holds, so the Local one ends before the Space changes.
    drop(local);
    space.update_config(|config| {
        config.policy.address_mode = crate::config::AddressMode::Subdomain {
            domain: "neha.example.com".to_owned(),
        };
    });
    let subdomain = space.context_in_deployment(crate::config::DeploymentMode::Standalone);
    let enabled_subdomain = super::super::execute(
        &subdomain,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::PagePublicLinkEnable { page: fixture.page },
    )
    .await
    .unwrap();
    assert!(enabled_subdomain.result.get("public_link").is_none());
    let shown_subdomain = super::super::execute(
        &subdomain,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::PageShow { page: fixture.page },
    )
    .await
    .unwrap();
    let scoped_url = shown_subdomain.result["public_link"]["url"]
        .as_str()
        .unwrap();
    assert!(
        scoped_url.starts_with(&format!(
            "https://pages.example.com/p/{}/",
            space.plane.space_id
        )),
        "{scoped_url}"
    );
    assert_eq!(scoped_url.rsplit('/').next().unwrap().len(), 43);
    drop(subdomain);
    space.update_config(|config| {
        config.policy.address_mode = crate::config::AddressMode::default();
    });

    // A Cluster deployment scopes the link by Space id too, even in
    // SingleOrigin.
    let cluster = space.context_in_deployment(crate::config::DeploymentMode::Cluster);
    let shown_cluster = super::super::execute(
        &cluster,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::PageShow { page: fixture.page },
    )
    .await
    .unwrap();
    let cluster_url = shown_cluster.result["public_link"]["url"].as_str().unwrap();
    assert!(
        cluster_url.starts_with(&format!(
            "https://pages.example.com/p/{}/",
            space.plane.space_id
        )),
        "{cluster_url}"
    );

    let context = space.context_in_deployment(crate::config::DeploymentMode::Standalone);
    let enable_command = Id::new();
    let enabled = super::super::execute(
        &context,
        &owner,
        &owner_session,
        enable_command,
        CommandCall::PagePublicLinkEnable { page: fixture.page },
    )
    .await
    .unwrap();
    assert!(enabled.result.get("public_link").is_none());
    assert!(
        !serde_json::to_string(&enabled.result)
            .unwrap()
            .contains("/p/"),
        "the command result never carries the bearer token"
    );
    let replay = super::super::execute(
        &context,
        &owner,
        &owner_session,
        enable_command,
        CommandCall::PagePublicLinkEnable { page: fixture.page },
    )
    .await
    .unwrap();
    assert_eq!(replay.result, enabled.result);

    let shown = super::super::execute(
        &context,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::PageShow { page: fixture.page },
    )
    .await
    .unwrap();
    let url = shown.result["public_link"]["url"].as_str().unwrap();
    assert!(url.starts_with("https://pages.example.com/p/"), "{url}");
    let token = url.rsplit('/').next().unwrap().to_owned();
    assert_eq!(token.len(), 43);
    let hash = token_digest(&token);
    assert_eq!(
        space
            .plane
            .secrets
            .get_named_secret(&secret_name)
            .await
            .unwrap()
            .as_deref(),
        Some(token.as_str())
    );
    assert_eq!(
        space
            .plane
            .blobs
            .get_public_page(&hash)
            .await
            .unwrap()
            .unwrap(),
        b"<h1>Q3</h1>"
    );

    // A Member never sees the public link, even after the Page is shared.
    super::super::execute(
        &context,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::PageSharing {
            page: fixture.page,
            access: neha::record::PageAccess::Space,
        },
    )
    .await
    .unwrap();
    let member_view = super::super::execute(
        &context,
        &member,
        &member_session,
        Id::new(),
        CommandCall::PageShow { page: fixture.page },
    )
    .await
    .unwrap();
    assert!(member_view.result.get("public_link").is_none());
    let denied = match super::super::execute(
        &context,
        &member,
        &member_session,
        Id::new(),
        CommandCall::PagePublicLinkEnable { page: fixture.page },
    )
    .await
    {
        Ok(_) => panic!("only the Page owner may enable its public link"),
        Err(error) => error,
    };
    assert_eq!(denied.code(), neha::error::ErrorCode::NotFound);

    // A new version refreshes the same public snapshot in place.
    let updated_html = b"<h1>Q3 revised</h1>";
    super::super::bot_page_save(
        space.plane.store.as_ref(),
        &space.plane.state,
        &space.plane.bot_runtime,
        &space.plane.blobs,
        &space.plane.file_quota,
        &fixture.token,
        super::super::PageSave {
            page: Some(fixture.page),
            title: None,
            bytes: updated_html.to_vec(),
            command: Id::new(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        space
            .plane
            .blobs
            .get_public_page(&hash)
            .await
            .unwrap()
            .unwrap(),
        updated_html
    );

    // Revocation removes the snapshot, sealed token, and owner-visible link.
    super::super::execute(
        &context,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::PagePublicLinkRevoke { page: fixture.page },
    )
    .await
    .unwrap();
    assert!(
        space
            .plane
            .blobs
            .get_public_page(&hash)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        space
            .plane
            .secrets
            .get_named_secret(&secret_name)
            .await
            .unwrap()
            .is_none()
    );
    let after_revoke = super::super::execute(
        &context,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::PageShow { page: fixture.page },
    )
    .await
    .unwrap();
    assert!(after_revoke.result.get("public_link").is_none());

    // Re-enable with a fresh token, then delete the Page: both assets go.
    let enabled_again = super::super::execute(
        &context,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::PagePublicLinkEnable { page: fixture.page },
    )
    .await
    .unwrap();
    assert!(enabled_again.result.get("public_link").is_none());
    let shown_again = super::super::execute(
        &context,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::PageShow { page: fixture.page },
    )
    .await
    .unwrap();
    let fresh_token = shown_again.result["public_link"]["url"]
        .as_str()
        .unwrap()
        .rsplit('/')
        .next()
        .unwrap()
        .to_owned();
    assert_ne!(fresh_token, token, "a re-enabled link gets a new token");
    let fresh_hash = token_digest(&fresh_token);
    assert!(
        space
            .plane
            .blobs
            .get_public_page(&fresh_hash)
            .await
            .unwrap()
            .is_some()
    );
    super::super::execute(
        &context,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::PageDelete { page: fixture.page },
    )
    .await
    .unwrap();
    assert!(
        space
            .plane
            .blobs
            .get_public_page(&fresh_hash)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        space
            .plane
            .secrets
            .get_named_secret(&secret_name)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        space
            .plane
            .store
            .reader()
            .page_public_link(fixture.page)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_public_snapshot_strips_internal_entity_links_on_publish_and_refresh() {
    use neha::surface::CommandCall;

    let mut space = TestSpace::open().await;
    let fixture = public_page_fixture(&space).await;
    let owner = account(fixture.owner, neha::role::Role::Owner);
    let owner_session = session();
    space.update_config(|config| {
        config.public_pages = crate::config::PublicPagesConfig {
            origin: Some("https://pages.example.com".to_owned()),
            allow_public_page_links: true,
        };
    });

    let thread = Id::new();
    let linked_html = format!(
        r#"<h1>Q3</h1><p>Read <a href="neha:thread/{thread}">Design review</a> and <a href="https://example.com/docs">docs</a>.</p><svg viewBox="0 0 10 10"><a xlink:href="neha:page/{}"><text>Plan</text></a></svg>"#,
        fixture.page
    );
    super::super::bot_page_save(
        space.plane.store.as_ref(),
        &space.plane.state,
        &space.plane.bot_runtime,
        &space.plane.blobs,
        &space.plane.file_quota,
        &fixture.token,
        super::super::PageSave {
            page: Some(fixture.page),
            title: None,
            bytes: linked_html.into_bytes(),
            command: Id::new(),
        },
    )
    .await
    .unwrap();

    let context = space.context_in_deployment(crate::config::DeploymentMode::Standalone);
    super::super::execute(
        &context,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::PagePublicLinkEnable { page: fixture.page },
    )
    .await
    .unwrap();
    let shown = super::super::execute(
        &context,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::PageShow { page: fixture.page },
    )
    .await
    .unwrap();
    let token = shown.result["public_link"]["url"]
        .as_str()
        .unwrap()
        .rsplit('/')
        .next()
        .unwrap();
    let hash = token_digest(token);
    let snapshot = space
        .plane
        .blobs
        .get_public_page(&hash)
        .await
        .unwrap()
        .unwrap();
    let snapshot = String::from_utf8(snapshot).unwrap();
    assert!(!snapshot.contains("neha:"), "{snapshot}");
    assert!(!snapshot.contains(&thread.to_string()), "{snapshot}");
    assert!(!snapshot.contains(&fixture.page.to_string()), "{snapshot}");
    assert!(snapshot.contains("Design review"), "{snapshot}");
    assert!(snapshot.contains("Plan"), "{snapshot}");
    assert!(
        snapshot.contains(r#"<a href="https://example.com/docs">docs</a>"#),
        "{snapshot}"
    );

    // A later Page version refreshes the same public snapshot with the same
    // stripping applied.
    let later_page = Id::new();
    let later_html =
        format!(r#"<h1>Q3 revised</h1><a href="neha:page/{later_page}">Revised plan</a>"#);
    super::super::bot_page_save(
        space.plane.store.as_ref(),
        &space.plane.state,
        &space.plane.bot_runtime,
        &space.plane.blobs,
        &space.plane.file_quota,
        &fixture.token,
        super::super::PageSave {
            page: Some(fixture.page),
            title: None,
            bytes: later_html.into_bytes(),
            command: Id::new(),
        },
    )
    .await
    .unwrap();
    let refreshed = space
        .plane
        .blobs
        .get_public_page(&hash)
        .await
        .unwrap()
        .unwrap();
    let refreshed = String::from_utf8(refreshed).unwrap();
    assert!(!refreshed.contains("neha:"), "{refreshed}");
    assert!(!refreshed.contains(&later_page.to_string()), "{refreshed}");
    assert!(refreshed.contains("Revised plan"), "{refreshed}");
}

/// A Space with a Bot that saved Pages into the owner's private Chat and
/// into a standalone Board the owner shares with a Member, and delivered one
/// File to each.
struct PinFixture {
    owner: Id,
    member: Id,
    bot: Id,
    other_bot: Id,
    chat: Id,
    /// A private Page in the owner's Chat.
    page: Id,
    /// A Page in the owner's Chat shared with the Member.
    shared_page: Id,
    /// A File the Bot delivered in the owner's Chat.
    file: Id,
    board: Id,
    board_page: Id,
    board_file: Id,
}

async fn save_page(space: &TestSpace, token: &neha_record::state::BotToken, title: &str) -> Id {
    let saved = super::super::bot_page_save(
        space.plane.store.as_ref(),
        &space.plane.state,
        &space.plane.bot_runtime,
        &space.plane.blobs,
        &space.plane.file_quota,
        token,
        super::super::PageSave {
            page: None,
            title: Some(title.to_owned()),
            bytes: format!("<h1>{title}</h1>").into_bytes(),
            command: Id::new(),
        },
    )
    .await
    .unwrap();
    saved.result["page"].as_str().unwrap().parse().unwrap()
}

async fn deliver_file(space: &TestSpace, token: &neha_record::state::BotToken, chat: Id) -> Id {
    let prepared = super::super::prepare_file(
        &space.context().chats_env(),
        token.acting,
        chat,
        super::super::FileUpload {
            name: "brief.txt".to_owned(),
            media_type: "text/plain".to_owned(),
            bytes: bytes::Bytes::from_static(b"brief"),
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
    .unwrap()
    .result["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

/// A Page the Bot saved once in `chat` for `owner`, as record drafts.
fn saved_page_drafts(page: Id, bot: Id, chat: Id, owner: Id) -> Vec<EventDraft> {
    vec![
        EventDraft::new(
            EventKind::PageCreated,
            Author::Bot(bot),
            json!({
                "page": page,
                "source_chat": chat,
                "owner": owner,
                "bot": bot,
                "title": "Extra",
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::PageSaved,
            Author::Bot(bot),
            json!({
                "page": page,
                "version": 1,
                "media_type": "text/html",
                "size": 6,
                "sha256": "a".repeat(64),
            }),
        )
        .acting(owner),
    ]
}

async fn pin_fixture(space: &TestSpace) -> PinFixture {
    let (owner, member, bot, other_bot) = (Id::new(), Id::new(), Id::new(), Id::new());
    let (computer, other_computer, chat, other_chat) = (Id::new(), Id::new(), Id::new(), Id::new());
    // Each Bot needs its own Computer: an exclusive Computer holds one.
    space
        .record_events(
            Id::new(),
            "pin-fixture",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": owner.to_string(), "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": member.to_string(), "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": other_computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": other_bot,
                        "owner": owner,
                        "name": "Other",
                        "computer": other_computer,
                        "chat": other_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": other_chat, "owner": owner, "bot": other_bot}),
                ),
            ],
            json!(null),
        )
        .await;
    let run = space.queue_run_for_test(bot, chat, owner);
    let token = neha_record::state::BotToken {
        subagent: None,
        bot,
        chat,
        run,
        acting: owner,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(600),
        space_id: space.plane.space_id.clone(),
        hard_expires: None,
    };
    space.issue_bot_token_for_test(token.clone());
    let page = save_page(space, &token, "Private").await;
    let shared_page = save_page(space, &token, "Shared").await;
    let file = deliver_file(space, &token, chat).await;
    let board: Id = serde_json::from_value(
        run_as(
            space,
            owner,
            Id::new(),
            CommandCall::BoardCreate {
                description: None,
                name: "Reports".to_owned(),
                users: vec![member],
                bots: vec![bot],
                claimants: vec![],
                tags: vec![],
                public: false,
            },
        )
        .await
        .unwrap()
        .result["board"]
            .clone(),
    )
    .unwrap();
    run_as(
        space,
        owner,
        Id::new(),
        CommandCall::PageSharing {
            page: shared_page,
            access: neha::record::PageAccess::People {
                users: vec![member],
            },
        },
    )
    .await
    .unwrap();
    let run = space.queue_run_for_test(bot, board, owner);
    let board_token = neha_record::state::BotToken {
        chat: board,
        run,
        ..token
    };
    space.issue_bot_token_for_test(board_token.clone());
    let board_page = save_page(space, &board_token, "Board report").await;
    let board_file = deliver_file(space, &board_token, board).await;
    PinFixture {
        owner,
        member,
        bot,
        other_bot,
        chat,
        page,
        shared_page,
        file,
        board,
        board_page,
        board_file,
    }
}

/// The pin fixture plus a Group the Member and the Bot belong to, with one
/// Page and one File the Bot produced inside it.
struct GroupPinFixture {
    pins: PinFixture,
    group: Id,
    group_page: Id,
    group_file: Id,
}

async fn group_pin_fixture(space: &TestSpace) -> GroupPinFixture {
    let pins = pin_fixture(space).await;
    let group: Id = serde_json::from_value(
        run_as(
            space,
            pins.owner,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                name: "Project".to_owned(),
                description: None,
                users: vec![pins.member],
                bots: vec![pins.bot],
                public: false,
            }),
        )
        .await
        .unwrap()
        .result["group"]
            .clone(),
    )
    .unwrap();
    let run = space.queue_run_for_test(pins.bot, group, pins.owner);
    let token = neha_record::state::BotToken {
        subagent: None,
        bot: pins.bot,
        chat: group,
        run,
        acting: pins.owner,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        space_id: space.plane.space_id.clone(),
        hard_expires: None,
    };
    space.issue_bot_token_for_test(token.clone());
    let group_page = save_page(space, &token, "Group report").await;
    let group_file = deliver_file(space, &token, group).await;
    GroupPinFixture {
        pins,
        group,
        group_page,
        group_file,
    }
}

async fn run_as(
    space: &TestSpace,
    who: Id,
    command_id: Id,
    call: CommandCall,
) -> Result<super::super::Outcome, super::super::ApiError> {
    super::super::execute(
        &space.context(),
        &account(who, neha::role::Role::Member),
        &session(),
        command_id,
        call,
    )
    .await
}

async fn pins_of(space: &TestSpace, who: Id, call: CommandCall) -> Value {
    run_as(space, who, Id::new(), call).await.unwrap().result["pins"].clone()
}

async fn pins_for(space: &TestSpace, who: Id, scope: Id) -> Vec<neha::surface::LibraryPinKey> {
    space
        .plane
        .store
        .reader()
        .library_pins(who, scope)
        .await
        .unwrap()
}

#[tokio::test]
async fn library_pins_follow_the_item_the_scope_and_the_caller() {
    use neha::surface::LibraryPinKind;

    let space = TestSpace::open().await;
    let f = pin_fixture(&space).await;
    let pin = |scope, item_kind, item_id, pinned| CommandCall::LibraryPinSet {
        scope,
        item_kind,
        item_id,
        pinned,
    };
    let key = |item_kind: &str, item_id| json!({"item_kind": item_kind, "item_id": item_id});
    let bot_library = CommandCall::PageLibrary { bot: f.bot };
    let board_library = CommandCall::BoardLibrary {
        board: f.board,
        pages_cursor: None,
        files_cursor: None,
        limit: None,
    };

    // A pin is the caller's own row: no event, and the answer names the caller.
    let command_id = Id::new();
    let first = run_as(
        &space,
        f.owner,
        command_id,
        pin(f.bot, LibraryPinKind::Page, f.page, true),
    )
    .await
    .unwrap();
    assert_eq!(first.committed, None, "a pin appends no event");
    assert_eq!(
        first.result,
        json!({"user": f.owner, "scope": f.bot, "item_kind": "page", "item_id": f.page, "pinned": true})
    );
    run_as(
        &space,
        f.owner,
        Id::new(),
        pin(f.bot, LibraryPinKind::File, f.file, true),
    )
    .await
    .unwrap();
    assert_eq!(
        pins_of(&space, f.owner, bot_library.clone()).await,
        json!([key("file", f.file), key("page", f.page)]),
        "most recently pinned first"
    );

    // The same command id replays its recorded answer; new parameters under
    // that id conflict and change nothing.
    let replay = run_as(
        &space,
        f.owner,
        command_id,
        pin(f.bot, LibraryPinKind::Page, f.page, true),
    )
    .await
    .unwrap();
    assert_eq!(replay.result, first.result);
    let conflict = refused(
        run_as(
            &space,
            f.owner,
            command_id,
            pin(f.bot, LibraryPinKind::Page, f.page, false),
        )
        .await,
    );
    assert_eq!(conflict.code(), ErrorCode::IdempotencyConflict);
    assert_eq!(
        pins_of(&space, f.owner, bot_library.clone())
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Pinning needs the item to be readable in the scope: the Member cannot
    // read the owner's private Chat, and every refusal reads the same.
    for (item_kind, item_id) in [
        (LibraryPinKind::Page, f.page),
        (LibraryPinKind::File, f.file),
    ] {
        let error = refused(
            run_as(
                &space,
                f.member,
                Id::new(),
                pin(f.bot, item_kind, item_id, true),
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::NotFound);
        assert_eq!(error.to_string(), "no such Library item");
    }
    // The Page shared with the Member is theirs to pin, and only in their view.
    run_as(
        &space,
        f.member,
        Id::new(),
        pin(f.bot, LibraryPinKind::Page, f.shared_page, true),
    )
    .await
    .unwrap();
    assert_eq!(
        pins_of(&space, f.member, bot_library.clone()).await,
        json!([key("page", f.shared_page)])
    );
    assert_eq!(
        pins_of(&space, f.owner, bot_library.clone()).await,
        json!([key("file", f.file), key("page", f.page)])
    );

    // The item must live in the named Library: another Bot of the owner's and
    // the Board (where the private Page is not) refuse it, and a missing item
    // reads the same as one out of scope.
    for scope in [f.other_bot, f.board] {
        for item_id in [f.page, Id::new()] {
            let error = refused(
                run_as(
                    &space,
                    f.owner,
                    Id::new(),
                    pin(scope, LibraryPinKind::Page, item_id, true),
                )
                .await,
            );
            assert_eq!(error.code(), ErrorCode::NotFound, "scope {scope}");
            assert_eq!(error.to_string(), "no such Library item");
        }
    }
    // An unusable scope is refused as a scope, and answers the same for an
    // item that does not exist, so it reveals nothing about items.
    for item_id in [f.page, Id::new()] {
        let error = refused(
            run_as(
                &space,
                f.owner,
                Id::new(),
                pin(Id::new(), LibraryPinKind::Page, item_id, true),
            )
            .await,
        );
        assert_eq!(error.to_string(), "no such Bot");
    }
    let error = refused(
        run_as(
            &space,
            f.member,
            Id::new(),
            pin(f.other_bot, LibraryPinKind::Page, f.shared_page, true),
        )
        .await,
    );
    assert_eq!(error.to_string(), "no such Bot");

    // A Board is a Library scope too, and each caller sees only their pins.
    run_as(
        &space,
        f.owner,
        Id::new(),
        pin(f.board, LibraryPinKind::Page, f.board_page, true),
    )
    .await
    .unwrap();
    run_as(
        &space,
        f.member,
        Id::new(),
        pin(f.board, LibraryPinKind::File, f.board_file, true),
    )
    .await
    .unwrap();
    assert_eq!(
        pins_of(&space, f.owner, board_library.clone()).await,
        json!([key("page", f.board_page)])
    );
    assert_eq!(
        pins_of(&space, f.member, board_library.clone()).await,
        json!([key("file", f.board_file)])
    );

    // Re-pinning with a fresh command moves the item to the front and adds
    // no second row.
    run_as(
        &space,
        f.owner,
        Id::new(),
        pin(f.bot, LibraryPinKind::Page, f.page, true),
    )
    .await
    .unwrap();
    assert_eq!(
        pins_of(&space, f.owner, bot_library.clone()).await,
        json!([key("page", f.page), key("file", f.file)])
    );

    // A deleted item drops out of the Library read without an unpin.
    run_as(
        &space,
        f.owner,
        Id::new(),
        CommandCall::PageDelete { page: f.board_page },
    )
    .await
    .unwrap();
    assert_eq!(
        pins_of(&space, f.owner, board_library.clone()).await,
        json!([])
    );
    let error = refused(
        run_as(
            &space,
            f.owner,
            Id::new(),
            pin(f.board, LibraryPinKind::Page, f.board_page, true),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::NotFound);

    // Unpinning needs no visibility: after the Member loses the Board and
    // the owner deletes the private Page, both still drop their pins, while
    // pinning the deleted Page back stays refused.
    run_as(
        &space,
        f.owner,
        Id::new(),
        CommandCall::BoardGrantRevoke {
            board: f.board,
            principal: neha::record::GroupPrincipal::User { id: f.member },
        },
    )
    .await
    .unwrap();
    run_as(
        &space,
        f.owner,
        Id::new(),
        CommandCall::PageDelete { page: f.page },
    )
    .await
    .unwrap();
    for (who, scope, item_kind, item_id) in [
        (f.member, f.board, LibraryPinKind::File, f.board_file),
        (f.owner, f.bot, LibraryPinKind::Page, f.page),
    ] {
        let unpinned = run_as(
            &space,
            who,
            Id::new(),
            pin(scope, item_kind, item_id, false),
        )
        .await
        .unwrap();
        assert_eq!(unpinned.result["pinned"], json!(false));
    }
    assert_eq!(
        pins_of(&space, f.owner, bot_library.clone()).await,
        json!([key("file", f.file)])
    );
    assert!(
        run_as(
            &space,
            f.member,
            Id::new(),
            CommandCall::BoardLibrary {
                board: f.board,
                pages_cursor: None,
                files_cursor: None,
                limit: None,
            }
        )
        .await
        .is_err()
    );
    let error = refused(
        run_as(
            &space,
            f.owner,
            Id::new(),
            pin(f.bot, LibraryPinKind::Page, f.page, true),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::NotFound);
}

#[tokio::test]
async fn a_library_scope_keeps_at_most_fifty_pins_per_user() {
    use neha::surface::LibraryPinKind;
    use neha_record::store::MAX_LIBRARY_PINS_PER_SCOPE;

    let space = TestSpace::open().await;
    let f = pin_fixture(&space).await;
    let extra: Vec<Id> = (0..MAX_LIBRARY_PINS_PER_SCOPE).map(|_| Id::new()).collect();
    let drafts = extra
        .iter()
        .flat_map(|page| saved_page_drafts(*page, f.bot, f.chat, f.owner))
        .collect();
    space
        .record_events(Id::new(), "library-pins:pages", drafts, json!(null))
        .await;
    let pin = |scope, item_id, pinned| CommandCall::LibraryPinSet {
        scope,
        item_kind: LibraryPinKind::Page,
        item_id,
        pinned,
    };
    let bot_library = CommandCall::PageLibrary { bot: f.bot };

    // Fifty new pins fit; the fifty-first is refused by name and leaves the
    // fifty in place.
    for page in &extra {
        run_as(&space, f.owner, Id::new(), pin(f.bot, *page, true))
            .await
            .unwrap();
    }
    let error = refused(run_as(&space, f.owner, Id::new(), pin(f.bot, f.page, true)).await);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error
            .to_string()
            .contains(&MAX_LIBRARY_PINS_PER_SCOPE.to_string()),
        "{error}"
    );
    assert_eq!(
        pins_of(&space, f.owner, bot_library.clone())
            .await
            .as_array()
            .unwrap()
            .len(),
        MAX_LIBRARY_PINS_PER_SCOPE
    );

    // Re-pinning one of the fifty and unpinning one always work, the latter
    // making room again; the limit is per User and scope.
    run_as(&space, f.owner, Id::new(), pin(f.bot, extra[0], true))
        .await
        .unwrap();
    run_as(&space, f.member, Id::new(), pin(f.bot, f.shared_page, true))
        .await
        .unwrap();
    run_as(&space, f.owner, Id::new(), pin(f.bot, extra[1], false))
        .await
        .unwrap();
    run_as(&space, f.owner, Id::new(), pin(f.bot, f.page, true))
        .await
        .unwrap();
    let pins = pins_of(&space, f.owner, bot_library.clone())
        .await
        .as_array()
        .cloned()
        .unwrap();
    assert_eq!(pins.len(), MAX_LIBRARY_PINS_PER_SCOPE);
    assert_eq!(pins[0]["item_id"], json!(f.page), "the newest pin leads");
    assert!(!pins.iter().any(|pin| pin["item_id"] == json!(extra[1])));
}

#[tokio::test]
async fn a_replayed_page_save_does_not_overwrite_a_newer_public_snapshot() {
    use neha::surface::CommandCall;

    let mut space = TestSpace::open().await;
    let fixture = public_page_fixture(&space).await;
    let owner = account(fixture.owner, neha::role::Role::Owner);
    space.update_config(|config| {
        config.public_pages = crate::config::PublicPagesConfig {
            origin: Some("https://pages.example.com".to_owned()),
            allow_public_page_links: true,
        };
    });
    let context = space.context_in_deployment(crate::config::DeploymentMode::Standalone);
    super::super::execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::PagePublicLinkEnable { page: fixture.page },
    )
    .await
    .unwrap();
    let shown = super::super::execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::PageShow { page: fixture.page },
    )
    .await
    .unwrap();
    let token = shown.result["public_link"]["url"]
        .as_str()
        .unwrap()
        .rsplit('/')
        .next()
        .unwrap();
    let hash = token_digest(token);

    // Two copies of one command pass the first replay check before either
    // appends. The second wins; a later version then advances the snapshot
    // before the paused copy reaches its idempotent append.
    let command = Id::new();
    let pause = super::super::pause_bot_page_save_for_test(command);
    let store = space.plane.store.clone();
    let state = space.plane.state.clone();
    let runtime = space.plane.bot_runtime.clone();
    let blobs = space.plane.blobs.clone();
    let file_quota = space.plane.file_quota.clone();
    let token = fixture.token.clone();
    let paused = tokio::spawn(async move {
        super::super::bot_page_save(
            store.as_ref(),
            &state,
            &runtime,
            &blobs,
            &file_quota,
            &token,
            super::super::PageSave {
                page: Some(fixture.page),
                title: None,
                bytes: b"<h1>replayed v2</h1>".to_vec(),
                command,
            },
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the first save reached its append pause");
    super::super::bot_page_save(
        space.plane.store.as_ref(),
        &space.plane.state,
        &space.plane.bot_runtime,
        &space.plane.blobs,
        &space.plane.file_quota,
        &fixture.token,
        super::super::PageSave {
            page: Some(fixture.page),
            title: None,
            bytes: b"<h1>replayed v2</h1>".to_vec(),
            command,
        },
    )
    .await
    .unwrap();
    let current = b"<h1>current v3</h1>";
    super::super::bot_page_save(
        space.plane.store.as_ref(),
        &space.plane.state,
        &space.plane.bot_runtime,
        &space.plane.blobs,
        &space.plane.file_quota,
        &fixture.token,
        super::super::PageSave {
            page: Some(fixture.page),
            title: None,
            bytes: current.to_vec(),
            command: Id::new(),
        },
    )
    .await
    .unwrap();
    pause.release();
    paused.await.unwrap().unwrap();

    assert_eq!(
        space
            .plane
            .blobs
            .get_public_page(&hash)
            .await
            .unwrap()
            .unwrap(),
        current,
        "an idempotent replay must not restore its older bytes"
    );
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .page_by_id(fixture.page)
            .await
            .unwrap()
            .unwrap()
            .current_version,
        3
    );
}

#[tokio::test]
async fn a_replayed_public_link_enable_keeps_the_winning_snapshot_and_secret() {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use neha::surface::CommandCall;

    let mut space = TestSpace::open().await;
    let fixture = public_page_fixture(&space).await;
    let owner = account(fixture.owner, neha::role::Role::Owner);
    space.update_config(|config| {
        config.public_pages = crate::config::PublicPagesConfig {
            origin: Some("https://pages.example.com".to_owned()),
            allow_public_page_links: true,
        };
    });
    let context = space.context_in_deployment(crate::config::DeploymentMode::Standalone);
    let command = Id::new();
    let call = CommandCall::PagePublicLinkEnable { page: fixture.page };
    let fingerprint = super::super::test_support::command_fingerprint(&call);
    let owner_session = session();
    let page_view = space
        .plane
        .store
        .reader()
        .page_by_id(fixture.page)
        .await
        .unwrap()
        .unwrap();
    let winner_result = serde_json::to_value(neha_space_api::responses::PageWriteResult {
        page: neha::surface::PageView {
            public_link: None,
            ..page_view
        },
        user: owner.id,
    })
    .unwrap();
    let pause = super::super::page::pause_public_link_enable_for_test(command);
    let candidate = super::super::execute(&context, &owner, &owner_session, command, call);
    let winner = async {
        tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
            .await
            .expect("the candidate public-link enable paused before append");
        let raw = [0x11_u8; 32];
        let winner_token = URL_SAFE_NO_PAD.encode(raw);
        let winner_hash = super::super::public_link_token_hash(&raw);
        space
            .plane
            .blobs
            .put_public_page(
                &winner_hash,
                bytes::Bytes::from_static(b"<h1>winning snapshot</h1>"),
            )
            .await
            .unwrap();
        let secret_name = format!("page-public-link:{}", fixture.page);
        let ciphertext = space
            .plane
            .secrets
            .seal_named_secret(&secret_name, winner_token.as_bytes())
            .unwrap();
        let secret = neha_record_sql::store::SecretWrite::Upsert {
            name: secret_name,
            ciphertext,
        };
        let draft = EventDraft::new(
            EventKind::PagePublicLinkEnabled,
            Author::User(owner.id),
            serde_json::to_value(neha::record::PagePublicLinkEnabled {
                page: fixture.page,
                token_hash: winner_hash.clone(),
            })
            .unwrap(),
        );
        super::super::append_with_secrets(
            space.plane.store.as_ref(),
            owner.id,
            command,
            fingerprint,
            vec![draft],
            Some(winner_result.clone()),
            vec![secret],
        )
        .await
        .unwrap();
        pause.release();
        (winner_token, winner_hash, winner_result)
    };
    let (replayed, (winner_token, winner_hash, winner_result)) = tokio::join!(candidate, winner);
    assert_eq!(replayed.unwrap().result, winner_result);
    assert_eq!(
        space
            .plane
            .secrets
            .get_named_secret(&format!("page-public-link:{}", fixture.page))
            .await
            .unwrap()
            .as_deref(),
        Some(winner_token.as_str()),
        "the losing append must not delete the committed token"
    );
    assert_eq!(
        space
            .plane
            .blobs
            .get_public_page(&winner_hash)
            .await
            .unwrap()
            .unwrap(),
        b"<h1>winning snapshot</h1>"
    );
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .page_public_link(fixture.page)
            .await
            .unwrap()
            .unwrap()
            .token_hash,
        winner_hash
    );
}

#[tokio::test]
async fn deleting_pages_files_boards_bots_and_users_cleans_up_library_pins() {
    use neha::surface::LibraryPinKind;
    use neha_record::store::MAX_LIBRARY_PINS_PER_SCOPE;

    let space = TestSpace::open().await;
    let f = pin_fixture(&space).await;
    let extra: Vec<Id> = (0..MAX_LIBRARY_PINS_PER_SCOPE).map(|_| Id::new()).collect();
    let drafts = extra
        .iter()
        .flat_map(|page| saved_page_drafts(*page, f.bot, f.chat, f.owner))
        .collect();
    space
        .record_events(Id::new(), "library-pins-cleanup:pages", drafts, json!(null))
        .await;
    let pin = |scope, item_kind, item_id, pinned| CommandCall::LibraryPinSet {
        scope,
        item_kind,
        item_id,
        pinned,
    };

    // 1. Fill all 50 pin slots on the Bot Library; a 51st pin is refused.
    for page in &extra {
        run_as(
            &space,
            f.owner,
            Id::new(),
            pin(f.bot, LibraryPinKind::Page, *page, true),
        )
        .await
        .unwrap();
    }
    assert_eq!(
        refused(
            run_as(
                &space,
                f.owner,
                Id::new(),
                pin(f.bot, LibraryPinKind::Page, f.page, true),
            )
            .await
        )
        .code(),
        ErrorCode::InvalidArgument
    );

    // Deleting one pinned Page removes its library_pins row and frees the slot.
    run_as(
        &space,
        f.owner,
        Id::new(),
        CommandCall::PageDelete { page: extra[0] },
    )
    .await
    .unwrap();
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .library_pins(f.owner, f.bot)
            .await
            .unwrap()
            .len(),
        MAX_LIBRARY_PINS_PER_SCOPE - 1,
        "PageDelete removes the deleted Page's library_pins row"
    );
    run_as(
        &space,
        f.owner,
        Id::new(),
        pin(f.bot, LibraryPinKind::Page, f.page, true),
    )
    .await
    .unwrap();
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .library_pins(f.owner, f.bot)
            .await
            .unwrap()
            .len(),
        MAX_LIBRARY_PINS_PER_SCOPE
    );

    // 2. Pin items on the Board (both owner and member) and a File in a Group-delivered scope,
    //    then test UserRemoved, FileDelete/FileScopeDelete, BoardDelete, and BotDelete/PageBotDelete.
    run_as(
        &space,
        f.owner,
        Id::new(),
        pin(f.board, LibraryPinKind::Page, f.board_page, true),
    )
    .await
    .unwrap();
    run_as(
        &space,
        f.owner,
        Id::new(),
        pin(f.board, LibraryPinKind::File, f.board_file, true),
    )
    .await
    .unwrap();
    run_as(
        &space,
        f.member,
        Id::new(),
        pin(f.board, LibraryPinKind::Page, f.board_page, true),
    )
    .await
    .unwrap();
    run_as(
        &space,
        f.member,
        Id::new(),
        pin(f.bot, LibraryPinKind::Page, f.shared_page, true),
    )
    .await
    .unwrap();

    // Removing the Member clears every library_pins row belonging to that User across scopes.
    space
        .record_events(
            Id::new(),
            "library-pins-cleanup:user-removed",
            vec![EventDraft::new(
                EventKind::UserRemoved,
                Author::User(f.member),
                json!({"user": f.member, "owner": f.owner}),
            )],
            json!(null),
        )
        .await;
    assert!(
        space
            .plane
            .store
            .reader()
            .library_pins(f.member, f.board)
            .await
            .unwrap()
            .is_empty(),
        "SpaceUserDelete removes the User's Board pins"
    );
    assert!(
        space
            .plane
            .store
            .reader()
            .library_pins(f.member, f.bot)
            .await
            .unwrap()
            .is_empty(),
        "SpaceUserDelete removes the User's Bot pins"
    );
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .library_pins(f.owner, f.board)
            .await
            .unwrap()
            .len(),
        2,
        "other Users' pins remain intact"
    );

    // Pinning f.board_file on both f.board and f.bot, then deleting it with FileDeleted,
    // removes both pins via FileDelete and FileScopeDelete.
    let prepared_file_2 = super::super::prepare_file(
        &space.context().chats_env(),
        f.owner,
        f.board,
        super::super::FileUpload {
            name: "brief-2.txt".to_owned(),
            media_type: "text/plain".to_owned(),
            bytes: bytes::Bytes::from_static(b"brief-2"),
        },
    )
    .await
    .unwrap();
    let board_file_2: Id = super::super::record_prepared_file(
        space.plane.store.as_ref(),
        &space.plane.state,
        f.owner,
        Author::Bot(f.bot),
        f.board,
        prepared_file_2,
    )
    .await
    .unwrap()
    .result["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_ne!(board_file_2, f.board_file);
    run_as(
        &space,
        f.owner,
        Id::new(),
        pin(f.board, LibraryPinKind::File, board_file_2, true),
    )
    .await
    .unwrap();
    // Free one slot on f.bot so we can also pin f.board_file in the Bot scope.
    run_as(
        &space,
        f.owner,
        Id::new(),
        pin(f.bot, LibraryPinKind::Page, extra[1], false),
    )
    .await
    .unwrap();
    run_as(
        &space,
        f.owner,
        Id::new(),
        pin(f.bot, LibraryPinKind::File, f.board_file, true),
    )
    .await
    .unwrap();
    space
        .record_events(
            Id::new(),
            "library-pins-cleanup:file-delete",
            vec![EventDraft::new(
                EventKind::FileDeleted,
                Author::User(f.owner),
                json!({"file": f.board_file, "chat": f.board}),
            )],
            json!(null),
        )
        .await;
    assert!(
        !space
            .plane
            .store
            .reader()
            .library_pins(f.owner, f.bot)
            .await
            .unwrap()
            .iter()
            .any(|key| key.item_kind == LibraryPinKind::File && key.item_id == f.board_file),
        "FileDelete removes Bot-scoped pins referencing the deleted File"
    );
    assert!(
        !space
            .plane
            .store
            .reader()
            .library_pins(f.owner, f.board)
            .await
            .unwrap()
            .iter()
            .any(|key| key.item_kind == LibraryPinKind::File && key.item_id == f.board_file),
        "FileScopeDelete removes Board-scoped pins referencing the deleted File"
    );

    // Clear the synthetic in-memory Runs created by `queue_run_for_test` so BotDeleted and BoardDeleted commit.
    {
        let mut state = space.plane.state.write().unwrap();
        state.runs.clear();
        state.chat_runs.clear();
    }

    // Deleting a Bot removes both its Bot-scoped pins (BotDelete) and writable Pages pinned
    // in a Board scope (PageBotDelete), while leaving unrelated Board pins (board_file_2) alone.
    space
        .record_events(
            Id::new(),
            "library-pins-cleanup:bot-delete",
            vec![EventDraft::new(
                EventKind::BotDeleted,
                Author::User(f.owner),
                json!({"bot": f.bot, "deleted_by": f.owner, "groups": []}),
            )],
            json!(null),
        )
        .await;
    assert!(
        space
            .plane
            .store
            .reader()
            .library_pins(f.owner, f.bot)
            .await
            .unwrap()
            .is_empty(),
        "BotDelete clears all library_pins scoped to the deleted Bot"
    );
    let remaining_board_pins = space
        .plane
        .store
        .reader()
        .library_pins(f.owner, f.board)
        .await
        .unwrap();
    assert!(
        !remaining_board_pins
            .iter()
            .any(|key| key.item_kind == LibraryPinKind::Page && key.item_id == f.board_page),
        "PageBotDelete clears writable Page pins owned by the deleted Bot in Board scopes"
    );
    assert!(
        remaining_board_pins
            .iter()
            .any(|key| key.item_kind == LibraryPinKind::File && key.item_id == board_file_2),
        "unrelated Board-scoped File pins survive BotDelete"
    );

    // Deleting the Board clears any remaining Board-scoped pins.
    space
        .record_events(
            Id::new(),
            "library-pins-cleanup:board-delete",
            vec![EventDraft::new(
                EventKind::BoardDeleted,
                Author::User(f.owner),
                json!({"board": f.board, "owner": f.owner, "members": [f.owner]}),
            )],
            json!(null),
        )
        .await;
    assert!(
        space
            .plane
            .store
            .reader()
            .library_pins(f.owner, f.board)
            .await
            .unwrap()
            .is_empty(),
        "BoardDelete clears all library_pins scoped to the deleted Board"
    );
}

#[tokio::test]
async fn revoking_library_visibility_removes_only_invisible_pins() {
    use neha::record::GroupMemberRef;
    use neha::surface::LibraryPinKind;

    let space = TestSpace::open().await;
    let f = group_pin_fixture(&space).await;
    let pins = &f.pins;
    let pin = |scope, item_kind, item_id, pinned| CommandCall::LibraryPinSet {
        scope,
        item_kind,
        item_id,
        pinned,
    };

    // A Page whose sharing is narrowed leaves only the owner's pin visible.
    run_as(
        &space,
        pins.owner,
        Id::new(),
        pin(pins.bot, LibraryPinKind::Page, pins.shared_page, true),
    )
    .await
    .unwrap();
    run_as(
        &space,
        pins.member,
        Id::new(),
        pin(pins.bot, LibraryPinKind::Page, pins.shared_page, true),
    )
    .await
    .unwrap();
    run_as(
        &space,
        pins.owner,
        Id::new(),
        CommandCall::PageSharing {
            page: pins.shared_page,
            access: neha::record::PageAccess::OwnerOnly,
        },
    )
    .await
    .unwrap();
    assert!(
        !pins_for(&space, pins.member, pins.bot)
            .await
            .iter()
            .any(|key| key.item_kind == LibraryPinKind::Page && key.item_id == pins.shared_page),
        "PageAccessChanged removes the pin of a User who can no longer read the Page"
    );
    assert!(
        pins_for(&space, pins.owner, pins.bot)
            .await
            .iter()
            .any(|key| key.item_kind == LibraryPinKind::Page && key.item_id == pins.shared_page),
        "the owner still reads the narrowed Page and keeps the pin"
    );

    // Revoking a Board Grant removes the revoked User's Board-scope pins and
    // their Bot-scope pin to a Board Page, while the owner keeps both.
    for (who, scope, item_kind, item_id) in [
        (
            pins.owner,
            pins.board,
            LibraryPinKind::Page,
            pins.board_page,
        ),
        (
            pins.member,
            pins.board,
            LibraryPinKind::Page,
            pins.board_page,
        ),
        (
            pins.member,
            pins.board,
            LibraryPinKind::File,
            pins.board_file,
        ),
        (pins.member, pins.bot, LibraryPinKind::Page, pins.board_page),
    ] {
        run_as(&space, who, Id::new(), pin(scope, item_kind, item_id, true))
            .await
            .unwrap();
    }
    run_as(
        &space,
        pins.owner,
        Id::new(),
        CommandCall::BoardGrantRevoke {
            board: pins.board,
            principal: neha::record::GroupPrincipal::User { id: pins.member },
        },
    )
    .await
    .unwrap();
    assert!(
        pins_for(&space, pins.member, pins.board).await.is_empty(),
        "BoardGrantRevoked clears the revoked User's Board-scope pins"
    );
    assert!(
        !pins_for(&space, pins.member, pins.bot)
            .await
            .iter()
            .any(|key| key.item_id == pins.board_page),
        "a Board Page pinned in a Bot Library is cleaned once its Board Grant is gone"
    );
    assert!(
        pins_for(&space, pins.owner, pins.board)
            .await
            .iter()
            .any(|key| key.item_kind == LibraryPinKind::Page && key.item_id == pins.board_page),
        "the Board Owner keeps a still-visible pin"
    );

    // Removing a Member drops their pins to the Group's Page and File; the
    // owner's pins to the same items stay because the Group still reads.
    for (who, item_kind, item_id) in [
        (pins.owner, LibraryPinKind::Page, f.group_page),
        (pins.owner, LibraryPinKind::File, f.group_file),
        (pins.member, LibraryPinKind::Page, f.group_page),
        (pins.member, LibraryPinKind::File, f.group_file),
    ] {
        run_as(
            &space,
            who,
            Id::new(),
            pin(pins.bot, item_kind, item_id, true),
        )
        .await
        .unwrap();
    }
    run_as(
        &space,
        pins.owner,
        Id::new(),
        CommandCall::GroupMemberRemove {
            group: f.group,
            member: GroupMemberRef::User { id: pins.member },
        },
    )
    .await
    .unwrap();
    assert!(
        pins_for(&space, pins.member, pins.bot).await.is_empty(),
        "GroupMemberRemoved drops the removed Member's Group Page and File pins"
    );
    let owner_pins = pins_for(&space, pins.owner, pins.bot).await;
    assert!(
        owner_pins
            .iter()
            .any(|key| key.item_kind == LibraryPinKind::Page && key.item_id == f.group_page),
        "the Group Owner keeps the pin to their own Group Page"
    );
    assert!(
        owner_pins
            .iter()
            .any(|key| key.item_kind == LibraryPinKind::File && key.item_id == f.group_file),
        "the Group Owner still reads the Group's File and keeps the pin"
    );
}

#[tokio::test]
async fn deleting_a_group_cleans_invisible_pins_and_frees_the_pin_cap() {
    use neha::surface::LibraryPinKind;
    use neha_record::store::MAX_LIBRARY_PINS_PER_SCOPE;

    let space = TestSpace::open().await;
    let f = group_pin_fixture(&space).await;
    let pins = &f.pins;
    let extra: Vec<Id> = (0..MAX_LIBRARY_PINS_PER_SCOPE - 2)
        .map(|_| Id::new())
        .collect();
    let drafts = extra
        .iter()
        .flat_map(|page| saved_page_drafts(*page, pins.bot, f.group, pins.owner))
        .collect();
    space
        .record_events(Id::new(), "group-pin-pages", drafts, json!(null))
        .await;
    let pin = |item_kind, item_id| CommandCall::LibraryPinSet {
        scope: pins.bot,
        item_kind,
        item_id,
        pinned: true,
    };
    for page in std::iter::once(f.group_page).chain(extra.iter().copied()) {
        run_as(
            &space,
            pins.member,
            Id::new(),
            pin(LibraryPinKind::Page, page),
        )
        .await
        .unwrap();
    }
    run_as(
        &space,
        pins.member,
        Id::new(),
        pin(LibraryPinKind::File, f.group_file),
    )
    .await
    .unwrap();
    assert_eq!(
        pins_for(&space, pins.member, pins.bot).await.len(),
        MAX_LIBRARY_PINS_PER_SCOPE
    );
    let error = refused(
        run_as(
            &space,
            pins.member,
            Id::new(),
            pin(LibraryPinKind::Page, pins.shared_page),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);

    // The owner pins the Group's Page and File too; only the Page survives
    // the deletion, and the Member's fifty dead pins stop blocking the cap.
    for (item_kind, item_id) in [
        (LibraryPinKind::Page, f.group_page),
        (LibraryPinKind::File, f.group_file),
    ] {
        run_as(&space, pins.owner, Id::new(), pin(item_kind, item_id))
            .await
            .unwrap();
    }
    run_as(
        &space,
        pins.owner,
        Id::new(),
        CommandCall::GroupDelete { group: f.group },
    )
    .await
    .unwrap();
    assert!(
        pins_for(&space, pins.member, pins.bot).await.is_empty(),
        "GroupDeleted drops every pin to the dead Group's unreadable Pages and Files"
    );
    let owner_pins = pins_for(&space, pins.owner, pins.bot).await;
    assert!(
        owner_pins
            .iter()
            .any(|key| key.item_kind == LibraryPinKind::Page && key.item_id == f.group_page),
        "the owner still reads their own Group Page and keeps the pin"
    );
    assert!(
        !owner_pins
            .iter()
            .any(|key| key.item_kind == LibraryPinKind::File && key.item_id == f.group_file),
        "the deleted Group's File is no longer readable even by the owner"
    );
    run_as(
        &space,
        pins.member,
        Id::new(),
        pin(LibraryPinKind::Page, pins.shared_page),
    )
    .await
    .unwrap();
    assert_eq!(
        pins_for(&space, pins.member, pins.bot).await.len(),
        1,
        "cleaning the dead pins freed the cap slot"
    );
}

#[tokio::test]
async fn dead_existing_pins_do_not_lock_the_pin_cap() {
    use neha::surface::LibraryPinKind;
    use neha_record::store::MAX_LIBRARY_PINS_PER_SCOPE;

    let space = TestSpace::open().await;
    let f = pin_fixture(&space).await;
    // Fifty private Pages the Member cannot read, with pins a legacy record
    // or direct store write may have left behind.
    let private: Vec<Id> = (0..MAX_LIBRARY_PINS_PER_SCOPE).map(|_| Id::new()).collect();
    let drafts = private
        .iter()
        .flat_map(|page| saved_page_drafts(*page, f.bot, f.chat, f.owner))
        .collect();
    space
        .record_events(Id::new(), "dead-pin-pages", drafts, json!(null))
        .await;
    for page in &private {
        assert!(
            space
                .plane
                .store
                .set_library_pin(
                    f.member,
                    f.bot,
                    LibraryPinKind::Page,
                    *page,
                    true,
                    neha::time::Timestamp::now(),
                )
                .await
                .unwrap()
        );
    }
    assert_eq!(
        pins_for(&space, f.member, f.bot).await.len(),
        MAX_LIBRARY_PINS_PER_SCOPE
    );

    // The Member still pins a readable item: the cap-time cleanup releases
    // the dead rows rather than refusing forever.
    run_as(
        &space,
        f.member,
        Id::new(),
        CommandCall::LibraryPinSet {
            scope: f.bot,
            item_kind: LibraryPinKind::Page,
            item_id: f.shared_page,
            pinned: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        pins_for(&space, f.member, f.bot).await,
        vec![neha::surface::LibraryPinKey {
            item_kind: LibraryPinKind::Page,
            item_id: f.shared_page,
        }]
    );
}

#[tokio::test]
async fn deleting_a_bot_removes_the_public_snapshot_of_its_removed_pages() {
    use neha::surface::CommandCall;

    let mut space = TestSpace::open().await;
    let fixture = public_page_fixture(&space).await;
    let owner = account(fixture.owner, neha::role::Role::Owner);
    let owner_session = session();
    space.update_config(|config| {
        config.public_pages = crate::config::PublicPagesConfig {
            origin: Some("https://pages.example.com".to_owned()),
            allow_public_page_links: true,
        };
    });
    let context = space.context_in_deployment(crate::config::DeploymentMode::Standalone);
    super::super::execute(
        &context,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::PagePublicLinkEnable { page: fixture.page },
    )
    .await
    .unwrap();
    let shown = super::super::execute(
        &context,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::PageShow { page: fixture.page },
    )
    .await
    .unwrap();
    let token = shown.result["public_link"]["url"]
        .as_str()
        .unwrap()
        .rsplit('/')
        .next()
        .unwrap()
        .to_owned();
    let hash = token_digest(&token);
    assert!(
        space
            .plane
            .blobs
            .get_public_page(&hash)
            .await
            .unwrap()
            .is_some()
    );
    // The fixture's Bot is the page's Bot and its owner deletes it, which
    // cascades the Page out of the projection.
    let bot = space
        .plane
        .store
        .reader()
        .page_by_id(fixture.page)
        .await
        .unwrap()
        .unwrap()
        .bot;
    // Give the owner a separate Primary Bot so the page's Bot is an ordinary
    // Bot whose deletion still cascades the Page out of the projection.
    let primary = Id::new();
    let primary_chat = Id::new();
    let primary_computer = Id::new();
    space
        .record(
            Id::new(),
            "page-test-primary-bot",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(fixture.owner),
                    json!({
                        "computer": primary_computer,
                        "owner": fixture.owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace-primary",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(fixture.owner),
                    json!({
                        "bot": primary,
                        "owner": fixture.owner,
                        "name": "Neha",
                        "computer": primary_computer,
                        "chat": primary_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(fixture.owner),
                    json!({"chat": primary_chat, "owner": fixture.owner, "bot": primary}),
                ),
                EventDraft::new(
                    EventKind::UserPrimaryBotSet,
                    Author::User(fixture.owner),
                    json!({"user": fixture.owner, "bot": primary}),
                ),
            ],
            json!({}),
        )
        .await;
    super::super::execute(
        &context,
        &owner,
        &owner_session,
        Id::new(),
        CommandCall::BotDelete { bot },
    )
    .await
    .unwrap();
    assert!(
        space
            .plane
            .blobs
            .get_public_page(&hash)
            .await
            .unwrap()
            .is_none(),
        "the removed Page's public snapshot is gone"
    );
    assert!(
        space
            .plane
            .secrets
            .get_named_secret(&format!("page-public-link:{}", fixture.page))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        space
            .plane
            .store
            .reader()
            .page_by_id(fixture.page)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn board_library_pages_past_a_full_batch_of_unreadable_pages() {
    let space = TestSpace::open().await;
    let (owner, member, bot, computer, chat) =
        (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    {
        let mut state = space.plane.state.write().unwrap();
        for (seq, user, admin) in [(1, owner, true), (2, member, false)] {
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
                Author::User(owner),
                None,
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                3,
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
                4,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::ChatCreated,
                Author::User(owner),
                None,
                json!({"chat": chat, "owner": owner, "bot": bot}),
                5,
            ))
            .unwrap();
    }
    let board: Id = serde_json::from_value(
        run_as(
            &space,
            owner,
            Id::new(),
            CommandCall::BoardCreate {
                description: None,
                name: "Library".to_owned(),
                users: vec![member],
                bots: vec![bot],
                claimants: vec![],
                tags: vec![],
                public: false,
            },
        )
        .await
        .unwrap()
        .result["board"]
            .clone(),
    )
    .unwrap();
    let old_at = Timestamp::now();
    let new_at = Timestamp::from_microseconds(old_at.as_microseconds() + 10_000_000).unwrap();
    let readable_old = Id::new();
    space
        .plane
        .store
        .append(
            neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "library-starvation:old".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::PageCreated,
                        Author::Bot(bot),
                        json!({
                            "page": readable_old,
                            "source_chat": board,
                            "owner": owner,
                            "bot": bot,
                            "title": "Readable old",
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_at(old_at),
        )
        .await
        .unwrap();
    let batch = neha_record::store::read::READ_BATCH_ROWS;
    let mut drafts = Vec::with_capacity(batch * 2);
    for index in 0..=batch {
        let page = Id::new();
        drafts.push(
            EventDraft::new(
                EventKind::PageCreated,
                Author::Bot(bot),
                json!({
                    "page": page,
                    "source_chat": board,
                    "owner": member,
                    "bot": bot,
                    "title": format!("Private {index}"),
                }),
            )
            .acting(member),
        );
        drafts.push(EventDraft::new(
            EventKind::PageAccessChanged,
            Author::User(member),
            json!({
                "page": page,
                "previous": {"kind": "board"},
                "access": {"kind": "owner_only"},
            }),
        ));
    }
    space
        .plane
        .store
        .append(
            neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "library-starvation:unreadable".to_owned(),
                drafts,
            )
            .with_at(new_at),
        )
        .await
        .unwrap();
    let library = run_as(
        &space,
        owner,
        Id::new(),
        CommandCall::BoardLibrary {
            board,
            pages_cursor: None,
            files_cursor: None,
            limit: None,
        },
    )
    .await
    .unwrap()
    .result;
    let pages = library["pages"].as_array().unwrap();
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0]["id"], json!(readable_old));
}

#[tokio::test]
async fn board_library_pinned_page_past_the_window_stays_visible_and_cursors_walk_the_rest() {
    use neha::surface::{LibraryPageCursor, LibraryPinKind};

    let space = TestSpace::open().await;
    let f = pin_fixture(&space).await;
    // 204 more readable Pages on the Board: 205 in total. All share one update
    // time, so the smallest identifier sorts last in `updated DESC, page_id
    // DESC` and lands past the 200-item first window.
    let mut extra: Vec<Id> = (0..204).map(|_| Id::new()).collect();
    extra.sort();
    let pinned = extra[0];
    let drafts: Vec<EventDraft> = extra
        .iter()
        .map(|page| {
            EventDraft::new(
                EventKind::PageCreated,
                Author::Bot(f.bot),
                json!({
                    "page": page,
                    "source_chat": f.board,
                    "owner": f.owner,
                    "bot": f.bot,
                    "title": "Extra",
                }),
            )
            .acting(f.owner)
        })
        .collect();
    space
        .record_events(Id::new(), "board-library-overflow", drafts, json!(null))
        .await;
    run_as(
        &space,
        f.owner,
        Id::new(),
        CommandCall::LibraryPinSet {
            scope: f.board,
            item_kind: LibraryPinKind::Page,
            item_id: pinned,
            pinned: true,
        },
    )
    .await
    .unwrap();

    let first = run_as(
        &space,
        f.owner,
        Id::new(),
        CommandCall::BoardLibrary {
            board: f.board,
            pages_cursor: None,
            files_cursor: None,
            limit: None,
        },
    )
    .await
    .unwrap()
    .result;
    let first_pages = first["pages"].as_array().unwrap();
    assert_eq!(
        first_pages.len(),
        201,
        "the pinned Page plus the 200 regular Pages"
    );
    assert_eq!(
        first_pages[0]["id"],
        json!(pinned),
        "the pinned Page past the window leads the answer"
    );
    assert!(
        first["pins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|pin| pin["item_id"] == json!(pinned)),
        "the pin past the window is never filtered out: {}",
        first["pins"]
    );
    let cursor: LibraryPageCursor =
        serde_json::from_value(first["next_pages_cursor"].clone()).unwrap();

    let second = run_as(
        &space,
        f.owner,
        Id::new(),
        CommandCall::BoardLibrary {
            board: f.board,
            pages_cursor: Some(cursor),
            files_cursor: None,
            limit: None,
        },
    )
    .await
    .unwrap()
    .result;
    let second_pages = second["pages"].as_array().unwrap();
    assert_eq!(
        second_pages.len(),
        5,
        "the pinned Page plus the four older regular Pages"
    );
    assert!(second.get("next_pages_cursor").is_none());

    let mut ids: Vec<Id> = first_pages
        .iter()
        .chain(second_pages.iter())
        .map(|page| page["id"].as_str().unwrap().parse().unwrap())
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 205, "every readable Page is reachable once");
}

#[tokio::test]
async fn board_library_files_page_with_a_cursor_and_keep_a_pinned_old_file() {
    use neha::surface::LibraryPinKind;

    let space = TestSpace::open().await;
    let f = pin_fixture(&space).await;
    // Four more Files on the Board, so five exist in total; the fixture's
    // Board File is the oldest and stays pinned outside the regular pages.
    let digest = "b".repeat(64);
    let mut extra = Vec::new();
    let drafts: Vec<EventDraft> = (0..4)
        .map(|index| {
            let file = Id::new();
            extra.push(file);
            EventDraft::new(
                EventKind::FileAdded,
                Author::Bot(f.bot),
                json!({
                    "file": file,
                    "chat": f.board,
                    "name": format!("note-{index}.txt"),
                    "media_type": "text/plain",
                    "size": 4,
                    "sha256": digest,
                }),
            )
            .acting(f.owner)
        })
        .collect();
    space
        .record_events(Id::new(), "board-library-files", drafts, json!(null))
        .await;
    run_as(
        &space,
        f.owner,
        Id::new(),
        CommandCall::LibraryPinSet {
            scope: f.board,
            item_kind: LibraryPinKind::File,
            item_id: f.board_file,
            pinned: true,
        },
    )
    .await
    .unwrap();

    let first = run_as(
        &space,
        f.owner,
        Id::new(),
        CommandCall::BoardLibrary {
            board: f.board,
            pages_cursor: None,
            files_cursor: None,
            limit: Some(2),
        },
    )
    .await
    .unwrap()
    .result;
    let files1 = first["files"].as_array().unwrap();
    assert_eq!(files1.len(), 3, "the pinned File plus two regular Files");
    assert_eq!(files1[0]["id"], json!(f.board_file));
    assert!(
        first["pins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|pin| pin["item_id"] == json!(f.board_file))
    );
    let cursor: neha::seq::Seq =
        serde_json::from_value(first["next_files_cursor"].clone()).unwrap();

    let second = run_as(
        &space,
        f.owner,
        Id::new(),
        CommandCall::BoardLibrary {
            board: f.board,
            pages_cursor: None,
            files_cursor: Some(cursor),
            limit: Some(2),
        },
    )
    .await
    .unwrap()
    .result;
    let files2 = second["files"].as_array().unwrap();
    assert_eq!(
        files2.len(),
        3,
        "the pinned File plus the two older regular Files"
    );
    assert_eq!(files2[0]["id"], json!(f.board_file));
    assert!(second.get("next_files_cursor").is_none());

    let mut ids: Vec<Id> = files1
        .iter()
        .chain(files2.iter())
        .map(|file| file["id"].as_str().unwrap().parse().unwrap())
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 5, "every readable File is reachable once");
    for file in &extra {
        assert!(ids.contains(file), "each unpinned File shows on a page");
    }
}
