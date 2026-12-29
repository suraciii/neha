//! Invitation landing targets: validation, HMAC copy URLs, lookups, and the
//! acceptance paths that apply the landing authority.

use std::sync::Arc;

use super::*;
use neha::record::{GroupMemberRef, GroupPrincipal, GroupRole};
use neha::role::Role;
use neha_record::state::GroupMemberView;

async fn space_post(
    fixture: &Fixture,
    host: &str,
    cookie: &str,
    path: &str,
    body: Value,
) -> reqwest::Response {
    fixture
        .client
        .post(format!("{}{path}", fixture.base))
        .header(reqwest::header::HOST, host)
        .header(reqwest::header::COOKIE, cookie)
        .json(&body)
        .send()
        .await
        .expect("a Space response")
}

async fn space_get(fixture: &Fixture, host: &str, cookie: &str, path: &str) -> reqwest::Response {
    fixture
        .client
        .get(format!("{}{path}", fixture.base))
        .header(reqwest::header::HOST, host)
        .header(reqwest::header::COOKIE, cookie)
        .send()
        .await
        .expect("a Space response")
}

fn space_cookie(response: &reqwest::Response) -> String {
    response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| {
            let (name, value) = cookie.split_once('=')?;
            (name.starts_with("__Host-neha_space_") || name.starts_with("neha_space_")).then(|| {
                let value = value.split(';').next().unwrap_or("");
                format!("{name}={value}")
            })
        })
        .expect("a Space session cookie")
}

fn error_code(response: &Value) -> &str {
    response["code"].as_str().expect("an error code")
}

async fn open_landing_space(
    fixture: &Fixture,
) -> (
    String,
    String,
    String,
    String,
    String,
    Arc<crate::runtime::SpaceRuntime>,
    HostAccount,
) {
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Landing").await;
    let space_id = space["id"].as_str().expect("a Space id").to_owned();
    let address = space["address"]
        .as_str()
        .expect("a Space address")
        .to_owned();
    let (host, owner_cookie) = fixture.enter_space(&root_cookie, &space_id, &address).await;
    let space_key: Id = space_id.parse().expect("a Space id");
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_key)
        .cloned()
        .expect("the open Space");
    let (owner, _) = fixture
        .root_account(&root_cookie)
        .await
        .expect("the Owner Account");
    (
        root_cookie,
        space_id,
        address,
        host,
        owner_cookie,
        runtime,
        owner,
    )
}

async fn local_account(
    fixture: &Fixture,
    runtime: &crate::runtime::SpaceRuntime,
    space_id: Id,
    account: Id,
) -> neha_space::identity::Account {
    let subject = fixture._running.hosting.cp.subject(space_id, account);
    runtime
        .server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
        .await
        .expect("the local identity")
        .expect("the joined Member")
}

fn handed_off_landing(url: &str) -> (String, Option<String>, String) {
    let parsed = reqwest::Url::parse(url).expect("a Space URL");
    let code = parsed
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("a handoff code");
    let landing = parsed
        .query_pairs()
        .find(|(name, _)| name == "landing")
        .map(|(_, value)| value.into_owned());
    (parsed.to_string(), landing, code)
}

async fn exchange_landing_handoff(
    fixture: &Fixture,
    address: &str,
    code: &str,
    landing: Option<&str>,
) -> (reqwest::Response, String) {
    let space_host = format!("{address}.{DOMAIN}");
    let mut path = format!("/__auth?code={code}");
    if let Some(landing) = landing {
        path.push_str(&format!("&landing={landing}"));
    }
    let auth = fixture.get(&path, &space_host, None).await;
    let cookie = space_cookie(&auth);
    (auth, cookie)
}

fn location(response: &reqwest::Response) -> Option<&str> {
    response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
}

async fn invitation_changed_count(runtime: &Arc<crate::runtime::SpaceRuntime>) -> usize {
    runtime
        .server
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 1000)
        .await
        .expect("the Space Record")
        .events
        .iter()
        .filter(|event| event.kind == neha::record::EventKind::InvitationChanged)
        .count()
}

async fn create_board(
    fixture: &Fixture,
    runtime: &crate::runtime::SpaceRuntime,
    acting: &neha_space::identity::Account,
    name: &str,
) -> Id {
    let _ = fixture;
    super::execute_test_command(
        &runtime.server,
        acting,
        CommandCall::BoardCreate {
            name: name.to_owned(),
            description: None,
            users: Vec::new(),
            bots: Vec::new(),
            claimants: Vec::new(),
            tags: Vec::new(),
            public: false,
        },
    )
    .await
    .expect("the Board")["board"]
        .as_str()
        .expect("a Board id")
        .parse()
        .expect("a Board identifier")
}

async fn create_group(
    runtime: &crate::runtime::SpaceRuntime,
    acting: &neha_space::identity::Account,
    name: &str,
) -> Id {
    super::execute_test_command(
        &runtime.server,
        acting,
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            name: name.to_owned(),
            description: None,
            users: Vec::new(),
            bots: Vec::new(),
            public: false,
        }),
    )
    .await
    .expect("the Group")["group"]
        .as_str()
        .expect("a Group id")
        .parse()
        .expect("a Group identifier")
}

#[tokio::test]
async fn landing_invitations_validate_hmac_copy_and_register_into_the_board() {
    let fixture = Fixture::start().await;
    let (root_cookie, space_id, address, host, owner_cookie, runtime, owner) =
        open_landing_space(&fixture).await;
    let space_key: Id = space_id.parse().expect("a Space id");
    let owner_local = local_account(&fixture, &runtime, space_key, owner.id).await;
    let board = create_board(&fixture, &runtime, &owner_local, "Roadmap").await;
    let group = create_group(&runtime, &owner_local, "Research").await;

    // The create body pairs a landing target, refuses a direct invitation that
    // carries one, and validates the target against live Space state.
    for (body, expected) in [
        (
            json!({
                "recipient": "early@example.com",
                "landing_kind": "board",
                "landing_id": board.to_string(),
            }),
            StatusCode::BAD_REQUEST,
        ),
        (json!({"landing_kind": "board"}), StatusCode::BAD_REQUEST),
        (
            json!({"landing_kind": "chat", "landing_id": board.to_string()}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"landing_kind": "board", "landing_id": Id::new().to_string()}),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let refused = space_post(
            &fixture,
            &host,
            &owner_cookie,
            "/api/space/invitations",
            body,
        )
        .await;
        assert_eq!(refused.status(), expected);
    }

    let created = space_post(
        &fixture,
        &host,
        &owner_cookie,
        "/api/space/invitations",
        json!({
            "label": "Roadmap invite",
            "max_uses": 1,
            "landing_kind": "board",
            "landing_id": board.to_string(),
        }),
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created: Value = created.json().await.expect("the created invitation");
    let invitation = &created["invitation"];
    let invitation_id: Id = invitation["id"]
        .as_str()
        .expect("an invitation id")
        .parse()
        .expect("an invitation identifier");
    assert_eq!(invitation["kind"], json!("link"));
    assert_eq!(invitation["status"], json!("pending"));
    assert_eq!(invitation["can_manage"], json!(true));
    assert_eq!(invitation["landing_kind"], json!("board"));
    assert_eq!(invitation["landing_id"], json!(board.to_string()));
    assert_eq!(invitation["landing_title"], json!("Roadmap"));
    let url = created["url"].as_str().expect("an invitation URL");
    assert!(url.starts_with(&format!("{ORIGIN}/space-invite#")));
    let token = url
        .split_once('#')
        .map(|(_, token)| token)
        .expect("a token fragment");
    assert_eq!(token.len(), 43);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .sealer()
            .space_invitation_token(invitation_id)
            .expect("the derived token"),
        token,
        "a Link invitation derives its token from the Deployment key and id"
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_invitation_token_hash(invitation_id)
            .await
            .expect("the stored token digest"),
        Some(neha_host::store::hash_token(token))
    );

    let listed = space_get(&fixture, &host, &owner_cookie, "/api/space/invitations").await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: Value = listed.json().await.expect("the invitation list");
    let row = listed
        .as_array()
        .expect("invitation rows")
        .iter()
        .find(|row| row["id"] == json!(invitation_id.to_string()))
        .expect("the created invitation");
    assert_eq!(row["landing_kind"], json!("board"));
    assert_eq!(row["landing_id"], json!(board.to_string()));
    assert_eq!(row["landing_title"], json!("Roadmap"));
    assert_eq!(row["can_manage"], json!(true));

    let status = space_get(
        &fixture,
        &host,
        &owner_cookie,
        &format!("/api/space/invitations/{invitation_id}"),
    )
    .await;
    assert_eq!(status.status(), StatusCode::OK);
    assert_eq!(
        status
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store"),
        "invitation status must never be cached"
    );
    let status: Value = status.json().await.expect("the status");
    assert_eq!(status["status"], json!("pending"));
    assert_eq!(status["can_manage"], json!(true));
    assert_eq!(status["landing_title"], json!("Roadmap"));

    let copy = space_get(
        &fixture,
        &host,
        &owner_cookie,
        &format!("/api/space/invitations/{invitation_id}/url"),
    )
    .await;
    assert_eq!(copy.status(), StatusCode::OK);
    assert_eq!(
        copy.headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store"),
        "an invitation URL must never be cached"
    );
    assert_eq!(
        copy.json::<Value>().await.expect("the URL")["url"],
        json!(url)
    );

    let lookup = fixture.lookup_space_invitation(token).await;
    assert_eq!(lookup.status(), StatusCode::OK);
    let preview: Value = lookup.json().await.expect("the preview");
    assert_eq!(preview["landing_kind"], json!("board"));
    assert_eq!(preview["landing_id"], json!(board.to_string()));
    assert_eq!(preview["landing_title"], json!("Roadmap"));

    // The registration path consumes the invitation, opens the Space through
    // `/__auth` with its landing, records the invitation-changed notice, and
    // grants the minimum Board role.
    let notices_before = invitation_changed_count(&runtime).await;
    let registered = fixture
        .register_space_invitation(
            token,
            "board-member@example.com",
            "Board Member",
            "correct horse battery",
            None,
            None,
        )
        .await;
    assert_eq!(registered.status(), StatusCode::OK);
    let member_root_cookie = session_cookie(&registered, "__Host-neha_host");
    let registered: Value = registered.json().await.expect("the registration");
    let member_id: Id = registered["account"]["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .expect("an Account identifier");
    let handoff_url = registered["url"].as_str().expect("a handoff URL");
    let (_, landing, code) = handed_off_landing(handoff_url);
    assert_eq!(landing.as_deref(), Some(format!("board:{board}").as_str()));
    let (auth, member_space_cookie) =
        exchange_landing_handoff(&fixture, &address, &code, Some(&format!("board:{board}"))).await;
    assert_eq!(
        location(&auth),
        Some(format!("/?auth=ok&landing=board%3A{board}").as_str())
    );
    assert!(
        invitation_changed_count(&runtime).await > notices_before,
        "accepting an invitation records a secret-free InvitationChanged notice"
    );
    let member_local = local_account(&fixture, &runtime, space_key, member_id).await;
    {
        let state = runtime.server.state.read().expect("the Space state");
        assert!(
            state.reads_board(board, member_local.id).is_some(),
            "accepting the invitation grants Board read access"
        );
        assert!(
            board_member_role(&state.boards[&board].members, member_local.id)
                == Some(GroupRole::Post)
        );
    }

    // A non-manager Member may read the invitation metadata without the right
    // to copy its URL.
    let member_status = space_get(
        &fixture,
        &host,
        &member_space_cookie,
        &format!("/api/space/invitations/{invitation_id}"),
    )
    .await;
    assert_eq!(member_status.status(), StatusCode::OK);
    let member_status: Value = member_status.json().await.expect("the status");
    assert_eq!(member_status["status"], json!("used"));
    assert_eq!(member_status["can_manage"], json!(false));
    assert_eq!(member_status["landing_title"], json!("Roadmap"));
    let member_copy = space_get(
        &fixture,
        &host,
        &member_space_cookie,
        &format!("/api/space/invitations/{invitation_id}/url"),
    )
    .await;
    assert_eq!(member_copy.status(), StatusCode::FORBIDDEN);

    let used_copy = space_get(
        &fixture,
        &host,
        &owner_cookie,
        &format!("/api/space/invitations/{invitation_id}/url"),
    )
    .await;
    assert_eq!(used_copy.status(), StatusCode::CONFLICT);
    assert_eq!(
        error_code(&used_copy.json::<Value>().await.expect("the refusal")),
        "invitation_not_pending"
    );

    // The token acceptance path lands a Group invitation and its retry is
    // idempotent.
    let group_created = space_post(
        &fixture,
        &host,
        &owner_cookie,
        "/api/space/invitations",
        json!({"landing_kind": "group", "landing_id": group.to_string()}),
    )
    .await;
    assert_eq!(group_created.status(), StatusCode::OK);
    let group_created: Value = group_created.json().await.expect("the Group invitation");
    let group_invitation_id: Id = group_created["invitation"]["id"]
        .as_str()
        .expect("an invitation id")
        .parse()
        .expect("an invitation identifier");
    assert_eq!(
        group_created["invitation"]["landing_title"],
        json!("Research")
    );
    assert_eq!(group_created["invitation"]["max_uses"], json!(1));
    let group_url = group_created["url"].as_str().expect("the Group URL");
    let group_token = group_url
        .split_once('#')
        .map(|(_, token)| token)
        .expect("a token fragment");
    let group_notices_before = invitation_changed_count(&runtime).await;
    for _ in 0..2 {
        let accepted = fixture
            .post(
                "/api/host/space-invitations/accept",
                DOMAIN,
                Some(&member_root_cookie),
                json!({"token": group_token}),
            )
            .await;
        assert_eq!(accepted.status(), StatusCode::OK);
        let accepted: Value = accepted.json().await.expect("the acceptance");
        let (_, landing, _) = handed_off_landing(accepted["url"].as_str().expect("a handoff URL"));
        assert_eq!(landing.as_deref(), Some(format!("group:{group}").as_str()));
    }
    assert!(
        invitation_changed_count(&runtime).await >= group_notices_before + 2,
        "each accepted entry records its InvitationChanged notice"
    );
    let group_invitation = fixture
        ._running
        .hosting
        .cp
        .store()
        .space_invitation_by_id(group_invitation_id)
        .await
        .expect("the Group invitation")
        .expect("the stored Group invitation");
    assert_eq!(
        group_invitation.use_count, 1,
        "an existing Member consumes one use of a landing invitation"
    );
    assert_eq!(group_invitation.used_by, Some(member_id));
    assert!(group_invitation.used_at.is_some());
    {
        let state = runtime.server.state.read().expect("the Space state");
        assert_eq!(
            state.group_role(group, member_local.id),
            Some(GroupRole::Post)
        );
        assert_eq!(
            state.groups[&group]
                .members
                .iter()
                .filter(|member| {
                    matches!(member.member, GroupMemberRef::User { id } if id == member_local.id)
                })
                .count(),
            1,
            "a retried acceptance adds its Group Grant only once"
        );
    }
    let group_copy = space_get(
        &fixture,
        &host,
        &owner_cookie,
        &format!("/api/space/invitations/{group_invitation_id}/url"),
    )
    .await;
    assert_eq!(group_copy.status(), StatusCode::CONFLICT);
    assert_eq!(
        error_code(&group_copy.json::<Value>().await.expect("the refusal")),
        "invitation_not_pending"
    );
    let member_group_copy = space_get(
        &fixture,
        &host,
        &member_space_cookie,
        &format!("/api/space/invitations/{group_invitation_id}/url"),
    )
    .await;
    assert_eq!(member_group_copy.status(), StatusCode::FORBIDDEN);

    // A direct invitation has no copyable link.
    let direct = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_direct_space_invitation(
            owner.id,
            space_key,
            Duration::from_secs(60),
            None,
            "direct@example.com",
            None,
        )
        .await
        .expect("a direct invitation");
    let direct_copy = space_get(
        &fixture,
        &host,
        &owner_cookie,
        &format!("/api/space/invitations/{}/url", direct.id),
    )
    .await;
    assert_eq!(direct_copy.status(), StatusCode::CONFLICT);
    assert_eq!(
        error_code(&direct_copy.json::<Value>().await.expect("the refusal")),
        "invitation_not_link"
    );

    // A legacy random-token invitation (digest not derived from the key)
    // refuses to reveal or re-derive a link.
    let (_legacy_token, legacy) = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_space_invitation(
            owner.id,
            space_key,
            Duration::from_secs(60),
            Some("legacy"),
            1,
            None,
            None,
            &[0; 32],
        )
        .await
        .expect("a legacy invitation");
    let legacy_copy = space_get(
        &fixture,
        &host,
        &owner_cookie,
        &format!("/api/space/invitations/{}/url", legacy.id),
    )
    .await;
    assert_eq!(legacy_copy.status(), StatusCode::CONFLICT);
    assert_eq!(
        error_code(&legacy_copy.json::<Value>().await.expect("the refusal")),
        "invitation_url_unavailable"
    );

    // Deleting the landing target omits every landing field from lookup and
    // status without blocking either read.
    let pending = space_post(
        &fixture,
        &host,
        &owner_cookie,
        "/api/space/invitations",
        json!({"landing_kind": "board", "landing_id": board.to_string()}),
    )
    .await;
    assert_eq!(pending.status(), StatusCode::OK);
    let pending: Value = pending.json().await.expect("the pending invitation");
    let pending_id = pending["invitation"]["id"]
        .as_str()
        .expect("an invitation id");
    let pending_token = pending["url"]
        .as_str()
        .expect("the invitation URL")
        .split_once('#')
        .map(|(_, token)| token)
        .expect("a token fragment");
    let preview = fixture.lookup_space_invitation(pending_token).await;
    assert_eq!(preview.status(), StatusCode::OK);
    assert_eq!(
        preview.json::<Value>().await.expect("the preview")["landing_title"],
        json!("Roadmap")
    );
    super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::BoardDelete { board },
    )
    .await
    .expect("delete the Board");
    let preview = fixture.lookup_space_invitation(pending_token).await;
    assert_eq!(preview.status(), StatusCode::OK);
    let preview: Value = preview.json().await.expect("the preview");
    assert!(preview.get("landing_kind").is_none());
    assert!(preview.get("landing_id").is_none());
    assert!(preview.get("landing_title").is_none());
    let status = space_get(
        &fixture,
        &host,
        &owner_cookie,
        &format!("/api/space/invitations/{pending_id}"),
    )
    .await;
    assert_eq!(status.status(), StatusCode::OK);
    let status: Value = status.json().await.expect("the status");
    assert!(status.get("landing_kind").is_none());
    assert!(status.get("landing_id").is_none());
    assert!(status.get("landing_title").is_none());
    let listed = space_get(&fixture, &host, &owner_cookie, "/api/space/invitations").await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: Value = listed.json().await.expect("the invitation list");
    let pending_row = listed
        .as_array()
        .expect("invitation rows")
        .iter()
        .find(|row| row["id"] == json!(pending_id))
        .expect("the pending invitation");
    assert!(pending_row.get("landing_kind").is_none());
    assert!(pending_row.get("landing_id").is_none());
    assert!(pending_row.get("landing_title").is_none());
    drop(root_cookie);
}

fn board_member_role(members: &[GroupMemberView], user: Id) -> Option<GroupRole> {
    members.iter().find_map(|member| match member.member {
        GroupMemberRef::User { id } if id == user => Some(member.role),
        _ => None,
    })
}

#[tokio::test]
async fn directory_subject_auth_and_membership_checks_gate_invitation_access() {
    let fixture = Fixture::start().await;
    let (_root_cookie, space_id, address, host, _owner_cookie, runtime, owner) =
        open_landing_space(&fixture).await;
    let space_key: Id = space_id.parse().expect("a Space id");
    let owner_local = local_account(&fixture, &runtime, space_key, owner.id).await;
    let board = create_board(&fixture, &runtime, &owner_local, "Roadmap").await;
    let directory = fixture._running.hosting.directory();
    let owner_subject = fixture._running.hosting.cp.subject(space_key, owner.id);

    let created = directory
        .create_invitation_for_subject(
            &space_id,
            &owner_subject,
            Some("tool"),
            2,
            Some("board"),
            Some(board),
            Some("tool:request"),
        )
        .await
        .expect("a subject-keyed invitation");
    assert_eq!(created.label.as_deref(), Some("tool"));
    assert_eq!(created.landing_kind.as_deref(), Some("board"));
    assert_eq!(created.landing_id, Some(board));
    assert_eq!(created.landing_title.as_deref(), Some("Roadmap"));
    assert!(created.can_manage);
    assert_eq!(created.status, "pending");

    let replay = directory
        .create_invitation_for_subject(
            &space_id,
            &owner_subject,
            Some("tool"),
            2,
            Some("board"),
            Some(board),
            Some("tool:request"),
        )
        .await
        .expect("the idempotent replay");
    assert_eq!(replay.id, created.id);
    let url = directory
        .invitation_url_for_subject(&space_id, &owner_subject, created.id)
        .await
        .expect("the derived URL");
    let token = url
        .strip_prefix(&format!("{ORIGIN}/space-invite#"))
        .expect("a root-origin link");
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .sealer()
            .space_invitation_token(created.id)
            .expect("the derived token"),
        token
    );

    let unknown = directory
        .create_invitation_for_subject(&space_id, "no-such-subject", None, 1, None, None, None)
        .await
        .expect_err("an unknown subject cannot create an invitation");
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);

    // Join one member through the ordinary invitation path.
    let created_link = fixture
        .create_space_invitation(&_root_cookie, &space_id)
        .await;
    let token = super::space_invitation_token(&created_link);
    let (member, member_root_cookie) = fixture.account_cookie("member@example.com", 1).await;
    let accepted = fixture
        .accept_space_invitation(&member_root_cookie, &token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted: Value = accepted.json().await.expect("the acceptance");
    let (_, _, code) = handed_off_landing(accepted["url"].as_str().expect("a handoff URL"));
    let (_, member_space_cookie) = exchange_landing_handoff(&fixture, &address, &code, None).await;
    let member_subject = fixture._running.hosting.cp.subject(space_key, member.id);
    let (_, member_session) = fixture
        .root_account(&member_root_cookie)
        .await
        .expect("the Member Session");
    let (_owner_account, owner_session) = fixture
        .root_account(&_root_cookie)
        .await
        .expect("the Owner Session");

    let status = directory
        .invitation_status(&space_id, member_session.id, created.id)
        .await
        .expect("a Member reads the invitation");
    assert_eq!(status.status, "pending");
    assert!(!status.can_manage);
    assert_eq!(status.landing_title.as_deref(), Some("Roadmap"));
    let forbidden = directory
        .invitation_url(&space_id, member_session.id, created.id)
        .await
        .expect_err("a non-creator Member cannot copy the link");
    assert_eq!(forbidden.status, StatusCode::FORBIDDEN);
    let subject_forbidden = directory
        .invitation_url_for_subject(&space_id, &member_subject, created.id)
        .await
        .expect_err("a non-creator Member subject cannot copy the link");
    assert_eq!(subject_forbidden.status, StatusCode::FORBIDDEN);
    let subject_create = directory
        .create_invitation_for_subject(&space_id, &member_subject, None, 1, None, None, None)
        .await
        .expect_err("a non-admin Member subject cannot create an invitation");
    assert_eq!(subject_create.status, StatusCode::NOT_FOUND);

    let owner_status = directory
        .invitation_status(&space_id, owner_session.id, created.id)
        .await
        .expect("the Owner reads the invitation");
    assert!(owner_status.can_manage);
    let owner_url = directory
        .invitation_url(&space_id, owner_session.id, created.id)
        .await
        .expect("the Owner copies the link");
    assert_eq!(owner_url, url);

    // A session of an Account that belongs to no Membership is refused, and an
    // invitation from another Space is absent rather than disclosed.
    let outsider = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_account("outsider@example.com", "Outsider", "unused", false, 1)
        .await
        .expect("an outsider Account");
    let outsider_session = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_session(outsider.id, "browser", "", &[5; 32])
        .await
        .expect("an outsider Session");
    let absent = directory
        .invitation_status(&space_id, outsider_session.id, created.id)
        .await
        .expect_err("a non-member session cannot read an invitation");
    assert_eq!(absent.status, StatusCode::NOT_FOUND);
    let absent = directory
        .invitation_status(&space_id, owner_session.id, Id::new())
        .await
        .expect_err("an unknown invitation is absent");
    assert_eq!(absent.status, StatusCode::NOT_FOUND);
    // The invitation metadata route itself remains readable by the member.
    let member_status = space_get(
        &fixture,
        &host,
        &member_space_cookie,
        &format!("/api/space/invitations/{}", created.id),
    )
    .await;
    assert_eq!(member_status.status(), StatusCode::OK);
    assert_eq!(
        member_status.json::<Value>().await.expect("the status")["can_manage"],
        json!(false)
    );
}

#[tokio::test]
async fn invitation_landing_acceptance_paths_never_downgrade_and_skip_lost_grants() {
    let fixture = Fixture::start().await;
    let (root_cookie, space_id, address, host, _owner_cookie, runtime, owner) =
        open_landing_space(&fixture).await;
    let space_key: Id = space_id.parse().expect("a Space id");
    let owner_local = local_account(&fixture, &runtime, space_key, owner.id).await;
    let board = create_board(&fixture, &runtime, &owner_local, "Roadmap").await;
    let group = create_group(&runtime, &owner_local, "Research").await;
    let directory = fixture._running.hosting.directory();

    // `accept_space_invitation_by_id` (the Desktop handoff path) applies the
    // Board landing authority.
    let board_by_id = directory
        .create_invitation_for_subject(
            &space_id,
            &fixture._running.hosting.cp.subject(space_key, owner.id),
            Some("by-id"),
            1,
            Some("board"),
            Some(board),
            Some("by-id"),
        )
        .await
        .expect("a Board invitation");
    let by_id_account = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_account("byid@example.com", "ById", "unused", false, 1)
        .await
        .expect("an Account");
    let session_token = fixture
        ._running
        .hosting
        .cp
        .issue_host_session(by_id_account.id, "browser", "")
        .await
        .expect("a Session token");
    let (_, by_id_session) = fixture
        ._running
        .hosting
        .cp
        .store()
        .authenticate(&neha_host::store::hash_token(&session_token))
        .await
        .expect("the Session")
        .expect("the stored Session");
    let notices_before = invitation_changed_count(&runtime).await;
    let entered = fixture
        ._running
        .hosting
        .cp
        .accept_space_invitation_by_id(&by_id_account, &by_id_session, board_by_id.id)
        .await
        .expect("the by-id acceptance");
    assert!(
        invitation_changed_count(&runtime).await > notices_before,
        "a by-id acceptance records its InvitationChanged notice"
    );
    assert!(
        entered.contains(&format!("landing=board%3A{board}")),
        "the acceptance URL carries the landing: {entered}"
    );
    let by_id_local = local_account(&fixture, &runtime, space_key, by_id_account.id).await;
    assert!(
        board_member_role(
            &runtime.server.state.read().expect("the Space state").boards[&board].members,
            by_id_local.id
        ) == Some(GroupRole::Post)
    );
    drop(board_by_id);

    // A Member who already holds a higher Board or Group role keeps it when a
    // landing invitation is retried.
    let (existing, existing_root_cookie) = fixture.account_cookie("existing@example.com", 1).await;
    let plain = fixture
        .create_space_invitation(&root_cookie, &space_id)
        .await;
    let plain_token = super::space_invitation_token(&plain);
    let accepted = fixture
        .accept_space_invitation(&existing_root_cookie, &plain_token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted: Value = accepted.json().await.expect("the acceptance");
    let (_, _, code) = handed_off_landing(accepted["url"].as_str().expect("a handoff URL"));
    let (_, existing_space_cookie) =
        exchange_landing_handoff(&fixture, &address, &code, None).await;
    let existing_local = local_account(&fixture, &runtime, space_key, existing.id).await;
    super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::BoardGrantSet {
            board,
            principal: GroupPrincipal::User {
                id: existing_local.id,
            },
            role: GroupRole::Manage,
        },
    )
    .await
    .expect("grant Board manage");
    super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::GroupGrantSet {
            group,
            principal: GroupPrincipal::User {
                id: existing_local.id,
            },
            role: GroupRole::Manage,
        },
    )
    .await
    .expect("grant Group manage");
    let board_invite = directory
        .create_invitation_for_subject(
            &space_id,
            &fixture._running.hosting.cp.subject(space_key, owner.id),
            Some("keep-board"),
            1,
            Some("board"),
            Some(board),
            Some("keep-board"),
        )
        .await
        .expect("a Board invitation");
    let board_invite_token = fixture
        ._running
        .hosting
        .cp
        .sealer()
        .space_invitation_token(board_invite.id)
        .expect("the derived token");
    let accepted = fixture
        .accept_space_invitation_named(&existing_root_cookie, &board_invite_token, None)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let group_invite = directory
        .create_invitation_for_subject(
            &space_id,
            &fixture._running.hosting.cp.subject(space_key, owner.id),
            Some("keep-group"),
            1,
            Some("group"),
            Some(group),
            Some("keep-group"),
        )
        .await
        .expect("a Group invitation");
    let group_invite_token = fixture
        ._running
        .hosting
        .cp
        .sealer()
        .space_invitation_token(group_invite.id)
        .expect("the derived token");
    let accepted = fixture
        .accept_space_invitation_named(&existing_root_cookie, &group_invite_token, None)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    {
        let state = runtime.server.state.read().expect("the Space state");
        assert_eq!(
            board_member_role(&state.boards[&board].members, existing_local.id),
            Some(GroupRole::Manage),
            "an existing higher Board Grant is never downgraded"
        );
        assert_eq!(
            state.group_role(group, existing_local.id),
            Some(GroupRole::Manage),
            "an existing higher Group role is never downgraded"
        );
    }
    let member_status = space_get(
        &fixture,
        &host,
        &existing_space_cookie,
        &format!("/api/space/invitations/{}", board_invite.id),
    )
    .await;
    assert_eq!(member_status.status(), StatusCode::OK);
    assert_eq!(
        member_status.json::<Value>().await.expect("the status")["can_manage"],
        json!(false)
    );

    // An inviter who lost manage authority before acceptance is skipped without
    // blocking the Member's safe entry.
    let admin_account = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_account("admin@example.com", "Admin", "unused", false, 1)
        .await
        .expect("an Admin Account");
    let admin_invitation = fixture
        .create_space_invitation(&root_cookie, &space_id)
        .await;
    let admin_token = super::space_invitation_token(&admin_invitation);
    let _admin_root_cookie = {
        let token = fixture
            ._running
            .hosting
            .cp
            .issue_host_session(admin_account.id, "browser", "")
            .await
            .expect("the Admin Session");
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            reqwest::header::HOST,
            axum::http::HeaderValue::from_static(DOMAIN),
        );
        let req = fixture
            .client
            .post(format!(
                "{}/api/host/space-invitations/accept",
                fixture.base
            ))
            .header(reqwest::header::HOST, DOMAIN)
            .header(reqwest::header::ORIGIN, ORIGIN)
            .header(
                reqwest::header::COOKIE,
                fixture._running.hosting.cp.session_cookie(&headers, &token),
            )
            .json(&json!({"token": admin_token}));
        let response = req.send().await.expect("the Admin acceptance");
        assert_eq!(response.status(), StatusCode::OK);
        fixture._running.hosting.cp.session_cookie(&headers, &token)
    };
    let admin_local = local_account(&fixture, &runtime, space_key, admin_account.id).await;
    super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::UserSetRole {
            user: admin_local.id,
            role: Role::Admin,
        },
    )
    .await
    .expect("promote the Admin");
    super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::BoardGrantSet {
            board,
            principal: GroupPrincipal::User { id: admin_local.id },
            role: GroupRole::Manage,
        },
    )
    .await
    .expect("grant the Admin Board manage");
    let revoked_board_invite = fixture
        ._running
        .hosting
        .cp
        .create_space_invitation_idempotent(
            &admin_account,
            space_key,
            Some("lost inviter"),
            1,
            Some("board"),
            Some(board),
            Some("lost-inviter"),
        )
        .await
        .expect("the Admin invitation")
        .1;
    super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::BoardGrantRevoke {
            board,
            principal: GroupPrincipal::User { id: admin_local.id },
        },
    )
    .await
    .expect("revoke Board manage");
    let invitee_account = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_account(
            "lost-invitee@example.com",
            "Lost Invitee",
            "unused",
            false,
            1,
        )
        .await
        .expect("an invitee Account");
    let invitee_session_token = fixture
        ._running
        .hosting
        .cp
        .issue_host_session(invitee_account.id, "browser", "")
        .await
        .expect("the invitee Session");
    let (_, invitee_session) = fixture
        ._running
        .hosting
        .cp
        .store()
        .authenticate(&neha_host::store::hash_token(&invitee_session_token))
        .await
        .expect("the Session")
        .expect("the stored Session");
    let invitee_token = fixture
        ._running
        .hosting
        .cp
        .sealer()
        .space_invitation_token(revoked_board_invite.id)
        .expect("the invite token");
    let accepted = fixture
        .accept_space_invitation_named(
            &format!("__Host-neha_host={invitee_session_token}"),
            &invitee_token,
            None,
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let invitee_local = local_account(&fixture, &runtime, space_key, invitee_account.id).await;
    assert!(
        runtime
            .server
            .state
            .read()
            .expect("the Space state")
            .reads_board(board, invitee_local.id)
            .is_none(),
        "an inviter without manage authority grants nothing"
    );
    drop((revoked_board_invite, invitee_session));
    drop(existing_space_cookie);
    let _ = host;
}

#[tokio::test]
async fn archived_landing_target_is_skipped_without_blocking_entry() {
    let fixture = Fixture::start().await;
    let (root_cookie, space_id, address, _host, owner_cookie, runtime, owner) =
        open_landing_space(&fixture).await;
    let space_key: Id = space_id.parse().expect("a Space id");
    let owner_local = local_account(&fixture, &runtime, space_key, owner.id).await;
    let archived_board = create_board(&fixture, &runtime, &owner_local, "Archive").await;
    let directory = fixture._running.hosting.directory();
    let archived_invite = directory
        .create_invitation_for_subject(
            &space_id,
            &fixture._running.hosting.cp.subject(space_key, owner.id),
            Some("archived"),
            1,
            Some("board"),
            Some(archived_board),
            Some("archived"),
        )
        .await
        .expect("a Board invitation");
    super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::BoardArchive {
            board: archived_board,
            archived: true,
        },
    )
    .await
    .expect("archive the Board");
    let (member, member_root_cookie) = fixture
        .account_cookie("archive-member@example.com", 1)
        .await;
    let token = fixture
        ._running
        .hosting
        .cp
        .sealer()
        .space_invitation_token(archived_invite.id)
        .expect("the derived token");
    let accepted = fixture
        .accept_space_invitation(&member_root_cookie, &token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted: Value = accepted.json().await.expect("the acceptance");
    let (_, _, code) = handed_off_landing(accepted["url"].as_str().expect("a handoff URL"));
    let (_, _space_cookie) = exchange_landing_handoff(&fixture, &address, &code, None).await;
    let member_local = local_account(&fixture, &runtime, space_key, member.id).await;
    assert!(
        runtime
            .server
            .state
            .read()
            .expect("the Space state")
            .reads_board(archived_board, member_local.id)
            .is_none(),
        "an archived target is skipped without blocking membership"
    );
    drop((root_cookie, owner_cookie));
}

async fn join_member(
    fixture: &Fixture,
    root_cookie: &str,
    space_id: &str,
    address: &str,
    email: &str,
) -> (HostAccount, String, String) {
    let created = fixture.create_space_invitation(root_cookie, space_id).await;
    let token = super::space_invitation_token(&created);
    let display_name = email.split('@').next().unwrap_or("Member");
    let (account, member_root_cookie) = fixture.account_cookie_named(email, display_name, 1).await;
    let accepted = fixture
        .accept_space_invitation(&member_root_cookie, &token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted: Value = accepted.json().await.expect("the acceptance");
    let (_, _, code) = handed_off_landing(accepted["url"].as_str().expect("a handoff URL"));
    let (_, member_space_cookie) = exchange_landing_handoff(fixture, address, &code, None).await;
    (account, member_root_cookie, member_space_cookie)
}

#[tokio::test]
async fn finite_landing_invitation_charges_existing_members_and_expiry_blocks_replay() {
    let fixture = Fixture::start().await;
    let (root_cookie, space_id, address, host, owner_cookie, runtime, owner) =
        open_landing_space(&fixture).await;
    let space_key: Id = space_id.parse().expect("a Space id");
    let owner_local = local_account(&fixture, &runtime, space_key, owner.id).await;
    let board = create_board(&fixture, &runtime, &owner_local, "Private Roadmap").await;
    let (member_a, member_a_root, _) = join_member(
        &fixture,
        &root_cookie,
        &space_id,
        &address,
        "member-a@example.com",
    )
    .await;
    let (member_b, member_b_root, _) = join_member(
        &fixture,
        &root_cookie,
        &space_id,
        &address,
        "member-b@example.com",
    )
    .await;
    let member_a_local = local_account(&fixture, &runtime, space_key, member_a.id).await;
    let member_b_local = local_account(&fixture, &runtime, space_key, member_b.id).await;
    assert!(
        runtime
            .server
            .state
            .read()
            .expect("the Space state")
            .reads_board(board, member_b_local.id)
            .is_none(),
        "the private Board starts unreadable to an existing Space Member"
    );

    let created = space_post(
        &fixture,
        &host,
        &owner_cookie,
        "/api/space/invitations",
        json!({
            "label": "Private Board once",
            "max_uses": 1,
            "landing_kind": "board",
            "landing_id": board.to_string(),
        }),
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created: Value = created.json().await.expect("the landing invitation");
    let invitation_id: Id = created["invitation"]["id"]
        .as_str()
        .expect("an invitation id")
        .parse()
        .expect("an invitation identifier");
    let token = created["url"]
        .as_str()
        .expect("the invitation URL")
        .split_once('#')
        .map(|(_, token)| token)
        .expect("a token fragment")
        .to_owned();

    let accepted = fixture
        .accept_space_invitation(&member_a_root, &token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted: Value = accepted.json().await.expect("the acceptance");
    assert!(
        accepted["url"]
            .as_str()
            .expect("a handoff URL")
            .contains(&format!("landing=board%3A{board}")),
        "an existing Member redeeming a live landing invitation lands on its target"
    );
    let stored = fixture
        ._running
        .hosting
        .cp
        .store()
        .space_invitation_by_id(invitation_id)
        .await
        .expect("the invitation")
        .expect("the stored invitation");
    assert_eq!(
        stored.use_count, 1,
        "an existing Member consumes one use of a landing invitation"
    );
    assert_eq!(stored.used_by, Some(member_a.id));
    assert!(stored.used_at.is_some());
    {
        let state = runtime.server.state.read().expect("the Space state");
        assert_eq!(
            board_member_role(&state.boards[&board].members, member_a_local.id),
            Some(GroupRole::Post)
        );
        assert!(state.reads_board(board, member_a_local.id).is_some());
    }

    let refused = fixture
        .accept_space_invitation(&member_b_root, &token)
        .await;
    assert_eq!(
        refused.status(),
        StatusCode::BAD_REQUEST,
        "an exhausted landing link refuses another existing Member"
    );
    let stored = fixture
        ._running
        .hosting
        .cp
        .store()
        .space_invitation_by_id(invitation_id)
        .await
        .expect("the invitation")
        .expect("the stored invitation");
    assert_eq!(stored.use_count, 1);
    assert_eq!(stored.used_by, Some(member_a.id));
    {
        let state = runtime.server.state.read().expect("the Space state");
        assert!(
            state.reads_board(board, member_b_local.id).is_none(),
            "the refused existing Member gains no Board authority"
        );
        assert_eq!(
            board_member_role(&state.boards[&board].members, member_b_local.id),
            None
        );
    }

    // Revoking the landing Grant must not let the consumed link restore it on
    // the same Account's retry.
    super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::BoardGrantRevoke {
            board,
            principal: GroupPrincipal::User {
                id: member_a_local.id,
            },
        },
    )
    .await
    .expect("revoke the landing grant");
    assert!(
        runtime
            .server
            .state
            .read()
            .expect("the Space state")
            .reads_board(board, member_a_local.id)
            .is_none()
    );
    let retried = fixture
        .accept_space_invitation(&member_a_root, &token)
        .await;
    assert_eq!(
        retried.status(),
        StatusCode::OK,
        "the consuming Account may retry an unexpired consumed landing link"
    );
    {
        let state = runtime.server.state.read().expect("the Space state");
        assert!(
            state.reads_board(board, member_a_local.id).is_none(),
            "a revoked landing Grant must never self-restore from the old link"
        );
        assert_eq!(
            board_member_role(&state.boards[&board].members, member_a_local.id),
            None
        );
    }
    let stored = fixture
        ._running
        .hosting
        .cp
        .store()
        .space_invitation_by_id(invitation_id)
        .await
        .expect("the invitation")
        .expect("the stored invitation");
    assert_eq!(stored.use_count, 1);
    assert_eq!(stored.used_by, Some(member_a.id));

    fixture
        ._running
        .hosting
        .cp
        .store()
        .set_space_invitation_expiry_for_test(invitation_id, 0)
        .await
        .expect("expire the consumed landing link");
    let expired = fixture
        .accept_space_invitation(&member_a_root, &token)
        .await;
    assert_eq!(
        expired.status(),
        StatusCode::BAD_REQUEST,
        "an expired consumed landing link must not replay"
    );
    assert!(
        runtime
            .server
            .state
            .read()
            .expect("the Space state")
            .reads_board(board, member_a_local.id)
            .is_none()
    );
}

#[tokio::test]
async fn plain_invitations_stay_idempotent_for_existing_members_and_charge_new_members() {
    let fixture = Fixture::start().await;
    let (root_cookie, space_id, address, host, owner_cookie, runtime, owner) =
        open_landing_space(&fixture).await;
    let space_key: Id = space_id.parse().expect("a Space id");
    let owner_local = local_account(&fixture, &runtime, space_key, owner.id).await;
    let board = create_board(&fixture, &runtime, &owner_local, "Plain").await;
    let (_member_a, member_a_root, _) = join_member(
        &fixture,
        &root_cookie,
        &space_id,
        &address,
        "plain-existing@example.com",
    )
    .await;

    let plain = space_post(
        &fixture,
        &host,
        &owner_cookie,
        "/api/space/invitations",
        json!({"label": "plain", "max_uses": 1}),
    )
    .await;
    assert_eq!(plain.status(), StatusCode::OK);
    let plain: Value = plain.json().await.expect("the plain invitation");
    let plain_id: Id = plain["invitation"]["id"]
        .as_str()
        .expect("an invitation id")
        .parse()
        .expect("an invitation identifier");
    let plain_token = plain["url"]
        .as_str()
        .expect("the invitation URL")
        .split_once('#')
        .map(|(_, token)| token)
        .expect("a token fragment")
        .to_owned();

    for _ in 0..2 {
        let accepted = fixture
            .accept_space_invitation(&member_a_root, &plain_token)
            .await;
        assert_eq!(accepted.status(), StatusCode::OK);
        let accepted: Value = accepted.json().await.expect("the acceptance");
        assert!(
            handed_off_landing(accepted["url"].as_str().expect("a handoff URL"))
                .1
                .is_none(),
            "a plain invitation carries no landing"
        );
    }
    let stored = fixture
        ._running
        .hosting
        .cp
        .store()
        .space_invitation_by_id(plain_id)
        .await
        .expect("the invitation")
        .expect("the stored invitation");
    assert_eq!(
        stored.use_count, 0,
        "an existing Member accepting a plain invitation consumes no use"
    );
    assert!(stored.used_at.is_none());
    assert!(stored.used_by.is_none());

    let (member_b, member_b_root) = fixture
        .account_cookie_named("plain-new@example.com", "Plain New", 1)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_b_root, &plain_token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let stored = fixture
        ._running
        .hosting
        .cp
        .store()
        .space_invitation_by_id(plain_id)
        .await
        .expect("the invitation")
        .expect("the stored invitation");
    assert_eq!(stored.use_count, 1);
    assert_eq!(stored.used_by, Some(member_b.id));
    assert!(stored.used_at.is_some());
    let retried = fixture
        .accept_space_invitation(&member_b_root, &plain_token)
        .await;
    assert_eq!(
        retried.status(),
        StatusCode::OK,
        "a consumed plain invitation retries for its consuming Member"
    );
    let stored = fixture
        ._running
        .hosting
        .cp
        .store()
        .space_invitation_by_id(plain_id)
        .await
        .expect("the invitation")
        .expect("the stored invitation");
    assert_eq!(stored.use_count, 1);

    // A brand-new Member redeeming a landing invitation still receives its
    // minimal Board Grant and is charged one use.
    let landing = space_post(
        &fixture,
        &host,
        &owner_cookie,
        "/api/space/invitations",
        json!({
            "label": "new landing",
            "max_uses": 1,
            "landing_kind": "board",
            "landing_id": board.to_string(),
        }),
    )
    .await;
    assert_eq!(landing.status(), StatusCode::OK);
    let landing: Value = landing.json().await.expect("the landing invitation");
    let landing_id: Id = landing["invitation"]["id"]
        .as_str()
        .expect("an invitation id")
        .parse()
        .expect("an invitation identifier");
    let landing_token = landing["url"]
        .as_str()
        .expect("the invitation URL")
        .split_once('#')
        .map(|(_, token)| token)
        .expect("a token fragment")
        .to_owned();
    let (member_c, member_c_root) = fixture
        .account_cookie_named("plain-landing@example.com", "Plain Landing", 1)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_c_root, &landing_token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let member_c_local = local_account(&fixture, &runtime, space_key, member_c.id).await;
    let stored = fixture
        ._running
        .hosting
        .cp
        .store()
        .space_invitation_by_id(landing_id)
        .await
        .expect("the invitation")
        .expect("the stored invitation");
    assert_eq!(stored.use_count, 1);
    assert_eq!(stored.used_by, Some(member_c.id));
    assert!(stored.used_at.is_some());
    assert_eq!(
        board_member_role(
            &runtime.server.state.read().expect("the Space state").boards[&board].members,
            member_c_local.id
        ),
        Some(GroupRole::Post)
    );
}

#[tokio::test]
async fn demoted_creator_keeps_invitation_control_while_role_authority_follows_sync() {
    let fixture = Fixture::start().await;
    let (root_cookie, space_id, address, host, owner_cookie, runtime, owner) =
        open_landing_space(&fixture).await;
    let space_key: Id = space_id.parse().expect("a Space id");
    let owner_local = local_account(&fixture, &runtime, space_key, owner.id).await;
    let (admin, _admin_root_cookie, admin_space_cookie) = join_member(
        &fixture,
        &root_cookie,
        &space_id,
        &address,
        "admin@example.com",
    )
    .await;
    let (admin_local, _admin_host_session) = {
        let local = local_account(&fixture, &runtime, space_key, admin.id).await;
        let (_, session) = fixture
            .root_account(&_admin_root_cookie)
            .await
            .expect("the Admin Session");
        (local, session)
    };
    super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::UserSetRole {
            user: admin_local.id,
            role: Role::Admin,
        },
    )
    .await
    .expect("promote the Admin");

    let directory = fixture._running.hosting.directory();
    let owner_subject = fixture._running.hosting.cp.subject(space_key, owner.id);
    let admin_subject = fixture._running.hosting.cp.subject(space_key, admin.id);
    let owner_created = directory
        .create_invitation_for_subject(
            &space_id,
            &owner_subject,
            Some("owner-created"),
            1,
            None,
            None,
            Some("owner-created"),
        )
        .await
        .expect("the Owner invitation");
    // While the Admin role holds, the Subject can create and copy invitations.
    assert!(
        directory
            .invitation_url_for_subject(&space_id, &admin_subject, owner_created.id)
            .await
            .is_ok()
    );
    let admin_created = directory
        .create_invitation_for_subject(
            &space_id,
            &admin_subject,
            Some("admin-created"),
            1,
            None,
            None,
            Some("admin-created"),
        )
        .await
        .expect("the Admin invitation");

    super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::UserSetRole {
            user: admin_local.id,
            role: Role::Member,
        },
    )
    .await
    .expect("demote the Admin");

    // The demoted creator still manages their own invitation through its
    // metadata, copy URL, and revoke routes.
    let status = space_get(
        &fixture,
        &host,
        &admin_space_cookie,
        &format!("/api/space/invitations/{}", admin_created.id),
    )
    .await;
    assert_eq!(status.status(), StatusCode::OK);
    let status: Value = status.json().await.expect("the status");
    assert_eq!(status["can_manage"], json!(true));
    assert_eq!(status["status"], json!("pending"));
    let copy = space_get(
        &fixture,
        &host,
        &admin_space_cookie,
        &format!("/api/space/invitations/{}/url", admin_created.id),
    )
    .await;
    assert_eq!(copy.status(), StatusCode::OK);
    let copy: Value = copy.json().await.expect("the URL");
    assert!(
        copy["url"]
            .as_str()
            .expect("a URL")
            .starts_with(&format!("{ORIGIN}/space-invite#"))
    );
    let revoked = space_post(
        &fixture,
        &host,
        &admin_space_cookie,
        &format!("/api/space/invitations/{}/revoke", admin_created.id),
        json!({}),
    )
    .await;
    assert_eq!(revoked.status(), StatusCode::NO_CONTENT);
    let status = space_get(
        &fixture,
        &host,
        &admin_space_cookie,
        &format!("/api/space/invitations/{}", admin_created.id),
    )
    .await;
    assert_eq!(
        status.json::<Value>().await.expect("the status")["status"],
        json!("revoked")
    );
    // Revoking a creator-owned invitation again through the directory seam is
    // replay-tolerant.
    directory
        .revoke_invitation(
            &space_id,
            {
                let (_, session) = fixture
                    .root_account(&_admin_root_cookie)
                    .await
                    .expect("the Admin Session");
                session.id
            },
            admin_created.id,
        )
        .await
        .expect("a revoked creator invitation replays safely");

    // After the demotion sync, role-only Subject authority is gone: the Member
    // cannot create a new invitation or copy someone else's.
    let create_after = directory
        .create_invitation_for_subject(
            &space_id,
            &admin_subject,
            None,
            1,
            None,
            None,
            Some("after-demotion"),
        )
        .await
        .expect_err("a demoted Member Subject cannot create invitations");
    assert_eq!(create_after.status, StatusCode::NOT_FOUND);
    let url_after = directory
        .invitation_url_for_subject(&space_id, &admin_subject, owner_created.id)
        .await
        .expect_err("a demoted Member Subject cannot copy another's invitation");
    assert_eq!(url_after.status, StatusCode::FORBIDDEN);

    // An unrelated active Member has no management authority at all.
    let (_member, _member_root_cookie, member_space_cookie) = join_member(
        &fixture,
        &root_cookie,
        &space_id,
        &address,
        "member@example.com",
    )
    .await;
    let member_status = space_get(
        &fixture,
        &host,
        &member_space_cookie,
        &format!("/api/space/invitations/{}", owner_created.id),
    )
    .await;
    assert_eq!(member_status.status(), StatusCode::OK);
    let member_status: Value = member_status.json().await.expect("the status");
    assert_eq!(member_status["can_manage"], json!(false));
    let member_copy = space_get(
        &fixture,
        &host,
        &member_space_cookie,
        &format!("/api/space/invitations/{}/url", owner_created.id),
    )
    .await;
    assert_eq!(member_copy.status(), StatusCode::FORBIDDEN);
    let member_revoke = space_post(
        &fixture,
        &host,
        &member_space_cookie,
        &format!("/api/space/invitations/{}/revoke", owner_created.id),
        json!({}),
    )
    .await;
    assert_eq!(member_revoke.status(), StatusCode::NOT_FOUND);
    let still_pending = space_get(
        &fixture,
        &host,
        &owner_cookie,
        &format!("/api/space/invitations/{}", owner_created.id),
    )
    .await;
    assert_eq!(
        still_pending.json::<Value>().await.expect("the status")["status"],
        json!("pending")
    );

    // A direct invitation's recipient is visible to its manager but redacted
    // for an unrelated active Member.
    let direct = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_direct_space_invitation(
            owner.id,
            space_key,
            Duration::from_secs(60),
            None,
            "secret@example.com",
            None,
        )
        .await
        .expect("a direct invitation");
    let owner_direct = space_get(
        &fixture,
        &host,
        &owner_cookie,
        &format!("/api/space/invitations/{}", direct.id),
    )
    .await;
    assert_eq!(
        owner_direct.json::<Value>().await.expect("the status")["recipient"],
        json!("secret@example.com")
    );
    let member_direct = space_get(
        &fixture,
        &host,
        &member_space_cookie,
        &format!("/api/space/invitations/{}", direct.id),
    )
    .await;
    let member_direct: Value = member_direct.json().await.expect("the status");
    assert_eq!(member_direct["can_manage"], json!(false));
    assert!(
        member_direct.get("recipient").is_none(),
        "a non-manager must not see a direct invitation's recipient"
    );

    // Revoked and expired Link invitations refuse to re-derive a URL.
    let revocable = directory
        .create_invitation_for_subject(
            &space_id,
            &owner_subject,
            Some("to-revoke"),
            1,
            None,
            None,
            Some("to-revoke"),
        )
        .await
        .expect("a revocable invitation");
    let revoke = space_post(
        &fixture,
        &host,
        &owner_cookie,
        &format!("/api/space/invitations/{}/revoke", revocable.id),
        json!({}),
    )
    .await;
    assert_eq!(revoke.status(), StatusCode::NO_CONTENT);
    let revoked_copy = space_get(
        &fixture,
        &host,
        &owner_cookie,
        &format!("/api/space/invitations/{}/url", revocable.id),
    )
    .await;
    assert_eq!(revoked_copy.status(), StatusCode::CONFLICT);
    assert_eq!(
        error_code(&revoked_copy.json::<Value>().await.expect("the refusal")),
        "invitation_not_pending"
    );
    let (_, expired) = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_space_invitation(
            owner.id,
            space_key,
            Duration::ZERO,
            Some("expired"),
            1,
            None,
            None,
            &fixture._running.hosting.cp.sealer().key_bytes(),
        )
        .await
        .expect("an expired invitation");
    let expired_copy = space_get(
        &fixture,
        &host,
        &owner_cookie,
        &format!("/api/space/invitations/{}/url", expired.id),
    )
    .await;
    assert_eq!(expired_copy.status(), StatusCode::CONFLICT);
    assert_eq!(
        error_code(&expired_copy.json::<Value>().await.expect("the refusal")),
        "invitation_not_pending"
    );

    // An invitation identifier from another Space is absent (404) in this one,
    // and a cross-Space landing target never reveals its title.
    let other_space = fixture.create_space(&root_cookie, "Other Space").await;
    let other_id = other_space["id"].as_str().expect("an id").to_owned();
    let other_address = other_space["address"]
        .as_str()
        .expect("an address")
        .to_owned();
    let other_invitation = fixture
        .create_space_invitation(&root_cookie, &other_id)
        .await;
    let other_invitation_id = other_invitation["invitation"]["id"]
        .as_str()
        .expect("an id");
    let foreign_status = space_get(
        &fixture,
        &host,
        &owner_cookie,
        &format!("/api/space/invitations/{other_invitation_id}"),
    )
    .await;
    assert_eq!(foreign_status.status(), StatusCode::NOT_FOUND);
    let foreign_copy = space_get(
        &fixture,
        &host,
        &owner_cookie,
        &format!("/api/space/invitations/{other_invitation_id}/url"),
    )
    .await;
    assert_eq!(foreign_copy.status(), StatusCode::NOT_FOUND);
    let (other_host, _other_cookie) = fixture
        .enter_space(&root_cookie, &other_id, &other_address)
        .await;
    let other_key: Id = other_id.parse().expect("a Space id");
    let other_runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&other_key)
        .cloned()
        .expect("the other Space");
    let other_owner_local = local_account(&fixture, &other_runtime, other_key, owner.id).await;
    let secret_board = create_board(
        &fixture,
        &other_runtime,
        &other_owner_local,
        "Other Space Secret",
    )
    .await;
    let (cross_token, _cross_invitation) = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_space_invitation(
            owner.id,
            space_key,
            Duration::from_secs(60),
            Some("cross-space"),
            1,
            Some("board"),
            Some(secret_board),
            &fixture._running.hosting.cp.sealer().key_bytes(),
        )
        .await
        .expect("a cross-space landing invitation");
    let lookup = fixture.lookup_space_invitation(&cross_token).await;
    assert_eq!(lookup.status(), StatusCode::OK);
    let lookup: Value = lookup.json().await.expect("the preview");
    assert!(lookup.get("landing_kind").is_none());
    assert!(lookup.get("landing_id").is_none());
    assert!(lookup.get("landing_title").is_none());
    let _ = other_host;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cluster_owner_remote_landing_forwards_through_owner_pod() {
    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL Cluster Owner remote landing test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let config = |root: &std::path::Path| Config {
        root: root.to_path_buf(),
        storage: Storage::Local,
        domain: DOMAIN.to_owned(),
        origin: ORIGIN.to_owned(),
        external_origin: None,
        ui: None,
        multi_space: true,
        worker_config: None,
        mailer: None,
    };
    let host_directory = tempfile::tempdir().unwrap();
    let host_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = Hosting::start_postgres_for_test(
        config(host_directory.path()),
        host_listener,
        neha_host::Role::Host,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "cluster-landing-secret",
        "127.0.0.1/32",
    )
    .await
    .expect("stateless Host starts");
    let space_directory = tempfile::tempdir().unwrap();
    let space_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let space_pod = Hosting::start_postgres_for_test(
        config(space_directory.path()),
        space_listener,
        neha_host::Role::Space,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "cluster-landing-secret",
        "127.0.0.1/32",
    )
    .await
    .expect("Space Pod starts");

    let token = std::fs::read_to_string(host_directory.path().join("host/operator-token"))
        .expect("operator token");
    let (owner, _) = host
        .hosting
        .cp
        .setup_operator(
            token.trim(),
            Some("owner@example.com"),
            None,
            "Owner",
            "correct horse battery",
        )
        .await
        .expect("Owner account");
    let owner_session = host
        .hosting
        .cp
        .store()
        .create_session(owner.id, "browser", "", &[7; 32])
        .await
        .expect("Owner session");

    let created = host
        .hosting
        .create_space(&owner, "Cluster Landing", Some("cluster-landing"))
        .await
        .expect("Cluster Space created");
    assert!(
        host.hosting.spaces.read().await.is_empty(),
        "stateless Host holds no local runtime"
    );

    // Open the Space on the Space Pod and provision an Admin who creates a
    // private Group that the Owner is not initially a member of.
    let runtime = space_pod
        .hosting
        .open_runtime(&created.address)
        .await
        .expect("Space Pod opens Space");
    let owner_subject = host.hosting.cp.subject(created.id, owner.id);
    let owner_local = runtime
        .server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &owner_subject)
        .await
        .unwrap()
        .expect("Owner local account");

    let admin_account = host
        .hosting
        .cp
        .store()
        .create_account("admin@example.com", "Admin", "unused", false, 1)
        .await
        .expect("Admin account");
    let (join_token, _) = host
        .hosting
        .cp
        .store()
        .create_space_invitation(
            owner.id,
            created.id,
            Duration::from_secs(300),
            None,
            1,
            None,
            None,
            &host.hosting.cp.sealer().key_bytes(),
        )
        .await
        .expect("Member join invitation");
    host.hosting
        .cp
        .store()
        .accept_space_invitation(&join_token, admin_account.id)
        .await
        .expect("Admin joins Host Space");
    let admin_subject = host.hosting.cp.subject(created.id, admin_account.id);
    let admin_local = runtime
        .server
        .provision_delegated_member(&admin_subject, "Admin")
        .await
        .expect("Admin local account");
    execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::UserSetRole {
            user: admin_local.id,
            role: Role::Admin,
        },
    )
    .await
    .expect("promote Admin");

    let group_created = execute_test_command(
        &runtime.server,
        &admin_local,
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            description: None,
            name: "Admin Private".to_owned(),
            users: Vec::new(),
            bots: Vec::new(),
            public: false,
        }),
    )
    .await
    .expect("Admin creates private Group");
    let group_id: Id = serde_json::from_value(group_created["group"].clone()).unwrap();
    {
        let state = runtime.server.state.read().unwrap();
        assert!(
            state.group_role(group_id, owner_local.id).is_none(),
            "Owner starts outside Admin's private Group"
        );
    }

    // Create a Group-landing invitation on the Host store as the Admin.
    let (_inv_token, invitation) = host
        .hosting
        .cp
        .store()
        .create_space_invitation(
            admin_account.id,
            created.id,
            Duration::from_secs(300),
            Some("admin-group"),
            2,
            Some("group"),
            Some(group_id),
            &host.hosting.cp.sealer().key_bytes(),
        )
        .await
        .expect("Group-landing invitation");

    // Entering through the stateless Host Pod (local_runtime == None) as the
    // Space Owner must forward the landing via `provision_cluster_member` to
    // the remote Owner Space Pod and grant the Owner membership in the Group.
    let handoff_url = host
        .hosting
        .enter_space_from_invitation(
            &owner,
            &owner_session,
            created.id,
            None,
            Some(invitation.id),
            Some("group"),
            Some(group_id),
            Some(&admin_subject),
        )
        .await
        .expect("Owner remote landing forwards cleanly");
    assert!(
        handoff_url.contains(&format!("landing=group%3A{group_id}")),
        "handoff URL carries landing query: {handoff_url}"
    );
    {
        let state = runtime.server.state.read().unwrap();
        assert!(
            state.group_role(group_id, owner_local.id).is_some(),
            "Owner must be granted access to the remote landing Group"
        );
    }

    // When the Space is cold (unloaded on the Space Pod) with no Gateway,
    // Owner remote landing returns MemberProvisionPending rather than silently
    // dropping the landing grant.
    space_pod.hosting.stop_space_runtime(created.id).await;
    let pending = host
        .hosting
        .enter_space_from_invitation(
            &owner,
            &owner_session,
            created.id,
            None,
            Some(invitation.id),
            Some("group"),
            Some(group_id),
            Some(&admin_subject),
        )
        .await
        .expect_err("cold Cluster Space returns MemberProvisionPending for remote Owner landing");
    assert!(
        matches!(
            pending,
            neha_host::types::HostingError::MemberProvisionPending
        ),
        "unexpected error: {pending:?}"
    );

    host.shutdown().await;
    space_pod.shutdown().await;
    drop(control);
    drop(pool);
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}
