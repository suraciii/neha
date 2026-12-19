use super::*;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::record::{BotAccess, PageAccess, PagePublicLinkRevoked, PageTransferred};
use neha::surface::BotSharing;
use neha_space::config::{DatabasePlan, WorkerPlan};
use neha_space::proxy::ProxyConfig;
use neha_space::server::SpaceOptions;

/// Starts a Space whose deployment serves public Page links.
async fn running_with_public_pages() -> (tempfile::TempDir, Running) {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("config.toml"),
        "[public_pages]\norigin = \"https://pages.example.com\"\nallow_public_page_links = true\n",
    )
    .unwrap();
    let mut options = SpaceOptions::from_env_for_test(test_home(directory.path())).unwrap();
    options.public_url = Some("https://space.example.com".to_owned());
    options.proxy = ProxyConfig::standalone_for_test();
    options.workers = WorkerPlan::LocalOnly;
    options.database_plan = Some(DatabasePlan::Sqlite);
    options.delegated = None;
    let running = neha_space::server::start_with_options_for_test(options, 0)
        .await
        .unwrap();
    (directory, running)
}

/// A Page Member A owns through Member B's shared Bot, shared with the Space
/// and carrying an active public link, plus every socket and token the cases
/// below use.
struct SharedBotPageFixture {
    _directory: tempfile::TempDir,
    running: Running,
    owner_id: Id,
    owner_token: String,
    owner_socket: Socket,
    member_a_id: Id,
    member_a_token: String,
    member_a_socket: Socket,
    member_b_socket: Socket,
    bot: Id,
    page: Id,
    token_hash: String,
}

async fn shared_bot_page_fixture() -> SharedBotPageFixture {
    let (directory, running) = running_with_public_pages().await;
    let capabilities = &[
        neha::surface::PAGE_CAPABILITY,
        neha::surface::MESSAGE_FILES_CAPABILITY,
    ];
    let owner_session = join(&running, "", "Ada", "correct horse battery").await;
    let owner_token = owner_session["token"].as_str().unwrap().to_owned();
    let owner_socket = open_socket_with(&running, &owner_token, capabilities).await;
    let owner_id = neha_space::test_support::server::authenticated(&running, &owner_token)
        .await
        .account
        .id;
    let (member_a_id, member_a_token) = add_joined_member(&running, "Member A").await;
    let mut member_a_socket = open_socket_with(&running, &member_a_token, capabilities).await;
    let (_member_b_id, member_b_token) = add_joined_member(&running, "Member B").await;
    let mut member_b_socket = open_socket_with(&running, &member_b_token, capabilities).await;

    let (bot, _chat, _computer) = create_bot(&mut member_b_socket).await;
    command(
        &mut member_b_socket,
        Id::new(),
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::Everyone,
        }),
    )
    .await;
    let opened = command(
        &mut member_a_socket,
        Id::new(),
        CommandCall::ChatOpen { bot },
    )
    .await;
    let page_chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();
    let run = running
        .record_active_run_for_test(bot, page_chat, member_a_id)
        .await;
    let bot_token = running.issue_bot_token_for_test(neha_space::state::BotToken {
        subagent: None,
        bot,
        chat: page_chat,
        run,
        acting: member_a_id,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
    });
    let response = http_client()
        .post(format!("{}/api/bot/pages", running.url()))
        .query(&[
            ("command", Id::new().to_string()),
            ("title", "Shared report".to_owned()),
        ])
        .bearer_auth(&bot_token)
        .body("<h1>Shared report</h1>")
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, reqwest::StatusCode::OK, "{body}");
    let saved: Value = serde_json::from_str(&body).unwrap();
    let page: Id = serde_json::from_value(saved["page"].clone()).unwrap();
    command(
        &mut member_a_socket,
        Id::new(),
        CommandCall::RunStop { run },
    )
    .await;
    command(
        &mut member_a_socket,
        Id::new(),
        CommandCall::PageSharing {
            page,
            access: PageAccess::Space,
        },
    )
    .await;
    command(
        &mut member_a_socket,
        Id::new(),
        CommandCall::PagePublicLinkEnable { page },
    )
    .await;
    let shown = command(
        &mut member_a_socket,
        Id::new(),
        CommandCall::PageShow { page },
    )
    .await;
    let url = shown["public_link"]["url"].as_str().unwrap();
    let token = url.rsplit('/').next().unwrap();
    let raw = URL_SAFE_NO_PAD.decode(token).unwrap();
    let token_hash = neha_space::blobs::digest(&raw);
    assert!(
        running
            .test_fields()
            .blobs
            .get_public_page(&token_hash)
            .await
            .unwrap()
            .is_some(),
        "the public snapshot exists before the leave"
    );
    assert!(
        running
            .test_fields()
            .store
            .reader()
            .page_public_link(page)
            .await
            .unwrap()
            .is_some(),
        "the public-link row exists before the leave"
    );
    SharedBotPageFixture {
        _directory: directory,
        running,
        owner_id,
        owner_token,
        owner_socket,
        member_a_id,
        member_a_token,
        member_a_socket,
        member_b_socket,
        bot,
        page,
        token_hash,
    }
}

/// Asserts that one Page has no public-link row, sealed token, or snapshot.
async fn assert_public_link_assets_gone(running: &Running, page: Id, token_hash: &str) {
    let fields = running.test_fields();
    assert!(
        fields
            .blobs
            .get_public_page(token_hash)
            .await
            .unwrap()
            .is_none(),
        "the Page's public snapshot is gone"
    );
    assert!(
        fields
            .named_secret_for_test(&format!("page-public-link:{page}"))
            .await
            .unwrap()
            .is_none(),
        "the Page's sealed token is gone"
    );
    assert!(
        fields
            .store
            .reader()
            .page_public_link(page)
            .await
            .unwrap()
            .is_none(),
        "the Page has no public-link record"
    );
    assert!(
        fields
            .store
            .reader()
            .page_public_links()
            .await
            .unwrap()
            .is_empty(),
        "no Page public-link record remains"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_departing_members_shared_page_loses_its_public_link_before_transfer() {
    let (_directory, running) = running_with_public_pages().await;
    let capabilities = &[
        neha::surface::PAGE_CAPABILITY,
        neha::surface::MESSAGE_FILES_CAPABILITY,
    ];
    let owner_session = join(&running, "", "Ada", "correct horse battery").await;
    let owner_token = owner_session["token"].as_str().unwrap().to_owned();
    let mut owner_socket = open_socket_with(&running, &owner_token, capabilities).await;
    let (member_id, member_token) = add_joined_member(&running, "Member").await;
    let mut member_socket = open_socket_with(&running, &member_token, capabilities).await;
    let owner_id = neha_space::test_support::server::authenticated(&running, &owner_token)
        .await
        .account
        .id;

    let (bot, chat, _computer) = create_bot(&mut member_socket).await;
    let run = running
        .record_active_run_for_test(bot, chat, member_id)
        .await;
    let bot_token = running.issue_bot_token_for_test(neha_space::state::BotToken {
        subagent: None,
        bot,
        chat,
        run,
        acting: member_id,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
    });
    let response = http_client()
        .post(format!("{}/api/bot/pages", running.url()))
        .query(&[
            ("command", Id::new().to_string()),
            ("title", "Shared report".to_owned()),
        ])
        .bearer_auth(&bot_token)
        .body("<h1>Shared report</h1>")
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, reqwest::StatusCode::OK, "{body}");
    let saved: Value = serde_json::from_str(&body).unwrap();
    let page: Id = serde_json::from_value(saved["page"].clone()).unwrap();
    command(&mut member_socket, Id::new(), CommandCall::RunStop { run }).await;
    command(
        &mut member_socket,
        Id::new(),
        CommandCall::PageSharing {
            page,
            access: PageAccess::Space,
        },
    )
    .await;
    command(
        &mut member_socket,
        Id::new(),
        CommandCall::PagePublicLinkEnable { page },
    )
    .await;
    let shown = command(
        &mut member_socket,
        Id::new(),
        CommandCall::PageShow { page },
    )
    .await;
    let token = shown["public_link"]["url"]
        .as_str()
        .unwrap()
        .rsplit('/')
        .next()
        .unwrap();
    let raw = URL_SAFE_NO_PAD.decode(token).unwrap();
    let hash = neha_space::blobs::digest(&raw);
    assert!(
        running
            .test_fields()
            .blobs
            .get_public_page(&hash)
            .await
            .unwrap()
            .is_some()
    );

    let member = neha_space::test_support::server::authenticated(&running, &member_token)
        .await
        .account;
    neha_space::test_support::server::remove_account(&running, &member, 1)
        .await
        .unwrap();

    assert!(
        running
            .test_fields()
            .blobs
            .get_public_page(&hash)
            .await
            .unwrap()
            .is_none(),
        "the transferred Page's public snapshot is gone"
    );
    assert!(
        running
            .test_fields()
            .named_secret_for_test(&format!("page-public-link:{page}"))
            .await
            .unwrap()
            .is_none(),
        "the transferred Page's sealed token is gone"
    );
    assert!(
        running
            .test_fields()
            .store
            .reader()
            .page_public_link(page)
            .await
            .unwrap()
            .is_none(),
        "the transferred Page has no public-link record"
    );
    let owner_view = command(&mut owner_socket, Id::new(), CommandCall::PageShow { page }).await;
    assert_eq!(owner_view["owner"], json!(owner_id));
    assert_eq!(owner_view["read_only"], json!(true));
    assert!(owner_view.get("public_link").is_none());
    let content = http_client()
        .get(format!("{}/api/pages/{page}/content", running.url()))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(content.status(), reqwest::StatusCode::OK);

    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let revoked = events
        .iter()
        .find(|event| {
            event.kind == EventKind::PagePublicLinkRevoked && event.data["page"] == json!(page)
        })
        .expect("the public link was revoked");
    let transferred = events
        .iter()
        .find(|event| event.kind == EventKind::PageTransferred && event.data["page"] == json!(page))
        .expect("the Page was transferred");
    assert_eq!(revoked.command, transferred.command);
    assert!(revoked.seq < transferred.seq);
    let revoked: PagePublicLinkRevoked = serde_json::from_value(revoked.data.clone()).unwrap();
    let transferred: PageTransferred = serde_json::from_value(transferred.data.clone()).unwrap();
    assert_eq!(revoked.token_hash, hash);
    assert_eq!(transferred.from, member_id);
    assert_eq!(transferred.to, owner_id);

    member_socket.close(None).await.unwrap();
    owner_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_departing_members_archived_read_only_page_revokes_its_public_link() {
    let SharedBotPageFixture {
        _directory,
        running,
        owner_id,
        owner_token,
        mut owner_socket,
        member_a_id,
        member_a_token,
        mut member_a_socket,
        mut member_b_socket,
        bot,
        page,
        token_hash,
        ..
    } = shared_bot_page_fixture().await;

    // Member B deletes the shared Bot that authored Member A's Page. The Page
    // stays with Member A as a read-only archive and keeps its public link.
    command(
        &mut member_b_socket,
        Id::new(),
        CommandCall::BotDelete { bot },
    )
    .await;
    let archived = command(
        &mut member_a_socket,
        Id::new(),
        CommandCall::PageShow { page },
    )
    .await;
    assert_eq!(archived["read_only"], json!(true));
    assert!(
        archived["public_link"]["url"].is_string(),
        "the archived Page keeps its public link until its owner leaves: {archived}"
    );
    assert!(
        running
            .test_fields()
            .blobs
            .get_public_page(&token_hash)
            .await
            .unwrap()
            .is_some(),
        "the archived Page's public snapshot is still served"
    );
    assert!(
        running
            .test_fields()
            .store
            .reader()
            .page_public_link(page)
            .await
            .unwrap()
            .is_some(),
        "the archived Page still has its public-link row"
    );

    let member_a = neha_space::test_support::server::authenticated(&running, &member_a_token)
        .await
        .account;
    neha_space::test_support::server::remove_account(&running, &member_a, 1)
        .await
        .unwrap();

    assert_public_link_assets_gone(&running, page, &token_hash).await;
    let owner_view = command(&mut owner_socket, Id::new(), CommandCall::PageShow { page }).await;
    assert_eq!(owner_view["owner"], json!(owner_id));
    assert_eq!(owner_view["read_only"], json!(true));
    assert!(
        owner_view.get("public_link").is_none(),
        "the transferred archive exposes no public link: {owner_view}"
    );
    let content = http_client()
        .get(format!("{}/api/pages/{page}/content", running.url()))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(content.status(), reqwest::StatusCode::OK);
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let revoked = events
        .iter()
        .find(|event| {
            event.kind == EventKind::PagePublicLinkRevoked && event.data["page"] == json!(page)
        })
        .expect("the archived Page's public link was revoked");
    let removed = events
        .iter()
        .find(|event| {
            event.kind == EventKind::UserRemoved && event.data["user"] == json!(member_a_id)
        })
        .expect("the Member was removed");
    assert!(
        revoked.seq < removed.seq,
        "the public link closes before the final UserRemoved event"
    );
    let revoked: PagePublicLinkRevoked = serde_json::from_value(revoked.data.clone()).unwrap();
    assert_eq!(revoked.token_hash, token_hash);
    assert!(
        !events.iter().any(|event| {
            event.kind == EventKind::PageTransferred && event.data["page"] == json!(page)
        }),
        "a read-only archive is not transferred again"
    );

    member_a_socket.close(None).await.unwrap();
    member_b_socket.close(None).await.unwrap();
    owner_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_that_turns_private_during_leave_still_revokes_its_public_link() {
    let SharedBotPageFixture {
        _directory,
        running,
        mut owner_socket,
        member_a_id,
        member_a_token,
        mut member_a_socket,
        mut member_b_socket,
        page,
        token_hash,
        ..
    } = shared_bot_page_fixture().await;
    let member_a = neha_space::test_support::server::authenticated(&running, &member_a_token)
        .await
        .account;
    let (started, release) = neha_space::test_support::server::pause_page_transfer(member_a_id);
    let running = std::sync::Arc::new(running);
    let leaving_running = std::sync::Arc::clone(&running);
    let leaving = tokio::spawn(async move {
        neha_space::test_support::server::remove_account(&leaving_running, &member_a, 1).await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .expect("the departure reached the Page transfer pause");

    // Member A turns the Page private after the initial private-Page snapshot
    // and before the leave takes the library lock.
    command(
        &mut member_a_socket,
        Id::new(),
        CommandCall::PageSharing {
            page,
            access: PageAccess::OwnerOnly,
        },
    )
    .await;
    release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(10), leaving)
        .await
        .expect("the departure finished")
        .unwrap()
        .unwrap();

    let running = std::sync::Arc::try_unwrap(running)
        .ok()
        .expect("the departure holds no server handle");
    assert_public_link_assets_gone(&running, page, &token_hash).await;
    assert!(
        running
            .test_fields()
            .store
            .reader()
            .page_by_id(page)
            .await
            .unwrap()
            .is_none(),
        "a Page made private before the lock is removed with its owner"
    );
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let revoked = events
        .iter()
        .find(|event| {
            event.kind == EventKind::PagePublicLinkRevoked && event.data["page"] == json!(page)
        })
        .expect("the race Page's public link was revoked");
    let removed = events
        .iter()
        .find(|event| {
            event.kind == EventKind::UserRemoved && event.data["user"] == json!(member_a_id)
        })
        .expect("the Member was removed");
    assert!(
        revoked.seq < removed.seq,
        "the public link closes before the final UserRemoved event"
    );
    assert!(
        !events.iter().any(|event| {
            event.kind == EventKind::PageTransferred && event.data["page"] == json!(page)
        }),
        "a private Page is never transferred"
    );
    let refused = try_command(&mut owner_socket, Id::new(), CommandCall::PageShow { page })
        .await
        .unwrap_err();
    assert_eq!(refused.0, ErrorCode::NotFound);

    member_a_socket.close(None).await.unwrap();
    member_b_socket.close(None).await.unwrap();
    owner_socket.close(None).await.unwrap();
    running.shutdown().await;
}
