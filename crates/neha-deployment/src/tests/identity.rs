use super::*;
use neha::record::EventDraft;

#[tokio::test]
async fn a_successful_login_clears_the_accounts_failure_bucket() {
    let fixture = Fixture::start().await;
    let _root = fixture.set_up().await;
    for _ in 0..4 {
        let refused = fixture
            .post(
                "/api/host/login",
                DOMAIN,
                None,
                json!({"email": "owner@example.com", "password": "wrong password"}),
            )
            .await;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }
    let signed_in = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"email": "owner@example.com", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(signed_in.status(), StatusCode::OK);
    let next_failure = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"email": "owner@example.com", "password": "wrong password"}),
        )
        .await;
    assert_eq!(next_failure.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn self_test_mode_skips_email_codes_and_reports_reset_unavailable() {
    let fixture = Fixture::start().await;
    let config = fixture
        .get("/api/host/config", DOMAIN, None)
        .await
        .json::<Value>()
        .await
        .expect("config");
    assert_eq!(config["email_delivery"], json!(false));
    assert!(config.get("email_verification").is_none());
    assert!(config.get("origin").is_none());
    assert!(config.get("mode").is_none());

    let root_cookie = fixture.set_up().await;
    let created = fixture.create_invitation(&root_cookie, 2).await;
    let verified = fixture
        .post(
            "/api/host/invitations/verify",
            DOMAIN,
            None,
            json!({
                "token": invitation_token(&created),
                "email": "member@example.com",
            }),
        )
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(
        verified.json::<Value>().await.expect("verification"),
        json!({"verification_required": false})
    );

    let requested = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "owner@example.com"}),
        )
        .await;
    assert_eq!(requested.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        requested.json::<Value>().await.expect("the reset request"),
        json!({
            "code": "unavailable",
            "message": "email delivery is not configured",
        })
    );
    let reset = fixture
        .post(
            "/api/host/password/reset",
            DOMAIN,
            None,
            json!({
                "email": "owner@example.com",
                "code": "123456",
                "password": "a replacement password",
            }),
        )
        .await;
    assert_eq!(reset.status(), StatusCode::SERVICE_UNAVAILABLE);

    let redeemed = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": invitation_token(&created),
                "email": "member@example.com",
                "display_name": "Member",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(redeemed.status(), StatusCode::OK);
}

#[tokio::test]
async fn mail_gateway_errors_are_hidden_and_redirects_are_not_followed() {
    use std::sync::atomic::{AtomicU8, Ordering};

    use axum::response::IntoResponse as _;

    let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
    let response_mode = Arc::new(AtomicU8::new(0));
    let mail_calls = Arc::clone(&calls);
    let mail_response_mode = Arc::clone(&response_mode);
    let redirected_calls = Arc::clone(&calls);
    let router = Router::new()
        .route(
            "/mail",
            post(move |Json(body): Json<Value>| {
                let calls = Arc::clone(&mail_calls);
                let response_mode = Arc::clone(&mail_response_mode);
                async move {
                    calls.lock().unwrap().push(body);
                    match response_mode.load(Ordering::Relaxed) {
                        0 => StatusCode::NO_CONTENT.into_response(),
                        1 => (
                            StatusCode::FOUND,
                            [(axum::http::header::LOCATION, "/redirected")],
                        )
                            .into_response(),
                        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                    }
                }
            }),
        )
        .route(
            "/redirected",
            post(move || {
                let calls = Arc::clone(&redirected_calls);
                async move {
                    calls.lock().unwrap().push(json!({"redirected": true}));
                    StatusCode::NO_CONTENT
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a mail gateway listener");
    let address = listener.local_addr().expect("a mail gateway address");
    let task = tokio::spawn(axum::serve(listener, router).into_future());
    let fixture = Fixture::builder()
        .mailer(Mailer::http(
            format!("http://{address}/mail"),
            None,
            "no-reply@neha.test",
        ))
        .start()
        .await;
    let root_cookie = fixture.set_up().await;
    let created = fixture.create_invitation(&root_cookie, 2).await;

    let verification_request = fixture
        .post(
            "/api/host/email/verify/request",
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(verification_request.status(), StatusCode::OK);
    let verification_messages = wait_for_recorded(1, || calls.lock().unwrap().clone()).await;
    let verification_code = email_code_text(
        verification_messages[0]["text"]
            .as_str()
            .expect("the message"),
    );
    let verified = fixture
        .post(
            "/api/host/email/verify",
            DOMAIN,
            Some(&root_cookie),
            json!({"code": verification_code}),
        )
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(
        verified
            .json::<Value>()
            .await
            .expect("the verified Account")["email_verified"],
        json!(true)
    );

    // A redirect is terminal (one attempt); a 5xx is transient (one retry).
    for (response, expected_calls) in [(1_u8, 2_usize), (2, 4)] {
        response_mode.store(response, Ordering::Relaxed);
        let verified = fixture
            .post(
                "/api/host/invitations/verify",
                DOMAIN,
                None,
                json!({
                    "token": invitation_token(&created),
                    "email": "member@example.com",
                }),
            )
            .await;
        assert_eq!(verified.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            verified.json::<Value>().await.expect("the mail failure"),
            json!({
                "code": "invalid_argument",
                "message": "the email could not be sent",
            })
        );
        assert_eq!(
            wait_for_recorded(expected_calls, || calls.lock().unwrap().clone())
                .await
                .len(),
            expected_calls,
            "every attempt targets the gateway, never the redirect target"
        );
    }
    assert!(
        calls
            .lock()
            .unwrap()
            .iter()
            .all(|body| body.get("redirected").is_none()),
        "the redirect target must never receive the message"
    );
    response_mode.store(0, Ordering::Relaxed);
    for email in ["owner@example.com", "unknown@example.com"] {
        let requested = fixture
            .post(
                "/api/host/password/request",
                DOMAIN,
                None,
                json!({"email": email}),
            )
            .await;
        assert_eq!(requested.status(), StatusCode::OK);
        assert_eq!(
            requested.json::<Value>().await.expect("the reset request"),
            json!({"sent": true})
        );
    }
    assert_eq!(
        wait_for_recorded(5, || calls.lock().unwrap().clone())
            .await
            .len(),
        5,
        "the account verification, both invitation attempts, and the reset message"
    );
    task.abort();
}

#[tokio::test]
async fn mail_delivery_records_the_gateway_headers_and_the_rendered_parts() {
    let mail = MailServer::start().await;
    let fixture = Fixture::builder()
        .mailer(Mailer::http(
            mail.url(),
            Some("mail-token".to_owned()),
            "Neha <no-reply@neha.test>",
        ))
        .start()
        .await;
    let root_cookie = fixture.set_up().await;
    let requested = fixture
        .post(
            "/api/host/email/verify/request",
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(requested.status(), StatusCode::OK);

    let messages = wait_for_messages(&mail, 1).await;
    assert_eq!(messages.len(), 1);
    let message = &messages[0];
    let user_agent = message.user_agent.as_deref().expect("a User-Agent header");
    assert!(
        user_agent.starts_with("neha/"),
        "the gateway must see the client identity, not a bare reqwest default: {user_agent}"
    );
    assert_eq!(message.authorization.as_deref(), Some("Bearer mail-token"));
    assert_eq!(message.body["from"], json!("Neha <no-reply@neha.test>"));
    assert_eq!(message.body["to"], json!("owner@example.com"));
    assert_eq!(
        message.body["subject"],
        json!("Your Neha email verification code")
    );
    let text = message.body["text"].as_str().expect("the message text");
    assert!(!text.is_empty());
    let html = message.body["html"].as_str().expect("the message HTML");
    assert!(html.starts_with("<!doctype html>"));
    assert!(
        html.contains(&email_code_text(text)),
        "the HTML part carries the same code as the text part"
    );
}

#[tokio::test]
async fn mail_delivery_retries_one_transient_gateway_failure() {
    let mail = MailServer::start_with(vec![
        StatusCode::INTERNAL_SERVER_ERROR,
        StatusCode::NO_CONTENT,
    ])
    .await;
    let fixture = Fixture::builder()
        .mailer(Mailer::http(mail.url(), None, "no-reply@neha.test"))
        .start()
        .await;
    let root_cookie = fixture.set_up().await;
    let created = fixture.create_invitation(&root_cookie, 2).await;
    let verified = fixture
        .post(
            "/api/host/invitations/verify",
            DOMAIN,
            None,
            json!({
                "token": invitation_token(&created),
                "email": "member@example.com",
            }),
        )
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(
        verified.json::<Value>().await.expect("the verification"),
        json!({"verification_required": true})
    );

    let messages = wait_for_messages(&mail, 2).await;
    assert_eq!(messages.len(), 2, "one retry after the 5xx answer");
    assert_eq!(messages[0].body["to"], json!("member@example.com"));
    assert_eq!(messages[1].body["to"], json!("member@example.com"));
}

#[tokio::test]
async fn mail_delivery_does_not_retry_a_permanent_gateway_failure() {
    let mail = MailServer::start_with(vec![StatusCode::FORBIDDEN]).await;
    let fixture = Fixture::builder()
        .mailer(Mailer::http(mail.url(), None, "no-reply@neha.test"))
        .start()
        .await;
    let root_cookie = fixture.set_up().await;
    let created = fixture.create_invitation(&root_cookie, 2).await;
    let verified = fixture
        .post(
            "/api/host/invitations/verify",
            DOMAIN,
            None,
            json!({
                "token": invitation_token(&created),
                "email": "member@example.com",
            }),
        )
        .await;
    assert_eq!(verified.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        verified.json::<Value>().await.expect("the mail failure"),
        json!({
            "code": "invalid_argument",
            "message": "the email could not be sent",
        })
    );
    assert_eq!(
        mail.messages().len(),
        1,
        "a 4xx answer is terminal and must not be retried"
    );
}

#[tokio::test]
async fn password_reset_is_uniform_and_revokes_root_and_space_sessions() {
    let mail = MailServer::start().await;
    let fixture = Fixture::builder()
        .mailer(Mailer::http(mail.url(), None, "no-reply@neha.test"))
        .start()
        .await;
    let root_cookie = fixture.set_up().await;
    let (space_host, space_cookie) = fixture.open_space(&root_cookie, "Owner Work").await;
    let quiet_space = fixture
        .create_space(&root_cookie, "No Credential Work")
        .await;
    let quiet_space_id: Id = quiet_space["id"].as_str().unwrap().parse().unwrap();
    let quiet_runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&quiet_space_id)
        .cloned()
        .expect("the open Space");
    let quiet_server = Arc::clone(&quiet_runtime.server);
    let quiet_run = {
        let owner = quiet_server
            .identity
            .owner_account()
            .await
            .expect("the Owner identity")
            .expect("the local Owner");
        let computer = Id::new();
        neha_space::commands::test_support::commit_append_for_test(
            &quiet_server.store,
            owner.id,
            Id::new(),
            "reset-computer".to_owned(),
            vec![EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner.id),
                json!({
                    "computer": computer,
                    "owner": owner.id,
                    "kind": "local",
                    "workspace": "/tmp/reset",
                    "name": "Laptop",
                    "sharing": "shared",
                    "space": false,
                }),
            )],
            None,
            None,
        )
        .await
        .expect("the Computer");
        let created = execute_test_command(
            &quiet_server,
            &owner,
            CommandCall::BotCreate(neha::surface::BotCreate {
                description: None,
                name: "Reset".to_owned(),
                computer: Some(neha::surface::BotComputer::Id(computer)),
                thinking: None,
                model: None,
                picture: None,
                instructions: None,
            }),
        )
        .await
        .expect("the Bot");
        let bot: Id = created["bot"]["id"].as_str().unwrap().parse().unwrap();
        let chat: Id = created["chat"]["id"].as_str().unwrap().parse().unwrap();
        let run = Id::new();
        neha_space::commands::test_support::commit_append_for_test(
            &quiet_server.store,
            owner.id,
            Id::new(),
            "reset-queued-run".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                        "settles_command": false,
                    }),
                )
                .acting(owner.id),
            ],
            None,
            None,
        )
        .await
        .expect("the queued Run");
        run
    };

    let existing = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "owner@example.com"}),
        )
        .await;
    let unknown = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "unknown@example.com"}),
        )
        .await;
    assert_eq!(existing.status(), StatusCode::OK);
    assert_eq!(unknown.status(), existing.status());
    assert_eq!(
        existing
            .json::<Value>()
            .await
            .expect("the existing Account"),
        json!({"sent": true})
    );
    assert_eq!(
        unknown.json::<Value>().await.expect("the unknown Account"),
        json!({"sent": true})
    );
    assert!(
        mail.messages().is_empty(),
        "an unverified Account receives no reset mail"
    );
    let unverified_reset = fixture
        .post(
            "/api/host/password/reset",
            DOMAIN,
            None,
            json!({
                "email": "owner@example.com",
                "code": "123456",
                "password": "a replacement password",
            }),
        )
        .await;
    assert_eq!(unverified_reset.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        unverified_reset
            .json::<Value>()
            .await
            .expect("the unverified reset"),
        json!({
            "code": "invalid_email_code",
            "message": "the email code is not valid or has expired",
        })
    );
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&root_cookie))
            .await
            .status(),
        StatusCode::OK
    );

    let anonymous = fixture
        .post("/api/host/email/verify/request", DOMAIN, None, json!({}))
        .await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    let cross_site = fixture
        .client
        .post(format!("{}/api/host/email/verify/request", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, "https://evil.test")
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({}))
        .send()
        .await
        .expect("a response");
    assert_eq!(cross_site.status(), StatusCode::FORBIDDEN);

    let verification_request = fixture
        .post(
            "/api/host/email/verify/request",
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(verification_request.status(), StatusCode::OK);
    assert_eq!(
        verification_request
            .json::<Value>()
            .await
            .expect("the verification request"),
        json!({"sent": true})
    );
    let messages = wait_for_messages(&mail, 1).await;
    let verification_code = email_code(&messages[0]);
    let verified = fixture
        .post(
            "/api/host/email/verify",
            DOMAIN,
            Some(&root_cookie),
            json!({"code": verification_code}),
        )
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(
        verified
            .json::<Value>()
            .await
            .expect("the verified Account")["email_verified"],
        json!(true)
    );

    let existing = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "owner@example.com"}),
        )
        .await;
    let unknown = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "unknown@example.com"}),
        )
        .await;
    assert_eq!(existing.status(), StatusCode::OK);
    assert_eq!(unknown.status(), existing.status());
    let messages = wait_for_messages(&mail, 2).await;
    assert_eq!(
        messages.len(),
        2,
        "only a verified Account receives reset mail"
    );
    assert_eq!(messages[0].body["to"], json!("owner@example.com"));
    assert!(messages[0].authorization.is_none());
    assert_eq!(messages[1].body["to"], json!("owner@example.com"));
    let code = email_code(&messages[1]);

    let refused = fixture
        .post(
            "/api/host/password/reset",
            DOMAIN,
            None,
            json!({
                "email": "owner@example.com",
                "code": "wrong",
                "password": "a replacement password",
            }),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);

    let reset = fixture
        .post(
            "/api/host/password/reset",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "email": "OWNER@example.com",
                "code": code,
                "password": "a replacement password",
            }),
        )
        .await;
    assert_eq!(reset.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        quiet_server
            .store
            .reader()
            .run_by_id(quiet_run)
            .await
            .unwrap()
            .expect("quiet run exists in projection")
            .status,
        neha_record::state::RunStatus::Cancelled,
        "password reset stops work even without a derived Space credential"
    );
    assert!(
        reset
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .any(|value| value.to_str().unwrap_or("").contains("Max-Age=0"))
    );
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&root_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let old_login = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"email": "owner@example.com", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(old_login.status(), StatusCode::UNAUTHORIZED);
    let new_login = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"email": "owner@example.com", "password": "a replacement password"}),
        )
        .await;
    assert_eq!(new_login.status(), StatusCode::OK);

    let replay = fixture
        .post(
            "/api/host/password/reset",
            DOMAIN,
            None,
            json!({
                "email": "owner@example.com",
                "code": code,
                "password": "another replacement password",
            }),
        )
        .await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn email_code_requests_share_the_per_address_budget() {
    let mail = MailServer::start().await;
    let fixture = Fixture::builder()
        .mailer(Mailer::http(mail.url(), None, "no-reply@neha.test"))
        .start()
        .await;
    let root_cookie = fixture.set_up().await;
    let created = fixture.create_invitation(&root_cookie, 2).await;
    let token = invitation_token(&created);

    let invitation = fixture
        .post(
            "/api/host/invitations/verify",
            DOMAIN,
            None,
            json!({"token": token, "email": "owner@example.com"}),
        )
        .await;
    assert_eq!(invitation.status(), StatusCode::OK);
    let reset = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "owner@example.com"}),
        )
        .await;
    assert_eq!(reset.status(), StatusCode::OK);
    let verification = fixture
        .post(
            "/api/host/email/verify/request",
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(verification.status(), StatusCode::OK);

    let different = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "different@example.com"}),
        )
        .await;
    assert_eq!(different.status(), StatusCode::OK);
    let fourth = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "owner@example.com"}),
        )
        .await;
    assert_eq!(fourth.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        fourth.json::<Value>().await.expect("the rate limit"),
        json!({
            "code": "rate_limited",
            "message": "too many requests",
        })
    );
}

#[tokio::test]
async fn a_deployment_signs_in_makes_spaces_and_keeps_them_apart() {
    let fixture = Fixture::start().await;

    let config = fixture
        .get("/api/host/config", DOMAIN, None)
        .await
        .json::<serde_json::Value>()
        .await
        .expect("config");
    assert_eq!(config["initialized"], json!(false));

    let setup = fixture
        .post(
            "/api/host/setup",
            DOMAIN,
            None,
            json!({
                "token": fixture.token(),
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), StatusCode::OK);
    let root_cookie = session_cookie(&setup, "__Host-neha_host");

    let cross_site = fixture
        .client
        .post(format!("{}/api/host/spaces", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, "https://evil.test")
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({"name": "Cross"}))
        .send()
        .await
        .expect("a response");
    assert_eq!(cross_site.status(), StatusCode::FORBIDDEN);

    let created = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&root_cookie),
            json!({"name": "Work"}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = created.json::<serde_json::Value>().await.expect("a Space");
    let address = created["space"]["address"].as_str().expect("an address");
    let space_id = created["space"]["id"].as_str().expect("a Space id");
    assert_eq!(created["space"]["name"], json!("Work"));

    let entered = fixture
        .post(
            &format!(
                "/api/host/spaces/{}/enter",
                created["space"]["id"].as_str().unwrap()
            ),
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(entered.status(), StatusCode::OK);
    let entered = entered
        .json::<serde_json::Value>()
        .await
        .expect("a handoff");
    let handoff = reqwest::Url::parse(entered["url"].as_str().expect("a URL")).expect("a URL");
    let code = handoff
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("a code");
    let space_host = format!("{address}.{DOMAIN}");
    let login_url = format!("{ORIGIN}/login?space={space_id}");

    for path in ["/", "/chats/one"] {
        let page = fixture.get(path, &space_host, None).await;
        assert_eq!(page.status(), StatusCode::FOUND);
        assert_eq!(
            page.headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok()),
            Some(login_url.as_str())
        );
    }

    let asset = fixture.get("/assets/app.js", &space_host, None).await;
    assert_eq!(asset.status(), StatusCode::OK);
    assert_eq!(
        asset.text().await.expect("the client asset"),
        "console.log('neha')"
    );

    let direct = fixture
        .client
        .get(format!("{}/__auth?code={code}", fixture.base))
        .header(reqwest::header::HOST, &space_host)
        .send()
        .await
        .expect("a response");
    assert!(direct.status().is_redirection());
    assert_eq!(
        direct
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/?auth=failed")
    );
    assert!(
        direct
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .all(|value| !value.to_str().unwrap_or("").contains("neha_space_")),
        "a handoff without the deployment page must set no Space cookie"
    );

    let dropped = fixture.get("/?auth=ok", &space_host, None).await;
    assert_eq!(dropped.status(), StatusCode::FOUND);
    assert_eq!(
        dropped
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some(format!("{ORIGIN}/login?space={space_id}&failed=1").as_str())
    );

    let failed = fixture.get("/?auth=failed", &space_host, None).await;
    assert_eq!(failed.status(), StatusCode::FOUND);
    assert_eq!(
        failed
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some(format!("{ORIGIN}/login?space={space_id}&failed=1").as_str())
    );

    let auth = fixture
        .get(&format!("/__auth?code={code}"), &space_host, None)
        .await;
    assert!(auth.status().is_redirection(), "{}", auth.status());
    assert_eq!(
        auth.headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/?auth=ok")
    );
    let cookie_name = auth
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| {
            let (name, _) = cookie.split_once('=')?;
            name.starts_with("__Host-neha_space_")
                .then_some(name.to_owned())
        })
        .expect("a Space cookie");
    let space_cookie = session_cookie(&auth, &cookie_name);

    let page = fixture
        .get("/chats/one", &space_host, Some(&space_cookie))
        .await;
    assert_eq!(page.status(), StatusCode::OK);
    let page = page.text().await.expect("the Space page");
    assert!(
        page.contains("<title>Work</title>") && !page.contains("<title>Neha</title>"),
        "a signed-in Space page names its Space: {page}"
    );

    let me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await;
    assert_eq!(me.status(), StatusCode::OK);
    let me = me.json::<serde_json::Value>().await.expect("an account");
    assert_eq!(me["display_name"], json!("Owner"));

    let replay = fixture
        .get(&format!("/__auth?code={code}"), &space_host, None)
        .await;
    assert!(replay.status().is_redirection());
    assert_eq!(
        replay
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/?auth=failed")
    );
    assert!(
        replay
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .all(|value| !value.to_str().unwrap_or("").contains("neha_space_")),
        "a consumed handoff must set no Space cookie"
    );

    // The Space does not offer a local sign-in.
    let local_login = fixture
        .post(
            "/api/login",
            &space_host,
            None,
            json!({"display_name": "Owner", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(local_login.status(), StatusCode::NOT_FOUND);

    // A second Space never accepts the first Space's credential.
    let second = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&root_cookie),
            json!({"name": "Home", "address": "home"}),
        )
        .await;
    assert_eq!(second.status(), StatusCode::OK);
    let second_me = fixture
        .get("/api/me", &format!("home.{DOMAIN}"), Some(&space_cookie))
        .await;
    assert_eq!(second_me.status(), StatusCode::UNAUTHORIZED);
    let token = space_cookie
        .split_once('=')
        .map(|(_, value)| value)
        .expect("a token");
    let bearer = fixture
        .client
        .get(format!("{}/api/me", fixture.base))
        .header(reqwest::header::HOST, format!("home.{DOMAIN}"))
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .expect("a response");
    assert_eq!(bearer.status(), StatusCode::UNAUTHORIZED);

    // Ending the root session ends the derivative Space session too.
    let logout = fixture
        .post("/api/host/logout", DOMAIN, Some(&root_cookie), json!({}))
        .await;
    assert_eq!(logout.status(), StatusCode::OK);
    let after = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await;
    assert_eq!(after.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn enter_hands_off_to_the_space_root_or_to_its_settings_page() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let created = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&root_cookie),
            json!({"name": "Work"}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = created.json::<Value>().await.expect("a Space");
    let id = created["space"]["id"].as_str().expect("a Space id");
    let address = created["space"]["address"].as_str().expect("an address");
    let space_host = format!("{address}.{DOMAIN}");
    let enter = format!("/api/host/spaces/{id}/enter");

    // A client that predates the destination field sends no body at all.
    let entered = fixture
        .client
        .post(format!("{}{enter}", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::COOKIE, &root_cookie)
        .send()
        .await
        .expect("a response");
    assert_eq!(entered.status(), StatusCode::OK);
    let entered = entered.json::<Value>().await.expect("a handoff");
    let handoff = reqwest::Url::parse(entered["url"].as_str().expect("a URL")).expect("a URL");
    assert_eq!(
        handoff.origin().ascii_serialization(),
        format!("https://{address}.{DOMAIN}")
    );
    let pairs: Vec<(String, String)> = handoff
        .query_pairs()
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    assert_eq!(
        pairs
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["code"],
        "the default handoff keeps its single closed parameter: {handoff}"
    );

    // `{}` is the same default the CLI already sends.
    let entered = fixture
        .post(&enter, DOMAIN, Some(&root_cookie), json!({}))
        .await;
    assert_eq!(entered.status(), StatusCode::OK);
    let entered = entered.json::<Value>().await.expect("a handoff");
    let handoff = reqwest::Url::parse(entered["url"].as_str().expect("a URL")).expect("a URL");
    assert_eq!(
        handoff
            .query_pairs()
            .map(|(name, _)| name.into_owned())
            .collect::<Vec<_>>(),
        ["code"]
    );
    let code = handoff
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("a code");
    let auth = fixture
        .get(&format!("/__auth?code={code}"), &space_host, None)
        .await;
    assert_eq!(
        auth.headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/?auth=ok")
    );

    // A valid `<kind>:<uuid>` landing is forwarded to the Space page, while a
    // malformed one is dropped without failing the sign-in.
    let landing_id = Id::new();
    for (landing, expected) in [
        (
            format!("board%3A{landing_id}"),
            format!("/?auth=ok&landing=board%3A{landing_id}"),
        ),
        (
            format!("group%3A{landing_id}"),
            format!("/?auth=ok&landing=group%3A{landing_id}"),
        ),
        (format!("chat%3A{landing_id}"), "/?auth=ok".to_owned()),
        ("board%3Anot-a-uuid".to_owned(), "/?auth=ok".to_owned()),
        ("board".to_owned(), "/?auth=ok".to_owned()),
    ] {
        let entered = fixture
            .post(&enter, DOMAIN, Some(&root_cookie), json!({}))
            .await;
        let entered = entered.json::<Value>().await.expect("a handoff");
        let handoff = reqwest::Url::parse(entered["url"].as_str().expect("a URL")).expect("a URL");
        let code = handoff
            .query_pairs()
            .find(|(name, _)| name == "code")
            .map(|(_, value)| value.into_owned())
            .expect("a code");
        let auth = fixture
            .get(
                &format!("/__auth?code={code}&landing={landing}"),
                &space_host,
                None,
            )
            .await;
        assert_eq!(
            auth.headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok()),
            Some(expected.as_str()),
            "landing={landing}"
        );
        assert!(
            auth.headers()
                .get_all(reqwest::header::SET_COOKIE)
                .iter()
                .filter_map(|value| value.to_str().ok())
                .any(|value| value.starts_with("__Host-neha_space_")),
            "the landing handoff still signs the browser in"
        );
    }

    // Settings asks for the one extra closed parameter.
    let entered = fixture
        .post(
            &enter,
            DOMAIN,
            Some(&root_cookie),
            json!({"destination": "settings"}),
        )
        .await;
    assert_eq!(entered.status(), StatusCode::OK);
    let entered = entered.json::<Value>().await.expect("a handoff");
    let handoff = reqwest::Url::parse(entered["url"].as_str().expect("a URL")).expect("a URL");
    let pairs: Vec<(String, String)> = handoff
        .query_pairs()
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    assert_eq!(
        pairs.len(),
        2,
        "the settings handoff keeps its code: {handoff}"
    );
    assert_eq!(pairs[0].0, "code");
    assert!(!pairs[0].1.is_empty());
    assert_eq!(pairs[1], ("to".to_owned(), "settings".to_owned()));
    let code = &pairs[0].1;
    let auth = fixture
        .get(
            &format!("/__auth?code={code}&to=settings"),
            &space_host,
            None,
        )
        .await;
    assert_eq!(
        auth.headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/settings/general?auth=ok")
    );
    assert!(
        auth.headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .any(|value| value.starts_with("__Host-neha_space_")),
        "the settings handoff still signs the browser in"
    );

    // A settings handoff keeps its settings destination even when a landing is
    // also present, because invitations never land on settings.
    let entered = fixture
        .post(
            &enter,
            DOMAIN,
            Some(&root_cookie),
            json!({"destination": "settings"}),
        )
        .await;
    let entered = entered.json::<Value>().await.expect("a handoff");
    let handoff = reqwest::Url::parse(entered["url"].as_str().expect("a URL")).expect("a URL");
    let code = handoff
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("a code");
    let auth = fixture
        .get(
            &format!("/__auth?code={code}&to=settings&landing=board%3A{landing_id}"),
            &space_host,
            None,
        )
        .await;
    assert_eq!(
        auth.headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/settings/general?auth=ok")
    );

    // Any other destination is ignored rather than interpreted.
    let entered = fixture
        .post(&enter, DOMAIN, Some(&root_cookie), json!({}))
        .await;
    let entered = entered.json::<Value>().await.expect("a handoff");
    let handoff = reqwest::Url::parse(entered["url"].as_str().expect("a URL")).expect("a URL");
    let code = handoff
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("a code");
    let auth = fixture
        .get(&format!("/__auth?code={code}&to=admin"), &space_host, None)
        .await;
    assert_eq!(
        auth.headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/?auth=ok")
    );

    // A failed exchange still lands at the root, whatever was asked for.
    let failed = fixture
        .get(
            &format!("/__auth?code=missing&to=settings&landing=board%3A{landing_id}"),
            &space_host,
            None,
        )
        .await;
    assert_eq!(
        failed
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/?auth=failed")
    );

    // A destination this build does not know is refused, never guessed.
    let refused = fixture
        .post(
            &enter,
            DOMAIN,
            Some(&root_cookie),
            json!({"destination": "admin"}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let refused = fixture
        .post(
            &enter,
            DOMAIN,
            Some(&root_cookie),
            json!({"destination": "settings", "extra": true}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn signing_out_of_one_space_ends_the_others_too() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (first, first_cookie) = fixture.open_space(&root_cookie, "Work").await;
    let (second, second_cookie) = fixture.open_space(&root_cookie, "Home").await;

    let logout = fixture
        .client
        .post(format!("{}/api/logout", fixture.base))
        .header(reqwest::header::HOST, &first)
        .header(reqwest::header::ORIGIN, format!("https://{first}"))
        .header(reqwest::header::COOKIE, &first_cookie)
        .json(&json!({"all": true}))
        .send()
        .await
        .expect("a response");
    assert_eq!(logout.status(), StatusCode::OK);
    assert!(
        logout
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .any(|value| value.to_str().unwrap_or("").contains("Max-Age=0")),
        "signing out clears the Space cookie"
    );

    let other = fixture.get("/api/me", &second, Some(&second_cookie)).await;
    assert_eq!(other.status(), StatusCode::UNAUTHORIZED);
    let root = fixture
        .get("/api/host/config", DOMAIN, Some(&root_cookie))
        .await;
    let root = root.json::<serde_json::Value>().await.expect("config");
    assert_eq!(root["account"], serde_json::Value::Null);
}

#[tokio::test]
async fn signing_out_ends_the_space_session_and_clears_its_cookie() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (host, cookie) = fixture.open_space(&root_cookie, "Work").await;

    let logout = fixture
        .client
        .post(format!("{}/api/logout", fixture.base))
        .header(reqwest::header::HOST, &host)
        .header(reqwest::header::ORIGIN, format!("https://{host}"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"all": false}))
        .send()
        .await
        .expect("a response");
    assert_eq!(logout.status(), StatusCode::OK);
    let me = fixture.get("/api/me", &host, Some(&cookie)).await;
    assert_eq!(me.status(), StatusCode::UNAUTHORIZED);
    let root = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await;
    assert_eq!(root.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn signing_out_one_space_keeps_the_root_and_other_spaces_signed_in() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (first, first_cookie) = fixture.open_space(&root_cookie, "Work").await;
    let (second, second_cookie) = fixture.open_space(&root_cookie, "Home").await;
    let spaces = fixture
        .get("/api/host/spaces", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Spaces");
    let first_id = spaces["spaces"]
        .as_array()
        .expect("Spaces")
        .iter()
        .find(|space| space["name"] == "Work")
        .and_then(|space| space["id"].as_str())
        .expect("the first Space id")
        .to_owned();
    let pending = fixture
        .post(
            &format!("/api/host/spaces/{first_id}/enter"),
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await
        .json::<Value>()
        .await
        .expect("a pending handoff");
    let pending = reqwest::Url::parse(pending["url"].as_str().expect("a URL")).expect("a URL");

    let logout = fixture
        .client
        .post(format!("{}/api/logout/space", fixture.base))
        .header(reqwest::header::HOST, &first)
        .header(reqwest::header::ORIGIN, format!("https://{first}"))
        .header(reqwest::header::COOKIE, &first_cookie)
        .json(&json!({}))
        .send()
        .await
        .expect("a response");
    assert_eq!(logout.status(), StatusCode::OK);
    assert!(
        logout
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .any(|value| value.to_str().unwrap_or("").contains("Max-Age=0")),
        "signing out clears the Space cookie"
    );
    assert_eq!(
        logout.json::<Value>().await.expect("the sign-out"),
        json!({"signed_out": true})
    );

    let refused = fixture
        .client
        .post(format!("{}/api/logout/space", fixture.base))
        .header(reqwest::header::HOST, &second)
        .header(reqwest::header::ORIGIN, format!("https://{second}"))
        .header(reqwest::header::COOKIE, &second_cookie)
        .json(&json!({"all": true}))
        .send()
        .await
        .expect("a response");
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);

    let first_me = fixture.get("/api/me", &first, Some(&first_cookie)).await;
    assert_eq!(first_me.status(), StatusCode::UNAUTHORIZED);
    let code = pending
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("a handoff code");
    let replay = fixture
        .get(&format!("/__auth?code={code}"), &first, None)
        .await;
    assert!(replay.status().is_redirection());
    assert_eq!(
        replay
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/?auth=failed")
    );
    let root = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await;
    assert_eq!(root.status(), StatusCode::OK);
    let other = fixture.get("/api/me", &second, Some(&second_cookie)).await;
    assert_eq!(other.status(), StatusCode::OK);
}
