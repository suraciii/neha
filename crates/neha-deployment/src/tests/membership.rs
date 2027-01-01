use super::*;

#[tokio::test]
async fn delegated_member_provisioning_is_idempotent_and_repairs_a_missing_join() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Host Owner");
    let owner_id: Id = owner["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .expect("an Account identifier");
    let space = fixture.create_space(&root_cookie, "Provisioning").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    fixture.enter_space(&root_cookie, space_id, address).await;
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_key)
        .cloned()
        .expect("the open Space");
    let server = &runtime.server;
    let owner_subject = fixture._running.hosting.cp.subject(space_key, owner_id);
    let local_owner = server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &owner_subject)
        .await
        .expect("the delegated Owner")
        .expect("the Owner Membership");
    let owner_joins = join_count(server, local_owner.id).await;
    assert_eq!(owner_joins, 1);
    let owner_again = server
        .provision_delegated_owner(&owner_subject, "Owner")
        .await
        .expect("the repeated Owner provision");
    assert_eq!(owner_again.id, local_owner.id);
    assert_eq!(join_count(server, local_owner.id).await, owner_joins);

    let accounts_before = server.identity.account_ids().await.expect("the Accounts");
    let (first, second) = tokio::join!(
        server.provision_delegated_member("concurrent-subject", "Concurrent Member"),
        server.provision_delegated_member("concurrent-subject", "Concurrent Member"),
    );
    let first = first.expect("the first provision");
    let second = second.expect("the second provision");
    assert_eq!(first.id, second.id);
    assert_eq!(
        server
            .identity
            .account_ids()
            .await
            .expect("the Accounts")
            .len(),
        accounts_before.len() + 1
    );
    assert_eq!(join_count(server, first.id).await, 1);
    assert_eq!(
        server
            .state
            .read()
            .expect("the Space state")
            .user_order
            .iter()
            .filter(|user| **user == first.id)
            .count(),
        1
    );

    let interrupted = server
        .identity
        .create_delegated_account(
            neha_space::server::DELEGATED_ISSUER,
            "interrupted-subject",
            "Interrupted Member",
            neha::role::Role::Member,
        )
        .await
        .expect("the identity created before an interrupted join");
    assert!(
        !server
            .state
            .read()
            .expect("the Space state")
            .users
            .contains_key(&interrupted.id)
    );
    assert_eq!(join_count(server, interrupted.id).await, 0);

    let repaired = server
        .provision_delegated_member("interrupted-subject", "Interrupted Member")
        .await
        .expect("the repaired provision");
    assert_eq!(repaired.id, interrupted.id);
    assert!(
        server
            .state
            .read()
            .expect("the Space state")
            .users
            .contains_key(&interrupted.id)
    );
    assert_eq!(join_count(server, interrupted.id).await, 1);
    let retried = server
        .provision_delegated_member("interrupted-subject", "Interrupted Member")
        .await
        .expect("the repeated repaired provision");
    assert_eq!(retried.id, interrupted.id);
    assert_eq!(join_count(server, interrupted.id).await, 1);
}

#[tokio::test]
async fn delegated_space_settings_include_hosting_and_keep_general_updates() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Settings").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let _ = fixture.enter_space(&root_cookie, space_id, address).await;

    let (member, member_cookie) = fixture
        .account_cookie_named("settings-member@example.com", "Settings Member", 1)
        .await;
    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&invitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the Member handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let _ = fixture.exchange_handoff(&handoff, address).await;

    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_key)
        .cloned()
        .expect("the open Space");
    let server = &runtime.server;
    let owner_local = server
        .identity
        .owner_account()
        .await
        .expect("the Owner identity")
        .expect("the local Owner");
    let subject = fixture._running.hosting.cp.subject(space_key, member.id);
    let member_local = server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
        .await
        .expect("the Member identity")
        .expect("the local Member");
    assert!(owner_local.owns());
    assert_eq!(member_local.role, neha::role::Role::Member);

    let assert_settings = |settings: &Value, welcome_bot: bool, automations_paused: bool| {
        assert_eq!(settings["welcome_bot"], welcome_bot);
        assert_eq!(settings["automations_paused"], automations_paused);
        assert_eq!(settings["hosted"], true);
        assert_eq!(settings["your_spaces_url"], ORIGIN);
        assert_eq!(settings["space_name"], "Settings");
    };
    let owner_settings = execute_test_command(server, &owner_local, CommandCall::SpaceSettings)
        .await
        .expect("the Owner settings");
    let member_settings = execute_test_command(server, &member_local, CommandCall::SpaceSettings)
        .await
        .expect("the Member settings");
    assert_settings(&owner_settings, true, false);
    assert_settings(&member_settings, true, false);

    execute_test_command(
        server,
        &owner_local,
        CommandCall::SpaceUpdate {
            welcome_bot: Some(false),
            automations_paused: Some(true),
            allow_personal_providers: None,
        },
    )
    .await
    .expect("the delegated General update");
    let owner_after = execute_test_command(server, &owner_local, CommandCall::SpaceSettings)
        .await
        .expect("the Owner settings after the update");
    let member_after = execute_test_command(server, &member_local, CommandCall::SpaceSettings)
        .await
        .expect("the Member settings after the update");
    // The retired First Bot switch is ignored; joining always receives a
    // Primary Bot.
    assert_settings(&owner_after, true, true);
    assert_settings(&member_after, true, true);

    // The page reads the directory's current name, so a rename shows up
    // without reopening the Space.
    let renamed = fixture
        .patch(
            &format!("/api/host/spaces/{space_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"name": "Settings Renamed"}),
        )
        .await;
    assert_eq!(renamed.status(), StatusCode::OK);
    let owner_renamed = execute_test_command(server, &owner_local, CommandCall::SpaceSettings)
        .await
        .expect("the Owner settings after the rename");
    assert_eq!(owner_renamed["space_name"], "Settings Renamed");
}

#[tokio::test]
async fn delegated_spaces_apply_role_and_ownership_and_sync_host_directory() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Authority").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture.account_cookie("socket-member@example.com", 1).await;
    let (third, third_cookie) = fixture
        .account_cookie_named("socket-third@example.com", "Socket Third", 1)
        .await;
    let created = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&created);
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the Member handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    fixture.exchange_handoff(&handoff, address).await;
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
    let owner_local = server
        .identity
        .owner_account()
        .await
        .expect("the Owner identity")
        .expect("the local Owner");
    let subject = fixture._running.hosting.cp.subject(space_key, member.id);
    let member_local = server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
        .await
        .expect("the Member identity")
        .expect("the local Member");

    execute_test_command(
        &server,
        &owner_local,
        CommandCall::UserSetRole {
            user: member_local.id,
            role: neha::role::Role::Admin,
        },
    )
    .await
    .expect("the delegated role change");
    let members = fixture.list_space_members(&root_cookie, space_id).await;
    assert_eq!(members.status(), StatusCode::OK);
    let members = members.json::<Value>().await.expect("the Member directory");
    let member_row = members["members"]
        .as_array()
        .expect("Member rows")
        .iter()
        .find(|row| row["account_id"] == json!(member.id.to_string()))
        .expect("the promoted Member");
    assert_eq!(member_row["role"], json!("admin"));
    let invited = fixture
        .create_space_invitation(&member_cookie, space_id)
        .await;
    assert!(
        invited["url"].is_string(),
        "an Admin may invite a Member: {invited}"
    );
    let third_invitation = fixture
        .create_space_invitation(&member_cookie, space_id)
        .await;
    let third_token = space_invitation_token(&third_invitation);
    let third_accepted = fixture
        .accept_space_invitation(&third_cookie, &third_token)
        .await;
    let third_status = third_accepted.status();
    let third_body = third_accepted.text().await.expect("the third answer");
    assert_eq!(third_status, StatusCode::OK, "{third_body}");
    let third_accepted: Value = serde_json::from_str(&third_body).expect("the third handoff");
    let third_handoff = reqwest::Url::parse(third_accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (_third_host, _third_space_cookie) =
        fixture.exchange_handoff(&third_handoff, address).await;
    let third_subject = fixture._running.hosting.cp.subject(space_key, third.id);
    let third_local = server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &third_subject)
        .await
        .expect("the third identity")
        .expect("the local third Member");

    execute_test_command(
        &server,
        &owner_local,
        CommandCall::UserTransfer {
            user: member_local.id,
        },
    )
    .await
    .expect("the delegated ownership transfer");
    // The Your Spaces list is the first host read: it must reconcile before
    // authorizing anything else.
    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&member_cookie))
        .await;
    assert_eq!(listed.status(), StatusCode::OK);
    assert!(
        listed
            .json::<Value>()
            .await
            .expect("the new Owner's Spaces")["spaces"]
            .as_array()
            .expect("Spaces")
            .iter()
            .any(|entry| entry["id"] == json!(space_id))
    );
    let members = fixture.list_space_members(&root_cookie, space_id).await;
    assert_eq!(members.status(), StatusCode::OK);
    let stored = fixture
        ._running
        .hosting
        .cp
        .store()
        .space(space_key)
        .await
        .expect("the host Space")
        .expect("the Space row");
    assert_eq!(stored.owner_account_id, member.id);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_role(space_key, member.id)
            .await
            .expect("the new Owner role"),
        Some("owner".to_owned())
    );
    execute_test_command(
        &server,
        &member_local,
        CommandCall::UserSetRole {
            user: third_local.id,
            role: neha::role::Role::Admin,
        },
    )
    .await
    .expect("the new Owner promotes the third Admin");
    let forbidden = fixture
        .remove_space_member(&root_cookie, space_id, third.id)
        .await;
    assert_eq!(
        forbidden.status(),
        StatusCode::FORBIDDEN,
        "an Admin cannot remove another Admin"
    );
    let removed = fixture
        .remove_space_member(&member_cookie, space_id, third.id)
        .await;
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);

    let reinvited = fixture
        .create_space_invitation(&member_cookie, space_id)
        .await;
    let rejoin_token = space_invitation_token(&reinvited);
    let rejoined = fixture
        .accept_space_invitation(&third_cookie, &rejoin_token)
        .await;
    assert_eq!(rejoined.status(), StatusCode::OK);
    let rejoined = rejoined.json::<Value>().await.expect("the rejoin handoff");
    let rejoin_handoff = reqwest::Url::parse(rejoined["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (rejoin_host, rejoin_cookie) = fixture.exchange_handoff(&rejoin_handoff, address).await;
    assert_eq!(
        fixture
            .get("/api/me", &rejoin_host, Some(&rejoin_cookie))
            .await
            .json::<Value>()
            .await
            .expect("the rejoined Member")["role"],
        json!("member")
    );

    let old_owner_delete = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/delete"),
            DOMAIN,
            Some(&root_cookie),
            json!({"name": "Authority"}),
        )
        .await;
    assert!(
        old_owner_delete.status().is_client_error(),
        "the previous Owner cannot delete after transfer"
    );
}

#[tokio::test]
async fn an_owner_lists_active_space_members_and_a_member_cannot_read_them() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner");
    let space = fixture.create_space(&root_cookie, "Roster").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let address = space["address"].as_str().expect("the Space address");

    let (member, member_cookie) = fixture
        .account_cookie_named("roster-member@example.com", "Roster Member", 1)
        .await;
    let (other, other_cookie) = fixture
        .account_cookie_named("roster-other@example.com", "Roster Other", 1)
        .await;
    let (left, left_cookie) = fixture
        .account_cookie_named("roster-left@example.com", "Roster Left", 1)
        .await;
    for cookie in [&member_cookie, &other_cookie, &left_cookie] {
        let invitation = fixture
            .create_space_invitation(&root_cookie, space_id)
            .await;
        let accepted = fixture
            .accept_space_invitation(cookie, &space_invitation_token(&invitation))
            .await;
        assert_eq!(accepted.status(), StatusCode::OK);
    }
    let departed = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/leave"),
            DOMAIN,
            Some(&left_cookie),
            json!({}),
        )
        .await;
    assert_eq!(departed.status(), StatusCode::NO_CONTENT);

    let listed = fixture.list_space_members(&root_cookie, space_id).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = listed.json::<Value>().await.expect("the Member roster");
    let members = listed["members"].as_array().expect("Members");
    assert_eq!(members.len(), 3);
    assert_eq!(members[0]["account_id"], owner["id"]);
    assert_eq!(members[0]["email"], json!("owner@example.com"));
    assert_eq!(members[0]["display_name"], json!("Owner"));
    assert_eq!(members[0]["role"], json!("owner"));
    assert!(members[0]["joined_at"].as_i64().is_some());
    for (account, email, display_name) in [
        (member.id, "roster-member@example.com", "Roster Member"),
        (other.id, "roster-other@example.com", "Roster Other"),
    ] {
        let entry = members
            .iter()
            .find(|entry| entry["account_id"] == account.to_string())
            .expect("the active Member");
        assert_eq!(entry["email"], json!(email));
        assert_eq!(entry["display_name"], json!(display_name));
        assert_eq!(entry["role"], json!("member"));
        assert!(entry["joined_at"].as_i64().is_some());
    }
    assert!(
        members
            .iter()
            .all(|entry| entry["account_id"] != left.id.to_string())
    );

    for cookie in [&member_cookie, &other_cookie, &left_cookie] {
        assert_eq!(
            fixture.list_space_members(cookie, space_id).await.status(),
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        fixture
            .list_space_members(&root_cookie, "not-a-space")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .get("/api/space/members", &format!("{address}.{DOMAIN}"), None,)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn an_owner_removes_one_member_without_touching_other_spaces() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner");
    let owner_id: Id = owner["id"].as_str().expect("the Owner id").parse().unwrap();
    let first = fixture.create_space(&root_cookie, "Remove First").await;
    let second = fixture.create_space(&root_cookie, "Keep Second").await;
    let first_id = first["id"].as_str().expect("the first Space id");
    let first_address = first["address"].as_str().expect("the first address");
    let second_id = second["id"].as_str().expect("the second Space id");
    let second_address = second["address"].as_str().expect("the second address");

    let (member, member_cookie) = fixture
        .account_cookie_named("removed@example.com", "Removed Member", 2)
        .await;
    let (successor, successor_cookie) = fixture
        .account_cookie_named("successor@example.com", "Successor", 1)
        .await;
    let (outsider, outsider_cookie) = fixture
        .account_cookie_named("other-space@example.com", "Other Space", 1)
        .await;
    for (space_id, cookie) in [
        (first_id, &member_cookie),
        (second_id, &member_cookie),
        (first_id, &successor_cookie),
        (second_id, &outsider_cookie),
    ] {
        let invitation = fixture
            .create_space_invitation(&root_cookie, space_id)
            .await;
        let accepted = fixture
            .accept_space_invitation(cookie, &space_invitation_token(&invitation))
            .await;
        assert_eq!(accepted.status(), StatusCode::OK);
    }
    let (first_host, first_cookie) = fixture
        .enter_space(&member_cookie, first_id, first_address)
        .await;
    let (second_host, second_cookie) = fixture
        .enter_space(&member_cookie, second_id, second_address)
        .await;
    let (_, successor_space_cookie) = fixture
        .enter_space(&successor_cookie, first_id, first_address)
        .await;
    let (_, outsider_space_cookie) = fixture
        .enter_space(&outsider_cookie, second_id, second_address)
        .await;
    let mut socket = authenticated_space_socket(&fixture, &first_host, &first_cookie).await;

    let entered = fixture
        .post(
            &format!("/api/host/spaces/{first_id}/enter"),
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    assert_eq!(entered.status(), StatusCode::OK);
    let old_handoff = entered.json::<Value>().await.expect("an old handoff");
    let old_handoff = reqwest::Url::parse(old_handoff["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let before = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Member before removal");
    let root_sessions = fixture
        ._running
        .hosting
        .cp
        .store()
        .session_ids(member.id)
        .await
        .expect("the root Sessions");

    assert_eq!(
        fixture
            .remove_space_member(&root_cookie, first_id, owner_id)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .remove_space_member(&member_cookie, first_id, successor.id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .remove_space_member(&root_cookie, first_id, outsider.id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .remove_space_member(&root_cookie, first_id, Id::new())
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let stale_invitation = fixture
        .create_space_invitation(&root_cookie, first_id)
        .await;
    let removed = fixture
        .remove_space_member(&root_cookie, first_id, member.id)
        .await;
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        fixture
            .accept_space_invitation(&member_cookie, &space_invitation_token(&stale_invitation))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_space_session_revoked(&mut socket).await;
    assert_eq!(
        fixture
            .list_space_members(&member_cookie, first_id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{first_id}/enter"),
                DOMAIN,
                Some(&member_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .get("/api/me", &first_host, Some(&first_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let old_code = old_handoff
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("the old code");
    let refused = fixture
        .get(&format!("/__auth?code={old_code}"), &first_host, None)
        .await;
    assert!(refused.status().is_redirection());
    assert!(
        refused
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("auth=failed"))
    );

    assert_eq!(
        fixture
            .get("/api/me", &second_host, Some(&second_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .get("/api/me", &second_host, Some(&outsider_space_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .get("/api/me", &first_host, Some(&successor_space_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{second_id}/enter"),
                DOMAIN,
                Some(&member_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::OK
    );
    let after = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Member after removal");
    assert_eq!(after["space_quota"], before["space_quota"]);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .session_ids(member.id)
            .await
            .expect("the root Sessions after removal"),
        root_sessions
    );
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&root_cookie))
            .await
            .status(),
        StatusCode::OK
    );

    let listed = fixture.list_space_members(&root_cookie, first_id).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = listed.json::<Value>().await.expect("the remaining Members");
    let members = listed["members"].as_array().expect("Members");
    assert_eq!(members.len(), 2);
    assert_eq!(members[0]["account_id"], owner["id"]);
    assert_eq!(members[1]["account_id"], successor.id.to_string());
    assert_eq!(
        fixture
            .remove_space_member(&root_cookie, first_id, member.id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    let reinvitation = fixture
        .create_space_invitation(&root_cookie, first_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&reinvitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the new handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (_, new_cookie) = fixture.exchange_handoff(&handoff, first_address).await;
    assert_eq!(
        fixture
            .get("/api/me", &first_host, Some(&new_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .get("/api/me", &first_host, Some(&first_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fixture
            .get("/api/me", &second_host, Some(&second_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    let listed = fixture.list_space_members(&root_cookie, first_id).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = listed.json::<Value>().await.expect("the restored roster");
    assert!(
        listed["members"]
            .as_array()
            .expect("Members")
            .iter()
            .any(|entry| entry["account_id"] == member.id.to_string())
    );
}

#[tokio::test]
async fn concurrent_removals_are_safe_and_revoke_access_before_cleanup_finishes() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture
        .create_space(&root_cookie, "Concurrent Remove")
        .await;
    let space_id = space["id"].as_str().expect("the Space id").to_owned();
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture
        .account_cookie_named("concurrent-remove@example.com", "Concurrent Remove", 1)
        .await;
    let invitation = fixture
        .create_space_invitation(&root_cookie, &space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&invitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let member_local = {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .get(&space_key)
            .cloned()
            .expect("the open Space");
        runtime
            .server
            .identity
            .delegated_account(
                neha_space::server::DELEGATED_ISSUER,
                &fixture._running.hosting.cp.subject(space_key, member.id),
            )
            .await
            .expect("the Member identity")
            .expect("the local Member")
    };
    let pause = neha_space::server::test_support::pause_member_leave(member_local.id);
    let (owner_host, owner_space_cookie) =
        fixture.enter_space(&root_cookie, &space_id, address).await;
    let path = format!("/api/space/members/{}/remove", member_local.id);
    let first = {
        let client = fixture.client.clone();
        let base = fixture.base.clone();
        let host = owner_host.clone();
        let cookie = owner_space_cookie.clone();
        let path = path.clone();
        tokio::spawn(async move {
            client
                .post(format!("{base}{path}"))
                .header(reqwest::header::HOST, host)
                .header(reqwest::header::COOKIE, cookie)
                .json(&json!({}))
                .send()
                .await
                .expect("the first removal")
        })
    };
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .expect("the removal pauses inside Space cleanup");
    let spaces = fixture
        .get("/api/host/spaces", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Member's remaining Spaces");
    assert_eq!(
        fixture
            .list_space_members(&member_cookie, &space_id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        spaces["spaces"]
            .as_array()
            .expect("Spaces")
            .iter()
            .all(|space| space["id"] != space_id)
    );
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let second = {
        let client = fixture.client.clone();
        let base = fixture.base.clone();
        let host = owner_host.clone();
        let cookie = owner_space_cookie.clone();
        tokio::spawn(async move {
            client
                .post(format!("{base}{path}"))
                .header(reqwest::header::HOST, host)
                .header(reqwest::header::COOKIE, cookie)
                .json(&json!({}))
                .send()
                .await
                .expect("the second removal")
        })
    };
    pause.release();
    let first = first.await.expect("the first removal task");
    let second = second.await.expect("the second removal task");
    let mut statuses = [first.status(), second.status()];
    statuses.sort_by_key(|status| status.as_u16());
    assert_eq!(statuses, [StatusCode::NO_CONTENT, StatusCode::NOT_FOUND]);
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{space_id}/enter"),
                DOMAIN,
                Some(&member_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&root_cookie))
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_member_leaves_one_space_without_revoking_other_spaces() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let first = fixture.create_space(&root_cookie, "Leave First").await;
    let second = fixture.create_space(&root_cookie, "Keep Second").await;
    let first_id = first["id"].as_str().expect("the first Space id");
    let first_address = first["address"].as_str().expect("the first address");
    let second_id = second["id"].as_str().expect("the second Space id");
    let second_address = second["address"].as_str().expect("the second address");
    let first_key: Id = first_id.parse().expect("the first Space key");
    let second_key: Id = second_id.parse().expect("the second Space key");

    let (member, member_cookie) = fixture.account_cookie("leaving@example.com", 2).await;
    let (outsider, outsider_cookie) = fixture.account_cookie("outsider@example.com", 1).await;
    let before = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Member before leaving");
    let root_sessions = fixture
        ._running
        .hosting
        .cp
        .store()
        .session_ids(member.id)
        .await
        .expect("the root Sessions");

    let first_invitation = fixture
        .create_space_invitation(&root_cookie, first_id)
        .await;
    let first_token = space_invitation_token(&first_invitation);
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &first_token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the first handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (first_host, first_cookie) = fixture.exchange_handoff(&handoff, first_address).await;

    let second_invitation = fixture
        .create_space_invitation(&root_cookie, second_id)
        .await;
    let second_token = space_invitation_token(&second_invitation);
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &second_token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the second handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (second_host, second_cookie) = fixture.exchange_handoff(&handoff, second_address).await;

    let mut old_handoffs = Vec::new();
    for _ in 0..2 {
        let entered = fixture
            .post(
                &format!("/api/host/spaces/{first_id}/enter"),
                DOMAIN,
                Some(&member_cookie),
                json!({}),
            )
            .await;
        assert_eq!(entered.status(), StatusCode::OK);
        let entered = entered.json::<Value>().await.expect("an unused handoff");
        old_handoffs.push(
            reqwest::Url::parse(entered["url"].as_str().expect("a handoff URL"))
                .expect("a handoff URL"),
        );
    }
    let mut socket = authenticated_space_socket(&fixture, &first_host, &first_cookie).await;

    let owner_leave = fixture
        .post(
            &format!("/api/host/spaces/{first_id}/leave"),
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(owner_leave.status(), StatusCode::FORBIDDEN);
    let outsider_leave = fixture
        .post(
            &format!("/api/host/spaces/{first_id}/leave"),
            DOMAIN,
            Some(&outsider_cookie),
            json!({}),
        )
        .await;
    assert_eq!(outsider_leave.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(first_key, outsider.id)
            .await
            .expect("the outsider Membership"),
        None
    );
    let wrong_origin = fixture
        .client
        .post(format!("{}/api/host/spaces/{first_id}/leave", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, "https://evil.test")
        .header(reqwest::header::COOKIE, &member_cookie)
        .json(&json!({}))
        .send()
        .await
        .expect("the cross-origin leave");
    assert_eq!(wrong_origin.status(), StatusCode::FORBIDDEN);

    let path = format!("/api/host/spaces/{first_id}/leave");
    let (first_leave, second_leave) = tokio::join!(
        fixture.post(&path, DOMAIN, Some(&member_cookie), json!({})),
        fixture.post(&path, DOMAIN, Some(&member_cookie), json!({}))
    );
    assert_eq!(first_leave.status(), StatusCode::NO_CONTENT);
    assert_eq!(second_leave.status(), StatusCode::NO_CONTENT);
    assert_space_session_revoked(&mut socket).await;

    assert_eq!(
        fixture
            .get("/api/me", &first_host, Some(&first_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fixture
            .get("/api/me", &second_host, Some(&second_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{first_id}/enter"),
                DOMAIN,
                Some(&member_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let old_handoff = old_handoffs[0]
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("the old code");
    let refused = fixture
        .get(&format!("/__auth?code={old_handoff}"), &first_host, None)
        .await;
    assert!(refused.status().is_redirection());
    assert!(
        refused
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("auth=failed"))
    );

    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the remaining Spaces");
    let spaces = listed["spaces"].as_array().expect("Spaces");
    assert_eq!(spaces.len(), 1);
    assert_eq!(spaces[0]["id"], second_id);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(first_key, member.id)
            .await
            .expect("the left Membership"),
        None
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .session_ids(member.id)
            .await
            .expect("the root Sessions after leaving"),
        root_sessions
    );
    let after = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Member after leaving");
    assert_eq!(after["space_quota"], before["space_quota"]);

    let database = format!(
        "sqlite:{}",
        fixture._directory.path().join("host/host.db").display()
    );
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&database)
        .await
        .expect("the host database");
    let left: Option<i64> = sqlx::query_scalar(
        "SELECT left_at FROM space_members WHERE space_id = ? AND account_id = ?",
    )
    .bind(first_id)
    .bind(member.id.to_string())
    .fetch_one(&pool)
    .await
    .expect("the retained Membership");
    assert!(left.is_some());
    let cleaned: Option<i64> = sqlx::query_scalar(
        "SELECT cleanup_completed_at FROM space_members WHERE space_id = ? AND account_id = ?",
    )
    .bind(first_id)
    .bind(member.id.to_string())
    .fetch_one(&pool)
    .await
    .expect("the cleanup marker");
    assert!(cleaned.is_some());
    let first_sessions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_sessions WHERE space_id = ? AND account_id = ?",
    )
    .bind(first_id)
    .bind(member.id.to_string())
    .fetch_one(&pool)
    .await
    .expect("the first Space sessions");
    let second_sessions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_sessions WHERE space_id = ? AND account_id = ?",
    )
    .bind(second_id)
    .bind(member.id.to_string())
    .fetch_one(&pool)
    .await
    .expect("the second Space sessions");
    assert_eq!(first_sessions, 0);
    assert_eq!(second_sessions, 1);
    pool.close().await;

    let reinvitation = fixture
        .create_space_invitation(&root_cookie, first_id)
        .await;
    let reinvited = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&reinvitation))
        .await;
    assert_eq!(reinvited.status(), StatusCode::OK);
    let reinvited = reinvited.json::<Value>().await.expect("the new handoff");
    let handoff = reqwest::Url::parse(reinvited["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (_, new_first_cookie) = fixture.exchange_handoff(&handoff, first_address).await;
    assert_eq!(
        fixture
            .get("/api/me", &first_host, Some(&new_first_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .get("/api/me", &first_host, Some(&first_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let old_handoff = old_handoffs[1]
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("the second old code");
    let still_refused = fixture
        .get(&format!("/__auth?code={old_handoff}"), &first_host, None)
        .await;
    assert!(still_refused.status().is_redirection());
    assert!(
        still_refused
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("auth=failed"))
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(first_key, member.id)
            .await
            .expect("the restored Membership")
            .as_deref(),
        Some("member")
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(second_key, member.id)
            .await
            .expect("the untouched Membership")
            .as_deref(),
        Some("member")
    );

    let successor_invitation = fixture
        .create_space_invitation(&root_cookie, first_id)
        .await;
    let accepted = fixture
        .accept_space_invitation_named(
            &outsider_cookie,
            &space_invitation_token(&successor_invitation),
            Some("Outsider"),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted
        .json::<Value>()
        .await
        .expect("the successor handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    fixture.exchange_handoff(&handoff, first_address).await;
    let (group, member_local, outsider_local) = {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .get(&first_key)
            .cloned()
            .expect("the restored Space");
        let server = &runtime.server;
        let member_local = server
            .identity
            .delegated_account(
                neha_space::server::DELEGATED_ISSUER,
                &fixture._running.hosting.cp.subject(first_key, member.id),
            )
            .await
            .expect("the restored Member identity")
            .expect("the restored local Member");
        let outsider_local = server
            .identity
            .delegated_account(
                neha_space::server::DELEGATED_ISSUER,
                &fixture._running.hosting.cp.subject(first_key, outsider.id),
            )
            .await
            .expect("the successor identity")
            .expect("the local successor");
        let group = execute_test_command(
            server,
            &member_local,
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Second Membership".to_owned(),
                users: Vec::new(),
                bots: Vec::new(),
                public: false,
            }),
        )
        .await
        .expect("the second Membership's Group")["group"]
            .as_str()
            .expect("the Group id")
            .parse::<Id>()
            .expect("a Group identifier");
        execute_test_command(
            server,
            &member_local,
            CommandCall::GroupMemberAdd {
                group,
                member: neha::record::GroupMemberRef::User {
                    id: outsider_local.id,
                },
            },
        )
        .await
        .expect("the Group successor");
        (group, member_local, outsider_local)
    };
    let second_leave = fixture
        .post(
            &format!("/api/host/spaces/{first_id}/leave"),
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    assert_eq!(second_leave.status(), StatusCode::NO_CONTENT);
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&first_key)
        .cloned()
        .expect("the Space after the second leave");
    let state = runtime.server.state.read().unwrap();
    assert!(!state.users.contains_key(&member_local.id));
    assert_eq!(state.groups[&group].owner, outsider_local.id);
    assert!(!state.groups[&group].members.iter().any(|member| {
        member.member
            == neha::record::GroupMemberRef::User {
                id: member_local.id,
            }
    }));
}

#[tokio::test]
async fn leaving_disposes_member_resources_and_replays_the_same_state() {
    member_departure_disposes_resources_and_replays_the_same_state(false).await;
}

#[tokio::test]
async fn removing_disposes_member_resources_and_replays_the_same_state() {
    member_departure_disposes_resources_and_replays_the_same_state(true).await;
}

#[tokio::test]
async fn an_unreadable_space_directory_refuses_leave_without_revoking_membership() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Retry Leave").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture.account_cookie("retry-leave@example.com", 1).await;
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
    fixture.exchange_handoff(&handoff, address).await;

    let path = fixture._running.hosting.space_path(space_key);
    let backup = path.with_extension("backup");
    drop(
        fixture
            ._running
            .hosting
            .spaces
            .write()
            .await
            .remove(&space_key),
    );
    drop(
        fixture
            ._running
            .hosting
            .opening
            .lock()
            .await
            .remove(&space_key),
    );
    std::fs::rename(&path, &backup).expect("move the Space home aside");
    std::fs::write(&path, b"not a directory").expect("block the Space open");

    let failed = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/leave"),
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    let failed_status = failed.status();
    let failed_body = failed.text().await.expect("the response body");
    assert_eq!(
        failed_status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{failed_body}"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&failed_body).expect("JSON body"),
        json!({
            "code": "space_directory_unavailable",
            "message": "the Space directory is unavailable; try again",
        })
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, member.id)
            .await
            .expect("the retained Membership")
            .as_deref(),
        Some("member"),
        "an unverifiable directory must not revoke the Host Membership"
    );

    std::fs::remove_file(&path).expect("remove the blocking file");
    std::fs::rename(&backup, &path).expect("restore the Space home");
    let retried = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/leave"),
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    assert_eq!(retried.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, member.id)
            .await
            .expect("the left Membership"),
        None
    );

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
    fixture.exchange_handoff(&handoff, address).await;

    let database = format!(
        "sqlite:{}",
        fixture._directory.path().join("host/host.db").display()
    );
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&database)
        .await
        .expect("the host database");
    let left: Option<i64> = sqlx::query_scalar(
        "SELECT left_at FROM space_members WHERE space_id = ? AND account_id = ?",
    )
    .bind(space_id)
    .bind(member.id.to_string())
    .fetch_one(&pool)
    .await
    .expect("the Membership history");
    assert!(left.is_none(), "the re-invitation starts a new Membership");
    let cleaned: Option<i64> = sqlx::query_scalar(
        "SELECT cleanup_completed_at FROM space_members WHERE space_id = ? AND account_id = ?",
    )
    .bind(space_id)
    .bind(member.id.to_string())
    .fetch_one(&pool)
    .await
    .expect("the cleanup marker");
    assert!(
        cleaned.is_none(),
        "the re-invitation starts a new cleanup generation"
    );
    pool.close().await;
}

#[tokio::test]
async fn leaving_a_disabled_space_defers_cleanup_without_starting_it() {
    let worker_calls = Arc::new(Mutex::new(0_usize));
    let recorded = Arc::clone(&worker_calls);
    let supervisor = Router::new()
        .route(
            "/v1/workers",
            post(move || {
                let recorded = Arc::clone(&recorded);
                async move {
                    *recorded.lock().unwrap() += 1;
                    StatusCode::NO_CONTENT
                }
            }),
        )
        .route(
            "/v1/spaces/{space_id}/workers",
            delete(|| async { StatusCode::NO_CONTENT }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Supervisor listener");
    let address = listener.local_addr().expect("a Supervisor address");
    let supervisor_task = tokio::spawn(async move {
        let _ = axum::serve(listener, supervisor).await;
    });
    let config = neha_supervisor_client::WorkerConfig::for_test(
        format!("http://{address}"),
        "supervisor-token",
        false,
        Duration::from_secs(600),
    );
    let fixture = Fixture::builder().worker_config(config).start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Disabled Leave").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let space_address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture
        .account_cookie("disabled-leave@example.com", 1)
        .await;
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
    fixture.exchange_handoff(&handoff, space_address).await;
    let member_local = {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .get(&space_key)
            .cloned()
            .expect("the open Space");
        let server = &runtime.server;
        let local = server
            .identity
            .delegated_account(
                neha_space::server::DELEGATED_ISSUER,
                &fixture._running.hosting.cp.subject(space_key, member.id),
            )
            .await
            .expect("the Member identity")
            .expect("the local Member");
        let computer = Id::new();
        let workspace = fixture._running.hosting.cp.root().join(
            neha_space::server::test_support::workspace_path_for_test(
                Some(&space_key.to_string()),
                computer,
            ),
        );
        std::fs::create_dir_all(&workspace).expect("the Workspace");
        neha_space::commands::test_support::commit_append_for_test(
            &server.store,
            local.id,
            Id::new(),
            "disabled-leave-computer".to_owned(),
            vec![neha::record::EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(local.id),
                json!({
                    "computer": computer,
                    "owner": local.id,
                    "kind": "hosted",
                    "workspace": workspace,
                    "name": "Disabled Desktop",
                    "sharing": "exclusive",
                    "space": false,
                }),
            )],
            None,
            None,
        )
        .await
        .expect("the Hosted Computer");
        local
    };
    let disabled = fixture
        .patch(
            &format!("/api/host/admin/spaces/{space_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::OK);
    assert!(
        !fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .contains_key(&space_key)
    );
    let calls_before = *worker_calls.lock().unwrap();
    let left = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/leave"),
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    assert_eq!(left.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        left.json::<Value>().await.expect("the deferred cleanup"),
        json!({
            "code": "cleanup_pending",
            "message": "you have left this Space; cleanup will finish in the background",
        })
    );
    assert_eq!(*worker_calls.lock().unwrap(), calls_before);
    assert!(
        !fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .contains_key(&space_key)
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, member.id)
            .await
            .expect("the left Membership"),
        None
    );
    let restored = fixture
        .patch(
            &format!("/api/host/admin/spaces/{space_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": false}),
        )
        .await;
    assert_eq!(restored.status(), StatusCode::OK);
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_key)
        .cloned()
        .expect("the restored Space");
    assert!(
        !runtime
            .server
            .state
            .read()
            .unwrap()
            .users
            .contains_key(&member_local.id)
    );
    assert!(
        runtime
            .server
            .state
            .read()
            .unwrap()
            .computers
            .values()
            .all(|computer| { computer.owner != member_local.id })
    );
    supervisor_task.abort();
}

#[tokio::test]
async fn a_page_made_private_during_leave_is_not_transferred() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Page Race").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture.account_cookie("page-race@example.com", 1).await;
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
    fixture.exchange_handoff(&handoff, address).await;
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
    let (member_local, page) = {
        let member_local = server
            .identity
            .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
            .await
            .expect("the Member identity")
            .expect("the local Member");
        let computer = Id::new();
        neha_space::commands::test_support::commit_append_for_test(
            &server.store,
            member_local.id,
            Id::new(),
            "page-race-computer".to_owned(),
            vec![neha::record::EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(member_local.id),
                json!({
                    "computer": computer,
                    "owner": member_local.id,
                    "kind": "local",
                    "workspace": "/tmp/page-race",
                    "name": "Laptop",
                    "sharing": "shared",
                    "space": false,
                }),
            )],
            None,
            None,
        )
        .await
        .expect("the Local Computer");
        let bot = execute_test_command(
            &server,
            &member_local,
            CommandCall::BotCreate(neha::surface::BotCreate {
                description: None,
                name: "Page Bot".to_owned(),
                computer: Some(neha::surface::BotComputer::Id(computer)),
                thinking: None,
                model: None,
                picture: None,

                instructions: None,
            }),
        )
        .await
        .expect("the Bot");
        let bot_id: Id = bot["bot"]["id"].as_str().unwrap().parse().unwrap();
        let chat_id: Id = bot["chat"]["id"].as_str().unwrap().parse().unwrap();
        let page = Id::new();
        append_test_page(&server, bot_id, chat_id, member_local.id, page, "Race").await;
        execute_test_command(
            &server,
            &member_local,
            CommandCall::PageSharing {
                page,
                access: neha::record::PageAccess::Space,
            },
        )
        .await
        .expect("the shared Page");
        (member_local, page)
    };
    let pause = neha_space::server::test_support::pause_page_transfer(member_local.id);
    let leaving_server = Arc::clone(&server);
    let leaving =
        tokio::spawn(async move { leaving_server.remove_delegated_member(&subject, 1).await });
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .expect("the leave pauses before Page transfer");
    execute_test_command(
        &server,
        &member_local,
        CommandCall::PageSharing {
            page,
            access: neha::record::PageAccess::OwnerOnly,
        },
    )
    .await
    .expect("the Page becomes private");
    pause.release();
    leaving
        .await
        .expect("the leave task")
        .expect("the leave finishes");
    assert!(
        server
            .store
            .reader()
            .page_by_id(page)
            .await
            .unwrap()
            .is_none(),
        "the Page leaves the projection with its owner"
    );
}

#[tokio::test]
async fn departure_previews_count_the_members_resources_without_names() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Impact").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture.account_cookie("impact@example.com", 1).await;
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
    let (space_host, member_space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let (owner_host, owner_space_cookie) =
        fixture.enter_space(&root_cookie, space_id, address).await;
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
    let member_local = server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
        .await
        .expect("the Member identity")
        .expect("the local Member");
    let owner_local = server
        .identity
        .owner_account()
        .await
        .expect("the Owner identity")
        .expect("the local Owner");
    let computer = Id::new();
    neha_space::commands::test_support::commit_append_for_test(
        &server.store,
        member_local.id,
        Id::new(),
        "impact-computer".to_owned(),
        vec![neha::record::EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(member_local.id),
            json!({
                "computer": computer,
                "owner": member_local.id,
                "kind": "local",
                "workspace": "/tmp/impact",
                "name": "Secret Computer",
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
        &member_local,
        CommandCall::BotCreate(neha::surface::BotCreate {
            description: None,
            name: "Secret Bot".to_owned(),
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
    // The member owns only this Bot, so it is their built-in Primary Bot and
    // the share command refuses a one-to-one share; seed the historical
    // shared access an earlier release recorded instead.
    neha_space::commands::test_support::commit_append_for_test(
        &server.store,
        member_local.id,
        Id::new(),
        "share-secret-bot".to_owned(),
        vec![neha::record::EventDraft::new(
            EventKind::BotAccessChanged,
            Author::User(member_local.id),
            json!({"bot": bot, "access": {"kind": "everyone"}}),
        )],
        None,
        None,
    )
    .await
    .expect("the shared Bot");
    let shared_page = Id::new();
    append_test_page(
        &server,
        bot,
        chat,
        member_local.id,
        shared_page,
        "Secret Shared Page",
    )
    .await;
    execute_test_command(
        &server,
        &member_local,
        CommandCall::PageSharing {
            page: shared_page,
            access: neha::record::PageAccess::Space,
        },
    )
    .await
    .expect("the shared Page");
    let private_page = Id::new();
    append_test_page(
        &server,
        bot,
        chat,
        member_local.id,
        private_page,
        "Secret Private Page",
    )
    .await;
    let group = execute_test_command(
        &server,
        &member_local,
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            description: None,
            name: "Secret Group".to_owned(),
            users: vec![owner_local.id],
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
        "impact-standing".to_owned(),
        bot,
        group,
        owner_local.id,
        "Secret Standing".to_owned(),
        neha::record::AutomationTrigger::Schedule(neha::record::AutomationSchedule {
            every_seconds: Some(300),
            ..Default::default()
        }),
        "Keep this private".to_owned(),
        "UTC".to_owned(),
    )
    .await
    .expect("the other Member's Automation");
    let owner_chat = execute_test_command(&server, &owner_local, CommandCall::ChatOpen { bot })
        .await
        .expect("the Owner Chat")["chat"]["id"]
        .as_str()
        .expect("the Chat id")
        .parse::<Id>()
        .expect("a Chat identifier");
    let chat_work = neha_space::server::test_support::create_automation_for_test(
        &server,
        Id::new(),
        "impact-chat-standing".to_owned(),
        bot,
        owner_chat,
        owner_local.id,
        "Private Standing".to_owned(),
        neha::record::AutomationTrigger::Schedule(neha::record::AutomationSchedule {
            every_seconds: Some(300),
            ..Default::default()
        }),
        "Keep this private too".to_owned(),
        "UTC".to_owned(),
    )
    .await
    .expect("the Chat Automation");
    assert!(server.state.read().unwrap().automation.contains_key(&work));

    let leave = fixture
        .get(
            &format!("/api/host/spaces/{space_id}/leave-impact"),
            DOMAIN,
            Some(&member_cookie),
        )
        .await;
    assert_eq!(leave.status(), StatusCode::OK);
    let leave_text = leave.text().await.expect("the leave impact");
    let leave: Value = serde_json::from_str(&leave_text).expect("leave impact JSON");
    assert_eq!(leave["owned_bots"], json!(1));
    assert_eq!(leave["shared_bots"], json!(1));
    assert_eq!(leave["shared_pages_to_archive"], json!(1));
    assert_eq!(leave["private_pages_deleted"], json!(1));
    assert_eq!(leave["groups_needing_successor"], json!(1));
    assert_eq!(leave["affected_other_automations"], json!(2));

    let remove = fixture
        .get(
            &format!("/api/space/members/{}/remove-impact", member_local.id),
            &owner_host,
            Some(&owner_space_cookie),
        )
        .await;
    assert_eq!(remove.status(), StatusCode::OK);
    assert_eq!(remove.json::<Value>().await.expect("remove impact"), leave);
    let refused = fixture
        .get(
            &format!("/api/space/members/{}/remove-impact", member_local.id),
            &space_host,
            Some(&member_space_cookie),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::NOT_FOUND);
    for name in [
        "Secret Bot",
        "Secret Shared Page",
        "Secret Private Page",
        "Secret Group",
    ] {
        assert!(!leave_text.contains(name), "the preview names {name}");
    }

    server
        .remove_delegated_member(&subject, 1)
        .await
        .expect("the Member cleanup");
    {
        let state = server.state.read().unwrap();
        assert!(!state.automation.contains_key(&work));
        assert!(!state.automation.contains_key(&chat_work));
    }
    let messages = server
        .store
        .reader()
        .messages_after(group, None, neha::seq::Seq::ZERO, None)
        .await
        .expect("group messages");
    let notice = messages
        .iter()
        .find(|message| {
            message.text.contains(
                "An Automation you created stopped because its Bot's owner left this Space.",
            )
        })
        .expect("the affected creator is told");
    assert!(notice.mentions.is_empty());
    assert_eq!(notice.chat, group);
    let events = server
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 2000)
        .await
        .expect("the record")
        .events;
    for stopped in [work, chat_work] {
        assert!(events.iter().any(|event| {
            event.kind == EventKind::AutomationStopped
                && event.data["work"].as_str() == Some(&stopped.to_string())
        }));
    }
}

#[tokio::test]
async fn a_left_members_existing_computer_channel_stops_on_its_next_frame() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Channel Leave").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture.account_cookie("channel-leave@example.com", 1).await;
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
    let (space_host, _) = fixture.exchange_handoff(&handoff, address).await;
    let (computer, token) = {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .get(&space_key)
            .cloned()
            .expect("the open Space");
        let server = &runtime.server;
        let local = server
            .identity
            .delegated_account(
                neha_space::server::DELEGATED_ISSUER,
                &fixture._running.hosting.cp.subject(space_key, member.id),
            )
            .await
            .expect("the Member identity")
            .expect("the local Member");
        let pairing = server
            .identity
            .begin_pairing(
                "Laptop",
                "/tmp/channel-leave",
                "channel-token",
                "poll-secret",
            )
            .await
            .expect("the pairing");
        let added = execute_test_command(
            server,
            &local,
            CommandCall::ComputerAdd {
                code: pairing.code,
                grant_primary: None,
            },
        )
        .await
        .expect("the Local Computer");
        let computer: Id = added["id"].as_str().unwrap().parse().unwrap();
        (computer, "channel-token".to_owned())
    };
    let mut request = format!(
        "ws://{}/api/computer/socket",
        fixture.base.trim_start_matches("http://")
    )
    .into_client_request()
    .expect("a Computer socket request");
    request
        .headers_mut()
        .insert("host", space_host.parse().expect("the Space host"));
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {token}")
            .parse()
            .expect("the Computer token"),
    );
    let (mut device, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("the Computer channel");
    let hello = neha_computer::channel::DeviceFrame::Hello {
        app_control_driver: Default::default(),
        version: neha_computer::channel::CHANNEL_VERSION,
        min_version: None,
        computer: computer.to_string(),
        workspace: "/tmp/channel-leave".to_owned(),
        sandbox: true,
        supports_screen: None,
        supports_local_viewing: false,
        supports_local_control: false,
        supports_app_control: false,
        supports_text_input: true,
        supports_horizontal_wheel: true,
        supports_app_scroll_target: true,
        os: Some(neha_computer::channel::PlatformOs::Linux),
        permissions: vec![],
        read_isolation: None,
        supports_grants: Some(neha_space::computer_link::AccessCapabilities::SUPPORTED.grants),
        supports_full_access: Some(
            neha_space::computer_link::AccessCapabilities::SUPPORTED.full_access,
        ),
        supports_cwd: Some(neha_space::computer_link::AccessCapabilities::SUPPORTED.supports_cwd),
        path_style: Some(neha_space::computer_link::AccessCapabilities::SUPPORTED.path_style),
        origin: None,
        connection: None,
        mcp_servers: vec![],
        mcp_error: None,
        office_python: None,
        app_version: None,
        build_id: None,
        target_triple: None,
        update_capability: None,
        capabilities: Vec::new(),
        max_background_processes: None,
        max_background_processes_pinned: None,
        desktop_auto_install: None,
        desktop_power: None,
    };
    device
        .send(Message::Text(serde_json::to_string(&hello).unwrap().into()))
        .await
        .expect("the Computer hello");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let Some(Ok(Message::Text(text))) = device.next().await else {
                panic!("the Computer channel closed before Welcome");
            };
            if serde_json::from_str::<neha_computer::channel::HostFrame>(text.as_str()).is_ok_and(
                |frame| matches!(frame, neha_computer::channel::HostFrame::Welcome { .. }),
            ) {
                break;
            }
        }
    })
    .await
    .expect("the Computer Welcome");
    fixture
        ._running
        .hosting
        .cp
        .spaces()
        .leave_space(space_key, member.id)
        .await
        .expect("the Membership leaves");
    device
        .send(Message::Text(
            serde_json::to_string(&neha_computer::channel::DeviceFrame::Pong)
                .unwrap()
                .into(),
        ))
        .await
        .expect("the next Computer frame");
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(message)) = device.next().await {
            if matches!(message, Message::Close(_)) {
                return;
            }
        }
    })
    .await
    .expect("the departed Member's Computer channel closes");
}

#[tokio::test]
async fn a_queued_run_ends_instead_of_spinning_after_its_member_leaves() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Queue Leave").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture.account_cookie("queue-leave@example.com", 1).await;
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
    fixture.exchange_handoff(&handoff, address).await;
    let (run, bot, messages_before) = {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .get(&space_key)
            .cloned()
            .expect("the open Space");
        let server = &runtime.server;
        let local = server
            .identity
            .delegated_account(
                neha_space::server::DELEGATED_ISSUER,
                &fixture._running.hosting.cp.subject(space_key, member.id),
            )
            .await
            .expect("the Member identity")
            .expect("the local Member");
        let pairing = server
            .identity
            .begin_pairing("Laptop", "/tmp/queue-leave", "queue-token", "poll-secret")
            .await
            .expect("the pairing");
        let added = execute_test_command(
            server,
            &local,
            CommandCall::ComputerAdd {
                code: pairing.code,
                grant_primary: None,
            },
        )
        .await
        .expect("the Local Computer");
        let computer: Id = added["id"].as_str().unwrap().parse().unwrap();
        let created = execute_test_command(
            server,
            &local,
            CommandCall::BotCreate(neha::surface::BotCreate {
                description: None,
                name: "Queued".to_owned(),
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
        let mut request = format!(
            "ws://{}/api/computer/socket",
            fixture.base.trim_start_matches("http://")
        )
        .into_client_request()
        .expect("a Computer socket request");
        request
            .headers_mut()
            .insert("host", format!("{address}.{DOMAIN}").parse().unwrap());
        request
            .headers_mut()
            .insert("authorization", "Bearer queue-token".parse().unwrap());
        let (mut device, _) = tokio_tungstenite::connect_async(request)
            .await
            .expect("the Computer channel");
        let hello = neha_computer::channel::DeviceFrame::Hello {
            app_control_driver: Default::default(),
            version: neha_computer::channel::CHANNEL_VERSION,
            min_version: None,
            computer: computer.to_string(),
            workspace: "/tmp/queue-leave".to_owned(),
            sandbox: true,
            supports_screen: None,
            supports_local_viewing: false,
            supports_local_control: false,
            supports_app_control: false,
            supports_text_input: true,
            supports_horizontal_wheel: true,
            supports_app_scroll_target: true,
            os: Some(neha_computer::channel::PlatformOs::Linux),
            permissions: vec![],
            read_isolation: None,
            supports_grants: Some(neha_space::computer_link::AccessCapabilities::SUPPORTED.grants),
            supports_full_access: Some(
                neha_space::computer_link::AccessCapabilities::SUPPORTED.full_access,
            ),
            supports_cwd: Some(
                neha_space::computer_link::AccessCapabilities::SUPPORTED.supports_cwd,
            ),
            path_style: Some(neha_space::computer_link::AccessCapabilities::SUPPORTED.path_style),
            origin: None,
            connection: None,
            mcp_servers: vec![],
            mcp_error: None,
            office_python: None,
            app_version: None,
            build_id: None,
            target_triple: None,
            update_capability: None,
            capabilities: Vec::new(),
            max_background_processes: None,
            max_background_processes_pinned: None,
            desktop_auto_install: None,
            desktop_power: None,
        };
        device
            .send(Message::Text(serde_json::to_string(&hello).unwrap().into()))
            .await
            .expect("the Computer hello");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let Some(Ok(Message::Text(text))) = device.next().await else {
                    panic!("the Computer channel closed before Welcome");
                };
                if serde_json::from_str::<neha_computer::channel::HostFrame>(text.as_str())
                    .is_ok_and(|frame| {
                        matches!(frame, neha_computer::channel::HostFrame::Welcome { .. })
                    })
                {
                    break;
                }
            }
        })
        .await
        .expect("the Computer Welcome");
        tokio::time::timeout(Duration::from_secs(5), async {
            while !neha_space::server::test_support::links(server).online(computer) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the Computer channel is online");
        let run = Id::new();
        neha_space::commands::test_support::commit_append_for_test(
            &server.store,
            local.id,
            Id::new(),
            "queued-run".to_owned(),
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
                        // A quiet Watcher check must end without posting.
                        "quiet": true,
                    }),
                )
                .acting(local.id),
            ],
            None,
            None,
        )
        .await
        .expect("the queued Run");
        fixture
            ._running
            .hosting
            .cp
            .spaces()
            .leave_space(space_key, member.id)
            .await
            .expect("the Membership leaves");
        let run_view = server.state.read().unwrap().runs[&run].clone();
        let resumed =
            neha_space::server::test_support::resume_run_for_test(server, &run_view, false).await;
        assert!(
            matches!(resumed, Err(ref error) if error.code() == neha::error::ErrorCode::Forbidden)
        );
        // The member leaving took their Local Computer with it. Close the
        // channel first, so the pump sees the Run's Computer offline before it
        // selects the queue; that is the order a loaded machine reaches, and
        // the Run must end in it too.
        drop(device);
        tokio::time::timeout(Duration::from_secs(10), async {
            while neha_space::server::test_support::links(server).online(computer) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the Computer channel closes with its member");
        let messages_before = server
            .store
            .reader()
            .messages_after(chat, None, neha::seq::Seq::ZERO, None)
            .await
            .unwrap()
            .len();
        neha_space::server::test_support::enqueue_bot_for_test(server, bot);
        (run, bot, messages_before)
    };
    // The Run ends once the pump finds nothing it can start, so the bound only
    // has to cover that wake, not the whole wait a starved machine adds.
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let done = fixture
                ._running
                .hosting
                .spaces
                .read()
                .await
                .get(&space_key)
                .cloned()
                .expect("the open Space")
                .server
                .store
                .reader()
                .run_by_id(run)
                .await
                .unwrap()
                .is_some_and(|run| run.status.is_terminal());
            if done {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the queued Run ends");
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_key)
        .cloned()
        .expect("the open Space");
    let ended_run = runtime
        .server
        .store
        .reader()
        .run_by_id(run)
        .await
        .unwrap()
        .expect("the ended Run is projected");
    let chat_messages = runtime
        .server
        .store
        .reader()
        .messages_after(ended_run.chat, None, neha::seq::Seq::ZERO, None)
        .await
        .unwrap();
    let (status, started, kept_bot, messages) = {
        let state = runtime.server.state.read().unwrap();
        (
            ended_run.status,
            ended_run.started,
            state.bots.contains_key(&bot),
            chat_messages.len(),
        )
    };
    assert_eq!(status, neha_record::state::RunStatus::Failed);
    assert!(started.is_none());
    assert!(kept_bot);
    // A quiet check posts nothing: its failure is the Run's end alone.
    assert_eq!(messages, messages_before);
    let record = runtime
        .server
        .store
        .reader()
        .events_from(Seq::ZERO, 1000)
        .await
        .expect("the Space record");
    let ended = record
        .events
        .iter()
        .find(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(run))
        .expect("the queued Run's end");
    assert!(
        ended.data["reply"].is_null(),
        "a quiet check's failure names no reply"
    );
    assert!(
        !record.events.iter().any(|event| {
            event.kind == EventKind::MessageAdded && event.data["run"] == json!(run)
        }),
        "a quiet check's failure posts no Message"
    );
}

#[tokio::test]
async fn leaving_cancels_a_shared_bots_started_run_before_resource_cleanup() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Run Leave").await;
    let space_id = space["id"].as_str().expect("the Space id").to_owned();
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (owner, owner_cookie) = fixture.account_cookie("run-owner@example.com", 1).await;
    let (other, other_cookie) = fixture
        .account_cookie_named("run-other@example.com", "Run Other", 1)
        .await;
    for (_, cookie) in [(&owner, &owner_cookie), (&other, &other_cookie)] {
        let invitation = fixture
            .create_space_invitation(&root_cookie, &space_id)
            .await;
        let accepted = fixture
            .accept_space_invitation(cookie, &space_invitation_token(&invitation))
            .await;
        assert_eq!(accepted.status(), StatusCode::OK);
        let accepted = accepted.json::<Value>().await.expect("the handoff");
        let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
            .expect("a handoff URL");
        fixture.exchange_handoff(&handoff, address).await;
    }
    let (run, bot, owner_local) = {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .get(&space_key)
            .cloned()
            .expect("the open Space");
        let server = &runtime.server;
        let owner_local = server
            .identity
            .delegated_account(
                neha_space::server::DELEGATED_ISSUER,
                &fixture._running.hosting.cp.subject(space_key, owner.id),
            )
            .await
            .expect("the Owner identity")
            .expect("the local Owner");
        let other_local = server
            .identity
            .delegated_account(
                neha_space::server::DELEGATED_ISSUER,
                &fixture._running.hosting.cp.subject(space_key, other.id),
            )
            .await
            .expect("the other identity")
            .expect("the local other User");
        let computer = Id::new();
        neha_space::commands::test_support::commit_append_for_test(
            &server.store,
            owner_local.id,
            Id::new(),
            "run-leave-computer".to_owned(),
            vec![neha::record::EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner_local.id),
                json!({
                    "computer": computer,
                    "owner": owner_local.id,
                    "kind": "local",
                    "workspace": "/tmp/run-leave",
                    "name": "Laptop",
                    "sharing": "shared",
                    "space": false,
                }),
            )],
            None,
            None,
        )
        .await
        .expect("the Local Computer");
        let created = execute_test_command(
            server,
            &owner_local,
            CommandCall::BotCreate(neha::surface::BotCreate {
                description: None,
                name: "Shared Run Bot".to_owned(),
                computer: Some(neha::surface::BotComputer::Id(computer)),
                thinking: None,
                model: None,
                picture: None,

                instructions: None,
            }),
        )
        .await
        .expect("the shared Bot");
        let bot: Id = created["bot"]["id"].as_str().unwrap().parse().unwrap();
        // The owner owns only this Bot, so it is their built-in Primary Bot;
        // seed the historical shared access an earlier release recorded.
        neha_space::commands::test_support::commit_append_for_test(
            &server.store,
            owner_local.id,
            Id::new(),
            "run-leave-share".to_owned(),
            vec![neha::record::EventDraft::new(
                EventKind::BotAccessChanged,
                Author::User(owner_local.id),
                json!({
                    "bot": bot,
                    "access": {"kind": "named", "users": [other_local.id]},
                }),
            )],
            None,
            None,
        )
        .await
        .expect("the Bot sharing");
        let other_chat = execute_test_command(server, &other_local, CommandCall::ChatOpen { bot })
            .await
            .expect("the other User's Chat");
        let chat: Id = other_chat["chat"]["id"].as_str().unwrap().parse().unwrap();
        let run = Id::new();
        let command = Id::new();
        let message = Id::new();
        neha_space::commands::test_support::commit_append_for_test(
            &server.store,
            other_local.id,
            Id::new(),
            "run-leave-queued".to_owned(),
            vec![
                neha::record::EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": command,
                        "message": message,
                        "settles_command": false,
                    }),
                )
                .acting(other_local.id),
            ],
            None,
            None,
        )
        .await
        .expect("the queued Run");
        neha_space::commands::test_support::commit_append_for_test(
            &server.store,
            other_local.id,
            Id::new(),
            "run-leave-started".to_owned(),
            vec![
                neha::record::EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "message": message,
                        "command": command,
                        "budget_deadline": null,
                    }),
                )
                .acting(other_local.id),
            ],
            None,
            None,
        )
        .await
        .expect("the started Run");
        (run, bot, owner_local)
    };
    let pause = neha_space::server::test_support::pause_member_leave(owner_local.id);
    let client = fixture.client.clone();
    let base = fixture.base.clone();
    let leave = tokio::spawn(async move {
        client
            .post(format!("{base}/api/host/spaces/{space_id}/leave"))
            .header(reqwest::header::HOST, DOMAIN)
            .header(reqwest::header::ORIGIN, ORIGIN)
            .header(reqwest::header::COOKIE, &owner_cookie)
            .send()
            .await
            .expect("the leave response")
    });
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .expect("the leave pauses after Run cancellation");
    {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .get(&space_key)
            .cloned()
            .expect("the open Space");
        let refused =
            execute_test_command(&runtime.server, &owner_local, CommandCall::BotList).await;
        assert!(
            matches!(refused, Err(ref error) if error.code() == neha::error::ErrorCode::Forbidden)
        );
        let cancelled_run = runtime
            .server
            .store
            .reader()
            .run_by_id(run)
            .await
            .unwrap()
            .expect("the cancelled Run is projected");
        assert_eq!(
            cancelled_run.status,
            neha_record::state::RunStatus::Cancelled
        );
        assert!(cancelled_run.actions.is_empty());
        {
            let state = runtime.server.state.read().unwrap();
            assert!(!state.runs.contains_key(&run));
            assert!(
                state.bots.contains_key(&bot),
                "resource cleanup has not started"
            );
        }
        let events = runtime
            .server
            .store
            .reader()
            .events_from(neha::seq::Seq::ZERO, 10_000)
            .await
            .expect("the record");
        assert!(!events.events.iter().any(|event| {
            event.kind == EventKind::ActionStarted && event.data["run"] == json!(run)
        }));
    }
    pause.release();
    let response = tokio::time::timeout(Duration::from_secs(5), leave)
        .await
        .expect("the leave task finishes")
        .expect("the leave task");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}
