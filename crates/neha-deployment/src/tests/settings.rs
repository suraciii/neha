use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::role::Role;
use neha::seq::Seq;
use neha::surface::CommandCall;
use reqwest::StatusCode;
use serde_json::{Value, json};

use super::{
    DOMAIN, Fixture, ORIGIN, SpaceSocket, assert_space_session_revoked, authenticated_space_socket,
};

async fn space_post(
    fixture: &Fixture,
    host: &str,
    cookie: &str,
    path: &str,
    body: Option<Value>,
) -> reqwest::Response {
    let mut request = fixture
        .client
        .post(format!("{}{path}", fixture.base))
        .header(reqwest::header::HOST, host)
        .header(reqwest::header::COOKIE, cookie);
    if let Some(body) = body {
        request = request.json(&body);
    }
    request.send().await.expect("a Space response")
}

async fn open_settings_space(
    fixture: &Fixture,
    owner_cookie: &str,
    name: &str,
) -> (String, String, String, String) {
    let space = fixture.create_space(owner_cookie, name).await;
    let id = space["id"].as_str().expect("a Space id").to_owned();
    let address = space["address"]
        .as_str()
        .expect("a Space address")
        .to_owned();
    let (host, space_cookie) = fixture.enter_space(owner_cookie, &id, &address).await;
    (id, address, host, space_cookie)
}

async fn join_space(
    fixture: &Fixture,
    owner_cookie: &str,
    space_id: &str,
    address: &str,
    email: &str,
) -> (super::HostAccount, String, String, String) {
    join_space_named(fixture, owner_cookie, space_id, address, email, None).await
}

async fn join_space_named(
    fixture: &Fixture,
    owner_cookie: &str,
    space_id: &str,
    address: &str,
    email: &str,
    local_name: Option<&str>,
) -> (super::HostAccount, String, String, String) {
    let (account, root_cookie) = fixture.account_cookie_named(email, email, 1).await;
    let created = fixture
        .create_space_invitation(owner_cookie, space_id)
        .await;
    let token = super::space_invitation_token(&created);
    let accepted = fixture
        .accept_space_invitation_named(&root_cookie, &token, local_name)
        .await;
    let status = accepted.status();
    let body = accepted.text().await.expect("the invitation answer");
    assert_eq!(status, StatusCode::OK, "{body}");
    let accepted: Value = serde_json::from_str(&body).expect("the accepted invitation");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    (account, root_cookie, host, space_cookie)
}

async fn open_runtime(fixture: &Fixture, space_id: Id) -> Arc<crate::runtime::SpaceRuntime> {
    fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_id)
        .cloned()
        .expect("the open Space")
}

async fn local_account(
    fixture: &Fixture,
    space_id: Id,
    account: Id,
) -> neha_space::identity::Account {
    let runtime = open_runtime(fixture, space_id).await;
    let subject = fixture._running.hosting.cp.subject(space_id, account);
    runtime
        .server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
        .await
        .expect("the local mapping")
        .expect("the joined Member")
}

async fn members(fixture: &Fixture, host: &str, cookie: &str) -> Vec<Value> {
    let response = fixture.get("/api/space/members", host, Some(cookie)).await;
    assert_eq!(response.status(), StatusCode::OK);
    response
        .json::<Vec<Value>>()
        .await
        .expect("the Member array")
}

fn member_row(rows: &[Value], account: Id) -> &Value {
    rows.iter()
        .find(|row| row["account_id"] == json!(account.to_string()))
        .expect("the Member row")
}

#[tokio::test]
async fn space_settings_members_invitations_and_authenticator_reset_follow_host_rules() {
    let fixture = Fixture::start().await;
    let owner_cookie = fixture.set_up().await;
    let (space_id, address, _host, owner_space_cookie) =
        open_settings_space(&fixture, &owner_cookie, "Settings").await;
    let space_key: Id = space_id.parse().expect("a Space id");
    let owner = fixture
        ._running
        .hosting
        .cp
        .store()
        .all_accounts()
        .await
        .expect("Accounts")
        .into_iter()
        .find(|account| account.is_operator)
        .expect("the Operator");
    let (member_account, member_root, host, member_cookie) = join_space_named(
        &fixture,
        &owner_cookie,
        &space_id,
        &address,
        "member@example.com",
        Some("Local Alias"),
    )
    .await;
    let (admin_account, _, _, admin_cookie) = join_space(
        &fixture,
        &owner_cookie,
        &space_id,
        &address,
        "admin@example.com",
    )
    .await;
    let (removed_account, _, _, _) = join_space(
        &fixture,
        &owner_cookie,
        &space_id,
        &address,
        "removed@example.com",
    )
    .await;

    let runtime = open_runtime(&fixture, space_key).await;
    let owner_local = local_account(&fixture, space_key, owner.id).await;
    let admin_local = local_account(&fixture, space_key, admin_account.id).await;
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
    drop(runtime);

    let store = fixture._running.hosting.cp.store();
    let invited_only = store
        .create_account(
            "invited-only@example.com",
            "Invited Only",
            "unused",
            false,
            1,
        )
        .await
        .expect("an Account without a Membership");
    assert!(
        store
            .put_authenticator(member_account.id, b"sealed-test-seed", 1)
            .await
            .expect("store the seed")
    );
    assert!(
        store
            .confirm_authenticator(member_account.id, b"sealed-test-seed", 1, 2)
            .await
            .expect("confirm the seed")
    );

    assert_eq!(
        fixture
            .get("/api/space/members", &host, None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let rows = members(&fixture, &host, &member_cookie).await;
    assert_eq!(rows.len(), 4);
    assert!(
        !rows
            .iter()
            .any(|row| row["account_id"] == json!(invited_only.id.to_string()))
    );
    let row = member_row(&rows, member_account.id);
    assert_eq!(
        row["local_user_id"],
        json!(
            local_account_id(&fixture, space_key, member_account.id)
                .await
                .to_string()
        )
    );
    assert_eq!(row["email"], json!("member@example.com"));
    assert_eq!(row["username"], Value::Null);
    assert_eq!(row["display_name"], json!("Local Alias"));
    assert_eq!(row["role"], json!("member"));
    assert_eq!(row["is_owner"], json!(false));
    assert_eq!(row["is_operator"], json!(false));
    assert_eq!(row["has_authenticator"], json!(true));
    assert!(row.get("subject").is_none());
    assert!(row.get("host_session_id").is_none());
    assert!(
        member_row(&members(&fixture, &host, &admin_cookie).await, owner.id)["is_owner"]
            .as_bool()
            .unwrap()
    );

    let owner_local_id = local_account(&fixture, space_key, owner.id).await.id;
    let admin_local_id = local_account(&fixture, space_key, admin_account.id)
        .await
        .id;
    let member_local_id = local_account(&fixture, space_key, member_account.id)
        .await
        .id;
    assert_eq!(
        space_post(
            &fixture,
            &host,
            &owner_space_cookie,
            &format!("/api/space/members/{member_local_id}/remove-impact"),
            None,
        )
        .await
        .status(),
        StatusCode::OK
    );
    for (cookie, target, status) in [
        (&admin_cookie, owner_local_id, StatusCode::FORBIDDEN),
        (&admin_cookie, admin_local_id, StatusCode::FORBIDDEN),
        (&owner_space_cookie, owner_local_id, StatusCode::FORBIDDEN),
        (&owner_space_cookie, Id::new(), StatusCode::NOT_FOUND),
    ] {
        let response = fixture
            .get(
                &format!("/api/space/members/{target}/remove-impact"),
                &host,
                Some(cookie),
            )
            .await;
        assert_eq!(response.status(), status);
    }
    assert_eq!(
        fixture
            .get("/api/space/leave-impact", &host, Some(&owner_space_cookie))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let impact = space_post(
        &fixture,
        &host,
        &member_cookie,
        "/api/space/leave-impact",
        None,
    )
    .await;
    assert_eq!(impact.status(), StatusCode::OK);
    assert_eq!(
        impact.json::<Value>().await.expect("the leave impact")["owned_bots"],
        json!(0)
    );

    // Authenticator reset belongs to the Console for Operators only; the old
    // Space-scoped route is gone.
    assert_eq!(
        space_post(
            &fixture,
            &host,
            &owner_space_cookie,
            &format!("/api/space/members/{member_local_id}/reset-authenticator"),
            None,
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .post(
                &format!(
                    "/api/host/admin/accounts/{}/reset-authenticator",
                    member_account.id
                ),
                DOMAIN,
                Some(&member_root),
                json!({}),
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .post(
                &format!(
                    "/api/host/admin/accounts/{}/reset-authenticator",
                    member_account.id
                ),
                DOMAIN,
                Some(&owner_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert!(
        !store
            .has_authenticator(member_account.id)
            .await
            .expect("the reset seed")
    );

    assert_eq!(
        fixture
            .get("/api/space/invitations", &host, Some(&member_cookie))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    for label in ["".to_owned(), "x".repeat(65), "bad\nlabel".to_owned()] {
        let refused = space_post(
            &fixture,
            &host,
            &owner_space_cookie,
            "/api/space/invitations",
            Some(json!({"label": label})),
        )
        .await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            refused.json::<Value>().await.expect("the label refusal")["code"],
            json!("invalid_argument")
        );
    }
    let created = space_post(
        &fixture,
        &host,
        &admin_cookie,
        "/api/space/invitations",
        Some(json!({"label": "给新同事"})),
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = created
        .json::<Value>()
        .await
        .expect("the created invitation");
    assert!(
        created["url"]
            .as_str()
            .expect("the link")
            .starts_with(&format!("{ORIGIN}/space-invite#"))
    );
    assert_eq!(created["invitation"]["label"], json!("给新同事"));
    assert_eq!(created["invitation"]["status"], json!("pending"));
    assert!(created["invitation"].get("token").is_none());
    let invitation_id = created["invitation"]["id"]
        .as_str()
        .expect("the invitation id");
    let listed = fixture
        .get("/api/space/invitations", &host, Some(&admin_cookie))
        .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = listed
        .json::<Vec<Value>>()
        .await
        .expect("the invitation array");
    let listed = listed
        .into_iter()
        .find(|row| row["id"] == json!(invitation_id))
        .expect("the created invitation");
    assert_eq!(listed["label"], json!("给新同事"));
    assert_eq!(listed["status"], json!("pending"));
    assert_eq!(
        space_post(
            &fixture,
            &host,
            &admin_cookie,
            &format!("/api/space/invitations/{invitation_id}/revoke"),
            None,
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        space_post(
            &fixture,
            &host,
            &admin_cookie,
            &format!("/api/space/invitations/{invitation_id}/revoke"),
            None,
        )
        .await
        .status(),
        StatusCode::NO_CONTENT,
        "repeating a committed revoke is idempotent"
    );
    assert_eq!(
        fixture
            .get("/api/space/invitations", &host, Some(&owner_space_cookie))
            .await
            .json::<Vec<Value>>()
            .await
            .expect("invitations")[0]["status"],
        json!("revoked")
    );
    let events = open_runtime(&fixture, space_key)
        .await
        .server
        .store
        .reader()
        .events_from(Seq::ZERO, 1000)
        .await
        .expect("the Record");
    assert!(
        events
            .events
            .iter()
            .any(|event| event.kind == neha::record::EventKind::InvitationChanged)
    );

    let viewer_runtime = open_runtime(&fixture, space_key).await;
    assert_eq!(
        neha_space::server::test_support::fanout_connection_count_for_test(&viewer_runtime.server),
        0
    );
    let viewer = neha_space::server::test_support::screens_for_test(&viewer_runtime.server).open(
        Id::new(),
        Id::new(),
        member_local_id,
    );
    let mut viewer_cancelled = viewer.cancelled;
    assert_eq!(
        space_post(
            &fixture,
            &host,
            &owner_space_cookie,
            &format!("/api/space/members/{member_local_id}/remove"),
            None,
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    tokio::time::timeout(Duration::from_secs(1), viewer_cancelled.changed())
        .await
        .expect("the removed Member's viewer closes promptly")
        .expect("the viewer was cancelled");
    assert!(*viewer_cancelled.borrow());
    assert!(
        !store
            .space_member_active(space_key, member_account.id)
            .await
            .expect("the removed Membership")
    );
    assert_eq!(
        space_post(&fixture, &host, &member_cookie, "/api/space/leave", None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let removed_local_id = local_account_id(&fixture, space_key, removed_account.id).await;
    assert_eq!(
        space_post(
            &fixture,
            &host,
            &admin_cookie,
            &format!("/api/space/members/{removed_local_id}/remove"),
            None,
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        space_post(&fixture, &host, &admin_cookie, "/api/space/leave", None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert!(
        !store
            .space_member_active(space_key, admin_account.id)
            .await
            .expect("the departed Membership")
    );
    assert_eq!(
        fixture
            .get("/api/me", &host, Some(&admin_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    // The root Account survives a Space removal.
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&member_root))
            .await
            .status(),
        StatusCode::OK
    );
}

async fn local_account_id(fixture: &Fixture, space_id: Id, account: Id) -> Id {
    local_account(fixture, space_id, account).await.id
}

#[tokio::test]
async fn delegated_subdomain_sessions_are_host_only_and_other_space_ids_are_not_found() {
    let fixture = Fixture::start().await;
    let owner_cookie = fixture.set_up().await;
    let (space_id, address, _host, owner_space_cookie) =
        open_settings_space(&fixture, &owner_cookie, "First").await;
    let space_key: Id = space_id.parse().expect("a Space id");
    let (member, member_root, host, member_cookie) = join_space(
        &fixture,
        &owner_cookie,
        &space_id,
        &address,
        "socket@example.com",
    )
    .await;
    let local_id = local_account_id(&fixture, space_key, member.id).await;
    let rows = members(&fixture, &host, &member_cookie).await;
    assert_eq!(
        member_row(&rows, member.id)["local_user_id"],
        json!(local_id.to_string())
    );

    let created = space_post(
        &fixture,
        &host,
        &member_cookie,
        "/api/space/invitations",
        None,
    )
    .await;
    // An ordinary Member cannot create invitations.
    assert_eq!(created.status(), StatusCode::NOT_FOUND);
    let created = space_post(
        &fixture,
        &host,
        &owner_space_cookie,
        "/api/space/invitations",
        None,
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = created.json::<Value>().await.expect("the invitation");
    let invitation_id = created["invitation"]["id"]
        .as_str()
        .expect("the invitation id");

    let (other_id, other_address, other_host, other_owner_cookie) =
        open_settings_space(&fixture, &owner_cookie, "Second").await;
    let other_key: Id = other_id.parse().expect("the other Space id");
    let (_, _, _, other_cookie) = join_space(
        &fixture,
        &owner_cookie,
        &other_id,
        &other_address,
        "other@example.com",
    )
    .await;
    assert_eq!(
        fixture
            .get(
                &format!("/api/space/members/{local_id}/remove-impact"),
                &other_host,
                Some(&other_owner_cookie),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    for path in [
        format!("/api/space/members/{local_id}/remove"),
        format!("/api/space/members/{local_id}/reset-authenticator"),
        format!("/api/space/invitations/{invitation_id}/revoke"),
    ] {
        let response = space_post(&fixture, &other_host, &other_owner_cookie, &path, None).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(
        fixture
            .get("/api/space/members", &other_host, Some(&other_cookie))
            .await
            .status(),
        StatusCode::OK
    );

    let mut socket = authenticated_space_socket(&fixture, &host, &member_cookie).await;
    let database = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(
            fixture
                ._running
                .hosting
                .space_path(space_key)
                .join("db/neha.sqlite3")
                .to_str()
                .expect("the Space database"),
        )
        .await
        .expect("the Space database");
    let sessions_table: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'sessions'",
    )
    .fetch_one(&database)
    .await
    .expect("check retired Space sessions table");
    assert_eq!(
        sessions_table, 0,
        "Subdomain HTTP and WS use Host Sessions and schema 39 has no Space sessions table"
    );
    database.close().await;

    let host_sessions = fixture
        .get("/api/host/sessions", DOMAIN, Some(&member_root))
        .await
        .json::<Vec<Value>>()
        .await
        .expect("Host Sessions");
    let session_id = host_sessions[0]["id"]
        .as_str()
        .expect("the Host Session id");
    assert_eq!(
        fixture
            .delete(
                &format!("/api/host/sessions/{session_id}"),
                DOMAIN,
                Some(&member_root)
            )
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_space_session_revoked(&mut socket).await;
    assert_eq!(
        fixture
            .get("/api/me", &host, Some(&member_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let runtime = open_runtime(&fixture, space_key).await;
    let revoked_session: Id = session_id.parse().expect("a Session id");
    assert!(
        !runtime
            .server
            .all_live_session_ids()
            .await
            .expect("live Sessions")
            .contains(&revoked_session)
    );
    assert!(
        !runtime
            .server
            .session_exists(local_id, revoked_session)
            .await
            .expect("the push liveness check"),
        "push dispatch must skip the revoked Session"
    );
    drop(runtime);

    for path in [
        "/api/login",
        "/api/join",
        "/api/passkey",
        "/api/passkey/register/start",
        "/api/devices/login",
    ] {
        let response = fixture.post(path, &host, None, json!({})).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    assert!(other_key != space_key);
    let _: SpaceSocket = socket;
}

#[tokio::test]
async fn subdomain_push_enumeration_requires_a_live_space_credential() {
    let fixture = Fixture::start().await;
    let owner_cookie = fixture.set_up().await;
    let (space_id, address, host, _) =
        open_settings_space(&fixture, &owner_cookie, "Push Scope").await;
    let space_key: Id = space_id.parse().expect("a Space id");
    let (member, _, _, member_cookie) = join_space(
        &fixture,
        &owner_cookie,
        &space_id,
        &address,
        "push-scope@example.com",
    )
    .await;
    let runtime = open_runtime(&fixture, space_key).await;
    let local = local_account(&fixture, space_key, member.id).await;
    let first: Id = fixture
        ._running
        .hosting
        .cp
        .store()
        .sessions_for(member.id)
        .await
        .expect("Host Sessions")[0]
        .id;
    let second = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_session(
            member.id,
            "cli",
            "root only",
            &neha_host::store::hash_token("root-only-session"),
        )
        .await
        .expect("the second Host Session");
    let live = runtime
        .server
        .all_live_session_ids()
        .await
        .expect("live Space Sessions");
    assert!(live.contains(&first));
    assert!(!live.contains(&second.id));
    let mut credential = neha_space::identity::Session {
        id: first,
        kind: "browser".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: Some(neha_space::identity::DelegatedCredentialSource::SpaceSession),
        channel_kind: None,
    };
    assert!(
        runtime
            .server
            .session_is_live_with_source(local.id, &credential)
            .await
            .expect("the derived Space credential is live")
    );
    assert_eq!(
        runtime
            .server
            .live_session_ids(local.id)
            .await
            .expect("the Member's live Space Sessions"),
        [first].into_iter().collect()
    );

    assert_eq!(
        space_post(
            &fixture,
            &host,
            &member_cookie,
            "/api/logout/space",
            Some(json!({})),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .session_active(first)
            .await
            .expect("the root Session stays live")
    );
    let after_logout = runtime
        .server
        .all_live_session_ids()
        .await
        .expect("live Space Sessions after Space logout");
    assert!(
        !after_logout.contains(&first),
        "the Space-only logout pruned credential {first}: {after_logout:?}"
    );
    assert!(!after_logout.contains(&second.id));
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .live_space_sessions(space_key)
            .await
            .expect("the Host credential rows")
            .into_iter()
            .all(|(account, _)| account != member.id)
    );
    assert!(
        runtime
            .server
            .live_session_ids(local.id)
            .await
            .expect("the Member's live Space Sessions after logout")
            .is_empty()
    );
    assert!(
        !runtime
            .server
            .session_is_live_with_source(local.id, &credential)
            .await
            .expect("the revoked derived Space credential is refused"),
        "Space-only logout must end the browser credential even while its Host Session lives"
    );
    credential.credential_source =
        Some(neha_space::identity::DelegatedCredentialSource::HostSession);
    assert!(
        runtime
            .server
            .session_is_live_with_source(local.id, &credential)
            .await
            .expect("the native Host credential stays live")
    );
}

#[tokio::test]
async fn a_revoked_browser_session_cannot_command_or_replay_while_host_lives() {
    use futures_util::{SinkExt as _, StreamExt as _};
    use neha::surface::{ClientFrame, ServerFrame};
    use tokio_tungstenite::tungstenite::Message;

    let fixture = Fixture::start().await;
    let owner_cookie = fixture.set_up().await;
    let (space_id, address, host, _) =
        open_settings_space(&fixture, &owner_cookie, "Revoked Browser").await;
    let space_key: Id = space_id.parse().expect("a Space id");
    let (member, _, _, member_cookie) = join_space(
        &fixture,
        &owner_cookie,
        &space_id,
        &address,
        "revoked-browser@example.com",
    )
    .await;
    let host_session = fixture
        ._running
        .hosting
        .cp
        .store()
        .sessions_for(member.id)
        .await
        .expect("Host Sessions")[0]
        .id;
    let mut commands = authenticated_space_socket(&fixture, &host, &member_cookie).await;
    let mut replay = authenticated_space_socket(&fixture, &host, &member_cookie).await;
    fixture
        ._running
        .hosting
        .cp
        .store()
        .revoke_space_session(space_key, host_session)
        .await
        .expect("revoke only the derived Space Session");
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .session_active(host_session)
            .await
            .expect("the Host Session stays live")
    );

    let command_id = Id::new();
    commands
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command {
                id: command_id,
                command: CommandCall::VaultList { chat: None },
            })
            .unwrap()
            .into(),
        ))
        .await
        .expect("the command");
    assert!(matches!(
        crate::tests::next_space_frame(&mut commands).await,
        ServerFrame::Accepted { id } if id == command_id
    ));
    assert!(matches!(
        crate::tests::next_space_frame(&mut commands).await,
        ServerFrame::Error {
            id: None,
            code: neha::error::ErrorCode::Unauthorized,
            ..
        }
    ));
    assert!(
        tokio::time::timeout(Duration::from_secs(2), commands.next())
            .await
            .expect("the command socket closes")
            .is_none_or(|frame| matches!(frame, Ok(Message::Close(_))))
    );

    replay
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: false,
                limit: Some(1),
            })
            .unwrap()
            .into(),
        ))
        .await
        .expect("the replay request");
    assert!(matches!(
        crate::tests::next_space_frame(&mut replay).await,
        ServerFrame::Error {
            id: None,
            code: neha::error::ErrorCode::Unauthorized,
            ..
        }
    ));
    assert!(
        tokio::time::timeout(Duration::from_secs(2), replay.next())
            .await
            .expect("the replay socket closes without a Snapshot")
            .is_none_or(|frame| matches!(frame, Ok(Message::Close(_))))
    );
}

#[tokio::test]
async fn delegated_space_logout_never_reads_or_writes_the_local_sessions_table() {
    let fixture = Fixture::start().await;
    let owner_cookie = fixture.set_up().await;
    let (space_id, address, host, _) =
        open_settings_space(&fixture, &owner_cookie, "Logout Scope").await;
    let space_key: Id = space_id.parse().expect("a Space id");
    let (member, _, _, member_cookie) = join_space(
        &fixture,
        &owner_cookie,
        &space_id,
        &address,
        "logout-scope@example.com",
    )
    .await;
    let runtime = open_runtime(&fixture, space_key).await;
    let session = fixture
        ._running
        .hosting
        .cp
        .store()
        .sessions_for(member.id)
        .await
        .expect("Host Sessions")[0]
        .id;
    let mut revocations =
        neha_space::server::test_support::subscribe_revocations_for_test(&runtime.server);
    let home = neha_space::home::Home::resolve(fixture._running.hosting.space_path(space_key))
        .expect("the Space home");
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", home.db_path().display()))
        .await
        .expect("open the Space database");
    let sessions_table: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'sessions'",
    )
    .fetch_one(&pool)
    .await
    .expect("check retired Space sessions table");
    pool.close().await;
    assert_eq!(
        sessions_table, 0,
        "schema 39 Space database has no local sessions table"
    );

    let response = space_post(
        &fixture,
        &host,
        &member_cookie,
        "/api/logout/space",
        Some(json!({})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.json::<Value>().await.expect("the logout answer"),
        json!({"signed_out": true})
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), revocations.recv())
            .await
            .expect("the revocation broadcast is prompt")
            .expect("a revocation was sent"),
        session
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .session_active(session)
            .await
            .expect("the root Session survives a Space-only logout")
    );
    assert_eq!(
        fixture
            .get("/api/me", &host, Some(&member_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn settings_invitation_request_ids_replay_without_a_secret_and_never_reuse_host_rows() {
    let fixture = Fixture::start().await;
    let owner_cookie = fixture.set_up().await;
    let (space_id, _address, host, owner_space_cookie) =
        open_settings_space(&fixture, &owner_cookie, "Request Ids").await;
    let first = space_post(
        &fixture,
        &host,
        &owner_space_cookie,
        "/api/space/invitations",
        None,
    )
    .await;
    assert_eq!(first.status(), StatusCode::OK);
    let first = first.json::<Value>().await.expect("the first invitation");
    let second = space_post(
        &fixture,
        &host,
        &owner_space_cookie,
        "/api/space/invitations",
        None,
    )
    .await;
    assert_eq!(second.status(), StatusCode::OK);
    let second = second.json::<Value>().await.expect("the second invitation");
    assert_ne!(first["invitation"]["id"], second["invitation"]["id"]);
    assert_ne!(first["url"], second["url"]);

    let hosted = fixture
        .create_space_invitation(&owner_cookie, &space_id)
        .await;
    let settings = space_post(
        &fixture,
        &host,
        &owner_space_cookie,
        "/api/space/invitations",
        None,
    )
    .await;
    assert_eq!(settings.status(), StatusCode::OK);
    let settings = settings
        .json::<Value>()
        .await
        .expect("the Settings invitation");
    assert_ne!(settings["invitation"]["id"], hosted["invitation"]["id"]);
    assert_ne!(settings["url"], hosted["url"]);

    let created = space_post(
        &fixture,
        &host,
        &owner_space_cookie,
        "/api/space/invitations",
        Some(json!({"label": "Stable", "request_id": "request-1"})),
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = created.json::<Value>().await.expect("the keyed invitation");
    assert!(created["url"].is_string());
    let replay = fixture
        .client
        .post(format!("{}/api/space/invitations", fixture.base))
        .header(reqwest::header::HOST, &host)
        .header(reqwest::header::COOKIE, &owner_space_cookie)
        .header("idempotency-key", "request-1")
        .json(&json!({"label": "Stable"}))
        .send()
        .await
        .expect("the replay");
    assert_eq!(replay.status(), StatusCode::OK);
    let replay = replay
        .json::<Value>()
        .await
        .expect("the replayed invitation");
    assert_eq!(replay["invitation"]["id"], created["invitation"]["id"]);
    assert_eq!(replay["url"], Value::Null);
    assert_eq!(replay["invitation"]["status"], json!("pending"));
    assert!(replay["invitation"].get("token").is_none());

    for body in [
        json!({"request_id": ""}),
        json!({"request_id": "bad value"}),
        json!({"request_id": "x".repeat(129)}),
        json!({"request_id": "request-1", "label": "Different"}),
    ] {
        let refused = space_post(
            &fixture,
            &host,
            &owner_space_cookie,
            "/api/space/invitations",
            Some(body),
        )
        .await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn offline_invitation_create_and_revoke_each_emit_a_refresh_when_the_space_opens() {
    let fixture = Fixture::start().await;
    let owner_cookie = fixture.set_up().await;
    let space = fixture.create_space(&owner_cookie, "Offline Invites").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space id");
    let initial = open_runtime(&fixture, space_key).await;
    let baseline = initial
        .server
        .store
        .reader()
        .events_from(Seq::ZERO, 1000)
        .await
        .expect("the initial Record")
        .events
        .iter()
        .filter(|event| event.kind == neha::record::EventKind::InvitationChanged)
        .count();
    drop(initial);
    fixture._running.hosting.stop_space_runtime(space_key).await;
    let created = fixture
        .create_space_invitation(&owner_cookie, space_id)
        .await;
    let invitation_id = created["invitation"]["id"]
        .as_str()
        .expect("the invitation id")
        .to_owned();
    let (_, _) = fixture.enter_space(&owner_cookie, space_id, address).await;
    let runtime = open_runtime(&fixture, space_key).await;
    let create_events = runtime
        .server
        .store
        .reader()
        .events_from(Seq::ZERO, 1000)
        .await
        .expect("the Record after create")
        .events
        .into_iter()
        .filter(|event| event.kind == neha::record::EventKind::InvitationChanged)
        .count();
    assert_eq!(
        create_events,
        baseline + 1,
        "open refreshes the offline create"
    );
    drop(runtime);
    fixture._running.hosting.stop_space_runtime(space_key).await;

    // Revoking while the Space runtime is cold appends no event until the
    // Space opens again.
    let owner_account = fixture
        ._running
        .hosting
        .cp
        .store()
        .account_by_email("owner@example.com")
        .await
        .expect("the Owner lookup")
        .expect("the Owner")
        .0;
    fixture
        ._running
        .hosting
        .cp
        .revoke_space_invitation(
            &owner_account,
            space_key,
            invitation_id.parse().expect("an invitation id"),
        )
        .await
        .expect("the offline revoke");
    let (_, _) = fixture.enter_space(&owner_cookie, space_id, address).await;
    let runtime = open_runtime(&fixture, space_key).await;
    let revoke_events = runtime
        .server
        .store
        .reader()
        .events_from(Seq::ZERO, 1000)
        .await
        .expect("the Record after revoke")
        .events
        .into_iter()
        .filter(|event| event.kind == neha::record::EventKind::InvitationChanged)
        .count();
    assert_eq!(
        revoke_events,
        create_events + 1,
        "open refreshes the offline revoke exactly once"
    );
}

#[tokio::test]
async fn role_and_transfer_events_sync_the_directory_and_sync_failure_is_retryable() {
    let fixture = Fixture::start().await;
    let owner_cookie = fixture.set_up().await;
    let (space_id, address, host, _owner_space_cookie) =
        open_settings_space(&fixture, &owner_cookie, "Roles").await;
    let space_key: Id = space_id.parse().expect("a Space id");
    let (member, _, _, member_cookie) = join_space(
        &fixture,
        &owner_cookie,
        &space_id,
        &address,
        "role@example.com",
    )
    .await;
    let runtime = open_runtime(&fixture, space_key).await;
    let server = Arc::clone(&runtime.server);
    let owner = fixture
        ._running
        .hosting
        .cp
        .store()
        .all_accounts()
        .await
        .expect("Accounts")
        .into_iter()
        .find(|account| account.is_operator)
        .expect("the Operator");
    let owner_local = local_account(&fixture, space_key, owner.id).await;
    let member_local = local_account(&fixture, space_key, member.id).await;
    let command_id = Id::new();
    let command = CommandCall::UserSetRole {
        user: member_local.id,
        role: Role::Admin,
    };
    crate::runtime::test_support::fail_next_directory_sync_for_test(space_key);
    let session = neha_space::identity::Session {
        id: Id::new(),
        kind: "test".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let failed = match neha_space::commands::execute(
        &neha_space::server::test_support::command_context(&server),
        &owner_local,
        &session,
        command_id,
        command.clone(),
    )
    .await
    {
        Ok(_) => panic!("the injected sync failure must refuse the command"),
        Err(error) => error,
    };
    assert_eq!(failed.test_code(), neha::error::ErrorCode::Unavailable);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_role(space_key, member.id)
            .await
            .expect("the cached role"),
        Some("member".to_owned())
    );
    let events = server
        .store
        .reader()
        .events_from(Seq::ZERO, 1000)
        .await
        .expect("the Record");
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| event.kind == neha::record::EventKind::UserUpdated)
            .count(),
        1
    );
    neha_space::commands::execute(
        &neha_space::server::test_support::command_context(&server),
        &owner_local,
        &session,
        command_id,
        command,
    )
    .await
    .expect("retry reconciles the recorded role change");
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_role(space_key, member.id)
            .await
            .expect("the synced role"),
        Some("admin".to_owned())
    );
    let events = server
        .store
        .reader()
        .events_from(Seq::ZERO, 1000)
        .await
        .expect("the Record");
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| event.kind == neha::record::EventKind::UserUpdated)
            .count(),
        1
    );

    crate::runtime::test_support::fail_next_directory_sync_for_test(space_key);
    let demotion = super::execute_test_command(
        &server,
        &owner_local,
        CommandCall::UserSetRole {
            user: member_local.id,
            role: Role::Member,
        },
    )
    .await
    .expect_err("the injected demotion sync failure");
    assert_eq!(demotion.test_code(), neha::error::ErrorCode::Unavailable);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_role(space_key, member.id)
            .await
            .expect("the stale cached role"),
        Some("admin".to_owned())
    );
    let refused = space_post(
        &fixture,
        &host,
        &member_cookie,
        "/api/space/invitations",
        Some(json!({"label": "demoted"})),
    )
    .await;
    assert_eq!(
        refused.status(),
        StatusCode::NOT_FOUND,
        "Settings reconciles the demotion before authorizing"
    );
    crate::runtime::test_support::fail_next_directory_sync_for_test(space_key);
    let unavailable = space_post(
        &fixture,
        &host,
        &member_cookie,
        "/api/space/invitations",
        Some(json!({"label": "retry"})),
    )
    .await;
    assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);

    super::execute_test_command(
        &server,
        &owner_local,
        CommandCall::UserTransfer {
            user: member_local.id,
        },
    )
    .await
    .expect("transfer ownership");
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_key)
            .await
            .expect("the Space")
            .expect("the row")
            .owner_account_id,
        member.id
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .account(owner.id)
            .await
            .expect("the old Owner")
            .expect("the Account")
            .is_operator
    );
    assert!(
        !fixture
            ._running
            .hosting
            .cp
            .store()
            .account(member.id)
            .await
            .expect("the new Owner")
            .expect("the Account")
            .is_operator
    );
    let rows = members(&fixture, &host, &member_cookie).await;
    assert_eq!(member_row(&rows, member.id)["is_operator"], json!(false));
    assert_eq!(member_row(&rows, owner.id)["is_operator"], json!(true));
    let events = server
        .store
        .reader()
        .events_from(Seq::ZERO, 1000)
        .await
        .expect("the Record");
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| event.kind == neha::record::EventKind::UserTransferred)
            .count(),
        1
    );
}

#[tokio::test]
async fn legacy_duplicate_space_routes_and_space_authenticator_reset_are_gone() {
    let fixture = Fixture::start().await;
    let owner_cookie = fixture.set_up().await;
    let (space_id, _address, host, owner_space_cookie) =
        open_settings_space(&fixture, &owner_cookie, "Removed Routes").await;
    let member_id = Id::new();
    let invitation_id = Id::new();
    for (method, path) in [
        ("GET", format!("/api/host/spaces/{space_id}/members")),
        (
            "POST",
            format!("/api/host/spaces/{space_id}/members/{member_id}/remove"),
        ),
        (
            "GET",
            format!("/api/host/spaces/{space_id}/members/{member_id}/remove-impact"),
        ),
        ("POST", format!("/api/host/spaces/{space_id}/invitations")),
        (
            "GET",
            format!("/api/host/spaces/{space_id}/space-invitations"),
        ),
        (
            "POST",
            format!("/api/host/spaces/{space_id}/space-invitations/{invitation_id}/revoke"),
        ),
    ] {
        let response = if method == "GET" {
            fixture.get(&path, DOMAIN, Some(&owner_cookie)).await
        } else {
            fixture
                .post(&path, DOMAIN, Some(&owner_cookie), json!({}))
                .await
        };
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {path}");
    }
    assert_eq!(
        space_post(
            &fixture,
            &host,
            &owner_space_cookie,
            &format!("/api/space/members/{member_id}/reset-authenticator"),
            None,
        )
        .await
        .status(),
        StatusCode::NOT_FOUND,
        "the Space-scoped Authenticator reset route is gone"
    );
}

#[cfg(feature = "postgres")]
mod remote_refresh_tests {
    use super::*;
    use crate::{Hosting, RunningHosting};
    use futures_util::SinkExt as _;
    use neha::record::EventKind;
    use neha::surface::{ClientFrame, PROTOCOL_VERSION, ServerFrame};
    use neha_host::{Config, Role};
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    const SECRET: &str = "p21b-remote-refresh-secret";

    struct Node {
        client: reqwest::Client,
        running: RunningHosting,
        base: String,
        _directory: tempfile::TempDir,
    }

    impl Node {
        async fn start(role: Role, pool: sqlx::PgPool, control: sqlx::PgPool) -> Self {
            let directory = tempfile::tempdir().expect("a Node directory");
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("a Node listener");
            let base = format!("http://{}", listener.local_addr().expect("a Node address"));
            let running = Hosting::start_postgres_for_test(
                Config {
                    root: directory.path().to_path_buf(),
                    storage: neha_space::config::Storage::Local,
                    domain: DOMAIN.to_owned(),
                    origin: ORIGIN.to_owned(),
                    external_origin: None,
                    ui: None,
                    multi_space: true,
                    worker_config: None,
                    mailer: None,
                },
                listener,
                role,
                pool,
                control,
                [1; 32],
                SECRET,
                "127.0.0.1/32",
            )
            .await
            .expect("a Cluster Node starts");
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .tls_certs_only(std::iter::empty())
                .build()
                .expect("a Node client");
            Self {
                _directory: directory,
                running,
                base,
                client,
            }
        }

        async fn root_post(
            &self,
            path: &str,
            cookie: Option<&str>,
            body: Value,
        ) -> reqwest::Response {
            let mut request = self
                .client
                .post(format!("{}{path}", self.base))
                .header(reqwest::header::HOST, DOMAIN)
                .header(reqwest::header::ORIGIN, ORIGIN)
                .json(&body);
            if let Some(cookie) = cookie {
                request = request.header(reqwest::header::COOKIE, cookie);
            }
            request.send().await.expect("a root response")
        }
    }

    async fn invitation_event(socket: &mut super::SpaceSocket) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let ServerFrame::Event { event } = crate::tests::next_space_frame(socket).await
                    && event.kind == EventKind::InvitationChanged
                {
                    return;
                }
            }
        })
        .await
        .expect("the remote Space emits an invitation refresh");
    }

    #[tokio::test]
    async fn postgres_remote_space_receives_create_and_revoke_refreshes_on_one_socket() {
        let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&database_url)
            .await
            .expect("a PostgreSQL test schema");
        let control = neha_record_sql::postgres::control_pool_from(&pool)
            .await
            .expect("the control pool");
        let space = Node::start(Role::Space, (*pool).clone(), control.clone()).await;
        let setup_token = neha_host::store::random_token();
        let expires = neha::time::Timestamp::now().as_microseconds() + 3_600_000_000;
        space
            .running
            .hosting
            .cp
            .store()
            .create_operator_token(&neha_host::store::hash_token(&setup_token), expires)
            .await
            .expect("the Operator token");
        let (owner_account, session_token) = space
            .running
            .hosting
            .cp
            .setup_operator(
                &setup_token,
                Some("owner@example.com"),
                None,
                "Owner",
                "correct horse battery",
            )
            .await
            .expect("the Operator Account");
        let owner_cookie = format!("__Host-neha_host={session_token}");
        let host = Node::start(Role::Host, (*pool).clone(), control).await;
        let created = host
            .root_post(
                "/api/host/spaces",
                Some(&owner_cookie),
                json!({"name": "Remote Refresh"}),
            )
            .await;
        assert_eq!(created.status(), StatusCode::OK);
        let created = created.json::<Value>().await.expect("the created Space");
        let space_id = created["space"]["id"].as_str().expect("a Space id");
        let address = created["space"]["address"]
            .as_str()
            .expect("a Space address");
        let enter = host
            .root_post(
                &format!("/api/host/spaces/{space_id}/enter"),
                Some(&owner_cookie),
                json!({}),
            )
            .await;
        assert_eq!(enter.status(), StatusCode::OK);
        let enter = enter.json::<Value>().await.expect("the handoff");
        let handoff = reqwest::Url::parse(enter["url"].as_str().expect("a handoff URL"))
            .expect("a handoff URL");
        let code = handoff
            .query_pairs()
            .find(|(name, _)| name == "code")
            .map(|(_, value)| value.into_owned())
            .expect("a handoff code");
        let space_host = format!("{address}.{DOMAIN}");
        let auth = space
            .client
            .get(format!("{}/__auth?code={code}", space.base))
            .header(reqwest::header::HOST, &space_host)
            .header(reqwest::header::REFERER, ORIGIN)
            .send()
            .await
            .expect("the Space handoff");
        assert!(auth.status().is_redirection());
        let cookie_name = auth
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find_map(|value| {
                let (name, _) = value.split_once('=')?;
                name.starts_with("__Host-neha_space_")
                    .then_some(name.to_owned())
            })
            .expect("a Space cookie");
        let space_cookie = crate::tests::session_cookie(&auth, &cookie_name);
        let socket_url = format!("{}/api/socket", space.base.replacen("http://", "ws://", 1));
        let mut request = socket_url
            .into_client_request()
            .expect("a Space socket request");
        request
            .headers_mut()
            .insert("host", space_host.parse().expect("the Space host"));
        request
            .headers_mut()
            .insert("cookie", space_cookie.parse().expect("the Space cookie"));
        let (mut socket, _) = tokio_tungstenite::connect_async(request)
            .await
            .expect("the remote Space socket");
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientFrame::Hello {
                    version: PROTOCOL_VERSION,
                    capabilities: Vec::new(),
                    time_zone: None,
                    release: None,
                })
                .expect("a hello frame")
                .into(),
            ))
            .await
            .expect("the hello");
        assert!(matches!(
            crate::tests::next_space_frame(&mut socket).await,
            ServerFrame::Hello { .. }
        ));
        let space_key: Id = space_id.parse().expect("a Space id");
        let runtime = space
            .running
            .hosting
            .spaces
            .read()
            .await
            .get(&space_key)
            .cloned()
            .expect("the remote Space runtime");
        let cursor = runtime
            .server
            .store
            .last_seq()
            .await
            .expect("the Record cursor");
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientFrame::Subscribe {
                    id: Id::new(),
                    cursor: Some(cursor),
                    tail: false,
                    limit: Some(1),
                })
                .expect("a subscribe frame")
                .into(),
            ))
            .await
            .expect("the subscription");
        loop {
            if matches!(
                crate::tests::next_space_frame(&mut socket).await,
                ServerFrame::Snapshot { .. }
            ) {
                break;
            }
        }
        let baseline = runtime
            .server
            .store
            .reader()
            .events_from(Seq::ZERO, 1000)
            .await
            .expect("the initial Record")
            .events
            .iter()
            .filter(|event| event.kind == EventKind::InvitationChanged)
            .count();

        let (_, invitation) = host
            .running
            .hosting
            .cp
            .create_space_invitation_idempotent(
                &owner_account,
                space_key,
                Some("Remote"),
                1,
                None,
                None,
                None,
            )
            .await
            .expect("the remote invitation");
        assert!(
            space
                .running
                .hosting
                .spaces
                .read()
                .await
                .contains_key(&space_key)
        );
        let owner = host
            .running
            .hosting
            .owner(space_key)
            .await
            .expect("the Space Owner");
        assert!(
            matches!(owner, crate::runtime::control::Owner::Remote { .. }),
            "the stateless Host sees a remote Owner: {owner:?}"
        );
        assert!(
            host.running.hosting.control_retries.lock().await.is_empty(),
            "the remote refresh was delivered without a retry"
        );
        let refreshed = runtime
            .server
            .store
            .reader()
            .events_from(Seq::ZERO, 1000)
            .await
            .expect("the refreshed Record")
            .events
            .iter()
            .filter(|event| event.kind == EventKind::InvitationChanged)
            .count();
        assert_eq!(
            refreshed,
            baseline + 1,
            "the remote control appends a refresh"
        );
        invitation_event(&mut socket).await;
        host.running
            .hosting
            .cp
            .revoke_space_invitation(&owner_account, space_key, invitation.id)
            .await
            .expect("the remote revoke");
        invitation_event(&mut socket).await;
        // Both refreshes arrived on this same still-open socket.
        drop(socket);
        drop(runtime);
        space.running.shutdown().await;
        host.running.shutdown().await;
        pool.close().await;
        neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
            .await
            .unwrap();
    }
}
