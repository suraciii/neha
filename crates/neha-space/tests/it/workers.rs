//! Worker-backed Hosted Computers: the Space's provisioning calls.
//!
//! A fake Supervisor records the calls the Space makes. A real worker is not
//! started here: the worker channel and its tool execution are the
//! container-deployment test, and this test proves the control-plane order.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt as _, StreamExt as _};
use neha::error::ErrorCode;
use neha::id::Id;
use neha::surface::{
    BotComputer, BotCreate, ClientFrame, CommandCall, MessageSend, PROTOCOL_VERSION, ServerFrame,
};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use neha_space::home::Home;
use neha_space::start_with_worker_config;
use neha_space::workers::WorkerConfig;

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

#[derive(Clone, Debug)]
struct Call {
    path: String,
    authorization: String,
    epoch: String,
    query: String,
    body: Option<Value>,
}

async fn open_socket(url: &str, token: &str) -> Socket {
    let mut request = format!("ws://{url}/api/socket")
        .replace("http://", "")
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
                capabilities: Vec::new(),
                time_zone: None,
                release: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let _ = next_frame(&mut socket).await;
    socket
}

async fn next_frame(socket: &mut Socket) -> ServerFrame {
    loop {
        let message = socket.next().await.unwrap().unwrap();
        let Message::Text(text) = message else {
            continue;
        };
        return serde_json::from_str(text.as_str()).unwrap();
    }
}

async fn command(socket: &mut Socket, command: CommandCall) -> Value {
    command_with_id(socket, Id::new(), command).await
}

async fn command_with_id(socket: &mut Socket, id: Id, command: CommandCall) -> Value {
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
            ServerFrame::Confirmed { result, .. } => return result,
            ServerFrame::Error { message, .. } => panic!("{message}"),
            ServerFrame::Heartbeat { .. }
            | ServerFrame::Accepted { .. }
            | ServerFrame::Committed { .. }
            | ServerFrame::Event { .. }
            | ServerFrame::Snapshot { .. } => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

async fn try_command(socket: &mut Socket, command: CommandCall) -> Result<Value, ErrorCode> {
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command {
                id: Id::new(),
                command,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    loop {
        match next_frame(socket).await {
            ServerFrame::Confirmed { result, .. } => return Ok(result),
            ServerFrame::Error { code, .. } => return Err(code),
            ServerFrame::Heartbeat { .. }
            | ServerFrame::Accepted { .. }
            | ServerFrame::Committed { .. }
            | ServerFrame::Event { .. }
            | ServerFrame::Snapshot { .. } => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

async fn fake_supervisor() -> (String, Arc<Mutex<Vec<Call>>>, tokio::task::JoinHandle<()>) {
    let (url, calls, task, _) = fake_supervisor_with(false).await;
    (url, calls, task)
}

#[derive(Clone)]
struct StartGates {
    first_create_received: Arc<tokio::sync::Notify>,
    release_first_create: Arc<tokio::sync::Notify>,
    first_create_handled: Arc<tokio::sync::Notify>,
    first_start_received: Arc<tokio::sync::Notify>,
    release_first_start: Arc<tokio::sync::Notify>,
    second_created: Arc<tokio::sync::Notify>,
    reset_post_received: Arc<tokio::sync::Notify>,
    release_reset_post: Arc<tokio::sync::Notify>,
}

async fn fake_supervisor_with(
    fail_first_start: bool,
) -> (
    String,
    Arc<Mutex<Vec<Call>>>,
    tokio::task::JoinHandle<()>,
    StartGates,
) {
    fake_supervisor_with_reset(fail_first_start, "complete").await
}

async fn fake_supervisor_with_reset(
    fail_first_start: bool,
    reset_state: &'static str,
) -> (
    String,
    Arc<Mutex<Vec<Call>>>,
    tokio::task::JoinHandle<()>,
    StartGates,
) {
    use axum::Json;
    use axum::Router;
    use axum::http::Uri;
    use axum::response::IntoResponse as _;
    use axum::routing::{delete, post};

    let calls = Arc::new(Mutex::new(Vec::new()));
    let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let resets = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let reset_post_attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let reset_reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let reset_post_lost = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let delete_conflict = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let recorded = Arc::clone(&calls);
    let second = Arc::clone(&calls);
    let deleted = Arc::clone(&calls);
    let reset_recorded = Arc::clone(&deleted);
    let reset_post_recorded = Arc::clone(&deleted);
    let resets_for_reset_post = Arc::clone(&resets);
    let reset_attempts_for_post = Arc::clone(&reset_post_attempts);
    let reset_post_lost_for_post = Arc::clone(&reset_post_lost);
    let delete_conflict_for_delete = Arc::clone(&delete_conflict);
    let batch_recorded = Arc::clone(&deleted);
    let starts_for_action = Arc::clone(&starts);
    let resets_for_status = Arc::clone(&resets);
    let reset_reads_for_status = Arc::clone(&reset_reads);
    let creates = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let creates_for_create = Arc::clone(&creates);
    let gates = StartGates {
        first_create_received: Arc::new(tokio::sync::Notify::new()),
        release_first_create: Arc::new(tokio::sync::Notify::new()),
        first_create_handled: Arc::new(tokio::sync::Notify::new()),
        first_start_received: Arc::new(tokio::sync::Notify::new()),
        release_first_start: Arc::new(tokio::sync::Notify::new()),
        second_created: Arc::new(tokio::sync::Notify::new()),
        reset_post_received: Arc::new(tokio::sync::Notify::new()),
        release_reset_post: Arc::new(tokio::sync::Notify::new()),
    };
    let gates_for_create = gates.clone();
    let gates_for_action = gates.clone();
    let gates_for_reset_post = gates.clone();
    let app = Router::new()
        .route(
            "/v1/workers",
            post(
                move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                    let recorded = Arc::clone(&recorded);
                    let creates = Arc::clone(&creates_for_create);
                    let gates = gates_for_create.clone();
                    async move {
                        recorded.lock().unwrap().push(Call {
                            path: "/v1/workers".to_owned(),
                            authorization: headers
                                .get("authorization")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned(),
                            epoch: headers
                                .get("x-neha-epoch")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned(),
                            query: String::new(),
                            body: Some(body),
                        });
                        let create = creates.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if create == 0 && fail_first_start {
                            gates.first_create_received.notify_one();
                            gates.release_first_create.notified().await;
                            gates.first_create_handled.notify_one();
                        }
                        if create == 1 {
                            gates.second_created.notify_one();
                        }
                        Json(json!({"container": "fake-worker"}))
                    }
                },
            ),
        )
        .route(
            "/v1/workers/{computer}/{action}",
            post(
                move |axum::extract::Path((computer, action)): axum::extract::Path<(
                    String,
                    String,
                )>,
                      uri: Uri,
                      headers: axum::http::HeaderMap| {
                    let recorded = Arc::clone(&second);
                    let starts = Arc::clone(&starts_for_action);
                    let gates = gates_for_action.clone();
                    async move {
                        recorded.lock().unwrap().push(Call {
                            path: format!("/v1/workers/{computer}/{action}"),
                            authorization: headers
                                .get("authorization")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned(),
                            epoch: headers
                                .get("x-neha-epoch")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned(),
                            query: uri.query().unwrap_or_default().to_owned(),
                            body: None,
                        });
                        if action == "start"
                            && fail_first_start
                            && starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
                        {
                            gates.first_start_received.notify_one();
                            gates.release_first_start.notified().await;
                            return axum::http::StatusCode::BAD_GATEWAY;
                        }
                        axum::http::StatusCode::NO_CONTENT
                    }
                },
            ),
        )
        .route(
            "/v1/workers/{computer}",
            delete(
                move |axum::extract::Path(computer): axum::extract::Path<String>,
                      uri: Uri,
                      headers: axum::http::HeaderMap| {
                    let recorded = Arc::clone(&deleted);
                    let delete_conflict = Arc::clone(&delete_conflict_for_delete);
                    async move {
                        if reset_state == "invalid-then-complete-delete-conflict"
                            && !delete_conflict.swap(true, std::sync::atomic::Ordering::SeqCst)
                        {
                            return axum::http::StatusCode::CONFLICT;
                        }
                        recorded.lock().unwrap().push(Call {
                            path: format!("/v1/workers/{computer}"),
                            authorization: headers
                                .get("authorization")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned(),
                            epoch: headers
                                .get("x-neha-epoch")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned(),
                            query: uri.query().unwrap_or_default().to_owned(),
                            body: None,
                        });
                        axum::http::StatusCode::NO_CONTENT
                    }
                },
            ),
        )
        .route(
            "/v1/workers/{computer}/reset",
            post(
                move |axum::extract::Path(computer): axum::extract::Path<String>,
                      uri: Uri,
                      headers: axum::http::HeaderMap| {
                    let recorded = Arc::clone(&reset_post_recorded);
                    let resets = Arc::clone(&resets_for_reset_post);
                    let reset_attempts = Arc::clone(&reset_attempts_for_post);
                    let reset_post_lost = Arc::clone(&reset_post_lost_for_post);
                    let gates = gates_for_reset_post.clone();
                    async move {
                        if reset_state == "post-502-then-complete" {
                            resets.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            recorded.lock().unwrap().push(Call {
                                path: format!("/v1/workers/{computer}/reset"),
                                authorization: headers
                                    .get("authorization")
                                    .and_then(|value| value.to_str().ok())
                                    .unwrap_or_default()
                                    .to_owned(),
                                epoch: headers
                                    .get("x-neha-epoch")
                                    .and_then(|value| value.to_str().ok())
                                    .unwrap_or_default()
                                    .to_owned(),
                                query: uri.query().unwrap_or_default().to_owned(),
                                body: None,
                            });
                            return (
                                axum::http::StatusCode::BAD_GATEWAY,
                                Json(json!({"error": "write landed; response lost"})),
                            )
                                .into_response();
                        }
                        if reset_state == "retry-then-delayed"
                            && reset_attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
                        {
                            return (
                                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                                [(axum::http::header::RETRY_AFTER, "1")],
                                Json(json!({"error": "not ready"})),
                            )
                                .into_response();
                        }
                        if reset_state == "delayed-accept" || reset_state == "retry-then-delayed" {
                            gates.reset_post_received.notify_one();
                            gates.release_reset_post.notified().await;
                        }
                        let mut generation = resets.load(std::sync::atomic::Ordering::SeqCst);
                        if reset_state != "none-then-complete"
                            || reset_post_lost.swap(true, std::sync::atomic::Ordering::SeqCst)
                        {
                            generation =
                                resets.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                        }
                        recorded.lock().unwrap().push(Call {
                            path: format!("/v1/workers/{computer}/reset"),
                            authorization: headers
                                .get("authorization")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned(),
                            epoch: headers
                                .get("x-neha-epoch")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned(),
                            query: uri.query().unwrap_or_default().to_owned(),
                            body: None,
                        });
                        (
                            axum::http::StatusCode::ACCEPTED,
                            Json(json!({"generation": generation})),
                        )
                            .into_response()
                    }
                },
            )
            .get(
                move |axum::extract::Path(computer): axum::extract::Path<String>,
                      uri: Uri,
                      headers: axum::http::HeaderMap| {
                    let recorded = Arc::clone(&reset_recorded);
                    let resets = Arc::clone(&resets_for_status);
                    let reset_reads = Arc::clone(&reset_reads_for_status);
                    async move {
                        recorded.lock().unwrap().push(Call {
                            path: format!("/v1/workers/{computer}/reset"),
                            authorization: headers
                                .get("authorization")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned(),
                            epoch: headers
                                .get("x-neha-epoch")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned(),
                            query: uri.query().unwrap_or_default().to_owned(),
                            body: None,
                        });
                        let generation = resets.load(std::sync::atomic::Ordering::SeqCst);
                        let read = reset_reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let (state, generation) = match reset_state {
                            "invalid-after-post" if generation == 0 => ("none", generation),
                            "invalid-then-complete" | "invalid-then-complete-delete-conflict" => {
                                match read {
                                    0 => ("none", generation),
                                    1 => ("invalid", generation),
                                    _ => ("complete", generation),
                                }
                            }
                            "none-then-complete" if generation == 0 => ("none", generation),
                            "none-then-complete" => ("complete", generation),
                            "delayed-accept" if generation == 0 => ("none", generation),
                            "delayed-accept" => ("complete", generation),
                            "retry-then-delayed" if generation == 0 => ("none", generation),
                            "retry-then-delayed" => ("complete", generation),
                            "post-502-then-complete" if generation == 0 => ("none", generation),
                            "post-502-then-complete" => ("complete", generation),
                            _ => (reset_state, generation),
                        };
                        Json(json!({
                            "state": state,
                            "generation": generation,
                        }))
                    }
                },
            ),
        )
        .route(
            "/v1/spaces/{space_id}/workers",
            delete(
                move |axum::extract::Path(space_id): axum::extract::Path<String>,
                      uri: Uri,
                      headers: axum::http::HeaderMap| {
                    let recorded = Arc::clone(&batch_recorded);
                    async move {
                        recorded.lock().unwrap().push(Call {
                            path: format!("/v1/spaces/{space_id}/workers"),
                            authorization: headers
                                .get("authorization")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned(),
                            epoch: headers
                                .get("x-neha-epoch")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned(),
                            query: uri.query().unwrap_or_default().to_owned(),
                            body: None,
                        });
                        axum::http::StatusCode::NO_CONTENT
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}"), calls, task, gates)
}

async fn fake_provider() -> (String, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;

    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello from fake\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{}}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3}}\n\n",
        "data: [DONE]\n\n",
    );
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || async move {
            Response::builder()
                .header(CONTENT_TYPE, "text/event-stream")
                .body(Body::from(body))
                .unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}/v1"), task)
}

async fn fake_tool_provider() -> (String, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;

    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"type\":\"function\",\"function\":{\"name\":\"shell\",\"arguments\":\"{\\\"command\\\":\\\"printf dispatched\\\"}\"}}]}}]}\n\n",
        "data: [DONE]\n\n",
    );
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || async move {
            Response::builder()
                .header(CONTENT_TYPE, "text/event-stream")
                .body(Body::from(body))
                .unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}/v1"), task)
}

async fn connect_worker_channel(
    running: &neha_space::Running,
    token: &str,
    computer: Id,
) -> Socket {
    let mut request = format!("ws://{}/api/computer/socket", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    socket
        .send(Message::Text(
            serde_json::to_string(&neha_computer::channel::DeviceFrame::Hello {
                version: neha_computer::channel::CHANNEL_VERSION,
                computer: computer.to_string(),
                workspace: format!("workspaces/{computer}"),
                sandbox: true,
                supports_grants: Some(false),
                supports_full_access: Some(false),
                supports_cwd: Some(false),
                path_style: Some(Default::default()),
                supports_screen: None,
                supports_local_viewing: false,
                supports_local_control: false,
                supports_app_control: false,
                permissions: Vec::new(),
                origin: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    socket
}

async fn next_device_frame(socket: &mut Socket) -> neha_computer::channel::HostFrame {
    let message = socket.next().await.unwrap().unwrap();
    let bytes = match message {
        Message::Text(text) => text.as_bytes().to_vec(),
        Message::Binary(bytes) => bytes.to_vec(),
        other => panic!("unexpected Computer frame {other:?}"),
    };
    serde_json::from_slice(&bytes).unwrap()
}

async fn wait_worker_online(socket: &mut Socket, computer: Id) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let listed = command(socket, CommandCall::ComputerList).await;
            if listed.as_array().is_some_and(|computers| {
                computers.iter().any(|computer_view| {
                    computer_view["id"] == json!(computer) && computer_view["online"] == json!(true)
                })
            }) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the Worker channel is online");
}

fn worker_home(directory: &tempfile::TempDir) -> Home {
    neha_space::test_support::server::open_home_with_ticket_directory(
        directory.path(),
        directory.path().join("config"),
    )
    .unwrap()
}

async fn worker_owner(
    directory: &tempfile::TempDir,
    supervisor: String,
    limits: (u32, u32),
) -> (neha_space::Running, Socket) {
    worker_owner_with(directory, supervisor, limits, false).await
}

async fn worker_owner_with(
    directory: &tempfile::TempDir,
    supervisor: String,
    limits: (u32, u32),
    always_on: bool,
) -> (neha_space::Running, Socket) {
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        always_on,
        Duration::from_secs(3600),
    )
    .with_desktop_limits(limits.0, limits.1);
    worker_owner_with_config(directory, config).await
}

async fn worker_owner_with_config(
    directory: &tempfile::TempDir,
    config: WorkerConfig,
) -> (neha_space::Running, Socket) {
    let running = start_with_worker_config(worker_home(directory), 0, Some(config))
        .await
        .unwrap();
    let invite = running.invite.clone().expect("a fresh Space invites");
    let secret = invite.split_once('#').unwrap().1;
    let session: Value = reqwest::Client::new()
        .post(format!("{}/api/join", running.url()))
        .json(&json!({
            "secret": secret,
            "display_name": "Ada",
            "password": "correct horse battery",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = session["token"].as_str().unwrap().to_owned();
    let socket = open_socket(&running.url(), &token).await;
    (running, socket)
}

/// Adds a Member through the Space's invitation and returns its socket.
async fn join_member(running: &neha_space::Running, owner: &mut Socket, name: &str) -> Socket {
    join_member_with_token(running, owner, name).await.0
}

/// Adds a Member and returns its socket and session token.
async fn join_member_with_token(
    running: &neha_space::Running,
    owner: &mut Socket,
    name: &str,
) -> (Socket, String) {
    let invitation = command(owner, CommandCall::InvitationCreate).await;
    let secret = invitation["secret"].as_str().unwrap();
    let session: Value = reqwest::Client::new()
        .post(format!("{}/api/join", running.url()))
        .json(&json!({
            "secret": secret,
            "display_name": name,
            "password": "correct horse battery",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = session["token"].as_str().unwrap().to_owned();
    (open_socket(&running.url(), &token).await, token)
}

/// Opens a viewer's connection to one Bot's screen.
async fn open_viewer(running: &neha_space::Running, bot: Id, token: &str) -> Socket {
    let mut request = format!("ws://{}/api/screens/{bot}", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    tokio_tungstenite::connect_async(request).await.unwrap().0
}

/// Waits until the Space has registered the viewer's screen session.
async fn wait_for_watcher(running: &neha_space::Running) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while running.test_fields().screens.watched_bots().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the Space did not register the screen watcher"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_is_created_and_started_on_demand() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task) = fake_supervisor().await;
    let running = start_with_worker_config(
        worker_home(&dir),
        0,
        Some(WorkerConfig::for_test(
            supervisor.clone(),
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let invite = running.invite.clone().expect("a fresh Space invites");
    let secret = invite.split_once('#').unwrap().1;
    let session: Value = reqwest::Client::new()
        .post(format!("{}/api/join", running.url()))
        .json(&json!({
            "secret": secret,
            "display_name": "Ada",
            "password": "correct horse battery",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running.url(), &token).await;

    let (provider, _provider_task) = fake_provider().await;
    command(
        &mut socket,
        CommandCall::ProviderAdd(neha::surface::ProviderAdd {
            selected_models: Vec::new(),
            declarations: Vec::new(),
            metadata_vendor: None,
            protocol: neha::surface::ProviderProtocol::ChatCompletions,
            base_url: provider,
            api_key: "sk-test".to_owned(),
            models: vec![neha::surface::ModelSpec {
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
        }),
    )
    .await;

    let bot = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(bot["computer"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    assert_eq!(bot["computer"]["online"], false);

    // The manager creates the worker without starting it: a Hosted Computer
    // is offline until work wakes it.
    let created = wait_for_call(&calls, "/v1/workers").await;
    assert_eq!(created.authorization, "Bearer supervisor-secret");
    let body = created.body.expect("the create call carries a body");
    let first_token = body["token"].as_str().unwrap().to_owned();
    assert_eq!(body["computer"], json!(computer));
    assert_eq!(body["workspace"], json!(format!("workspaces/{computer}")));
    assert!(body.get("image").is_none(), "an unset image is omitted");
    assert!(
        body["token"]
            .as_str()
            .is_some_and(|token| !token.is_empty()),
        "the worker token is empty"
    );
    assert!(
        !calls
            .lock()
            .unwrap()
            .iter()
            .any(|call| call.path.ends_with("/start")),
        "the manager started a worker with no work"
    );

    let sent = command(
        &mut socket,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "work".to_owned(),
            file: None,
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
        }),
    )
    .await;
    assert_eq!(sent["targets"][0]["kind"], "queued");
    let run: Id = serde_json::from_value(sent["targets"][0]["run"].clone()).unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    let shown = command(&mut socket, CommandCall::RunShow { run }).await;
    assert_eq!(shown["status"], "queued");
    let started = wait_for_call(&calls, &format!("/v1/workers/{computer}/start")).await;
    assert_eq!(started.authorization, "Bearer supervisor-secret");

    // The token is sealed in the database, so a restart hands the same
    // credential to the same worker without a local token file.
    let root = running.test_fields().home.root().to_path_buf();
    assert!(!root.join("state").join("workers").exists());
    running.shutdown().await;
    calls.lock().unwrap().clear();
    let restarted = start_with_worker_config(
        worker_home(&dir),
        0,
        Some(WorkerConfig::for_test(
            supervisor.clone(),
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let recreated = wait_for_call(&calls, "/v1/workers").await;
    assert_eq!(
        recreated.body.expect("the recreated worker body")["token"],
        json!(first_token),
        "a restart reuses the sealed Worker token"
    );
    let mut socket = open_socket(&restarted.url(), &token).await;
    let sent = command(
        &mut socket,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "wake the restored worker".to_owned(),
            file: None,
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
        }),
    )
    .await;
    assert_eq!(sent["targets"][0]["kind"], "queued");
    wait_for_call(&calls, &format!("/v1/workers/{computer}/start")).await;
    socket.close(None).await.unwrap();
    restarted.shutdown().await;
    _provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_removed_outside_the_manager_is_created_again() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(true).await;
    let running = start_with_worker_config(
        worker_home(&dir),
        0,
        Some(WorkerConfig::for_test(
            supervisor,
            "supervisor-secret",
            true,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let invite = running.invite.clone().expect("a fresh Space invites");
    let secret = invite.split_once('#').unwrap().1;
    let session: Value = reqwest::Client::new()
        .post(format!("{}/api/join", running.url()))
        .json(&json!({
            "secret": secret,
            "display_name": "Ada",
            "password": "correct horse battery",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running.url(), &token).await;

    command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Worker".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;

    // The first start is refused, as when the container was removed while the
    // Space was running. The manager forgets its provisioning and creates the
    // worker again before starting it.
    tokio::time::timeout(
        Duration::from_secs(5),
        gates.first_create_received.notified(),
    )
    .await
    .expect("the Space created the worker");
    let created = wait_for_call(&calls, "/v1/workers").await;
    assert_eq!(created.authorization, "Bearer supervisor-secret");
    let computer = created.body.as_ref().unwrap()["computer"].clone();
    let expected = computer.as_str().unwrap().to_owned();
    let computer_id: Id = expected.parse().unwrap();
    let first_token = created.body.as_ref().unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    gates.release_first_create.notify_one();
    tokio::time::timeout(
        Duration::from_secs(5),
        gates.first_create_handled.notified(),
    )
    .await
    .expect("the first Worker create answered");
    // Make the recorded token unusable before the manager re-creates the
    // worker. The retry must replace it instead of failing on create_new.
    let database = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        running.server_home().join("db/neha.sqlite3").display()
    ))
    .await
    .unwrap();
    let deleted = sqlx::query("DELETE FROM space_secrets WHERE name = ?")
        .bind(format!("worker:{computer_id}"))
        .execute(&database)
        .await
        .unwrap();
    assert_eq!(
        deleted.rows_affected(),
        1,
        "the stored Worker token was deleted"
    );
    database.close().await;
    tokio::time::timeout(
        Duration::from_secs(5),
        gates.first_start_received.notified(),
    )
    .await
    .expect("the Space started the worker");
    gates.release_first_start.notify_one();
    tokio::time::timeout(Duration::from_secs(5), gates.second_created.notified())
        .await
        .expect("the Space created the worker again");
    let second = calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| call.path == "/v1/workers")
        .nth(1)
        .cloned()
        .unwrap();
    let second_token = second.body.as_ref().unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        !second_token.is_empty(),
        "the retried worker got an empty token"
    );
    assert_ne!(
        second_token, first_token,
        "the deleted Worker token was replaced"
    );
    let read_again = running
        .test_fields()
        .secrets
        .worker_token(computer_id)
        .await
        .unwrap();
    assert_eq!(
        read_again, second_token,
        "the stored Worker token is stable"
    );

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn desktops_have_a_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task) = fake_supervisor().await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let workspaces_root = running.test_fields().home.root().join("workspaces");
    std::fs::remove_dir_all(&workspaces_root).unwrap();
    assert!(!workspaces_root.exists());

    let capabilities = command(&mut socket, CommandCall::ComputerCapabilities).await;
    assert_eq!(
        capabilities,
        json!({
            "desktops": true,
            "limit": 3,
            "used": 0,
            "space_limit": 10,
            "space_used": 0,
            "always_on": false,
        })
    );
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Work".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    assert_eq!(created["asleep"], true);
    let workspace = running.test_fields().home.workspace_dir(computer);
    assert!(!workspace.exists());
    let created_worker = wait_for_call(&calls, "/v1/workers").await;
    assert_eq!(created_worker.epoch, "0");
    let capabilities = command(&mut socket, CommandCall::ComputerCapabilities).await;
    assert_eq!(capabilities["used"], 1);
    let listed = command(&mut socket, CommandCall::ComputerList).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["asleep"], true);
    // Wake before the manager has created the worker: the hold makes the
    // manager create and start it, so the command itself cannot race a start
    // of a container that does not exist yet.
    let woken = command(&mut socket, CommandCall::ComputerWake { computer }).await;
    assert_eq!(woken["computer"]["starting"], true);
    assert_eq!(woken["computer"]["asleep"], false);
    wait_for_call(&calls, &format!("/v1/workers/{computer}/start")).await;
    let started = calls
        .lock()
        .unwrap()
        .iter()
        .find(|call| call.path == format!("/v1/workers/{computer}/start"))
        .cloned()
        .unwrap();
    assert_eq!(started.epoch, "0");
    assert!(started.query.is_empty());

    let stopped = command(&mut socket, CommandCall::ComputerStop { computer }).await;
    assert_eq!(stopped["computer"]["asleep"], true);
    wait_for_call(&calls, &format!("/v1/workers/{computer}/stop")).await;

    let reset = command(&mut socket, CommandCall::ComputerReset { computer }).await;
    assert_eq!(reset["computer"], json!(computer));
    let reset_calls: Vec<Call> = calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| call.path == format!("/v1/workers/{computer}/reset"))
        .cloned()
        .collect();
    assert_eq!(
        reset_calls.len(),
        3,
        "reset reads its generation, is accepted, and is polled"
    );
    assert!(
        reset_calls[0].epoch.is_empty(),
        "the preflight read has no epoch"
    );
    assert_eq!(reset_calls[1].epoch, "0");
    assert!(
        reset_calls[2].epoch.is_empty(),
        "status reads carry no epoch"
    );
    assert!(!workspaces_root.exists());

    let deleted = command(&mut socket, CommandCall::ComputerDelete { computer }).await;
    assert_eq!(deleted["computer"], json!(computer));
    wait_for_call(&calls, &format!("/v1/workers/{computer}")).await;
    assert!(
        calls
            .lock()
            .unwrap()
            .iter()
            .any(|call| call.path == format!("/v1/workers/{computer}")),
        "the Space did not delete the worker"
    );
    let deleted_worker = calls
        .lock()
        .unwrap()
        .iter()
        .find(|call| call.path == format!("/v1/workers/{computer}"))
        .cloned()
        .unwrap();
    assert_eq!(deleted_worker.epoch, "0");
    assert!(deleted_worker.query.is_empty());
    let listed = command(&mut socket, CommandCall::ComputerList).await;
    assert!(listed.as_array().unwrap().is_empty());
    assert!(!workspace.exists());
    assert!(!workspaces_root.exists());

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn worker_bot_create_failures_leave_the_workspace_parent_absent() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task) = fake_supervisor().await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let workspaces = running.test_fields().home.root().join("workspaces");
    std::fs::remove_dir_all(&workspaces).unwrap();
    let create = || {
        CommandCall::BotCreate(BotCreate {
            name: "Scout".to_owned(),
            computer: Some(BotComputer::Hosted),
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        })
    };

    running
        .test_fields()
        .store
        .refuse_next_append_matching_for_test("");
    assert!(try_command(&mut socket, create()).await.is_err());
    assert!(!workspaces.exists());

    let command_id = Id::new();
    let first = command_with_id(&mut socket, command_id, create()).await;
    let replay = command_with_id(&mut socket, command_id, create()).await;
    assert_eq!(replay, first);
    assert!(!workspaces.exists());

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_reset_result_keeps_the_computer_reserved() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task, _gates) =
        fake_supervisor_with_reset(false, "invalid-after-post").await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Reserved".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();

    assert!(
        try_command(&mut socket, CommandCall::ComputerReset { computer },)
            .await
            .is_err()
    );
    assert!(
        running
            .test_fields()
            .state
            .lock()
            .unwrap()
            .is_resetting(computer),
        "an unknown Supervisor result must keep Runs out"
    );
    assert_eq!(
        try_command(&mut socket, CommandCall::ComputerReset { computer },).await,
        Err(ErrorCode::Conflict)
    );

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reset_post_502_is_confirmed_by_manager_coordination() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task, _gates) =
        fake_supervisor_with_reset(false, "post-502-then-complete").await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Landed".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();

    assert!(
        try_command(&mut socket, CommandCall::ComputerReset { computer },)
            .await
            .is_err()
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while running
        .test_fields()
        .state
        .lock()
        .unwrap()
        .is_resetting(computer)
    {
        assert!(
            Instant::now() < deadline,
            "the manager did not confirm reset"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_delete_during_reset_keeps_manager_coordination() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task, _gates) =
        fake_supervisor_with_reset(false, "invalid-then-complete-delete-conflict").await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Delete Retry".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();

    assert!(
        try_command(&mut socket, CommandCall::ComputerReset { computer },)
            .await
            .is_err()
    );
    let deleted = try_command(&mut socket, CommandCall::ComputerDelete { computer }).await;
    assert!(deleted.is_err());
    assert!(
        running
            .test_fields()
            .state
            .lock()
            .unwrap()
            .computers
            .contains_key(&computer),
        "a failed delete keeps the Computer"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while running
        .test_fields()
        .state
        .lock()
        .unwrap()
        .is_resetting(computer)
    {
        assert!(Instant::now() < deadline, "reset tracking was lost");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    command(&mut socket, CommandCall::ComputerDelete { computer }).await;

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delete_append_failure_does_not_leave_a_dead_reset_mark() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task, _gates) =
        fake_supervisor_with_reset(false, "invalid-after-post").await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Append Retry".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    assert!(
        try_command(&mut socket, CommandCall::ComputerReset { computer },)
            .await
            .is_err()
    );

    running
        .test_fields()
        .store
        .refuse_next_append_matching_for_test("");
    assert!(
        try_command(&mut socket, CommandCall::ComputerDelete { computer })
            .await
            .is_err()
    );
    assert!(
        running
            .test_fields()
            .state
            .lock()
            .unwrap()
            .computers
            .contains_key(&computer),
        "the failed append leaves the Computer record"
    );
    assert!(
        !running
            .test_fields()
            .state
            .lock()
            .unwrap()
            .is_resetting(computer),
        "remote deletion clears the reset mark with its tracking"
    );
    command(&mut socket, CommandCall::ComputerDelete { computer }).await;

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_manager_does_not_release_a_foreground_reset_while_its_post_is_pending() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task, gates) =
        fake_supervisor_with_reset(false, "retry-then-delayed").await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Foreground".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    let reset =
        tokio::spawn(
            async move { command(&mut socket, CommandCall::ComputerReset { computer }).await },
        );

    tokio::time::timeout(Duration::from_secs(5), gates.reset_post_received.notified())
        .await
        .expect("the reset POST reached the Supervisor");
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(
        running
            .test_fields()
            .state
            .lock()
            .unwrap()
            .is_resetting(computer),
        "the manager must not judge a foreground-owned POST lost"
    );
    gates.release_reset_post.notify_one();
    reset.await.expect("the reset finishes");
    assert!(
        !running
            .test_fields()
            .state
            .lock()
            .unwrap()
            .is_resetting(computer)
    );

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_manager_recovers_an_unknown_reset_result() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task, _gates) =
        fake_supervisor_with_reset(false, "invalid-then-complete").await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Recover".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();

    assert!(
        try_command(&mut socket, CommandCall::ComputerReset { computer })
            .await
            .is_err()
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while running
        .test_fields()
        .state
        .lock()
        .unwrap()
        .is_resetting(computer)
    {
        assert!(
            Instant::now() < deadline,
            "the manager did not recover reset"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    command(&mut socket, CommandCall::ComputerReset { computer }).await;

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_manager_wakes_a_queued_run_after_reset_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, supervisor_task, _gates) =
        fake_supervisor_with_reset(false, "invalid-then-complete").await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let (provider, provider_task) = fake_tool_provider().await;
    command(
        &mut socket,
        CommandCall::ProviderAdd(neha::surface::ProviderAdd {
            selected_models: Vec::new(),
            declarations: Vec::new(),
            metadata_vendor: None,
            protocol: neha::surface::ProviderProtocol::ChatCompletions,
            base_url: provider,
            api_key: "sk-test".to_owned(),
            models: vec![neha::surface::ModelSpec {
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
        }),
    )
    .await;
    let bot = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(bot["computer"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let created = wait_for_call(&calls, "/v1/workers").await;
    let token = created.body.as_ref().unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut device = connect_worker_channel(&running, &token, computer).await;
    assert!(matches!(
        next_device_frame(&mut device).await,
        neha_computer::channel::HostFrame::Welcome
    ));
    wait_worker_online(&mut socket, computer).await;

    assert!(
        try_command(&mut socket, CommandCall::ComputerReset { computer },)
            .await
            .is_err()
    );
    let sent = command(
        &mut socket,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "dispatch after reset".to_owned(),
            file: None,
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
        }),
    )
    .await;
    let run: Id = serde_json::from_value(sent["targets"][0]["run"].clone()).unwrap();
    assert_eq!(sent["targets"][0]["kind"], "queued");
    assert!(
        tokio::time::timeout(Duration::from_millis(150), next_device_frame(&mut device))
            .await
            .is_err(),
        "the Run must not reach the Worker while reset is unresolved"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while running
        .test_fields()
        .state
        .lock()
        .unwrap()
        .is_resetting(computer)
    {
        assert!(
            Instant::now() < deadline,
            "the manager did not recover reset"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let frame = tokio::time::timeout(Duration::from_secs(5), next_device_frame(&mut device))
        .await
        .expect("the recovered reset wakes the queued Run");
    assert!(matches!(
        frame,
        neha_computer::channel::HostFrame::Action { .. }
    ));
    let shown = command(&mut socket, CommandCall::RunShow { run }).await;
    assert_eq!(shown["status"], "running");

    device.close(None).await.ok();
    provider_task.abort();
    supervisor_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_reset_can_be_retried_after_the_mark_is_released() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task, _gates) =
        fake_supervisor_with_reset(false, "none-then-complete").await;
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        false,
        Duration::from_secs(3600),
    )
    .with_reset_lost_window(Duration::from_millis(50));
    let (running, mut socket) = worker_owner_with_config(&dir, config).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Retry".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();

    assert!(
        try_command(&mut socket, CommandCall::ComputerReset { computer })
            .await
            .is_err()
    );
    assert!(
        !running
            .test_fields()
            .state
            .lock()
            .unwrap()
            .is_resetting(computer),
        "a reset the Supervisor lost releases the Computer"
    );
    command(&mut socket, CommandCall::ComputerReset { computer }).await;

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_desktop_with_a_bot_is_not_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task) = fake_supervisor().await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;

    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Work".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            name: "Scout".to_owned(),
            computer: Some(BotComputer::Id(computer)),
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;

    let error = try_command(&mut socket, CommandCall::ComputerDelete { computer })
        .await
        .expect_err("a Desktop with a Bot cannot be deleted");
    assert_eq!(error, ErrorCode::InvalidArgument);
    let bots = command(&mut socket, CommandCall::BotList).await;
    assert_eq!(bots.as_array().unwrap().len(), 1);

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn capabilities_report_a_space_that_keeps_desktops_awake() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task) = fake_supervisor().await;
    let (running, mut socket) = worker_owner_with(&dir, supervisor, (3, 10), true).await;

    let capabilities = command(&mut socket, CommandCall::ComputerCapabilities).await;
    assert_eq!(
        capabilities,
        json!({
            "desktops": true,
            "limit": 3,
            "used": 0,
            "space_limit": 10,
            "space_used": 0,
            "always_on": true,
        })
    );

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn desktop_quotas_are_a_space_setting() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task) = fake_supervisor().await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;

    let updated = command(
        &mut socket,
        CommandCall::SpaceQuotasUpdate {
            desktops_per_user: 1,
            desktops_per_space: 2,
        },
    )
    .await;
    assert_eq!(updated["desktops_per_user"], 1);
    assert_eq!(updated["desktops_per_space"], 2);

    let capabilities = command(&mut socket, CommandCall::ComputerCapabilities).await;
    assert_eq!(
        capabilities,
        json!({
            "desktops": true,
            "limit": 1,
            "used": 0,
            "space_limit": 2,
            "space_used": 0,
            "always_on": false,
        })
    );

    command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "One".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let capabilities = command(&mut socket, CommandCall::ComputerCapabilities).await;
    assert_eq!(capabilities["used"], 1);
    assert_eq!(capabilities["space_used"], 1);

    let error = try_command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Two".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await
    .expect_err("the per-User quota refuses another Desktop");
    assert_eq!(error, ErrorCode::Quota);
    let error = try_command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            name: "Scout".to_owned(),
            computer: Some(BotComputer::Hosted),
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await
    .expect_err("a Hosted Bot's Desktop keeps the same quota");
    assert_eq!(error, ErrorCode::Quota);

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_admin_changes_desktop_quotas() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task) = fake_supervisor().await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;

    let invitation = command(&mut socket, CommandCall::InvitationCreate).await;
    let secret = invitation["secret"].as_str().unwrap();
    let session: Value = reqwest::Client::new()
        .post(format!("{}/api/join", running.url()))
        .json(&json!({
            "secret": secret,
            "display_name": "Eve",
            "password": "correct horse battery",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let member_token = session["token"].as_str().unwrap().to_owned();
    let mut member = open_socket(&running.url(), &member_token).await;
    let error = try_command(
        &mut member,
        CommandCall::SpaceQuotasUpdate {
            desktops_per_user: 1,
            desktops_per_space: 2,
        },
    )
    .await
    .expect_err("a Member cannot change the Space's quotas");
    assert_eq!(error, ErrorCode::Forbidden);
    member.close(None).await.unwrap();

    for (desktops_per_user, desktops_per_space) in [(0, 2), (3, 2)] {
        let error = try_command(
            &mut socket,
            CommandCall::SpaceQuotasUpdate {
                desktops_per_user,
                desktops_per_space,
            },
        )
        .await
        .expect_err("the quotas must be positive and ordered");
        assert_eq!(error, ErrorCode::InvalidArgument);
    }

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn desktop_space_quota_counts_every_user() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task) = fake_supervisor().await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    command(
        &mut socket,
        CommandCall::SpaceQuotasUpdate {
            desktops_per_user: 1,
            desktops_per_space: 1,
        },
    )
    .await;
    command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "One".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;

    let mut member = join_member(&running, &mut socket, "Eve").await;
    let error = try_command(
        &mut member,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Two".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await
    .expect_err("the per-Space quota counts another User's Desktop");
    assert_eq!(error, ErrorCode::Quota);

    let capabilities = command(&mut socket, CommandCall::ComputerCapabilities).await;
    assert_eq!(capabilities["limit"], 1);
    assert_eq!(capabilities["space_limit"], 1);
    assert_eq!(capabilities["used"], 1);
    assert_eq!(capabilities["space_used"], 1);
    let capabilities = command(&mut member, CommandCall::ComputerCapabilities).await;
    assert_eq!(capabilities["limit"], 1);
    assert_eq!(capabilities["space_limit"], 1);
    assert_eq!(capabilities["used"], 0);
    assert_eq!(capabilities["space_used"], 1);
    member.close(None).await.unwrap();

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn admin_inventory_lists_every_managed_computer() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task) = fake_supervisor().await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;

    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Ada Box".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let ada_box: Id = serde_json::from_value(created["id"].clone()).unwrap();
    let bot = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            name: "Scout".to_owned(),
            computer: Some(BotComputer::Id(ada_box)),
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let scout: Id = serde_json::from_value(bot["bot"]["id"].clone()).unwrap();
    let bot = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            name: "Ada Home".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let home: Id = serde_json::from_value(bot["bot"]["id"].clone()).unwrap();

    let mut eve = join_member(&running, &mut socket, "Eve").await;
    let created = command(
        &mut eve,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Eve Box".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let eve_box: Id = serde_json::from_value(created["id"].clone()).unwrap();
    let bot = command(
        &mut eve,
        CommandCall::BotCreate(BotCreate {
            name: "Quill".to_owned(),
            computer: Some(BotComputer::Id(eve_box)),
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let quill: Id = serde_json::from_value(bot["bot"]["id"].clone()).unwrap();

    // A Local Computer is not a managed Desktop and never enters the Admin's
    // inventory, even when its owner administers the Space.
    let owner = running
        .test_fields()
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("the Space has an Owner")
        .id;
    let local = neha_space::ComputerView {
        id: Id::new(),
        owner,
        kind: "local".to_owned(),
        online: true,
        workspace: "/local".to_owned(),
        name: "Laptop".to_owned(),
        sharing: neha::record::ComputerSharing::Shared,
        space: false,
        screen: false,
        supports_local_viewing: false,
        supports_local_control: false,
        screen_viewers: None,
        app_control: false,
        permissions: vec![],
        asleep: false,
        starting: false,
        supports_grants: true,
        supports_full_access: true,
        supports_cwd: true,
        path_style: Default::default(),
        sandboxed: None,
    };
    running
        .test_fields()
        .state
        .lock()
        .unwrap()
        .computers
        .insert(local.id, local.clone());

    let inventory = command(&mut socket, CommandCall::ComputerAdminInventory).await;
    let rows = inventory["computers"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    let row = |name: &str| {
        rows.iter()
            .find(|row| row["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in the inventory"))
    };
    let ada_box = row("Ada Box");
    assert_eq!(ada_box["owner_name"], "Ada");
    assert_eq!(ada_box["bots"], json!([{"id": scout, "name": "Scout"}]));
    assert!(ada_box.get("workspace").is_none());
    let space_row = rows
        .iter()
        .find(|row| row["space"] == true)
        .expect("the owner's Space Computer is listed");
    assert_eq!(space_row["owner_name"], "Ada");
    assert_eq!(space_row["bots"], json!([{"id": home, "name": "Ada Home"}]));
    let eve_box = row("Eve Box");
    assert_eq!(eve_box["owner_name"], "Eve");
    assert_eq!(eve_box["bots"], json!([{"id": quill, "name": "Quill"}]));
    assert!(rows.iter().all(|row| row["name"] != "Laptop"));
    let error = try_command(&mut eve, CommandCall::ComputerAdminInventory)
        .await
        .expect_err("a Member cannot read the inventory");
    assert_eq!(error, ErrorCode::Forbidden);
    let error = try_command(
        &mut socket,
        CommandCall::ComputerAdminStop { computer: local.id },
    )
    .await
    .expect_err("a Local Computer runs no worker");
    assert_eq!(error, ErrorCode::InvalidArgument);

    eve.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_admin_force_stops_another_users_desktop() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task) = fake_supervisor().await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let (mut eve, eve_token) = join_member_with_token(&running, &mut socket, "Eve").await;
    let created = command(
        &mut eve,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Eve Box".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    let bot = command(
        &mut eve,
        CommandCall::BotCreate(BotCreate {
            name: "Quill".to_owned(),
            computer: Some(BotComputer::Id(computer)),
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(bot["bot"]["id"].clone()).unwrap();
    let mut watcher = open_viewer(&running, bot, &eve_token).await;
    wait_for_watcher(&running).await;

    command(&mut eve, CommandCall::ComputerWake { computer }).await;
    wait_for_call(&calls, &format!("/v1/workers/{computer}/start")).await;
    let error = try_command(&mut eve, CommandCall::ComputerStop { computer })
        .await
        .expect_err("a watcher protects the Desktop from its owner's Stop");
    assert_eq!(error, ErrorCode::InvalidArgument);
    let stopped = command(&mut socket, CommandCall::ComputerAdminStop { computer }).await;
    assert_eq!(stopped["computer"]["asleep"], true);
    wait_for_call(&calls, &format!("/v1/workers/{computer}/stop")).await;

    let error = try_command(&mut eve, CommandCall::ComputerAdminStop { computer })
        .await
        .expect_err("a Member cannot force-stop a Desktop");
    assert_eq!(error, ErrorCode::Forbidden);

    watcher.close(None).await.unwrap();
    eve.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wake_after_a_forced_stop_reconciles_the_worker_before_starting_it() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task) = fake_supervisor().await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Ada Box".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();

    command(&mut socket, CommandCall::ComputerWake { computer }).await;
    wait_for_call(&calls, &format!("/v1/workers/{computer}/start")).await;

    // The forced stop reaches the runtime directly, so the manager's own view
    // of the worker is stale until the next wake.
    command(&mut socket, CommandCall::ComputerAdminStop { computer }).await;
    wait_for_call(&calls, &format!("/v1/workers/{computer}/stop")).await;
    let before_wake = calls.lock().unwrap().len();

    command(&mut socket, CommandCall::ComputerWake { computer }).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let (starts, reconciled) = {
            let calls = calls.lock().unwrap();
            let starts = calls
                .iter()
                .filter(|call| call.path == format!("/v1/workers/{computer}/start"))
                .count();
            let reconciled = calls[before_wake..]
                .iter()
                .any(|call| call.path == "/v1/workers");
            (starts, reconciled)
        };
        if starts >= 2 {
            assert!(
                reconciled,
                "the Supervisor was not asked to reconcile the stopped Worker"
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the Worker was not woken again"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn admin_force_stop_respects_always_on() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task) = fake_supervisor().await;
    let (running, mut socket) = worker_owner_with(&dir, supervisor, (3, 10), true).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Always On".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();

    let error = try_command(&mut socket, CommandCall::ComputerAdminStop { computer })
        .await
        .expect_err("an always-on Space refuses a forced stop");
    assert_eq!(error, ErrorCode::InvalidArgument);

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn desktops_can_be_renamed() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task) = fake_supervisor().await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;

    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Work".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    let renamed = command(
        &mut socket,
        CommandCall::ComputerRename {
            computer,
            name: "  Work 2  ".to_owned(),
        },
    )
    .await;
    assert_eq!(renamed["name"], "Work 2");
    let listed = command(&mut socket, CommandCall::ComputerList).await;
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|known| known["id"] == json!(computer) && known["name"] == "Work 2")
    );

    let error = try_command(
        &mut socket,
        CommandCall::ComputerRename {
            computer,
            name: "   ".to_owned(),
        },
    )
    .await
    .expect_err("a Desktop needs a name");
    assert_eq!(error, ErrorCode::InvalidArgument);

    let error = try_command(
        &mut socket,
        CommandCall::ComputerRename {
            computer,
            name: "x".repeat(65),
        },
    )
    .await
    .expect_err("a Desktop name has a length limit");
    assert_eq!(error, ErrorCode::InvalidArgument);
    let error = try_command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "x".repeat(65),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await
    .expect_err("a Computer name has a length limit");
    assert_eq!(error, ErrorCode::InvalidArgument);

    // Another User cannot rename a Desktop they do not own.
    let invitation = command(&mut socket, CommandCall::InvitationCreate).await;
    let secret = invitation["secret"].as_str().unwrap();
    let session: Value = reqwest::Client::new()
        .post(format!("{}/api/join", running.url()))
        .json(&json!({
            "secret": secret,
            "display_name": "Eve",
            "password": "correct horse battery",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let member_token = session["token"].as_str().unwrap().to_owned();
    let mut member = open_socket(&running.url(), &member_token).await;
    let error = try_command(
        &mut member,
        CommandCall::ComputerRename {
            computer,
            name: "Mine".to_owned(),
        },
    )
    .await
    .expect_err("another User cannot rename the Desktop");
    assert_eq!(error, ErrorCode::NotFound);
    member.close(None).await.unwrap();

    // Only a Hosted Computer is renamed.
    let owner = running
        .test_fields()
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("the Space has an Owner")
        .id;
    let local = neha_space::ComputerView {
        id: Id::new(),
        owner,
        kind: "local".to_owned(),
        online: true,
        workspace: "/local".to_owned(),
        name: "Laptop".to_owned(),
        sharing: neha::record::ComputerSharing::Shared,
        space: false,
        screen: false,
        supports_local_viewing: false,
        supports_local_control: false,
        screen_viewers: None,
        app_control: false,
        permissions: vec![],
        asleep: false,
        starting: false,
        supports_grants: true,
        supports_full_access: true,
        supports_cwd: true,
        path_style: Default::default(),
        sandboxed: None,
    };
    running
        .test_fields()
        .state
        .lock()
        .unwrap()
        .computers
        .insert(local.id, local.clone());
    let error = try_command(
        &mut socket,
        CommandCall::ComputerRename {
            computer: local.id,
            name: "Laptop 2".to_owned(),
        },
    )
    .await
    .expect_err("a Local Computer is not renamed");
    assert_eq!(error, ErrorCode::InvalidArgument);

    // A Space Computer has no name of its own to change.
    let bot = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let space: Id = serde_json::from_value(bot["computer"]["id"].clone()).unwrap();
    let error = try_command(
        &mut socket,
        CommandCall::ComputerRename {
            computer: space,
            name: "Space".to_owned(),
        },
    )
    .await
    .expect_err("the Space Computer cannot be renamed");
    assert_eq!(error, ErrorCode::InvalidArgument);

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn desktop_quota_refuses_the_next_desktop() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task) = fake_supervisor().await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (1, 2)).await;

    command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "One".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let error = try_command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Two".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await
    .expect_err("the per-User Desktop quota is full");
    assert_eq!(error, ErrorCode::Quota);

    // Creating a Bot on a fresh Hosted Computer makes the same Desktop and
    // must not bypass the quota.
    let error = try_command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            name: "Scout".to_owned(),
            computer: Some(BotComputer::Hosted),
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await
    .expect_err("a Bot cannot bypass the Desktop quota");
    assert_eq!(error, ErrorCode::Quota);

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_process_local_space_has_no_desktops() {
    let dir = tempfile::tempdir().unwrap();
    let running = start_with_worker_config(worker_home(&dir), 0, None)
        .await
        .unwrap();
    let invite = running.invite.clone().expect("a fresh Space invites");
    let secret = invite.split_once('#').unwrap().1;
    let session: Value = reqwest::Client::new()
        .post(format!("{}/api/join", running.url()))
        .json(&json!({
            "secret": secret,
            "display_name": "Ada",
            "password": "correct horse battery",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running.url(), &token).await;

    let capabilities = command(&mut socket, CommandCall::ComputerCapabilities).await;
    assert_eq!(
        capabilities,
        json!({
            "desktops": false,
            "limit": 0,
            "used": 0,
            "space_limit": 0,
            "space_used": 0,
            "always_on": false,
        })
    );
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Work".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    let capabilities = command(&mut socket, CommandCall::ComputerCapabilities).await;
    assert_eq!(
        capabilities,
        json!({
            "desktops": false,
            "limit": 0,
            "used": 0,
            "space_limit": 0,
            "space_used": 0,
            "always_on": false,
        })
    );
    // An Admin may record quotas, but a Space without workers has no Desktop
    // that could use them.
    let updated = command(
        &mut socket,
        CommandCall::SpaceQuotasUpdate {
            desktops_per_user: 2,
            desktops_per_space: 4,
        },
    )
    .await;
    assert_eq!(updated["desktops_per_space"], 4);
    let capabilities = command(&mut socket, CommandCall::ComputerCapabilities).await;
    assert_eq!(capabilities["space_limit"], 0);
    assert_eq!(capabilities["space_used"], 0);
    let error = try_command(&mut socket, CommandCall::ComputerWake { computer })
        .await
        .expect_err("a process-local Space has no worker to wake");
    assert_eq!(error, ErrorCode::InvalidArgument);
    let inventory = command(&mut socket, CommandCall::ComputerAdminInventory).await;
    assert_eq!(inventory, json!({"computers": []}));
    let error = try_command(&mut socket, CommandCall::ComputerAdminStop { computer })
        .await
        .expect_err("a process-local Space has no worker to stop");
    assert_eq!(error, ErrorCode::InvalidArgument);

    running.shutdown().await;
}

async fn wait_for_call(calls: &Arc<Mutex<Vec<Call>>>, path: &str) -> Call {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(call) = calls.lock().unwrap().iter().find(|call| call.path == path) {
            return call.clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the Space did not call {path}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
#[tokio::test(flavor = "multi_thread")]
async fn an_idle_worker_stops_without_work() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task) = fake_supervisor().await;
    let running = start_with_worker_config(
        worker_home(&dir),
        0,
        Some(WorkerConfig::for_test(
            supervisor,
            "supervisor-secret",
            false,
            Duration::ZERO,
        )),
    )
    .await
    .unwrap();
    let invite = running.invite.clone().expect("a fresh Space invites");
    let secret = invite.split_once('#').unwrap().1;
    let session: Value = reqwest::Client::new()
        .post(format!("{}/api/join", running.url()))
        .json(&json!({
            "secret": secret,
            "display_name": "Ada",
            "password": "correct horse battery",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running.url(), &token).await;

    let computer = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Worker".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(computer["id"].clone()).unwrap();
    let _created = wait_for_call(&calls, "/v1/workers").await;
    let stopped = wait_for_call(&calls, &format!("/v1/workers/{computer}/stop")).await;
    assert_eq!(stopped.authorization, "Bearer supervisor-secret");
    assert!(
        !calls
            .lock()
            .unwrap()
            .iter()
            .any(|call| call.path.ends_with("/start")),
        "an idle worker was started"
    );

    // A stopped worker is no longer running. The manager updates its gauge on
    // the next tick, so give it one tick rather than reading at the same moment.
    let deadline = Instant::now() + Duration::from_secs(3);
    while running.workers_running() != 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        running.workers_running(),
        0,
        "a stopped worker is not running"
    );

    running.shutdown().await;
}
