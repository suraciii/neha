use super::*;

#[tokio::test]
async fn invitation_management_is_operator_only_and_revoked_invitations_fail() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (_member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;

    let listed = fixture
        .get("/api/host/invitations", DOMAIN, Some(&member_cookie))
        .await;
    assert_eq!(listed.status(), StatusCode::FORBIDDEN);
    let created = fixture
        .post(
            "/api/host/invitations",
            DOMAIN,
            Some(&member_cookie),
            json!({"quota": 3}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::FORBIDDEN);

    let created = fixture.create_invitation(&root_cookie, 3).await;
    let token = invitation_token(&created);
    let id = created["invitation"]["id"].as_str().expect("an id");
    let forbidden = fixture
        .delete(
            &format!("/api/host/invitations/{id}"),
            DOMAIN,
            Some(&member_cookie),
        )
        .await;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    let revoked = fixture
        .delete(
            &format!("/api/host/invitations/{id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(revoked.status(), StatusCode::NO_CONTENT);

    let redeemed = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "revoked@example.com",
                "display_name": "Revoked",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(redeemed.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn admin_endpoints_are_operator_only_and_list_accounts_and_spaces() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let root = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Operator");
    let (member, member_cookie) = fixture.account_cookie("member@example.com", 2).await;
    let other_operator = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_account(
            "other-operator@example.com",
            "Other Operator",
            "unused-password-hash",
            true,
            3,
        )
        .await
        .expect("another Operator");
    let (_space_host, _space_cookie) = fixture.open_space(&member_cookie, "Member Space").await;

    let listed_spaces = fixture
        .get("/api/host/admin/spaces", DOMAIN, Some(&root_cookie))
        .await;
    assert_eq!(listed_spaces.status(), StatusCode::OK);
    let listed_spaces = listed_spaces.json::<Value>().await.expect("admin Spaces");
    let spaces = listed_spaces["spaces"].as_array().expect("Spaces");
    assert_eq!(spaces.len(), 1);
    let space = &spaces[0];
    assert_eq!(space["name"], json!("Member Space"));
    assert_eq!(space["owner_email"], json!("member@example.com"));
    assert_eq!(space["status"], json!("active"));
    assert!(space["created_at"].is_number());
    assert!(space.get("owner_account_id").is_none());
    let space_id = space["id"].as_str().expect("a Space id");

    for path in [
        "/api/host/admin/accounts",
        "/api/host/admin/spaces",
        "/api/host/invitations",
    ] {
        let refused = fixture.get(path, DOMAIN, Some(&member_cookie)).await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{path}");
    }
    let member_id = member.id.to_string();
    let refused = fixture
        .patch(
            &format!("/api/host/admin/accounts/{member_id}"),
            DOMAIN,
            Some(&member_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let refused = fixture
        .patch(
            &format!("/api/host/admin/spaces/{space_id}"),
            DOMAIN,
            Some(&member_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);

    let cross_site = fixture
        .client
        .patch(format!(
            "{}/api/host/admin/accounts/{member_id}",
            fixture.base
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, "https://evil.test")
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({"disabled": true}))
        .send()
        .await
        .expect("a response");
    assert_eq!(cross_site.status(), StatusCode::FORBIDDEN);

    let listed_accounts = fixture
        .get("/api/host/admin/accounts", DOMAIN, Some(&root_cookie))
        .await;
    assert_eq!(listed_accounts.status(), StatusCode::OK);
    let listed_accounts = listed_accounts
        .json::<Value>()
        .await
        .expect("admin Accounts");
    let accounts = listed_accounts["accounts"].as_array().expect("Accounts");
    let emails: Vec<&str> = accounts
        .iter()
        .map(|account| account["email"].as_str().expect("an email"))
        .collect();
    assert_eq!(
        emails,
        [
            "owner@example.com",
            "member@example.com",
            "other-operator@example.com"
        ]
    );
    assert!(accounts.iter().all(|account| account["status"] == "active"));

    let created = fixture.create_invitation(&root_cookie, 3).await;
    let invitations = fixture.list_invitations(&root_cookie).await;
    assert_eq!(
        invitations["invitations"][0]["id"], created["invitation"]["id"],
        "the Operator lists the invitation they created"
    );
    assert_eq!(invitations["invitations"][0]["quota"], json!(3));
    // The former duplicate admin path is gone; the canonical route above is
    // the one listing.
    let removed = fixture
        .get("/api/host/admin/invitations", DOMAIN, Some(&root_cookie))
        .await;
    assert_eq!(removed.status(), StatusCode::NOT_FOUND);

    let self_disable = fixture
        .patch(
            &format!("/api/host/admin/accounts/{}", root["id"].as_str().unwrap()),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(self_disable.status(), StatusCode::FORBIDDEN);
    let operator_disable = fixture
        .patch(
            &format!("/api/host/admin/accounts/{}", other_operator.id),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(operator_disable.status(), StatusCode::FORBIDDEN);
    let listed_accounts = fixture
        .get("/api/host/admin/accounts", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("admin Accounts");
    assert!(
        listed_accounts["accounts"]
            .as_array()
            .expect("Accounts")
            .iter()
            .find(|account| account["id"] == other_operator.id.to_string())
            .expect("the other Operator")["status"]
            == "active"
    );

    for path in [
        format!("/api/host/admin/accounts/{}", Id::new()),
        format!("/api/host/admin/spaces/{}", Id::new()),
    ] {
        let missing = fixture
            .patch(&path, DOMAIN, Some(&root_cookie), json!({"disabled": true}))
            .await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn operator_updates_account_space_quota_with_validation() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (member, member_cookie) = fixture.account_cookie("quota@example.com", 2).await;
    let member_id = member.id.to_string();
    let path = format!("/api/host/admin/accounts/{member_id}");

    let refused = fixture
        .patch(
            &path,
            DOMAIN,
            Some(&member_cookie),
            json!({"space_quota": 4}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .account(member.id)
            .await
            .unwrap()
            .unwrap()
            .space_quota,
        2
    );

    for body in [json!({}), json!({"space_quota": 101})] {
        let bad = fixture.patch(&path, DOMAIN, Some(&root_cookie), body).await;
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    }

    for quota in [0, 100] {
        let updated = fixture
            .patch(
                &path,
                DOMAIN,
                Some(&root_cookie),
                json!({"space_quota": quota}),
            )
            .await;
        assert_eq!(updated.status(), StatusCode::OK);
        let answer: Value = updated.json().await.expect("the updated Account");
        assert_eq!(answer["space_quota"], json!(quota));
    }

    let listed = fixture
        .get("/api/host/admin/accounts", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("admin Accounts");
    let row = listed["accounts"]
        .as_array()
        .expect("Accounts")
        .iter()
        .find(|account| account["id"] == member_id)
        .expect("the updated Member");
    assert_eq!(row["space_quota"], json!(100));
    assert_eq!(row["status"], json!("active"));

    let combined = fixture
        .patch(
            &path,
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true, "space_quota": 3}),
        )
        .await;
    assert_eq!(combined.status(), StatusCode::OK);
    let answer: Value = combined.json().await.expect("the updated Account");
    assert_eq!(answer["status"], json!("disabled"));
    assert_eq!(answer["space_quota"], json!(3));
}

#[tokio::test]
async fn disabling_an_account_stops_its_queued_run_before_sessions_return() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Freeze Run").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture.account_cookie("freeze-run@example.com", 1).await;
    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&invitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_key)
        .cloned()
        .expect("the open Space");
    let server = Arc::clone(&runtime.server);
    let subject = fixture._running.hosting.cp.subject(space_key, member.id);
    let (_local, run, work) = {
        let local = server
            .identity
            .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
            .await
            .expect("the Member identity")
            .expect("the local Member");
        let owner = server
            .identity
            .owner_account()
            .await
            .expect("the Owner identity")
            .expect("the local Owner");
        let computer = Id::new();
        neha_space::commands::test_support::commit_append_for_test(
            &server.store,
            local.id,
            Id::new(),
            "freeze-computer".to_owned(),
            vec![neha::record::EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(local.id),
                json!({
                    "computer": computer,
                    "owner": local.id,
                    "kind": "local",
                    "workspace": "/tmp/freeze",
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
            &server,
            &local,
            CommandCall::BotCreate(neha::surface::BotCreate {
                description: None,
                name: "Frozen".to_owned(),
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
            &server.store,
            local.id,
            Id::new(),
            "freeze-queued-run".to_owned(),
            vec![
                neha::record::EventDraft::new(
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
                .acting(local.id),
            ],
            None,
            None,
        )
        .await
        .expect("the queued Run");
        let group = execute_test_command(
            &server,
            &local,
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Frozen group".to_owned(),
                users: vec![owner.id],
                bots: vec![bot],
                public: false,
            }),
        )
        .await
        .expect("the Group")["group"]
            .as_str()
            .expect("the Group id")
            .parse::<Id>()
            .expect("a Group identifier");
        let work = neha_space::server::test_support::create_automation_for_test(
            &server,
            Id::new(),
            "freeze-standing".to_owned(),
            bot,
            group,
            owner.id,
            "Frozen schedule".to_owned(),
            neha::record::AutomationTrigger::Schedule(neha::record::AutomationSchedule {
                every_seconds: Some(300),
                ..Default::default()
            }),
            "Do not run".to_owned(),
            "UTC".to_owned(),
        )
        .await
        .expect("the Automation");
        (local, run, work)
    };

    assert!(
        neha_space::server::SessionAuthority::member_active(
            fixture._running.hosting.as_ref(),
            space_id,
            &subject,
        )
        .await
        .unwrap()
    );
    let disabled = fixture
        .patch(
            &format!("/api/host/admin/accounts/{}", member.id),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::OK);
    assert!(
        !neha_space::server::SessionAuthority::member_active(
            fixture._running.hosting.as_ref(),
            space_id,
            &subject,
        )
        .await
        .unwrap()
    );
    {
        let ended = server
            .store
            .reader()
            .run_by_id(run)
            .await
            .unwrap()
            .expect("the frozen Account's queued Run must be persisted");
        assert_eq!(
            ended.status,
            neha_record::state::RunStatus::Cancelled,
            "the frozen Account's queued Run must end"
        );
        assert!(!server.state.read().unwrap().runs.contains_key(&run));
    }
    let fired = neha_space::server::test_support::fire_automation_for_test(
        &server,
        work,
        neha::time::Timestamp::now(),
        true,
    )
    .await
    .expect("the frozen Firing");
    assert!(matches!(
        fired,
        Some(neha::record::AutomationOutcome::Skipped {
            reason: neha::record::AutomationSkipReason::AccountDisabled,
            ..
        })
    ));
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn disabling_an_account_revokes_its_sessions_and_restore_allows_login() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (member, member_cookie) = fixture
        .redeem_account(&root_cookie, "member@example.com", 2)
        .await;
    assert_eq!(member["status"], json!("active"));
    let member_id = member["id"].as_str().expect("an Account id");
    let (space_host, space_cookie) = fixture.open_space(&member_cookie, "Member Work").await;
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&member_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::OK
    );

    let disabled = fixture
        .patch(
            &format!("/api/host/admin/accounts/{member_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::OK);
    let disabled = disabled
        .json::<Value>()
        .await
        .expect("the disabled Account");
    assert_eq!(disabled["id"], member["id"]);
    assert_eq!(disabled["status"], json!("disabled"));
    assert_eq!(disabled["space_quota"], json!(2));

    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&member_cookie))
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
    for password in ["correct horse battery", "wrong password"] {
        let login = fixture
            .post(
                "/api/host/login",
                DOMAIN,
                None,
                json!({"email": "member@example.com", "password": password}),
            )
            .await;
        assert_eq!(login.status(), StatusCode::UNAUTHORIZED);
        assert!(login.headers().get(reqwest::header::SET_COOKIE).is_none());
        assert_eq!(
            login.json::<Value>().await.expect("the login failure"),
            json!({
                "code": "unauthorized",
                "message": "the email or password is not correct"
            })
        );
    }
    let listed = fixture
        .get("/api/host/admin/accounts", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("admin Accounts");
    assert!(
        listed["accounts"]
            .as_array()
            .expect("Accounts")
            .iter()
            .find(|account| account["id"] == member["id"])
            .expect("the Member")["status"]
            == "disabled"
    );

    let restored = fixture
        .patch(
            &format!("/api/host/admin/accounts/{member_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": false}),
        )
        .await;
    assert_eq!(restored.status(), StatusCode::OK);
    let restored = restored
        .json::<Value>()
        .await
        .expect("the restored Account");
    assert_eq!(restored["status"], json!("active"));
    assert_eq!(restored["space_quota"], json!(2));
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&member_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let login = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({
                "email": "member@example.com",
                "password": "correct horse battery"
            }),
        )
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let new_cookie = session_cookie(&login, "__Host-neha_host");
    let login = login.json::<Value>().await.expect("the signed-in Account");
    assert_eq!(login["status"], json!("active"));
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&new_cookie))
            .await
            .status(),
        StatusCode::OK
    );
}
