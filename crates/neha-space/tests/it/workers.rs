//! Worker-backed Hosted Computers: the Space's provisioning calls.
//!
//! A fake Supervisor records the calls the Space makes. A real worker is not
//! started here: the worker channel and its tool execution are the
//! container-deployment test, and this test proves the control-plane order.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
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
use neha_space::workers::{DrainCode, WorkerConfig};

use crate::next_frame;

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
    open_socket_with(url, token, &[]).await
}

/// Opens a client socket that declares which capabilities it uses.
async fn open_socket_with(url: &str, token: &str, capabilities: &[&str]) -> Socket {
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
                capabilities: capabilities
                    .iter()
                    .map(|capability| (*capability).to_owned())
                    .collect(),
                time_zone: None,
                release: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let _ = next_frame(&mut socket, None).await;
    socket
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
        match next_frame(socket, None).await {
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
    try_command_with_id(socket, Id::new(), command).await
}

async fn try_command_with_id(
    socket: &mut Socket,
    id: Id,
    command: CommandCall,
) -> Result<Value, ErrorCode> {
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command { id, command })
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
    loop {
        match next_frame(socket, None).await {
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
    /// A start holds here before answering, keeping one Supervisor call in
    /// flight while another event is served.
    release_start: Arc<tokio::sync::Notify>,
    start_blocks: Arc<std::sync::atomic::AtomicBool>,
    /// How many starts the Supervisor answered.
    starts_answered: Arc<std::sync::atomic::AtomicUsize>,
    /// A stop waits here before answering, to keep one Supervisor call in
    /// flight while the manager reconciles the other Computers.
    release_stop: Arc<tokio::sync::Notify>,
    stop_blocks: Arc<std::sync::atomic::AtomicBool>,
    stop_fails: Arc<std::sync::atomic::AtomicBool>,
    /// How many stops the Supervisor answered.
    stops_answered: Arc<std::sync::atomic::AtomicUsize>,
    /// Computers whose create is refused, so a pass always retries it and the
    /// test can see that a reconcile pass ran.
    creates_failing: Arc<Mutex<std::collections::HashSet<String>>>,
    /// Scripted create answers per Computer: `1` answers the Local image-pull
    /// wait, `2` answers the coded pull failure, and anything else accepts.
    create_modes: Arc<Mutex<std::collections::HashMap<String, u8>>>,
    /// The Retry-After the pull-wait answer carries, in milliseconds.
    create_retry_after: Arc<std::sync::atomic::AtomicU64>,
    /// A delete waits here before answering, keeping one Supervisor call in
    /// flight while a manager pass queues behind the lifecycle lock.
    release_delete: Arc<tokio::sync::Notify>,
    delete_blocks: Arc<std::sync::atomic::AtomicBool>,
    /// A released start answers with an error, so its outcome clears the
    /// Worker's provisioning and the follow-up pass is observable.
    start_fails: Arc<std::sync::atomic::AtomicBool>,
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
        release_start: Arc::new(tokio::sync::Notify::new()),
        start_blocks: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        starts_answered: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        release_stop: Arc::new(tokio::sync::Notify::new()),
        stop_blocks: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        stop_fails: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        stops_answered: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        creates_failing: Arc::new(Mutex::new(std::collections::HashSet::new())),
        create_modes: Arc::new(Mutex::new(std::collections::HashMap::new())),
        create_retry_after: Arc::new(std::sync::atomic::AtomicU64::new(20)),
        release_delete: Arc::new(tokio::sync::Notify::new()),
        delete_blocks: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        start_fails: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let gates_for_create = gates.clone();
    let gates_for_action = gates.clone();
    let gates_for_reset_post = gates.clone();
    let gates_for_delete = gates.clone();
    let app = Router::new()
        .route(
            "/v1/workers",
            post(
                move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                    let recorded = Arc::clone(&recorded);
                    let creates = Arc::clone(&creates_for_create);
                    let gates = gates_for_create.clone();
                    async move {
                        let computer = body["computer"].as_str().unwrap_or_default().to_owned();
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
                        if gates.creates_failing.lock().unwrap().contains(&computer) {
                            return (
                                axum::http::StatusCode::BAD_GATEWAY,
                                Json(json!({"error": "create refused"})),
                            )
                                .into_response();
                        }
                        match gates.create_modes.lock().unwrap().get(&computer).copied() {
                            Some(1) => {
                                let retry_after_ms = gates
                                    .create_retry_after
                                    .load(std::sync::atomic::Ordering::SeqCst);
                                let retry_after = if retry_after_ms.is_multiple_of(1000) {
                                    (retry_after_ms / 1000).to_string()
                                } else {
                                    format!(
                                        "{}.{:03}",
                                        retry_after_ms / 1000,
                                        retry_after_ms % 1000
                                    )
                                };
                                return (
                                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                                    [(axum::http::header::RETRY_AFTER, retry_after)],
                                    Json(json!({
                                        "error": "the Worker image is being pulled",
                                        "code": "image_pulling",
                                    })),
                                )
                                    .into_response();
                            }
                            Some(2) => {
                                return (
                                    axum::http::StatusCode::BAD_GATEWAY,
                                    Json(json!({
                                        "error": "the registry refused the image",
                                        "code": "image_pull_failed",
                                    })),
                                )
                                    .into_response();
                            }
                            _ => {}
                        }
                        Json(json!({"container": "fake-worker"})).into_response()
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
                        // A stop records what the Supervisor had answered when
                        // it arrived, so a test can check that a command stop
                        // waited for an in-flight start.
                        let query = if action == "stop" {
                            format!(
                                "start_answered={}",
                                gates
                                    .starts_answered
                                    .load(std::sync::atomic::Ordering::SeqCst)
                            )
                        } else {
                            uri.query().unwrap_or_default().to_owned()
                        };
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
                            query,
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
                        if action == "start" {
                            if gates.start_blocks.load(std::sync::atomic::Ordering::SeqCst) {
                                gates.release_start.notified().await;
                            }
                            gates
                                .starts_answered
                                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            if gates.start_fails.load(std::sync::atomic::Ordering::SeqCst) {
                                return axum::http::StatusCode::BAD_GATEWAY;
                            }
                        }
                        if action == "stop" {
                            if gates.stop_blocks.load(std::sync::atomic::Ordering::SeqCst) {
                                gates.release_stop.notified().await;
                            }
                            gates
                                .stops_answered
                                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            if gates.stop_fails.load(std::sync::atomic::Ordering::SeqCst) {
                                return axum::http::StatusCode::BAD_GATEWAY;
                            }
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
                    let gates = gates_for_delete.clone();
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
                        if gates
                            .delete_blocks
                            .load(std::sync::atomic::Ordering::SeqCst)
                        {
                            gates.release_delete.notified().await;
                        }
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
                        if reset_state == "delayed-conflict" {
                            gates.reset_post_received.notify_one();
                            gates.release_reset_post.notified().await;
                            return (
                                axum::http::StatusCode::CONFLICT,
                                Json(json!({"error": "workspace is busy"})),
                            )
                                .into_response();
                        }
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
                        // A definite refusal the Space may release the
                        // Computer from: the first attempt answers a final
                        // conflict, a retry with the same command succeeds.
                        if reset_state == "conflict-then-complete"
                            && reset_attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
                        {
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
                                axum::http::StatusCode::CONFLICT,
                                Json(json!({"error": "workspace is busy"})),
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
                        if reset_state == "running-then-not-found" && generation > 0 {
                            let read =
                                reset_reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            return if read == 0 {
                                Json(json!({"state": "running", "generation": generation}))
                                    .into_response()
                            } else {
                                (
                                    axum::http::StatusCode::NOT_FOUND,
                                    Json(json!({"error": "not found"})),
                                )
                                    .into_response()
                            };
                        }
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
                            "conflict-then-complete" if generation == 0 => ("none", generation),
                            "conflict-then-complete" => ("complete", generation),
                            "post-502-then-complete" if generation == 0 => ("none", generation),
                            "post-502-then-complete" => ("complete", generation),
                            "delayed-conflict" => ("none", generation),
                            "running-forever" | "running-then-not-found" if generation == 0 => {
                                ("none", generation)
                            }
                            "running-forever" => ("running", generation),
                            _ => (reset_state, generation),
                        };
                        Json(json!({
                            "state": state,
                            "generation": generation,
                        }))
                        .into_response()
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
        post(move |_request: axum::body::Bytes| async move {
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

/// A fake Provider whose first reply calls `shell` and whose next reply is
/// text, so one approved Computer Action completes the Run.
async fn fake_tool_then_text_provider() -> (String, tokio::task::JoinHandle<()>) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;

    let tool_body = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"type\":\"function\",\"function\":{\"name\":\"shell\",\"arguments\":\"{\\\"command\\\":\\\"printf dispatched\\\"}\"}}]}}]}\n\n",
        "data: [DONE]\n\n",
    );
    let text_body = "data: {\"choices\":[{\"delta\":{\"content\":\"done\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{}}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3}}\n\n\
data: [DONE]\n\n";
    let requests = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |_request: axum::body::Bytes| {
            let requests = Arc::clone(&requests);
            async move {
                let body = match requests.fetch_add(1, Ordering::SeqCst) {
                    0 => tool_body.to_owned(),
                    _ => text_body.to_owned(),
                };
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(body))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}/v1"), task)
}

/// A fake Provider whose first reply is text and whose next reply calls
/// `shell`, so one Chat answers without a Computer and a later turn needs one.
async fn fake_text_then_tool_provider() -> (String, tokio::task::JoinHandle<()>) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;

    let text_body = "data: {\"choices\":[{\"delta\":{\"content\":\"Hello from fake\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{}}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3}}\n\n\
data: [DONE]\n\n";
    let tool_body = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"type\":\"function\",\"function\":{\"name\":\"shell\",\"arguments\":\"{\\\"command\\\":\\\"printf dispatched\\\"}\"}}]}}]}\n\n",
        "data: [DONE]\n\n",
    );
    let requests = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |_request: axum::body::Bytes| {
            let requests = Arc::clone(&requests);
            async move {
                let body = match requests.fetch_add(1, Ordering::SeqCst) {
                    0 => text_body.to_owned(),
                    1 => tool_body.to_owned(),
                    _ => text_body.to_owned(),
                };
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(body))
                    .unwrap()
            }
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
                app_control_driver: Default::default(),
                version: neha_computer::channel::CHANNEL_VERSION,
                min_version: None,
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
                supports_text_input: true,
                supports_horizontal_wheel: true,
                supports_app_scroll_target: true,
                os: Some(neha_computer::channel::PlatformOs::Linux),
                permissions: Vec::new(),
                read_isolation: None,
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

/// Returns the next startup phase a worker-backed watch is told.
async fn next_viewer_phase(viewer: &mut Socket) -> String {
    loop {
        match viewer.next().await.unwrap().unwrap() {
            Message::Text(text) => {
                let value: Value = serde_json::from_str(text.as_str()).unwrap();
                if value.get("type") == Some(&json!("phase")) {
                    return value["phase"]
                        .as_str()
                        .expect("a phase frame names its phase")
                        .to_owned();
                }
            }
            Message::Binary(bytes) => panic!("a watch received a picture, not a phase: {bytes:?}"),
            _ => continue,
        }
    }
}

/// Returns the next non-phase text frame a watch is sent.
async fn next_viewer_text(viewer: &mut Socket) -> Value {
    loop {
        match viewer.next().await.unwrap().unwrap() {
            Message::Text(text) => {
                let value: Value = serde_json::from_str(text.as_str()).unwrap();
                if value.get("type") == Some(&json!("phase")) {
                    continue;
                }
                return value;
            }
            Message::Binary(bytes) => panic!("a watch received a picture, not words: {bytes:?}"),
            _ => continue,
        }
    }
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

async fn wait_worker_offline(socket: &mut Socket, computer: Id) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let listed = command(socket, CommandCall::ComputerList).await;
            if listed.as_array().is_some_and(|computers| {
                computers.iter().any(|computer_view| {
                    computer_view["id"] == json!(computer)
                        && computer_view["online"] == json!(false)
                })
            }) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the Worker channel is offline");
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
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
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
    let _ = owner;
    let session = neha_space::test_support::server::sign_in(running, name).await;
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
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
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
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let owner: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let mut socket = open_socket(&running.url(), &token).await;

    let (provider, _provider_task) = fake_text_then_tool_provider().await;
    command(
        &mut socket,
        CommandCall::ProviderAdd(neha::surface::ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            metadata_vendor: None,
            protocol: neha::surface::ProviderProtocol::ChatCompletions,
            base_url: provider,
            api_key: "sk-test".to_owned(),
            declarations: vec![neha::surface::ModelDeclaration {
                name: "test-model".to_owned(),
                overrides: neha::surface::ModelOverrides::default(),
            }],
            default_model: Some("test-model".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            personal: false,
        }),
    )
    .await;

    let bot = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            description: None,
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

    // A textual Run needs no Computer: it answers without provisioning or
    // waking the Worker.
    let chat_run = MessageSend {
        chat,
        text: "hello".to_owned(),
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
    };
    let sent = command(&mut socket, CommandCall::MessageSend(chat_run)).await;
    let chat_run: Id = serde_json::from_value(sent["targets"][0]["run"].clone()).unwrap();
    let shown = wait_for_run(&mut socket, chat_run, "succeeded").await;
    assert_eq!(shown["status"], "succeeded", "{shown}");
    // Let manager passes run and prove it: a strictly lazy Computer asks the
    // Supervisor for nothing while a demanded probe records each pass.
    run_manager_passes(&running, &calls, &gates, owner, computer, 2).await;
    assert_eq!(
        creates_for(&calls, computer),
        0,
        "a purely textual Run provisioned a Worker"
    );
    assert_eq!(
        actions_for(&calls, computer, "start"),
        0,
        "a purely textual Run woke the Worker"
    );

    // The first Computer tool records demand: the manager starts the Worker
    // and the action runs through its channel.
    let sent = command(
        &mut socket,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "dispatch".to_owned(),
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
        }),
    )
    .await;
    let tool_run: Id = serde_json::from_value(sent["targets"][0]["run"].clone()).unwrap();
    let started = wait_for_call(&calls, &format!("/v1/workers/{computer}/start")).await;
    assert_eq!(started.authorization, "Bearer supervisor-secret");
    let created = wait_for_create(&calls, computer).await;
    assert_eq!(created.authorization, "Bearer supervisor-secret");
    let body = created.body.expect("the create call carries a body");
    let first_token = body["token"].as_str().unwrap().to_owned();
    assert_eq!(body["computer"], json!(computer));
    assert!(
        body["workspace"]
            .as_str()
            .is_some_and(|path| path.ends_with(&format!("/workspaces/{computer}"))),
        "the worker workspace is outside the Space home: {}",
        body["workspace"]
    );
    assert!(body.get("image").is_none(), "an unset image is omitted");
    assert!(
        body["token"]
            .as_str()
            .is_some_and(|token| !token.is_empty()),
        "the worker token is empty"
    );

    let mut device = connect_worker_channel(&running, &first_token, computer).await;
    assert!(matches!(
        next_device_frame(&mut device).await,
        neha_computer::channel::HostFrame::Welcome { .. }
    ));
    let action = loop {
        match tokio::time::timeout(Duration::from_secs(5), next_device_frame(&mut device)).await {
            Ok(neha_computer::channel::HostFrame::Action { id, .. }) => break id,
            Ok(_) => continue,
            Err(_) => panic!("the Space never dispatched the shell Action"),
        }
    };
    let reply = neha_computer::channel::DeviceFrame::Result {
        id: action,
        status: neha_computer::ActionStatus::Succeeded,
        output: neha_computer::ToolOutput::full("dispatched"),
        picture: None,
    };
    device
        .send(Message::Text(serde_json::to_string(&reply).unwrap().into()))
        .await
        .unwrap();
    let shown = wait_for_run(&mut socket, tool_run, "succeeded").await;
    assert_eq!(shown["status"], "succeeded", "{shown}");
    device.close(None).await.ok();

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
    // A strictly lazy restart provisions nothing by itself: the Computer is
    // only created again when a Wake demands it, still with the sealed token.
    let session = neha_space::test_support::server::sign_in(&restarted, "Ada").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let mut restarted_socket = open_socket(&restarted.url(), &token).await;
    command(
        &mut restarted_socket,
        CommandCall::ComputerWake { computer },
    )
    .await;
    let recreated = wait_for_create(&calls, computer).await;
    assert_eq!(
        recreated.body.expect("the recreated worker body")["token"],
        json!(first_token),
        "a restart reuses the sealed Worker token"
    );
    restarted.shutdown().await;
    socket.close(None).await.unwrap();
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
    // Signing in creates Ada's initial Neha Bot and hosted Space Computer,
    // which is the single always-on Worker the fake supervisor gates observe.
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let _socket = open_socket(&running.url(), &token).await;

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
            "compute_rate_micro_usd_per_hour": 0,
            "compute_paused": false,
            "compute_supported": true,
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
    assert_eq!(
        creates_for(&calls, computer),
        0,
        "a new Hosted Computer provisioned a Worker before anything needed it"
    );
    let capabilities = command(&mut socket, CommandCall::ComputerCapabilities).await;
    assert_eq!(capabilities["used"], 1);
    let listed = command(&mut socket, CommandCall::ComputerList).await;
    let desktop = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!(computer))
        .expect("the created Desktop is listed");
    assert_eq!(desktop["asleep"], true);
    // Wake is the first demand: the hold makes the manager create and start
    // the Worker, so the command itself cannot race a start of a container
    // that does not exist yet.
    let woken = command(&mut socket, CommandCall::ComputerWake { computer }).await;
    assert_eq!(woken["computer"]["starting"], true);
    assert_eq!(woken["computer"]["asleep"], false);
    let created_worker = wait_for_create(&calls, computer).await;
    assert_eq!(created_worker.epoch, "0");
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
    assert!(
        !listed
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == json!(computer))
    );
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
            description: None,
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
    let command_id = Id::new();
    let reset = || CommandCall::ComputerReset { computer };

    assert!(
        try_command_with_id(&mut socket, command_id, reset())
            .await
            .is_err()
    );
    assert!(
        running.is_resetting_for_test(computer),
        "an unknown Supervisor result must keep Runs out"
    );
    // While the outcome is unknown, a same-id retry must not take the claimed
    // row over and clear the Workspace again: it gets a transient Conflict.
    assert_eq!(
        try_command_with_id(&mut socket, command_id, reset()).await,
        Err(ErrorCode::Conflict)
    );

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recovered_unknown_reset_settles_its_command_id() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, _gates) =
        fake_supervisor_with_reset(false, "invalid-then-complete").await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Recovered".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    let command_id = Id::new();
    let reset = || CommandCall::ComputerReset { computer };

    assert!(
        try_command_with_id(&mut socket, command_id, reset())
            .await
            .is_err()
    );
    // The manager confirms the unknown outcome as completed. It must settle
    // the command row before releasing the Computer: once Runs may write again,
    // an unsettled row would let a same-id retry clear the new work.
    let deadline = Instant::now() + Duration::from_secs(5);
    while running.is_resetting_for_test(computer) {
        assert!(
            Instant::now() < deadline,
            "the manager did not recover the unknown reset"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let recorded = running
        .test_fields()
        .store
        .command(command_id)
        .await
        .unwrap()
        .expect("the reset command row exists")
        .result
        .expect("recovery settled the command row before releasing the Computer");
    assert_eq!(recorded["computer"], json!(computer));
    // A same-id retry now replays that answer instead of clearing the
    // Workspace a second time.
    let replayed = command_with_id(&mut socket, command_id, reset()).await;
    assert_eq!(replayed, recorded);
    let resets = calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| {
            call.path == format!("/v1/workers/{computer}/reset") && !call.epoch.is_empty()
        })
        .count();
    assert_eq!(
        resets, 1,
        "the replayed command does not ask the Supervisor to clear again"
    );

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_definite_reset_failure_leaves_the_command_id_retryable() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, _gates) =
        fake_supervisor_with_reset(false, "conflict-then-complete").await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Retryable".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    let command_id = Id::new();
    let reset = || CommandCall::ComputerReset { computer };

    // The Supervisor refuses the first attempt definitively: the Computer is
    // released, but the command row stays NULL. A same-id retry must take it
    // over and run the reset again instead of answering a permanent Conflict.
    assert_eq!(
        try_command_with_id(&mut socket, command_id, reset()).await,
        Err(ErrorCode::Unavailable)
    );
    assert!(
        !running.is_resetting_for_test(computer),
        "a definite failure releases the Computer"
    );
    let retry_started = Instant::now();
    let retried = command_with_id(&mut socket, command_id, reset()).await;
    assert!(
        retry_started.elapsed() < Duration::from_millis(1_800),
        "a same-process definite-failure retry skips the 2s remote takeover grace: {:?}",
        retry_started.elapsed()
    );
    assert_eq!(retried["computer"], json!(computer));
    assert_eq!(
        running
            .test_fields()
            .store
            .command(command_id)
            .await
            .unwrap()
            .expect("the reset command row exists")
            .result
            .as_ref()
            .map(|result| result["computer"].clone()),
        Some(json!(computer)),
        "the retry records the reset result under the same command id"
    );

    // A further replay answers from the record; it does not reset again.
    assert_eq!(
        command_with_id(&mut socket, command_id, reset()).await,
        retried
    );
    let resets = calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| {
            call.path == format!("/v1/workers/{computer}/reset") && !call.epoch.is_empty()
        })
        .count();
    assert_eq!(resets, 2, "one refused attempt and one retry; no replay");

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_reset_settle_keeps_the_mark_until_recovery_settles_it() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, _gates) =
        fake_supervisor_with_reset(false, "complete").await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "SettleBeforeRelease".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    let command_id = Id::new();
    let reset = || CommandCall::ComputerReset { computer };

    // Simulate `settle_command` failing once after the Supervisor confirms the
    // reset complete: foreground must hand the confirmed tracking entry to
    // recovery without releasing the Computer or forgetting tracking.
    neha_space::workers::fail_next_reset_settle_for_test(command_id);
    assert_eq!(
        try_command_with_id(&mut socket, command_id, reset()).await,
        Err(ErrorCode::Internal)
    );

    // Background recovery settles the confirmed command row before releasing
    // the reset mark.
    let deadline = Instant::now() + Duration::from_secs(5);
    while running.is_resetting_for_test(computer) {
        assert!(
            Instant::now() < deadline,
            "recovery did not settle and release the confirmed reset"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let recorded = running
        .test_fields()
        .store
        .command(command_id)
        .await
        .unwrap()
        .expect("the reset command row exists")
        .result
        .expect("recovery settled the command row before releasing the mark");
    assert_eq!(recorded["computer"], json!(computer));

    // A same-id retry now replays that settled answer without asking the
    // Supervisor to wipe the Workspace a second time.
    let replayed = command_with_id(&mut socket, command_id, reset()).await;
    assert_eq!(replayed, recorded);
    let resets = calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| {
            call.path == format!("/v1/workers/{computer}/reset") && !call.epoch.is_empty()
        })
        .count();
    assert_eq!(
        resets, 1,
        "a failed foreground settle must not let a retry trigger a second clear"
    );

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_same_id_retry_waits_for_the_reset_it_repeats() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) =
        fake_supervisor_with_reset(false, "delayed-accept").await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Waited".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    let command_id = Id::new();

    // The first delivery waits on its Supervisor POST; the same command id
    // then arrives on another connection and must wait for that delivery.
    let first = tokio::spawn(async move {
        command_with_id(
            &mut socket,
            command_id,
            CommandCall::ComputerReset { computer },
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), gates.reset_post_received.notified())
        .await
        .expect("the reset POST reached the Supervisor");
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let mut second_socket = open_socket(&running.url(), &token).await;
    let mut duplicate = tokio::spawn(async move {
        command_with_id(
            &mut second_socket,
            command_id,
            CommandCall::ComputerReset { computer },
        )
        .await
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut duplicate)
            .await
            .is_err(),
        "a same-id retry must wait for the in-flight reset, not answer Conflict"
    );
    gates.release_reset_post.notify_one();
    let first = first.await.expect("the first delivery finishes");
    let duplicate = duplicate.await.expect("the retry finishes");
    assert_eq!(
        duplicate, first,
        "the waiting retry repeats the first delivery's result"
    );
    assert!(!running.is_resetting_for_test(computer));
    let resets = calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| {
            call.path == format!("/v1/workers/{computer}/reset") && !call.epoch.is_empty()
        })
        .count();
    assert_eq!(resets, 1, "the retry does not clear the Workspace again");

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
    while running.is_resetting_for_test(computer) {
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
            .read()
            .unwrap()
            .computers
            .contains_key(&computer),
        "a failed delete keeps the Computer"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while running.is_resetting_for_test(computer) {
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
            .read()
            .unwrap()
            .computers
            .contains_key(&computer),
        "the failed append leaves the Computer record"
    );
    assert!(
        !running.is_resetting_for_test(computer),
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
        running.is_resetting_for_test(computer),
        "the manager must not judge a foreground-owned POST lost"
    );
    gates.release_reset_post.notify_one();
    reset.await.expect("the reset finishes");
    assert!(!running.is_resetting_for_test(computer));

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
    while running.is_resetting_for_test(computer) {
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
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            metadata_vendor: None,
            protocol: neha::surface::ProviderProtocol::ChatCompletions,
            base_url: provider,
            api_key: "sk-test".to_owned(),
            declarations: vec![neha::surface::ModelDeclaration {
                name: "test-model".to_owned(),
                overrides: neha::surface::ModelOverrides::default(),
            }],
            default_model: Some("test-model".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            personal: false,
        }),
    )
    .await;
    let bot = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            description: None,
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
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let run: Id = serde_json::from_value(sent["targets"][0]["run"].clone()).unwrap();
    assert_eq!(sent["targets"][0]["kind"], "queued");
    // The queued Run is the first demand: once the recovered reset releases
    // the pump, the manager creates and starts the Worker and the Run binds its
    // channel.
    let created = wait_for_call(&calls, "/v1/workers").await;
    let token = created.body.as_ref().unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut device = connect_worker_channel(&running, &token, computer).await;
    assert!(matches!(
        next_device_frame(&mut device).await,
        neha_computer::channel::HostFrame::Welcome { .. }
    ));
    let deadline = Instant::now() + Duration::from_secs(5);
    // The Run may reach the Worker only once the reset mark is gone: the
    // manager clears it before the wake that dispatches the Run. Check that
    // order at the moment the frame arrives, rather than assuming the reset
    // takes longer than a fixed sleep to settle.
    let frame = loop {
        match tokio::time::timeout(Duration::from_millis(20), next_device_frame(&mut device)).await
        {
            Ok(frame) => {
                assert!(
                    !running.is_resetting_for_test(computer),
                    "the Run reached the Worker while its reset was unresolved"
                );
                break frame;
            }
            Err(_) => assert!(
                Instant::now() < deadline,
                "the recovered reset did not wake the queued Run"
            ),
        }
    };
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
async fn a_failed_reset_wakes_the_run_it_queued() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, supervisor_task, gates) =
        fake_supervisor_with_reset(false, "delayed-conflict").await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let (provider, provider_task) = fake_tool_provider().await;
    command(
        &mut socket,
        CommandCall::ProviderAdd(neha::surface::ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            metadata_vendor: None,
            protocol: neha::surface::ProviderProtocol::ChatCompletions,
            base_url: provider,
            api_key: "sk-test".to_owned(),
            declarations: vec![neha::surface::ModelDeclaration {
                name: "test-model".to_owned(),
                overrides: neha::surface::ModelOverrides::default(),
            }],
            default_model: Some("test-model".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            personal: false,
        }),
    )
    .await;
    let bot = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            description: None,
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

    // A second connection sends the reset while the first keeps working.
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let reset_token = session["token"].as_str().unwrap().to_owned();
    let mut reset_socket = open_socket(&running.url(), &reset_token).await;
    let reset_task = tokio::spawn(async move {
        try_command(&mut reset_socket, CommandCall::ComputerReset { computer }).await
    });
    tokio::time::timeout(Duration::from_secs(5), gates.reset_post_received.notified())
        .await
        .expect("the reset reached the Supervisor");

    // The reset mark holds the pump, so the Run queued now waits for it.
    let sent = command(
        &mut socket,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "dispatch after a failed reset".to_owned(),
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
        }),
    )
    .await;
    let run: Id = serde_json::from_value(sent["targets"][0]["run"].clone()).unwrap();
    assert_eq!(sent["targets"][0]["kind"], "queued");

    // The Supervisor refuses the reset. The command returns an error and no
    // `Outcome`, so only the handler's guard can clear the mark and wake the
    // pump; without it the Run would wait for another wake that never comes.
    gates.release_reset_post.notify_one();
    assert!(
        reset_task.await.unwrap().is_err(),
        "the Supervisor refused the reset"
    );
    // The released Run is the first demand: the manager creates and starts the
    // Worker and the Run binds its channel.
    let created = wait_for_call(&calls, "/v1/workers").await;
    let token = created.body.as_ref().unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut device = connect_worker_channel(&running, &token, computer).await;
    assert!(matches!(
        next_device_frame(&mut device).await,
        neha_computer::channel::HostFrame::Welcome { .. }
    ));
    let frame = tokio::time::timeout(Duration::from_secs(5), next_device_frame(&mut device))
        .await
        .expect("a failed reset still wakes the Run it queued");
    assert!(
        !running.is_resetting_for_test(computer),
        "a definitive failure releases the reset mark"
    );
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
        !running.is_resetting_for_test(computer),
        "a reset the Supervisor lost releases the Computer"
    );
    command(&mut socket, CommandCall::ComputerReset { computer }).await;

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reset_that_stays_running_releases_the_computer_after_the_running_limit() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task, _gates) =
        fake_supervisor_with_reset(false, "running-forever").await;
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        false,
        Duration::from_secs(3600),
    )
    .with_reset_lost_window(Duration::from_millis(50))
    .with_reset_running_timeout(Duration::from_millis(50));
    let (running, mut socket) = worker_owner_with_config(&dir, config).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Running".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();

    assert!(
        try_command(&mut socket, CommandCall::ComputerReset { computer })
            .await
            .is_err(),
        "a reset that outlives the running limit must fail instead of sticking"
    );
    assert!(
        !running.is_resetting_for_test(computer),
        "the Computer leaves resetting_computers after the running limit"
    );

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_reset_whose_status_becomes_not_found_releases_the_computer() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task, _gates) =
        fake_supervisor_with_reset(false, "running-then-not-found").await;
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        false,
        Duration::from_secs(3600),
    )
    .with_reset_lost_window(Duration::from_millis(40))
    .with_reset_running_timeout(Duration::from_secs(60));
    let (running, mut socket) = worker_owner_with_config(&dir, config).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Lost".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();

    assert!(
        try_command(&mut socket, CommandCall::ComputerReset { computer })
            .await
            .is_err(),
        "a running reset whose Supervisor status becomes not found must fail"
    );
    assert!(
        !running.is_resetting_for_test(computer),
        "the Computer leaves resetting_computers after the not-found grace"
    );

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
            description: None,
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
    assert!(
        bots.as_array()
            .unwrap()
            .iter()
            .any(|row| row["name"] == "Scout" && row["computer"] == json!(computer))
    );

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
            "compute_rate_micro_usd_per_hour": 0,
            "compute_paused": false,
            "compute_supported": true,
        })
    );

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
async fn capabilities_and_quota_updates_report_the_platform_ceilings() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, _calls, _supervisor_task) = fake_supervisor().await;
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        false,
        Duration::from_secs(3600),
    )
    .with_desktop_limits(1, 2)
    .with_desktop_limit_ceilings(Some(1), Some(2));
    let (running, mut socket) = worker_owner_with_config(&dir, config).await;

    let capabilities = command(&mut socket, CommandCall::ComputerCapabilities).await;
    assert_eq!(capabilities["limit"], 1);
    assert_eq!(capabilities["space_limit"], 2);
    assert_eq!(capabilities["max_desktops_per_user"], 1);
    assert_eq!(capabilities["max_desktops_per_space"], 2);

    let updated = command(
        &mut socket,
        CommandCall::SpaceQuotasUpdate {
            desktops_per_user: 1,
            desktops_per_space: 2,
        },
    )
    .await;
    assert_eq!(updated["max_desktops_per_user"], 1);
    assert_eq!(updated["max_desktops_per_space"], 2);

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
            "compute_rate_micro_usd_per_hour": 0,
            "compute_paused": false,
            "compute_supported": true,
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
            description: None,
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

    // Only an Admin changes the Space's quotas, and the values must be positive
    // and ordered.
    let session = neha_space::test_support::server::sign_in(&running, "Eve").await;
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
            description: None,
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
            description: None,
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
            description: None,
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
        screen_geometry: None,
        paired: None,
        screen: false,
        supports_local_viewing: false,
        supports_local_control: false,
        screen_viewers: None,
        app_control: false,
        permissions: vec![],
        mcp_servers: None,
        mcp_error: None,
        asleep: false,
        starting: false,
        queued: None,
        start_failed: None,
        restoring: None,
        awake_since: None,
        draining_reason: None,
        supports_grants: true,
        supports_full_access: true,
        supports_cwd: true,
        execution_policy: None,
        update_policy: None,
        path_style: Default::default(),
        update_status: None,
        update_target_version: None,
        update_target_build_id: None,
        update_capability: None,
        missing_capabilities: None,
        update_progress: None,
        sandboxed: None,
        granted_bots: Vec::new(),
        home_bots: Vec::new(),
        ssh: None,
        ssh_status: None,
    };
    running
        .test_fields()
        .state
        .write()
        .unwrap()
        .computers
        .insert(local.id, local.clone());

    let inventory = command(&mut socket, CommandCall::ComputerAdminInventory).await;
    let rows = inventory["computers"].as_array().unwrap();
    // Ada's Space Computer, Eve's Space Computer, Ada Box, and Eve Box (local Computer excluded).
    assert_eq!(rows.len(), 4);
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
        .find(|row| row["space"] == true && row["owner_name"] == "Ada")
        .expect("the owner's Space Computer is listed");
    assert_eq!(space_row["owner_name"], "Ada");
    assert!(
        space_row["bots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|bot| bot["id"] == json!(home) && bot["name"] == "Ada Home")
    );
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
            description: None,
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

/// A forced stop is not undone by the manager: the demand that kept the
/// Desktop awake ends with the stop, and later reconcile passes neither create
/// nor start the Worker again.
///
/// The demand is the same hold a Wake or a screen takes, which the forced stop
/// ends synchronously (`WorkerRuntime::stop` clears it before the Supervisor
/// call). A Run's demand guard is released by its pump after its Run ends, so
/// a Run-driven variant of this assertion would race that hand-off rather than
/// test the manager's own bookkeeping; the forced stop's Run cancellation is
/// covered by the command tests, and this case proves the manager does not
/// bring a stopped Worker back on its own.
#[tokio::test(flavor = "multi_thread")]
async fn an_admin_force_stop_is_not_undone_by_the_manager() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        false,
        Duration::from_secs(3600),
    )
    .with_reconcile_interval(Duration::from_millis(50));
    let (running, mut socket) = worker_owner_with_config(&dir, config).await;
    let owner = owner_account(&running).await;

    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Stopped".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    command(&mut socket, CommandCall::ComputerWake { computer }).await;
    let created_worker = wait_for_create(&calls, computer).await;
    let worker_token = created_worker
        .body
        .expect("the worker create carries a body")["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut device = connect_worker_channel(&running, &worker_token, computer).await;
    wait_worker_online(&mut socket, computer).await;

    // A held Desktop has demand the manager sees every pass. The forced stop
    // must end it, or the next pass would start the Worker it just stopped.
    let worker = worker_manager(&running);
    worker.hold(computer);

    let stops_before = actions_for(&calls, computer, "stop");
    let stopped = command(&mut socket, CommandCall::ComputerAdminStop { computer }).await;
    assert_eq!(stopped["computer"]["id"], json!(computer), "{stopped}");
    wait_for_actions(&calls, computer, "stop", stops_before + 1).await;
    assert_eq!(
        worker.phase(computer),
        neha_space::workers::WorkerPhase::Asleep,
        "the forced stop left the Worker awake"
    );
    assert!(
        !worker.held(computer),
        "the forced stop kept the demand that would restart the Worker"
    );

    // The demand ended with the stop, so reconcile passes must leave the
    // Worker down; a demanded probe proves each pass ran.
    let creates_before = creates_for(&calls, computer);
    let starts_before = actions_for(&calls, computer, "start");
    run_manager_passes(&running, &calls, &gates, owner, computer, 3).await;
    assert_eq!(
        creates_for(&calls, computer),
        creates_before,
        "the manager created the force-stopped Worker again"
    );
    assert_eq!(
        actions_for(&calls, computer, "start"),
        starts_before,
        "the manager started the force-stopped Worker again"
    );
    assert_eq!(
        worker.phase(computer),
        neha_space::workers::WorkerPhase::Asleep,
        "the force-stopped Worker left Asleep"
    );

    device.close(None).await.ok();
    running.shutdown().await;
}

/// A forced stop is not undone by a Run whose pump has not dropped its demand
/// guard yet: the record already ended that Run, so the manager must not start
/// the Worker for the stale guard.
#[tokio::test(flavor = "multi_thread")]
async fn an_admin_force_stop_is_not_undone_by_a_cancelled_runs_stale_demand() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        false,
        Duration::from_secs(3600),
    )
    .with_reconcile_interval(Duration::from_millis(50));
    let (running, mut socket) = worker_owner_with_config(&dir, config).await;
    let owner = owner_account(&running).await;
    let (provider, provider_task) = fake_tool_provider().await;
    add_test_provider(&mut socket, provider).await;

    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Held".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    command(&mut socket, CommandCall::ComputerWake { computer }).await;
    let created_worker = wait_for_create(&calls, computer).await;
    let worker_token = created_worker
        .body
        .expect("the worker create carries a body")["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut device = connect_worker_channel(&running, &worker_token, computer).await;
    wait_worker_online(&mut socket, computer).await;

    // The Run's Action waits for an answer, so the Run holds the Desktop's
    // demand while the forced stop lands.
    let bot = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            name: "Held".to_owned(),
            description: None,
            computer: Some(BotComputer::Id(computer)),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let sent = command(
        &mut socket,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "work".to_owned(),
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
        }),
    )
    .await;
    let run: Id = serde_json::from_value(sent["targets"][0]["run"].clone()).unwrap();
    let _action = wait_for_device_action(&mut device).await;

    let stops_before = actions_for(&calls, computer, "stop");
    let stopped = command(&mut socket, CommandCall::ComputerAdminStop { computer }).await;
    assert_eq!(stopped["computer"]["id"], json!(computer), "{stopped}");
    wait_for_actions(&calls, computer, "stop", stops_before + 1).await;
    let worker = worker_manager(&running);
    assert_eq!(
        worker.phase(computer),
        neha_space::workers::WorkerPhase::Asleep,
        "the forced stop left the Worker awake"
    );
    let creates_before = creates_for(&calls, computer);
    let starts_before = actions_for(&calls, computer, "start");

    // The forced stop cancelled the Run in the record; its pump releases the
    // demand guard a moment later. The manager must already ignore it.
    let ended = wait_for_run(&mut socket, run, "cancelled").await;
    assert_eq!(ended["status"], "cancelled", "{ended}");
    run_manager_passes(&running, &calls, &gates, owner, computer, 3).await;
    assert_eq!(
        creates_for(&calls, computer),
        creates_before,
        "the manager created the force-stopped Worker again"
    );
    assert_eq!(
        actions_for(&calls, computer, "start"),
        starts_before,
        "the manager started the force-stopped Worker again"
    );
    assert_eq!(
        worker.phase(computer),
        neha_space::workers::WorkerPhase::Asleep,
        "the force-stopped Worker left Asleep"
    );

    device.close(None).await.ok();
    provider_task.abort();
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
    let session = neha_space::test_support::server::sign_in(&running, "Eve").await;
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

    // A Local Computer is renamed through the same command.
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
        screen_geometry: None,
        paired: None,
        screen: false,
        supports_local_viewing: false,
        supports_local_control: false,
        screen_viewers: None,
        app_control: false,
        permissions: vec![],
        mcp_servers: None,
        mcp_error: None,
        asleep: false,
        starting: false,
        queued: None,
        start_failed: None,
        restoring: None,
        awake_since: None,
        draining_reason: None,
        supports_grants: true,
        supports_full_access: true,
        supports_cwd: true,
        execution_policy: None,
        update_policy: None,
        path_style: Default::default(),
        update_status: None,
        update_target_version: None,
        update_target_build_id: None,
        update_capability: None,
        missing_capabilities: None,
        update_progress: None,
        sandboxed: None,
        granted_bots: Vec::new(),
        home_bots: Vec::new(),
        ssh: None,
        ssh_status: None,
    };
    running
        .test_fields()
        .state
        .write()
        .unwrap()
        .computers
        .insert(local.id, local.clone());
    let renamed = command(
        &mut socket,
        CommandCall::ComputerRename {
            computer: local.id,
            name: "Laptop 2".to_owned(),
        },
    )
    .await;
    assert_eq!(renamed["name"], "Laptop 2");

    // A Space Computer has no name of its own to change.
    let bot = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            description: None,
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
async fn a_process_local_space_has_no_desktops() {
    let dir = tempfile::tempdir().unwrap();
    let running = start_with_worker_config(worker_home(&dir), 0, None)
        .await
        .unwrap();
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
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
            "compute_rate_micro_usd_per_hour": 0,
            "compute_paused": false,
            "compute_supported": false,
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
            "compute_rate_micro_usd_per_hour": 0,
            "compute_paused": false,
            "compute_supported": false,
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

/// Waits until a Run reaches a status and returns its view.
async fn wait_for_run(socket: &mut Socket, run: Id, status: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let shown = command(socket, CommandCall::RunShow { run }).await;
        if shown["status"] == json!(status) {
            return shown;
        }
        assert!(
            Instant::now() < deadline,
            "the Run stayed {:?} instead of {status}",
            shown["status"]
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_approval_does_not_start_the_worker_until_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task) = fake_supervisor().await;
    let (running, mut socket) = worker_owner(&dir, supervisor, (3, 10)).await;
    let (provider, _provider_task) = fake_tool_then_text_provider().await;
    command(
        &mut socket,
        CommandCall::ProviderAdd(neha::surface::ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            metadata_vendor: None,
            protocol: neha::surface::ProviderProtocol::ChatCompletions,
            base_url: provider,
            api_key: "sk-test".to_owned(),
            declarations: vec![neha::surface::ModelDeclaration {
                name: "test-model".to_owned(),
                overrides: neha::surface::ModelOverrides::default(),
            }],
            default_model: Some("test-model".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            personal: false,
        }),
    )
    .await;
    let created = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: Some(BotComputer::Hosted),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let computer: Id = serde_json::from_value(created["bot"]["computer"].clone()).unwrap();
    command(
        &mut socket,
        CommandCall::RuleAdd {
            bot,
            computer: None,
            effect: neha::record::RuleEffect::Ask,
            tool: "shell".to_owned(),
            command_prefix: None,
            path_prefix: None,
            server: None,
            skill: None,
            script: None,
        },
    )
    .await;
    let sent = command(
        &mut socket,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "dispatch".to_owned(),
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
        }),
    )
    .await;
    let run: Id = serde_json::from_value(sent["targets"][0]["run"].clone()).unwrap();
    let approval = loop {
        let listed = command(&mut socket, CommandCall::ApprovalList { chat: Some(chat) }).await;
        if let Some(row) = listed
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["run"] == json!(run)))
        {
            break row["approval"].clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    // The card exists before any Worker starts.
    assert_eq!(actions_for(&calls, computer, "start"), 0);
    let approval: Id = serde_json::from_value(approval).unwrap();
    command(
        &mut socket,
        CommandCall::ApprovalDecide {
            approval,
            allow: true,
            lasting: false,
            outgoing_draft: None,
        },
    )
    .await;
    wait_for_call(&calls, &format!("/v1/workers/{computer}/start")).await;
    running.shutdown().await;
}

/// A new Hosted Computer with no demand is strictly lazy: the manager asks the
/// Supervisor for no container, and there is nothing to start or stop.
#[tokio::test(flavor = "multi_thread")]
async fn an_idle_worker_without_demand_is_not_provisioned() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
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
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let owner: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let mut socket = open_socket(&running.url(), &token).await;

    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Worker".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    assert_eq!(created["asleep"], json!(true));
    // Run manager passes with an observable demanded probe, then check this
    // Computer asked the Supervisor for nothing.
    run_manager_passes(&running, &calls, &gates, owner, computer, 2).await;
    assert_eq!(
        creates_for(&calls, computer),
        0,
        "a new Hosted Computer with no demand provisioned a Worker"
    );
    assert_eq!(
        actions_for(&calls, computer, "start"),
        0,
        "an unprovisioned Computer was started"
    );
    assert_eq!(
        actions_for(&calls, computer, "stop"),
        0,
        "an unprovisioned Computer was sent a stop"
    );
    assert_eq!(running.workers_running(), 0);

    running.shutdown().await;
}

/// A Worker that reconnects after a Space restart is adopted rather than
/// created again, and its idle window stops it so it cannot bill forever.
#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_space_adopts_an_online_worker_and_stops_it_after_idle() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task) = fake_supervisor().await;
    let config = WorkerConfig::for_test(
        supervisor.clone(),
        "supervisor-secret",
        false,
        Duration::from_secs(3600),
    )
    .with_idle(Duration::from_millis(200), Duration::from_millis(200))
    .with_reconcile_interval(Duration::from_millis(50));
    let running = start_with_worker_config(worker_home(&dir), 0, Some(config))
        .await
        .unwrap();
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running.url(), &token).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Adopted".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    command(&mut socket, CommandCall::ComputerWake { computer }).await;
    let created_worker = wait_for_create(&calls, computer).await;
    let worker_token = created_worker
        .body
        .expect("the worker create carries a body")["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let _device = connect_worker_channel(&running, &worker_token, computer).await;
    wait_worker_online(&mut socket, computer).await;

    // The Space stops serving; its Supervisor still runs the Worker, and the
    // daemon reconnects to the restarted Space with its sealed token.
    running.shutdown().await;
    calls.lock().unwrap().clear();
    let restarted = start_with_worker_config(
        worker_home(&dir),
        0,
        Some(
            WorkerConfig::for_test(
                supervisor,
                "supervisor-secret",
                false,
                Duration::from_secs(3600),
            )
            .with_idle(Duration::from_millis(200), Duration::from_millis(200))
            .with_reconcile_interval(Duration::from_millis(50)),
        ),
    )
    .await
    .unwrap();
    let mut device = connect_worker_channel(&restarted, &worker_token, computer).await;
    assert!(matches!(
        next_device_frame(&mut device).await,
        neha_computer::channel::HostFrame::Welcome { .. }
    ));

    // The adopted Worker is stopped once its idle window passes. Adoption made
    // no Supervisor create or start request.
    wait_for_actions(&calls, computer, "stop", 1).await;
    assert_eq!(
        creates_for(&calls, computer),
        0,
        "the restart created the Worker it should have adopted"
    );
    assert_eq!(
        actions_for(&calls, computer, "start"),
        0,
        "the restart started the Worker it should have adopted"
    );

    device.close(None).await.ok();
    restarted.shutdown().await;
}

/// A Computer the Supervisor never provisioned can be stopped, reset, and
/// deleted: `404` means the Worker is already in the state the caller asked
/// for, and an empty machine's reset is confirmed without creating a volume.
#[tokio::test(flavor = "multi_thread")]
async fn an_unprovisioned_computer_stop_reset_and_delete_succeed() {
    use axum::Json;
    use axum::Router;
    use axum::routing::{delete, get, post};

    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = Arc::clone(&calls);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(move || {
                let recorded = Arc::clone(&recorded);
                async move {
                    recorded.lock().unwrap().push("create".to_owned());
                    (axum::http::StatusCode::CREATED, Json(json!({})))
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/stop",
            post(|| async {
                (
                    axum::http::StatusCode::NOT_FOUND,
                    Json(json!({"error": "the Worker does not exist"})),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}/reset",
            get(|| async {
                (
                    axum::http::StatusCode::NOT_FOUND,
                    Json(json!({"error": "the Worker does not exist"})),
                )
            })
            .post(|| async {
                (
                    axum::http::StatusCode::NOT_FOUND,
                    Json(json!({"error": "the Worker does not exist"})),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}",
            delete(|| async {
                (
                    axum::http::StatusCode::NOT_FOUND,
                    Json(json!({"error": "the Worker does not exist"})),
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let _supervisor_task = tokio::spawn(axum::serve(listener, app).into_future());
    let config = WorkerConfig::for_test(
        format!("http://{address}"),
        "supervisor-secret",
        false,
        Duration::from_secs(3600),
    );
    let (running, mut socket) = worker_owner_with_config(&dir, config).await;
    let created = command(
        &mut socket,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Empty".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();

    let stopped = command(&mut socket, CommandCall::ComputerStop { computer }).await;
    assert_eq!(stopped["computer"]["asleep"], json!(true), "{stopped}");

    let reset = command(&mut socket, CommandCall::ComputerReset { computer }).await;
    assert_eq!(reset["computer"], json!(computer), "{reset}");

    let deleted = command(&mut socket, CommandCall::ComputerDelete { computer }).await;
    assert_eq!(deleted["computer"], json!(computer), "{deleted}");
    assert!(
        calls.lock().unwrap().is_empty(),
        "an unprovisioned Computer asked the Supervisor for a Worker: {:?}",
        calls.lock().unwrap()
    );

    running.shutdown().await;
}

// ---- Event-driven scheduling ----

/// A Hosted Computer view for a test that inserts one straight into the
/// projection, as a record written by another process would replay.
fn hosted_view(computer: Id, owner: Id, name: &str) -> neha_space::ComputerView {
    neha_space::ComputerView {
        id: computer,
        owner,
        kind: "hosted".to_owned(),
        online: false,
        workspace: format!("workspaces/{computer}"),
        name: name.to_owned(),
        sharing: neha::record::ComputerSharing::Shared,
        space: false,
        screen_geometry: None,
        paired: None,
        screen: false,
        supports_local_viewing: false,
        supports_local_control: false,
        screen_viewers: None,
        app_control: false,
        permissions: vec![],
        mcp_servers: None,
        mcp_error: None,
        asleep: true,
        starting: false,
        queued: None,
        start_failed: None,
        restoring: None,
        awake_since: None,
        draining_reason: None,
        supports_grants: true,
        supports_full_access: true,
        supports_cwd: true,
        execution_policy: None,
        update_policy: None,
        path_style: Default::default(),
        update_status: None,
        update_target_version: None,
        update_target_build_id: None,
        update_capability: None,
        missing_capabilities: None,
        update_progress: None,
        sandboxed: None,
        granted_bots: Vec::new(),
        home_bots: Vec::new(),
        ssh: None,
        ssh_status: None,
    }
}

/// Signs the test Admin in and returns the account its Computers belong to.
async fn owner_account(running: &neha_space::Running) -> Id {
    let session = neha_space::test_support::server::sign_in(running, "Ada").await;
    serde_json::from_value(session["account"]["id"].clone()).unwrap()
}

/// Returns the Space's worker manager, so a test can cause demand directly.
fn worker_manager(running: &neha_space::Running) -> Arc<neha_space::workers::WorkerRuntime> {
    let server = neha_space::test_support::server::server_for_test(running);
    neha_space::test_support::server::worker_runtime(server).expect("the Space runs workers")
}

/// Inserts one Hosted Computer into the projection the manager reads.
fn insert_hosted_computer(running: &neha_space::Running, view: neha_space::ComputerView) {
    running
        .test_fields()
        .state
        .write()
        .unwrap()
        .computers
        .insert(view.id, view);
}

/// The create calls the fake Supervisor recorded for one Computer.
fn creates_for(calls: &Arc<Mutex<Vec<Call>>>, computer: Id) -> usize {
    calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| {
            call.path == "/v1/workers"
                && call
                    .body
                    .as_ref()
                    .is_some_and(|body| body["computer"] == json!(computer))
        })
        .count()
}

/// The calls the fake Supervisor recorded for one Computer's action.
fn actions_for(calls: &Arc<Mutex<Vec<Call>>>, computer: Id, action: &str) -> usize {
    let path = format!("/v1/workers/{computer}/{action}");
    calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| call.path == path)
        .count()
}

/// Waits for one Computer's create call and returns it.
async fn wait_for_create(calls: &Arc<Mutex<Vec<Call>>>, computer: Id) -> Call {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(call) = calls.lock().unwrap().iter().find(|call| {
            call.path == "/v1/workers"
                && call
                    .body
                    .as_ref()
                    .is_some_and(|body| body["computer"] == json!(computer))
        }) {
            return call.clone();
        }
        assert!(
            Instant::now() < deadline,
            "the Space never asked its Supervisor to create {computer}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Waits until the fake Supervisor recorded `count` calls for one action.
async fn wait_for_actions(calls: &Arc<Mutex<Vec<Call>>>, computer: Id, action: &str, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while actions_for(calls, computer, action) < count {
        assert!(
            Instant::now() < deadline,
            "the Space never asked its Supervisor to {action} {computer} {count} times"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The delete calls the fake Supervisor recorded for one Computer.
fn deletes_for(calls: &Arc<Mutex<Vec<Call>>>, computer: Id) -> usize {
    let path = format!("/v1/workers/{computer}");
    calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| call.path == path)
        .count()
}

/// Waits until the fake Supervisor recorded `count` creates for one Computer.
async fn wait_for_creates(calls: &Arc<Mutex<Vec<Call>>>, computer: Id, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while creates_for(calls, computer) < count {
        assert!(
            Instant::now() < deadline,
            "the Space never created {computer} {count} times"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Waits until the fake Supervisor recorded `count` deletes for one Computer.
async fn wait_for_deletes(calls: &Arc<Mutex<Vec<Call>>>, computer: Id, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while deletes_for(calls, computer) < count {
        assert!(
            Instant::now() < deadline,
            "the Space never deleted {computer} {count} times"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Runs `passes` manager reconcile passes and returns only after the task each
/// pass spawned for `computer` finished, without a wall-clock wait.
///
/// A probe Computer whose Worker create the Supervisor refuses is demand for
/// the pass and proves it ran. The target's lifecycle lock is held across the
/// pass so its own task queues behind it; once the probe's request is observed
/// the lock is released and re-acquired, so the queued target task has run and
/// its Supervisor calls are already recorded.
async fn run_manager_passes(
    running: &neha_space::Running,
    calls: &Arc<Mutex<Vec<Call>>>,
    gates: &StartGates,
    owner: Id,
    computer: Id,
    passes: usize,
) {
    let worker = worker_manager(running);
    let probe = Id::new();
    gates
        .creates_failing
        .lock()
        .unwrap()
        .insert(probe.to_string());
    insert_hosted_computer(running, hosted_view(probe, owner, "Probe"));
    for pass in 0..passes {
        // Hold this Computer's lock so the pass's task for it waits here.
        let held = worker.lock_lifecycle_for_test(computer).await;
        if pass == 0 {
            worker.wake(probe).await.unwrap();
        } else {
            worker.notify_demand();
        }
        // The probe's refused create proves the pass ran. Both tasks were
        // spawned before it, so let the target's task reach the held lock,
        // release it, and queue behind that task: once this returns, the
        // target's decision for this pass has been made.
        wait_for_creates(calls, probe, pass + 1).await;
        tokio::task::yield_now().await;
        drop(held);
        drop(worker.lock_lifecycle_for_test(computer).await);
    }
}

/// Waits until the manager records one Worker phase.
async fn wait_for_phase(
    worker: &neha_space::workers::WorkerRuntime,
    computer: Id,
    phase: neha_space::workers::WorkerPhase,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while worker.phase(computer) != phase {
        assert!(
            Instant::now() < deadline,
            "the Worker stayed {:?} instead of {phase:?}",
            worker.phase(computer)
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// Releases every Supervisor call a test kept in flight.
fn release_gated_calls(gates: &StartGates) {
    gates
        .stop_blocks
        .store(false, std::sync::atomic::Ordering::SeqCst);
    gates
        .start_blocks
        .store(false, std::sync::atomic::Ordering::SeqCst);
    gates
        .delete_blocks
        .store(false, std::sync::atomic::Ordering::SeqCst);
    // Wake the handlers already waiting, and keep one permit for a handler
    // that read the gate just before it was cleared.
    gates.release_stop.notify_waiters();
    gates.release_stop.notify_one();
    gates.release_start.notify_waiters();
    gates.release_start.notify_one();
    gates.release_delete.notify_waiters();
    gates.release_delete.notify_one();
}

/// A Wake that arrives while another Computer's Supervisor call is in flight
/// must not wait behind it: the manager serves events, not a fixed round.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_request_does_not_delay_a_later_wake() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
    gates
        .stop_blocks
        .store(true, std::sync::atomic::Ordering::SeqCst);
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
    let owner = owner_account(&running).await;
    let worker = worker_manager(&running);
    let slow = Id::new();
    insert_hosted_computer(&running, hosted_view(slow, owner, "Slow"));
    // A Worker must exist before it can go idle: a Wake provisions and starts
    // it, then ending the hold leaves the idle stop to reach the Supervisor.
    worker.wake(slow).await.unwrap();
    wait_for_create(&calls, slow).await;
    wait_for_actions(&calls, slow, "start", 1).await;
    worker.clear_hold(slow);
    worker.notify_demand();

    // The idle Computer's stop reaches the Supervisor and stays in flight.
    wait_for_actions(&calls, slow, "stop", 1).await;
    assert_eq!(
        gates
            .stops_answered
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the Supervisor answered the stop before the test released it"
    );

    // Only now does another Computer's Wake arrive. It must be served while
    // the first Computer's Supervisor call is still held.
    let woken = Id::new();
    insert_hosted_computer(&running, hosted_view(woken, owner, "Woken"));
    worker.wake(woken).await.unwrap();
    wait_for_create(&calls, woken).await;
    wait_for_actions(&calls, woken, "start", 1).await;
    assert_eq!(
        gates
            .stops_answered
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the Wake was served only after the slow Supervisor call finished"
    );

    release_gated_calls(&gates);
    running.shutdown().await;
}

// A pull answer's Retry-After is honored: acknowledged manager passes for
// unrelated Computers must not ask the Supervisor for another create inside
// that window.
#[tokio::test(flavor = "multi_thread")]
async fn a_demand_burst_during_an_image_pull_waits_for_retry_after() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
    let running = start_with_worker_config(
        worker_home(&dir),
        0,
        Some(WorkerConfig::for_test(
            supervisor,
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let owner = owner_account(&running).await;
    let worker = worker_manager(&running);
    let computer = Id::new();
    gates
        .create_retry_after
        .store(60_000, std::sync::atomic::Ordering::SeqCst);
    gates
        .create_modes
        .lock()
        .unwrap()
        .insert(computer.to_string(), 1);
    insert_hosted_computer(&running, hosted_view(computer, owner, "Pulled"));
    worker.wake(computer).await.unwrap();
    wait_for_create(&calls, computer).await;

    // The tick that answered the pull wait records the deadline before it
    // releases the Computer; acquiring the lock acknowledges that pass.
    drop(worker.lock_lifecycle_for_test(computer).await);
    assert_eq!(creates_for(&calls, computer), 1);

    // Two acknowledged passes for unrelated Computers also evaluate this
    // Computer. Inside the one-minute retry deadline neither may create it
    // again.
    for _ in 0..2 {
        let other = Id::new();
        insert_hosted_computer(&running, hosted_view(other, owner, "Other"));
        worker.wake(other).await.unwrap();
        wait_for_create(&calls, other).await;
        drop(worker.lock_lifecycle_for_test(other).await);
    }
    // A pass may have spawned a deferred tick for the pulled Computer; wait
    // for it to finish before counting.
    drop(worker.lock_lifecycle_for_test(computer).await);
    assert_eq!(
        creates_for(&calls, computer),
        1,
        "a demand pass inside the retry window started another create"
    );
    assert_eq!(
        actions_for(&calls, computer, "start"),
        0,
        "a pull wait started the Desktop"
    );
    running.shutdown().await;
}

// A pull that completes with no demand settles the Computer Asleep instead of
// leaving the Starting mark the pull set.
#[tokio::test(flavor = "multi_thread")]
async fn an_unwatched_computer_settles_asleep_after_its_image_pull_completes() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
    let running = start_with_worker_config(
        worker_home(&dir),
        0,
        Some(WorkerConfig::for_test(
            supervisor,
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let owner = owner_account(&running).await;
    let worker = worker_manager(&running);
    let computer = Id::new();
    gates
        .create_modes
        .lock()
        .unwrap()
        .insert(computer.to_string(), 1);
    insert_hosted_computer(&running, hosted_view(computer, owner, "Pulled"));
    worker.wake(computer).await.unwrap();
    wait_for_create(&calls, computer).await;
    // The demand ends while the image is still downloading: the Computer
    // settles asleep rather than polling a pull nobody wants.
    worker.clear_hold(computer);
    wait_for_phase(&worker, computer, neha_space::workers::WorkerPhase::Asleep).await;
    assert_eq!(
        actions_for(&calls, computer, "start"),
        0,
        "an unwatched Computer started a desktop"
    );

    // The pull lands; a later Wake creates and starts the Desktop.
    gates
        .create_modes
        .lock()
        .unwrap()
        .remove(&computer.to_string());
    worker.wake(computer).await.unwrap();
    wait_for_creates(&calls, computer, 2).await;
    wait_for_actions(&calls, computer, "start", 1).await;
    running.shutdown().await;
}

// A pull that defers a stopped Worker's ensure must not start that Worker: it
// would come back with the image the ensure is replacing.
#[tokio::test(flavor = "multi_thread")]
async fn a_deferred_ensure_does_not_start_the_old_worker() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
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
    let owner = owner_account(&running).await;
    let worker = worker_manager(&running);
    let computer = Id::new();
    insert_hosted_computer(&running, hosted_view(computer, owner, "Replace"));
    worker.wake(computer).await.unwrap();
    wait_for_create(&calls, computer).await;
    wait_for_actions(&calls, computer, "start", 1).await;

    // Stop it so the next wake has to reconcile a stopped Worker.
    worker.stop(computer).await.unwrap();
    worker.notify_demand();
    wait_for_actions(&calls, computer, "stop", 2).await;
    let deadline = Instant::now() + Duration::from_secs(3);
    while running.workers_running() != 0 {
        assert!(
            Instant::now() < deadline,
            "the manager never applied the stop"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // The replacement image is still downloading: the ensure is deferred.
    gates
        .create_modes
        .lock()
        .unwrap()
        .insert(computer.to_string(), 1);
    worker.wake(computer).await.unwrap();
    wait_for_creates(&calls, computer, 2).await;
    drop(worker.lock_lifecycle_for_test(computer).await);
    assert_eq!(
        actions_for(&calls, computer, "start"),
        1,
        "a deferred ensure started the old Worker"
    );

    // The retry deadline passes and the Supervisor answers the pull wait
    // again. The deferred passes in between must still not have started it.
    wait_for_creates(&calls, computer, 3).await;
    assert_eq!(
        actions_for(&calls, computer, "start"),
        1,
        "the old Worker was started while its replacement image downloaded"
    );

    // The image lands: the ensure succeeds, and only then does the Desktop
    // start again.
    gates
        .create_modes
        .lock()
        .unwrap()
        .remove(&computer.to_string());
    wait_for_creates(&calls, computer, 4).await;
    wait_for_actions(&calls, computer, "start", 2).await;
    {
        let calls = calls.lock().unwrap();
        let last_create = calls
            .iter()
            .rposition(|call| {
                call.path == "/v1/workers"
                    && call
                        .body
                        .as_ref()
                        .is_some_and(|body| body["computer"] == json!(computer))
            })
            .unwrap();
        let last_start = calls
            .iter()
            .rposition(|call| call.path == format!("/v1/workers/{computer}/start"))
            .unwrap();
        assert!(
            last_create < last_start,
            "the Desktop started before the new image"
        );
    }
    running.shutdown().await;
}

// A first pull that fails settles the demanded Computer Asleep after it went
// through the pull wait's Starting phase.
#[tokio::test(flavor = "multi_thread")]
async fn a_demanded_computer_settles_asleep_after_an_image_pull_failure() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
    let running = start_with_worker_config(
        worker_home(&dir),
        0,
        Some(WorkerConfig::for_test(
            supervisor,
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let owner = owner_account(&running).await;
    let worker = worker_manager(&running);
    let computer = Id::new();
    gates
        .create_modes
        .lock()
        .unwrap()
        .insert(computer.to_string(), 1);
    insert_hosted_computer(&running, hosted_view(computer, owner, "Broken"));
    worker.wake(computer).await.unwrap();
    wait_for_create(&calls, computer).await;
    // Acknowledge the pull wait: the Computer is demand-held and Starting.
    drop(worker.lock_lifecycle_for_test(computer).await);
    // The pull record leaves the phase to the manager tick, which sets
    // Starting because the Computer is demand-held.
    wait_for_phase(
        &worker,
        computer,
        neha_space::workers::WorkerPhase::Starting,
    )
    .await;

    // Now release the failure; the next create inside the retry window
    // answers the coded 502 and the Computer settles Asleep.
    gates
        .create_modes
        .lock()
        .unwrap()
        .insert(computer.to_string(), 2);
    wait_for_phase(&worker, computer, neha_space::workers::WorkerPhase::Asleep).await;
    assert_eq!(
        actions_for(&calls, computer, "start"),
        0,
        "a failed first pull must not start a desktop"
    );
    running.shutdown().await;
}

/// A running Worker whose channel is already up is healthy: consecutive ticks
/// must not call `start` on it again.
#[tokio::test(flavor = "multi_thread")]
async fn an_online_worker_is_not_started_again() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, _gates) = fake_supervisor_with(false).await;
    let running = start_with_worker_config(
        worker_home(&dir),
        0,
        Some(WorkerConfig::for_test(
            supervisor,
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let owner = owner_account(&running).await;
    let worker = worker_manager(&running);
    let computer = Id::new();
    insert_hosted_computer(&running, hosted_view(computer, owner, "Healthy"));
    worker.wake(computer).await.unwrap();
    let created = wait_for_create(&calls, computer).await;
    let token = created.body.as_ref().unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut device = connect_worker_channel(&running, &token, computer).await;
    wait_for_phase(&worker, computer, neha_space::workers::WorkerPhase::Awake).await;
    let starts = actions_for(&calls, computer, "start");
    assert_eq!(starts, 1, "the Worker was started once");

    // A dropped and reconnected channel is two more ticks. The Worker is
    // running but offline for a moment, then online again; neither tick may
    // ask the Supervisor to start it.
    device.close(None).await.ok();
    wait_for_phase(
        &worker,
        computer,
        neha_space::workers::WorkerPhase::Starting,
    )
    .await;
    let mut device = connect_worker_channel(&running, &token, computer).await;
    wait_for_phase(&worker, computer, neha_space::workers::WorkerPhase::Awake).await;
    assert_eq!(
        actions_for(&calls, computer, "start"),
        starts,
        "a healthy online Worker was started again"
    );
    assert_eq!(
        creates_for(&calls, computer),
        1,
        "a healthy online Worker was created again"
    );

    device.close(None).await.ok();
    running.shutdown().await;
}

/// A connected channel is demand the manager must read even while another
/// Computer's Supervisor call is in flight.
#[tokio::test(flavor = "multi_thread")]
async fn a_connected_channel_reaches_the_manager_while_a_request_is_in_flight() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
    gates
        .stop_blocks
        .store(true, std::sync::atomic::Ordering::SeqCst);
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
    let owner = owner_account(&running).await;
    let worker = worker_manager(&running);
    let slow = Id::new();
    let online = Id::new();
    // The online Computer is held before it is visible, so it is started and
    // then kept running.
    worker.hold(online);
    {
        let mut state = running.test_fields().state.write().unwrap();
        state
            .computers
            .insert(slow, hosted_view(slow, owner, "Slow"));
    }
    // The slow Computer is provisioned and started first, then its hold ends
    // so the idle stop reaches the Supervisor and stays in flight.
    worker.wake(slow).await.unwrap();
    wait_for_create(&calls, slow).await;
    wait_for_actions(&calls, slow, "start", 1).await;
    worker.clear_hold(slow);
    worker.notify_demand();
    wait_for_actions(&calls, slow, "stop", 1).await;

    insert_hosted_computer(&running, hosted_view(online, owner, "Online"));
    worker.notify_demand();

    // The idle Computer's stop is held in flight; the online Computer is
    // created and started despite it.
    let created = wait_for_create(&calls, online).await;
    let token = created.body.as_ref().unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_for_actions(&calls, online, "start", 1).await;
    wait_for_phase(&worker, online, neha_space::workers::WorkerPhase::Starting).await;
    let starts = actions_for(&calls, online, "start");

    // Its channel connects while the slow stop is still held: the manager must
    // read the change and mark the running Worker awake, without starting it
    // again.
    let mut device = connect_worker_channel(&running, &token, online).await;
    wait_for_phase(&worker, online, neha_space::workers::WorkerPhase::Awake).await;
    assert_eq!(
        actions_for(&calls, online, "start"),
        starts,
        "a healthy online Worker was started again"
    );
    assert_eq!(
        gates
            .stops_answered
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the channel change was served only after the slow Supervisor call finished"
    );

    release_gated_calls(&gates);
    device.close(None).await.ok();
    running.shutdown().await;
}

/// A Wake that lands while the manager's idle stop is in flight survives the
/// stop and restarts the Worker on the next pass.
#[tokio::test(flavor = "multi_thread")]
async fn a_wake_during_an_idle_stop_restarts_the_worker() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
    gates
        .stop_blocks
        .store(true, std::sync::atomic::Ordering::SeqCst);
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
    let owner = owner_account(&running).await;
    let worker = worker_manager(&running);
    let computer = Id::new();
    insert_hosted_computer(&running, hosted_view(computer, owner, "Racy"));
    worker.wake(computer).await.unwrap();
    wait_for_create(&calls, computer).await;
    wait_for_actions(&calls, computer, "start", 1).await;

    // The Worker goes idle and its stop reaches the Supervisor, which holds
    // the answer. A Wake lands while that stop is in flight.
    worker.clear_hold(computer);
    worker.notify_demand();
    wait_for_actions(&calls, computer, "stop", 1).await;
    worker.wake(computer).await.unwrap();
    assert!(worker.held(computer), "the Wake did not take the hold");

    // The idle stop does not end the hold it raced, so the next pass starts
    // the Worker again.
    release_gated_calls(&gates);
    wait_for_actions(&calls, computer, "start", 2).await;
    assert!(worker.held(computer), "the restart lost the Wake's hold");

    running.shutdown().await;
}

/// A command that stops one Computer waits for the manager's in-flight start
/// of that same Computer instead of interleaving two Supervisor calls.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_stop_waits_for_an_in_flight_start() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
    gates
        .start_blocks
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let running = start_with_worker_config(
        worker_home(&dir),
        0,
        Some(WorkerConfig::for_test(
            supervisor,
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let owner: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let worker = worker_manager(&running);
    let computer = Id::new();
    insert_hosted_computer(&running, hosted_view(computer, owner, "Busy"));
    worker.wake(computer).await.unwrap();
    // The manager's start reaches the Supervisor and is held there, so the
    // manager holds this Computer's lifecycle lock.
    wait_for_actions(&calls, computer, "start", 1).await;
    assert_eq!(
        gates
            .starts_answered
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );

    let mut admin = open_socket(&running.url(), &token).await;
    let mut controller = open_socket(&running.url(), &token).await;
    let stopping = tokio::spawn(async move {
        command(&mut controller, CommandCall::ComputerStop { computer }).await
    });
    // A different command confirms the stop is queued: the Space is serving
    // requests while the stop waits behind the lifecycle lock.
    let _ = command(&mut admin, CommandCall::ComputerList).await;
    assert_eq!(
        actions_for(&calls, computer, "stop"),
        0,
        "the command stop raced the in-flight start"
    );

    release_gated_calls(&gates);
    let stopped = stopping.await.expect("the stop command ends");
    assert_eq!(stopped["computer"]["id"], json!(computer));
    assert!(
        !worker.held(computer),
        "an explicit stop must end the manual hold"
    );
    {
        let calls = calls.lock().unwrap();
        let start = calls
            .iter()
            .position(|call| call.path == format!("/v1/workers/{computer}/start"))
            .expect("the start was recorded");
        let stop = calls
            .iter()
            .position(|call| call.path == format!("/v1/workers/{computer}/stop"))
            .expect("the stop was recorded");
        assert!(
            start < stop,
            "the stop reached the Supervisor before the start finished"
        );
        assert_eq!(
            calls[stop].query, "start_answered=1",
            "the stop did not wait for the in-flight start"
        );
    }

    running.shutdown().await;
}

/// A failed idle stop must not count as a stop: the Worker stays provisioned
/// and the next tick retries the stop instead of creating a second container
/// the Supervisor never asked for.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_idle_stop_keeps_the_worker_provisioned() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
    gates
        .stop_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);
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
    let owner = owner_account(&running).await;
    let worker = worker_manager(&running);
    let computer = Id::new();
    insert_hosted_computer(&running, hosted_view(computer, owner, "Stuck"));
    worker.wake(computer).await.unwrap();
    wait_for_create(&calls, computer).await;
    wait_for_actions(&calls, computer, "start", 1).await;
    worker.clear_hold(computer);
    worker.notify_demand();
    // The idle tick tries to stop the Worker and is refused. The next tick
    // retries the stop; a create between the two would repeat the failed
    // container and race the Supervisor's own state.
    wait_for_actions(&calls, computer, "stop", 2).await;
    assert_eq!(
        creates_for(&calls, computer),
        1,
        "a failed stop made the manager create the Worker again"
    );
    running.shutdown().await;
}

/// A manager task that queued behind a deletion must not create the Worker
/// again from the snapshot it took before the deletion committed.
#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_computer_is_not_recreated_by_a_queued_manager_task() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
    gates
        .delete_blocks
        .store(true, std::sync::atomic::Ordering::SeqCst);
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
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let owner: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let worker = worker_manager(&running);

    // A Computer whose create the Supervisor refuses is an observable probe:
    // every reconcile pass that reaches it retries the create.
    let probe = Id::new();
    gates
        .creates_failing
        .lock()
        .unwrap()
        .insert(probe.to_string());
    insert_hosted_computer(&running, hosted_view(probe, owner, "Probe"));
    // The probe needs demand of its own: a strictly lazy Computer with no
    // demand is never asked of the Supervisor, so it could not show a pass.
    worker.wake(probe).await.unwrap();
    wait_for_creates(&calls, probe, 1).await;

    // The doomed Computer was never provisioned: its create is refused too, so
    // a stale snapshot can only try to create it, never see it running.
    let doomed = Id::new();
    gates
        .creates_failing
        .lock()
        .unwrap()
        .insert(doomed.to_string());
    insert_hosted_computer(&running, hosted_view(doomed, owner, "Doomed"));

    // The deletion reaches the Supervisor and holds the doomed Computer's
    // lifecycle lock while it waits there.
    let mut deleter = open_socket(&running.url(), &token).await;
    let deleting = tokio::spawn(async move {
        try_command(
            &mut deleter,
            CommandCall::ComputerDelete { computer: doomed },
        )
        .await
    });
    wait_for_deletes(&calls, doomed, 1).await;

    // Two demand passes: the first queues the doomed Computer's lifecycle task
    // behind the deletion's lock; the second sees it in flight and records the
    // follow-up it is owed.
    let probes = creates_for(&calls, probe);
    worker.notify_demand();
    wait_for_creates(&calls, probe, probes + 1).await;
    let probes = creates_for(&calls, probe);
    worker.notify_demand();
    wait_for_creates(&calls, probe, probes + 1).await;

    // Release the deletion: it commits while its lifecycle lock is still held.
    release_gated_calls(&gates);
    let deleted = deleting
        .await
        .expect("the delete task ends")
        .expect("the deletion succeeds");
    assert_eq!(deleted["computer"], json!(doomed));
    assert!(
        !running
            .test_fields()
            .state
            .read()
            .unwrap()
            .computers
            .contains_key(&doomed),
        "the deletion did not commit"
    );

    // The queued task acquires the lock after the deletion; taking the lock
    // here queues behind it, so its calls are already made or impossible.
    let queued = worker.lock_lifecycle_for_test(doomed).await;
    drop(queued);
    // A queued task cannot be observed directly, so allow one short window for
    // a wrongly re-created Worker to reach the fake Supervisor.
    tokio::time::sleep(Duration::from_millis(250)).await;

    {
        let calls = calls.lock().unwrap();
        let deleted_at = calls
            .iter()
            .position(|call| call.path == format!("/v1/workers/{doomed}"))
            .expect("the delete was recorded");
        for call in &calls[deleted_at + 1..] {
            let recreated = call.path == format!("/v1/workers/{doomed}")
                || call.path.starts_with(&format!("/v1/workers/{doomed}/"))
                || (call.path == "/v1/workers"
                    && call
                        .body
                        .as_ref()
                        .is_some_and(|body| body["computer"] == json!(doomed)));
            assert!(
                !recreated,
                "the deleted Computer's Worker was recreated: {call:?}"
            );
        }
    }

    running.shutdown().await;
}

/// Demand that appears after the manager's pass snapshot keeps the Worker up:
/// the idle decision re-reads live demand immediately before stopping it.
#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_that_appears_before_the_idle_stop_keeps_the_worker_up() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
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
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let owner: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let worker = worker_manager(&running);

    // A probe Computer makes the pass visible: its create is refused, so every
    // pass that reaches it retries and records a call.
    let probe = Id::new();
    gates
        .creates_failing
        .lock()
        .unwrap()
        .insert(probe.to_string());
    let computer = Id::new();
    {
        let mut state = running.test_fields().state.write().unwrap();
        state
            .computers
            .insert(probe, hosted_view(probe, owner, "Probe"));
        state
            .computers
            .insert(computer, hosted_view(computer, owner, "Idle"));
    }
    let mut admin = open_socket(&running.url(), &token).await;
    let bot = command(
        &mut admin,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: Some(BotComputer::Id(computer)),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(bot["bot"]["id"].clone()).unwrap();

    // The probe needs demand of its own to retry its create on every pass.
    worker.wake(probe).await.unwrap();

    // Hold the lifecycle lock so the pass below snapshots the Computer before
    // the viewer exists; the probe proves that pass ran.
    let held = worker.lock_lifecycle_for_test(computer).await;
    let probes = creates_for(&calls, probe);
    worker.notify_demand();
    wait_for_creates(&calls, probe, probes + 1).await;

    // The viewer appears after the snapshot, while the task waits on the lock.
    let mut viewer = open_viewer(&running, bot, &token).await;
    wait_for_watcher(&running).await;
    drop(held);

    // The task creates the Worker and then re-reads demand: the viewer means
    // it must not stop it. Waiting for the create, then taking the lock, runs
    // after the decision the task makes under that lock.
    wait_for_creates(&calls, computer, 1).await;
    let done = worker.lock_lifecycle_for_test(computer).await;
    drop(done);
    assert_eq!(
        actions_for(&calls, computer, "stop"),
        0,
        "the idle stop ignored a viewer that appeared after its snapshot"
    );

    viewer.close(None).await.ok();
    running.shutdown().await;
}

/// An owner Stop that waits behind a manager operation must re-check the
/// Desktop's eligibility, so a viewer that appears while it waits refuses it.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_stop_is_refused_when_a_viewer_appears_while_it_waits() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
    gates
        .start_blocks
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let running = start_with_worker_config(
        worker_home(&dir),
        0,
        Some(WorkerConfig::for_test(
            supervisor,
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let worker = worker_manager(&running);
    let mut admin = open_socket(&running.url(), &token).await;
    let created = command(
        &mut admin,
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Busy".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    let bot = command(
        &mut admin,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: Some(BotComputer::Id(computer)),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(bot["bot"]["id"].clone()).unwrap();

    // The manager's start is in flight, so the Stop queues behind the
    // Computer's lifecycle lock.
    worker.wake(computer).await.unwrap();
    wait_for_actions(&calls, computer, "start", 1).await;
    let mut stopper = open_socket(&running.url(), &token).await;
    let stopping = tokio::spawn(async move {
        try_command(&mut stopper, CommandCall::ComputerStop { computer }).await
    });
    // Let the Stop reach the lifecycle lock before the viewer exists: without
    // the re-check it would pass eligibility and then stop a watched Desktop.
    tokio::task::yield_now().await;

    // A viewer appears while the Stop waits.
    let mut viewer = open_viewer(&running, bot, &token).await;
    wait_for_watcher(&running).await;

    release_gated_calls(&gates);
    let refused = stopping
        .await
        .expect("the stop task ends")
        .expect_err("a watched Desktop cannot sleep");
    assert_eq!(refused, ErrorCode::InvalidArgument);
    assert_eq!(
        actions_for(&calls, computer, "stop"),
        0,
        "the refused Stop reached the Supervisor"
    );

    viewer.close(None).await.ok();
    running.shutdown().await;
}

/// A Wake that arrives while the Computer's first start is in flight is served
/// as soon as that task ends, so the second create and start follow it without
/// another trigger.
#[tokio::test(flavor = "multi_thread")]
async fn a_wake_during_an_in_flight_start_is_served_without_another_trigger() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
    gates
        .start_blocks
        .store(true, std::sync::atomic::Ordering::SeqCst);
    gates
        .start_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let running = start_with_worker_config(
        worker_home(&dir),
        0,
        Some(WorkerConfig::for_test(
            supervisor,
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let owner = owner_account(&running).await;
    let worker = worker_manager(&running);
    let computer = Id::new();
    insert_hosted_computer(&running, hosted_view(computer, owner, "Raced"));
    worker.wake(computer).await.unwrap();
    // The first start reaches the Supervisor and is held there, then refused.
    wait_for_actions(&calls, computer, "start", 1).await;

    // The Wake arrives while that start is in flight, so the pass it triggers
    // cannot act yet.
    worker.wake(computer).await.unwrap();
    // Releasing the refused start lets the owed pass create and start it.
    release_gated_calls(&gates);
    wait_for_creates(&calls, computer, 2).await;
    wait_for_actions(&calls, computer, "start", 2).await;

    {
        let calls = calls.lock().unwrap();
        let first_start = calls
            .iter()
            .position(|call| call.path == format!("/v1/workers/{computer}/start"))
            .expect("the first start was recorded");
        let second_create = calls
            .iter()
            .enumerate()
            .filter(|(_, call)| {
                call.path == "/v1/workers"
                    && call
                        .body
                        .as_ref()
                        .is_some_and(|body| body["computer"] == json!(computer))
            })
            .nth(1)
            .map(|(index, _)| index)
            .expect("the owed pass created the Worker again");
        assert!(
            second_create > first_start,
            "the owed pass ran before the in-flight start ended"
        );
    }

    running.shutdown().await;
}

/// One demand event that arrives while two Computers are in flight must not
/// keep scheduling them after the demand is gone: an owed pass belongs to its
/// Computer, so one completion can never re-mark another.
#[tokio::test(flavor = "multi_thread")]
async fn a_single_demand_event_does_not_keep_two_in_flight_computers_churning() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
    gates
        .start_blocks
        .store(true, std::sync::atomic::Ordering::SeqCst);
    gates
        .start_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let running = start_with_worker_config(
        worker_home(&dir),
        0,
        Some(WorkerConfig::for_test(
            supervisor,
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let owner = owner_account(&running).await;
    let worker = worker_manager(&running);
    let (first, second, probe) = (Id::new(), Id::new(), Id::new());
    // The probe Computer shows that a reconcile pass ran: its create is always
    // refused, so every pass that reaches it retries and records a call.
    gates
        .creates_failing
        .lock()
        .unwrap()
        .insert(probe.to_string());
    {
        let mut state = running.test_fields().state.write().unwrap();
        state
            .computers
            .insert(first, hosted_view(first, owner, "First"));
        state
            .computers
            .insert(second, hosted_view(second, owner, "Second"));
        state
            .computers
            .insert(probe, hosted_view(probe, owner, "Probe"));
    }
    // Both Computers are demand-driven, and both of their starts are held in
    // flight at the same time.
    worker.wake(probe).await.unwrap();
    worker.wake(first).await.unwrap();
    worker.wake(second).await.unwrap();
    wait_for_actions(&calls, first, "start", 1).await;
    wait_for_actions(&calls, second, "start", 1).await;

    // One demand event arrives while both tasks are in flight. The probe's
    // create shows the event's pass ran before the starts are released.
    let probes = creates_for(&calls, probe);
    worker.notify_demand();
    wait_for_creates(&calls, probe, probes + 1).await;

    // Release the starts: both are refused, and each Computer is owed the pass
    // the demand event could not serve.
    //
    // A completion must run only its own Computer's owed pass. If it ran a
    // global pass instead, that pass would reach the probe and every other
    // idle Computer, and the two completions could keep scheduling each other.
    let probes_before = creates_for(&calls, probe);
    release_gated_calls(&gates);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let probes_after = creates_for(&calls, probe);
    assert!(
        probes_after - probes_before <= 2,
        "completions kept scheduling global passes: probe calls {} -> {}",
        probes_before,
        probes_after
    );

    // The owed pass for each Computer still runs.
    wait_for_creates(&calls, first, 2).await;
    wait_for_creates(&calls, second, 2).await;
    wait_for_actions(&calls, first, "start", 2).await;
    wait_for_actions(&calls, second, "start", 2).await;

    running.shutdown().await;
}

/// Waits until the runtime clears one Computer's drain mark.
async fn wait_for_drain_end(worker: &neha_space::workers::WorkerRuntime, computer: Id) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while worker.is_draining(computer) {
        assert!(Instant::now() < deadline, "the Computer stayed draining");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// A watch waiting for a drained Computer is refused at once with the reason,
/// instead of waiting out the attach limit and reporting it offline.
#[tokio::test(flavor = "multi_thread")]
async fn a_watch_waiting_for_a_draining_computer_is_refused_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, gates) = fake_supervisor_with(false).await;
    // The first start stays in flight, so the channel cannot come up between
    // the watch's first frame and the drain; the wait stays in its waiting
    // state where the drain notification can reach it. `always_on` keeps that
    // drain while no Worker runs: without it the manager is entitled to retire
    // a drain on an idling Computer, and the watch would legitimately go back
    // to waiting for admission instead of observing the refusal.
    gates
        .start_blocks
        .store(true, std::sync::atomic::Ordering::SeqCst);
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
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running.url(), &token).await;
    let bot = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Watcher".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(bot["computer"]["id"].clone()).unwrap();
    let bot: Id = serde_json::from_value(bot["bot"]["id"].clone()).unwrap();
    wait_for_create(&calls, computer).await;

    let mut request = format!("ws://{}/api/screens/{bot}", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut viewer, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    // The watch is accepted while the Worker is asleep; the wait is where a
    // later drain must interrupt it.
    assert_eq!(next_viewer_phase(&mut viewer).await, "waking");

    let reason = "Hosted Computers are paused by the Deployment Operator";
    let worker = worker_manager(&running);
    worker.mark_draining_with_code(computer, reason, DrainCode::ComputePaused);
    worker.notify_demand();

    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("a draining watch must not wait out the attach limit");
    assert_eq!(told["code"], json!("compute_paused"));
    assert_eq!(told["error"], json!(reason));

    gates.release_start.notify_one();
    tokio::time::sleep(Duration::from_millis(50)).await;
    running.shutdown().await;
}

/// A stale hold must not restart a Worker that Hosted Compute just stopped.
#[tokio::test(flavor = "multi_thread")]
async fn a_draining_computer_stops_its_idle_worker() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, _gates) = fake_supervisor_with(false).await;
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        false,
        Duration::from_secs(3600),
    )
    .with_compute_drain_grace(Duration::from_secs(30));
    let running = start_with_worker_config(worker_home(&dir), 0, Some(config))
        .await
        .unwrap();
    let owner = owner_account(&running).await;
    let worker = worker_manager(&running);
    let computer = Id::new();
    insert_hosted_computer(&running, hosted_view(computer, owner, "Creditless"));
    worker.wake(computer).await.unwrap();
    wait_for_actions(&calls, computer, "start", 1).await;
    // The manual hold ends before the drain: the Worker stays up on the idle
    // timer, and the drained Computer must not start it again.
    worker.clear_hold(computer);

    worker.mark_draining(
        computer,
        "the Deployment Hosted Compute credit is exhausted",
    );
    // The drain mark is transient: the manager's own reconcile pass may stop
    // this idle Worker and retire the mark before the next line runs. The
    // observable contract is the stop, the cleared drain, the Asleep phase,
    // and the absence of a second start asserted below.
    worker.notify_demand();

    wait_for_actions(&calls, computer, "stop", 1).await;
    wait_for_drain_end(&worker, computer).await;
    worker.notify_demand();
    wait_for_phase(&worker, computer, neha_space::workers::WorkerPhase::Asleep).await;
    assert_eq!(
        actions_for(&calls, computer, "start"),
        1,
        "a drained Computer started its Worker again"
    );

    running.shutdown().await;
}

/// A Worker that reconnects while its Computer is draining is stopped, not
/// billed as a new session.
///
/// `always_on` keeps the drain after the Manager's stop, so the reconnect is
/// refused by the drain itself rather than by a fresh admission check.
#[tokio::test(flavor = "multi_thread")]
async fn a_draining_computer_stops_a_reconnecting_worker() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, _gates) = fake_supervisor_with(false).await;
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        true,
        Duration::from_secs(3600),
    );
    let running = start_with_worker_config(worker_home(&dir), 0, Some(config))
        .await
        .unwrap();
    let owner = owner_account(&running).await;
    let worker = worker_manager(&running);
    let computer = Id::new();
    insert_hosted_computer(&running, hosted_view(computer, owner, "Reconnecting"));
    worker.wake(computer).await.unwrap();
    let created = wait_for_create(&calls, computer).await;
    let token = created.body.as_ref().unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_for_actions(&calls, computer, "start", 1).await;

    // Hold the manager's decision still: the reconnecting channel itself must
    // stop the Worker, not the next reconcile pass.
    let lifecycle = worker.lock_lifecycle_for_test(computer).await;
    worker.mark_draining(
        computer,
        "Hosted Computers are paused by the Deployment Operator",
    );
    let mut device = connect_worker_channel(&running, &token, computer).await;
    // The refusal belongs after the manager's operation: the channel waits for
    // the Computer's lifecycle lock before it stops the Worker.
    drop(lifecycle);
    wait_for_actions(&calls, computer, "stop", 1).await;
    // The refused channel is closed now instead of being left for the Worker
    // to discover on its next frame. The greeting was queued before the link
    // published, so drain it first.
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match device.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => continue,
            }
        }
    })
    .await;
    assert!(
        closed.is_ok(),
        "a refused reconnecting channel was not closed"
    );
    drop(device);

    // The refused channel opened no billing session, so nothing was billed.
    let server = neha_space::test_support::server::server_for_test(&running);
    let meter = neha_space::test_support::server::compute_meter(server).expect("compute meter");
    assert!(
        meter.awake_since(computer).is_none(),
        "a draining reconnect opened a billing session"
    );

    running.shutdown().await;
}

/// Hosted Compute outranks `always_on`: a drained Computer still stops.
#[tokio::test(flavor = "multi_thread")]
async fn an_always_on_computer_still_drains() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, _gates) = fake_supervisor_with(false).await;
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        true,
        Duration::from_secs(3600),
    );
    let running = start_with_worker_config(worker_home(&dir), 0, Some(config))
        .await
        .unwrap();
    let owner = owner_account(&running).await;
    let worker = worker_manager(&running);
    let computer = Id::new();
    insert_hosted_computer(&running, hosted_view(computer, owner, "AlwaysOn"));
    // `always_on` is demand by itself: the manager starts the Worker with no
    // Wake and no Run.
    wait_for_actions(&calls, computer, "start", 1).await;

    worker.mark_draining(
        computer,
        "the Deployment Hosted Compute credit is exhausted",
    );
    worker.notify_demand();

    wait_for_actions(&calls, computer, "stop", 1).await;
    // `always_on` demand never goes away, so the drain stays: clearing it here
    // would retry admission on every manager pass.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        worker.is_draining(computer),
        "an always_on Computer cleared its drain without a policy recovery"
    );
    assert_eq!(
        actions_for(&calls, computer, "start"),
        1,
        "an always_on drained Computer retried its start"
    );

    running.shutdown().await;
}

/// A Run queued on a drained, asleep `always_on` Computer ends now instead of
/// waiting forever behind a Worker the policy refuses.
#[tokio::test(flavor = "multi_thread")]
async fn a_drained_computer_answers_a_computer_tool_without_starting() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, _gates) = fake_supervisor_with(false).await;
    let (provider, provider_task) = fake_tool_then_text_provider().await;
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        true,
        Duration::from_secs(3600),
    );
    let (running, mut socket) = worker_owner_with_config(&dir, config).await;
    command(
        &mut socket,
        CommandCall::ProviderAdd(neha::surface::ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            metadata_vendor: None,
            protocol: neha::surface::ProviderProtocol::ChatCompletions,
            base_url: provider,
            api_key: "sk-test".to_owned(),
            declarations: vec![neha::surface::ModelDeclaration {
                name: "test-model".to_owned(),
                overrides: neha::surface::ModelOverrides::default(),
            }],
            default_model: Some("test-model".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            personal: false,
        }),
    )
    .await;
    let bot = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            description: None,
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
    // `always_on` starts the Worker with no demand and no channel.
    wait_for_actions(&calls, computer, "start", 1).await;

    let worker = worker_manager(&running);
    let reason = "the Deployment Hosted Compute credit is exhausted";
    worker.mark_draining(computer, reason);
    worker.notify_demand();
    wait_for_actions(&calls, computer, "stop", 1).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        worker.is_draining(computer),
        "the drained always_on Computer lost its drain after the stop"
    );

    let sent = command(
        &mut socket,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "work".to_owned(),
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
        }),
    )
    .await;
    let run: Id = serde_json::from_value(sent["targets"][0]["run"].clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let shown = loop {
        let shown = command(&mut socket, CommandCall::RunShow { run }).await;
        if shown["status"] == json!("succeeded") {
            break shown;
        }
        assert!(
            Instant::now() < deadline,
            "the textual Run did not finish on a drained Computer: {:?}",
            shown["status"]
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    // The Model still answered; only its Computer Action was refused, with
    // the privacy-safe drain reason.
    let actions = shown["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 1, "{shown:?}");
    assert_eq!(actions[0]["status"], "failed", "{shown:?}");
    assert!(
        actions[0]["error"]
            .as_str()
            .is_some_and(|error| error.contains(reason) || error.contains("credit")),
        "the failed Action did not name the drain: {shown:?}"
    );
    // The Computer must not have started a Worker to pick the Action up.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(actions_for(&calls, computer, "start"), 1);

    provider_task.abort();
    running.shutdown().await;
}

/// A draining Worker keeps serving its one in-flight Action, and stops when
/// that Action ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_draining_computer_waits_for_its_pending_action() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task, _gates) = fake_supervisor_with(false).await;
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        false,
        Duration::from_secs(3600),
    )
    .with_compute_drain_grace(Duration::from_secs(30));
    let (running, mut socket) = worker_owner_with_config(&dir, config).await;
    let (provider, provider_task) = fake_tool_provider().await;
    command(
        &mut socket,
        CommandCall::ProviderAdd(neha::surface::ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            metadata_vendor: None,
            protocol: neha::surface::ProviderProtocol::ChatCompletions,
            base_url: provider,
            api_key: "sk-test".to_owned(),
            declarations: vec![neha::surface::ModelDeclaration {
                name: "test-model".to_owned(),
                overrides: neha::surface::ModelOverrides::default(),
            }],
            default_model: Some("test-model".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            personal: false,
        }),
    )
    .await;
    let bot = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            description: None,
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
    let bot_id: Id = serde_json::from_value(bot["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let sent = command(
        &mut socket,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "work".to_owned(),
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
        }),
    )
    .await;
    let run: Id = serde_json::from_value(sent["targets"][0]["run"].clone()).unwrap();
    // The Run's first Computer call provisions the Worker; its token opens the
    // channel the Action is dispatched over.
    let created = wait_for_create(&calls, computer).await;
    let token = created.body.as_ref().unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut device = connect_worker_channel(&running, &token, computer).await;
    wait_worker_online(&mut socket, computer).await;
    // The Action reaches the channel and stays unanswered: the Space owes the
    // Worker one result while the test decides what happens next.
    let action = loop {
        match tokio::time::timeout(Duration::from_secs(5), next_device_frame(&mut device)).await {
            Ok(neha_computer::channel::HostFrame::Action { id, .. }) => break id,
            Ok(_) => continue,
            Err(_) => panic!("the Space never dispatched an Action to the Worker"),
        }
    };
    assert!(action > 0, "the Space dispatches an identified Action");
    assert_eq!(
        running.test_fields().links.pending_actions(computer),
        1,
        "the test needs one in-flight Action"
    );

    let reason = "the Deployment Hosted Compute credit is exhausted";
    let worker = worker_manager(&running);
    worker.mark_draining(computer, reason);
    worker.notify_demand();
    let until = Instant::now() + Duration::from_millis(300);
    while Instant::now() < until {
        assert_eq!(
            actions_for(&calls, computer, "stop"),
            0,
            "the manager stopped the Worker while an Action was still owed"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let listed = command(&mut socket, CommandCall::ComputerList).await;
    assert_eq!(listed[0]["draining_reason"], json!(reason));
    assert!(
        listed[0]["awake_since"].is_string(),
        "an awake billed Computer reports when its session opened"
    );
    // The Chat view reads the same facts through `bot_show`; a missing meter
    // there hides the awake banner and the drain reason from the main flow.
    let shown_bot = command(&mut socket, CommandCall::BotShow { bot: bot_id }).await;
    assert_eq!(shown_bot["computer"]["draining_reason"], json!(reason));
    assert!(
        shown_bot["computer"]["awake_since"].is_string(),
        "`bot_show` lost the meter's awake session: {shown_bot:?}"
    );

    // The Action's result reaches the Space through the channel. The draining
    // Run must not start another Step or Action: replying is not a licence to
    // keep burning model and compute time during the grace window.
    let reply = neha_computer::channel::DeviceFrame::Result {
        id: action,
        status: neha_computer::ActionStatus::Succeeded,
        output: neha_computer::ToolOutput::full("dispatched"),
        picture: None,
    };
    device
        .send(Message::Text(serde_json::to_string(&reply).unwrap().into()))
        .await
        .unwrap();
    let until = Instant::now() + Duration::from_secs(1);
    while Instant::now() < until {
        let left = until.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, next_device_frame(&mut device)).await {
            Ok(neha_computer::channel::HostFrame::Action { id, action, .. }) => {
                panic!("a draining Computer dispatched a second Action {id}: {action:?}")
            }
            // Notices and heartbeats are not work; keep looking for an Action
            // until the observation window closes.
            Ok(_) => {}
            Err(_) => break,
        }
    }
    // The Action's answer lets the manager stop the Worker; the next Computer
    // tool would answer the drain refusal.
    wait_for_actions(&calls, computer, "stop", 1).await;
    // End the Run so its demand is released and the manager may clear the
    // drain once the channel is gone. A Run that already ended on its own has
    // nothing to stop.
    let shown = command(&mut socket, CommandCall::RunShow { run }).await;
    if matches!(
        shown["status"].as_str(),
        Some("running" | "waiting" | "queued")
    ) {
        command(&mut socket, CommandCall::RunStop { run }).await;
    }
    device.close(None).await.ok();
    // The close reaches the socket handler asynchronously: poll until the
    // final slice settled and `awake_since` cleared.
    let deadline = Instant::now() + Duration::from_secs(5);
    let listed = loop {
        let listed = command(&mut socket, CommandCall::ComputerList).await;
        if listed[0].get("awake_since").is_none() && listed[0].get("draining_reason").is_none() {
            break listed;
        }
        assert!(
            Instant::now() < deadline,
            "the closed session never settled: {listed:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(listed[0].get("draining_reason").is_none());
    assert!(listed[0].get("awake_since").is_none());

    provider_task.abort();
    running.shutdown().await;
}

// ---- Lazy Computer wake ----

/// The workspace a paired fake Local machine reports at pairing.
const LOCAL_WORKSPACE: &str = "/home/ada/.neha/workspace";

/// One Provider reply that calls a tool.
fn provider_tool_reply(tool: &str, arguments: Value) -> String {
    let call = json!({
        "choices": [{
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": "call-1",
                    "type": "function",
                    "function": {
                        "name": tool,
                        "arguments": arguments.to_string(),
                    },
                }],
            },
        }],
    });
    format!("data: {call}\n\ndata: [DONE]\n\n")
}

/// One Provider reply that answers in text.
fn provider_text_reply(text: &str) -> String {
    let delta = json!({"choices": [{"delta": {"content": text}}]});
    let usage = json!({
        "choices": [{"delta": {}}],
        "usage": {"prompt_tokens": 5, "completion_tokens": 3},
    });
    format!("data: {delta}\n\ndata: {usage}\n\ndata: [DONE]\n\n")
}

/// A fake Provider that answers with `replies` in order and repeats the last.
async fn fake_scripted_provider(replies: Vec<String>) -> (String, tokio::task::JoinHandle<()>) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;

    let replies = Arc::new(replies);
    let requests = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |_request: axum::body::Bytes| {
            let replies = Arc::clone(&replies);
            let requests = Arc::clone(&requests);
            async move {
                let index = requests.fetch_add(1, Ordering::SeqCst);
                let body = replies
                    .get(index)
                    .unwrap_or_else(|| replies.last().expect("a scripted reply"))
                    .clone();
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(body))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}/v1"), task)
}

/// Adds the scripted test Provider to a Space.
async fn add_test_provider(socket: &mut Socket, base_url: String) {
    command(
        socket,
        CommandCall::ProviderAdd(neha::surface::ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            metadata_vendor: None,
            protocol: neha::surface::ProviderProtocol::ChatCompletions,
            base_url,
            api_key: "sk-test".to_owned(),
            declarations: vec![neha::surface::ModelDeclaration {
                name: "test-model".to_owned(),
                overrides: neha::surface::ModelOverrides::default(),
            }],
            default_model: Some("test-model".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            personal: false,
        }),
    )
    .await;
}

/// Connects a paired Local machine's channel.
async fn connect_local_channel(
    running: &neha_space::Running,
    token: &str,
    computer: Id,
    workspace: &str,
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
                app_control_driver: Default::default(),
                version: neha_computer::channel::CHANNEL_VERSION,
                min_version: None,
                computer: computer.to_string(),
                workspace: workspace.to_owned(),
                sandbox: true,
                supports_grants: Some(true),
                supports_full_access: Some(true),
                supports_cwd: Some(true),
                path_style: Some(Default::default()),
                supports_screen: None,
                supports_local_viewing: false,
                supports_local_control: false,
                supports_app_control: false,
                supports_text_input: true,
                supports_horizontal_wheel: true,
                supports_app_scroll_target: true,
                os: Some(neha_computer::channel::PlatformOs::Linux),
                permissions: Vec::new(),
                read_isolation: None,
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
    socket
}

/// Pairs a fake Local machine, approves it, and returns its online channel.
async fn pair_local_computer(running: &neha_space::Running, socket: &mut Socket) -> (Id, Socket) {
    let machine = URL_SAFE_NO_PAD.encode([7_u8; 32]);
    let poll_secret = URL_SAFE_NO_PAD.encode([9_u8; 32]);
    let started = crate::server::http_client()
        .clone()
        .post(format!("{}/api/computers/pair", running.url()))
        .json(&json!({
            "machine": "laptop",
            "workspace": LOCAL_WORKSPACE,
            "token": machine.clone(),
            "poll_secret": poll_secret.clone(),
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(started.status(), reqwest::StatusCode::OK);
    let started: Value = started.json().await.unwrap();
    let device = started["device"].as_str().unwrap().to_owned();
    let code = started["code"].as_str().unwrap().to_owned();
    let added = command(
        socket,
        CommandCall::ComputerAdd {
            code,
            grant_primary: None,
        },
    )
    .await;
    let computer: Id = serde_json::from_value(added["id"].clone()).unwrap();
    assert_eq!(added["kind"], "local");

    let approved = crate::server::http_client()
        .clone()
        .post(format!("{}/api/computers/pair/{device}", running.url()))
        .json(&json!({"secret": poll_secret}))
        .send()
        .await
        .unwrap();
    assert_eq!(approved.status(), reqwest::StatusCode::OK);
    let approved: Value = approved.json().await.unwrap();
    assert_eq!(approved["state"], "approved");
    assert_eq!(approved["computer"], json!(computer));

    let device = connect_local_channel(running, &machine, computer, LOCAL_WORKSPACE).await;
    wait_worker_online(socket, computer).await;
    (computer, device)
}

/// Waits for the next Action a Computer is dispatched and returns its id.
async fn wait_for_device_action(socket: &mut Socket) -> (u64, neha_computer::channel::WireAction) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let frame = match tokio::time::timeout_at(deadline, next_device_frame(socket)).await {
            Ok(frame) => frame,
            Err(_) => panic!("the Computer was never dispatched an Action"),
        };
        if let neha_computer::channel::HostFrame::Action { id, action, .. } = frame {
            return (id, action);
        }
    }
}

/// Waits for the next source-file Read a Computer is dispatched.
async fn wait_for_device_read(socket: &mut Socket) -> (u64, String) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let frame = match tokio::time::timeout_at(deadline, next_device_frame(socket)).await {
            Ok(frame) => frame,
            Err(_) => panic!("the Computer was never asked for the source file"),
        };
        if let neha_computer::channel::HostFrame::Read { id, path, .. } = frame {
            return (id, path);
        }
    }
}

/// Waits for the next File delivery a Computer is dispatched.
async fn wait_for_device_write(
    socket: &mut Socket,
) -> (u64, String, String, neha_computer::channel::AccessFrame) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let frame = match tokio::time::timeout_at(deadline, next_device_frame(socket)).await {
            Ok(frame) => frame,
            Err(_) => panic!("the Computer was never handed the transferred file"),
        };
        if let neha_computer::channel::HostFrame::Write {
            id,
            path,
            bytes,
            access,
            ..
        } = frame
        {
            return (id, path, bytes, access);
        }
    }
}

/// Answers one Action with the shell report the Space records for a check.
fn shell_output(stdout: &str) -> neha_computer::ToolOutput {
    neha_computer::ToolOutput {
        text: format!("exit code: 0\nstdout:\n{stdout}\nstderr:\n\n"),
        truncated: false,
        omitted_bytes: 0,
        shell: Some(Box::new(neha_computer::ShellOutput {
            exit_code: Some(0),
            stdout_sha256: neha::blob::digest(stdout.as_bytes()),
            stdout: stdout.to_owned(),
            stdout_truncated: false,
            stdout_complete: true,
        })),
    }
}

/// Replies one shell Action with a clean exit and the given stdout.
async fn reply_shell(socket: &mut Socket, id: u64, stdout: &str) {
    let reply = neha_computer::channel::DeviceFrame::Result {
        id,
        status: neha_computer::ActionStatus::Succeeded,
        output: shell_output(stdout),
        picture: None,
    };
    socket
        .send(Message::Text(serde_json::to_string(&reply).unwrap().into()))
        .await
        .unwrap();
}

/// Replies one Action with a succeeded result carrying `text`.
async fn reply_succeeded(socket: &mut Socket, id: u64, text: &str) {
    let reply = neha_computer::channel::DeviceFrame::Result {
        id,
        status: neha_computer::ActionStatus::Succeeded,
        output: neha_computer::ToolOutput::full(text),
        picture: None,
    };
    socket
        .send(Message::Text(serde_json::to_string(&reply).unwrap().into()))
        .await
        .unwrap();
}

/// Lets the first approval card one Run raised.
async fn decide_run_approval(socket: &mut Socket, chat: Id, run: Id) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let listed = command(socket, CommandCall::ApprovalList { chat: Some(chat) }).await;
        if let Some(row) = listed
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["run"] == json!(run)))
        {
            let approval: Id = serde_json::from_value(row["approval"].clone()).unwrap();
            command(
                socket,
                CommandCall::ApprovalDecide {
                    approval,
                    allow: true,
                    lasting: false,
                    outgoing_draft: None,
                },
            )
            .await;
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the Run never raised its cross-boundary approval card"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A Run that stands aside on a Question must release the Computer demand its
/// turn used: the Desktop can then be stopped while the Run keeps waiting.
#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_run_releases_the_worker_demand_its_turn_used() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task) = fake_supervisor().await;
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        false,
        Duration::from_secs(3600),
    );
    let (running, mut socket) = worker_owner_with_config(&dir, config).await;
    let (provider, _provider_task) = fake_scripted_provider(vec![
        provider_tool_reply("shell", json!({"command": "printf dispatched"})),
        provider_tool_reply("ask_user", json!({"text": "Continue?"})),
        provider_text_reply("done"),
    ])
    .await;
    add_test_provider(&mut socket, provider).await;

    let created = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: Some(BotComputer::Hosted),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["bot"]["computer"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    let sent = command(
        &mut socket,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "dispatch".to_owned(),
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
        }),
    )
    .await;
    let run: Id = serde_json::from_value(sent["targets"][0]["run"].clone()).unwrap();
    // The Run's first Computer call is what provisions the Worker; the channel
    // is connected with the token the create hands back.
    let created_worker = wait_for_create(&calls, computer).await;
    let worker_token = created_worker
        .body
        .expect("the worker create carries a body")["token"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_for_actions(&calls, computer, "start", 1).await;

    let mut device = connect_worker_channel(&running, &worker_token, computer).await;
    assert!(matches!(
        next_device_frame(&mut device).await,
        neha_computer::channel::HostFrame::Welcome { .. }
    ));
    let (action, _) = wait_for_device_action(&mut device).await;
    reply_succeeded(&mut device, action, "dispatched").await;

    // The next turn only asks the User, so the turn ends without the machine.
    let waiting = wait_for_run(&mut socket, run, "waiting").await;
    assert_eq!(waiting["status"], "waiting", "{waiting}");
    // The channel keeps the Computer view online; closing it lets the accepted
    // Stop show the Desktop asleep. Wait for the disconnect to land before
    // asking, so the Stop never races the channel's own close.
    device.close(None).await.ok();
    drop(device);
    wait_worker_offline(&mut socket, computer).await;

    // `has_run_demand` is crate-private; `ComputerStop` re-reads it under the
    // lifecycle lock and refuses while the Run still holds any. The guard drops
    // when the turn ends, which trails the recorded status by a moment, so the
    // command is retried the way every other helper polls.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match try_command(&mut socket, CommandCall::ComputerStop { computer }).await {
            Ok(stopped) => {
                assert_eq!(stopped["computer"]["asleep"], true, "{stopped}");
                break;
            }
            Err(error) => {
                assert_eq!(
                    error,
                    ErrorCode::InvalidArgument,
                    "the Stop was refused for a reason other than demand"
                );
                assert!(
                    Instant::now() < deadline,
                    "the waiting Run kept its Computer's demand"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }
    wait_for_actions(&calls, computer, "stop", 1).await;
    let shown = command(&mut socket, CommandCall::RunShow { run }).await;
    assert_eq!(
        shown["status"], "waiting",
        "stopping the Worker ended the waiting Run"
    );

    _provider_task.abort();
    running.shutdown().await;
}

/// A Hosted Watcher's manual check wakes its asleep Worker on the first
/// Action; the unchanged check then settles as `checked` without a Model turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_watcher_wakes_its_asleep_worker_for_the_quiet_check() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task) = fake_supervisor().await;
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        false,
        Duration::from_secs(3600),
    )
    .with_idle(Duration::from_secs(600), Duration::from_millis(100))
    .with_reconcile_interval(Duration::from_millis(50));
    let running = start_with_worker_config(worker_home(&dir), 0, Some(config))
        .await
        .unwrap();
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket_with(&running.url(), &token, &[]).await;

    let watch_command = "printf baseline";
    let (provider, _provider_task) = fake_scripted_provider(vec![
        provider_tool_reply(
            "load_tools",
            json!({"tools": neha_loop::tools::AUTOMATION_NAMES}),
        ),
        provider_tool_reply(
            "automation_create",
            json!({
                "name": "watch baseline",
                "when": {"kind": "watch", "command": watch_command, "every_seconds": 300},
                "prompt": "tell me what changed",
            }),
        ),
        provider_text_reply("created"),
    ])
    .await;
    add_test_provider(&mut socket, provider).await;

    let created = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Watcher".to_owned(),
            computer: Some(BotComputer::Hosted),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let computer: Id = serde_json::from_value(created["bot"]["computer"].clone()).unwrap();

    let sent = command(
        &mut socket,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "watch the baseline".to_owned(),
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
        }),
    )
    .await;
    let run: Id = serde_json::from_value(sent["targets"][0]["run"].clone()).unwrap();
    wait_for_run(&mut socket, run, "succeeded").await;
    // Recording the Automation never touches the machine, so the Worker stays
    // asleep.
    assert_eq!(
        actions_for(&calls, computer, "start"),
        0,
        "a textual Automation run woke the Worker"
    );

    let works = command(
        &mut socket,
        CommandCall::StandingWorkList { bot: Some(bot) },
    )
    .await;
    let work_row = works
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row["trigger"]["kind"] == json!("watch"))
        })
        .expect("the Watcher was recorded");
    let work: Id = serde_json::from_value(work_row["work"].clone()).unwrap();

    // A manual check needs the machine; the quiet Run's first Action is what
    // wakes the asleep Worker.
    let checking = command(&mut socket, CommandCall::StandingWorkRun { work }).await;
    assert_eq!(checking["status"], "checking", "{checking}");
    let check_run: Id = serde_json::from_value(checking["run"].clone()).unwrap();
    wait_for_actions(&calls, computer, "start", 1).await;

    let created_worker = wait_for_create(&calls, computer).await;
    let worker_token = created_worker
        .body
        .expect("the worker create carries a body")["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut device = connect_worker_channel(&running, &worker_token, computer).await;
    assert!(matches!(
        next_device_frame(&mut device).await,
        neha_computer::channel::HostFrame::Welcome { .. }
    ));
    let (action, wire_action) = wait_for_device_action(&mut device).await;
    assert_eq!(
        wire_action,
        neha_computer::channel::WireAction::Shell {
            command: watch_command.to_owned()
        }
    );
    reply_shell(&mut device, action, "baseline").await;

    // The check settles as `checked`: unchanged output starts no Model turn.
    wait_for_run(&mut socket, check_run, "succeeded").await;
    let deadline = Instant::now() + Duration::from_secs(10);
    let firing = loop {
        let history = command(
            &mut socket,
            CommandCall::StandingWorkHistory {
                work,
                limit: Some(10),
            },
        )
        .await;
        if let Some(first) = history.as_array().and_then(|rows| rows.first()) {
            break first.clone();
        }
        assert!(
            Instant::now() < deadline,
            "the manual Watcher check recorded no firing"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(firing["outcome"]["kind"], "checked", "{firing}");
    assert_eq!(firing["outcome"]["run"], json!(check_run), "{firing}");

    // The silent check is not interactive work: the Worker it woke stops after
    // the short Watcher idle window, not the interactive one.
    wait_for_actions(&calls, computer, "stop", 1).await;

    // With the Home draining, a later quiet check is refused at its first
    // Computer Action and never starts another Worker.
    let worker = worker_manager(&running);
    let reason = "the Deployment Hosted Compute credit is exhausted";
    worker.mark_draining(computer, reason);
    worker.notify_demand();
    let second = command(&mut socket, CommandCall::StandingWorkRun { work }).await;
    let second_run: Id = serde_json::from_value(second["run"].clone()).unwrap();
    let failed = wait_for_run(&mut socket, second_run, "failed").await;
    assert!(
        failed["error"]
            .as_str()
            .is_some_and(|error| error.contains(reason)),
        "the quiet check answers the drain: {failed}"
    );
    assert_eq!(
        actions_for(&calls, computer, "start"),
        1,
        "a draining Home started another Worker for the quiet check"
    );

    device.close(None).await.ok();
    _provider_task.abort();
    running.shutdown().await;
}

/// A draining Hosted Home refuses its own Computer tools, but an online
/// granted Local Computer still serves the same Run.
#[tokio::test(flavor = "multi_thread")]
async fn a_draining_hosted_home_does_not_block_a_granted_local_action() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task) = fake_supervisor().await;
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        false,
        Duration::from_secs(3600),
    );
    let (running, mut socket) = worker_owner_with_config(&dir, config).await;
    let (source, mut source_device) = pair_local_computer(&running, &mut socket).await;
    let (provider, provider_task) = fake_scripted_provider(vec![
        provider_tool_reply(
            "shell",
            json!({"command": "printf source", "computer": source.to_string()}),
        ),
        provider_text_reply("done on the laptop"),
    ])
    .await;
    add_test_provider(&mut socket, provider).await;

    let created = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Courier".to_owned(),
            computer: Some(BotComputer::Hosted),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let home: Id = serde_json::from_value(created["bot"]["computer"].clone()).unwrap();
    // A strictly lazy Home has no Worker until something needs it. The Wake
    // provisions and starts it so its channel can stay up while draining; the
    // granted Local action itself must never start it again.
    let worker = worker_manager(&running);
    worker.wake(home).await.unwrap();
    let created_worker = wait_for_create(&calls, home).await;
    let worker_token = created_worker
        .body
        .expect("the worker create carries a body")["token"]
        .as_str()
        .unwrap()
        .to_owned();
    // Keep the Home worker channel up while draining: its grace path keeps
    // the drain so this test really exercises the granted Local bypass.
    let mut home_device = connect_worker_channel(&running, &worker_token, home).await;
    assert!(matches!(
        next_device_frame(&mut home_device).await,
        neha_computer::channel::HostFrame::Welcome { .. }
    ));
    wait_worker_online(&mut socket, home).await;
    let starts_before_drain = actions_for(&calls, home, "start");
    command(
        &mut socket,
        CommandCall::ComputerGrantAdd {
            computer: source,
            bot,
        },
    )
    .await;

    let reason = "the Deployment Hosted Compute credit is exhausted";
    worker.mark_draining(home, reason);
    worker.notify_demand();
    let listed = command(&mut socket, CommandCall::ComputerList).await;
    assert!(
        listed.as_array().is_some_and(|views| views
            .iter()
            .any(|view| { view["id"] == json!(home) && view["draining_reason"] == json!(reason) })),
        "the Home must still be draining when the granted action runs: {listed}"
    );
    let sent = command(
        &mut socket,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "run on the laptop".to_owned(),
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
        }),
    )
    .await;
    let run: Id = serde_json::from_value(sent["targets"][0]["run"].clone()).unwrap();
    decide_run_approval(&mut socket, chat, run).await;

    let (id, action) = wait_for_device_action(&mut source_device).await;
    assert!(matches!(
        action,
        neha_computer::channel::WireAction::Shell { .. }
    ));
    reply_succeeded(&mut source_device, id, "source").await;
    let shown = wait_for_run(&mut socket, run, "succeeded").await;
    assert_eq!(shown["status"], "succeeded", "{shown}");
    assert_eq!(
        actions_for(&calls, home, "start"),
        starts_before_drain,
        "the draining Home was never started"
    );
    assert!(
        shown["error"].is_null(),
        "the granted Local action does not inherit the Home refusal: {shown}"
    );

    home_device.close(None).await.ok();
    provider_task.abort();
    running.shutdown().await;
}

/// A transfer whose destination is an asleep Hosted Home binds the Home on the
/// destination write: the Worker is woken then, and the delivery carries a
/// one-shot narrow access frame rather than the Home run's access.
#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_wakes_a_sleeping_hosted_destination_with_a_narrow_write() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, calls, _supervisor_task) = fake_supervisor().await;
    let config = WorkerConfig::for_test(
        supervisor,
        "supervisor-secret",
        false,
        Duration::from_secs(3600),
    );
    let (running, mut socket) = worker_owner_with_config(&dir, config).await;

    // The source is a paired Local machine the Bot may use beside its Home.
    let (source, mut source_device) = pair_local_computer(&running, &mut socket).await;
    let source_bytes = b"lazy wake payload";
    let from_path = "notes/source.txt";
    let to_path = "reports/destination.txt";
    let (provider, _provider_task) = fake_scripted_provider(vec![
        provider_tool_reply(
            "transfer_file",
            json!({
                "from_computer": source.to_string(),
                "from_path": from_path,
                "to_path": to_path,
            }),
        ),
        provider_text_reply("done"),
    ])
    .await;
    add_test_provider(&mut socket, provider).await;

    let created = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Courier".to_owned(),
            computer: Some(BotComputer::Hosted),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let computer: Id = serde_json::from_value(created["bot"]["computer"].clone()).unwrap();
    let granted = command(
        &mut socket,
        CommandCall::ComputerGrantAdd {
            computer: source,
            bot,
        },
    )
    .await;
    assert_eq!(granted["bot"], json!(bot), "{granted}");
    assert_eq!(
        actions_for(&calls, computer, "start"),
        0,
        "granting the Local Computer woke the Home Worker"
    );

    let sent = command(
        &mut socket,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "copy the notes home".to_owned(),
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
        }),
    )
    .await;
    let run: Id = serde_json::from_value(sent["targets"][0]["run"].clone()).unwrap();

    // A copy between two filesystems always asks; the answer resumes the same
    // tool call.
    decide_run_approval(&mut socket, chat, run).await;

    // The source Local machine supplies the bytes first.
    let (read_id, read_path) = wait_for_device_read(&mut source_device).await;
    assert_eq!(read_path, from_path);
    let bytes = neha_computer::channel::DeviceFrame::Bytes {
        id: read_id,
        bytes: URL_SAFE_NO_PAD.encode(source_bytes),
    };
    source_device
        .send(Message::Text(serde_json::to_string(&bytes).unwrap().into()))
        .await
        .unwrap();

    // The asleep Home is woken only now, for the destination write.
    wait_for_actions(&calls, computer, "start", 1).await;
    let created_worker = wait_for_create(&calls, computer).await;
    let worker_token = created_worker
        .body
        .expect("the worker create carries a body")["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut device = connect_worker_channel(&running, &worker_token, computer).await;
    assert!(matches!(
        next_device_frame(&mut device).await,
        neha_computer::channel::HostFrame::Welcome { .. }
    ));
    let (write_id, path, written, access) = wait_for_device_write(&mut device).await;
    assert_eq!(path, to_path);
    assert_eq!(
        URL_SAFE_NO_PAD.decode(&written).unwrap(),
        source_bytes,
        "the destination received different bytes"
    );
    // The relative destination stays inside the Bot's Workspace, which the
    // daemon already allows, so the one-shot frame carries no folder roots.
    // A Hosted Computer refuses file-access grants and transfer_file's own
    // write fence refuses an absolute destination there before any frame is
    // sent, so the parent-directory root branch belongs to a Local
    // destination. What this frame must prove here is that the transfer never
    // hands the destination the Home run's full access.
    assert!(!access.full_access, "the delivery widened the destination");
    assert!(
        access.write_roots.is_empty(),
        "the delivery granted extra write roots: {:?}",
        access.write_roots
    );
    assert!(
        access.read_roots.is_empty(),
        "the delivery granted extra read roots: {:?}",
        access.read_roots
    );
    reply_succeeded(&mut device, write_id, "").await;

    let shown = wait_for_run(&mut socket, run, "succeeded").await;
    assert_eq!(shown["status"], "succeeded", "{shown}");

    device.close(None).await.ok();
    source_device.close(None).await.ok();
    _provider_task.abort();
    running.shutdown().await;
}

/// A worker-backed watch announces the Supervisor queue stage, then ends at
/// once with the fixed busy refusal when the queue rejects the Worker instead
/// of waiting out the attach limit as an offline Computer.
#[tokio::test(flavor = "multi_thread")]
async fn a_watch_reports_the_queue_then_the_busy_refusal() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let creates = Arc::new(AtomicUsize::new(0));
    let starts = Arc::new(AtomicUsize::new(0));
    // Hold the 503 refusal until the viewer observes the "queued" phase so a
    // fast retry cannot collapse both transitions before the watch polls.
    let release_refusal = Arc::new(tokio::sync::Notify::new());
    let create_counter = Arc::clone(&creates);
    let start_counter = Arc::clone(&starts);
    let start_release = Arc::clone(&release_refusal);
    let app = axum::Router::new()
        .route(
            "/v1/workers",
            axum::routing::post(move |axum::Json(_body): axum::Json<Value>| {
                let creates = Arc::clone(&create_counter);
                async move {
                    creates.fetch_add(1, Ordering::SeqCst);
                    (
                        axum::http::StatusCode::CREATED,
                        axum::Json(json!({"container": "fake-worker"})),
                    )
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            axum::routing::post(move |axum::Json(_body): axum::Json<Value>| {
                let starts = Arc::clone(&start_counter);
                let release_refusal = Arc::clone(&start_release);
                async move {
                    if starts.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            axum::http::StatusCode::ACCEPTED,
                            axum::Json(json!({
                                "status": "queued",
                                "retry_after_ms": 50,
                                "pressure": "full",
                                "reason": "capacity_limit",
                            })),
                        )
                    } else {
                        release_refusal.notified().await;
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            axum::Json(json!({
                                "code": "capacity_exhausted",
                                "error": "hosted compute queue is full",
                            })),
                        )
                    }
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/stop",
            axum::routing::post(|| async { axum::http::StatusCode::NO_CONTENT }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let supervisor_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let dir = tempfile::tempdir().unwrap();
    let running = start_with_worker_config(
        worker_home(&dir),
        0,
        Some(WorkerConfig::for_test(
            format!("http://{address}"),
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running.url(), &token).await;
    let bot = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Queued".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(bot["bot"]["id"].clone()).unwrap();

    let mut request = format!("ws://{}/api/screens/{bot}", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut viewer, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    assert_eq!(next_viewer_phase(&mut viewer).await, "waking");
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the watch announces the Supervisor queue stage"),
        "queued"
    );
    release_refusal.notify_one();
    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the queue refusal ends the watch instead of waiting out the attach limit");
    assert_eq!(told["code"], json!("queue_exhausted"));
    assert_eq!(
        told["error"],
        json!("the Hosted Computer is busy and could not start right now")
    );
    assert_eq!(creates.load(Ordering::SeqCst), 1);
    assert_eq!(starts.load(Ordering::SeqCst), 2);

    viewer.close(None).await.ok();
    socket.close(None).await.unwrap();
    supervisor_task.abort();
    running.shutdown().await;
}

/// A queue refusal recorded between `notify_demand()` and the wait itself
/// still ends the watch with the busy refusal: the viewer subscribes and
/// captures the refusal generation before it wakes the manager.
#[tokio::test(flavor = "multi_thread")]
async fn a_watch_sees_a_queue_refusal_recorded_before_its_wait_begins() {
    let app = axum::Router::new()
        .route(
            "/v1/workers",
            axum::routing::post(|axum::Json(_body): axum::Json<Value>| async move {
                (
                    axum::http::StatusCode::CREATED,
                    axum::Json(json!({"container": "fake-worker"})),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}/start",
            axum::routing::post(|| async {
                (
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    axum::Json(json!({
                        "code": "capacity_exhausted",
                        "error": "hosted compute queue is full",
                    })),
                )
            }),
        )
        .route(
            "/v1/workers/{computer}/stop",
            axum::routing::post(|| async { axum::http::StatusCode::NO_CONTENT }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let supervisor_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let dir = tempfile::tempdir().unwrap();
    let running = start_with_worker_config(
        worker_home(&dir),
        0,
        Some(
            WorkerConfig::for_test(
                format!("http://{address}"),
                "supervisor-secret",
                false,
                Duration::from_secs(3600),
            )
            .with_reconcile_interval(Duration::from_millis(20)),
        ),
    )
    .await
    .unwrap();
    let session = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running.url(), &token).await;
    let created = command(
        &mut socket,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Busy".to_owned(),
            computer: Some(BotComputer::Hosted),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let computer: Id = serde_json::from_value(created["bot"]["computer"].clone()).unwrap();

    // Hold the viewer after notify_demand() but before its channel wait, so
    // the manager records the 503 refusal in that exact window.
    let (reached, release) = neha_space::test_support::server::pause_attach_for_test(bot);
    let mut viewer = open_viewer(&running, bot, &token).await;
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the watch reached its attach wait");
    let worker = worker_manager(&running);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !worker.has_queue_rejected_for_test(computer) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the manager never recorded the queue refusal"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    release.notify_one();
    let told = tokio::time::timeout(Duration::from_secs(2), next_viewer_text(&mut viewer))
        .await
        .expect("the refusal recorded before the wait still ended the watch");
    assert_eq!(told["code"], json!("queue_exhausted"));
    assert_eq!(
        told["error"],
        json!(neha::computer::HOSTED_COMPUTER_BUSY_REFUSAL)
    );

    viewer.close(None).await.ok();
    socket.close(None).await.unwrap();
    supervisor_task.abort();
    running.shutdown().await;
}
