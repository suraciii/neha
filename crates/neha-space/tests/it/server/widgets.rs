//! Inline widget sandbox CSP, asset serving, content auth, and Page promotion tests.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn widget_sandbox_serves_strict_zero_network_csp_and_allowlisted_assets() {
    let (_dir, running, _invite) = running().await;
    let client = http_client().clone();

    let sandbox = client
        .get(format!("{}/api/widgets/sandbox", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(sandbox.status(), reqwest::StatusCode::OK);
    let csp = sandbox
        .headers()
        .get("content-security-policy")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(csp.contains("default-src 'none'"), "{csp}");
    assert!(csp.contains("connect-src 'none'"), "{csp}");
    assert!(csp.contains("frame-src 'none'"), "{csp}");
    assert!(csp.contains("frame-ancestors 'self'"), "{csp}");
    assert!(
        !csp.contains("https:"),
        "widget sandbox must not permit https: {csp}"
    );
    assert_eq!(
        sandbox.headers().get("x-frame-options").unwrap(),
        "SAMEORIGIN"
    );
    let body = sandbox.text().await.unwrap();
    assert!(
        body.contains("window.neha") || body.contains(r#"Object.defineProperty(window, "neha""#)
    );
    assert!(body.contains("proposeMessage"));
    assert!(body.contains("interceptAnchor"));
    assert!(body.contains("event.isTrusted !== true"));
    assert!(body.contains("navigator.userActivation"));

    let base_css = client
        .get(format!("{}/api/widgets/assets/base.css", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(base_css.status(), reqwest::StatusCode::OK);
    let base_css = base_css.text().await.unwrap();
    assert!(base_css.contains("a[href]"));
    assert!(
        base_css.contains("--ground: #ffffff;"),
        "base CSS keeps the paper tokens"
    );

    let shim_js = client
        .get(format!("{}/api/widgets/assets/shim.js", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(shim_js.status(), reqwest::StatusCode::OK);
    let shim_js = shim_js.text().await.unwrap();
    assert!(shim_js.contains("safeDownloadMeta"));
    assert!(shim_js.contains("page-open-link"));
    assert!(shim_js.contains("event.isTrusted !== true"));

    let missing = client
        .get(format!("{}/api/widgets/assets/evil.js", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), reqwest::StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn widget_promote_forbids_readonly_group_members_and_archived_groups_and_handles_cjk_titles()
{
    let (_dir, running, _invite) = running().await;
    let owner_token = sign_in(&running, "Ada").await;
    let owner_id = test_support::authenticated(&running, &owner_token)
        .await
        .account
        .id;
    let mut owner_socket = open_socket(&running, &owner_token).await;
    let (bot, _chat, _computer) = create_bot(&mut owner_socket).await;

    let (reader_id, reader_token) = add_joined_member(&running, "Reader").await;

    // Create a Group with owner (Owner), bot, and reader (Read-only).
    let created_group = command(
        &mut owner_socket,
        Id::new(),
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            name: "Design Reviews".to_owned(),
            description: None,
            users: Vec::new(),
            bots: vec![bot],
            public: false,
        }),
    )
    .await;
    let group_id: Id = serde_json::from_value(created_group["group"].clone()).unwrap();
    let _ = command(
        &mut owner_socket,
        Id::new(),
        CommandCall::GroupGrantSet {
            group: group_id,
            principal: neha::record::GroupPrincipal::User { id: reader_id },
            role: neha::record::GroupRole::Read,
        },
    )
    .await;

    // Seed a widget Card with a 100-character CJK title (300 UTF-8 bytes > 200-byte Page limit).
    let raw_html = "<div>Group widget</div>";
    let sha256 = running
        .test_fields()
        .blobs
        .put_slice(raw_html.as_bytes())
        .await
        .unwrap();
    let file_id = Id::new();
    let message_id = Id::new();
    let long_cjk_title = "报".repeat(100);
    let drafts = vec![
        neha_record::conversation::drafts::file_added(
            neha::record::Author::Bot(bot),
            Some(owner_id),
            &neha::record::FileAdded {
                file: file_id,
                chat: group_id,
                name: "group-widget.html".to_owned(),
                media_type: neha::record::WIDGET_MIME_TYPE.to_owned(),
                size: raw_html.len() as u64,
                sha256,
            },
        ),
        neha_record::conversation::drafts::MessageDraft::bot_card(
            bot,
            owner_id,
            group_id,
            message_id,
            String::new(),
            None,
            neha::record::CardData {
                kind: neha::record::WIDGET_CARD_KIND.to_owned(),
                file: Some(file_id),
                input: Some(json!({ "title": long_cjk_title, "theme": "app" })),
                result: None,
                csp: None,
                server: None,
                permissions: None,
                question: None,
            },
        )
        .into_draft(),
    ];
    running
        .append_for_test(neha_record_sql::store::AppendRequest::new(
            Id::new(),
            "it-seed-group-widget",
            drafts,
        ))
        .await
        .unwrap();

    let client = http_client().clone();

    // Read-only Group member can view the widget HTML, but cannot promote it to a shared Page.
    let reader_content = client
        .get(format!("{}/api/widgets/{file_id}/content", running.url()))
        .bearer_auth(&reader_token)
        .send()
        .await
        .unwrap();
    assert_eq!(reader_content.status(), reqwest::StatusCode::OK);

    let reader_promote = client
        .post(format!(
            "{}/api/widgets/{message_id}/promote",
            running.url()
        ))
        .bearer_auth(&reader_token)
        .send()
        .await
        .unwrap();
    assert_eq!(reader_promote.status(), reqwest::StatusCode::FORBIDDEN);

    // Owner promotes the 100-char CJK title cleanly (truncated <= 200 UTF-8 bytes).
    let owner_promote = client
        .post(format!(
            "{}/api/widgets/{message_id}/promote",
            running.url()
        ))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(owner_promote.status(), reqwest::StatusCode::OK);
    let promoted: neha::record::PromoteWidgetResult = owner_promote.json().await.unwrap();
    assert!(promoted.title.len() <= neha::record::MAX_PAGE_TITLE_BYTES);

    // Archiving the Group blocks further promotions with 409 Conflict.
    let _ = command(
        &mut owner_socket,
        Id::new(),
        CommandCall::GroupArchive {
            group: group_id,
            archived: true,
        },
    )
    .await;
    let archived_promote = client
        .post(format!(
            "{}/api/widgets/{message_id}/promote",
            running.url()
        ))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(archived_promote.status(), reqwest::StatusCode::CONFLICT);
}

#[tokio::test(flavor = "multi_thread")]
async fn widget_content_and_promote_enforce_container_auth_and_produce_standalone_page() {
    let (_dir, running, _invite) = running().await;
    let owner_token = sign_in(&running, "Ada").await;
    let owner_id = test_support::authenticated(&running, &owner_token)
        .await
        .account
        .id;
    let mut owner_socket = open_socket(&running, &owner_token).await;
    let (bot, chat, _computer) = create_bot(&mut owner_socket).await;

    // Seed a second user who cannot read the owner's private chat.
    let (_outsider_id, outsider_token) = add_joined_member(&running, "Grace").await;

    let raw_html = "<div id='calc'>42</div><script>window.neha.resize(280);</script>";
    let sha256 = running
        .test_fields()
        .blobs
        .put_slice(raw_html.as_bytes())
        .await
        .unwrap();
    let file_id = Id::new();
    let message_id = Id::new();
    let card = neha::record::CardData {
        kind: neha::record::WIDGET_CARD_KIND.to_owned(),
        file: Some(file_id),
        input: Some(json!({
            "title": "ROI Calculator",
            "description": "Quick interactive calculator",
            "height": 280,
            "theme": "app"
        })),
        result: None,
        csp: None,
        server: None,
        permissions: None,
        question: None,
    };
    let drafts = vec![
        neha_record::conversation::drafts::file_added(
            neha::record::Author::Bot(bot),
            Some(owner_id),
            &neha::record::FileAdded {
                file: file_id,
                chat,
                name: "roi-calculator.html".to_owned(),
                media_type: neha::record::WIDGET_MIME_TYPE.to_owned(),
                size: raw_html.len() as u64,
                sha256,
            },
        ),
        neha_record::conversation::drafts::MessageDraft::bot_card(
            bot,
            owner_id,
            chat,
            message_id,
            String::new(),
            None,
            card,
        )
        .into_draft(),
    ];
    running
        .append_for_test(neha_record_sql::store::AppendRequest::new(
            Id::new(),
            "it-seed-widget",
            drafts,
        ))
        .await
        .unwrap();

    let client = http_client().clone();

    // Owner reads raw widget content under locked-down headers.
    let content = client
        .get(format!("{}/api/widgets/{file_id}/content", running.url()))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(content.status(), reqwest::StatusCode::OK);
    assert_eq!(
        content
            .headers()
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap(),
        "default-src 'none'"
    );
    assert_eq!(
        content.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );
    assert_eq!(content.text().await.unwrap(), raw_html);

    // Outsider gets 404 for both content and promote.
    let outsider_content = client
        .get(format!("{}/api/widgets/{file_id}/content", running.url()))
        .bearer_auth(&outsider_token)
        .send()
        .await
        .unwrap();
    assert_eq!(outsider_content.status(), reqwest::StatusCode::NOT_FOUND);
    let outsider_promote = client
        .post(format!(
            "{}/api/widgets/{message_id}/promote",
            running.url()
        ))
        .bearer_auth(&outsider_token)
        .send()
        .await
        .unwrap();
    assert_eq!(outsider_promote.status(), reqwest::StatusCode::NOT_FOUND);

    // Owner promotes the widget to a self-contained standalone Page.
    let promote_resp = client
        .post(format!(
            "{}/api/widgets/{message_id}/promote",
            running.url()
        ))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(promote_resp.status(), reqwest::StatusCode::OK);
    let promoted: neha::record::PromoteWidgetResult = promote_resp.json().await.unwrap();
    assert_eq!(promoted.title, "ROI Calculator");
    assert_eq!(promoted.version, 1);
    assert_eq!(promoted.chat, chat);

    // Verify the promoted Page content is 100% standalone (includes base CSS + shim + widget HTML).
    let page_html = client
        .get(format!(
            "{}/api/pages/{}/content",
            running.url(),
            promoted.page
        ))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(page_html.status(), reqwest::StatusCode::OK);
    let page_body = page_html.text().await.unwrap();
    assert!(page_body.contains("--ground: #ffffff;"));
    assert!(page_body.contains("proposeMessage: function () {}"));
    assert!(page_body.contains("page-open-link"));
    assert!(page_body.contains(raw_html));

    // Original widget message remains immutable.
    let original = running
        .test_fields()
        .store
        .reader()
        .message_by_id(message_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        original.card.as_ref().map(|c| c.kind.as_str()),
        Some(neha::record::WIDGET_CARD_KIND)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn present_widget_stays_hidden_until_the_interactive_widgets_lab_is_enabled() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) =
        scripted_provider_recording(vec![text("first"), text("second")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let created = command(&mut socket, Id::new(), bot_create()).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    let offered_names_and_system = || {
        let requests = recorded.lock().unwrap();
        let req = requests.last().expect("recorded model request");
        let tools: Vec<String> = req["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_owned))
            .collect();
        let system = req["messages"][0]["content"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        (tools, system)
    };

    // Default state (`interactive_widgets` off): `present_widget` and its
    // `visual-page` prompt pointer are omitted.
    let first = send(&mut socket, chat, "build a compound interest calculator").await;
    assert_eq!(first["status"], "succeeded", "{first}");
    let (first_tools, first_system) = offered_names_and_system();
    assert!(
        !first_tools.iter().any(|tool| tool == "present_widget"),
        "disabled interactive_widgets must omit present_widget: {first_tools:?}"
    );
    assert!(
        !first_system.contains("present_widget") && !first_system.contains("visual-page"),
        "disabled interactive_widgets must omit prompt guidance"
    );

    // Opting into `interactive_widgets` exposes `present_widget` and its
    // prompt guidance on the next Run.
    recorded.lock().unwrap().clear();
    command(
        &mut socket,
        Id::new(),
        CommandCall::LabsSet(neha::surface::LabsSet {
            key: "interactive_widgets".to_owned(),
            enabled: Some(true),
        }),
    )
    .await;
    let second = send(
        &mut socket,
        chat,
        "build a compound interest calculator now",
    )
    .await;
    assert_eq!(second["status"], "succeeded", "{second}");
    let (second_tools, second_system) = offered_names_and_system();
    assert!(
        second_tools.iter().any(|tool| tool == "present_widget"),
        "enabled interactive_widgets must advertise present_widget: {second_tools:?}"
    );
    assert!(
        second_system.contains("present_widget") && second_system.contains("visual-page"),
        "enabled interactive_widgets must include visual-page guidance"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}
