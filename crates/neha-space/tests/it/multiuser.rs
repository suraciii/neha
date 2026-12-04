//! M7 multi-user: invitations, roles, Groups, and the Owner transfer.
//!
//! These tests exercise the real HTTP join, the real command surface, and the
//! real start-up repair, with the helpers kept local so the milestone's tests
//! read as one story.

use futures_util::{SinkExt as _, StreamExt as _};
use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::GroupMemberRef;
use neha::record::{BotAccess, EventKind};
use neha::role::Role;
use neha::surface::{
    BotCreate, BotSharing, ClientFrame, CommandCall, MessageSend, ModelSpec, PROTOCOL_VERSION,
    ProviderAdd, ProviderProtocol, ServerFrame,
};
use neha_space::test_support::server::open_home_with_ticket_directory;
use neha_space::{Home, Running};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const PASSWORD: &str = "correct horse battery";

async fn running() -> (tempfile::TempDir, Running, String) {
    let dir = tempfile::tempdir().unwrap();
    let home = test_home(dir.path());
    let running = crate::start(home, 0).await.unwrap();
    let invite = running.invite.clone().expect("a fresh Space invites");

    (dir, running, invite)
}

fn test_home(root: &std::path::Path) -> Home {
    open_home_with_ticket_directory(root, root.join("config")).unwrap()
}

fn secret_of(invite: &str) -> String {
    invite.split_once('#').unwrap().1.to_owned()
}

/// Joins through the real endpoint and returns the session body.
async fn join(running: &Running, secret: &str, name: &str) -> (Value, reqwest::StatusCode) {
    let response = reqwest::Client::new()
        .post(format!("{}/api/join", running.url()))
        .json(&json!({"secret": secret, "display_name": name, "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    (response.json().await.unwrap(), status)
}

/// Returns the account `/api/me` answers with for one token.
async fn me(running: &Running, token: &str) -> Value {
    reqwest::Client::new()
        .get(format!("{}/api/me", running.url()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn open_socket(running: &Running, token: &str) -> Socket {
    open_socket_with_capabilities(running, token, Vec::new()).await
}

async fn open_socket_with_capabilities(
    running: &Running,
    token: &str,
    capabilities: Vec<String>,
) -> Socket {
    let mut request = format!("ws://{}/api/socket", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities,
                time_zone: None,
                release: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let _hello = next_frame(&mut socket).await;
    socket
}

async fn next_frame(socket: &mut Socket) -> ServerFrame {
    loop {
        let message = tokio::time::timeout(std::time::Duration::from_secs(10), socket.next())
            .await
            .expect("a frame within ten seconds")
            .unwrap()
            .unwrap();
        let Message::Text(text) = message else {
            continue;
        };
        return serde_json::from_str(text.as_str()).unwrap();
    }
}

async fn try_command(
    socket: &mut Socket,
    command: CommandCall,
) -> Result<Value, (ErrorCode, String)> {
    try_command_with_id(socket, Id::new(), command).await
}

async fn try_command_with_id(
    socket: &mut Socket,
    id: Id,
    command: CommandCall,
) -> Result<Value, (ErrorCode, String)> {
    let is_send = matches!(command, CommandCall::MessageSend(_));
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command { id, command })
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
    loop {
        match next_frame(socket).await {
            ServerFrame::Accepted { .. } | ServerFrame::Committed { .. } => {}
            ServerFrame::Confirmed { result, .. } => {
                return Ok(if is_send {
                    group_send_view(&result)
                } else {
                    result
                });
            }
            ServerFrame::Error { code, message, .. } => return Err((code, message)),
            ServerFrame::Heartbeat { .. }
            | ServerFrame::Event { .. }
            | ServerFrame::Snapshot { .. } => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

async fn command(socket: &mut Socket, command: CommandCall) -> Value {
    try_command(socket, command).await.unwrap()
}

/// The pre-receipt view of a Group Message result, for tests that predate it.
fn group_send_view(result: &Value) -> Value {
    let runs = result["targets"]
        .as_array()
        .map(|targets| {
            targets
                .iter()
                .map(|target| {
                    json!({
                        "bot": target["bot"],
                        "run": target["run"],
                        "position": target["position"].as_u64().unwrap_or(1),
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let first = result["targets"]
        .as_array()
        .and_then(|targets| targets.first());
    let mut view = json!({
        "message": result["message"],
        "sender": result["sender"],
        "status": first.and_then(|target| target["kind"].as_str()).unwrap_or("sent"),
        "runs": runs,
        "settled": true,
    });
    if let Some(first) = first {
        view["run"] = first["run"].clone();
        if let Some(position) = first["position"].as_u64() {
            view["position"] = json!(position);
        }
        if matches!(first["kind"].as_str(), Some("answered" | "expired")) {
            view["question"] = first["question"].clone();
        }
    }
    view
}

/// Joins the first User of a fresh Space and returns the Owner's socket.
async fn owner_socket(running: &Running, invite: &str) -> (Socket, Id, String) {
    let (session, status) = join(running, &secret_of(invite), "Ada").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(session["account"]["role"], "owner");
    let token = session["token"].as_str().unwrap().to_owned();
    let id = session["account"]["id"].as_str().unwrap().parse().unwrap();
    let socket = open_socket(running, &token).await;

    (socket, id, token)
}

/// Makes an invitation as the Owner and returns its secret.
async fn make_invite(socket: &mut Socket) -> String {
    let answer = command(socket, CommandCall::InvitationCreate).await;
    answer["secret"].as_str().unwrap().to_owned()
}

/// Joins an invited Member and returns the Member's socket, id, and token.
async fn member_socket(running: &Running, secret: &str, name: &str) -> (Socket, Id, String) {
    let (session, status) = join(running, secret, name).await;
    assert_eq!(status, reqwest::StatusCode::OK, "{session}");
    assert_eq!(session["account"]["role"], "member");
    let token = session["token"].as_str().unwrap().to_owned();
    let id = session["account"]["id"].as_str().unwrap().parse().unwrap();
    let socket = open_socket(running, &token).await;

    (socket, id, token)
}

fn users(result: &Value) -> Vec<Value> {
    result.as_array().expect("a User list").to_vec()
}

fn role_of(users: &[Value], name: &str) -> Option<String> {
    users
        .iter()
        .find(|user| user["display_name"].as_str() == Some(name))
        .and_then(|user| user["role"].as_str().map(str::to_owned))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invitation_admits_one_member() {
    let (_dir, running, invite) = running().await;
    let (mut owner, owner_id, _owner_token) = owner_socket(&running, &invite).await;

    let created = command(&mut owner, CommandCall::InvitationCreate).await;
    let secret = created["secret"].as_str().unwrap().to_owned();
    assert!(created["invitation"]["id"].is_string());
    assert!(created["invitation"]["expires_at"].is_string());

    let pending = command(&mut owner, CommandCall::InvitationList).await;
    assert_eq!(pending.as_array().unwrap().len(), 1);
    assert_eq!(pending[0]["id"], created["invitation"]["id"]);

    let (mut member, member_id, _member_token) = member_socket(&running, &secret, "Eve").await;
    assert_ne!(owner_id, member_id);

    let list = users(&command(&mut owner, CommandCall::UserList).await);
    assert_eq!(list.len(), 2);
    assert_eq!(role_of(&list, "Ada").as_deref(), Some("owner"));
    assert_eq!(role_of(&list, "Eve").as_deref(), Some("member"));

    // The link admits one User, so a second attempt earns no account.
    let (reused, status) = join(&running, &secret, "Mallory").await;
    assert_eq!(status, reqwest::StatusCode::NOT_FOUND, "{reused}");
    let list = users(&command(&mut owner, CommandCall::UserList).await);
    assert_eq!(list.len(), 2);

    // The pending list is now empty: the link is used up.
    let pending = command(&mut owner, CommandCall::InvitationList).await;
    assert_eq!(pending.as_array().unwrap().len(), 0);

    // The invited Member cannot invite anyone or read the pending list.
    assert_eq!(
        try_command(&mut member, CommandCall::InvitationCreate)
            .await
            .unwrap_err()
            .0,
        ErrorCode::Forbidden
    );
    assert_eq!(
        try_command(&mut member, CommandCall::InvitationList)
            .await
            .unwrap_err()
            .0,
        ErrorCode::Forbidden
    );

    owner.close(None).await.unwrap();
    member.close(None).await.unwrap();
    running.shutdown().await;
}

/// Every pending invitation stands on its own: it carries the label its maker
/// gave it, revoking one leaves the others, and a label past its bound or
/// unprintable makes no invitation.
#[tokio::test(flavor = "multi_thread")]
async fn pending_invitations_carry_a_label_and_revoke_alone() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, _owner_token) = owner_socket(&running, &invite).await;

    // The label is trimmed, and an invitation made without one carries none.
    let alice = command(
        &mut owner,
        CommandCall::InvitationCreateLabeled {
            label: "  Alice  ".to_owned(),
        },
    )
    .await;
    assert_eq!(alice["invitation"]["label"], "Alice");
    let unlabelled = command(&mut owner, CommandCall::InvitationCreate).await;
    assert_eq!(unlabelled["invitation"]["label"], "");

    let pending = command(&mut owner, CommandCall::InvitationList).await;
    let pending = pending.as_array().unwrap();
    assert_eq!(pending.len(), 2);
    assert_eq!(
        [pending[0]["label"].as_str(), pending[1]["label"].as_str()],
        [Some("Alice"), Some("")]
    );

    // Revoking one leaves the other, which still admits one User.
    let alice_id: Id = alice["invitation"]["id"].as_str().unwrap().parse().unwrap();
    command(
        &mut owner,
        CommandCall::InvitationRevoke {
            invitation: alice_id,
        },
    )
    .await;
    let pending = command(&mut owner, CommandCall::InvitationList).await;
    assert_eq!(pending.as_array().unwrap().len(), 1, "{pending}");
    assert_eq!(pending[0]["id"], unlabelled["invitation"]["id"]);
    let (_session, status) = join(&running, unlabelled["secret"].as_str().unwrap(), "Eve").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    let (_body, status) = join(&running, alice["secret"].as_str().unwrap(), "Mallory").await;
    assert_eq!(status, reqwest::StatusCode::NOT_FOUND);

    // A label past its bound, or one a list cannot show, makes no invitation.
    let too_long = "x".repeat(neha_space::identity::MAX_INVITATION_LABEL_CHARS + 1);
    assert_eq!(
        try_command(
            &mut owner,
            CommandCall::InvitationCreateLabeled { label: too_long }
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        try_command(
            &mut owner,
            CommandCall::InvitationCreateLabeled {
                label: "Ada\u{202E}evi".to_owned()
            }
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::InvalidArgument
    );
    let pending = command(&mut owner, CommandCall::InvitationList).await;
    assert!(pending.as_array().unwrap().is_empty(), "{pending}");
    // A label of exactly the bound is accepted.
    let exact = "y".repeat(neha_space::identity::MAX_INVITATION_LABEL_CHARS);
    let accepted = command(
        &mut owner,
        CommandCall::InvitationCreateLabeled {
            label: exact.clone(),
        },
    )
    .await;
    assert_eq!(accepted["invitation"]["label"], exact);

    owner.close(None).await.unwrap();
    running.shutdown().await;
}

/// Signs in with the test password and returns the answer's status and body.
async fn password_sign_in(running: &Running, name: &str) -> (Value, reqwest::StatusCode) {
    sign_in_as(running, name, PASSWORD).await
}

/// Signs in with a password and returns the answer's status and body.
async fn sign_in_as(running: &Running, name: &str, password: &str) -> (Value, reqwest::StatusCode) {
    let response = reqwest::Client::new()
        .post(format!("{}/api/login", running.url()))
        .json(&json!({"display_name": name, "password": password}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    (json_or_text(response).await, status)
}

/// Reads a sign-in answer; a refusal may be plain text.
async fn json_or_text(response: reqwest::Response) -> Value {
    let text = response.text().await.unwrap();
    serde_json::from_str(&text).unwrap_or(Value::String(text))
}

/// Completes a sign-in with the code and returns the status and body.
async fn code_sign_in(
    running: &Running,
    name: &str,
    challenge: &str,
    code: &str,
) -> (Value, reqwest::StatusCode) {
    let response = reqwest::Client::new()
        .post(format!("{}/api/login", running.url()))
        .json(&json!({"display_name": name, "challenge": challenge, "totp": code}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    (json_or_text(response).await, status)
}

/// A code that differs from the one the seed shows now.
fn wrong_code(secret: &str) -> String {
    let right = neha_space::test_support::authenticator::code(secret);
    let flipped = if right.starts_with('0') { '1' } else { '0' };
    format!("{flipped}{}", &right[1..])
}

/// A User with an Authenticator proves the password first and earns a
/// challenge, which only a fresh code turns into one session, once. A wrong
/// code is refused like a wrong password, a password change or a reset voids
/// a challenge, a User cannot reset their own, every command replays its
/// recorded answer, and removal needs a code.
#[tokio::test(flavor = "multi_thread")]
async fn an_authenticator_asks_for_a_code_after_the_password() {
    let (_dir, running, invite) = running().await;
    let (mut owner, owner_id, _owner_token) = owner_socket(&running, &invite).await;
    use neha_space::test_support::authenticator as codes;
    // A code passes once within its step, and the Space accepts a code one
    // step either side of now and never one older than the last it took, so
    // each seed spends at most two codes here.
    let now = 0;
    let next = 1;

    // The seed comes once; a wrong code changes nothing, one code confirms
    // it, and a retry of that command answers from the record.
    let start = command(&mut owner, CommandCall::AuthenticatorStart).await;
    let secret = start["secret"].as_str().unwrap().to_owned();
    assert!(
        start["uri"]
            .as_str()
            .unwrap()
            .starts_with("otpauth://totp/Ada?secret="),
        "{start}"
    );
    assert_eq!(start["digits"], 6);
    assert_eq!(
        try_command(
            &mut owner,
            CommandCall::AuthenticatorConfirm {
                code: wrong_code(&secret)
            }
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Unauthorized
    );
    let list = command(&mut owner, CommandCall::UserList).await;
    assert_eq!(list[0]["authenticator"], false, "{list}");
    let confirm_id = Id::new();
    let confirmed = try_command_with_id(
        &mut owner,
        confirm_id,
        CommandCall::AuthenticatorConfirm {
            code: codes::code_after(&secret, now),
        },
    )
    .await
    .unwrap();
    assert_eq!(confirmed["enabled"], true);
    let replayed = try_command_with_id(
        &mut owner,
        confirm_id,
        CommandCall::AuthenticatorConfirm {
            code: codes::code_after(&secret, now),
        },
    )
    .await
    .unwrap();
    assert_eq!(replayed, confirmed, "a retry replays the confirmation");
    assert_eq!(
        try_command(&mut owner, CommandCall::AuthenticatorStart)
            .await
            .unwrap_err()
            .0,
        ErrorCode::Conflict
    );
    let list = command(&mut owner, CommandCall::UserList).await;
    assert_eq!(list[0]["authenticator"], true, "{list}");

    // The password alone earns a challenge and no session.
    let (first, status) = password_sign_in(&running, "Ada").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(first["mfa_required"], true, "{first}");
    assert!(first.get("token").is_none(), "{first}");
    let challenge = first["challenge"].as_str().unwrap().to_owned();

    // A wrong code is refused like a wrong password; the right one turns a
    // challenge into one session, which the challenge never gives twice. The
    // confirmation used the current step, so the sign-in takes the next.
    let (_body, status) = code_sign_in(&running, "Ada", &challenge, &wrong_code(&secret)).await;
    assert_eq!(status, reqwest::StatusCode::UNAUTHORIZED);
    let right = codes::code_after(&secret, next);
    let (second, status) = code_sign_in(&running, "Ada", &challenge, &right).await;
    assert_eq!(status, reqwest::StatusCode::OK, "{second}");
    let token = second["token"].as_str().unwrap().to_owned();
    assert_eq!(me(&running, &token).await["display_name"], "Ada");
    let (_body, status) = code_sign_in(&running, "Ada", &challenge, &right).await;
    assert_eq!(status, reqwest::StatusCode::UNAUTHORIZED);
    // A code passes once within its step: a new challenge refuses it too,
    // and the request's name does not move the attempt to another account.
    let (again, status) = password_sign_in(&running, "Ada").await;
    assert_eq!(status, reqwest::StatusCode::OK, "{again}");
    let again = again["challenge"].as_str().unwrap().to_owned();
    let (_body, status) = code_sign_in(&running, "Mallory", &again, &right).await;
    assert_eq!(status, reqwest::StatusCode::UNAUTHORIZED);

    // A password change voids the challenges the old password earned, before
    // the code is even counted.
    let (pending, status) = password_sign_in(&running, "Ada").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    let pending = pending["challenge"].as_str().unwrap().to_owned();
    command(
        &mut owner,
        CommandCall::PasswordChange {
            current: PASSWORD.to_owned(),
            new: "a fresh correct horse".to_owned(),
        },
    )
    .await;
    let (refused, status) = code_sign_in(&running, "Ada", &pending, &right).await;
    assert_eq!(status, reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(refused["code"], "challenge_expired", "{refused}");

    // Every wrong code was charged to Ada whatever name the request carried:
    // a challenge's five wrong codes fill her bucket on their own, so her
    // next password earns 429 while a name the request borrowed is untouched.
    let fresh = "a fresh correct horse";
    let (another, status) = sign_in_as(&running, "Ada", fresh).await;
    assert_eq!(status, reqwest::StatusCode::OK, "{another}");
    let another = another["challenge"].as_str().unwrap().to_owned();
    let mut limited = false;
    for _ in 0..5 {
        let (_body, status) =
            code_sign_in(&running, "Mallory", &another, &wrong_code(&secret)).await;
        assert!(
            status == reqwest::StatusCode::UNAUTHORIZED
                || status == reqwest::StatusCode::TOO_MANY_REQUESTS,
            "{_body}"
        );
        limited |= status == reqwest::StatusCode::TOO_MANY_REQUESTS;
    }
    assert!(limited, "Ada's bucket filled under a borrowed name");
    let (refused, status) = sign_in_as(&running, "Ada", fresh).await;
    assert_eq!(status, reqwest::StatusCode::TOO_MANY_REQUESTS, "{refused}");
    let (other, status) = password_sign_in(&running, "Mallory").await;
    assert_eq!(status, reqwest::StatusCode::UNAUTHORIZED, "{other}");

    // A User cannot reset their own without a code.
    assert_eq!(
        try_command(
            &mut owner,
            CommandCall::AuthenticatorReset { user: owner_id }
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::InvalidArgument
    );

    // A reset of a User who has no Authenticator is recorded too, so its
    // retry never removes a seed the User added since.
    let link = make_invite(&mut owner).await;
    let (mut eve, eve_id, _eve_token) = member_socket(&running, &link, "Eve").await;
    let no_op = Id::new();
    let reset = try_command_with_id(
        &mut owner,
        no_op,
        CommandCall::AuthenticatorReset { user: eve_id },
    )
    .await
    .unwrap();
    assert_eq!(reset["enabled"], false, "{reset}");
    let eve_start = command(&mut eve, CommandCall::AuthenticatorStart).await;
    let eve_secret = eve_start["secret"].as_str().unwrap().to_owned();
    command(
        &mut eve,
        CommandCall::AuthenticatorConfirm {
            code: codes::code_after(&eve_secret, now),
        },
    )
    .await;
    let replayed = try_command_with_id(
        &mut owner,
        no_op,
        CommandCall::AuthenticatorReset { user: eve_id },
    )
    .await
    .unwrap();
    assert_eq!(replayed, reset, "a retry replays the no-op reset");
    let list = users(&command(&mut owner, CommandCall::UserList).await);
    let eve_row = list
        .iter()
        .find(|user| user["display_name"] == "Eve")
        .unwrap();
    assert_eq!(eve_row["authenticator"], true, "{eve_row}");

    // A Member cannot reset another User's Authenticator.
    assert_eq!(
        try_command(&mut eve, CommandCall::AuthenticatorReset { user: owner_id })
            .await
            .unwrap_err()
            .0,
        ErrorCode::Forbidden
    );

    // A challenge names the seed it was issued against: after a reset and a
    // new enrollment, the old challenge admits no one, even with a code the
    // old Authenticator shows; a code the new one shows never matches it.
    let (eve_pending, status) = password_sign_in(&running, "Eve").await;
    assert_eq!(status, reqwest::StatusCode::OK, "{eve_pending}");
    let eve_pending = eve_pending["challenge"].as_str().unwrap().to_owned();
    let reset_id = Id::new();
    let reset = try_command_with_id(
        &mut owner,
        reset_id,
        CommandCall::AuthenticatorReset { user: eve_id },
    )
    .await
    .unwrap();
    assert_eq!(reset["enabled"], false);
    let list = users(&command(&mut owner, CommandCall::UserList).await);
    let eve_row = list
        .iter()
        .find(|user| user["display_name"] == "Eve")
        .unwrap();
    assert_eq!(eve_row["authenticator"], false, "{eve_row}");
    let (signed_in, status) = password_sign_in(&running, "Eve").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(signed_in["token"].is_string(), "{signed_in}");
    let eve_again = command(&mut eve, CommandCall::AuthenticatorStart).await;
    let eve_again = eve_again["secret"].as_str().unwrap().to_owned();
    command(
        &mut eve,
        CommandCall::AuthenticatorConfirm {
            code: codes::code_after(&eve_again, now),
        },
    )
    .await;
    let (refused, status) = code_sign_in(
        &running,
        "Eve",
        &eve_pending,
        &codes::code_after(&eve_again, next),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::UNAUTHORIZED, "{refused}");
    let (refused, status) = code_sign_in(
        &running,
        "Eve",
        &eve_pending,
        &codes::code_after(&eve_secret, next),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(refused["code"], "challenge_expired", "{refused}");
    let replayed = try_command_with_id(
        &mut owner,
        reset_id,
        CommandCall::AuthenticatorReset { user: eve_id },
    )
    .await
    .unwrap();
    assert_eq!(replayed, reset, "a retry replays the reset");
    let list = users(&command(&mut owner, CommandCall::UserList).await);
    let eve_row = list
        .iter()
        .find(|user| user["display_name"] == "Eve")
        .unwrap();
    assert_eq!(eve_row["authenticator"], true, "{eve_row}");

    // Eve removes her own with a code; a wrong one is refused, a retry
    // replays the removal, and the password then signs her in alone again.
    assert_eq!(
        try_command(
            &mut eve,
            CommandCall::AuthenticatorRemove {
                code: wrong_code(&eve_again)
            }
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Unauthorized
    );
    let remove_id = Id::new();
    let removed = try_command_with_id(
        &mut eve,
        remove_id,
        CommandCall::AuthenticatorRemove {
            code: codes::code_after(&eve_again, next),
        },
    )
    .await
    .unwrap();
    assert_eq!(removed["enabled"], false);
    let replayed = try_command_with_id(
        &mut eve,
        remove_id,
        CommandCall::AuthenticatorRemove {
            code: codes::code_after(&eve_again, next),
        },
    )
    .await
    .unwrap();
    assert_eq!(replayed, removed, "a retry replays the removal");
    let (signed_in, status) = password_sign_in(&running, "Eve").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(signed_in["token"].is_string(), "{signed_in}");

    owner.close(None).await.unwrap();
    eve.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_changes_roles() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, _owner_token) = owner_socket(&running, &invite).await;
    let secret = make_invite(&mut owner).await;
    let (mut member, member_id, _member_token) = member_socket(&running, &secret, "Eve").await;

    // A Member may read the Users but not change a role.
    let list = users(&command(&mut member, CommandCall::UserList).await);
    assert_eq!(list.len(), 2);
    assert_eq!(
        try_command(
            &mut member,
            CommandCall::UserSetRole {
                user: member_id,
                role: Role::Admin,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden
    );

    // The Owner makes the Member an Admin.
    let changed = command(
        &mut owner,
        CommandCall::UserSetRole {
            user: member_id,
            role: Role::Admin,
        },
    )
    .await;
    let list = users(&changed["users"]);
    assert_eq!(role_of(&list, "Eve").as_deref(), Some("admin"));
    assert_eq!(me(&running, &_member_token).await["role"], "admin");

    // An Admin invites and revokes; the Owner may not give the Owner role
    // through a role change.
    let created = command(&mut member, CommandCall::InvitationCreate).await;
    command(&mut member, CommandCall::InvitationList).await;
    let revoked = command(
        &mut owner,
        CommandCall::InvitationRevoke {
            invitation: created["invitation"]["id"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap(),
        },
    )
    .await;
    assert_eq!(revoked["revoked"], true);
    assert_eq!(
        try_command(
            &mut owner,
            CommandCall::UserSetRole {
                user: member_id,
                role: Role::Owner,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::InvalidArgument
    );

    // Demoting the Admin takes effect for the socket that is already open:
    // the record decides the role, not the account row.
    command(
        &mut owner,
        CommandCall::UserSetRole {
            user: member_id,
            role: Role::Member,
        },
    )
    .await;
    assert_eq!(me(&running, &_member_token).await["role"], "member");
    assert_eq!(
        try_command(&mut member, CommandCall::InvitationCreate)
            .await
            .unwrap_err()
            .0,
        ErrorCode::Forbidden
    );

    owner.close(None).await.unwrap();
    member.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_transfers_the_space() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, owner_token) = owner_socket(&running, &invite).await;
    let secret = make_invite(&mut owner).await;
    let (mut member, member_id, member_token) = member_socket(&running, &secret, "Eve").await;

    let transferred = command(&mut owner, CommandCall::UserTransfer { user: member_id }).await;
    let list = users(&transferred["users"]);
    assert_eq!(role_of(&list, "Ada").as_deref(), Some("admin"));
    assert_eq!(role_of(&list, "Eve").as_deref(), Some("owner"));
    assert_eq!(me(&running, &owner_token).await["role"], "admin");
    assert_eq!(me(&running, &member_token).await["role"], "owner");

    // The outgoing Owner is an Admin now: it may invite but not transfer back.
    make_invite(&mut owner).await;
    assert_eq!(
        try_command(&mut owner, CommandCall::UserTransfer { user: member_id })
            .await
            .unwrap_err()
            .0,
        ErrorCode::Forbidden
    );

    // The new Owner may transfer the Space back.
    let transferred = command(&mut member, CommandCall::UserTransfer { user: _owner_id }).await;
    let list = users(&transferred["users"]);
    assert_eq!(role_of(&list, "Ada").as_deref(), Some("owner"));
    assert_eq!(role_of(&list, "Eve").as_deref(), Some("admin"));

    owner.close(None).await.unwrap();
    member.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_or_revoked_invitation_admits_no_one() {
    let (_dir, running, invite) = running().await;
    let (mut owner, owner_id, _owner_token) = owner_socket(&running, &invite).await;

    let created = command(&mut owner, CommandCall::InvitationCreate).await;
    let invitation: Id = created["invitation"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    command(&mut owner, CommandCall::InvitationRevoke { invitation }).await;
    let pending = command(&mut owner, CommandCall::InvitationList).await;
    assert_eq!(pending.as_array().unwrap().len(), 0);
    let revoked_secret = created["secret"].as_str().unwrap();
    let (_body, status) = join(&running, revoked_secret, "Mallory").await;
    assert_eq!(status, reqwest::StatusCode::NOT_FOUND);

    // A new link leaves the pending one in place: each admits one User.
    let first = command(&mut owner, CommandCall::InvitationCreate).await;
    let first_secret = first["secret"].as_str().unwrap().to_owned();
    let second = command(&mut owner, CommandCall::InvitationCreate).await;
    let second_secret = second["secret"].as_str().unwrap().to_owned();
    let pending = command(&mut owner, CommandCall::InvitationList).await;
    assert_eq!(pending.as_array().unwrap().len(), 2, "{pending}");
    let (member, status) = join(&running, &first_secret, "Mallory").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(member["account"]["role"], "member");
    let (member, status) = join(&running, &second_secret, "Eve").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(member["account"]["role"], "member");
    let pending = command(&mut owner, CommandCall::InvitationList).await;
    assert!(pending.as_array().unwrap().is_empty(), "{pending}");

    // An invitation the Space made before the cut-off admits no one.
    let (expired, expired_secret) = {
        let fields = running.test_fields();
        fields
            .identity
            .test_create_invitation_at(
                Id::new(),
                neha::time::Timestamp::now()
                    .as_microseconds()
                    .saturating_sub(neha_space::identity::INVITATION_TTL_SECS * 2 * 1_000_000),
                owner_id,
            )
            .await
            .unwrap()
    };
    let _ = expired;
    let (_body, status) = join(&running, &expired_secret.unwrap(), "Mallory").await;
    assert_eq!(status, reqwest::StatusCode::NOT_FOUND);
    let pending = command(&mut owner, CommandCall::InvitationList).await;
    assert_eq!(pending.as_array().unwrap().len(), 0);

    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_drops_a_half_finished_join_and_keeps_a_finished_one() {
    let dir = tempfile::tempdir().unwrap();
    let home = test_home(dir.path());
    let first = crate::start(home.clone(), 0).await.unwrap();
    let invite = first.invite.clone().unwrap();
    let (_owner, _owner_id, _owner_token) = owner_socket(&first, &invite).await;

    // A crash between the account write and the record append: the account
    // never became a User, and its invitation claim is released.
    let orphan_secret = {
        let fields = first.test_fields();
        let owner = fields
            .identity
            .owner_account()
            .await
            .unwrap()
            .expect("the Owner exists");
        let ghost = fields
            .identity
            .test_add_account_for_test("Ghost", PASSWORD)
            .await
            .unwrap();
        let (_invitation, secret) = fields
            .identity
            .create_invitation(Id::new(), owner.id)
            .await
            .unwrap();
        let secret = secret.expect("a fresh invitation shows its secret");
        assert!(
            fields
                .identity
                .reserve_invitation(&secret, ghost.id)
                .await
                .unwrap()
        );
        secret
    };
    first.shutdown().await;

    let second = crate::start(home.clone(), 0).await.unwrap();
    // The orphan account is gone; the released link admits one User again.
    let (session, status) = join(&second, &orphan_secret, "Ghost").await;
    assert_eq!(status, reqwest::StatusCode::OK, "{session}");
    assert_eq!(session["account"]["role"], "member");
    second.shutdown().await;

    // A crash after the record append but before the invitation finished: the
    // User exists, and the pending row is gone rather than claimed forever.
    let third = crate::start(home.clone(), 0).await.unwrap();
    let owner = {
        let fields = third.test_fields();
        fields.identity.owner_account().await.unwrap().unwrap()
    };
    let mut owner_socket = open_socket(&third, &_owner_token).await;
    let created = command(&mut owner_socket, CommandCall::InvitationCreate).await;
    let secret = created["secret"].as_str().unwrap().to_owned();
    let ghost = {
        let fields = third.test_fields();
        let id = Id::new();
        assert!(
            fields
                .identity
                .reserve_invitation(&secret, id)
                .await
                .unwrap()
        );
        fields
            .identity
            .create_invited(id, "Grace", PASSWORD)
            .await
            .unwrap();
        // The join's record append, without the claim's finish.
        fields
            .store
            .append(neha_space::store::AppendRequest::new(
                Id::new(),
                format!("join:{id}"),
                vec![neha::record::EventDraft::new(
                    neha::record::EventKind::UserJoined,
                    neha::record::Author::User(id),
                    json!({"display_name": "Grace", "is_admin": false}),
                )],
            ))
            .await
            .unwrap();
        id
    };
    let _ = owner;
    owner_socket.close(None).await.unwrap();
    third.shutdown().await;

    let fourth = crate::start(home, 0).await.unwrap();
    let mut socket = open_socket(&fourth, &_owner_token).await;
    let list = users(&command(&mut socket, CommandCall::UserList).await);
    assert_eq!(role_of(&list, "Grace").as_deref(), Some("member"));
    let claims = fourth
        .test_fields()
        .identity
        .invitation_claims()
        .await
        .unwrap();
    assert!(claims.is_empty(), "a finished join's claim is dropped");
    // The used link admits no one.
    let (_body, status) = join(&fourth, &secret, "Mallory").await;
    assert_eq!(status, reqwest::StatusCode::NOT_FOUND);
    let _ = ghost;
    socket.close(None).await.unwrap();
    fourth.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_client_sees_a_user_join_live() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, _owner_token) = owner_socket(&running, &invite).await;

    owner
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                limit: Some(100),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let ServerFrame::Snapshot { .. } = next_frame(&mut owner).await else {
        panic!("a subscriber starts with a snapshot");
    };

    let secret = make_invite(&mut owner).await;
    let (_member, _member_id, _member_token) = member_socket(&running, &secret, "Eve").await;

    // The join reaches the open client's live stream, not only its next
    // snapshot: People adds the new User without a reload.
    let event = loop {
        match next_frame(&mut owner).await {
            ServerFrame::Event { event } if event.kind != EventKind::UserJoined => {}
            ServerFrame::Event { event } => break event,
            ServerFrame::Heartbeat { .. } | ServerFrame::Snapshot { .. } => {}
            other => panic!("unexpected frame {other:?}"),
        }
    };
    assert_eq!(event.kind, EventKind::UserJoined);
    assert_eq!(event.data["display_name"], "Eve");

    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_transfer_answers_the_caller_that_ran_it() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, _owner_token) = owner_socket(&running, &invite).await;
    let secret = make_invite(&mut owner).await;
    let (_member, member_id, _member_token) = member_socket(&running, &secret, "Eve").await;

    // The answer names the caller, so a lost answer can be retried even though
    // the caller is an Admin after the transfer.
    let command_id = Id::new();
    let first = try_command_with_id(
        &mut owner,
        command_id,
        CommandCall::UserTransfer { user: member_id },
    )
    .await
    .unwrap();
    let replayed = try_command_with_id(
        &mut owner,
        command_id,
        CommandCall::UserTransfer { user: member_id },
    )
    .await
    .unwrap();
    assert_eq!(first, replayed);
    let list = users(&replayed["users"]);
    assert_eq!(role_of(&list, "Eve").as_deref(), Some("owner"));

    owner.close(None).await.unwrap();
    running.shutdown().await;
}

/// The command surface answers a role the record gives.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_reads_the_users_but_cannot_administer() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, _owner_token) = owner_socket(&running, &invite).await;
    let secret = make_invite(&mut owner).await;
    let (mut member, _member_id, _member_token) = member_socket(&running, &secret, "Eve").await;

    let list = users(&command(&mut member, CommandCall::UserList).await);
    assert_eq!(list.len(), 2);
    assert_eq!(
        try_command(&mut member, CommandCall::UserTransfer { user: Id::new() })
            .await
            .unwrap_err()
            .0,
        ErrorCode::Forbidden
    );

    owner.close(None).await.unwrap();
    member.close(None).await.unwrap();
    running.shutdown().await;
}

/// The create answer carries the secret once; the stored answer never does.
#[tokio::test(flavor = "multi_thread")]
async fn an_invitation_secret_is_shown_once_and_never_stored() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, _owner_token) = owner_socket(&running, &invite).await;

    let command_id = Id::new();
    let answer = try_command_with_id(&mut owner, command_id, CommandCall::InvitationCreate)
        .await
        .unwrap();
    let secret = answer["secret"]
        .as_str()
        .expect("the create answer shows the secret")
        .to_owned();
    let invitation = answer["invitation"]["id"].as_str().unwrap().to_owned();

    // The stored answer for the command omits the secret, and so does every
    // other command answer; the invitations table holds only the digest.
    {
        let fields = running.test_fields();
        let record = fields.store.command(command_id).await.unwrap().unwrap();
        let stored = record.result.unwrap().to_string();
        assert!(
            !stored.contains(&secret),
            "the stored answer holds the secret: {stored}"
        );
        let answers: Vec<String> =
            sqlx::query_scalar("SELECT result FROM commands WHERE result IS NOT NULL")
                .fetch_all(neha_space::identity::test_support::pool(fields.identity))
                .await
                .unwrap();
        assert!(
            answers.iter().all(|stored| !stored.contains(&secret)),
            "a stored command answer holds the secret"
        );
        let rows: Vec<i64> = sqlx::query_scalar(
            "SELECT COUNT(*) FROM invitations WHERE CAST(secret_hash AS TEXT) LIKE ?",
        )
        .bind(format!("%{secret}%"))
        .fetch_all(neha_space::identity::test_support::pool(fields.identity))
        .await
        .unwrap();
        assert_eq!(rows, vec![0]);
    }

    // A retry of the same command answers the same invitation, rotates
    // nothing, and does not hand the secret out again.
    let retry = try_command_with_id(&mut owner, command_id, CommandCall::InvitationCreate)
        .await
        .unwrap();
    assert_eq!(retry["invitation"]["id"], invitation);
    assert!(retry.get("secret").is_none(), "{retry}");
    let pending = command(&mut owner, CommandCall::InvitationList).await;
    assert_eq!(pending.as_array().unwrap().len(), 1);
    assert_eq!(pending[0]["id"], invitation);

    // A revoke is answered from its recorded result on a retry, even after
    // the row it removed is gone.
    let revoke_id = Id::new();
    let revoked = try_command_with_id(
        &mut owner,
        revoke_id,
        CommandCall::InvitationRevoke {
            invitation: invitation.parse().unwrap(),
        },
    )
    .await
    .unwrap();
    let again = try_command_with_id(
        &mut owner,
        revoke_id,
        CommandCall::InvitationRevoke {
            invitation: invitation.parse().unwrap(),
        },
    )
    .await
    .unwrap();
    assert_eq!(revoked, again);

    owner.close(None).await.unwrap();
    running.shutdown().await;
}

/// Two first joins cannot both become the Owner.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_first_joins_make_one_owner() {
    let dir = tempfile::tempdir().unwrap();
    let home = test_home(dir.path());
    let first = crate::start(home.clone(), 0).await.unwrap();
    let invite = first.invite.clone().expect("a fresh Space invites");
    let secret = secret_of(&invite);

    let (ada, eve) = tokio::join!(join(&first, &secret, "Ada"), join(&first, &secret, "Eve"));
    let mut winners = Vec::new();
    let mut losers = 0;
    for (body, status) in [ada, eve] {
        if status == reqwest::StatusCode::OK {
            assert_eq!(body["account"]["role"], "owner");
            winners.push((
                body["token"].as_str().unwrap().to_owned(),
                body["account"]["id"].clone(),
            ));
        } else {
            assert_eq!(status, reqwest::StatusCode::CONFLICT, "{body}");
            losers += 1;
        }
    }
    assert_eq!(winners.len(), 1, "exactly one first join becomes the Owner");
    assert_eq!(losers, 1);
    let (token, _winner) = winners.pop().unwrap();
    first.shutdown().await;

    // The record replays: one Owner, and the Space starts again.
    let second = crate::start(home, 0).await.unwrap();
    let mut socket = open_socket(&second, &token).await;
    let list = users(&command(&mut socket, CommandCall::UserList).await);
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(
        role_of(&list, "Ada").or(role_of(&list, "Eve")).as_deref(),
        Some("owner")
    );
    socket.close(None).await.unwrap();
    second.shutdown().await;
}

/// Serialized transfers leave one Owner and a record that replays.
#[tokio::test(flavor = "multi_thread")]
async fn racing_transfers_leave_one_owner() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, owner_token) = owner_socket(&running, &invite).await;
    let grace_secret = make_invite(&mut owner).await;
    let (_grace, grace_id, _grace_token) = member_socket(&running, &grace_secret, "Grace").await;
    let linus_secret = make_invite(&mut owner).await;
    let (_linus, linus_id, _linus_token) = member_socket(&running, &linus_secret, "Linus").await;
    let mut second = open_socket(&running, &owner_token).await;

    let (to_grace, to_linus) = tokio::join!(
        try_command(&mut owner, CommandCall::UserTransfer { user: grace_id }),
        try_command(&mut second, CommandCall::UserTransfer { user: linus_id })
    );
    let accepted = [&to_grace, &to_linus]
        .iter()
        .filter(|result| result.is_ok())
        .count();
    let refused = [&to_grace, &to_linus]
        .iter()
        .filter(|result| result.is_err())
        .count();
    assert_eq!((accepted, refused), (1, 1), "{to_grace:?} {to_linus:?}");
    if let Err((code, _)) = &to_linus {
        assert_eq!(*code, ErrorCode::Forbidden);
    }

    let list = users(&command(&mut owner, CommandCall::UserList).await);
    assert_eq!(
        list.iter()
            .filter(|user| user["role"].as_str() == Some("owner"))
            .count(),
        1,
        "{list:?}"
    );
    second.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;

    // The record replays.
    let dir = tempfile::tempdir().unwrap();
    let home = test_home(dir.path());
    let first = crate::start(home.clone(), 0).await.unwrap();
    let invite = first.invite.clone().unwrap();
    let (mut owner, _id, token) = owner_socket(&first, &invite).await;
    let secret = make_invite(&mut owner).await;
    let (_member, member_id, _member_token) = member_socket(&first, &secret, "Eve").await;
    let mut second = open_socket(&first, &token).await;
    let _ = tokio::join!(
        try_command(&mut owner, CommandCall::UserTransfer { user: member_id }),
        try_command(&mut second, CommandCall::UserTransfer { user: _id })
    );
    owner.close(None).await.unwrap();
    second.close(None).await.unwrap();
    first.shutdown().await;
    let replay = crate::start(home, 0).await.unwrap();
    replay.shutdown().await;
}

/// A new link leaves a claimed one alone: once the claim is released, the
/// older link still admits one User, and the new link admits another.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_link_leaves_a_claimed_one_alone() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, owner_token) = owner_socket(&running, &invite).await;
    let first = make_invite(&mut owner).await;
    // A join that claimed the link but never wrote its account.
    let claim = Id::new();
    {
        let fields = running.test_fields();
        assert!(
            fields
                .identity
                .reserve_invitation(&first, claim)
                .await
                .unwrap()
        );
    }
    let second = make_invite(&mut owner).await;
    assert_ne!(first, second);
    // The claim holds the first link while it waits, so it admits no one.
    let (_body, status) = join(&running, &first, "Mallory").await;
    assert_eq!(status, reqwest::StatusCode::NOT_FOUND);
    // The failed join releases its claim, as the start-up repair would.
    running
        .test_fields()
        .identity
        .release_invitation(claim)
        .await
        .unwrap();
    let pending = command(&mut owner, CommandCall::InvitationList).await;
    assert_eq!(pending.as_array().unwrap().len(), 2, "{pending}");
    // The older link survived the newer create.
    let (_session, status) = join(&running, &first, "Mallory").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    let (_session, status) = join(&running, &second, "Eve").await;
    assert_eq!(status, reqwest::StatusCode::OK);

    // Both links admitted one Member each.
    let pending = command(&mut owner, CommandCall::InvitationList).await;
    assert!(pending.as_array().unwrap().is_empty(), "{pending}");
    let list = users(&command(&mut owner, CommandCall::UserList).await);
    assert_eq!(role_of(&list, "Eve").as_deref(), Some("member"));
    assert_eq!(role_of(&list, "Mallory").as_deref(), Some("member"));
    let _ = owner_token;
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

/// A duplicate create answers one invitation; only one answer carries the
/// secret, and the pending list holds that one.
#[tokio::test(flavor = "multi_thread")]
async fn a_duplicate_create_answers_one_invitation() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, owner_token) = owner_socket(&running, &invite).await;
    let mut second = open_socket(&running, &owner_token).await;
    let command_id = Id::new();

    let (first, retry) = tokio::join!(
        try_command_with_id(&mut owner, command_id, CommandCall::InvitationCreate),
        try_command_with_id(&mut second, command_id, CommandCall::InvitationCreate)
    );
    let first = first.unwrap();
    let retry = retry.unwrap();
    assert_eq!(first["invitation"]["id"], retry["invitation"]["id"]);
    let with_secret = [&first, &retry]
        .iter()
        .filter(|answer| answer.get("secret").is_some())
        .count();
    assert_eq!(with_secret, 1, "{first} {retry}");
    let secret = first
        .get("secret")
        .or_else(|| retry.get("secret"))
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();

    let pending = command(&mut owner, CommandCall::InvitationList).await;
    assert_eq!(pending.as_array().unwrap().len(), 1);
    let (_session, status) = join(&running, &secret, "Eve").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    second.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

/// A claim a crash left without an account is released, not stranded.
#[tokio::test(flavor = "multi_thread")]
async fn a_claim_without_an_account_is_released_on_restart() {
    let dir = tempfile::tempdir().unwrap();
    let home = test_home(dir.path());
    let first = crate::start(home.clone(), 0).await.unwrap();
    let invite = first.invite.clone().unwrap();
    let (mut owner, _owner_id, _owner_token) = owner_socket(&first, &invite).await;
    let secret = make_invite(&mut owner).await;
    {
        let fields = first.test_fields();
        assert!(
            fields
                .identity
                .reserve_invitation(&secret, Id::new())
                .await
                .unwrap()
        );
    }
    owner.close(None).await.unwrap();
    first.shutdown().await;

    let second = crate::start(home, 0).await.unwrap();
    let (_session, status) = join(&second, &secret, "Eve").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    let mut socket = open_socket(&second, &_owner_token).await;
    let list = users(&command(&mut socket, CommandCall::UserList).await);
    assert_eq!(role_of(&list, "Eve").as_deref(), Some("member"));
    assert!(
        second
            .test_fields()
            .identity
            .invitation_claims()
            .await
            .unwrap()
            .is_empty()
    );
    socket.close(None).await.unwrap();
    second.shutdown().await;
}

/// A record naming a User whose account is gone refuses to start.
#[tokio::test(flavor = "multi_thread")]
async fn a_record_user_without_an_account_refuses_to_start() {
    let dir = tempfile::tempdir().unwrap();
    let home = test_home(dir.path());
    let first = crate::start(home.clone(), 0).await.unwrap();
    let invite = first.invite.clone().unwrap();
    let (_owner, owner_id, _owner_token) = owner_socket(&first, &invite).await;
    first.shutdown().await;

    let identity = neha_space::identity::Identity::open(&home).await.unwrap();
    identity.forget_account(owner_id).await.unwrap();
    drop(identity);

    let error = match crate::start(home, 0).await {
        Ok(_) => panic!("a record naming an accountless User must not serve"),
        Err(error) => error,
    };
    let message = error.to_string();
    assert!(
        message.contains("no account signs it in"),
        "the refusal names the mismatch: {message}"
    );
}

/// An Administrator whose role changed loses the authority at once, on the
/// socket it already holds.
#[tokio::test(flavor = "multi_thread")]
async fn a_demoted_admin_socket_loses_its_authority() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, _owner_token) = owner_socket(&running, &invite).await;
    let secret = make_invite(&mut owner).await;
    let (session, status) = join(&running, &secret, "Eve").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    let eve_id: Id = session["account"]["id"].as_str().unwrap().parse().unwrap();
    let eve_token = session["token"].as_str().unwrap().to_owned();
    let listed = command(
        &mut owner,
        CommandCall::UserSetRole {
            user: eve_id,
            role: Role::Admin,
        },
    )
    .await;
    assert_eq!(
        role_of(&users(&listed["users"]), "Eve").as_deref(),
        Some("admin")
    );

    // Eve holds a socket opened while she was an Admin; the Owner demotes her.
    let mut eve = open_socket(&running, &eve_token).await;
    let _ = command(
        &mut owner,
        CommandCall::UserSetRole {
            user: eve_id,
            role: Role::Member,
        },
    )
    .await;
    assert_eq!(
        try_command(&mut eve, CommandCall::InvitationCreate)
            .await
            .unwrap_err()
            .0,
        ErrorCode::Forbidden
    );

    eve.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

/// A retry after a restart and a newer link answers its own invitation, and
/// both links stay pending until each admits one User.
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_after_a_newer_link_answers_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let home = test_home(dir.path());
    let first = crate::start(home.clone(), 0).await.unwrap();
    let invite = first.invite.clone().unwrap();
    let (mut owner, _owner_id, owner_token) = owner_socket(&first, &invite).await;
    let first_id = Id::new();
    let created = try_command_with_id(&mut owner, first_id, CommandCall::InvitationCreate)
        .await
        .unwrap();
    owner.close(None).await.unwrap();
    first.shutdown().await;

    // After a restart another Admin makes a new link; the first create's caller
    // never saw its answer and retries the same command.
    let second = crate::start(home, 0).await.unwrap();
    let mut owner = open_socket(&second, &owner_token).await;
    let newer = make_invite(&mut owner).await;
    let retry = try_command_with_id(&mut owner, first_id, CommandCall::InvitationCreate)
        .await
        .unwrap();
    assert_eq!(retry["invitation"]["id"], created["invitation"]["id"]);
    assert!(retry.get("secret").is_none());
    let pending = command(&mut owner, CommandCall::InvitationList).await;
    assert_eq!(pending.as_array().unwrap().len(), 2, "{pending}");
    let (_session, status) = join(&second, &newer, "Eve").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    let (first_body, status) = join(&second, created["secret"].as_str().unwrap(), "Mallory").await;
    assert_eq!(status, reqwest::StatusCode::OK, "{first_body}");
    let pending = command(&mut owner, CommandCall::InvitationList).await;
    assert!(pending.as_array().unwrap().is_empty(), "{pending}");

    owner.close(None).await.unwrap();
    second.shutdown().await;
}

/// A crash between a change's transaction and its event's append is replayed
/// at the next start.
#[tokio::test(flavor = "multi_thread")]
async fn a_crashed_invitation_notification_is_replayed_on_restart() {
    let dir = tempfile::tempdir().unwrap();
    let home = test_home(dir.path());
    let first = crate::start(home.clone(), 0).await.unwrap();
    let invite = first.invite.clone().unwrap();
    let (mut owner, _owner_id, _owner_token) = owner_socket(&first, &invite).await;
    let (kept, notice) = {
        let fields = first.test_fields();
        let owner = fields
            .identity
            .owner_account()
            .await
            .unwrap()
            .expect("the Owner exists");
        let created = fields
            .identity
            .create_invitation_for_command(Id::new(), "crash-test", owner.id, true, "")
            .await
            .unwrap();
        let neha_space::identity::InvitationCreated::Made {
            invitation, notice, ..
        } = created
        else {
            panic!("a fresh command makes an invitation");
        };
        assert_eq!(
            fields.identity.pending_notices().await.unwrap().len(),
            1,
            "the change records the event it owes"
        );
        (invitation.id, notice)
    };
    owner.close(None).await.unwrap();
    first.shutdown().await;

    let second = crate::start(home.clone(), 0).await.unwrap();
    let fields = second.test_fields();
    assert!(
        fields.identity.pending_notices().await.unwrap().is_empty(),
        "the start replays and forgets the notice"
    );
    let mut cursor = neha::seq::Seq::ZERO;
    let mut seen = false;
    loop {
        let page = fields.store.events_from(cursor, 64).await.unwrap();
        if page.events.is_empty() {
            break;
        }
        for event in &page.events {
            if event.kind == EventKind::InvitationChanged {
                seen = true;
                assert_eq!(event.command, Some(notice));
            }
        }
        cursor = page.next;
    }
    assert!(seen, "the replayed record holds the notification");
    second.shutdown().await;

    // The same repair covers a revoke whose event never reached the record.
    let third = crate::start(home.clone(), 0).await.unwrap();
    let mut owner = open_socket(&third, &_owner_token).await;
    let pending = command(&mut owner, CommandCall::InvitationCreate).await;
    let invitation: Id = pending["invitation"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    {
        let fields = third.test_fields();
        let owner = fields.identity.owner_account().await.unwrap().unwrap();
        let revoked = fields
            .identity
            .revoke_invitation_for_command(
                Id::new(),
                "crash-test-revoke",
                owner.id,
                invitation,
                true,
            )
            .await
            .unwrap();
        assert!(
            matches!(
                revoked,
                neha_space::identity::InvitationRevoked::Revoked { .. }
            ),
            "the revoke commits before its event"
        );
        assert_eq!(fields.identity.pending_notices().await.unwrap().len(), 1);
    }
    owner.close(None).await.unwrap();
    third.shutdown().await;

    let fourth = crate::start(home, 0).await.unwrap();
    let fields = fourth.test_fields();
    assert!(fields.identity.pending_notices().await.unwrap().is_empty());
    let pending = fields.identity.invitations().await.unwrap();
    assert_eq!(
        pending.len(),
        1,
        "the replayed revoke left the other invitation"
    );
    assert_eq!(
        pending[0].id, kept,
        "the revoke touched only its own invitation"
    );
    let mut changes = 0;
    let mut cursor = neha::seq::Seq::ZERO;
    loop {
        let page = fields.store.events_from(cursor, 64).await.unwrap();
        if page.events.is_empty() {
            break;
        }
        changes += page
            .events
            .iter()
            .filter(|event| event.kind == EventKind::InvitationChanged)
            .count();
        cursor = page.next;
    }
    assert_eq!(
        changes, 3,
        "the crashed create, the live create, and the replayed revoke are recorded"
    );
    fourth.shutdown().await;
}

/// The invalidation event reaches the Admins and stays away from Members.
#[tokio::test(flavor = "multi_thread")]
async fn an_invitation_change_notifies_only_administrators() {
    let (_dir, running, invite) = running().await;
    let (mut observer, _owner_id, owner_token) = owner_socket(&running, &invite).await;
    let mut actor = open_socket(&running, &owner_token).await;
    let secret = make_invite(&mut actor).await;
    let (mut member, _member_id, _member_token) = member_socket(&running, &secret, "Eve").await;

    // Both clients follow the record; the invitation is made on a third
    // socket, so the observer's command helper cannot consume the event.
    for socket in [&mut observer, &mut member] {
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientFrame::Subscribe {
                    id: Id::new(),
                    cursor: None,
                    limit: None,
                })
                .unwrap()
                .into(),
            ))
            .await
            .unwrap();
        loop {
            if matches!(next_frame(socket).await, ServerFrame::Snapshot { .. }) {
                break;
            }
        }
    }

    let _ = make_invite(&mut actor).await;
    assert!(
        wait_for_kind(&mut observer, EventKind::InvitationChanged).await,
        "the Admin's client learns the invitation changed"
    );
    let member_saw = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        wait_for_kind(&mut member, EventKind::InvitationChanged),
    )
    .await;
    assert!(
        member_saw.is_err() || !member_saw.unwrap(),
        "a Member's client does not learn about the invitation"
    );

    actor.close(None).await.unwrap();
    member.close(None).await.unwrap();
    observer.close(None).await.unwrap();
    running.shutdown().await;
}

/// A demoted Admin stops seeing invitation history, including its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_demoted_admin_receives_no_invitation_history() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, _owner_token) = owner_socket(&running, &invite).await;
    let secret = make_invite(&mut owner).await;
    let (session, status) = join(&running, &secret, "Eve").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    let eve_id: Id = session["account"]["id"].as_str().unwrap().parse().unwrap();
    let eve_token = session["token"].as_str().unwrap().to_owned();
    let _ = command(
        &mut owner,
        CommandCall::UserSetRole {
            user: eve_id,
            role: Role::Admin,
        },
    )
    .await;
    let mut eve = open_socket(&running, &eve_token).await;
    let _ = make_invite(&mut eve).await;
    let _ = command(
        &mut owner,
        CommandCall::UserSetRole {
            user: eve_id,
            role: Role::Member,
        },
    )
    .await;

    // Reconnecting from the beginning shows no invitation change, even the one
    // Eve authored while she administered the Space.
    eve.close(None).await.unwrap();
    let mut eve = open_socket(&running, &eve_token).await;
    eve.send(Message::Text(
        serde_json::to_string(&ClientFrame::Subscribe {
            id: Id::new(),
            cursor: None,
            limit: None,
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    loop {
        if let ServerFrame::Snapshot { events, .. } = next_frame(&mut eve).await {
            assert!(
                events
                    .iter()
                    .all(|event| event.kind != EventKind::InvitationChanged),
                "a demoted Admin reads no invitation history"
            );
            break;
        }
    }

    eve.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

/// Waits until one kind of live event arrives, or the socket moves on.
async fn wait_for_kind(socket: &mut Socket, kind: EventKind) -> bool {
    loop {
        match next_frame(socket).await {
            ServerFrame::Event { event } if event.kind == kind => return true,
            ServerFrame::Event { .. }
            | ServerFrame::Committed { .. }
            | ServerFrame::Accepted { .. }
            | ServerFrame::Confirmed { .. }
            | ServerFrame::Heartbeat { .. } => {}
            _ => return false,
        }
    }
}

/// Subscribes a socket to the record from the beginning.
async fn subscribe(socket: &mut Socket) {
    let _ = subscribe_from(socket, None).await;
}

/// Subscribes a socket and returns the events of its first page.
async fn subscribe_from(
    socket: &mut Socket,
    cursor: Option<neha::seq::Seq>,
) -> Vec<neha::record::Event> {
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor,
                limit: Some(512),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    loop {
        match next_frame(socket).await {
            ServerFrame::Snapshot { events, .. } => return events,
            ServerFrame::Error { .. } => panic!("the subscription was refused"),
            _ => {}
        }
    }
}

/// Waits for one recorded event of a kind on a socket that follows the record.
async fn wait_event(socket: &mut Socket, kind: EventKind) -> Value {
    loop {
        match next_frame(socket).await {
            ServerFrame::Event { event } if event.kind == kind => return event.data,
            ServerFrame::Event { .. }
            | ServerFrame::Heartbeat { .. }
            | ServerFrame::Snapshot { .. }
            | ServerFrame::Accepted { .. }
            | ServerFrame::Committed { .. } => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

/// Creates a Bot on the Space Computer and returns it and the owner's Chat.
async fn bot_of(socket: &mut Socket, name: &str) -> (Id, Id) {
    let created = command(
        socket,
        CommandCall::BotCreate(BotCreate {
            name: name.to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
        }),
    )
    .await;
    let bot = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    (bot, chat)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_owner_shares_it_with_a_member() {
    let (_dir, running, invite) = running().await;
    let (mut owner, owner_id, _owner_token) = owner_socket(&running, &invite).await;
    let secret = make_invite(&mut owner).await;
    let (mut member, member_id, _member_token) = member_socket(&running, &secret, "Eve").await;
    let (bot, owner_chat) = bot_of(&mut owner, "Scout").await;

    // A Bot only its owner may use is not in another User's list, and the
    // member cannot open it, show it, or read its memory.
    assert!(
        command(&mut member, CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    for refused in [
        CommandCall::BotShow { bot },
        CommandCall::ChatOpen { bot },
        CommandCall::MemoryList { bot },
    ] {
        assert_eq!(
            try_command(&mut member, refused).await.unwrap_err().0,
            ErrorCode::NotFound
        );
    }

    // The owner shares it with every User.
    let shared = command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::Everyone,
        }),
    )
    .await;
    assert_eq!(shared["access"]["kind"], "everyone");

    // The member lists it, without the owner's file access and without a Chat.
    let listed = command(&mut member, CommandCall::BotList).await;
    let listed = listed.as_array().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["id"], bot.to_string());
    assert_eq!(listed[0]["owner"], owner_id.to_string());
    assert!(listed[0]["viewer_chat"].is_null());
    assert!(listed[0]["grants"].as_array().unwrap().is_empty());
    assert_eq!(listed[0]["full_access"], false);

    // The member opens their own Chat with it; opening again returns it.
    let shown = command(&mut member, CommandCall::BotShow { bot }).await;
    assert!(shown["chat"].is_null());
    let opened = command(&mut member, CommandCall::ChatOpen { bot }).await;
    let member_chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();
    assert_eq!(opened["created"], true);
    assert_ne!(member_chat, owner_chat);
    let again = command(&mut member, CommandCall::ChatOpen { bot }).await;
    assert_eq!(again["created"], false);
    assert_eq!(again["chat"]["id"], member_chat.to_string());

    // The member's Chat list holds it; the owner's holds only the owner's Chat.
    let member_chats = command(&mut member, CommandCall::ChatList).await;
    assert_eq!(member_chats.as_array().unwrap().len(), 1);
    let owner_chats = command(&mut owner, CommandCall::ChatList).await;
    assert_eq!(owner_chats.as_array().unwrap().len(), 1);
    assert_eq!(owner_chats[0]["id"], owner_chat.to_string());

    // The owner cannot read the member's Chat or its Files; the member can
    // read their own.
    for refused in [
        CommandCall::ChatRead {
            chat: member_chat,
            from: None,
        },
        CommandCall::FileList { chat: member_chat },
    ] {
        assert_eq!(
            try_command(&mut owner, refused).await.unwrap_err().0,
            ErrorCode::NotFound
        );
    }
    assert!(
        command(&mut member, CommandCall::FileList { chat: member_chat })
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    let shown = command(&mut member, CommandCall::BotShow { bot }).await;
    assert_eq!(shown["chat"]["id"], member_chat.to_string());
    assert!(
        command(
            &mut member,
            CommandCall::ChatRead {
                chat: member_chat,
                from: None,
            },
        )
        .await
        .as_array()
        .unwrap()
        .is_empty()
    );

    // A member cannot change the Bot's sharing or rename it.
    assert_eq!(
        try_command(
            &mut member,
            CommandCall::BotSharing(BotSharing {
                bot,
                access: BotAccess::OwnerOnly,
            }),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    assert_eq!(
        try_command(
            &mut member,
            CommandCall::BotUpdate(neha::surface::BotUpdate {
                bot,
                name: Some("Taken".to_owned()),
                full_access: None,
                full_access_consent: None,
                grants: None,
                grant_add: None,
                grant_remove: None,
                model: None,
                thinking: None,
                reset_model: false,
                reset_thinking: false,
                response_mode: None,
                manage_bots: None,
            }),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    // The member reads the memory entries that are theirs, and no others.
    let memory = command(&mut member, CommandCall::MemoryList { bot }).await;
    assert!(memory["entries"].as_array().unwrap().is_empty());

    // Revoking hides the Bot and its Chat from the member at once.
    command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;
    assert!(
        command(&mut member, CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        command(&mut member, CommandCall::ChatList)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        try_command(
            &mut member,
            CommandCall::ChatRead {
                chat: member_chat,
                from: None,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    assert_eq!(
        try_command(&mut member, CommandCall::ChatOpen { bot })
            .await
            .unwrap_err()
            .0,
        ErrorCode::NotFound
    );

    // Sharing it back with the member returns the same Chat.
    command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::Named {
                users: vec![member_id],
            },
        }),
    )
    .await;
    let listed = command(&mut member, CommandCall::BotList).await;
    assert_eq!(
        listed.as_array().unwrap()[0]["viewer_chat"],
        member_chat.to_string()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sharing_change_reaches_every_members_socket() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, _owner_token) = owner_socket(&running, &invite).await;
    let secret = make_invite(&mut owner).await;
    let (mut member, _member_id, _member_token) = member_socket(&running, &secret, "Eve").await;
    subscribe(&mut member).await;
    let (bot, _owner_chat) = bot_of(&mut owner, "Scout").await;

    command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::Everyone,
        }),
    )
    .await;
    let changed = wait_event(&mut member, EventKind::BotAccessChanged).await;
    assert_eq!(changed["bot"], bot.to_string());
    assert_eq!(changed["access"]["kind"], "everyone");

    command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;
    let changed = wait_event(&mut member, EventKind::BotAccessChanged).await;
    assert_eq!(changed["access"]["kind"], "owner_only");
}

#[tokio::test(flavor = "multi_thread")]
async fn sharing_names_only_users_of_the_space() {
    let (_dir, running, invite) = running().await;
    let (mut owner, owner_id, _owner_token) = owner_socket(&running, &invite).await;
    let secret = make_invite(&mut owner).await;
    let (mut member, member_id, _member_token) = member_socket(&running, &secret, "Eve").await;
    let (bot, _owner_chat) = bot_of(&mut owner, "Scout").await;

    // A User the Space does not hold cannot be named.
    assert_eq!(
        try_command(
            &mut owner,
            CommandCall::BotSharing(BotSharing {
                bot,
                access: BotAccess::Named {
                    users: vec![Id::new()],
                },
            }),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::InvalidArgument
    );
    // An empty list names nobody; narrowing to the owner alone is owner_only.
    assert_eq!(
        try_command(
            &mut owner,
            CommandCall::BotSharing(BotSharing {
                bot,
                access: BotAccess::Named { users: Vec::new() },
            }),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::InvalidArgument
    );
    // A list that names only the owner narrows to nobody else, so it is
    // refused instead of recording a named access with no names.
    assert!(
        try_command(
            &mut owner,
            CommandCall::BotSharing(BotSharing {
                bot,
                access: BotAccess::Named {
                    users: vec![owner_id],
                },
            }),
        )
        .await
        .is_err()
    );
    // A named list admits the member, and naming it again changes nothing.
    let first = command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::Named {
                users: vec![member_id],
            },
        }),
    )
    .await;
    assert_eq!(first["access"]["users"].as_array().unwrap().len(), 1);
    let again = command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::Named {
                users: vec![member_id],
            },
        }),
    )
    .await;
    assert_eq!(again["access"], first["access"]);
    assert_eq!(
        command(&mut member, CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_member_reconnecting_reads_no_chat_events() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, _owner_token) = owner_socket(&running, &invite).await;
    let secret = make_invite(&mut owner).await;
    let (mut member, _member_id, member_token) = member_socket(&running, &secret, "Eve").await;
    let (bot, _owner_chat) = bot_of(&mut owner, "Scout").await;
    command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::Everyone,
        }),
    )
    .await;
    let opened = command(&mut member, CommandCall::ChatOpen { bot }).await;
    let member_chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();

    // While the Bot is shared, a fresh subscription reads the member's own
    // ChatCreated and Messages.
    let mut reader = open_socket(&running, &member_token).await;
    let events = subscribe_from(&mut reader, None).await;
    assert!(
        events
            .iter()
            .any(|event| event.kind == EventKind::ChatCreated
                && event.data["chat"] == member_chat.to_string()),
        "the member reads their own Chat while allowed"
    );

    // After the owner revokes it, the same subscription sees the sharing
    // change but not the Chat or its stream: the record keeps the Chat, and
    // the member may not read it.
    command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;
    let mut reader = open_socket(&running, &member_token).await;
    let events = subscribe_from(&mut reader, None).await;
    assert!(
        events
            .iter()
            .any(|event| event.kind == EventKind::BotAccessChanged
                && event.data["bot"] == bot.to_string()),
        "a revoked member still learns the sharing change"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::ChatCreated
                && event.data["chat"] == member_chat.to_string()),
        "a revoked member reads no Chat event"
    );
}

// ---- Groups (M7-B1) ----

/// One Provider reply. Holds keep a Run in flight until the test opens its gate.
#[derive(Clone)]
enum GroupReply {
    Text(String),
    Hold(String),
    Tool(Value),
    Call(String, Value),
}

struct GroupProvider {
    task: tokio::task::JoinHandle<()>,
    gates: Vec<tokio::sync::watch::Sender<bool>>,
    requests: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    script: std::sync::Arc<std::sync::Mutex<Vec<GroupReply>>>,
}

impl GroupProvider {
    fn release(&self, index: usize) {
        self.gates[index].send_replace(true);
    }

    fn requests(&self) -> usize {
        self.requests.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn set_reply(&self, index: usize, reply: GroupReply) {
        self.script.lock().unwrap()[index] = reply;
    }
}

/// The same scripted Provider shape used by the Chat integration tests, kept
/// local because this file owns the Group fixture.
async fn group_provider(script: Vec<GroupReply>) -> (String, GroupProvider) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;

    let requests = Arc::new(AtomicUsize::new(0));
    let script = Arc::new(std::sync::Mutex::new(script));
    let mut gates = Vec::new();
    let mut waits = Vec::new();
    for reply in script.lock().unwrap().iter() {
        if matches!(reply, GroupReply::Hold(_)) {
            let (sender, receiver) = tokio::sync::watch::channel(false);
            gates.push(sender);
            waits.push(Some(receiver));
        } else {
            waits.push(None);
        }
    }
    let waits = Arc::new(waits);
    let request_count = Arc::clone(&requests);
    let provider_requests = Arc::clone(&requests);
    let provider_script = Arc::clone(&script);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(_): axum::Json<Value>| {
            let requests = Arc::clone(&request_count);
            let script = Arc::clone(&script);
            let waits = Arc::clone(&waits);
            async move {
                let index = requests.fetch_add(1, Ordering::SeqCst);
                let chosen = {
                    let script = script.lock().unwrap();
                    index.min(script.len().saturating_sub(1))
                };
                if let Some(waiter) = waits[chosen].as_ref() {
                    let mut waiter = waiter.clone();
                    while !*waiter.borrow_and_update() {
                        if waiter.changed().await.is_err() {
                            break;
                        }
                    }
                }
                let reply = script.lock().unwrap()[chosen].clone();
                let delta = match &reply {
                    GroupReply::Text(text) => json!({"content": text}),
                    GroupReply::Hold(text) => json!({"content": text}),
                    GroupReply::Tool(arguments) => json!({"tool_calls": [{
                        "index": 0,
                        "id": format!("call-{index}"),
                        "type": "function",
                        "function": {"name": "shell", "arguments": arguments.to_string()},
                    }]}),
                    GroupReply::Call(name, arguments) => json!({"tool_calls": [{
                        "index": 0,
                        "id": format!("call-{index}"),
                        "type": "function",
                        "function": {"name": name, "arguments": arguments.to_string()},
                    }]}),
                };
                let chunk = json!({"choices": [{"delta": delta}]});
                let body = format!("data: {chunk}\n\ndata: [DONE]\n\n");
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(body))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (
        format!("http://{address}/v1"),
        GroupProvider {
            task,
            gates,
            requests: provider_requests,
            script: provider_script,
        },
    )
}

fn group_provider_add(base_url: String) -> CommandCall {
    CommandCall::ProviderAdd(ProviderAdd {
        protocol: ProviderProtocol::ChatCompletions,
        base_url,
        api_key: "sk-test".to_owned(),
        models: vec![ModelSpec {
            name: "test-model".to_owned(),
            context_limit: 128_000,
            max_output: 8_192,
            reads_images: false,
            thinks: false,
            tools: true,
            thinking: None,
            thinking_levels: Vec::new(),
        }],
        default_model: Some("test-model".to_owned()),
        thinking: None,
        vendor: None,
        discover: false,
    })
}

fn group_message(conversation: Id, text: &str) -> MessageSend {
    MessageSend {
        chat: conversation,
        text: text.to_owned(),
        file: None,
        cwd: None,
        cwd_writable: None,
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        in_flight_mode: None,
    }
}

async fn group_send(socket: &mut Socket, mut message: MessageSend) -> Value {
    message.mentions.sort_unstable();
    message.mentions.dedup();
    command(socket, CommandCall::MessageSend(message)).await
}

fn queued_bots(result: &Value) -> Vec<Id> {
    assert!(result["settled"] == true, "{result}");
    let mut bots = result["runs"]
        .as_array()
        .unwrap_or_else(|| panic!("a v5 send carries runs[]: {result}"))
        .iter()
        .map(|queued| serde_json::from_value(queued["bot"].clone()).unwrap())
        .collect::<Vec<Id>>();
    bots.sort_unstable();
    bots
}

async fn group_run(socket: &mut Socket, run: Id, status: &str) -> Value {
    let mut last = Value::Null;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let shown = command(socket, CommandCall::RunShow { run }).await;
            if shown["status"] == status {
                return shown;
            }
            last = shown;
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Run {run} never became {status}; last {last:?}"))
}

async fn group_approval(socket: &mut Socket, group: Id, run: Id) -> Value {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let list = command(socket, CommandCall::ApprovalList { chat: Some(group) }).await;
            if let Some(found) = list
                .as_array()
                .unwrap()
                .iter()
                .find(|approval| approval["run"] == run.to_string())
            {
                return found.clone();
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Run {run} never asked for an Approval"))
}

struct GroupFixture {
    running: Running,
    dir: tempfile::TempDir,
    owner: Socket,
    member: Socket,
    owner_id: Id,
    member_id: Id,
    owner_token: String,
    member_token: String,
    group: Id,
    computer: Id,
    bots: Vec<Id>,
    device: Socket,
    provider: GroupProvider,
}

impl GroupFixture {
    async fn close(mut self) {
        self.provider.task.abort();
        let _ = self.owner.close(None).await;
        let _ = self.member.close(None).await;
        let _ = self.device.close(None).await;
        self.running.shutdown().await;
        drop(self.dir);
    }
}

/// Two Users, a shared fake Computer, and Bots with real Provider runs.
async fn group_fixture(names: &[&str], script: Vec<GroupReply>) -> (GroupFixture, Socket) {
    group_fixture_with_presence(names, script, None, None).await
}

async fn group_fixture_with_limit(
    names: &[&str],
    script: Vec<GroupReply>,
    limit: u32,
) -> (GroupFixture, Socket) {
    group_fixture_with_presence(names, script, None, Some(limit)).await
}

async fn group_fixture_with_presence(
    names: &[&str],
    script: Vec<GroupReply>,
    presence_clock: Option<neha_space::test_support::presence::ManualClock>,
    max_thread_handoffs: Option<u32>,
) -> (GroupFixture, Socket) {
    let (dir, running, invite) = if let Some(clock) = presence_clock {
        let dir = tempfile::tempdir().unwrap();
        if let Some(limit) = max_thread_handoffs {
            std::fs::write(
                dir.path().join("config.toml"),
                format!("[limits]\nmax_thread_handoffs = {limit}\n"),
            )
            .unwrap();
        }
        let running = neha_space::test_support::server::start_with_presence_clock(
            test_home(dir.path()),
            0,
            Arc::new(neha_space::test_support::expiry::ManualClock::default()),
            Box::new(clock),
        )
        .await
        .unwrap();
        let invite = running.invite.clone().unwrap();
        (dir, running, invite)
    } else {
        if let Some(limit) = max_thread_handoffs {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(
                dir.path().join("config.toml"),
                format!("[limits]\nmax_thread_handoffs = {limit}\n"),
            )
            .unwrap();
            let running = crate::start(test_home(dir.path()), 0).await.unwrap();
            let invite = running.invite.clone().expect("a fresh Space invites");
            (dir, running, invite)
        } else {
            running().await
        }
    };
    let (mut owner, owner_id, owner_token) = owner_socket(&running, &invite).await;
    let secret = make_invite(&mut owner).await;
    let (member, member_id, member_token) = member_socket(&running, &secret, "Eve").await;
    let outsider_secret = make_invite(&mut owner).await;
    let outsider = member_socket(&running, &outsider_secret, "Mallory").await;

    let (base, provider) = group_provider(script).await;
    command(&mut owner, group_provider_add(base)).await;
    use base64::Engine as _;
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7_u8; 32]);
    let poll = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([9_u8; 32]);
    let response = reqwest::Client::new()
        .post(format!("{}/api/computers/pair", running.url()))
        .json(&json!({
            "machine": "laptop",
            "workspace": "/home/ada/.neha/workspace",
            "token": token,
            "poll_secret": poll,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let pairing: Value = response.json().await.unwrap();
    let added = command(
        &mut owner,
        CommandCall::ComputerAdd {
            code: pairing["code"].as_str().unwrap().to_owned(),
        },
    )
    .await;
    let computer: Id = serde_json::from_value(added["id"].clone()).unwrap();
    let mut request = format!("ws://{}/api/computer/socket", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut device, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    device
        .send(Message::Text(
            serde_json::to_string(&neha_computer::channel::DeviceFrame::Hello {
                version: neha_computer::channel::CHANNEL_VERSION,
                computer: computer.to_string(),
                workspace: "/home/ada/.neha/workspace".to_owned(),
                sandbox: true,
                supports_screen: None,
                permissions: vec![],
                supports_grants: Some(true),
                supports_full_access: Some(true),
                supports_cwd: Some(true),
                path_style: Some(Default::default()),
                origin: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let listed = command(&mut owner, CommandCall::ComputerList).await;
            if listed
                .as_array()
                .unwrap()
                .iter()
                .any(|view| view["id"] == computer.to_string() && view["online"] == true)
            {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the fake Computer comes online");

    let mut bots = Vec::new();
    for name in names {
        let (bot, _chat) = bot_of(&mut owner, name).await;
        command(&mut owner, CommandCall::BotMove { bot, computer }).await;
        command(
            &mut owner,
            CommandCall::BotSharing(BotSharing {
                bot,
                access: BotAccess::Everyone,
            }),
        )
        .await;
        bots.push(bot);
    }
    bots.sort_unstable();
    let created = command(
        &mut owner,
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            name: "Launch".to_owned(),
            users: vec![member_id],
            bots: bots.clone(),
            public: false,
        }),
    )
    .await;
    let group: Id = serde_json::from_value(created["group"].clone()).unwrap();
    (
        GroupFixture {
            running,
            dir,
            owner,
            member,
            owner_id,
            member_id,
            owner_token,
            member_token,
            group,
            computer,
            bots,
            device,
            provider,
        },
        outsider.0,
    )
}

async fn group_history(fixture: &mut GroupFixture) -> Vec<Value> {
    command(
        &mut fixture.owner,
        CommandCall::ConversationRead {
            conversation: fixture.group,
            from: None,
            thread: None,
        },
    )
    .await
    .as_array()
    .unwrap()
    .clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_gives_both_users_the_same_history_and_new_members_the_past() {
    let (mut fixture, mut outsider) = group_fixture(&["Scout", "Helper", "Eve"], Vec::new()).await;
    let sent = group_send(
        &mut fixture.owner,
        group_message(fixture.group, "before the third User"),
    )
    .await;
    assert_eq!(sent["status"], "sent");
    let owner_history = group_history(&mut fixture).await;
    let member_history = command(
        &mut fixture.member,
        CommandCall::ConversationRead {
            conversation: fixture.group,
            from: None,
            thread: None,
        },
    )
    .await;
    assert_eq!(member_history, json!(owner_history));
    assert_eq!(owner_history.len(), 1);
    assert_eq!(owner_history[0]["text"], "before the third User");

    let shown = command(
        &mut fixture.owner,
        CommandCall::GroupShow {
            group: fixture.group,
        },
    )
    .await;
    assert_eq!(shown["owner"], fixture.owner_id.to_string());
    assert_eq!(shown["members"].as_array().unwrap().len(), 5);
    assert_eq!(
        try_command(
            &mut outsider,
            CommandCall::ConversationRead {
                conversation: fixture.group,
                from: None,
                thread: None,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );

    let secret = make_invite(&mut fixture.owner).await;
    let (mut late, late_id, _late_token) = member_socket(&fixture.running, &secret, "Late").await;
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberAdd {
            group: fixture.group,
            member: GroupMemberRef::User { id: late_id },
        },
    )
    .await;
    let late_history = command(
        &mut late,
        CommandCall::ConversationRead {
            conversation: fixture.group,
            from: None,
            thread: None,
        },
    )
    .await;
    assert_eq!(late_history, json!(owner_history));
    let member_history = command(
        &mut fixture.member,
        CommandCall::ConversationRead {
            conversation: fixture.group,
            from: None,
            thread: None,
        },
    )
    .await;
    assert_eq!(member_history, late_history);

    late.close(None).await.unwrap();
    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_public_group_reads_to_every_user_and_posts_only_with_the_post_role() {
    let (mut fixture, mut outsider) =
        group_fixture(&["Scout"], vec![GroupReply::Text("ok".to_owned())]).await;
    let created = command(
        &mut fixture.owner,
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            name: "News".to_owned(),
            users: vec![fixture.member_id],
            bots: vec![fixture.bots[0]],
            public: true,
        }),
    )
    .await;
    let group: Id = serde_json::from_value(created["group"].clone()).unwrap();

    // Everyone reads a public Group, member or not.
    let shown = command(&mut outsider, CommandCall::GroupShow { group }).await;
    assert_eq!(shown["everyone"], "read");
    assert_eq!(shown["members"].as_array().unwrap().len(), 3);
    assert!(
        command(
            &mut outsider,
            CommandCall::ConversationRead {
                conversation: group,
                from: None,
                thread: None,
            },
        )
        .await
        .as_array()
        .unwrap()
        .is_empty()
    );
    // Read is not Post.
    assert_eq!(
        try_command(
            &mut outsider,
            CommandCall::MessageSend(group_message(group, "hello")),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden
    );
    command(
        &mut fixture.owner,
        CommandCall::GroupGrantSet {
            group,
            principal: neha::record::GroupPrincipal::Everyone,
            role: neha::record::GroupRole::Post,
        },
    )
    .await;
    command(
        &mut outsider,
        CommandCall::MessageSend(group_message(group, "hello")),
    )
    .await;

    // A public Group resolves a name to any User in the Space, member or not.
    let users = command(&mut fixture.owner, CommandCall::UserList).await;
    let outsider_id: Id = serde_json::from_value(
        users
            .as_array()
            .unwrap()
            .iter()
            .find(|user| user["display_name"] == "Mallory")
            .unwrap()["id"]
            .clone(),
    )
    .unwrap();
    command(
        &mut fixture.owner,
        CommandCall::MessageSend(group_message(group, "@Mallory hello")),
    )
    .await;
    let history = command(
        &mut fixture.owner,
        CommandCall::ConversationRead {
            conversation: group,
            from: None,
            thread: None,
        },
    )
    .await;
    let mentioned = history
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["text"] == "@Mallory hello")
        .unwrap();
    assert_eq!(mentioned["mentions"], json!([outsider_id]));

    // `@all` names every Bot, never a User.
    command(
        &mut fixture.owner,
        CommandCall::MessageSend(group_message(group, "@all standup")),
    )
    .await;
    let history = command(
        &mut fixture.owner,
        CommandCall::ConversationRead {
            conversation: group,
            from: None,
            thread: None,
        },
    )
    .await;
    let all = history
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["text"] == "@all standup")
        .unwrap();
    assert_eq!(all["all_bots"], true);
    assert!(all["mentions"].as_array().unwrap().is_empty());

    // A public Group has no leave; a User mutes it instead.
    assert_eq!(
        try_command(&mut fixture.member, CommandCall::GroupLeave { group })
            .await
            .unwrap_err()
            .0,
        ErrorCode::Forbidden
    );
    assert_eq!(
        try_command(
            &mut fixture.member,
            CommandCall::GroupMemberRemove {
                group,
                member: GroupMemberRef::User {
                    id: fixture.member_id,
                },
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden,
        "member_remove cannot become a public leave"
    );

    // Revoking everyone closes the Group again.
    command(
        &mut fixture.owner,
        CommandCall::GroupGrantRevoke {
            group,
            principal: neha::record::GroupPrincipal::Everyone,
        },
    )
    .await;
    assert_eq!(
        try_command(
            &mut outsider,
            CommandCall::ConversationRead {
                conversation: group,
                from: None,
                thread: None,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    command(
        &mut fixture.owner,
        CommandCall::GroupGrantSet {
            group,
            principal: neha::record::GroupPrincipal::Everyone,
            role: neha::record::GroupRole::Post,
        },
    )
    .await;
    let retry = Id::new();
    let grant = CommandCall::GroupGrantSet {
        group,
        principal: neha::record::GroupPrincipal::Everyone,
        role: neha::record::GroupRole::Post,
    };
    let first = try_command_with_id(&mut fixture.owner, retry, grant.clone())
        .await
        .unwrap();
    let second = try_command_with_id(&mut fixture.owner, retry, grant)
        .await
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(first["user"], json!(fixture.owner_id));

    command(
        &mut fixture.owner,
        CommandCall::GroupBotSubscribe {
            group,
            bot: fixture.bots[0],
            subscription: neha::record::GroupBotSubscription::NewThreads,
        },
    )
    .await;
    let shown = command(&mut fixture.owner, CommandCall::GroupShow { group }).await;
    let bot = shown["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|member| member["member"]["id"] == fixture.bots[0].to_string())
        .unwrap();
    assert_eq!(bot["subscription"], "new_threads");

    subscribe(&mut outsider).await;
    command(&mut fixture.owner, CommandCall::GroupDelete { group }).await;
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap();
    let deleted = events
        .events
        .iter()
        .find(|event| event.kind == EventKind::GroupDeleted)
        .unwrap();
    assert_eq!(deleted.data["was_public"], true);
    let broadcast = wait_event(&mut outsider, EventKind::GroupDeleted).await;
    assert_eq!(broadcast["was_public"], true);
    assert_eq!(
        try_command(&mut fixture.owner, CommandCall::GroupShow { group })
            .await
            .unwrap_err()
            .0,
        ErrorCode::NotFound
    );
    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_thread_keeps_every_reply_under_its_root() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let root = group_send(&mut fixture.owner, group_message(fixture.group, "root")).await;
    let root: Id = serde_json::from_value(root["message"].clone()).unwrap();
    let mut reply = group_message(fixture.group, "reply");
    reply.reply_to = Some(root);
    let reply = group_send(&mut fixture.owner, reply).await;
    let reply: Id = serde_json::from_value(reply["message"].clone()).unwrap();
    let mut nested = group_message(fixture.group, "nested");
    nested.reply_to = Some(reply);
    let nested = group_send(&mut fixture.owner, nested).await;
    let nested: Id = serde_json::from_value(nested["message"].clone()).unwrap();
    let second = group_send(&mut fixture.owner, group_message(fixture.group, "second")).await;
    let second: Id = serde_json::from_value(second["message"].clone()).unwrap();

    let thread = command(
        &mut fixture.member,
        CommandCall::ConversationRead {
            conversation: fixture.group,
            from: None,
            thread: Some(root),
        },
    )
    .await;
    let thread = thread.as_array().unwrap();
    assert_eq!(thread.len(), 3);
    assert_eq!(thread[0]["id"], root.to_string());
    assert_eq!(thread[1]["thread_id"], root.to_string());
    assert_eq!(thread[2]["thread_id"], root.to_string());
    assert_eq!(thread[2]["reply_to"], reply.to_string());
    assert_eq!(
        try_command(
            &mut fixture.member,
            CommandCall::ConversationRead {
                conversation: fixture.group,
                from: None,
                thread: Some(nested),
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound,
        "only a Root names a Thread"
    );

    let list = command(
        &mut fixture.member,
        CommandCall::GroupThreadsList {
            group: fixture.group,
        },
    )
    .await;
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["thread"]["id"], second.to_string());
    let root_thread = list
        .iter()
        .find(|summary| summary["thread"]["id"] == root.to_string())
        .unwrap();
    assert_eq!(root_thread["thread"]["reply_count"], 2);
    assert_eq!(root_thread["thread"]["latest"]["preview"], "nested");
    assert_eq!(root_thread["status"], "idle");

    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_reply_stays_in_the_thread_it_answers() {
    let (mut fixture, _outsider) =
        group_fixture(&["Scout"], vec![GroupReply::Text("bot reply".to_owned())]).await;
    let mut root = group_message(fixture.group, "@Scout root");
    root.mentions.push(fixture.bots[0]);
    let sent = group_send(&mut fixture.owner, root).await;
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    let run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "succeeded").await;

    let history = group_history(&mut fixture).await;
    let reply = history
        .iter()
        .find(|message| message["text"] == "bot reply")
        .unwrap();
    assert_eq!(reply["thread_id"], root.to_string());
    let list = command(
        &mut fixture.member,
        CommandCall::GroupThreadsList {
            group: fixture.group,
        },
    )
    .await;
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["thread"]["id"], root.to_string());
    assert_eq!(list[0]["thread"]["reply_count"], 1);
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_bot_hands_work_to_another_bot_with_thread_reply() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout", "Helper"],
        vec![
            GroupReply::Text("unused".to_owned()),
            GroupReply::Text("scout done".to_owned()),
            GroupReply::Text("helper done".to_owned()),
        ],
    )
    .await;
    let scout = fixture.bots[0];
    let helper = fixture.bots[1];
    fixture.provider.set_reply(
        0,
        GroupReply::Call(
            "thread_reply".to_owned(),
            json!({"to": helper, "text": "please help"}),
        ),
    );
    let mut root = group_message(fixture.group, "@Scout start");
    root.mentions.push(scout);
    let sent = group_send(&mut fixture.owner, root).await;
    let run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "succeeded").await;

    let helper_run = {
        let state = fixture.running.test_fields().state.lock().unwrap();
        let run = state
            .runs
            .values()
            .find(|run| run.chat == fixture.group && run.bot == helper)
            .expect("thread_reply queued the Helper");
        (run.id, run.status)
    };
    if helper_run.1 == neha::record::RunStatus::Queued {
        group_run(&mut fixture.owner, helper_run.0, "succeeded").await;
    }
    let list = command(
        &mut fixture.member,
        CommandCall::GroupThreadsList {
            group: fixture.group,
        },
    )
    .await;
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["thread"]["reply_count"], 3);
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_thread_handoff_budget_stops_and_a_human_resets_it() {
    let (mut fixture, _outsider) = group_fixture_with_limit(
        &["Scout", "Helper"],
        vec![
            GroupReply::Hold("scout holds".to_owned()),
            GroupReply::Hold("helper holds".to_owned()),
        ],
        2,
    )
    .await;
    let scout = fixture.bots[0];
    let helper = fixture.bots[1];
    let mut root = group_message(fixture.group, "@Scout start");
    root.mentions.push(scout);
    let sent = group_send(&mut fixture.owner, root).await;
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    let scout_run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, scout_run, "running").await;
    let scout_token = run_token(&fixture, scout).expect("the Scout run has a token");

    let first = bot_handoff(&fixture, &scout_token, helper, "one").await;
    assert_eq!(first.status(), reqwest::StatusCode::OK, "{first:?}");
    let helper_token = {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Some(token) = run_token(&fixture, helper) {
                break token;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "Helper never started"
            );
            tokio::task::yield_now().await;
        }
    };
    let second = bot_handoff(&fixture, &helper_token, scout, "two").await;
    assert_eq!(second.status(), reqwest::StatusCode::OK, "{second:?}");

    // A human Message in another Thread does not reset this Thread's budget.
    group_send(
        &mut fixture.owner,
        group_message(fixture.group, "other thread"),
    )
    .await;
    let before = {
        let state = fixture.running.test_fields().state.lock().unwrap();
        (state.messages.len(), state.runs.len())
    };
    let refused = bot_handoff(&fixture, &scout_token, helper, "three").await;
    assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
    {
        let state = fixture.running.test_fields().state.lock().unwrap();
        assert_eq!((state.messages.len(), state.runs.len()), before);
    }

    // A human Message in this Thread resets the budget.
    group_send(
        &mut fixture.owner,
        MessageSend {
            chat: fixture.group,
            text: "keep going".to_owned(),
            file: None,
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: Some(root),
            in_flight_mode: None,
        },
    )
    .await;
    let third = bot_handoff(&fixture, &scout_token, helper, "four").await;
    assert_eq!(third.status(), reqwest::StatusCode::OK, "{third:?}");
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn task_assignment_requires_group_post_and_creator_bot_access() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let bot = fixture.bots[0];
    let created = command(
        &mut fixture.member,
        CommandCall::TaskCreate {
            group: fixture.group,
            text: "existing Task".to_owned(),
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
        },
    )
    .await;
    let task: Id = serde_json::from_value(created["task"].clone()).unwrap();
    let sent = group_send(
        &mut fixture.member,
        group_message(fixture.group, "promote me"),
    )
    .await;
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;
    let before = group_history(&mut fixture).await;

    assert!(
        try_command(
            &mut fixture.member,
            CommandCall::TaskCreate {
                group: fixture.group,
                text: "must not be created".to_owned(),
                assignee: Some(bot),
                tags: Vec::new(),
                needs: Vec::new(),
            },
        )
        .await
        .is_err()
    );
    assert!(
        try_command(
            &mut fixture.member,
            CommandCall::TaskPromote {
                message: root,
                assignee: Some(bot),
                tags: Vec::new(),
                needs: Vec::new(),
            },
        )
        .await
        .is_err()
    );
    assert!(
        try_command(
            &mut fixture.member,
            CommandCall::TaskUpdate {
                task,
                clear_assignee: None,
                assignee: Some(bot),
                tags: None,
                needs: None,
            },
        )
        .await
        .is_err()
    );
    assert_eq!(group_history(&mut fixture).await, before);
    let listed = command(
        &mut fixture.member,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: None,
        },
    )
    .await;
    let tasks = listed.as_array().unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["task"], json!(task));
    assert!(tasks[0]["assignee"].is_null());
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn task_promotion_appends_one_addressed_assignment_reply() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let bot = fixture.bots[0];
    let sent = group_send(
        &mut fixture.member,
        group_message(fixture.group, "promote me"),
    )
    .await;
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    command(
        &mut fixture.member,
        CommandCall::TaskPromote {
            message: root,
            assignee: Some(bot),
            tags: vec!["urgent".to_owned()],
            needs: Vec::new(),
        },
    )
    .await;
    let history = group_history(&mut fixture).await;
    let promoted = history
        .iter()
        .find(|message| message["id"] == root.to_string())
        .unwrap();
    assert_eq!(promoted["text"], "promote me");
    assert!(promoted["reply_to"].is_null());
    let replies = history
        .iter()
        .filter(|message| message["reply_to"] == root.to_string())
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["text"], "Assigned to the Bot.");
    assert_eq!(replies[0]["mentions"], json!([bot]));
    assert_eq!(replies[0]["all_bots"], false);
    let listed = command(
        &mut fixture.member,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: None,
        },
    )
    .await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["assignee"], json!(bot));
    assert_eq!(listed[0]["tags"], json!(["urgent"]));
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_task_promotions_create_one_task() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let sent = group_send(
        &mut fixture.member,
        group_message(fixture.group, "one root"),
    )
    .await;
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    let (owner, member) = (&mut fixture.owner, &mut fixture.member);
    let (left, right) = tokio::join!(
        try_command(
            owner,
            CommandCall::TaskPromote {
                message: root,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
            },
        ),
        try_command(
            member,
            CommandCall::TaskPromote {
                message: root,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
            },
        ),
    );
    let left = left.unwrap();
    let right = right.unwrap();
    assert_eq!(left["task"], right["task"]);
    let listed = command(
        &mut fixture.owner,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: None,
        },
    )
    .await;
    let tasks = listed.as_array().unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["root_message"], root.to_string());
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_reassignment_updates_the_projection_once() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let bot = fixture.bots[0];
    let created = command(
        &mut fixture.owner,
        CommandCall::TaskCreate {
            group: fixture.group,
            text: "reassign this Task".to_owned(),
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
        },
    )
    .await;
    let task: Id = serde_json::from_value(created["task"].clone()).unwrap();

    command(
        &mut fixture.owner,
        CommandCall::TaskUpdate {
            task,
            clear_assignee: None,
            assignee: Some(bot),
            tags: None,
            needs: None,
        },
    )
    .await;
    let listed = command(
        &mut fixture.owner,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: None,
        },
    )
    .await;
    let projected = listed.as_array().unwrap()[0].clone();
    assert_eq!(projected["assignee"], json!(bot));

    command(
        &mut fixture.owner,
        CommandCall::TaskUpdate {
            task,
            clear_assignee: None,
            assignee: None,
            tags: Some(vec!["urgent".to_owned()]),
            needs: None,
        },
    )
    .await;
    let listed = command(
        &mut fixture.owner,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: None,
        },
    )
    .await;
    let projected = listed.as_array().unwrap()[0].clone();
    assert_eq!(projected["assignee"], json!(bot));
    assert_eq!(projected["tags"], json!(["urgent"]));

    command(
        &mut fixture.owner,
        CommandCall::TaskUpdate {
            task,
            clear_assignee: Some(true),
            assignee: None,
            tags: None,
            needs: None,
        },
    )
    .await;
    let listed = command(
        &mut fixture.owner,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: None,
        },
    )
    .await;
    let projected = listed.as_array().unwrap()[0].clone();
    assert_eq!(projected["assignee"], serde_json::Value::Null);
    let assignments = group_history(&mut fixture)
        .await
        .iter()
        .filter(|message| message["text"] == "Assigned to the Bot.")
        .count();
    assert_eq!(assignments, 1);
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_reader_lists_and_shows_its_attached_board() {
    let (mut fixture, mut outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let created = command(
        &mut fixture.owner,
        CommandCall::BoardCreate {
            name: "Launch".to_owned(),
            claimants: fixture.bots.clone(),
            tags: vec!["ops".to_owned()],
        },
    )
    .await;
    let board: Id = serde_json::from_value(created["board"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::GroupBoardSet {
            group: fixture.group,
            board: Some(board),
        },
    )
    .await;

    let listed = command(&mut fixture.member, CommandCall::BoardList).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    let shown = command(&mut fixture.member, CommandCall::BoardShow { board }).await;
    assert_eq!(shown["name"], json!("Launch"));
    let outsider_list = try_command(&mut outsider, CommandCall::BoardList)
        .await
        .expect("a list is an empty answer, not a refusal");
    assert!(
        outsider_list.as_array().unwrap().is_empty(),
        "a User outside the attached Group cannot list its Board"
    );
    assert!(
        try_command(&mut outsider, CommandCall::BoardShow { board })
            .await
            .is_err(),
        "a User outside the attached Group cannot show its Board"
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_one_board_does_not_detach_a_concurrent_attach() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let created = command(
        &mut fixture.owner,
        CommandCall::BoardCreate {
            name: "First".to_owned(),
            claimants: Vec::new(),
            tags: Vec::new(),
        },
    )
    .await;
    let first: Id = serde_json::from_value(created["board"].clone()).unwrap();
    let created = command(
        &mut fixture.owner,
        CommandCall::BoardCreate {
            name: "Second".to_owned(),
            claimants: Vec::new(),
            tags: Vec::new(),
        },
    )
    .await;
    let second: Id = serde_json::from_value(created["board"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::GroupBoardSet {
            group: fixture.group,
            board: Some(first),
        },
    )
    .await;
    command(
        &mut fixture.owner,
        CommandCall::GroupGrantSet {
            group: fixture.group,
            principal: neha::record::GroupPrincipal::User {
                id: fixture.member_id,
            },
            role: neha::record::GroupRole::Manage,
        },
    )
    .await;

    let (deleted, attached) = tokio::join!(
        command(
            &mut fixture.owner,
            CommandCall::BoardDelete { board: first },
        ),
        command(
            &mut fixture.member,
            CommandCall::GroupBoardSet {
                group: fixture.group,
                board: Some(second),
            },
        ),
    );
    assert_eq!(deleted["board"], json!(first));
    assert_eq!(attached["group"], json!(fixture.group));
    let shown = command(
        &mut fixture.owner,
        CommandCall::GroupShow {
            group: fixture.group,
        },
    )
    .await;
    assert_eq!(
        shown["board_id"],
        json!(second),
        "the deletion must not clear the concurrent attach"
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_board_claims_tasks_and_unlocks_dependencies() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Hold("first done".to_owned()),
            GroupReply::Text("second done".to_owned()),
            GroupReply::Hold("third done".to_owned()),
        ],
    )
    .await;
    let bot = fixture.bots[0];
    let board = command(
        &mut fixture.owner,
        CommandCall::BoardCreate {
            name: "Launch".to_owned(),
            claimants: vec![bot],
            tags: Vec::new(),
        },
    )
    .await;
    let board: Id = serde_json::from_value(board["board"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::GroupBoardSet {
            group: fixture.group,
            board: Some(board),
        },
    )
    .await;
    let first = command(
        &mut fixture.owner,
        CommandCall::TaskCreate {
            group: fixture.group,
            text: "first task".to_owned(),
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
        },
    )
    .await;
    let first_task: Id = serde_json::from_value(first["task"].clone()).unwrap();
    let first_run = {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let found = {
                let state = fixture.running.test_fields().state.lock().unwrap();
                state
                    .runs
                    .values()
                    .find(|run| {
                        run.bot == bot
                            && run.chat == fixture.group
                            && run.origin == neha::record::RunOrigin::BoardTask
                            && run.status != neha::record::RunStatus::Queued
                    })
                    .map(|run| run.id)
            };
            if let Some(run) = found {
                break run;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "Task Run never started"
            );
            tokio::task::yield_now().await;
        }
    };

    let second = command(
        &mut fixture.owner,
        CommandCall::TaskCreate {
            group: fixture.group,
            text: "second task".to_owned(),
            assignee: None,
            tags: Vec::new(),
            needs: vec![first_task],
        },
    )
    .await;
    let second_task: Id = serde_json::from_value(second["task"].clone()).unwrap();
    let listed = command(
        &mut fixture.owner,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: None,
        },
    )
    .await;
    let waiting = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["task"] == json!(second_task))
        .unwrap();
    assert_eq!(waiting["state"], "waiting");
    assert!(waiting["active_run"].is_null());

    fixture.provider.release(0);
    group_run(&mut fixture.owner, first_run, "succeeded").await;
    let second_run = {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let found = {
                let state = fixture.running.test_fields().state.lock().unwrap();
                state
                    .runs
                    .values()
                    .find(|run| {
                        run.bot == bot
                            && run.chat == fixture.group
                            && run.id != first_run
                            && run.status != neha::record::RunStatus::Queued
                    })
                    .map(|run| run.id)
            };
            if let Some(run) = found {
                break run;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the second Task never ran"
            );
            tokio::task::yield_now().await;
        }
    };
    group_run(&mut fixture.owner, second_run, "succeeded").await;
    let listed = command(
        &mut fixture.owner,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: Some(board),
        },
    )
    .await;
    let second = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["task"] == json!(second_task))
        .unwrap();
    assert_eq!(second["state"], "completed");
    let third = command(
        &mut fixture.owner,
        CommandCall::TaskCreate {
            group: fixture.group,
            text: "third task".to_owned(),
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
        },
    )
    .await;
    let third_task: Id = serde_json::from_value(third["task"].clone()).unwrap();
    let third_run = {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let found = {
                let state = fixture.running.test_fields().state.lock().unwrap();
                state
                    .runs
                    .values()
                    .find(|run| {
                        run.bot == bot
                            && run.chat == fixture.group
                            && run.id != first_run
                            && run.id != second_run
                            && run.status != neha::record::RunStatus::Queued
                    })
                    .map(|run| run.id)
            };
            if let Some(run) = found {
                break run;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the third Task never ran"
            );
            tokio::task::yield_now().await;
        }
    };
    command(
        &mut fixture.owner,
        CommandCall::TaskCancel { task: third_task },
    )
    .await;
    {
        let state = fixture.running.test_fields().state.lock().unwrap();
        assert_eq!(
            state.tasks[&third_task].state,
            neha::record::TaskState::Canceled
        );
        assert_eq!(
            state.runs[&third_run].status,
            neha::record::RunStatus::Cancelled
        );
    }
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_reply_follows_its_only_bot_and_falls_silent_with_two() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout", "Helper"],
        vec![
            GroupReply::Text("scout root".to_owned()),
            GroupReply::Text("scout natural".to_owned()),
            GroupReply::Text("helper in thread".to_owned()),
        ],
    )
    .await;
    let scout = fixture.bots[0];
    let helper = fixture.bots[1];
    let mut root = group_message(fixture.group, "@Scout root");
    root.mentions.push(scout);
    let sent = group_send(&mut fixture.owner, root).await;
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    let run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "succeeded").await;

    // One Bot has spoken in this Thread, so an unaddressed Reply continues it.
    let mut natural = group_message(fixture.group, "carry on");
    natural.reply_to = Some(root);
    let natural = group_send(&mut fixture.owner, natural).await;
    assert_eq!(queued_bots(&natural), vec![scout]);
    let natural_run: Id = serde_json::from_value(natural["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, natural_run, "succeeded").await;

    // A second Bot joins the Thread; an unaddressed Reply is now silent.
    let mut second = group_message(fixture.group, "@Helper join");
    second.reply_to = Some(root);
    second.mentions.push(helper);
    let second = group_send(&mut fixture.owner, second).await;
    let second_run: Id = serde_json::from_value(second["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, second_run, "succeeded").await;
    let mut silent = group_message(fixture.group, "no one in particular");
    silent.reply_to = Some(root);
    let silent = group_send(&mut fixture.owner, silent).await;
    assert!(queued_bots(&silent).is_empty());

    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn downgrading_a_user_stops_that_users_runs_and_keeps_read_access() {
    let (mut fixture, _outsider) =
        group_fixture(&["Scout"], vec![GroupReply::Hold("held".to_owned())]).await;
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let sent = group_send(&mut fixture.member, message).await;
    let run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::GroupGrantSet {
            group: fixture.group,
            principal: neha::record::GroupPrincipal::User {
                id: fixture.member_id,
            },
            role: neha::record::GroupRole::Read,
        },
    )
    .await;
    group_run(&mut fixture.member, run, "cancelled").await;
    assert!(
        command(
            &mut fixture.member,
            CommandCall::ConversationRead {
                conversation: fixture.group,
                from: None,
                thread: None,
            },
        )
        .await
        .as_array()
        .is_some_and(|messages| !messages.is_empty())
    );
    assert_eq!(
        try_command(
            &mut fixture.member,
            CommandCall::MessageSend(group_message(fixture.group, "read only")),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn group_addresses_resolve_unique_names_all_replies_and_users() {
    let (mut fixture, mut _outsider) = group_fixture(
        &["Scout", "Helper", "Eve"],
        vec![GroupReply::Text("answered".to_owned())],
    )
    .await;
    let [scout, helper, eve] = fixture.bots.as_slice() else {
        unreachable!()
    };

    // A handwritten ambiguous name stays text. An explicit id still addresses it.
    let ambiguous = group_send(
        &mut fixture.owner,
        group_message(fixture.group, "@Eve is ambiguous"),
    )
    .await;
    assert_eq!(queued_bots(&ambiguous), Vec::<Id>::new());
    assert_eq!(ambiguous["status"], "sent");
    let mut explicit = group_message(fixture.group, "@Eve but the picker chose Scout");
    explicit.mentions.push(*eve);
    let explicit = group_send(&mut fixture.owner, explicit).await;
    assert_eq!(queued_bots(&explicit), vec![*eve]);
    group_run(
        &mut fixture.owner,
        serde_json::from_value(explicit["runs"][0]["run"].clone()).unwrap(),
        "succeeded",
    )
    .await;

    let unique = group_send(
        &mut fixture.owner,
        group_message(fixture.group, "@Helper please answer"),
    )
    .await;
    assert_eq!(queued_bots(&unique), vec![*helper]);
    let helper_run: Id = serde_json::from_value(unique["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, helper_run, "succeeded").await;

    let all = group_send(
        &mut fixture.owner,
        group_message(fixture.group, "@all please answer"),
    )
    .await;
    assert_eq!(queued_bots(&all), fixture.bots);
    assert_eq!(all["status"], "queued");

    // A Reply to a User's Message addresses no Bot. A Reply to a Bot does.
    let user_message = all["message"].as_str().unwrap().parse().unwrap();
    let mut reply = group_message(fixture.group, "replying to a User");
    reply.reply_to = Some(user_message);
    let reply = group_send(&mut fixture.owner, reply).await;
    assert!(queued_bots(&reply).is_empty());

    let scout_message = group_send(
        &mut fixture.owner,
        group_message(fixture.group, "@Scout first"),
    )
    .await;
    let scout_run: Id = serde_json::from_value(scout_message["runs"][0]["run"].clone()).unwrap();
    let scout_done = group_run(&mut fixture.owner, scout_run, "succeeded").await;
    let bot_reply: Id = serde_json::from_value(scout_done["reply"].clone()).unwrap();
    let mut reply = group_message(fixture.group, "replying to the Bot");
    reply.reply_to = Some(bot_reply);
    let reply = group_send(&mut fixture.owner, reply).await;
    assert_eq!(queued_bots(&reply), vec![*scout]);

    // An explicit User address wins over that same Reply and starts no Run.
    let mut user_reply = group_message(fixture.group, "@Eve look at this");
    user_reply.reply_to = Some(bot_reply);
    user_reply.mentions.push(fixture.member_id);
    let user_reply = group_send(&mut fixture.owner, user_reply).await;
    assert!(queued_bots(&user_reply).is_empty());
    let messages = group_history(&mut fixture).await;
    let addressed = messages
        .iter()
        .find(|message| message["id"] == user_reply["message"])
        .unwrap();
    assert_eq!(addressed["mentions"], json!([fixture.member_id]));

    // A member named `all` never captures the structured address: `@all` still
    // names every Bot, including that member.
    let created = command(
        &mut fixture.owner,
        CommandCall::BotCreate(BotCreate {
            name: "all".to_owned(),
            computer: Some(neha::surface::BotComputer::Id(fixture.computer)),
            thinking: None,
            model: None,
            picture: None,
        }),
    )
    .await;
    let all_bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::BotSharing(BotSharing {
            bot: all_bot,
            access: BotAccess::Everyone,
        }),
    )
    .await;
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberAdd {
            group: fixture.group,
            member: GroupMemberRef::Bot { id: all_bot },
        },
    )
    .await;
    let alias = group_send(
        &mut fixture.owner,
        group_message(fixture.group, "@all now names every Bot"),
    )
    .await;
    let mut every_bot = fixture.bots.clone();
    every_bot.push(all_bot);
    every_bot.sort_unstable();
    assert_eq!(queued_bots(&alias), every_bot);
    let mut picker = group_message(fixture.group, "every Bot from the picker");
    picker.all_bots = true;
    let picker = group_send(&mut fixture.owner, picker).await;
    assert_eq!(queued_bots(&picker), every_bot);

    _outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_message_queues_multiple_runs_and_its_retry_keeps_the_snapshot() {
    let (mut fixture, mut _outsider) = group_fixture(
        &["Scout", "Helper"],
        vec![GroupReply::Text("done".to_owned())],
    )
    .await;
    let command_id = Id::new();
    let mut message = group_message(fixture.group, "@all do the work");
    message.all_bots = true;
    let first = try_command_with_id(
        &mut fixture.owner,
        command_id,
        CommandCall::MessageSend(message.clone()),
    )
    .await
    .unwrap();
    assert_eq!(first["status"], "queued");
    assert_eq!(queued_bots(&first), fixture.bots);
    assert_eq!(first["runs"].as_array().unwrap().len(), 2);
    assert!(
        first["runs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|run| run["position"] == 1)
    );

    for queued in first["runs"].as_array().unwrap() {
        let run: Id = serde_json::from_value(queued["run"].clone()).unwrap();
        group_run(&mut fixture.owner, run, "succeeded").await;
    }
    let retry = try_command_with_id(
        &mut fixture.owner,
        command_id,
        CommandCall::MessageSend(message),
    )
    .await
    .unwrap();
    assert_eq!(
        retry, first,
        "completion never rewrites the enqueue snapshot"
    );
    assert_eq!(
        group_history(&mut fixture).await.len(),
        3,
        "one Message and two Bot replies"
    );
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap();
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| event.kind == EventKind::RunQueued
                && first["runs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|queued| event.data["run"] == queued["run"]))
            .count(),
        2
    );
    assert!(events.events.iter().all(|event| {
        event.kind != EventKind::RunQueued || event.data["settles_command"] == false
    }));

    _outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_approval_is_visible_to_group_writers_and_they_may_answer() {
    let (mut fixture, mut outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Tool(json!({"command": "printf private-token"})),
            GroupReply::Text("done".to_owned()),
        ],
    )
    .await;
    let mut message = group_message(fixture.group, "@Scout run it");
    message.mentions.push(fixture.bots[0]);
    let sent = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    let approval = group_approval(&mut fixture.owner, fixture.group, run).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    assert_eq!(approval["acting"], fixture.owner_id.to_string());
    assert_eq!(approval["arguments"]["command"], "printf private-token");
    assert!(approval["summary"].is_string());

    let audience = command(
        &mut fixture.member,
        CommandCall::ApprovalList {
            chat: Some(fixture.group),
        },
    )
    .await;
    let audience = audience.as_array().unwrap();
    assert_eq!(audience.len(), 1);
    assert_eq!(audience[0]["conversation"], fixture.group.to_string());
    assert_eq!(audience[0]["waiting_on"], fixture.owner_id.to_string());
    assert_eq!(audience[0]["can_answer"], true);
    assert_eq!(audience[0]["arguments"]["command"], "printf private-token");
    assert!(audience[0]["summary"].is_string());
    assert_eq!(
        try_command(
            &mut fixture.member,
            CommandCall::ApprovalDecide {
                approval: approval_id,
                allow: true,
                lasting: true,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::InvalidArgument
    );
    command(
        &mut fixture.member,
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: true,
            lasting: false,
        },
    )
    .await;
    let stopped = command(&mut fixture.owner, CommandCall::RunStop { run }).await;
    assert_eq!(stopped["status"], "cancelled");
    for socket in [&mut fixture.member, &mut outsider] {
        assert_eq!(
            try_command(socket, CommandCall::RunShow { run })
                .await
                .unwrap_err()
                .0,
            ErrorCode::NotFound,
            "Group membership grants no Run diagnostics"
        );
    }
    assert_eq!(
        try_command(
            &mut outsider,
            CommandCall::ApprovalList {
                chat: Some(fixture.group),
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    assert!(
        command(
            &mut fixture.owner,
            CommandCall::RuleList {
                bot: Some(fixture.bots[0])
            }
        )
        .await
        .as_array()
        .unwrap()
        .is_empty()
    );

    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_group_members_ends_runs_but_revoking_global_access_does_not() {
    let (mut fixture, mut _outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Hold("first".to_owned()),
            GroupReply::Hold("second".to_owned()),
            GroupReply::Hold("third".to_owned()),
        ],
    )
    .await;
    let mut addressed = group_message(fixture.group, "work");
    addressed.mentions.push(fixture.bots[0]);

    // Removing a User cancels that User's queued work, not the owner's active Run.
    let owner_sent = group_send(&mut fixture.owner, addressed.clone()).await;
    let owner_run: Id = serde_json::from_value(owner_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, owner_run, "running").await;
    let member_sent = group_send(&mut fixture.member, addressed.clone()).await;
    let member_run: Id = serde_json::from_value(member_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.member, member_run, "queued").await;
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberRemove {
            group: fixture.group,
            member: GroupMemberRef::User {
                id: fixture.member_id,
            },
        },
    )
    .await;
    assert_eq!(
        group_run(&mut fixture.member, member_run, "cancelled").await["status"],
        "cancelled"
    );
    assert_eq!(
        try_command(
            &mut fixture.member,
            CommandCall::ConversationRead {
                conversation: fixture.group,
                from: None,
                thread: None,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound,
        "a removed member loses the Group record at once"
    );
    assert_eq!(
        group_run(&mut fixture.owner, owner_run, "running").await["status"],
        "running"
    );
    fixture.provider.release(0);
    group_run(&mut fixture.owner, owner_run, "succeeded").await;

    // Explicitly removing a Bot ends every User's Run for that Bot.
    let owner_sent = group_send(&mut fixture.owner, addressed.clone()).await;
    let owner_run: Id = serde_json::from_value(owner_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, owner_run, "running").await;
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberRemove {
            group: fixture.group,
            member: GroupMemberRef::Bot {
                id: fixture.bots[0],
            },
        },
    )
    .await;
    assert_eq!(
        group_run(&mut fixture.owner, owner_run, "cancelled").await["status"],
        "cancelled"
    );
    fixture.provider.release(1);
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberAdd {
            group: fixture.group,
            member: GroupMemberRef::Bot {
                id: fixture.bots[0],
            },
        },
    )
    .await;
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberAdd {
            group: fixture.group,
            member: GroupMemberRef::User {
                id: fixture.member_id,
            },
        },
    )
    .await;

    // Losing global Bot Access leaves the Group Grant, the Bot membership,
    // the Run, and the complete Message history unchanged.
    let member_sent = group_send(&mut fixture.member, addressed).await;
    let member_run: Id = serde_json::from_value(member_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.member, member_run, "running").await;
    let history = group_history(&mut fixture).await;
    command(
        &mut fixture.owner,
        CommandCall::BotSharing(BotSharing {
            bot: fixture.bots[0],
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;
    assert_eq!(
        group_run(&mut fixture.member, member_run, "running").await["status"],
        "running"
    );
    let shown = command(
        &mut fixture.member,
        CommandCall::GroupShow {
            group: fixture.group,
        },
    )
    .await;
    assert!(
        shown["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|member| { member["member"] == json!({"kind": "user", "id": fixture.member_id}) })
    );
    assert!(
        shown["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|member| { member["member"] == json!({"kind": "bot", "id": fixture.bots[0]}) })
    );
    assert_eq!(group_history(&mut fixture).await, history);
    fixture.provider.release(2);
    group_run(&mut fixture.member, member_run, "succeeded").await;

    _outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_members_access_ends_the_run_that_holds_their_steer() {
    let (mut fixture, mut _outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Hold("the held answer".to_owned()),
            GroupReply::Text("the next answer".to_owned()),
        ],
    )
    .await;
    let mut addressed = group_message(fixture.group, "work");
    addressed.mentions.push(fixture.bots[0]);
    let sent = group_send(&mut fixture.member, addressed.clone()).await;
    let run: Id = serde_json::from_value(sent["run"].clone()).unwrap();
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    group_run(&mut fixture.member, run, "running").await;
    // Running alone records the start; the held request proves the answer is
    // in flight when the steer and the removal land.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while fixture.provider.requests() < 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the member's Run asks the Provider");

    // The member's Message joins their own working Run.
    let mut steer = addressed.clone();
    steer.reply_to = Some(root);
    let steered = group_send(&mut fixture.member, steer).await;
    assert_eq!(steered["status"], "steered", "{steered}");
    assert_eq!(steered["run"], json!(run));

    // Removing the member ends the Run. The steer stays bound to it and is
    // never read: the late Provider answer records no reply.
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberRemove {
            group: fixture.group,
            member: GroupMemberRef::User {
                id: fixture.member_id,
            },
        },
    )
    .await;
    assert_eq!(
        group_run(&mut fixture.member, run, "cancelled").await["status"],
        "cancelled"
    );

    // A Run queued behind the cancelled one answers only after the pump has
    // read and discarded the late Provider answer. Its success is the positive
    // barrier: no sleep and no guess about the pump's progress.
    let barrier_sent = group_send(&mut fixture.owner, addressed).await;
    let barrier: Id = serde_json::from_value(barrier_sent["run"].clone()).unwrap();
    fixture.provider.release(0);
    assert_eq!(
        group_run(&mut fixture.owner, barrier, "succeeded").await["status"],
        "succeeded"
    );
    assert_eq!(fixture.provider.requests(), 2);

    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        events
            .iter()
            .any(|event| event.kind == EventKind::RunSteered && event.data["run"] == json!(run)),
        "the steer is recorded against the Run"
    );
    let finishes = events
        .iter()
        .filter(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(run))
        .collect::<Vec<_>>();
    assert_eq!(finishes.len(), 1, "the revoked Run ends once");
    assert_eq!(finishes[0].data["status"], "cancelled");
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::RunReply && event.data["run"] == json!(run)),
        "the late answer records no reply"
    );

    _outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_owner_outside_the_group_can_remove_but_not_add_its_bot() {
    let (mut fixture, mut outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let bot = fixture.bots[0];
    let created = command(
        &mut fixture.member,
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            name: "Second".to_owned(),
            users: vec![fixture.owner_id],
            bots: vec![bot],
            public: false,
        }),
    )
    .await;
    let group: Id = serde_json::from_value(created["group"].clone()).unwrap();
    command(
        &mut fixture.member,
        CommandCall::GroupMemberRemove {
            group,
            member: GroupMemberRef::User {
                id: fixture.owner_id,
            },
        },
    )
    .await;
    assert_eq!(
        try_command(
            &mut fixture.owner,
            CommandCall::GroupMemberAdd {
                group,
                member: GroupMemberRef::Bot { id: bot },
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound,
        "a Bot owner outside the Group cannot add itself"
    );
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberRemove {
            group,
            member: GroupMemberRef::Bot { id: bot },
        },
    )
    .await;

    command(
        &mut fixture.owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;
    let refused = try_command(
        &mut fixture.member,
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            name: "Refused".to_owned(),
            users: vec![fixture.owner_id],
            bots: vec![bot],
            public: false,
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, ErrorCode::InvalidArgument);
    assert!(
        refused.1.contains("Eve cannot use Scout yet"),
        "{refused:?}"
    );

    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_send_snapshot_survives_interruption_and_restart() {
    let (mut fixture, mut outsider) =
        group_fixture(&["Scout"], vec![GroupReply::Hold("unfinished".to_owned())]).await;
    let command_id = Id::new();
    let mut message = group_message(fixture.group, "work");
    message.mentions.push(fixture.bots[0]);
    let first = try_command_with_id(
        &mut fixture.owner,
        command_id,
        CommandCall::MessageSend(message),
    )
    .await
    .unwrap();
    let run: Id = serde_json::from_value(first["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "running").await;
    let root = fixture.running.server_home();
    outsider.close(None).await.unwrap();
    fixture.owner.close(None).await.unwrap();
    fixture.member.close(None).await.unwrap();
    fixture.device.close(None).await.unwrap();
    fixture.running.shutdown().await;

    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let recorded = restarted
        .test_fields()
        .store
        .command(command_id)
        .await
        .unwrap()
        .expect("the send command is recorded");
    let held = recorded.result.expect("the send result is stored");
    assert_eq!(held["message"], first["message"]);
    assert_eq!(held["sender"], first["sender"]);
    assert_eq!(held["targets"][0]["run"], first["run"]);
    restarted.shutdown().await;
    fixture.provider.task.abort();
}

// ---- Group completion (M7-B2) ----

async fn group_search(socket: &mut Socket, query: &str, file: bool) -> Value {
    command(
        socket,
        CommandCall::Search(neha::surface::Search {
            query: query.to_owned(),
            chat: None,
            bot: None,
            file,
            since: None,
            until: None,
            older: false,
        }),
    )
    .await
}

fn search_kind<'a>(answer: &'a Value, kind: &str) -> Option<&'a Value> {
    answer["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["kind"] == kind)
}

async fn group_upload(
    fixture: &GroupFixture,
    token: &str,
    name: &str,
    bytes: &[u8],
) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!(
            "{}/api/chats/{}/files",
            fixture.running.url(),
            fixture.group
        ))
        .query(&[("name", name), ("media_type", "text/plain")])
        .bearer_auth(token)
        .body(bytes.to_vec())
        .send()
        .await
        .unwrap()
}

async fn bot_handoff(fixture: &GroupFixture, token: &str, to: Id, text: &str) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{}/api/bot/messages", fixture.running.url()))
        .bearer_auth(token)
        .json(&json!({"chat": fixture.group, "to": to, "text": text}))
        .send()
        .await
        .unwrap()
}

fn run_token(fixture: &GroupFixture, bot: Id) -> Option<String> {
    let state = fixture.running.test_fields().state.lock().unwrap();
    state
        .bot_tokens
        .iter()
        .find(|(_, token)| token.bot == bot && token.chat == fixture.group)
        .map(|(token, _)| token.clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_threads_subscription_answers_unaddressed_roots_and_empty_replies_are_silent() {
    let (mut fixture, mut _outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Text(String::new()),
            GroupReply::Text("audible".to_owned()),
        ],
    )
    .await;

    // The default mentions subscription leaves an unaddressed Message alone.
    let ignored = group_send(&mut fixture.owner, group_message(fixture.group, "ignored")).await;
    assert!(queued_bots(&ignored).is_empty());
    command(
        &mut fixture.owner,
        CommandCall::GroupBotSubscribe {
            group: fixture.group,
            bot: fixture.bots[0],
            subscription: neha::record::GroupBotSubscription::NewThreads,
        },
    )
    .await;

    let quiet = group_send(&mut fixture.owner, group_message(fixture.group, "quiet")).await;
    assert_eq!(queued_bots(&quiet), fixture.bots);
    let run: Id = serde_json::from_value(quiet["runs"][0]["run"].clone()).unwrap();
    let finished = group_run(&mut fixture.owner, run, "succeeded").await;
    assert!(finished["reply"].is_null(), "{finished}");
    assert_eq!(
        group_history(&mut fixture).await.len(),
        2,
        "no empty Bot Message"
    );
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap();
    assert!(
        events.events.iter().all(|event| {
            event.kind != EventKind::MessageAdded || event.data["run"] != run.to_string()
        }),
        "a silent success records no Message"
    );
    assert!(events.events.iter().any(|event| {
        event.kind == EventKind::RunFinished
            && event.data["run"] == run.to_string()
            && event.data["reply"].is_null()
    }));

    // An address still gets an ordinary audible reply in the same mode.
    let mut addressed = group_message(fixture.group, "speak");
    addressed.mentions.push(fixture.bots[0]);
    let audible = group_send(&mut fixture.owner, addressed).await;
    let run: Id = serde_json::from_value(audible["runs"][0]["run"].clone()).unwrap();
    let finished = group_run(&mut fixture.owner, run, "succeeded").await;
    assert!(finished["reply"].is_string(), "{finished}");
    assert_eq!(group_history(&mut fixture).await.len(), 4);

    _outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_file_uploads_sends_lists_and_searches_only_for_members() {
    let (mut fixture, mut outsider) =
        group_fixture(&["Scout"], vec![GroupReply::Text("unused".to_owned())]).await;
    let uploaded = group_upload(
        &fixture,
        &fixture.owner_token,
        "report.txt",
        b"quarterly report",
    )
    .await;
    assert_eq!(uploaded.status(), reqwest::StatusCode::OK, "{uploaded:?}");
    let uploaded: Value = uploaded.json().await.unwrap();
    let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();

    let listed = command(
        &mut fixture.owner,
        CommandCall::FileList {
            chat: fixture.group,
        },
    )
    .await;
    assert_eq!(listed, json!([uploaded]));
    assert_eq!(
        command(
            &mut fixture.member,
            CommandCall::FileList {
                chat: fixture.group
            }
        )
        .await,
        listed
    );
    let mut message = group_message(fixture.group, "report attached");
    message.file = Some(file);
    let sent = group_send(&mut fixture.owner, message).await;
    assert_eq!(sent["status"], "sent");
    let history = group_history(&mut fixture).await;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["file"], file.to_string());

    let found = group_search(&mut fixture.member, "report", true).await;
    let files = search_kind(&found, "file").expect("a member finds the Group File");
    assert_eq!(files["results"][0]["id"], file.to_string());
    assert_eq!(files["results"][0]["title"], "report.txt");
    assert_eq!(files["results"][0]["place"], fixture.group.to_string());
    assert_eq!(files["results"][0]["message"], sent["message"]);
    let found_groups = group_search(&mut fixture.member, "Launch", false).await;
    let groups = search_kind(&found_groups, "group").expect("a member finds the Group by name");
    assert_eq!(groups["results"][0]["id"], fixture.group.to_string());
    assert!(search_kind(&group_search(&mut outsider, "Launch", false).await, "group").is_none());
    assert!(search_kind(&group_search(&mut outsider, "report", true).await, "file").is_none());
    let download = reqwest::Client::new()
        .get(format!("{}/api/files/{file}", fixture.running.url()))
        .bearer_auth(&fixture.member_token)
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), reqwest::StatusCode::OK);
    assert_eq!(
        download.bytes().await.unwrap().as_ref(),
        b"quarterly report"
    );
    assert_eq!(
        try_command(
            &mut outsider,
            CommandCall::FileList {
                chat: fixture.group
            }
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    let (session, status) = password_sign_in(&fixture.running, "Mallory").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    let refused = group_upload(
        &fixture,
        session["token"].as_str().unwrap(),
        "secret.txt",
        b"secret",
    )
    .await;
    assert_eq!(refused.status(), reqwest::StatusCode::NOT_FOUND);

    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn leaving_stops_only_its_user_and_deletion_ends_everyone_and_notifies_members() {
    let (mut fixture, mut outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Hold("first".to_owned()),
            GroupReply::Hold("second".to_owned()),
        ],
    )
    .await;
    let mut addressed = group_message(fixture.group, "work");
    addressed.mentions.push(fixture.bots[0]);

    let owner_sent = group_send(&mut fixture.owner, addressed.clone()).await;
    let owner_run: Id = serde_json::from_value(owner_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, owner_run, "running").await;
    let member_sent = group_send(&mut fixture.member, addressed.clone()).await;
    let member_run: Id = serde_json::from_value(member_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.member, member_run, "queued").await;
    assert_eq!(
        try_command(
            &mut fixture.member,
            CommandCall::GroupDelete {
                group: fixture.group
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden
    );
    command(
        &mut fixture.member,
        CommandCall::GroupLeave {
            group: fixture.group,
        },
    )
    .await;
    assert_eq!(
        group_run(&mut fixture.member, member_run, "cancelled").await["status"],
        "cancelled"
    );
    assert_eq!(
        group_run(&mut fixture.owner, owner_run, "running").await["status"],
        "running"
    );
    assert_eq!(
        try_command(
            &mut fixture.member,
            CommandCall::ConversationRead {
                conversation: fixture.group,
                from: None,
                thread: None,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    assert_eq!(
        try_command(
            &mut fixture.owner,
            CommandCall::GroupLeave {
                group: fixture.group
            }
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden
    );
    fixture.provider.release(0);
    group_run(&mut fixture.owner, owner_run, "succeeded").await;

    // Rejoin so both Users are current members when the Owner deletes the Group.
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberAdd {
            group: fixture.group,
            member: GroupMemberRef::User {
                id: fixture.member_id,
            },
        },
    )
    .await;
    let owner_sent = group_send(&mut fixture.owner, addressed.clone()).await;
    let owner_run: Id = serde_json::from_value(owner_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, owner_run, "running").await;
    let member_sent = group_send(&mut fixture.member, addressed).await;
    let member_run: Id = serde_json::from_value(member_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.member, member_run, "queued").await;
    for socket in [&mut fixture.owner, &mut fixture.member] {
        let found = group_search(socket, "Launch", false).await;
        assert_eq!(
            search_kind(&found, "group").expect("a current member finds the Group")["results"][0]["id"],
            fixture.group.to_string()
        );
    }
    assert!(search_kind(&group_search(&mut outsider, "Launch", false).await, "group").is_none());
    subscribe(&mut fixture.member).await;
    subscribe(&mut outsider).await;
    command(
        &mut fixture.owner,
        CommandCall::GroupDelete {
            group: fixture.group,
        },
    )
    .await;
    assert_eq!(
        group_run(&mut fixture.owner, owner_run, "cancelled").await["status"],
        "cancelled"
    );
    let deleted = wait_event(&mut fixture.member, EventKind::GroupDeleted).await;
    assert_eq!(deleted["group"], fixture.group.to_string());
    assert_eq!(
        group_run(&mut fixture.member, member_run, "cancelled").await["status"],
        "cancelled"
    );
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(200),
            wait_event(&mut outsider, EventKind::GroupDeleted),
        )
        .await
        .is_err()
    );
    for socket in [&mut fixture.owner, &mut fixture.member, &mut outsider] {
        assert_eq!(
            try_command(
                socket,
                CommandCall::ConversationRead {
                    conversation: fixture.group,
                    from: None,
                    thread: None,
                },
            )
            .await
            .unwrap_err()
            .0,
            ErrorCode::NotFound
        );
        assert!(search_kind(&group_search(socket, "Launch", false).await, "group").is_none());
    }
    assert!(
        command(&mut fixture.owner, CommandCall::GroupList)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    let before = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    assert_eq!(
        group_upload(&fixture, &fixture.owner_token, "late.txt", b"late")
            .await
            .status(),
        reqwest::StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .running
            .test_fields()
            .store
            .last_seq()
            .await
            .unwrap(),
        before
    );

    outsider.close(None).await.unwrap();
    fixture.close().await;
}

// ---- Bot handoff (M7-C) ----

fn group_bot_token(fixture: &GroupFixture, bot: Id, run: Id) -> String {
    let mut state = fixture.running.test_fields().state.lock().unwrap();
    state.issue_bot_token(neha_space::state::BotToken {
        bot,
        chat: fixture.group,
        run,
        acting: fixture.owner_id,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
    })
}

async fn group_handoff(
    fixture: &GroupFixture,
    token: &str,
    to: Id,
    text: &str,
    command: Id,
) -> (reqwest::StatusCode, Value) {
    let response = reqwest::Client::new()
        .post(format!("{}/api/bot/messages", fixture.running.url()))
        .bearer_auth(token)
        .json(&json!({
            "chat": fixture.group,
            "to": to,
            "text": text,
            "command": command,
        }))
        .send()
        .await
        .unwrap();
    let status = response.status();
    (status, response.json().await.unwrap())
}

async fn group_wait_requests(fixture: &GroupFixture, count: usize) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while fixture.provider.requests() < count {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the Provider never received {count} requests"));
}

async fn group_queued_count(fixture: &GroupFixture) -> usize {
    fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events
        .iter()
        .filter(|event| event.kind == EventKind::RunQueued)
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handoff_takes_the_source_gate_after_admitting_the_target() {
    let (mut fixture, mut outsider) = group_fixture(
        &["Source", "Target"],
        vec![
            GroupReply::Hold(String::new()),
            GroupReply::Hold(String::new()),
        ],
    )
    .await;
    let source = fixture.bots[0];
    let target = fixture.bots[1];
    let mut request = group_message(fixture.group, "start the work");
    request.mentions.push(source);
    let sent = group_send(&mut fixture.owner, request).await;
    let source_run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, source_run, "running").await;
    group_wait_requests(&fixture, 1).await;
    let source_token = group_bot_token(&fixture, source, source_run);

    // Hold the source gate: the handoff must wait for it, not skip it.
    let source_gate = fixture.running.test_fields().runs.gate(source).await;
    let url = fixture.running.url();
    let group = fixture.group;
    let command = Id::new();
    let handoff = tokio::spawn(async move {
        let response = reqwest::Client::new()
            .post(format!("{url}/api/bot/messages"))
            .bearer_auth(source_token)
            .json(&json!({
                "chat": group,
                "to": target,
                "text": "continue the work",
                "command": command,
            }))
            .send()
            .await
            .unwrap();
        (response.status(), response.json::<Value>().await.unwrap())
    });
    // The handoff must queue on the source gate; a target-only build never
    // registers a waiter there.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while neha_space::test_support::server::gate_waiters(source) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the handoff waits on the source gate");
    // Admit must precede gate: the target is admitted while the source gate
    // blocks the handoff.
    assert!(
        fixture
            .running
            .test_fields()
            .runs
            .admit_held_for_test(target),
        "the handoff admits the target before it waits on a gate"
    );

    drop(source_gate);
    let (status, body) = tokio::time::timeout(std::time::Duration::from_secs(5), handoff)
        .await
        .expect("the handoff finishes after the source gate is released")
        .unwrap();
    assert_eq!(status, reqwest::StatusCode::OK, "{body}");

    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handoff_after_the_provider_is_removed_is_recorded_and_the_run_fails() {
    let (mut fixture, mut outsider) =
        group_fixture(&["Source", "Target"], vec![GroupReply::Hold(String::new())]).await;
    let source = fixture.bots[0];
    let target = fixture.bots[1];
    let mut request = group_message(fixture.group, "start the work");
    request.mentions.push(source);
    let sent = group_send(&mut fixture.owner, request).await;
    let source_run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, source_run, "running").await;
    group_wait_requests(&fixture, 1).await;
    let source_token = group_bot_token(&fixture, source, source_run);
    let provider = *fixture
        .running
        .test_fields()
        .state
        .lock()
        .unwrap()
        .providers
        .keys()
        .next()
        .expect("the fixture's Provider");
    command(&mut fixture.owner, CommandCall::ProviderRemove { provider }).await;

    // The handoff no longer preflights the target's Model; it is recorded and
    // the target's Run fails with the Bot's explanation.
    let (status, handed_off) = group_handoff(
        &fixture,
        &source_token,
        target,
        "continue the work",
        Id::new(),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{handed_off}");
    let target_run: Id = serde_json::from_value(handed_off["run"].clone()).unwrap();
    let failed = group_run(&mut fixture.owner, target_run, "failed").await;
    assert_eq!(failed["status"], "failed");
    let history = group_history(&mut fixture).await;
    let reply = history.last().unwrap()["text"].as_str().unwrap();
    assert!(
        reply.contains("I could not start my run"),
        "the Bot explains the failed handoff: {reply}"
    );

    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_all_address_fails_only_the_bot_whose_model_is_gone() {
    let (mut fixture, mut outsider) = group_fixture(
        &["Good", "Bad"],
        vec![GroupReply::Text("Good done".to_owned())],
    )
    .await;
    let good = fixture.bots[0];
    let bad = fixture.bots[1];

    // Good names the fixture's Model explicitly; removing Bad's Provider then
    // clears only the default, not Good's choice. Bad points at its own
    // Provider, which goes before the send.
    let good_model = {
        let state = fixture.running.test_fields().state.lock().unwrap();
        let provider = *state
            .providers
            .keys()
            .next()
            .expect("the fixture's Provider");
        state
            .models
            .values()
            .find(|model| model.provider == provider)
            .expect("the fixture's Model")
            .id
    };
    command(
        &mut fixture.owner,
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            bot: good,
            name: None,
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            grant_remove: None,
            model: Some(good_model),
            thinking: None,
            response_mode: None,
            manage_bots: None,
        }),
    )
    .await;
    let (base, provider) = group_provider(vec![GroupReply::Text("unused".to_owned())]).await;
    let added = command(&mut fixture.owner, group_provider_add(base)).await;
    let bad_provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let bad_model: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            bot: bad,
            name: None,
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            grant_remove: None,
            model: Some(bad_model),
            thinking: None,
            response_mode: None,
            manage_bots: None,
        }),
    )
    .await;
    command(
        &mut fixture.owner,
        CommandCall::ProviderRemove {
            provider: bad_provider,
        },
    )
    .await;

    let mut message = group_message(fixture.group, "@all do the work");
    message.all_bots = true;
    let sent = group_send(&mut fixture.owner, message).await;
    let runs = sent["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "{sent}");
    let run_of_bot = |bot: Id| {
        runs.iter()
            .find(|run| run["bot"] == json!(bot))
            .and_then(|run| serde_json::from_value(run["run"].clone()).ok())
            .expect("the addressed Bot got a Run")
    };
    group_run(&mut fixture.owner, run_of_bot(good), "succeeded").await;
    let failed = group_run(&mut fixture.owner, run_of_bot(bad), "failed").await;
    assert_eq!(failed["status"], "failed");
    let history = group_history(&mut fixture).await;
    let texts = history
        .iter()
        .filter_map(|message| message["text"].as_str())
        .collect::<Vec<_>>();
    assert!(texts.contains(&"Good done"), "{texts:?}");
    assert!(
        texts
            .iter()
            .any(|text| text.contains("I could not start my run")),
        "{texts:?}"
    );

    provider.task.abort();
    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_handoff_chain_replays_once_and_each_source_finishes_silently() {
    let (mut fixture, mut outsider) = group_fixture(
        &["Source", "Target", "Last"],
        vec![
            GroupReply::Hold(String::new()),
            GroupReply::Hold(String::new()),
            GroupReply::Hold("target done".to_owned()),
        ],
    )
    .await;
    let source = fixture.bots[0];
    let target = fixture.bots[1];
    let last = fixture.bots[2];
    let mut request = group_message(fixture.group, "start the work");
    request.mentions.push(source);
    let sent = group_send(&mut fixture.owner, request).await;
    let source_run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, source_run, "running").await;
    group_wait_requests(&fixture, 1).await;
    let source_token = group_bot_token(&fixture, source, source_run);
    let command = Id::new();

    // The real Bot endpoint writes an ordinary addressed Message and starts the
    // target for the same acting User without stopping the source Run.
    let (status, handed_off) = group_handoff(
        &fixture,
        &source_token,
        target,
        "continue the work",
        command,
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{handed_off}");
    assert_eq!(handed_off["silent"], true);
    assert_eq!(handed_off["bot"], target.to_string());
    assert_eq!(handed_off["handoff"]["root"], sent["message"]);
    assert_eq!(handed_off["handoff"]["hop"], 1);
    assert_eq!(handed_off["handoff"]["path"], json!([source, target]));
    assert_eq!(handed_off["handoff"]["command"], command.to_string());
    let handoff_message: Id = serde_json::from_value(handed_off["message"].clone()).unwrap();
    let target_run: Id = serde_json::from_value(handed_off["run"].clone()).unwrap();
    let target_view = group_run(&mut fixture.owner, target_run, "running").await;
    group_wait_requests(&fixture, 2).await;
    assert_eq!(target_view["acting"], fixture.owner_id.to_string());
    assert_eq!(target_view["message"], handoff_message.to_string());
    assert_eq!(
        group_run(&mut fixture.owner, source_run, "running").await["status"],
        "running"
    );
    let history = group_history(&mut fixture).await;
    assert_eq!(history.len(), 2);
    let message = history
        .iter()
        .find(|message| message["id"] == handoff_message.to_string())
        .unwrap();
    assert_eq!(message["author"], json!({"kind": "bot", "id": source}));
    assert_eq!(message["run"], source_run.to_string());
    assert_eq!(message["runs"], json!([target_run]));
    assert_eq!(message["mentions"], json!([target]));
    assert_eq!(message["handoff"]["root"], sent["message"]);

    // Replaying the same send returns its snapshot and writes no second Message
    // or Run, even though the target is already working.
    let queued_before = group_queued_count(&fixture).await;
    let (status, replayed) = group_handoff(
        &fixture,
        &source_token,
        target,
        "continue the work",
        command,
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{replayed}");
    assert_eq!(replayed, handed_off);
    assert_eq!(group_history(&mut fixture).await, history);
    let queued_after = group_queued_count(&fixture).await;
    assert_eq!(queued_after, queued_before);

    // The second hop keeps the same root and extends the path. Its replay is
    // accepted too: path validation compares the new source with the penultimate
    // Bot, not with the root's first Bot.
    let target_token = group_bot_token(&fixture, target, target_run);
    let second_command = Id::new();
    let (status, second) = group_handoff(
        &fixture,
        &target_token,
        last,
        "finish the work",
        second_command,
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{second}");
    assert_eq!(second["handoff"]["root"], sent["message"]);
    assert_eq!(second["handoff"]["hop"], 2);
    assert_eq!(second["handoff"]["path"], json!([source, target, last]));
    assert_eq!(second["handoff"]["command"], second_command.to_string());
    let last_run: Id = serde_json::from_value(second["run"].clone()).unwrap();
    let last_view = group_run(&mut fixture.owner, last_run, "running").await;
    group_wait_requests(&fixture, 3).await;
    assert_eq!(last_view["acting"], fixture.owner_id.to_string());
    assert_eq!(last_view["message"], second["message"]);
    assert_eq!(
        group_run(&mut fixture.owner, source_run, "running").await["status"],
        "running"
    );
    assert_eq!(
        group_run(&mut fixture.owner, target_run, "running").await["status"],
        "running"
    );
    let history = group_history(&mut fixture).await;
    assert_eq!(history.len(), 3);
    let queued_before = group_queued_count(&fixture).await;
    let (status, replayed) = group_handoff(
        &fixture,
        &target_token,
        last,
        "finish the work",
        second_command,
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{replayed}");
    assert_eq!(replayed, second);
    assert_eq!(group_history(&mut fixture).await, history);
    assert_eq!(group_queued_count(&fixture).await, queued_before);

    // Each source's empty final reply is a silent success. Its handoff Message
    // remains the only Message it wrote while the next Bot works independently.
    fixture.provider.release(0);
    let source_done = group_run(&mut fixture.owner, source_run, "succeeded").await;
    assert!(source_done["reply"].is_null(), "{source_done}");
    assert_eq!(group_history(&mut fixture).await, history);
    assert!(
        fixture
            .running
            .test_fields()
            .state
            .lock()
            .unwrap()
            .run_may_finish_silently(source_run)
    );
    assert_eq!(
        group_run(&mut fixture.owner, target_run, "running").await["status"],
        "running"
    );
    assert_eq!(
        group_run(&mut fixture.owner, last_run, "running").await["status"],
        "running"
    );
    fixture.provider.release(1);
    let target_done = group_run(&mut fixture.owner, target_run, "succeeded").await;
    assert!(target_done["reply"].is_null(), "{target_done}");
    assert_eq!(group_history(&mut fixture).await, history);
    assert_eq!(
        group_run(&mut fixture.owner, last_run, "running").await["status"],
        "running"
    );
    fixture.provider.release(2);
    group_run(&mut fixture.owner, last_run, "succeeded").await;
    let history = group_history(&mut fixture).await;
    assert_eq!(history.len(), 4);
    assert_eq!(history[3]["text"], "target done");

    outsider.close(None).await.unwrap();
    fixture.close().await;
}

// ---- Bot deletion (M7-D) ----

fn delete_bot_token(fixture: &GroupFixture, bot: Id, chat: Id, run: Id) -> String {
    let mut state = fixture.running.test_fields().state.lock().unwrap();
    state.issue_bot_token(neha_space::state::BotToken {
        bot,
        chat,
        run,
        acting: fixture.owner_id,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
    })
}

async fn delete_upload(
    fixture: &GroupFixture,
    token: &str,
    chat: Id,
    name: &str,
    bytes: &[u8],
) -> Value {
    let response = reqwest::Client::new()
        .post(format!("{}/api/chats/{chat}/files", fixture.running.url()))
        .query(&[("name", name), ("media_type", "text/plain")])
        .bearer_auth(token)
        .body(bytes.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    response.json().await.unwrap()
}

async fn delete_download(running: &Running, token: &str, file: Id) -> reqwest::StatusCode {
    reqwest::Client::new()
        .get(format!("{}/api/files/{file}", running.url()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .status()
}

async fn delete_page_content(running: &Running, token: &str, page: Id) -> reqwest::StatusCode {
    reqwest::Client::new()
        .get(format!("{}/api/pages/{page}/content", running.url()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .status()
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_bot_ends_its_work_but_keeps_group_history_and_files_after_replay() {
    let (mut fixture, mut outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Tool(json!({"command": "pwd"})),
            GroupReply::Hold(String::new()),
        ],
    )
    .await;
    let bot = fixture.bots[0];
    let chats = command(&mut fixture.owner, CommandCall::ChatList).await;
    let private_chat = chats
        .as_array()
        .unwrap()
        .iter()
        .find(|chat| chat["bot"] == json!(bot))
        .expect("the Bot has the Owner's Chat")["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let private_file = delete_upload(
        &fixture,
        &fixture.owner_token,
        private_chat,
        "private.txt",
        b"private bytes",
    )
    .await;
    let private_file: Id = serde_json::from_value(private_file["id"].clone()).unwrap();

    // A Page authored in the private Chat is shared before the Bot is deleted.
    let page_token = delete_bot_token(&fixture, bot, private_chat, Id::new());
    let saved: Value = reqwest::Client::new()
        .post(format!("{}/api/bot/pages", fixture.running.url()))
        .query(&[
            ("command", Id::new().to_string()),
            ("title", "Quarterly".to_owned()),
        ])
        .bearer_auth(&page_token)
        .body("<h1>Quarterly</h1>")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let page: Id = serde_json::from_value(saved["page"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::PageSharing {
            page,
            access: neha::record::PageAccess::People {
                users: vec![fixture.member_id],
            },
        },
    )
    .await;
    assert!(
        command(&mut fixture.member, CommandCall::PageShow { page })
            .await
            .is_object()
    );
    assert_eq!(
        delete_page_content(&fixture.running, &fixture.member_token, page).await,
        reqwest::StatusCode::OK
    );

    // The Group keeps an ordinary Bot Message and a File across deletion.
    let history_token = delete_bot_token(&fixture, bot, fixture.group, Id::new());
    let bot_file: Value = reqwest::Client::new()
        .post(format!("{}/api/bot/files", fixture.running.url()))
        .query(&[("name", "bot.txt"), ("media_type", "text/plain")])
        .bearer_auth(&history_token)
        .body("bot bytes")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let posted: Value = reqwest::Client::new()
        .post(format!("{}/api/bot/messages", fixture.running.url()))
        .bearer_auth(&history_token)
        .json(&json!({"chat": fixture.group, "text": "bot history", "file": bot_file["id"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(posted["message"].is_string(), "{posted}");
    let group_file =
        group_upload(&fixture, &fixture.owner_token, "group.txt", b"group bytes").await;
    assert_eq!(group_file.status(), reqwest::StatusCode::OK);
    let group_file: Value = group_file.json().await.unwrap();
    let group_file: Id = serde_json::from_value(group_file["id"].clone()).unwrap();
    let mut file_message = group_message(fixture.group, "group file");
    file_message.file = Some(group_file);
    assert_eq!(
        group_send(&mut fixture.owner, file_message).await["status"],
        "sent"
    );

    // A third User lets the same Bot hold Waiting, Running, and Queued Runs at
    // once: the waiting Approval keeps no queue place.
    let listed = users(&command(&mut fixture.owner, CommandCall::UserList).await);
    let outsider_id = listed
        .iter()
        .find(|user| user["display_name"] == "Mallory")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberAdd {
            group: fixture.group,
            member: GroupMemberRef::User { id: outsider_id },
        },
    )
    .await;
    let mut addressed = group_message(fixture.group, "work");
    addressed.mentions.push(bot);
    let waiting_sent = group_send(&mut fixture.owner, addressed.clone()).await;
    let waiting_run: Id = serde_json::from_value(waiting_sent["runs"][0]["run"].clone()).unwrap();
    let approval = group_approval(&mut fixture.owner, fixture.group, waiting_run).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let running_sent = group_send(&mut fixture.member, addressed.clone()).await;
    let running_run: Id = serde_json::from_value(running_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.member, running_run, "running").await;
    group_wait_requests(&fixture, 2).await;
    let queued_sent = group_send(&mut outsider, addressed).await;
    let queued_run: Id = serde_json::from_value(queued_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut outsider, queued_run, "queued").await;
    let runs = [waiting_run, running_run, queued_run];
    let history = group_history(&mut fixture).await;
    let files = command(
        &mut fixture.owner,
        CommandCall::FileList {
            chat: fixture.group,
        },
    )
    .await;

    assert_eq!(
        try_command(&mut fixture.member, CommandCall::BotDelete { bot })
            .await
            .unwrap_err()
            .0,
        ErrorCode::NotFound,
        "only the Bot's owner deletes it"
    );
    let deleted = command(&mut fixture.owner, CommandCall::BotDelete { bot }).await;
    assert_eq!(deleted["deleted"], true);
    assert_eq!(deleted["bot"], bot.to_string());
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap();
    for run in runs {
        assert!(events.events.iter().any(|event| {
            event.kind == EventKind::RunFinished
                && event.data["run"] == run.to_string()
                && event.data["status"] == "cancelled"
        }));
    }
    assert!(
        command(
            &mut fixture.owner,
            CommandCall::ApprovalList {
                chat: Some(fixture.group)
            }
        )
        .await
        .as_array()
        .unwrap()
        .is_empty()
    );
    assert_eq!(
        try_command(
            &mut fixture.owner,
            CommandCall::ApprovalDecide {
                approval: approval_id,
                allow: true,
                lasting: false,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );

    let shown = command(
        &mut fixture.owner,
        CommandCall::GroupShow {
            group: fixture.group,
        },
    )
    .await;
    assert_eq!(
        shown["deleted_bots"],
        json!([{"bot": bot, "name": "Scout"}])
    );
    assert!(
        !shown["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|member| { member["member"] == json!({"kind": "bot", "id": bot}) })
    );
    assert_eq!(group_history(&mut fixture).await, history);
    assert_eq!(
        command(
            &mut fixture.member,
            CommandCall::FileList {
                chat: fixture.group
            }
        )
        .await,
        files
    );
    assert_eq!(
        delete_download(&fixture.running, &fixture.member_token, group_file).await,
        reqwest::StatusCode::OK
    );
    // The deleted Bot's Chat is gone; another Bot's Chat is not the deleted
    // Bot's.
    assert!(
        !command(&mut fixture.owner, CommandCall::ChatList)
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|chat| chat["bot"] == json!(bot))
    );
    assert_eq!(
        try_command(
            &mut fixture.owner,
            CommandCall::ChatRead {
                chat: private_chat,
                from: None,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    assert_eq!(
        delete_download(&fixture.running, &fixture.owner_token, private_file).await,
        reqwest::StatusCode::NOT_FOUND
    );
    for socket in [&mut fixture.owner, &mut fixture.member] {
        assert_eq!(
            try_command(socket, CommandCall::PageShow { page })
                .await
                .unwrap_err()
                .0,
            ErrorCode::NotFound
        );
    }
    assert_eq!(
        delete_page_content(&fixture.running, &fixture.member_token, page).await,
        reqwest::StatusCode::NOT_FOUND
    );
    assert_eq!(
        try_command(&mut fixture.owner, CommandCall::PageLibrary { bot })
            .await
            .unwrap_err()
            .0,
        ErrorCode::NotFound
    );
    assert!(
        !command(&mut fixture.owner, CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|view| view["id"] == json!(bot))
    );

    // A token saved before deletion cannot append a late Bot Message or Page.
    let seq_before = events.next;
    let late_message = reqwest::Client::new()
        .post(format!("{}/api/bot/messages", fixture.running.url()))
        .bearer_auth(&history_token)
        .json(&json!({"chat": fixture.group, "file": bot_file["id"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(late_message.status(), reqwest::StatusCode::UNAUTHORIZED);
    let late_page = reqwest::Client::new()
        .post(format!("{}/api/bot/pages", fixture.running.url()))
        .bearer_auth(&page_token)
        .body("<h1>late</h1>")
        .send()
        .await
        .unwrap();
    assert_eq!(late_page.status(), reqwest::StatusCode::UNAUTHORIZED);
    let after_late_writes = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap();
    assert_eq!(after_late_writes.next, seq_before);

    // Replay rebuilds the same tombstone, Group content, and deleted private
    // state from the append-only record.
    let root = fixture.running.server_home();
    let group = fixture.group;
    let member_token = fixture.member_token.clone();
    let owner_token = fixture.owner_token.clone();
    let dir = fixture.dir;
    outsider.close(None).await.unwrap();
    fixture.owner.close(None).await.unwrap();
    fixture.member.close(None).await.unwrap();
    fixture.device.close(None).await.unwrap();
    fixture.provider.task.abort();
    fixture.running.shutdown().await;

    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let mut owner = open_socket(&restarted, &owner_token).await;
    let mut member = open_socket(&restarted, &member_token).await;
    let shown_again = command(&mut owner, CommandCall::GroupShow { group }).await;
    assert_eq!(shown_again, shown);
    assert_eq!(
        command(
            &mut member,
            CommandCall::ConversationRead {
                conversation: group,
                from: None,
                thread: None,
            },
        )
        .await,
        json!(history)
    );
    assert_eq!(
        command(&mut member, CommandCall::FileList { chat: group }).await,
        files
    );
    assert_eq!(
        delete_download(&restarted, &member_token, group_file).await,
        reqwest::StatusCode::OK
    );
    assert_eq!(
        try_command(&mut owner, CommandCall::PageShow { page })
            .await
            .unwrap_err()
            .0,
        ErrorCode::NotFound
    );
    assert_eq!(
        delete_page_content(&restarted, &member_token, page).await,
        reqwest::StatusCode::NOT_FOUND
    );
    assert!(
        !command(&mut owner, CommandCall::ChatList)
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|chat| chat["bot"] == json!(bot))
    );
    assert_eq!(
        delete_download(&restarted, &owner_token, private_file).await,
        reqwest::StatusCode::NOT_FOUND
    );
    assert!(
        !command(&mut owner, CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|view| view["id"] == json!(bot))
    );
    owner.close(None).await.unwrap();
    member.close(None).await.unwrap();
    restarted.shutdown().await;
    drop(dir);
}

// ---- Delivery (M8-3) ----

const PUSH_P256DH: &str =
    "BLn9b-VR0ca83knDNZ32dCHGyjJp-1riX9ZTN40MqV8K_LpQmLqxC_DoHvqvFXO_nGdAB4W9dogZb_sM-uV4JbY";
const PUSH_AUTH: &str = "_ordMnz7uTCmrpBTeUV4Bw";

struct PushDevice {
    url: String,
    requests: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    bodies: std::sync::Arc<std::sync::Mutex<Vec<Vec<u8>>>>,
    gate: Option<std::sync::Arc<tokio::sync::Notify>>,
    arrived: std::sync::Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
}

async fn push_device() -> PushDevice {
    push_device_with_gate(false).await
}

async fn push_device_with_gate(gated: bool) -> PushDevice {
    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let requests = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = requests.clone();
    let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = bodies.clone();
    let gate = gated.then(|| std::sync::Arc::new(tokio::sync::Notify::new()));
    let wait = gate.clone();
    let arrived = std::sync::Arc::new(tokio::sync::Notify::new());
    let reached = arrived.clone();
    let app = Router::new().route(
        "/{device}",
        post(
            move |axum::extract::Path(_): axum::extract::Path<String>, body: Bytes| {
                let seen = seen.clone();
                let captured = captured.clone();
                let wait = wait.clone();
                let reached = reached.clone();
                async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    captured.lock().unwrap().push(body.to_vec());
                    reached.notify_one();
                    if let Some(wait) = wait {
                        wait.notified().await;
                    }
                    Response::builder()
                        .header(CONTENT_TYPE, "text/plain")
                        .body(Body::empty())
                        .unwrap()
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    PushDevice {
        url: format!("http://{address}/push"),
        requests,
        bodies,
        gate,
        arrived,
        task,
    }
}

impl PushDevice {
    fn count(&self) -> usize {
        self.requests.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn bodies(&self) -> Vec<Vec<u8>> {
        self.bodies.lock().unwrap().clone()
    }

    async fn wait_arrived(&self) {
        self.arrived.notified().await;
    }

    fn release(&self) {
        if let Some(gate) = &self.gate {
            gate.notify_one();
        }
    }
}

fn decrypt_push_body(
    body: &[u8],
    browser: &p256::SecretKey,
    ua_public: &[u8],
    auth: &[u8; 16],
) -> serde_json::Value {
    use aes_gcm::aead::{Aead as _, KeyInit as _};
    use aes_gcm::{Aes128Gcm, Nonce};
    use hkdf::Hkdf;
    use sha2::Sha256;

    assert_eq!(u32::from_be_bytes(body[16..20].try_into().unwrap()), 4096);
    let id_length = body[20] as usize;
    assert_eq!(id_length, 65);
    let as_public = &body[21..21 + id_length];
    let ciphertext = &body[21 + id_length..];
    let ephemeral = p256::PublicKey::from_sec1_bytes(as_public).unwrap();
    let shared = p256::ecdh::diffie_hellman(browser.to_nonzero_scalar(), ephemeral.as_affine());
    let mut key_info = Vec::with_capacity(14 + 130);
    key_info.extend_from_slice(b"WebPush: info\0");
    key_info.extend_from_slice(ua_public);
    key_info.extend_from_slice(as_public);
    let prk_key = Hkdf::<Sha256>::new(Some(auth), shared.raw_secret_bytes().as_slice());
    let mut ikm = [0_u8; 32];
    prk_key.expand(&key_info, &mut ikm).unwrap();
    let prk = Hkdf::<Sha256>::new(Some(&body[..16]), &ikm);
    let mut cek = [0_u8; 16];
    prk.expand(b"Content-Encoding: aes128gcm\0", &mut cek)
        .unwrap();
    let mut nonce = [0_u8; 12];
    prk.expand(b"Content-Encoding: nonce\0", &mut nonce)
        .unwrap();
    let plaintext = Aes128Gcm::new_from_slice(&cek)
        .unwrap()
        .decrypt(&Nonce::from(nonce), ciphertext)
        .unwrap();
    let end = plaintext
        .iter()
        .rposition(|byte| *byte == 0x02)
        .expect("the final record delimiter");
    serde_json::from_slice(&plaintext[..end]).unwrap()
}

async fn delivery_subscribe(fixture: &GroupFixture, token: &str, device: &PushDevice) {
    let authenticated = fixture
        .running
        .test_fields()
        .identity
        .authenticate_session(token)
        .await
        .unwrap()
        .unwrap();
    neha_space::test_support::server::subscribe_push(
        &fixture.running,
        authenticated.account.id,
        authenticated.session.id,
        device.url.clone(),
        PUSH_P256DH.to_owned(),
        PUSH_AUTH.to_owned(),
    )
    .unwrap();
}

/// Executes through the real command handler and publishes its record events.
async fn delivery_command(
    fixture: &GroupFixture,
    token: &str,
    command: CommandCall,
) -> Option<neha::seq::Seq> {
    let authenticated = fixture
        .running
        .test_fields()
        .identity
        .authenticate_session(token)
        .await
        .unwrap()
        .unwrap();
    let id = Id::new();
    let mut context = fixture.running.command_context();
    context.connection = if token == fixture.owner_token {
        fixture.owner_id
    } else {
        fixture.member_id
    };
    let outcome = neha_space::commands::execute(
        &context,
        &authenticated.account,
        &authenticated.session,
        id,
        command,
    )
    .await
    .unwrap();
    neha_space::test_support::server::broadcast(&fixture.running, &outcome.events);
    if let Some(seq) = outcome.committed {
        neha_space::test_support::server::wait_push_processed(&fixture.running, seq).await;
    }
    outcome.committed
}

async fn wait_delivery_leases(fixture: &GroupFixture, user: Id, expected: usize) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if fixture.running.test_fields().presence.lease_count(user) == expected {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("presence connections settle");
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_space_mute_silences_every_device_and_leaves_waiting_state_alone() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout"],
        vec![GroupReply::Tool(json!({"command": "echo ok"}))],
    )
    .await;
    let first = push_device().await;
    let second = push_device().await;
    let member = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &first).await;
    delivery_subscribe(&fixture, &fixture.owner_token, &second).await;
    delivery_subscribe(&fixture, &fixture.member_token, &member).await;
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::NotificationMute {
            scope: neha::record::NotificationScope::Space,
            muted: true,
        },
    )
    .await;
    let mut message = group_message(fixture.group, "@Scout check");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    let approval = group_approval(&mut fixture.owner, fixture.group, run).await;
    let waiting = command(
        &mut fixture.owner,
        CommandCall::GroupShow {
            group: fixture.group,
        },
    )
    .await;
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::NotificationMute {
            scope: neha::record::NotificationScope::Space,
            muted: true,
        },
    )
    .await;
    assert_eq!(
        waiting,
        command(
            &mut fixture.owner,
            CommandCall::GroupShow {
                group: fixture.group,
            },
        )
        .await,
        "changing a mute leaves the Conversation's projected state untouched"
    );
    assert_eq!(first.count(), 0);
    assert_eq!(second.count(), 0);
    assert_eq!(member.count(), 0);
    assert_eq!(waiting["status"], "waiting");
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: false,
            lasting: false,
        },
    )
    .await;
    group_run(&mut fixture.owner, run, "failed").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(first.count(), 0);
    assert_eq!(second.count(), 0);
    first.task.abort();
    second.task.abort();
    member.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_bot_and_group_mutes_cover_only_their_object() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout", "Helper"],
        vec![
            GroupReply::Text("done".to_owned()),
            GroupReply::Text("done".to_owned()),
            GroupReply::Text("done".to_owned()),
        ],
    )
    .await;
    let device = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &device).await;
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::NotificationMute {
            scope: neha::record::NotificationScope::Bot {
                bot: fixture.bots[0],
            },
            muted: true,
        },
    )
    .await;
    for (index, bot) in fixture.bots.iter().enumerate() {
        let mut message = group_message(fixture.group, "work");
        message.mentions.push(*bot);
        let queued = group_send(&mut fixture.owner, message).await;
        let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
        group_run(&mut fixture.owner, run, "succeeded").await;
        let last = fixture
            .running
            .test_fields()
            .store
            .last_seq()
            .await
            .unwrap();
        neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
        assert_eq!(device.count(), usize::from(index == 1));
    }
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::NotificationMute {
            scope: neha::record::NotificationScope::Group {
                group: fixture.group,
            },
            muted: true,
        },
    )
    .await;
    let mut message = group_message(fixture.group, "work");
    message.mentions.push(fixture.bots[1]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "succeeded").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(device.count(), 1);
    device.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_group_mentions_address_only_users_and_explicit_finishes_address_the_author() {
    let (mut fixture, _outsider) =
        group_fixture(&["Scout"], vec![GroupReply::Text("done".to_owned())]).await;
    let owner = push_device().await;
    let member = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &owner).await;
    delivery_subscribe(&fixture, &fixture.member_token, &member).await;
    let mut explicit = group_message(fixture.group, "@Eve look");
    explicit.mentions.push(fixture.member_id);
    group_send(&mut fixture.owner, explicit).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!((owner.count(), member.count()), (0, 1));
    group_send(
        &mut fixture.owner,
        group_message(fixture.group, "@all look"),
    )
    .await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!((owner.count(), member.count()), (0, 1));
    group_send(
        &mut fixture.owner,
        group_message(fixture.group, "ordinary post"),
    )
    .await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!((owner.count(), member.count()), (0, 1));
    let mut addressed = group_message(fixture.group, "@Scout work");
    addressed.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, addressed).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "succeeded").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!((owner.count(), member.count()), (1, 1));
    owner.task.abort();
    member.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_presence_suppresses_only_push_and_expires_without_sleep() {
    let clock = neha_space::test_support::presence::ManualClock::default();
    let (mut fixture, _outsider) = group_fixture_with_presence(
        &["Scout"],
        vec![
            GroupReply::Tool(json!({"command": "echo ok"})),
            GroupReply::Tool(json!({"command": "echo ok"})),
            GroupReply::Tool(json!({"command": "echo ok"})),
            GroupReply::Tool(json!({"command": "echo ok"})),
        ],
        Some(clock.clone()),
        None,
    )
    .await;
    let device = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &device).await;
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::PresenceReport {
            active: true,
            conversation: Some(fixture.group),
        },
    )
    .await;
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    let approval = group_approval(&mut fixture.owner, fixture.group, run).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(device.count(), 0);
    assert_eq!(approval["run"], run.to_string());
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: false,
            lasting: false,
        },
    )
    .await;
    group_run(&mut fixture.owner, run, "failed").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        device.count(),
        0,
        "an active desktop gets no completion push"
    );
    // The next wait names the same Group as the fresh lease.
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    let approval = group_approval(&mut fixture.owner, fixture.group, run).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        device.count(),
        0,
        "a fresh lease in this Group hides its wait"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: false,
            lasting: false,
        },
    )
    .await;
    group_run(&mut fixture.owner, run, "failed").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    let chats = command(&mut fixture.owner, CommandCall::ChatList).await;
    let chat: Id = serde_json::from_value(chats[0]["id"].clone()).unwrap();
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::PresenceReport {
            active: true,
            conversation: Some(chat),
        },
    )
    .await;
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    group_approval(&mut fixture.owner, fixture.group, run).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        device.count(),
        1,
        "another active Conversation does not hide a wait"
    );
    // Return to the Group and renew before testing expiry in that same Group.
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::PresenceReport {
            active: true,
            conversation: Some(fixture.group),
        },
    )
    .await;
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    let approval = group_approval(&mut fixture.owner, fixture.group, run).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        device.count(),
        1,
        "the renewed Group lease still hides its wait"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: false,
            lasting: false,
        },
    )
    .await;
    group_run(&mut fixture.owner, run, "failed").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    clock.advance(std::time::Duration::from_secs(121));
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    group_approval(&mut fixture.owner, fixture.group, run).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        device.count(),
        2,
        "an expired lease restores waiting pushes"
    );
    device.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_hello_validates_time_zone_and_commands_require_their_capabilities() {
    let (dir, running, invite) = running().await;
    let (mut owner, owner_id, token) = owner_socket(&running, &invite).await;
    let mut request = format!("ws://{}/api/socket", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: vec!["presence".to_owned(), "notification_mute".to_owned()],
                time_zone: Some("Asia/Taipei".to_owned()),
                release: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let _ = next_frame(&mut socket).await;
    let authenticated = running
        .test_fields()
        .identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        running
            .test_fields()
            .presence
            .time_zone(owner_id, authenticated.session.id),
        Some("Asia/Taipei".to_owned())
    );
    command(
        &mut socket,
        CommandCall::NotificationMute {
            scope: neha::record::NotificationScope::Space,
            muted: true,
        },
    )
    .await;
    owner.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if running
                .test_fields()
                .presence
                .time_zone(owner_id, authenticated.session.id)
                .is_none()
            {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the last connection releases its session time zone");
    let mut request = format!("ws://{}/api/socket", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut invalid, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    invalid
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: Vec::new(),
                time_zone: Some("Not/A_Zone".to_owned()),
                release: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let _ = next_frame(&mut invalid).await;
    let invalid_session = running
        .test_fields()
        .identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        running
            .test_fields()
            .presence
            .time_zone(owner_id, invalid_session.session.id),
        None
    );
    invalid.close(None).await.unwrap();
    let mut denied = open_socket(&running, &token).await;
    assert_eq!(
        try_command(
            &mut denied,
            CommandCall::PresenceReport {
                active: false,
                conversation: None
            }
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden
    );
    assert_eq!(
        try_command(&mut denied, CommandCall::NotificationList)
            .await
            .unwrap_err()
            .0,
        ErrorCode::Forbidden
    );
    denied.close(None).await.unwrap();
    running.shutdown().await;
    drop(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_notification_mutes_survive_restart_but_presence_does_not() {
    let clock = neha_space::test_support::presence::ManualClock::default();
    let dir = tempfile::tempdir().unwrap();
    let running = neha_space::test_support::server::start_with_presence_clock(
        test_home(dir.path()),
        0,
        std::sync::Arc::new(neha_space::test_support::expiry::ManualClock::default()),
        Box::new(clock),
    )
    .await
    .unwrap();
    let invite = running.invite.clone().unwrap();
    let (_socket, user, token) = owner_socket(&running, &invite).await;
    let authenticated = running
        .test_fields()
        .identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .unwrap();
    let connection = Id::new();
    running
        .test_fields()
        .presence
        .connect(user, authenticated.session.id, connection, None);
    running
        .test_fields()
        .presence
        .report(user, connection, true, None);
    assert!(running.test_fields().presence.suppresses(
        user,
        neha_space::test_support::presence::NoticeKind::Result,
        Id::new()
    ));
    let outcome = neha_space::commands::execute(
        &running.command_context(),
        &authenticated.account,
        &authenticated.session,
        Id::new(),
        CommandCall::NotificationMute {
            scope: neha::record::NotificationScope::Space,
            muted: true,
        },
    )
    .await
    .unwrap();
    assert!(outcome.committed.is_some());
    running.shutdown().await;
    let restarted = crate::start(test_home(dir.path()), 0).await.unwrap();
    assert!(
        restarted
            .test_fields()
            .state
            .lock()
            .unwrap()
            .muted(user, neha::record::NotificationScope::Space)
    );
    assert!(!restarted.test_fields().presence.suppresses(
        user,
        neha_space::test_support::presence::NoticeKind::Result,
        Id::new()
    ));
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_notification_list_restores_every_scope_after_reconnect() {
    let (fixture, _outsider) = group_fixture(&["Scout"], vec![]).await;
    for scope in [
        neha::record::NotificationScope::Space,
        neha::record::NotificationScope::Group {
            group: fixture.group,
        },
        neha::record::NotificationScope::Bot {
            bot: fixture.bots[0],
        },
    ] {
        delivery_command(
            &fixture,
            &fixture.owner_token,
            CommandCall::NotificationMute { scope, muted: true },
        )
        .await;
    }
    let mut first = open_socket_with_capabilities(
        &fixture.running,
        &fixture.owner_token,
        vec!["notification_mute".to_owned()],
    )
    .await;
    first.close(None).await.unwrap();
    let mut reconnect = open_socket_with_capabilities(
        &fixture.running,
        &fixture.owner_token,
        vec!["notification_mute".to_owned()],
    )
    .await;
    let listed = command(&mut reconnect, CommandCall::NotificationList).await;
    let mutes = listed["mutes"].as_array().unwrap();
    assert_eq!(mutes.len(), 3);
    for scope in [
        serde_json::json!({"kind": "space"}),
        serde_json::json!({"kind": "group", "group": fixture.group}),
        serde_json::json!({"kind": "bot", "bot": fixture.bots[0]}),
    ] {
        assert!(
            mutes
                .iter()
                .any(|mute| mute["scope"] == scope && mute["muted"] == true)
        );
    }
    reconnect.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_mentions_are_new_activity_for_presence() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], vec![]).await;
    let device = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &device).await;
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::PresenceReport {
            active: true,
            conversation: Some(fixture.group),
        },
    )
    .await;
    let mut message = group_message(fixture.group, "@Ada look");
    message.mentions.push(fixture.owner_id);
    group_send(&mut fixture.member, message).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(device.count(), 0, "an active Group covers a new address");
    let chats = command(&mut fixture.owner, CommandCall::ChatList).await;
    let chat: Id = serde_json::from_value(chats[0]["id"].clone()).unwrap();
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::PresenceReport {
            active: true,
            conversation: Some(chat),
        },
    )
    .await;
    let mut message = group_message(fixture.group, "@Ada look");
    message.mentions.push(fixture.owner_id);
    group_send(&mut fixture.member, message).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        device.count(),
        1,
        "another Conversation does not cover a new address"
    );
    device.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_disconnect_releases_only_its_own_connection_lease() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], vec![]).await;
    let device = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &device).await;
    let capabilities = vec!["presence".to_owned()];
    let mut first =
        open_socket_with_capabilities(&fixture.running, &fixture.owner_token, capabilities.clone())
            .await;
    let mut second =
        open_socket_with_capabilities(&fixture.running, &fixture.owner_token, capabilities).await;
    for socket in [&mut first, &mut second] {
        command(
            socket,
            CommandCall::PresenceReport {
                active: true,
                conversation: Some(fixture.group),
            },
        )
        .await;
    }
    wait_delivery_leases(&fixture, fixture.owner_id, 2).await;
    first.close(None).await.unwrap();
    wait_delivery_leases(&fixture, fixture.owner_id, 1).await;
    let mut message = group_message(fixture.group, "@Ada still here");
    message.mentions.push(fixture.owner_id);
    group_send(&mut fixture.member, message).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        device.count(),
        0,
        "the shared session's other connection stays active"
    );
    second.close(None).await.unwrap();
    wait_delivery_leases(&fixture, fixture.owner_id, 0).await;
    let mut message = group_message(fixture.group, "@Ada now alone");
    message.mentions.push(fixture.owner_id);
    group_send(&mut fixture.member, message).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(device.count(), 1);
    device.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_mention_push_payload_names_the_sender_without_message_text() {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use p256::elliptic_curve::Generate as _;
    use p256::elliptic_curve::sec1::ToSec1Point as _;

    let (mut fixture, _outsider) = group_fixture(&["Scout"], vec![]).await;
    let device = push_device().await;
    let browser = p256::SecretKey::generate();
    let ua_public = browser
        .public_key()
        .to_sec1_point(false)
        .as_bytes()
        .to_vec();
    let auth: [u8; 16] = rand::random();
    let subscribed = reqwest::Client::new()
        .post(format!("{}/api/push/subscriptions", fixture.running.url()))
        .bearer_auth(&fixture.owner_token)
        .json(&serde_json::json!({
            "endpoint": device.url,
            "keys": {
                "p256dh": URL_SAFE_NO_PAD.encode(&ua_public),
                "auth": URL_SAFE_NO_PAD.encode(auth),
            },
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(subscribed.status(), reqwest::StatusCode::OK);
    let mut message = group_message(fixture.group, "@Ada private-message-text");
    message.mentions.push(fixture.owner_id);
    group_send(&mut fixture.member, message).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    let bodies = device.bodies();
    assert_eq!(bodies.len(), 1);
    let payload = decrypt_push_body(&bodies[0], &browser, &ua_public, &auth);
    assert_eq!(payload["kind"], "message");
    assert_eq!(payload["title"], "Launch");
    assert_eq!(payload["actor"], "Eve");
    assert!(!payload.to_string().contains("private-message-text"));
    device.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_mute_replay_does_not_require_current_group_membership() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], vec![]).await;
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberRemove {
            group: fixture.group,
            member: GroupMemberRef::User {
                id: fixture.member_id,
            },
        },
    )
    .await;
    let appended = fixture
        .running
        .test_fields()
        .store
        .append(neha_space::AppendRequest::new(
            Id::new(),
            "mute-after-membership-removal",
            vec![neha::record::EventDraft::new(
                EventKind::NotificationMuted,
                neha::record::Author::User(fixture.member_id),
                serde_json::json!({
                    "user": fixture.member_id,
                    "scope": {"kind": "group", "group": fixture.group},
                    "muted": true,
                }),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(appended.events.len(), 1);
    let mut replayed = neha_space::State::default();
    fixture
        .running
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert!(replayed.muted(
        fixture.member_id,
        neha::record::NotificationScope::Group {
            group: fixture.group
        },
    ));
    assert!(!replayed.reads_conversation(fixture.group, fixture.member_id));
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_named_all_user_is_not_addressed_by_the_structured_alias() {
    let (mut fixture, _outsider) = group_fixture(&[], vec![]).await;
    let secret = make_invite(&mut fixture.owner).await;
    let (_all_user, all_id, all_token) = member_socket(&fixture.running, &secret, "all").await;
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberAdd {
            group: fixture.group,
            member: GroupMemberRef::User { id: all_id },
        },
    )
    .await;
    let all_device = push_device().await;
    let owner_device = push_device().await;
    delivery_subscribe(&fixture, &all_token, &all_device).await;
    delivery_subscribe(&fixture, &fixture.owner_token, &owner_device).await;
    group_send(
        &mut fixture.owner,
        group_message(fixture.group, "@all look"),
    )
    .await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!((all_device.count(), owner_device.count()), (0, 0));
    all_device.task.abort();
    owner_device.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_rechecks_group_access_before_each_queued_http_request() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], vec![]).await;
    let slow = push_device_with_gate(true).await;
    let queued = push_device().await;
    delivery_subscribe(&fixture, &fixture.member_token, &slow).await;
    delivery_subscribe(&fixture, &fixture.member_token, &queued).await;
    let mut message = group_message(fixture.group, "@Eve look");
    message.mentions.push(fixture.member_id);
    group_send(&mut fixture.owner, message).await;
    let notice_seq = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    slow.wait_arrived().await;
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberRemove {
            group: fixture.group,
            member: GroupMemberRef::User {
                id: fixture.member_id,
            },
        },
    )
    .await;
    slow.release();
    neha_space::test_support::server::wait_push_processed(&fixture.running, notice_seq).await;
    assert_eq!(slow.count(), 1, "the request already in flight may finish");
    assert_eq!(
        queued.count(),
        0,
        "the queued request sees the revoked membership"
    );
    slow.task.abort();
    queued.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_bot_reply_mentions_are_recorded_and_obey_bot_mute() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Text("@Eve first reply".to_owned()),
            GroupReply::Text("@Eve second reply".to_owned()),
        ],
    )
    .await;
    let owner = push_device().await;
    let member = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &owner).await;
    delivery_subscribe(&fixture, &fixture.member_token, &member).await;
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "succeeded").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!((owner.count(), member.count()), (1, 1));
    let history = group_history(&mut fixture).await;
    let reply = history
        .iter()
        .find(|message| message["text"] == "@Eve first reply")
        .unwrap();
    assert_eq!(reply["mentions"], json!([fixture.member_id]));
    delivery_command(
        &fixture,
        &fixture.member_token,
        CommandCall::NotificationMute {
            scope: neha::record::NotificationScope::Bot {
                bot: fixture.bots[0],
            },
            muted: true,
        },
    )
    .await;
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "succeeded").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!((owner.count(), member.count()), (2, 1));
    owner.task.abort();
    member.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_bot_reply_all_addresses_bots_not_users() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout"],
        vec![GroupReply::Text("@all Bot reply".to_owned())],
    )
    .await;
    let owner = push_device().await;
    let member = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &owner).await;
    delivery_subscribe(&fixture, &fixture.member_token, &member).await;
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "succeeded").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!((owner.count(), member.count()), (1, 0));
    let history = group_history(&mut fixture).await;
    let reply = history
        .iter()
        .find(|message| message["text"] == "@all Bot reply")
        .unwrap();
    let mentions = reply["mentions"].as_array().unwrap();
    assert!(!mentions.contains(&json!(fixture.owner_id)));
    assert!(!mentions.contains(&json!(fixture.member_id)));
    owner.task.abort();
    member.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_recovered_final_message_keeps_group_mentions_and_push() {
    let (fixture, _outsider) = group_fixture(&["Scout"], vec![]).await;
    let device = push_device().await;
    delivery_subscribe(&fixture, &fixture.member_token, &device).await;
    let run = Id::new();
    let message = Id::new();
    let command_id = Id::new();
    let drafts = vec![
        neha::record::EventDraft::new(
            EventKind::MessageAdded,
            neha::record::Author::User(fixture.owner_id),
            serde_json::json!({
                "message": message,
                "chat": fixture.group,
                "text": "@Scout recover",
                "mentions": [fixture.bots[0]],
                "runs": [run],
            }),
        ),
        neha::record::EventDraft::new(
            EventKind::RunQueued,
            neha::record::Author::Bot(fixture.bots[0]),
            serde_json::json!({
                "run": run,
                "chat": fixture.group,
                "bot": fixture.bots[0],
                "command": command_id,
                "message": message,
                "settles_command": false,
            }),
        )
        .acting(fixture.owner_id),
        neha::record::EventDraft::new(
            EventKind::RunStarted,
            neha::record::Author::Bot(fixture.bots[0]),
            serde_json::json!({
                "run": run,
                "chat": fixture.group,
                "bot": fixture.bots[0],
                "command": command_id,
                "message": message,
            }),
        )
        .acting(fixture.owner_id),
        neha::record::EventDraft::new(
            EventKind::RunReply,
            neha::record::Author::Bot(fixture.bots[0]),
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": "@Eve recovered",
                "calls": [],
                "usage": null,
            }),
        )
        .acting(fixture.owner_id),
    ];
    fixture
        .running
        .test_fields()
        .store
        .append(neha_space::AppendRequest::new(
            Id::new(),
            "recover-final-group-mentions",
            drafts,
        ))
        .await
        .unwrap();
    let member_token = fixture.member_token.clone();
    let owner_token = fixture.owner_token.clone();
    let member_id = fixture.member_id;
    let group = fixture.group;
    fixture.running.shutdown().await;
    let restarted = crate::start(test_home(fixture.dir.path()), 0)
        .await
        .unwrap();
    let mut owner = open_socket(&restarted, &owner_token).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if command(&mut owner, CommandCall::RunShow { run }).await["status"] == "succeeded" {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the recovered final run finishes");
    owner.close(None).await.unwrap();
    let mut member = open_socket(&restarted, &member_token).await;
    let history = command(
        &mut member,
        CommandCall::ConversationRead {
            conversation: group,
            from: None,
            thread: None,
        },
    )
    .await;
    let recovered = history
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["text"] == "@Eve recovered")
        .expect("the recovered final Message");
    assert_eq!(recovered["mentions"], json!([member_id]));
    member.close(None).await.unwrap();
    let last = restarted.test_fields().store.last_seq().await.unwrap();
    neha_space::test_support::server::wait_push_processed(&restarted, last).await;
    assert_eq!(
        device.count(),
        1,
        "recovery pushes the recovered address to Eve"
    );
    restarted.shutdown().await;
    device.task.abort();
    fixture.provider.task.abort();
}
