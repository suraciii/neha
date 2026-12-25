//! M7 multi-user: invitations, roles, Groups, and the Owner transfer.
//!
//! These tests exercise the real HTTP join, the real command surface, and the
//! real start-up repair, with the helpers kept local so the milestone's tests
//! read as one story.

use futures_util::SinkExt as _;
use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::GroupMemberRef;
use neha::record::{BotAccess, EventKind};
use neha::surface::{
    BotCreate, BotSharing, ClientFrame, CommandCall, MessageSend, ModelDeclaration, ModelOverrides,
    PROTOCOL_VERSION, ProviderAdd, ProviderProtocol, ServerFrame,
};
use neha_space::test_support::server::open_home_with_ticket_directory;
use neha_space::{Home, Running};
use serde_json::{Value, json};
use std::sync::Arc;

mod boards;
mod groups;
mod handoffs;
mod roles;
mod sharing;

use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::next_frame;

mod push;

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn running() -> (tempfile::TempDir, Running, String) {
    let dir = tempfile::tempdir().unwrap();
    let home = test_home(dir.path());
    let running = crate::start(home, 0).await.unwrap();
    (dir, running, String::new())
}

fn test_home(root: &std::path::Path) -> Home {
    open_home_with_ticket_directory(root, root.join("config")).unwrap()
}

/// Returns the account `/api/me` answers with for one token.
async fn me(running: &Running, token: &str) -> Value {
    crate::server::http_client()
        .clone()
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
    let _hello = next_frame(&mut socket, Some(std::time::Duration::from_secs(10))).await;
    socket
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
        match next_frame(socket, Some(std::time::Duration::from_secs(10))).await {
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

/// Runs a `chat_read` or `conversation_read` and returns its MessagePage's
/// messages, asserting the current page shape.
async fn read_messages(socket: &mut Socket, call: CommandCall) -> Value {
    let result = command(socket, call).await;
    result
        .get("messages")
        .cloned()
        .unwrap_or_else(|| panic!("a read must answer a MessagePage: {result}"))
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
async fn owner_socket(running: &Running, _invite: &str) -> (Socket, Id, String) {
    let session = neha_space::test_support::server::sign_in(running, "Ada").await;
    assert_eq!(session["account"]["role"], "owner");
    let token = session["token"].as_str().unwrap().to_owned();
    let id = session["account"]["id"].as_str().unwrap().parse().unwrap();
    let socket = open_socket(running, &token).await;

    (socket, id, token)
}

/// Signs in a Member through the test Control Plane authority.
async fn member_socket(running: &Running, name: &str) -> (Socket, Id, String) {
    let session = neha_space::test_support::server::sign_in(running, name).await;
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

/// Creates another test Account and returns its Session answer.
async fn password_sign_in(running: &Running, name: &str) -> (Value, reqwest::StatusCode) {
    (
        neha_space::test_support::server::sign_in(running, name).await,
        reqwest::StatusCode::OK,
    )
}

/// Waits until one kind of live event arrives, or the socket moves on.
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
                tail: false,
                limit: Some(512),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    loop {
        match next_frame(socket, Some(std::time::Duration::from_secs(10))).await {
            ServerFrame::Snapshot { events, .. } => return events,
            ServerFrame::Error { .. } => panic!("the subscription was refused"),
            _ => {}
        }
    }
}

/// Waits for one recorded event of a kind on a socket that follows the record.
async fn wait_event(socket: &mut Socket, kind: EventKind) -> Value {
    loop {
        match next_frame(socket, Some(std::time::Duration::from_secs(10))).await {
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
            description: None,
            name: name.to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    (bot, chat)
}

// ---- Groups (M7-B1) ----

/// One Provider reply. Holds keep a Run in flight until the test opens its gate.
#[derive(Clone)]
enum GroupReply {
    Text(String),
    Hold(String),
    Tool(Value),
    Call(String, Value),
    /// One reply that carries visible text and one tool call, as some
    /// Providers send them together.
    CallWithText(String, Value, String),
}

/// Whether one Group reply calls an Automation tool.
fn group_reply_calls_automation(reply: &GroupReply) -> bool {
    match reply {
        GroupReply::Call(name, _) | GroupReply::CallWithText(name, _, _) => {
            neha_loop::tools::is_automation(name)
        }
        _ => false,
    }
}

/// Inserts the loader step that loads the Automation tools before each
/// scripted Automation call, as its own Model turn.
fn with_group_automation_loader(script: Vec<GroupReply>) -> Vec<GroupReply> {
    let names = neha_loop::tools::AUTOMATION_NAMES;
    let mut loaded = Vec::with_capacity(script.len() + 1);
    for reply in script {
        if group_reply_calls_automation(&reply) {
            loaded.push(GroupReply::Call(
                "load_tools".to_owned(),
                json!({"tools": names}),
            ));
        }
        loaded.push(reply);
    }
    loaded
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
    use axum::http::StatusCode;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;

    let script = with_group_automation_loader(script);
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
                    if script.is_empty() {
                        return (StatusCode::INTERNAL_SERVER_ERROR, "unscripted provider")
                            .into_response();
                    }
                    index.min(script.len().saturating_sub(1))
                };
                if let Some(waiter) = waits.get(chosen).and_then(Option::as_ref) {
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
                    GroupReply::CallWithText(name, arguments, text) => json!({
                        "content": text,
                        "tool_calls": [{
                            "index": 0,
                            "id": format!("call-{index}"),
                            "type": "function",
                            "function": {"name": name, "arguments": arguments.to_string()},
                        }],
                    }),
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
        name: None,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        metadata_vendor: None,
        protocol: ProviderProtocol::ChatCompletions,
        base_url,
        api_key: "sk-test".to_owned(),
        declarations: vec![ModelDeclaration {
            name: "test-model".to_owned(),
            overrides: ModelOverrides::default(),
        }],
        default_model: Some("test-model".to_owned()),
        thinking: None,
        vendor: None,
        discover: false,
        personal: false,
    })
}

fn group_message(conversation: Id, text: &str) -> MessageSend {
    MessageSend {
        chat: conversation,
        text: text.to_owned(),
        file: None,
        files: Vec::new(),
        cwd: None,
        cwd_writable: None,
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        in_flight_mode: None,
        app_context: Vec::new(),
        locale: None,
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
        let invite = String::new();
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
            let invite = String::new();
            (dir, running, invite)
        } else {
            running().await
        }
    };
    let (mut owner, owner_id, owner_token) = owner_socket(&running, &invite).await;
    let (member, member_id, member_token) = member_socket(&running, "Eve").await;
    let outsider = member_socket(&running, "Mallory").await;

    let (base, provider) = group_provider(script).await;
    command(&mut owner, group_provider_add(base)).await;
    use base64::Engine as _;
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7_u8; 32]);
    let poll = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([9_u8; 32]);
    let response = crate::server::http_client()
        .clone()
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
            grant_primary: None,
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
                app_control_driver: Default::default(),
                version: neha_computer::channel::CHANNEL_VERSION,
                min_version: None,
                computer: computer.to_string(),
                workspace: "/home/ada/.neha/workspace".to_owned(),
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
                supports_grants: Some(true),
                supports_full_access: Some(true),
                supports_cwd: Some(true),
                path_style: Some(Default::default()),
                origin: None,
                connection: Some(neha::id::Id::new().to_string()),
                mcp_servers: vec![],
                mcp_error: None,
                office_python: None,
                app_version: None,
                build_id: None,
                target_triple: None,
                update_capability: None,
                capabilities: Vec::new(),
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
            description: None,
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
    read_messages(
        &mut fixture.owner,
        CommandCall::ConversationRead {
            conversation: fixture.group,
            from: None,
            thread: None,
            before_seq: None,
            limit: None,
            roots_only: false,
            message: None,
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
            before: None,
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
    crate::server::http_client()
        .clone()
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
    crate::server::http_client()
        .clone()
        .post(format!("{}/api/bot/messages", fixture.running.url()))
        .bearer_auth(token)
        .json(&json!({"chat": fixture.group, "to": to, "text": text}))
        .send()
        .await
        .unwrap()
}

/// Waits for one Bot's active Run in the fixture Group to issue its live Run
/// token. `RunStarted` transitions status to `"running"` before the pump task
/// reaches `bot_environment`, so callers cannot assume the token exists as soon
/// as `group_run(..., "running")` returns.
async fn wait_run_token(fixture: &GroupFixture, bot: Id) -> String {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(token) = fixture
            .running
            .bot_tokens_for_test()
            .iter()
            .find(|(_, token)| token.bot == bot && token.chat == fixture.group)
            .map(|(token, _)| token.clone())
        {
            return token;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Bot {bot} never issued a run token"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

// ---- Bot handoff (M7-C) ----

fn group_bot_token(fixture: &GroupFixture, bot: Id, run: Id) -> String {
    fixture
        .running
        .issue_bot_token_for_test(neha_record::state::BotToken {
            subagent: None,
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
    let response = crate::server::http_client()
        .clone()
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

// ---- Bot deletion (M7-D) ----

fn delete_bot_token(fixture: &GroupFixture, bot: Id, chat: Id, _run: Id) -> (String, Id) {
    let run = fixture
        .running
        .queue_run_for_test(bot, chat, fixture.owner_id);
    let token = fixture
        .running
        .issue_bot_token_for_test(neha_record::state::BotToken {
            subagent: None,
            bot,
            chat,
            run,
            acting: fixture.owner_id,
            expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        });
    (token, run)
}

async fn delete_upload(
    fixture: &GroupFixture,
    token: &str,
    chat: Id,
    name: &str,
    bytes: &[u8],
) -> Value {
    let response = crate::server::http_client()
        .clone()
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
    crate::server::http_client()
        .clone()
        .get(format!("{}/api/files/{file}", running.url()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .status()
}

async fn delete_page_content(running: &Running, token: &str, page: Id) -> reqwest::StatusCode {
    crate::server::http_client()
        .clone()
        .get(format!("{}/api/pages/{page}/content", running.url()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .status()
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
    let invite = String::new();
    let (_owner, owner_id, _owner_token) = owner_socket(&first, &invite).await;
    first.shutdown().await;

    let identity = neha_space::identity::Identity::open(&home).await.unwrap();
    identity.forget_delegated_account(owner_id).await.unwrap();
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
