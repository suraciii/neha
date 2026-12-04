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
}

async fn fake_supervisor_with(
    fail_first_start: bool,
) -> (
    String,
    Arc<Mutex<Vec<Call>>>,
    tokio::task::JoinHandle<()>,
    StartGates,
) {
    use axum::Json;
    use axum::Router;
    use axum::routing::{delete, post};

    let calls = Arc::new(Mutex::new(Vec::new()));
    let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let recorded = Arc::clone(&calls);
    let second = Arc::clone(&calls);
    let deleted = Arc::clone(&calls);
    let starts_for_action = Arc::clone(&starts);
    let creates = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let creates_for_create = Arc::clone(&creates);
    let gates = StartGates {
        first_create_received: Arc::new(tokio::sync::Notify::new()),
        release_first_create: Arc::new(tokio::sync::Notify::new()),
        first_create_handled: Arc::new(tokio::sync::Notify::new()),
        first_start_received: Arc::new(tokio::sync::Notify::new()),
        release_first_start: Arc::new(tokio::sync::Notify::new()),
        second_created: Arc::new(tokio::sync::Notify::new()),
    };
    let gates_for_create = gates.clone();
    let gates_for_action = gates.clone();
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
                      headers: axum::http::HeaderMap| {
                    let recorded = Arc::clone(&deleted);
                    async move {
                        recorded.lock().unwrap().push(Call {
                            path: format!("/v1/workers/{computer}"),
                            authorization: headers
                                .get("authorization")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned(),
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
    assert!(workspace.is_dir());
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

    let stopped = command(&mut socket, CommandCall::ComputerStop { computer }).await;
    assert_eq!(stopped["computer"]["asleep"], true);
    wait_for_call(&calls, &format!("/v1/workers/{computer}/stop")).await;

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
    let listed = command(&mut socket, CommandCall::ComputerList).await;
    assert!(listed.as_array().unwrap().is_empty());
    assert!(!workspace.exists());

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
