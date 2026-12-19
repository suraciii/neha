use super::*;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::record::{PageAccess, PagePublicLinkRevoked, PageTransferred};
use neha_space::config::{DatabasePlan, WorkerPlan};
use neha_space::proxy::ProxyConfig;
use neha_space::server::SpaceOptions;

#[tokio::test(flavor = "multi_thread")]
async fn a_departing_members_shared_page_loses_its_public_link_before_transfer() {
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
