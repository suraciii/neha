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

mod groups;
mod invitations;

use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

mod push;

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
                supports_local_viewing: false,
                supports_app_control: false,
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
