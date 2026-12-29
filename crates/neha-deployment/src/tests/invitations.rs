use super::*;

use futures_util::future::BoxFuture;

use neha_host::auth::state::{AuthStateBackend, AuthStateError, RateLimitPermit, StoredAuthState};
use neha_host::control_plane::handoff::HANDOFF_KIND;

#[tokio::test]
async fn operators_create_list_and_revoke_account_invitations() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let me = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Operator");

    let created = fixture.create_invitation(&root_cookie, 5).await;
    let invitation = &created["invitation"];
    assert_eq!(invitation["quota"], json!(5));
    assert_eq!(invitation["created_by"], me["id"]);
    assert_eq!(invitation["used_at"], Value::Null);
    assert_eq!(invitation["used_by"], Value::Null);
    assert_eq!(invitation["expires"], json!(false));
    assert!(invitation.get("token").is_none());
    let _token = invitation_token(&created);

    let listed = fixture.list_invitations(&root_cookie).await;
    let invitations = listed["invitations"].as_array().expect("invitations");
    assert_eq!(invitations.len(), 1);
    assert_eq!(invitations[0]["id"], invitation["id"]);
    assert_eq!(invitations[0]["quota"], json!(5));
    assert!(invitations[0].get("token").is_none());

    let id = invitation["id"].as_str().expect("an invitation id");
    let revoked = fixture
        .delete(
            &format!("/api/host/invitations/{id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(revoked.status(), StatusCode::NO_CONTENT);
    let missing = fixture
        .delete(
            &format!("/api/host/invitations/{id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert!(
        fixture.list_invitations(&root_cookie).await["invitations"]
            .as_array()
            .expect("invitations")
            .is_empty()
    );

    for quota in [0, 101] {
        let refused = fixture
            .post(
                "/api/host/invitations",
                DOMAIN,
                Some(&root_cookie),
                json!({"quota": quota}),
            )
            .await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn redeeming_an_account_invitation_creates_one_account_and_session() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let created = fixture.create_invitation(&root_cookie, 4).await;
    let token = invitation_token(&created);
    let invitation_id = created["invitation"]["id"].as_str().expect("an id");

    let redeemed = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "new@example.com",
                "display_name": "New Member",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(redeemed.status(), StatusCode::OK);
    let member_cookie = session_cookie(&redeemed, "__Host-neha_host");
    let account = redeemed.json::<Value>().await.expect("an account");
    assert_eq!(account["email"], json!("new@example.com"));
    assert_eq!(account["space_quota"], json!(4));
    assert_eq!(account["is_operator"], json!(false));
    assert_eq!(account["email_verified"], json!(false));

    let me = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await;
    assert_eq!(me.status(), StatusCode::OK);
    let me = me.json::<Value>().await.expect("the new Account");
    assert_eq!(me["id"], account["id"]);

    let listed = fixture.list_invitations(&root_cookie).await;
    let invitation = listed["invitations"]
        .as_array()
        .expect("invitations")
        .iter()
        .find(|invitation| invitation["id"] == invitation_id)
        .expect("the invitation");
    assert!(invitation["used_at"].is_number());
    assert_eq!(invitation["used_by"], account["id"]);
    let used_revoke = fixture
        .delete(
            &format!("/api/host/invitations/{invitation_id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(used_revoke.status(), StatusCode::NOT_FOUND);

    let replay = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "another@example.com",
                "display_name": "Another Member",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);

    let second = fixture.create_invitation(&root_cookie, 2).await;
    let duplicate = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": invitation_token(&second),
                "email": "new@example.com",
                "display_name": "Duplicate",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(duplicate.status(), StatusCode::FORBIDDEN);
    let second_id = second["invitation"]["id"].as_str().expect("an id");
    let listed = fixture.list_invitations(&root_cookie).await;
    assert_eq!(listed["invitations"][0]["id"], second_id);
    let second = listed["invitations"]
        .as_array()
        .expect("invitations")
        .iter()
        .find(|invitation| invitation["id"] == second_id)
        .expect("the second invitation");
    assert_eq!(second["used_at"], Value::Null);
}

#[tokio::test]
async fn an_existing_account_accepts_an_invitation_without_lowering_its_quota() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (account, member_cookie) = fixture.account_cookie("member@example.com", 1).await;

    let created = fixture.create_invitation(&root_cookie, 4).await;
    let token = invitation_token(&created);
    let accepted = fixture
        .post(
            "/api/host/invitations/accept",
            DOMAIN,
            Some(&member_cookie),
            json!({"token": token}),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the Account");
    assert_eq!(accepted["consumed"], json!(true));
    assert_eq!(accepted["account"]["id"], json!(account.id.to_string()));
    assert_eq!(accepted["account"]["space_quota"], json!(4));

    let listed = fixture.list_invitations(&root_cookie).await;
    assert_eq!(
        listed["invitations"][0]["used_by"],
        accepted["account"]["id"].clone()
    );
    assert!(listed["invitations"][0]["used_at"].is_number());

    let replay = fixture
        .post(
            "/api/host/invitations/accept",
            DOMAIN,
            Some(&member_cookie),
            json!({"token": token}),
        )
        .await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);

    let lower = fixture.create_invitation(&root_cookie, 2).await;
    let unchanged = fixture
        .post(
            "/api/host/invitations/accept",
            DOMAIN,
            Some(&member_cookie),
            json!({"token": invitation_token(&lower)}),
        )
        .await;
    assert_eq!(unchanged.status(), StatusCode::OK);
    let unchanged = unchanged.json::<Value>().await.expect("the Account");
    assert_eq!(unchanged["consumed"], json!(false));
    assert_eq!(unchanged["account"]["space_quota"], json!(4));
    let lower_id = lower["invitation"]["id"].as_str().expect("an id");
    let listed = fixture.list_invitations(&root_cookie).await;
    let lower = listed["invitations"]
        .as_array()
        .expect("invitations")
        .iter()
        .find(|invitation| invitation["id"] == lower_id)
        .expect("the lower invitation");
    assert_eq!(lower["used_at"], Value::Null);
    assert_eq!(lower["used_by"], Value::Null);
}

#[tokio::test]
async fn an_existing_account_accepts_a_space_invitation_and_becomes_a_member() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner");
    let space = fixture.create_space(&root_cookie, "Shared Work").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let private = fixture.create_space(&root_cookie, "Owner Only").await;
    let private_id = private["id"].as_str().expect("another Space id");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let owner_key: Id = owner["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .unwrap();

    let first = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let second = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let invitation = &first["invitation"];
    assert_eq!(invitation["space_id"], space_id);
    assert_eq!(invitation["created_by"], owner["id"]);
    assert_eq!(invitation["used_at"], Value::Null);
    assert_eq!(invitation["used_by"], Value::Null);
    assert!(invitation.get("token").is_none());
    assert_eq!(
        invitation["expires_at"].as_i64().unwrap() - invitation["created_at"].as_i64().unwrap(),
        7 * 24 * 60 * 60 * 1_000_000
    );
    let token = space_invitation_token(&first);
    assert_ne!(token, space_invitation_token(&second));

    let lookup = fixture.lookup_space_invitation(&token).await;
    assert_eq!(lookup.status(), StatusCode::OK);
    assert_eq!(
        lookup.json::<Value>().await.expect("the invitation lookup"),
        json!({
            "space_name": "Shared Work",
            "space_address": address,
            "space_url": format!("https://{address}.{DOMAIN}"),
            "inviter": "Owner",
            "role": "member",
        })
    );

    let (member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    assert_eq!(
        fixture.lookup_space_invitation(&token).await.status(),
        StatusCode::NOT_FOUND
    );
    let accepted = accepted.json::<Value>().await.expect("the handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    assert_eq!(
        handoff.host_str(),
        Some(format!("{address}.{DOMAIN}").as_str())
    );
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let space_me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await;
    assert_eq!(space_me.status(), StatusCode::OK);
    let space_me = space_me
        .json::<Value>()
        .await
        .expect("the Space Membership");
    assert!(space_me["id"].is_string());
    assert_eq!(space_me["display_name"], json!("Member"));
    assert_eq!(space_me["is_admin"], json!(false));
    assert_eq!(space_me["role"], json!("member"));
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, member.id)
            .await
            .expect("the Membership")
            .as_deref(),
        Some("member")
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, owner_key)
            .await
            .expect("the Owner Membership")
            .as_deref(),
        Some("owner")
    );
    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&member_cookie))
        .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = listed.json::<Value>().await.expect("the Account's Spaces");
    let spaces = listed["spaces"].as_array().expect("Spaces");
    assert_eq!(spaces.len(), 1);
    assert_eq!(spaces[0]["id"], space_id);
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{private_id}/enter"),
                DOMAIN,
                Some(&member_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    let retry = fixture
        .accept_space_invitation(&member_cookie, &token)
        .await;
    assert_eq!(retry.status(), StatusCode::OK);
    assert!(retry.json::<Value>().await.expect("the retry")["url"].is_string());
    let (_, other_cookie) = fixture
        .account_cookie_named("other@example.com", "Other", 1)
        .await;
    let reused = fixture.accept_space_invitation(&other_cookie, &token).await;
    assert_eq!(reused.status(), StatusCode::BAD_REQUEST);

    // An existing Member does not consume a fresh invitation, so another
    // Account can still use it.
    let pending_token = space_invitation_token(&second);
    let already_member = fixture
        .accept_space_invitation(&member_cookie, &pending_token)
        .await;
    assert_eq!(already_member.status(), StatusCode::OK);
    let other_accepted = fixture
        .accept_space_invitation(&other_cookie, &pending_token)
        .await;
    assert_eq!(other_accepted.status(), StatusCode::OK);
    let member_after = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Member after joining");
    assert_eq!(member_after["space_quota"], json!(1));
    let owner_after = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner after inviting");
    assert_eq!(owner_after["space_quota"], json!(3));

    let logout = fixture
        .client
        .post(format!("{}/api/logout", fixture.base))
        .header(reqwest::header::HOST, &space_host)
        .header(reqwest::header::ORIGIN, format!("https://{space_host}"))
        .header(reqwest::header::COOKIE, &space_cookie)
        .json(&json!({"all": true}))
        .send()
        .await
        .expect("the Space logout");
    assert_eq!(logout.status(), StatusCode::OK);
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&member_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_space_invitation_can_retry_with_another_display_name() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Shared Names").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let created = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&created);
    let (first, first_cookie) = fixture.account_cookie("first@example.com", 1).await;
    let (second, second_cookie) = fixture.account_cookie("second@example.com", 1).await;

    let too_long = "x".repeat(65);
    for invalid in ["", "   ", too_long.as_str()] {
        let rejected = fixture
            .accept_space_invitation_named(&first_cookie, &token, Some(invalid))
            .await;
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            fixture
                ._running
                .hosting
                .cp
                .store()
                .space_membership(space_key, first.id)
                .await
                .expect("the Membership"),
            None,
            "an invalid display name must not consume the invitation"
        );
    }

    let accepted = fixture.accept_space_invitation(&first_cookie, &token).await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the first handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (first_host, first_space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let first_me = fixture
        .get("/api/me", &first_host, Some(&first_space_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the first Space Member");
    assert_eq!(first_me["display_name"], json!("Member"));

    let second_invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let second_token = space_invitation_token(&second_invitation);
    let conflict = fixture
        .accept_space_invitation(&second_cookie, &second_token)
        .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert_eq!(
        conflict.json::<Value>().await.expect("the name conflict"),
        json!({
            "code": "name_taken",
            "message": "choose another name for this Space",
        })
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, second.id)
            .await
            .expect("the committed Membership")
            .as_deref(),
        Some("member")
    );

    let retried = fixture
        .accept_space_invitation_named(&second_cookie, &second_token, Some("  Second Member  "))
        .await;
    assert_eq!(retried.status(), StatusCode::OK);
    let retried = retried.json::<Value>().await.expect("the retried handoff");
    let handoff = reqwest::Url::parse(retried["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (second_host, second_space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let second_me = fixture
        .get("/api/me", &second_host, Some(&second_space_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the second Space Member");
    assert_eq!(second_me["display_name"], json!("Second Member"));
    assert_eq!(second_me["role"], json!("member"));

    let host_me = fixture
        .get("/api/host/me", DOMAIN, Some(&second_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Host Account");
    assert_eq!(host_me["display_name"], json!("Member"));
}

#[tokio::test]
async fn space_invitations_enforce_ownership_validity_and_space_status() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner");
    let space = fixture.create_space(&root_cookie, "Private Work").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let (member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;

    let forbidden = fixture
        ._running
        .hosting
        .cp
        .create_space_invitation_idempotent(&member, space_key, None, 1, None, None, None)
        .await;
    assert!(matches!(
        forbidden,
        Err(neha_host::types::HostingError::NotFound(_))
    ));
    let anonymous = fixture
        .post(
            "/api/host/space-invitations/accept",
            DOMAIN,
            None,
            json!({"token": "invalid"}),
        )
        .await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        fixture.lookup_space_invitation("invalid").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .accept_space_invitation(&member_cookie, "invalid")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    let owner_key: Id = owner["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .unwrap();
    let (expired, _) = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_space_invitation(
            owner_key,
            space_key,
            Duration::ZERO,
            None,
            1,
            None,
            None,
            &[0; 32],
        )
        .await
        .expect("an expired invitation");
    assert_eq!(
        fixture.lookup_space_invitation(&expired).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .accept_space_invitation(&member_cookie, &expired)
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, member.id)
            .await
            .expect("the Membership")
            .is_none()
    );

    let valid = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&valid);
    let disabled = fixture
        .patch(
            &format!("/api/host/admin/spaces/{space_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::OK);
    assert_eq!(
        fixture.lookup_space_invitation(&token).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .accept_space_invitation(&member_cookie, &token)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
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
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, member.id)
            .await
            .expect("the Membership")
            .is_none()
    );
    let member_after = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Member");
    assert_eq!(member_after["space_quota"], json!(1));
    assert_eq!(member_after["id"], member.id.to_string());
}

#[tokio::test]
async fn space_invitation_list_is_owner_only_metadata_and_revoked_links_are_invalid() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner");
    let owner_id: Id = owner["id"].as_str().unwrap().parse().unwrap();
    let space = fixture.create_space(&root_cookie, "Invitation List").await;
    let space_id = space["id"].as_str().unwrap();
    let space_key: Id = space_id.parse().unwrap();
    let (_member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;

    let pending = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let pending_token = space_invitation_token(&pending);
    let revoked = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let revoked_token = space_invitation_token(&revoked);
    let revoked_id = revoked["invitation"]["id"].as_str().unwrap();
    assert_eq!(
        fixture
            .revoke_space_invitation(&root_cookie, space_id, revoked_id)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let (expired_token, _expired) = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_space_invitation(
            owner_id,
            space_key,
            Duration::ZERO,
            None,
            1,
            None,
            None,
            &[0; 32],
        )
        .await
        .expect("an expired invitation");
    let used = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let used_token = space_invitation_token(&used);
    assert_eq!(
        fixture
            .accept_space_invitation(&member_cookie, &used_token)
            .await
            .status(),
        StatusCode::OK
    );

    let listed = fixture
        .list_space_invitations(Some(&root_cookie), space_id)
        .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = listed.json::<Value>().await.expect("the invitation list");
    let rows = listed["invitations"].as_array().expect("invitation rows");
    assert_eq!(rows.len(), 4);
    let mut statuses = rows
        .iter()
        .map(|row| row["status"].as_str().unwrap())
        .collect::<Vec<_>>();
    statuses.sort_unstable();
    assert_eq!(statuses, ["expired", "pending", "revoked", "used"]);
    for row in rows {
        let object = row.as_object().expect("an invitation object");
        assert_eq!(object.len(), 11, "{row}");
        for field in [
            "id",
            "created_by",
            "created_at",
            "expires_at",
            "used_at",
            "revoked_at",
            "status",
            "label",
            "max_uses",
            "use_count",
            "kind",
        ] {
            assert!(object.contains_key(field), "{row} lacks {field}");
        }
        assert_eq!(row["max_uses"], json!(1));
        assert_eq!(row["created_by"], owner_id.to_string());
        assert!(row["created_at"].as_i64().is_some());
        assert!(row["expires_at"].as_i64().is_some());
        assert_eq!(row["label"], Value::Null);
    }
    let serialized = listed.to_string();
    for token in [&pending_token, &revoked_token, &expired_token, &used_token] {
        assert!(
            !serialized.contains(token),
            "the list exposed a bearer token"
        );
    }
    assert!(!serialized.contains("token_hash"));
    assert!(!serialized.contains("secret"));
    assert_eq!(
        fixture
            .list_space_invitations(Some(&member_cookie), space_id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .list_space_invitations(None, space_id)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fixture
            .lookup_space_invitation(&revoked_token)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .live_space_invitation(&revoked_token)
            .await
            .expect("the live lookup")
            .is_none()
    );
    assert_eq!(
        fixture
            .accept_space_invitation(&member_cookie, &revoked_token)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .verify_space_invitation(&revoked_token, "new@example.com")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .register_space_invitation(
                &revoked_token,
                "new@example.com",
                "New Member",
                "correct horse battery",
                None,
                None,
            )
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .list_space_invitations(space_key)
            .await
            .expect("the stored list")
            .len(),
        4
    );
}

#[tokio::test]
async fn space_invitation_revoke_enforces_pending_state_ownership_and_origin() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner");
    let owner_id: Id = owner["id"].as_str().unwrap().parse().unwrap();
    let space = fixture
        .create_space(&root_cookie, "Invitation Revoke")
        .await;
    let space_id = space["id"].as_str().unwrap();
    let space_key: Id = space_id.parse().unwrap();
    let (_member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;

    let pending = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let pending_id = pending["invitation"]["id"].as_str().unwrap();
    assert_eq!(
        fixture
            .revoke_space_invitation(&root_cookie, space_id, pending_id)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        fixture
            .revoke_space_invitation(&root_cookie, space_id, pending_id)
            .await
            .status(),
        StatusCode::CONFLICT
    );

    let used = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let used_token = space_invitation_token(&used);
    assert_eq!(
        fixture
            .accept_space_invitation(&member_cookie, &used_token)
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .revoke_space_invitation(
                &root_cookie,
                space_id,
                used["invitation"]["id"].as_str().unwrap(),
            )
            .await
            .status(),
        StatusCode::CONFLICT
    );

    let (_expired_token, expired) = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_space_invitation(
            owner_id,
            space_key,
            Duration::ZERO,
            None,
            1,
            None,
            None,
            &[0; 32],
        )
        .await
        .expect("an expired invitation");
    assert_eq!(
        fixture
            .revoke_space_invitation(&root_cookie, space_id, &expired.id.to_string())
            .await
            .status(),
        StatusCode::NO_CONTENT,
        "an expired unused invitation may be marked revoked"
    );

    let (_other_owner, other_cookie) = fixture.account_cookie("other@example.com", 1).await;
    let other_space = fixture.create_space(&other_cookie, "Other Space").await;
    let other_space_id = other_space["id"].as_str().unwrap();
    let other_invitation = fixture
        .create_space_invitation(&other_cookie, other_space_id)
        .await;
    let other_invitation_id = other_invitation["invitation"]["id"].as_str().unwrap();
    assert_eq!(
        fixture
            .revoke_space_invitation(&root_cookie, space_id, other_invitation_id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .list_space_invitations(Some(&other_cookie), space_id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .revoke_space_invitation(&root_cookie, space_id, &Id::new().to_string())
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .revoke_space_invitation(&root_cookie, space_id, "not-an-id")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    let foreign = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let foreign_id = foreign["invitation"]["id"].as_str().unwrap();
    let removed = fixture
        .client
        .post(format!(
            "{}/api/host/spaces/{space_id}/space-invitations/{foreign_id}/revoke",
            fixture.base
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::COOKIE, &root_cookie)
        .send()
        .await
        .expect("the removed route response");
    assert_eq!(removed.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_key)
            .await
            .expect("the Space")
            .expect("the Space")
            .owner_account_id,
        owner_id
    );
}

#[tokio::test]
async fn a_space_invitation_can_retry_after_opening_the_space_fails() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Retry Work").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let created = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&created);
    let (member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;

    let path = fixture._running.hosting.space_path(space_key);
    let backup = path.with_extension("backup");
    std::fs::rename(&path, &backup).expect("move the Space home aside");
    std::fs::write(&path, b"not a directory").expect("make the Space home unopenable");
    drop(
        fixture
            ._running
            .hosting
            .spaces
            .write()
            .await
            .remove(&space_key),
    );

    let failed = fixture
        .accept_space_invitation(&member_cookie, &token)
        .await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, member.id)
            .await
            .expect("the committed Membership")
            .as_deref(),
        Some("member")
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_invitation_info(&token)
            .await
            .expect("the invitation")
            .expect("the consumed invitation")
            .3
    );

    std::fs::remove_file(&path).expect("remove the blocking file");
    std::fs::rename(&backup, &path).expect("restore the Space home");
    fixture
        ._running
        .hosting
        .retry_pending_member_cleanups()
        .await
        .expect("the background cleanup retry");
    let retried = fixture
        .accept_space_invitation(&member_cookie, &token)
        .await;
    assert_eq!(retried.status(), StatusCode::OK);
    let retried = retried.json::<Value>().await.expect("the retried handoff");
    let handoff = reqwest::Url::parse(retried["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await;
    assert_eq!(me.status(), StatusCode::OK);
    let me = me.json::<Value>().await.expect("the Space Member");
    assert_eq!(me["display_name"], json!("Member"));
    assert_eq!(me["role"], json!("member"));
}

#[tokio::test]
async fn self_test_space_invitation_registration_creates_an_account_without_a_code() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner");
    let owner_id: Id = owner["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .expect("an Account identifier");
    let space = fixture
        .create_space(&root_cookie, "Invite Registration")
        .await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let created = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&created);

    let existing_verify = fixture
        .verify_space_invitation(&token, "OWNER@example.com")
        .await;
    assert_eq!(existing_verify.status(), StatusCode::CONFLICT);
    assert_eq!(
        existing_verify
            .json::<Value>()
            .await
            .expect("the existing email"),
        json!({
            "code": "account_exists",
            "message": "an Account already uses that email; sign in to accept the invitation",
        })
    );
    let existing_register = fixture
        .register_space_invitation(
            &token,
            "owner@example.com",
            "Owner Again",
            "correct horse battery",
            None,
            None,
        )
        .await;
    assert_eq!(existing_register.status(), StatusCode::CONFLICT);
    assert_eq!(
        existing_register
            .json::<Value>()
            .await
            .expect("the existing Account")["code"],
        json!("account_exists")
    );

    let unknown = "x".repeat(43);
    assert_eq!(
        fixture
            .verify_space_invitation(&unknown, "new@example.com")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .register_space_invitation(
                &unknown,
                "new@example.com",
                "New Member",
                "correct horse battery",
                None,
                None,
            )
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let (expired, _) = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_space_invitation(
            owner_id,
            space_key,
            Duration::ZERO,
            None,
            1,
            None,
            None,
            &[0; 32],
        )
        .await
        .expect("an expired invitation");
    assert_eq!(
        fixture
            .verify_space_invitation(&expired, "new@example.com")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .register_space_invitation(
                &expired,
                "new@example.com",
                "New Member",
                "correct horse battery",
                None,
                None,
            )
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    for (display_name, password, local_name) in [
        ("", "correct horse battery", None),
        ("New Member", "short", None),
        ("New Member", "correct horse battery", Some("  ")),
    ] {
        let refused = fixture
            .register_space_invitation(
                &token,
                "new@example.com",
                display_name,
                password,
                None,
                local_name,
            )
            .await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    }
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .all_accounts()
            .await
            .expect("the Accounts")
            .len(),
        1,
        "refused registrations must not create an Account"
    );
    assert!(
        !fixture
            ._running
            .hosting
            .cp
            .store()
            .space_invitation_info(&token)
            .await
            .expect("the invitation")
            .expect("the invitation row")
            .3
    );

    let verified = fixture
        .verify_space_invitation(&token, "  New@Example.COM  ")
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(
        verified
            .json::<Value>()
            .await
            .expect("self-test verification"),
        json!({"verification_required": false})
    );
    let registered = fixture
        .register_space_invitation(
            &token,
            "  New@Example.COM  ",
            "  New Member  ",
            "correct horse battery",
            None,
            Some("  Space Member  "),
        )
        .await;
    assert_eq!(registered.status(), StatusCode::OK);
    let member_cookie = session_cookie(&registered, "__Host-neha_host");
    let registered = registered.json::<Value>().await.expect("the registration");
    let account = &registered["account"];
    assert_eq!(account["email"], json!("new@example.com"));
    assert_eq!(account["display_name"], json!("New Member"));
    assert_eq!(account["email_verified"], json!(false));
    assert_eq!(account["space_quota"], json!(0));
    assert_eq!(account["is_operator"], json!(false));
    let account_id: Id = account["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .expect("an Account identifier");
    let me = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the root Session");
    assert_eq!(me["id"], account["id"]);

    let handoff = reqwest::Url::parse(registered["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    assert_eq!(
        handoff.host_str(),
        Some(format!("{address}.{DOMAIN}").as_str())
    );
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let space_me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Space Membership");
    assert_eq!(space_me["display_name"], json!("Space Member"));
    assert_eq!(space_me["role"], json!("member"));
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, account_id)
            .await
            .expect("the Membership")
            .as_deref(),
        Some("member")
    );
    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Account's Spaces");
    assert_eq!(listed["spaces"].as_array().expect("Spaces").len(), 1);
    assert_eq!(listed["spaces"][0]["id"], space_id);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_invitation_used_by(&token)
            .await
            .expect("the invitation consumer"),
        Some(account_id)
    );
    let owner_after = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner after the join");
    assert_eq!(owner_after["space_quota"], json!(3));

    let replay = fixture
        .register_space_invitation(
            &token,
            "new@example.com",
            "New Member",
            "correct horse battery",
            None,
            None,
        )
        .await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        fixture
            .register_space_invitation(
                &token,
                "another@example.com",
                "Another Member",
                "correct horse battery",
                None,
                None,
            )
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        fixture
            .verify_space_invitation(&token, "new@example.com")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn space_invitation_codes_are_attempt_limited_and_bound_to_one_invitation() {
    let mail = MailServer::start().await;
    let fixture = Fixture::builder()
        .mailer(Mailer::http(mail.url(), None, "no-reply@neha.test"))
        .start()
        .await;
    let root_cookie = fixture.set_up().await;
    let space = fixture
        .create_space(&root_cookie, "Verified Invitation")
        .await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let first = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let second = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let first_token = space_invitation_token(&first);
    let second_token = space_invitation_token(&second);

    let verified = fixture
        .verify_space_invitation(&first_token, "  Member@Example.COM  ")
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(
        verified.json::<Value>().await.expect("verification"),
        json!({"verification_required": true})
    );
    let messages = wait_for_messages(&mail, 1).await;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].body["to"], json!("member@example.com"));
    assert_eq!(messages[0].body["subject"], json!("Space invitation code"));
    assert!(
        messages[0].body["text"]
            .as_str()
            .expect("the message")
            .contains("10 minutes")
    );
    let first_code = email_code(&messages[0]);
    let wrong = different_email_code(&first_code);
    for _ in 0..5 {
        let refused = fixture
            .register_space_invitation(
                &first_token,
                "member@example.com",
                "Member",
                "correct horse battery",
                Some(&wrong),
                None,
            )
            .await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            refused.json::<Value>().await.expect("the wrong code"),
            json!({
                "code": "invalid_email_code",
                "message": "the email code is not valid or has expired",
            })
        );
    }
    let locked = fixture
        .register_space_invitation(
            &first_token,
            "member@example.com",
            "Member",
            "correct horse battery",
            Some(&first_code),
            None,
        )
        .await;
    assert_eq!(locked.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .all_accounts()
            .await
            .expect("the Accounts")
            .len(),
        1
    );

    assert_eq!(
        fixture
            .verify_space_invitation(&first_token, "member@example.com")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .verify_space_invitation(&second_token, "member@example.com")
            .await
            .status(),
        StatusCode::OK
    );
    let messages = wait_for_messages(&mail, 3).await;
    let replacement = email_code(&messages[1]);
    let second_code = email_code(&messages[2]);
    let limited = fixture
        .verify_space_invitation(&first_token, "member@example.com")
        .await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        limited.json::<Value>().await.expect("the rate limit")["code"],
        json!("rate_limited")
    );
    assert_eq!(mail.messages().len(), 3);

    let wrong_invitation = fixture
        .register_space_invitation(
            &second_token,
            "member@example.com",
            "Member",
            "correct horse battery",
            Some(&replacement),
            None,
        )
        .await;
    assert_eq!(wrong_invitation.status(), StatusCode::BAD_REQUEST);
    let registered = fixture
        .register_space_invitation(
            &second_token,
            "MEMBER@example.com",
            "Mail Member",
            "correct horse battery",
            Some(&second_code),
            Some("Space Member"),
        )
        .await;
    assert_eq!(registered.status(), StatusCode::OK);
    let member_cookie = session_cookie(&registered, "__Host-neha_host");
    let registered = registered.json::<Value>().await.expect("the registration");
    let account = &registered["account"];
    assert_eq!(account["email"], json!("member@example.com"));
    assert_eq!(account["email_verified"], json!(true));
    assert_eq!(account["space_quota"], json!(0));
    let account_id: Id = account["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .expect("an Account identifier");
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&member_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert!(
        !fixture
            ._running
            .hosting
            .cp
            .store()
            .space_invitation_info(&first_token)
            .await
            .expect("the first invitation")
            .expect("the first invitation row")
            .3
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_invitation_used_by(&second_token)
            .await
            .expect("the second invitation consumer"),
        Some(account_id)
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, account_id)
            .await
            .expect("the Membership")
            .as_deref(),
        Some("member")
    );
    let handoff = reqwest::Url::parse(registered["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let space_me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Space Membership");
    assert_eq!(space_me["display_name"], json!("Space Member"));
    assert_eq!(space_me["role"], json!("member"));
    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Account's Spaces");
    assert_eq!(listed["spaces"].as_array().expect("Spaces").len(), 1);
    assert_eq!(listed["spaces"][0]["id"], space_id);
}

#[tokio::test]
async fn a_space_invitation_name_conflict_keeps_the_session_and_retries_acceptance() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Name Conflict").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let created = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&created);

    let conflict = fixture
        .register_space_invitation(
            &token,
            "new@example.com",
            "New Member",
            "correct horse battery",
            None,
            Some("Owner"),
        )
        .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert!(
        conflict
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .is_some(),
        "the committed root Session must be returned with the name conflict"
    );
    let member_cookie = session_cookie(&conflict, "__Host-neha_host");
    let conflict = conflict.json::<Value>().await.expect("the name conflict");
    assert_eq!(conflict["code"], json!("name_taken"));
    assert_eq!(
        conflict["message"],
        json!("choose another name for this Space")
    );
    assert_eq!(conflict["account"]["email"], json!("new@example.com"));
    assert_eq!(conflict["account"]["space_quota"], json!(0));
    let signed_in = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await;
    assert_eq!(signed_in.status(), StatusCode::OK);
    let signed_in = signed_in
        .json::<Value>()
        .await
        .expect("the signed-in Account");
    assert_eq!(signed_in["email"], json!("new@example.com"));
    assert_eq!(signed_in["space_quota"], json!(0));
    let (account, _) = fixture
        ._running
        .hosting
        .cp
        .store()
        .account_by_email("new@example.com")
        .await
        .expect("the committed Account")
        .expect("the Account");
    assert_eq!(account.space_quota, 0);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .session_ids(account.id)
            .await
            .expect("the root Sessions")
            .len(),
        1
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, account.id)
            .await
            .expect("the committed Membership")
            .as_deref(),
        Some("member")
    );
    let replay = fixture
        .register_space_invitation(
            &token,
            "new@example.com",
            "New Member",
            "correct horse battery",
            None,
            Some("Another Name"),
        )
        .await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);

    let accepted = fixture
        .accept_space_invitation_named(&member_cookie, &token, Some("  Another Name  "))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the retried handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let space_me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the repaired Space Membership");
    assert_eq!(space_me["display_name"], json!("Another Name"));
    assert_eq!(space_me["role"], json!("member"));
}

#[tokio::test]
async fn a_space_invitation_registration_recovers_after_the_space_fails_to_open() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture
        .create_space(&root_cookie, "Interrupted Registration")
        .await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let created = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&created);
    let path = fixture._running.hosting.space_path(space_key);
    let backup = path.with_extension("backup");
    std::fs::rename(&path, &backup).expect("move the Space home aside");
    std::fs::write(&path, b"not a directory").expect("make the Space home unopenable");
    drop(
        fixture
            ._running
            .hosting
            .spaces
            .write()
            .await
            .remove(&space_key),
    );

    let failed = fixture
        .register_space_invitation(
            &token,
            "recover@example.com",
            "Recovered Member",
            "correct horse battery",
            None,
            None,
        )
        .await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let (account, _) = fixture
        ._running
        .hosting
        .cp
        .store()
        .account_by_email("recover@example.com")
        .await
        .expect("the committed Account")
        .expect("the Account");
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .session_ids(account.id)
            .await
            .expect("the committed root Session")
            .len(),
        1
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, account.id)
            .await
            .expect("the committed Membership")
            .as_deref(),
        Some("member")
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_invitation_used_by(&token)
            .await
            .expect("the consumed invitation"),
        Some(account.id)
    );
    let replay = fixture
        .register_space_invitation(
            &token,
            "recover@example.com",
            "Recovered Member",
            "correct horse battery",
            None,
            None,
        )
        .await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);

    std::fs::remove_file(&path).expect("remove the blocking file");
    std::fs::rename(&backup, &path).expect("restore the Space home");
    let login = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"email": "recover@example.com", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let member_cookie = session_cookie(&login, "__Host-neha_host");
    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Account's Spaces");
    assert_eq!(listed["spaces"].as_array().expect("Spaces").len(), 1);
    assert_eq!(listed["spaces"][0]["id"], space_id);
    let (space_host, space_cookie) = fixture.enter_space(&member_cookie, space_id, address).await;
    let space_me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the repaired Space Membership");
    assert_eq!(space_me["display_name"], json!("Recovered Member"));
    assert_eq!(space_me["role"], json!("member"));
}

#[tokio::test]
async fn concurrent_space_invitation_registrations_admit_only_one_account() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture
        .create_space(&root_cookie, "Concurrent Registration")
        .await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let created = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&created);

    let (first, second) = tokio::join!(
        fixture.register_space_invitation(
            &token,
            "first@example.com",
            "First Member",
            "correct horse battery",
            None,
            None,
        ),
        fixture.register_space_invitation(
            &token,
            "second@example.com",
            "Second Member",
            "correct horse battery",
            None,
            None,
        ),
    );
    let (winner, loser) = match (first.status(), second.status()) {
        (StatusCode::OK, StatusCode::BAD_REQUEST) => (first, second),
        (StatusCode::BAD_REQUEST, StatusCode::OK) => (second, first),
        (first, second) => panic!("one registration must win, got {first} and {second}"),
    };
    let member_cookie = session_cookie(&winner, "__Host-neha_host");
    let winner = winner
        .json::<Value>()
        .await
        .expect("the winning registration");
    let account = &winner["account"];
    let account_id: Id = account["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .expect("an Account identifier");
    assert_eq!(
        loser
            .json::<Value>()
            .await
            .expect("the losing registration")["code"],
        json!("invalid_argument")
    );
    let loser_email = if account["email"] == json!("first@example.com") {
        "second@example.com"
    } else {
        "first@example.com"
    };
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .all_accounts()
            .await
            .expect("the Accounts")
            .len(),
        2
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .account_by_email(loser_email)
            .await
            .expect("the losing Account lookup")
            .is_none()
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, account_id)
            .await
            .expect("the winning Membership")
            .as_deref(),
        Some("member")
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .session_ids(account_id)
            .await
            .expect("the winning root Session")
            .len(),
        1
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_invitation_used_by(&token)
            .await
            .expect("the invitation consumer"),
        Some(account_id)
    );
    let handoff =
        reqwest::Url::parse(winner["url"].as_str().expect("a handoff URL")).expect("a handoff URL");
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let space_me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the winning Space Membership");
    assert_eq!(space_me["role"], json!("member"));
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&member_cookie))
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn invitation_email_codes_are_checked_once_and_bound_to_the_address() {
    let mail = MailServer::start().await;
    let fixture = Fixture::builder()
        .mailer(Mailer::http(
            mail.url(),
            Some("mail-token".to_owned()),
            "Neha <no-reply@neha.test>",
        ))
        .start()
        .await;
    let config = fixture
        .get("/api/host/config", DOMAIN, None)
        .await
        .json::<Value>()
        .await
        .expect("config");
    assert_eq!(config["email_delivery"], json!(true));
    assert!(config.get("email_verification").is_none());
    assert!(config.get("origin").is_none());
    assert!(config.get("mode").is_none());
    let root_cookie = fixture.set_up().await;
    let created = fixture.create_invitation(&root_cookie, 2).await;
    let token = invitation_token(&created);
    let verified = fixture
        .post(
            "/api/host/invitations/verify",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "  Member@Example.COM  ",
            }),
        )
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(
        verified.json::<Value>().await.expect("verification"),
        json!({"verification_required": true})
    );
    let messages = wait_for_messages(&mail, 1).await;
    assert_eq!(messages.len(), 1);
    let message = &messages[0];
    assert_eq!(message.authorization.as_deref(), Some("Bearer mail-token"));
    assert_eq!(message.body["from"], json!("Neha <no-reply@neha.test>"));
    assert_eq!(message.body["to"], json!("member@example.com"));
    assert_eq!(message.body["subject"], json!("Your Neha invitation code"));
    assert!(
        message.body["text"]
            .as_str()
            .expect("the message")
            .contains("10 minutes")
    );
    let code = email_code(message);
    let number: u32 = code.parse().expect("a numeric code");
    let wrong = format!("{:06}", (number + 1) % 1_000_000);

    let refused = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "member@example.com",
                "display_name": "Member",
                "password": "correct horse battery",
                "code": wrong,
            }),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json::<Value>().await.expect("the wrong code"),
        json!({
            "code": "invalid_email_code",
            "message": "the email code is not valid or has expired",
        })
    );
    assert!(fixture.list_invitations(&root_cookie).await["invitations"][0]["used_at"].is_null());

    for _ in 0..4 {
        let repeated = fixture
            .post(
                "/api/host/invitations/redeem",
                DOMAIN,
                None,
                json!({
                    "token": token,
                    "email": "member@example.com",
                    "display_name": "Member",
                    "password": "correct horse battery",
                    "code": wrong,
                }),
            )
            .await;
        assert_eq!(repeated.status(), StatusCode::BAD_REQUEST);
    }
    let locked = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "member@example.com",
                "display_name": "Member",
                "password": "correct horse battery",
                "code": code,
            }),
        )
        .await;
    assert_eq!(locked.status(), StatusCode::BAD_REQUEST);

    let verified_again = fixture
        .post(
            "/api/host/invitations/verify",
            DOMAIN,
            None,
            json!({"token": token, "email": "member@example.com"}),
        )
        .await;
    assert_eq!(verified_again.status(), StatusCode::OK);
    let messages = wait_for_messages(&mail, 2).await;
    let code = email_code(&messages[1]);

    let redeemed = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "MEMBER@example.com",
                "display_name": "Member",
                "password": "correct horse battery",
                "code": code,
            }),
        )
        .await;
    assert_eq!(redeemed.status(), StatusCode::OK);
    let account = redeemed
        .json::<Value>()
        .await
        .expect("the verified Account");
    assert_eq!(account["email_verified"], json!(true));

    let second = fixture.create_invitation(&root_cookie, 2).await;
    let replay = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": invitation_token(&second),
                "email": "member@example.com",
                "display_name": "Member Again",
                "password": "correct horse battery",
                "code": code,
            }),
        )
        .await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        replay.json::<Value>().await.expect("the reused code"),
        json!({
            "code": "invalid_email_code",
            "message": "the email code is not valid or has expired",
        })
    );
}
#[tokio::test]
async fn a_desktop_connect_carries_a_space_invitation_into_one_approval() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Shared Work").await;
    let space_id = space["id"].as_str().expect("a Space id").to_owned();
    let invitation = fixture
        .create_space_invitation(&root_cookie, &space_id)
        .await;
    let token = space_invitation_token(&invitation);

    // A malformed invitation never opens a connect ceremony; the Desktop's
    // paste error surfaces before anyone is sent to a browser.
    let refused = fixture
        .post(
            "/api/host/connect/start",
            DOMAIN,
            None,
            json!({"space_invite": "not-a-token"}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);

    // The Desktop's main process starts the request itself, so it carries no
    // `Origin` and may name its client kind.
    let started = fixture
        .post_without_origin(
            "/api/host/connect/start",
            DOMAIN,
            json!({"space_invite": token, "client_kind": "desktop"}),
        )
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    assert!(
        !format!("{started:?}").contains(&token),
        "the binding answer never echoes the invitation"
    );
    let binding = session_cookie(&started, "__Secure-neha_connect");
    let started: Value = started.json().await.expect("the started request");
    let device = started["device"].as_str().expect("a device").to_owned();
    let code = started["code"].as_str().expect("a code").to_owned();

    let (_member, member_cookie) = fixture.account_cookie("invited@example.com", 0).await;

    // The approval page names the Space and the person inviting before the
    // person decides, and it names the Desktop client instead of a browser.
    let preview = fixture
        .post(
            "/api/host/devices/preview",
            DOMAIN,
            Some(&member_cookie),
            json!({"code": code}),
        )
        .await;
    assert_eq!(preview.status(), StatusCode::OK);
    let preview: Value = preview.json().await.expect("the preview");
    assert_eq!(preview["invitation"], json!(true));
    assert_eq!(preview["client_kind"], json!("desktop"));
    assert_eq!(
        preview["space"],
        json!({"space_name": "Shared Work", "inviter": "Owner", "role": "member"})
    );
    assert!(
        !preview.to_string().contains(&token),
        "the preview never reveals the invitation token"
    );

    // One approval joins the Account and signs the device in.
    let approved = fixture
        .post(
            "/api/host/devices/approve",
            DOMAIN,
            Some(&member_cookie),
            json!({"code": code}),
        )
        .await;
    assert_eq!(approved.status(), StatusCode::OK);

    let polled = fixture
        .post(
            &format!("/api/host/connect/{device}/poll"),
            DOMAIN,
            Some(&binding),
            json!({}),
        )
        .await;
    assert_eq!(polled.status(), StatusCode::OK);
    let _host_cookie = session_cookie(&polled, "__Host-neha_host");

    // The invitation was consumed by the same decision, and the Member can
    // open the Space the Desktop is about to load.
    assert_eq!(
        fixture.lookup_space_invitation(&token).await.status(),
        StatusCode::NOT_FOUND
    );
    let spaces = fixture
        .get("/api/host/spaces", DOMAIN, Some(&member_cookie))
        .await;
    assert_eq!(spaces.status(), StatusCode::OK);
    let spaces: Value = spaces.json().await.expect("the Spaces");
    assert!(
        spaces["spaces"]
            .as_array()
            .expect("spaces")
            .iter()
            .any(|space| space["id"].as_str() == Some(space_id.as_str())),
        "the approving Account is now a Member: {spaces}"
    );

    // A browser page always sends `Origin`, so it cannot claim the Desktop
    // client. The Account that used the invitation still sees the Space it
    // joined, so it can approve the same request again idempotently.
    let spent = fixture
        .post(
            "/api/host/connect/start",
            DOMAIN,
            None,
            json!({"space_invite": token, "client_kind": "desktop"}),
        )
        .await;
    assert_eq!(spent.status(), StatusCode::OK);
    let spent: Value = spent.json().await.expect("the spent invitation request");
    let spent_code = spent["code"].as_str().expect("a code").to_owned();
    let spent = fixture
        .post(
            "/api/host/devices/preview",
            DOMAIN,
            Some(&member_cookie),
            json!({"code": spent_code}),
        )
        .await;
    assert_eq!(spent.status(), StatusCode::OK);
    let spent: Value = spent.json().await.expect("the spent invitation preview");
    assert_eq!(spent["invitation"], json!(true));
    assert_eq!(
        spent["space"]["space_name"],
        json!("Shared Work"),
        "the Account that used the invitation still sees the Space it joined: {spent}"
    );
    assert!(
        spent.get("client_kind").is_none(),
        "a browser page cannot claim the Desktop client: {spent}"
    );
}

#[tokio::test]
async fn android_connect_start_sets_client_kind_without_origin_only() {
    let fixture = Fixture::start().await;
    let _root_cookie = fixture.set_up().await;
    let (_member, member_cookie) = fixture.account_cookie("android@example.com", 0).await;

    // Android's native shell sends no `Origin` and may name `android`.
    let started = fixture
        .post_without_origin(
            "/api/host/connect/start",
            DOMAIN,
            json!({"client_kind": "android"}),
        )
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let binding = session_cookie(&started, "__Secure-neha_connect");
    let started: Value = started.json().await.expect("the started request");
    let device = started["device"].as_str().expect("a device").to_owned();
    let code = started["code"].as_str().expect("a code").to_owned();

    let preview = fixture
        .post(
            "/api/host/devices/preview",
            DOMAIN,
            Some(&member_cookie),
            json!({"code": code}),
        )
        .await;
    assert_eq!(preview.status(), StatusCode::OK);
    let preview: Value = preview.json().await.expect("the preview");
    assert_eq!(preview["client_kind"], json!("android"));

    let approved = fixture
        .post(
            "/api/host/devices/approve",
            DOMAIN,
            Some(&member_cookie),
            json!({"code": code}),
        )
        .await;
    assert_eq!(approved.status(), StatusCode::OK);

    let polled = fixture
        .post(
            &format!("/api/host/connect/{device}/poll"),
            DOMAIN,
            Some(&binding),
            json!({}),
        )
        .await;
    assert_eq!(polled.status(), StatusCode::OK);
    let _host_cookie = session_cookie(&polled, "__Host-neha_host");

    // A browser request carrying `Origin` cannot claim `android`.
    let from_browser = fixture
        .post(
            "/api/host/connect/start",
            DOMAIN,
            None,
            json!({"client_kind": "android"}),
        )
        .await;
    assert_eq!(from_browser.status(), StatusCode::OK);
    let from_browser: Value = from_browser.json().await.expect("browser connect start");
    let browser_code = from_browser["code"].as_str().expect("a code");
    let browser_preview: Value = fixture
        .post(
            "/api/host/devices/preview",
            DOMAIN,
            Some(&member_cookie),
            json!({"code": browser_code}),
        )
        .await
        .json()
        .await
        .expect("browser preview");
    assert!(
        browser_preview.get("client_kind").is_none(),
        "a browser page cannot claim the Android client: {browser_preview}"
    );

    // An unrecognized `client_kind` is ignored even without `Origin`.
    let unknown = fixture
        .post_without_origin(
            "/api/host/connect/start",
            DOMAIN,
            json!({"client_kind": "imposter"}),
        )
        .await;
    assert_eq!(unknown.status(), StatusCode::OK);
    let unknown: Value = unknown.json().await.expect("unknown connect start");
    let unknown_code = unknown["code"].as_str().expect("a code");
    let unknown_preview: Value = fixture
        .post(
            "/api/host/devices/preview",
            DOMAIN,
            Some(&member_cookie),
            json!({"code": unknown_code}),
        )
        .await
        .json()
        .await
        .expect("unknown preview");
    assert!(
        unknown_preview.get("client_kind").is_none(),
        "unknown client_kind must be ignored: {unknown_preview}"
    );
}
#[tokio::test]
async fn a_consumed_invitation_still_names_its_space_to_the_account_that_used_it() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Shared Work").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&invitation);

    // One Account joins first; the invitation is spent by the time the
    // Desktop's approval page asks what the request is about.
    let (_member, member_cookie) = fixture.account_cookie("joined@example.com", 0).await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    assert_eq!(
        fixture.lookup_space_invitation(&token).await.status(),
        StatusCode::NOT_FOUND
    );

    let started = fixture
        .post_without_origin(
            "/api/host/connect/start",
            DOMAIN,
            json!({"space_invite": token, "client_kind": "desktop"}),
        )
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("the started request");
    let code = started["code"].as_str().expect("a code");

    // The Account that used the invitation still sees the Space it joined.
    let own = fixture
        .post(
            "/api/host/devices/preview",
            DOMAIN,
            Some(&member_cookie),
            json!({"code": code}),
        )
        .await;
    assert_eq!(own.status(), StatusCode::OK);
    let own: Value = own.json().await.expect("the preview");
    assert_eq!(own["invitation"], json!(true));
    assert_eq!(own["space"]["space_name"], json!("Shared Work"));

    // Another Account learns only that the request carries an invitation.
    let (_other, other_cookie) = fixture.account_cookie("other@example.com", 0).await;
    let other = fixture
        .post(
            "/api/host/devices/preview",
            DOMAIN,
            Some(&other_cookie),
            json!({"code": code}),
        )
        .await;
    assert_eq!(other.status(), StatusCode::OK);
    let other: Value = other.json().await.expect("the preview");
    assert_eq!(other["invitation"], json!(true));
    assert!(other.get("space").is_none(), "{other}");
}

/// Issues one Desktop handoff code through the browser's signed-in route.
async fn handoff_code(fixture: &Fixture, cookie: &str, token: &str) -> String {
    let created = fixture
        .post(
            "/api/host/space-invitations/desktop-handoff",
            DOMAIN,
            Some(cookie),
            json!({"token": token}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = created
        .json::<Value>()
        .await
        .expect("the Desktop handoff code");
    assert_eq!(created["expires_in"], json!(600));
    created["code"].as_str().expect("a handoff code").to_owned()
}

/// Redeems one Desktop handoff code the way a Desktop's main process does.
async fn redeem_handoff(fixture: &Fixture, code: &str) -> reqwest::Response {
    fixture
        .post_without_origin(
            "/api/host/space-invitations/desktop-redeem",
            DOMAIN,
            json!({"code": code}),
        )
        .await
}

#[tokio::test]
async fn a_signed_in_account_hands_a_space_invitation_to_a_desktop() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Shared Work").await;
    let space_id = space["id"].as_str().expect("a Space id").to_owned();
    let address = space["address"]
        .as_str()
        .expect("a Space address")
        .to_owned();
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let invitation = fixture
        .create_space_invitation(&root_cookie, &space_id)
        .await;
    let token = space_invitation_token(&invitation);
    let (member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;

    // The signed-in browser mints the code; the invitation never rides back.
    let created = fixture
        .post(
            "/api/host/space-invitations/desktop-handoff",
            DOMAIN,
            Some(&member_cookie),
            json!({"token": token}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = created.json::<Value>().await.expect("the handoff code");
    assert_eq!(created["expires_in"], json!(600));
    let code = created["code"].as_str().expect("a handoff code").to_owned();
    assert_eq!(code.len(), 43, "32 random bytes encode without padding");
    assert!(
        !created.to_string().contains(&token),
        "the invitation never rides back: {created}"
    );

    // The Desktop redeems it without a browser `Origin` and receives its own
    // Session plus the URL that opens the Space.
    let redeemed = redeem_handoff(&fixture, &code).await;
    assert_eq!(redeemed.status(), StatusCode::OK);
    let desktop_cookie = session_cookie(&redeemed, "__Host-neha_host");
    let redeemed = redeemed.json::<Value>().await.expect("the Space URL");
    let handoff =
        reqwest::Url::parse(redeemed["url"].as_str().expect("a Space URL")).expect("a Space URL");
    assert_eq!(
        handoff.as_str(),
        format!("https://{address}.{DOMAIN}/"),
        "the Desktop saves the Space's canonical address"
    );

    // The Desktop Session is the Account the browser bound.
    let me = fixture
        .get("/api/host/me", DOMAIN, Some(&desktop_cookie))
        .await;
    assert_eq!(me.status(), StatusCode::OK);
    let me = me.json::<Value>().await.expect("the Desktop Account");
    let me_id: Id = me["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .expect("an Account identifier");
    assert_eq!(me_id, member.id);
    let sessions = fixture
        ._running
        .hosting
        .cp
        .store()
        .sessions_for(member.id)
        .await
        .expect("the Member's Sessions");
    assert!(
        sessions.iter().any(|session| session.kind == "desktop"),
        "the Desktop Session is listed as a Desktop: {sessions:?}"
    );

    // Accepting the invitation made that Account a Member once and spent it.
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, member.id)
            .await
            .expect("the Membership")
            .as_deref(),
        Some("member")
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_invitation_used_by(&token)
            .await
            .expect("the invitation consumer"),
        Some(member.id)
    );
    assert_eq!(
        fixture.lookup_space_invitation(&token).await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn a_desktop_handoff_code_is_redeemed_once() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Shared Work").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&invitation);
    let (_member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;
    let code = handoff_code(&fixture, &member_cookie, &token).await;

    let first = redeem_handoff(&fixture, &code).await;
    assert_eq!(first.status(), StatusCode::OK);
    let second = redeem_handoff(&fixture, &code).await;
    assert_eq!(second.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        second.json::<Value>().await.expect("the refusal")["code"],
        json!("not_found")
    );
}

#[tokio::test]
async fn a_desktop_handoff_code_stores_the_invitation_id_not_its_token() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Shared Work").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let invitation_id = invitation["invitation"]["id"]
        .as_str()
        .expect("an invitation id");
    let token = space_invitation_token(&invitation);
    let (_member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;
    let _code = handoff_code(&fixture, &member_cookie, &token).await;

    // Identity Law 5: transient state holds only the invitation's identifier,
    // never the bearer token that admits the Account.
    let state = fixture
        ._running
        .hosting
        .cp
        .auth_state
        .entries(HANDOFF_KIND)
        .await
        .expect("the handoff state");
    let [(_, stored)] = state.as_slice() else {
        panic!("exactly one handoff code, found {}", state.len());
    };
    let serialized = std::str::from_utf8(&stored.value).expect("the handoff state is UTF-8");
    assert!(
        !serialized.contains(&token),
        "the transient state must not carry the invitation token: {serialized}"
    );
    let serialized = serde_json::from_str::<Value>(serialized).expect("the handoff state");
    assert_eq!(serialized["invitation_id"], json!(invitation_id));
    assert!(serialized.get("invitation").is_none(), "{serialized}");
}

#[tokio::test]
async fn forged_and_expired_desktop_handoff_codes_are_refused() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Shared Work").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&invitation);
    let (_member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;
    let code = handoff_code(&fixture, &member_cookie, &token).await;

    // A forged code of the right shape never names the stored one.
    let mut forged = code.clone().into_bytes();
    forged[0] = if forged[0] == b'A' { b'B' } else { b'A' };
    let forged = String::from_utf8(forged).expect("a forged code");
    let refused = redeem_handoff(&fixture, &forged).await;
    assert_eq!(refused.status(), StatusCode::NOT_FOUND);

    // The forged attempt did not spend the real code; expire that one instead,
    // and it stops working without ever being redeemed.
    let state = fixture
        ._running
        .hosting
        .cp
        .auth_state
        .entries(HANDOFF_KIND)
        .await
        .expect("the handoff state");
    let [(key, stored)] = state.as_slice() else {
        panic!("exactly one handoff code, found {}", state.len());
    };
    fixture
        ._running
        .hosting
        .cp
        .auth_state
        .put(
            HANDOFF_KIND,
            key,
            stored.value.clone(),
            neha_net::auth_state::unix_micros_now() - 1,
        )
        .await
        .expect("the expired handoff");
    let expired = redeem_handoff(&fixture, &code).await;
    assert_eq!(expired.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_desktop_handoff_signs_in_the_account_the_browser_bound() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Shared Work").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&invitation);
    let (member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;
    let code = handoff_code(&fixture, &member_cookie, &token).await;

    let redeemed = redeem_handoff(&fixture, &code).await;
    assert_eq!(redeemed.status(), StatusCode::OK);
    let desktop_cookie = session_cookie(&redeemed, "__Host-neha_host");
    let me = fixture
        .get("/api/host/me", DOMAIN, Some(&desktop_cookie))
        .await;
    assert_eq!(me.status(), StatusCode::OK);
    let me = me.json::<Value>().await.expect("the Desktop Account");
    let me_id: Id = me["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .expect("an Account identifier");
    assert_eq!(me_id, member.id, "{me}");
}

#[tokio::test]
async fn desktop_handoff_refuses_an_invalid_invitation() {
    let fixture = Fixture::start().await;
    let _root_cookie = fixture.set_up().await;
    let (_member, member_cookie) = fixture.account_cookie("member@example.com", 0).await;
    for token in ["not-a-token".to_owned(), "A".repeat(43)] {
        let refused = fixture
            .post(
                "/api/host/space-invitations/desktop-handoff",
                DOMAIN,
                Some(&member_cookie),
                json!({"token": token}),
            )
            .await;
        assert_eq!(refused.status(), StatusCode::NOT_FOUND);
    }
    // A refused invitation stores no code.
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .auth_state
            .entries(HANDOFF_KIND)
            .await
            .expect("the handoff state")
            .is_empty()
    );
}

#[tokio::test]
async fn received_invitations_require_a_verified_email_when_mail_is_configured() {
    let fixture = Fixture::builder()
        .mailer(Mailer::http(
            "http://127.0.0.1:1/mail",
            None,
            "no-reply@neha.test",
        ))
        .start()
        .await;
    let owner_cookie = fixture.set_up().await;
    let space = fixture.create_space(&owner_cookie, "Inbox").await;
    let space_id = space["id"].as_str().expect("a Space id").to_owned();
    let address = space["address"].as_str().expect("a Space address");
    let (host, space_cookie) = fixture.enter_space(&owner_cookie, &space_id, address).await;
    let (recipient, recipient_cookie) = fixture.account_cookie("member@example.com", 1).await;

    let created = fixture
        .post(
            "/api/space/invitations",
            &host,
            Some(&space_cookie),
            json!({"recipient": "member@example.com"}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created: Value = created.json().await.expect("the direct invitation");
    let invitation_id = created["invitation"]["id"]
        .as_str()
        .expect("an invitation id");
    assert_eq!(
        created["invitation"]["recipient"],
        json!("member@example.com")
    );

    // An unverified Account cannot open its inbox, consume, or decline.
    let refused = fixture
        .get(
            "/api/host/space-invitations/received",
            DOMAIN,
            Some(&recipient_cookie),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        refused.json::<Value>().await.expect("the gate refusal"),
        json!({
            "code": "email_unverified",
            "message": "verify your email address before opening Space invitations",
        })
    );
    for path in [
        format!("/api/host/space-invitations/received/{invitation_id}/accept"),
        format!("/api/host/space-invitations/received/{invitation_id}/decline"),
    ] {
        let refused = fixture
            .post(&path, DOMAIN, Some(&recipient_cookie), json!({}))
            .await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{path}");
        assert_eq!(
            refused.json::<Value>().await.expect("the gate refusal")["code"],
            json!("email_unverified")
        );
    }
    // The Console badge stays silent for a gated Account.
    let config: Value = fixture
        .get("/api/host/config", DOMAIN, Some(&recipient_cookie))
        .await
        .json()
        .await
        .expect("the config");
    assert_eq!(config["console"]["invitations"]["pending_count"], json!(0));

    fixture
        ._running
        .hosting
        .cp
        .store()
        .mark_email_verified(recipient.id)
        .await
        .expect("verify the recipient");
    let inbox: Value = fixture
        .get(
            "/api/host/space-invitations/received",
            DOMAIN,
            Some(&recipient_cookie),
        )
        .await
        .json()
        .await
        .expect("the verified inbox");
    assert_eq!(
        inbox["invitations"].as_array().expect("invitations").len(),
        1
    );
    assert_eq!(inbox["invitations"][0]["id"], json!(invitation_id));
    let config: Value = fixture
        .get("/api/host/config", DOMAIN, Some(&recipient_cookie))
        .await
        .json()
        .await
        .expect("the verified config");
    assert_eq!(config["console"]["invitations"]["pending_count"], json!(1));
}

fn invitation_mailer() -> Mailer {
    Mailer::http("http://127.0.0.1:1/mail", None, "no-reply@neha.test")
}

#[tokio::test]
async fn an_unverified_account_cannot_hijack_a_direct_invitation_by_changing_its_email() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner: Value = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json()
        .await
        .expect("the Owner");
    let owner_id: Id = owner["id"].as_str().expect("an id").parse().expect("an id");
    let space = fixture.create_space(&root_cookie, "Private Space").await;
    let space_id: Id = space["id"]
        .as_str()
        .expect("a Space id")
        .parse()
        .expect("an id");
    assert!(
        !fixture
            ._running
            .hosting
            .cp
            .direct_space_invitations_enabled()
            .await,
        "a deployment without mail or an external provider offers no direct invitations"
    );
    let seeded = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_direct_space_invitation(
            owner_id,
            space_id,
            Duration::from_secs(3600),
            None,
            "victim@example.com",
            None,
        )
        .await
        .expect("a seeded pending direct invitation");
    let (attacker, attacker_cookie) = fixture
        .redeem_account(&root_cookie, "attacker@example.com", 1)
        .await;
    let attacker_id: Id = attacker["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .expect("an id");

    let changed = fixture
        .post(
            "/api/host/email/change/request",
            DOMAIN,
            Some(&attacker_cookie),
            json!({
                "email": "victim@example.com",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(changed.status(), StatusCode::OK);
    let changed: Value = changed.json().await.expect("the changed Account");
    assert_eq!(changed["sent"], json!(false));
    assert_eq!(changed["account"]["email"], json!("victim@example.com"));
    assert_eq!(changed["account"]["email_verified"], json!(false));

    // The pending invitation now addresses the attacker's unverified address,
    // yet every inbox endpoint refuses to act on it.
    let refused = fixture
        .get(
            "/api/host/space-invitations/received",
            DOMAIN,
            Some(&attacker_cookie),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        refused.json::<Value>().await.expect("the inbox refusal"),
        json!({
            "code": "email_unverified",
            "message": "verify your email address before opening Space invitations",
        })
    );
    for path in [
        format!("/api/host/space-invitations/received/{}/accept", seeded.id),
        format!("/api/host/space-invitations/received/{}/decline", seeded.id),
    ] {
        let refused = fixture
            .post(&path, DOMAIN, Some(&attacker_cookie), json!({}))
            .await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{path}");
        assert_eq!(
            refused.json::<Value>().await.expect("the gate refusal")["code"],
            json!("email_unverified")
        );
    }
    let store = fixture._running.hosting.cp.store();
    assert_eq!(
        store
            .space_membership(space_id, attacker_id)
            .await
            .expect("the Membership"),
        None,
        "an unverified account must not join the target Space"
    );
    let still_pending = store
        .space_invitation_by_id(seeded.id)
        .await
        .expect("the invitation")
        .expect("the invitation row");
    assert!(still_pending.used_at.is_none());
    assert!(still_pending.declined_at.is_none());
    let config: Value = fixture
        .get("/api/host/config", DOMAIN, Some(&attacker_cookie))
        .await
        .json()
        .await
        .expect("the Account config");
    assert_eq!(config["console"]["invitations"]["received"], json!(false));
    assert_eq!(config["console"]["invitations"]["pending_count"], json!(0));
}

#[tokio::test]
async fn a_host_without_a_verification_mechanism_ignores_a_stale_shared_capability() {
    let fixture = Fixture::start().await;
    let cp = &fixture._running.hosting.cp;
    cp.auth_state
        .put(
            "deployment_capability",
            "direct_space_invitations",
            b"1".to_vec(),
            i64::MAX,
        )
        .await
        .expect("a stale shared capability");
    assert!(
        !cp.direct_space_invitations_enabled().await,
        "a Hosted process without a mailer or external provider must not read a stale shared capability"
    );
    assert!(
        neha_host::control_plane::read_shared_direct_space_invitations(cp.auth_state.as_ref())
            .await,
        "the shared reader a Cluster Space Pod uses still sees the published value"
    );
}

/// An auth state backend that refuses every read and write.
struct FailingAuthState;

impl AuthStateBackend for FailingAuthState {
    fn get<'a>(
        &'a self,
        _kind: &'a str,
        _key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AuthStateError>> {
        Box::pin(async { Err(AuthStateError::new("the auth state store is unavailable")) })
    }

    fn put<'a>(
        &'a self,
        _kind: &'a str,
        _key: &'a str,
        _value: Vec<u8>,
        _expires_at: i64,
    ) -> BoxFuture<'a, Result<(), AuthStateError>> {
        Box::pin(async { Err(AuthStateError::new("the auth state store is unavailable")) })
    }

    fn consume<'a>(
        &'a self,
        _kind: &'a str,
        _key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AuthStateError>> {
        Box::pin(async { Err(AuthStateError::new("the auth state store is unavailable")) })
    }

    fn remove<'a>(
        &'a self,
        _kind: &'a str,
        _key: &'a str,
    ) -> BoxFuture<'a, Result<bool, AuthStateError>> {
        Box::pin(async { Err(AuthStateError::new("the auth state store is unavailable")) })
    }

    fn entries<'a>(
        &'a self,
        _kind: &'a str,
    ) -> BoxFuture<'a, Result<Vec<(String, StoredAuthState)>, AuthStateError>> {
        Box::pin(async { Err(AuthStateError::new("the auth state store is unavailable")) })
    }

    fn update<'a>(
        &'a self,
        _kind: &'a str,
        _key: &'a str,
        _expected: &'a [u8],
        _value: Vec<u8>,
        _expires_at: i64,
    ) -> BoxFuture<'a, Result<bool, AuthStateError>> {
        Box::pin(async { Err(AuthStateError::new("the auth state store is unavailable")) })
    }

    fn reserve_rate<'a>(
        &'a self,
        _kind: &'a str,
        _key: &'a str,
        _window_seconds: i64,
        _limit: u32,
        _max_keys: usize,
        _now_micros: i64,
    ) -> BoxFuture<'a, Result<RateLimitPermit, AuthStateError>> {
        Box::pin(async { Err(AuthStateError::new("the auth state store is unavailable")) })
    }

    fn refund_rate<'a>(
        &'a self,
        _kind: &'a str,
        _key: &'a str,
        _window_start: i64,
    ) -> BoxFuture<'a, Result<(), AuthStateError>> {
        Box::pin(async { Err(AuthStateError::new("the auth state store is unavailable")) })
    }

    fn clear_rate<'a>(
        &'a self,
        _kind: &'a str,
        _key: &'a str,
    ) -> BoxFuture<'a, Result<(), AuthStateError>> {
        Box::pin(async { Err(AuthStateError::new("the auth state store is unavailable")) })
    }

    fn sweep<'a>(&'a self) -> BoxFuture<'a, Result<(), AuthStateError>> {
        Box::pin(async { Err(AuthStateError::new("the auth state store is unavailable")) })
    }
}

#[tokio::test]
async fn publishing_the_direct_invitation_capability_surfaces_a_store_failure() {
    let backend = FailingAuthState;
    let error = crate::runtime::publish_direct_space_invitations_capability(&backend, false)
        .await
        .expect_err("a failed publish is an error, not a warning");
    assert!(error.to_string().contains("unavailable"), "{error}");

    let local = neha_host::auth::state::local();
    crate::runtime::publish_direct_space_invitations_capability(local.as_ref(), true)
        .await
        .expect("a working publish");
    assert_eq!(
        local
            .get("deployment_capability", "direct_space_invitations")
            .await
            .expect("the published capability"),
        Some(b"1".to_vec())
    );
}

#[tokio::test]
async fn oidc_only_deployments_offer_direct_invitations_but_keep_the_email_verification_gate() {
    let fixture = Fixture::builder()
        .auth(neha_space::config::AuthConfig {
            password_login: true,
            providers: vec![neha_space::config::ExternalProvider {
                id: "corp".to_owned(),
                kind: neha_space::config::ExternalProviderKind::Oidc,
                display_name: "Corp SSO".to_owned(),
                client_id: "neha-test-client".to_owned(),
                client_secret: "test-client-secret".to_owned(),
                issuer: Some("https://idp.example.test".to_owned()),
                tenant: None,
                scopes: vec![
                    "openid".to_owned(),
                    "email".to_owned(),
                    "profile".to_owned(),
                ],
                allowed_email_domains: Vec::new(),
                allow_sign_up: None,
                trust_unverified_email: false,
                require_email: None,
            }],
            ..neha_space::config::AuthConfig::default()
        })
        .start()
        .await;
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .direct_space_invitations_enabled()
            .await,
        "an external provider verifies email even without SMTP"
    );
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "OIDC Space").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let config: Value = fixture
        .get("/api/host/config", DOMAIN, Some(&root_cookie))
        .await
        .json()
        .await
        .expect("the Owner config");
    assert_eq!(config["direct_invitations"], json!(true));
    assert_eq!(config["console"]["invitations"]["received"], json!(true));

    let (host, space_cookie) = fixture.enter_space(&root_cookie, space_id, address).await;
    let created = fixture
        .post(
            "/api/space/invitations",
            &host,
            Some(&space_cookie),
            json!({"recipient": "victim@example.com"}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created: Value = created.json().await.expect("the direct invitation");
    assert_eq!(created["invitation"]["kind"], json!("direct"));
    let invitation_id = created["invitation"]["id"]
        .as_str()
        .expect("an invitation id")
        .to_owned();

    // A password Account that never proved its address cannot redirect a
    // direct invitation to itself by changing its email to the recipient.
    let (attacker, attacker_cookie) = fixture
        .redeem_account(&root_cookie, "attacker@example.com", 1)
        .await;
    assert_eq!(attacker["email_verified"], json!(false));
    let changed = fixture
        .post(
            "/api/host/email/change/request",
            DOMAIN,
            Some(&attacker_cookie),
            json!({
                "email": "victim@example.com",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(changed.status(), StatusCode::OK);
    let changed: Value = changed.json().await.expect("the changed Account");
    assert_eq!(changed["sent"], json!(false));
    assert_eq!(changed["account"]["email"], json!("victim@example.com"));
    assert_eq!(changed["account"]["email_verified"], json!(false));

    let refused = fixture
        .get(
            "/api/host/space-invitations/received",
            DOMAIN,
            Some(&attacker_cookie),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        refused.json::<Value>().await.expect("the inbox refusal"),
        json!({
            "code": "email_unverified",
            "message": "verify your email address before opening Space invitations",
        })
    );
    for path in [
        format!("/api/host/space-invitations/received/{invitation_id}/accept"),
        format!("/api/host/space-invitations/received/{invitation_id}/decline"),
    ] {
        let refused = fixture
            .post(&path, DOMAIN, Some(&attacker_cookie), json!({}))
            .await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{path}");
        assert_eq!(
            refused.json::<Value>().await.expect("the gate refusal")["code"],
            json!("email_unverified")
        );
    }
    let config: Value = fixture
        .get("/api/host/config", DOMAIN, Some(&attacker_cookie))
        .await
        .json()
        .await
        .expect("the Account config");
    assert_eq!(config["console"]["invitations"]["received"], json!(true));
    assert_eq!(config["console"]["invitations"]["pending_count"], json!(0));
}

#[tokio::test]
async fn direct_invitations_are_disabled_without_a_verification_mechanism() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner: Value = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json()
        .await
        .expect("the Owner");
    let owner_id: Id = owner["id"].as_str().expect("an id").parse().expect("an id");
    let space = fixture.create_space(&root_cookie, "No Mail").await;
    let space_id: Id = space["id"]
        .as_str()
        .expect("a Space id")
        .parse()
        .expect("an id");
    let address = space["address"].as_str().expect("a Space address");
    let (member, member_cookie) = fixture
        .account_cookie_named("member@example.com", "Member", 1)
        .await;
    let seeded = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_direct_space_invitation(
            owner_id,
            space_id,
            Duration::from_secs(3600),
            None,
            "member@example.com",
            None,
        )
        .await
        .expect("a seeded direct invitation");

    let config: Value = fixture
        .get("/api/host/config", DOMAIN, Some(&root_cookie))
        .await
        .json()
        .await
        .expect("the Owner config");
    assert_eq!(config["direct_invitations"], json!(false));
    assert_eq!(
        config["console"]["invitations"],
        json!({"received": false, "can_join_by_link": true, "pending_count": 0})
    );

    let (host, space_cookie) = fixture
        .enter_space(&root_cookie, &space_id.to_string(), address)
        .await;
    let bootstrap: Value = fixture
        .get("/api/space/bootstrap", &host, None)
        .await
        .json()
        .await
        .expect("the Space bootstrap");
    assert_eq!(bootstrap["direct_invitations"], json!(false));

    let refused = fixture
        .post(
            "/api/space/invitations",
            &host,
            Some(&space_cookie),
            json!({"recipient": "member@example.com"}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json::<Value>().await.expect("the direct refusal"),
        json!({
            "code": "direct_invitations_unavailable",
            "message": "direct invitations are not available on this deployment",
        })
    );

    // Link invitations remain available and bring the Member in.
    let link = fixture
        .post(
            "/api/space/invitations",
            &host,
            Some(&space_cookie),
            json!({}),
        )
        .await;
    assert_eq!(link.status(), StatusCode::OK);
    let link: Value = link.json().await.expect("the link invitation");
    let token = space_invitation_token(&link);
    fixture
        ._running
        .hosting
        .cp
        .store()
        .mark_email_verified(member.id)
        .await
        .expect("verify the member");
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted: Value = accepted.json().await.expect("the accepted link");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (member_host, member_space_cookie) = fixture.exchange_handoff(&handoff, address).await;

    let count = fixture
        .get(
            "/api/space/invitations/received-count",
            &member_host,
            Some(&member_space_cookie),
        )
        .await;
    assert_eq!(count.status(), StatusCode::OK);
    assert_eq!(
        count.json::<Value>().await.expect("the Space badge count"),
        json!({"pending_count": 0})
    );
    let inbox: Value = fixture
        .get(
            "/api/host/space-invitations/received",
            DOMAIN,
            Some(&member_cookie),
        )
        .await
        .json()
        .await
        .expect("the disabled inbox");
    assert_eq!(inbox["invitations"], json!([]));
    let member_config: Value = fixture
        .get("/api/host/config", DOMAIN, Some(&member_cookie))
        .await
        .json()
        .await
        .expect("the member config");
    assert_eq!(
        member_config["console"]["invitations"],
        json!({"received": false, "can_join_by_link": true, "pending_count": 0})
    );
    for path in [
        format!("/api/host/space-invitations/received/{}/accept", seeded.id),
        format!("/api/host/space-invitations/received/{}/decline", seeded.id),
    ] {
        let refused = fixture
            .post(&path, DOMAIN, Some(&member_cookie), json!({}))
            .await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(
            refused.json::<Value>().await.expect("the refusal")["code"],
            json!("direct_invitations_unavailable")
        );
    }
}

#[tokio::test]
async fn a_received_direct_invitation_retries_with_a_display_name_after_a_name_conflict() {
    let fixture = Fixture::builder().mailer(invitation_mailer()).start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Shared Names").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let (host, space_cookie) = fixture.enter_space(&root_cookie, space_id, address).await;

    // A direct invitation to an Account whose default name is the Owner's.
    let created = fixture
        .post(
            "/api/space/invitations",
            &host,
            Some(&space_cookie),
            json!({"recipient": "recipient@example.com"}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created: Value = created.json().await.expect("the direct invitation");
    let invitation_id = created["invitation"]["id"]
        .as_str()
        .expect("an invitation id")
        .to_owned();
    let (recipient, recipient_cookie) = fixture
        .account_cookie_named("recipient@example.com", "Owner", 1)
        .await;
    fixture
        ._running
        .hosting
        .cp
        .store()
        .mark_email_verified(recipient.id)
        .await
        .expect("verify the recipient");
    let accept_path = format!("/api/host/space-invitations/received/{invitation_id}/accept");

    let too_long = "x".repeat(65);
    for (body, code) in [
        (json!({"display_name": "   "}), "invalid_display_name"),
        (json!({"display_name": too_long}), "invalid_display_name"),
        (
            json!({"display_name": "Fine", "unknown": true}),
            "invalid_argument",
        ),
    ] {
        let refused = fixture
            .post(&accept_path, DOMAIN, Some(&recipient_cookie), body)
            .await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            refused.json::<Value>().await.expect("the refusal")["code"],
            json!(code)
        );
    }
    let pending = fixture
        ._running
        .hosting
        .cp
        .store()
        .space_invitation_by_id(invitation_id.parse().expect("an id"))
        .await
        .expect("the invitation")
        .expect("the invitation row");
    assert!(
        pending.used_at.is_none(),
        "a malformed accept body must not consume the invitation"
    );

    // An absent body is still valid, and the default name conflicts.
    let conflict = fixture
        .client
        .post(format!("{}{accept_path}", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::COOKIE, &recipient_cookie)
        .send()
        .await
        .expect("the absent-body accept");
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert_eq!(
        conflict.json::<Value>().await.expect("the name conflict"),
        json!({
            "code": "name_taken",
            "message": "choose another name for this Space",
        })
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership(space_key, recipient.id)
            .await
            .expect("the committed Membership")
            .as_deref(),
        Some("member")
    );

    let retried = fixture
        .post(
            &accept_path,
            DOMAIN,
            Some(&recipient_cookie),
            json!({"display_name": "  Second Name  "}),
        )
        .await;
    assert_eq!(retried.status(), StatusCode::OK);
    let retried: Value = retried.json().await.expect("the retried acceptance");
    let handoff = reqwest::Url::parse(retried["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (space_host, space_session) = fixture.exchange_handoff(&handoff, address).await;
    let space_me: Value = fixture
        .get("/api/me", &space_host, Some(&space_session))
        .await
        .json()
        .await
        .expect("the Space Membership");
    assert_eq!(space_me["display_name"], json!("Second Name"));
    assert_eq!(space_me["role"], json!("member"));
    let replay = fixture
        .post(&accept_path, DOMAIN, Some(&recipient_cookie), json!({}))
        .await;
    assert_eq!(replay.status(), StatusCode::OK);

    // Entering a Space directly accepts a display name after the same conflict.
    let link = fixture
        .post(
            "/api/space/invitations",
            &host,
            Some(&space_cookie),
            json!({}),
        )
        .await;
    assert_eq!(link.status(), StatusCode::OK);
    let link: Value = link.json().await.expect("the link invitation");
    let link_token = space_invitation_token(&link);
    let (enterer, enterer_cookie) = fixture
        .account_cookie_named("enterer@example.com", "Owner", 1)
        .await;
    fixture
        ._running
        .hosting
        .cp
        .store()
        .mark_email_verified(enterer.id)
        .await
        .expect("verify the entering Account");
    let link_conflict = fixture
        .post(
            "/api/host/space-invitations/accept",
            DOMAIN,
            Some(&enterer_cookie),
            json!({"token": link_token}),
        )
        .await;
    assert_eq!(link_conflict.status(), StatusCode::CONFLICT);
    assert_eq!(
        link_conflict.json::<Value>().await.expect("the conflict")["code"],
        json!("name_taken")
    );
    let enter_path = format!("/api/host/spaces/{space_id}/enter");
    let invalid_enter = fixture
        .post(
            &enter_path,
            DOMAIN,
            Some(&enterer_cookie),
            json!({"display_name": "  "}),
        )
        .await;
    assert_eq!(invalid_enter.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid_enter.json::<Value>().await.expect("the refusal")["code"],
        json!("invalid_display_name")
    );
    let unknown_enter = fixture
        .post(
            &enter_path,
            DOMAIN,
            Some(&enterer_cookie),
            json!({"display_nam": "Typo"}),
        )
        .await;
    assert_eq!(unknown_enter.status(), StatusCode::BAD_REQUEST);
    let entered = fixture
        .post(
            &enter_path,
            DOMAIN,
            Some(&enterer_cookie),
            json!({"display_name": "  Entered Name  "}),
        )
        .await;
    assert_eq!(entered.status(), StatusCode::OK);
    let entered: Value = entered.json().await.expect("the handoff");
    let handoff = reqwest::Url::parse(entered["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (enter_host, enter_session) = fixture.exchange_handoff(&handoff, address).await;
    let enter_me: Value = fixture
        .get("/api/me", &enter_host, Some(&enter_session))
        .await
        .json()
        .await
        .expect("the entered Membership");
    assert_eq!(enter_me["display_name"], json!("Entered Name"));
    assert_eq!(enter_me["role"], json!("member"));
}

#[tokio::test]
async fn received_direct_invitations_filter_member_state_and_emit_decline_events() {
    let fixture = Fixture::builder().mailer(invitation_mailer()).start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Inbox Filter").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let (host, space_cookie) = fixture.enter_space(&root_cookie, space_id, address).await;

    let (joined, joined_cookie) = fixture
        .account_cookie_named("joined@example.com", "Joined", 1)
        .await;
    let (leaver, leaver_cookie) = fixture
        .account_cookie_named("leaver@example.com", "Leaver", 1)
        .await;
    let (decliner, decliner_cookie) = fixture
        .account_cookie_named("decliner@example.com", "Decliner", 1)
        .await;
    for account in [&joined, &leaver, &decliner] {
        fixture
            ._running
            .hosting
            .cp
            .store()
            .mark_email_verified(account.id)
            .await
            .expect("verify the Account");
    }

    async fn create_direct(fixture: &Fixture, host: &str, cookie: &str, recipient: &str) -> Id {
        let created = fixture
            .post(
                "/api/space/invitations",
                host,
                Some(cookie),
                json!({"recipient": recipient}),
            )
            .await;
        assert_eq!(created.status(), StatusCode::OK);
        let created: Value = created.json().await.expect("the direct invitation");
        created["invitation"]["id"]
            .as_str()
            .expect("an invitation id")
            .parse()
            .expect("an id")
    }
    let _joined_invitation =
        create_direct(&fixture, &host, &space_cookie, "joined@example.com").await;
    let _leaver_invitation =
        create_direct(&fixture, &host, &space_cookie, "leaver@example.com").await;
    let declined_id = create_direct(&fixture, &host, &space_cookie, "decliner@example.com").await;
    let link = fixture
        .post(
            "/api/space/invitations",
            &host,
            Some(&space_cookie),
            json!({"max_uses": 0}),
        )
        .await;
    assert_eq!(link.status(), StatusCode::OK);
    let link: Value = link.json().await.expect("the reusable link");
    let token = space_invitation_token(&link);
    for cookie in [&joined_cookie, &leaver_cookie] {
        let accepted = fixture
            .post(
                "/api/host/space-invitations/accept",
                DOMAIN,
                Some(cookie),
                json!({"token": token}),
            )
            .await;
        assert_eq!(accepted.status(), StatusCode::OK);
    }
    let left = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/leave"),
            DOMAIN,
            Some(&leaver_cookie),
            json!({}),
        )
        .await;
    assert_eq!(left.status(), StatusCode::NO_CONTENT);

    for (cookie, name) in [
        (&joined_cookie, "active member"),
        (&leaver_cookie, "left member"),
    ] {
        let inbox: Value = fixture
            .get("/api/host/space-invitations/received", DOMAIN, Some(cookie))
            .await
            .json()
            .await
            .expect("the filtered inbox");
        assert_eq!(inbox["invitations"], json!([]), "{name}");
        let config: Value = fixture
            .get("/api/host/config", DOMAIN, Some(cookie))
            .await
            .json()
            .await
            .expect("the filtered config");
        assert_eq!(
            config["console"]["invitations"]["pending_count"],
            json!(0),
            "{name}"
        );
    }

    let decliner_inbox: Value = fixture
        .get(
            "/api/host/space-invitations/received",
            DOMAIN,
            Some(&decliner_cookie),
        )
        .await
        .json()
        .await
        .expect("the decliner inbox");
    assert_eq!(
        decliner_inbox["invitations"]
            .as_array()
            .expect("invitations")
            .len(),
        1
    );
    assert_eq!(
        decliner_inbox["invitations"][0]["id"],
        json!(declined_id.to_string())
    );

    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_key)
        .cloned()
        .expect("the open Space");
    let before = runtime
        .server
        .store
        .reader()
        .events_from(Seq::ZERO, 2000)
        .await
        .expect("the Record before decline")
        .events
        .iter()
        .filter(|event| event.kind == EventKind::InvitationChanged)
        .count();
    let declined = fixture
        .post(
            &format!("/api/host/space-invitations/received/{declined_id}/decline"),
            DOMAIN,
            Some(&decliner_cookie),
            json!({}),
        )
        .await;
    assert_eq!(declined.status(), StatusCode::NO_CONTENT);
    let after = runtime
        .server
        .store
        .reader()
        .events_from(Seq::ZERO, 2000)
        .await
        .expect("the Record after decline")
        .events
        .iter()
        .filter(|event| event.kind == EventKind::InvitationChanged)
        .count();
    assert_eq!(after, before + 1, "a decline appends its invitation event");
    let listed: Vec<Value> = fixture
        .get("/api/space/invitations", &host, Some(&space_cookie))
        .await
        .json()
        .await
        .expect("the Owner's invitations");
    let row = listed
        .iter()
        .find(|row| row["id"] == json!(declined_id.to_string()))
        .expect("the declined invitation");
    assert_eq!(row["status"], json!("declined"));
}

#[tokio::test]
async fn direct_invitations_have_a_per_space_pending_limit() {
    let fixture = Fixture::builder().mailer(invitation_mailer()).start().await;
    let root_cookie = fixture.set_up().await;
    let owner: Value = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json()
        .await
        .expect("the Owner");
    let owner_id: Id = owner["id"].as_str().expect("an id").parse().expect("an id");
    let space = fixture.create_space(&root_cookie, "Limit Space").await;
    let space_id: Id = space["id"]
        .as_str()
        .expect("a Space id")
        .parse()
        .expect("an id");
    let address = space["address"].as_str().expect("a Space address");
    let (host, space_cookie) = fixture
        .enter_space(&root_cookie, &space_id.to_string(), address)
        .await;
    let store = fixture._running.hosting.cp.store();
    for index in 0..100 {
        store
            .create_direct_space_invitation(
                owner_id,
                space_id,
                Duration::from_secs(3600),
                None,
                &format!("limit-{index}@example.com"),
                None,
            )
            .await
            .expect("a pending direct invitation");
    }
    let refused = fixture
        .post(
            "/api/space/invitations",
            &host,
            Some(&space_cookie),
            json!({"recipient": "limit-100@example.com"}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(
        refused.json::<Value>().await.expect("the limit refusal"),
        json!({
            "code": "invitation_limit_reached",
            "message": "this Space already has the maximum number of pending direct invitations",
        })
    );
    let link = fixture
        .post(
            "/api/space/invitations",
            &host,
            Some(&space_cookie),
            json!({}),
        )
        .await;
    assert_eq!(
        link.status(),
        StatusCode::OK,
        "the direct-invitation limit must not block link invitations"
    );
}

#[tokio::test]
async fn creating_a_space_invitation_refuses_unknown_fields() {
    let fixture = Fixture::builder().mailer(invitation_mailer()).start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Strict Body").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let (host, space_cookie) = fixture.enter_space(&root_cookie, space_id, address).await;
    let refused = fixture
        .post(
            "/api/space/invitations",
            &host,
            Some(&space_cookie),
            json!({"email": "recipient@example.com"}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused
            .json::<Value>()
            .await
            .expect("the strict body refusal")["code"],
        json!("invalid_argument")
    );
    let listed: Vec<Value> = fixture
        .get("/api/space/invitations", &host, Some(&space_cookie))
        .await
        .json()
        .await
        .expect("the invitation list");
    assert!(
        listed.is_empty(),
        "a misspelled field must not mint an anonymous link: {listed:?}"
    );
}
